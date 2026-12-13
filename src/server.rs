//! Receiver: control connection, manifest planning, parallel data sessions.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use xxhash_rust::xxh3::Xxh3;

use crate::config::{CollisionPolicy, Config, SharedConfig};
use crate::events::{AppEvent, Direction, EventBus, ProgressThrottle, TransferInfo};
use crate::fsutil;
use crate::identity::Identity;
use crate::manifest::split_ranges;
use crate::noise::{self, Conn};
use crate::proto::{
    ControlMsg, DeviceInfo, Entry, EntryKind, Frame, RootInfo, MAX_MANIFEST_ENTRIES,
};
use crate::safe_path;
use crate::util;
use crate::{t, tf};

pub struct ServerHandle {
    pub addr: SocketAddr,
    pin_watch: PinWatch,
    shutdown: tokio::sync::watch::Sender<bool>,
    accept_task: Mutex<Option<JoinHandle<()>>>,
    state: Arc<ServerState>,
}

impl ServerHandle {
    pub fn stop(&self) {
        let _ = self.shutdown.send(true);
    }

    /// Cancel an incoming transfer (its session lives independently of the
    /// accept loop).
    pub fn cancel(&self, transfer_id: u64) {
        if let Some(session) = self.state.sessions.lock().get(&transfer_id) {
            session.cancel();
        }
    }

    pub fn join(&self) {
        if let Some(h) = self.accept_task.lock().take() {
            h.abort();
        }
    }

    /// 30 second rotating PIN shown on this PC.
    pub fn pin_now(&self) -> String {
        self.pin_watch.current().0
    }

    pub fn pin_secs_left(&self) -> u32 {
        self.pin_watch.current().1.ceil() as u32
    }

    pub fn pin_watch(&self) -> PinWatch {
        self.pin_watch.clone()
    }
}

/// Time based PIN source: 6 digits, rotated every 30 seconds.
#[derive(Clone)]
pub struct PinWatch {
    seed: [u8; 32],
    started: Instant,
}

impl PinWatch {
    fn window(&self) -> u64 {
        self.started.elapsed().as_secs() / crate::identity::PIN_WINDOW_SECS
    }

    /// Current PIN and seconds until it rotates (fractional for smooth UI).
    pub fn current(&self) -> (String, f32) {
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        let window_ms = crate::identity::PIN_WINDOW_SECS * 1000;
        let window = elapsed_ms / window_ms;
        let left = (window_ms - elapsed_ms % window_ms) as f32 / 1000.0;
        (crate::identity::derive_pin(&self.seed, window), left)
    }

    /// Accept the current window and the previous one (typing grace).
    pub fn verify(&self, handshake_hash: &[u8], proof: &[u8]) -> bool {
        let now = self.window();
        [now, now.saturating_sub(1)].iter().any(|w| {
            crate::identity::verify_proof(
                &crate::identity::derive_pin(&self.seed, *w),
                handshake_hash,
                proof,
            )
        })
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

struct ServerState {
    identity: Identity,
    cfg: SharedConfig,
    events: EventBus,
    pin_watch: PinWatch,
    sessions: Mutex<HashMap<u64, Arc<Session>>>,
    transfer_lock: tokio::sync::Mutex<()>,
    pair_failures: Mutex<HashMap<String, (u32, Instant)>>,
    conn_limit: Arc<tokio::sync::Semaphore>,
}

pub async fn start(
    bind: SocketAddr,
    identity: Identity,
    cfg: SharedConfig,
    events: EventBus,
) -> Result<ServerHandle> {
    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("수신 포트 바인딩 실패: {bind}"))?;
    let addr = listener.local_addr()?;
    let pin_watch = PinWatch {
        seed: crate::identity::generate_pin_seed(),
        started: Instant::now(),
    };
    let state = Arc::new(ServerState {
        identity,
        cfg,
        events: events.clone(),
        pin_watch: pin_watch.clone(),
        sessions: Mutex::new(HashMap::new()),
        transfer_lock: tokio::sync::Mutex::new(()),
        pair_failures: Mutex::new(HashMap::new()),
        conn_limit: Arc::new(tokio::sync::Semaphore::new(64)),
    });
    let state_for_task = state.clone();
    let (tx, mut rx) = tokio::sync::watch::channel(false);
    let accept_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = rx.changed() => {
                    if changed.is_err() || *rx.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, peer)) => {
                            debug!("연결 수락: {peer}");
                            let Ok(permit) = state_for_task.conn_limit.clone().try_acquire_owned() else {
                                debug!("연결 수 제한 초과, 연결을 닫습니다");
                                drop(stream);
                                continue;
                            };
                            let st = state_for_task.clone();
                            tokio::spawn(async move {
                                let _permit = permit;
                                if let Err(e) = handle_conn(stream, st).await {
                                    debug!("연결 종료: {e:#}");
                                }
                            });
                        }
                        Err(e) => {
                            warn!("accept 오류: {e}");
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    }
                }
            }
        }
    });
    info!("수신 대기: {addr} (30초 회전 PIN)");
    events.log("info", tf!("수신 대기 중 · 포트 {}", addr));
    Ok(ServerHandle {
        addr,
        pin_watch,
        shutdown: tx,
        accept_task: Mutex::new(Some(accept_task)),
        state,
    })
}

async fn handle_conn(stream: TcpStream, state: Arc<ServerState>) -> Result<()> {
    let conn = Arc::new(
        noise::accept(stream, &state.identity, Duration::from_secs(15))
            .await
            .context("Noise 응답 실패")?,
    );
    let remote_pk = conn.remote_static;
    let first = tokio::time::timeout(Duration::from_secs(15), conn.recv_msg())
        .await
        .context("첫 메시지 시간 초과")??;
    match first {
        ControlMsg::Hello { device, plain } => {
            handle_control(conn, device, plain, remote_pk, state).await
        }
        ControlMsg::DataHello {
            transfer_id,
            token,
            plain,
        } => handle_data(conn, transfer_id, token, plain, remote_pk, state).await,
        other => bail!("예상치 못한 첫 메시지: {other:?}"),
    }
}

fn our_device(state: &ServerState) -> DeviceInfo {
    let cfg = state.cfg.read().unwrap_or_else(|e| e.into_inner());
    DeviceInfo {
        id: state.identity.id.clone(),
        name: cfg.device_name.clone(),
        arch: util::arch_label(),
        proto: crate::proto::PROTO_VERSION,
    }
}

async fn handle_control(
    conn: Arc<Conn>,
    device: DeviceInfo,
    requested_plain: bool,
    remote_pk: [u8; 32],
    state: Arc<ServerState>,
) -> Result<()> {
    if device.proto != crate::proto::PROTO_VERSION {
        let _ = conn
            .send_msg(&ControlMsg::HelloAck {
                ok: false,
                error: Some(format!("프로토콜 버전 불일치: {}", device.proto)),
                paired: false,
                allow_pairing: false,
                peer: our_device(&state),
                plain: false,
            })
            .await;
        bail!("프로토콜 버전 불일치");
    }
    if device.id != util::short_id(&remote_pk) {
        let _ = conn
            .send_msg(&ControlMsg::HelloAck {
                ok: false,
                error: Some("기기 ID가 공개키와 일치하지 않습니다".into()),
                paired: false,
                allow_pairing: false,
                peer: our_device(&state),
                plain: false,
            })
            .await;
        bail!("기기 ID/공개키 불일치");
    }

    let (paired, allow_pairing, accepted_plain) = {
        let cfg = state.cfg.read().unwrap_or_else(|e| e.into_inner());
        (
            cfg.find_paired_by_pk(&remote_pk).is_some(),
            cfg.allow_pairing,
            requested_plain && cfg.allow_plaintext,
        )
    };
    if requested_plain && !accepted_plain {
        debug!("상대가 평문 데이터를 요청했지만 수신 설정에서 허용하지 않음");
    }

    conn.send_msg(&ControlMsg::HelloAck {
        ok: true,
        error: None,
        paired,
        allow_pairing,
        peer: our_device(&state),
        plain: accepted_plain,
    })
    .await?;

    if !paired {
        if !allow_pairing {
            let _ = conn
                .send_msg(&ControlMsg::PairResult {
                    ok: false,
                    error: Some(t!("이 PC는 새 기기 페어링을 허용하지 않습니다").into()),
                })
                .await;
            bail!("페어링 거부됨");
        }
        pair(&conn, &device, remote_pk, &state).await?;
        state.events.emit(AppEvent::PeerConnected {
            peer_id: device.id.clone(),
            peer_name: device.name.clone(),
        });
    }

    if accepted_plain {
        conn.set_plain(true);
    }

    let next = tokio::time::timeout(Duration::from_secs(120), conn.recv_msg())
        .await
        .context("다음 메시지 시간 초과")??;
    match next {
        ControlMsg::ManifestStart {
            transfer_id,
            roots,
            parallel,
            range_mb,
        } => {
            receive_manifest(
                conn,
                device,
                remote_pk,
                state,
                ControlMsg::ManifestStart {
                    transfer_id,
                    roots,
                    parallel,
                    range_mb,
                },
            )
            .await
        }
        ControlMsg::Ping => {
            conn.send_msg(&ControlMsg::Pong).await?;
            Ok(())
        }
        ControlMsg::BenchRequest {
            bench_id,
            bytes,
            parallel,
            range_mb,
            plain,
        } => {
            handle_bench(
                conn,
                device,
                remote_pk,
                state,
                bench_id,
                bytes,
                parallel,
                range_mb,
                plain,
                accepted_plain,
            )
            .await
        }
        ControlMsg::PairRequest { proof } => {
            if paired {
                authenticate_paired(&conn, remote_pk, &state, &proof).await?;
                state.events.emit(AppEvent::PeerConnected {
                    peer_id: device.id.clone(),
                    peer_name: device.name.clone(),
                });
                Ok(())
            } else {
                bail!(t!("이미 페어링 처리가 끝난 연결입니다"))
            }
        }
        ControlMsg::Cancel { reason } => bail!("송신측 취소: {reason}"),
        other => bail!("인증 후 예상치 못한 메시지: {other:?}"),
    }
}

/// Remove expired failures and report whether this key is locked out.
fn pair_blocked(state: &ServerState, key: &str) -> bool {
    let mut failures = state.pair_failures.lock();
    failures.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(600));
    let per_peer = failures
        .get(key)
        .map(|(count, _)| *count >= 5)
        .unwrap_or(false);
    let global = failures
        .get("__global__")
        .map(|(count, _)| *count >= 30)
        .unwrap_or(false);
    per_peer || global
}

fn record_pair_failure(state: &ServerState, key: &str) {
    let mut failures = state.pair_failures.lock();
    for k in [key, "__global__"] {
        let e = failures.entry(k.to_string()).or_insert((0, Instant::now()));
        e.0 += 1;
        e.1 = Instant::now();
    }
}

/// Verify a PIN proof on an already paired connection (per-session auth).
async fn authenticate_paired(
    conn: &Conn,
    remote_pk: [u8; 32],
    state: &ServerState,
    proof: &[u8],
) -> Result<()> {
    let key = hex::encode(remote_pk);
    if pair_blocked(state, &key) {
        let _ = conn
            .send_msg(&ControlMsg::PairResult {
                ok: false,
                error: Some("PIN 시도가 너무 많습니다. 잠시 후 다시 시도하세요".into()),
            })
            .await;
        bail!("PIN 시도 제한");
    }
    if !state.pin_watch.verify(&conn.handshake_hash, proof) {
        record_pair_failure(state, &key);
        let _ = conn
            .send_msg(&ControlMsg::PairResult {
                ok: false,
                error: Some(t!("PIN이 올바르지 않습니다").into()),
            })
            .await;
        bail!("PIN 불일치");
    }
    conn.send_msg(&ControlMsg::PairResult {
        ok: true,
        error: None,
    })
    .await?;

    // The caller sends Ping right after authentication; nothing else is allowed.
    let next = tokio::time::timeout(Duration::from_secs(120), conn.recv_msg())
        .await
        .context("인증 후 메시지 시간 초과")??;
    match next {
        ControlMsg::Ping => {
            conn.send_msg(&ControlMsg::Pong).await?;
            Ok(())
        }
        other => bail!("인증 후 예상치 못한 메시지: {other:?}"),
    }
}

async fn pair(
    conn: &Conn,
    device: &DeviceInfo,
    remote_pk: [u8; 32],
    state: &ServerState,
) -> Result<()> {
    let key = hex::encode(remote_pk);
    if pair_blocked(state, &key) {
        let _ = conn
            .send_msg(&ControlMsg::PairResult {
                ok: false,
                error: Some(t!("페어링 시도가 너무 많습니다. 잠시 후 다시 시도하세요").into()),
            })
            .await;
        bail!("페어링 시도 제한");
    }

    let msg = tokio::time::timeout(Duration::from_secs(180), conn.recv_msg())
        .await
        .context("페어링 응답 시간 초과")??;
    let proof = match msg {
        ControlMsg::PairRequest { proof } => proof,
        ControlMsg::Cancel { .. } => bail!("사용자가 취소함"),
        other => bail!("페어링 중 예상치 못한 메시지: {other:?}"),
    };

    if !state.pin_watch.verify(&conn.handshake_hash, &proof) {
        record_pair_failure(state, &key);
        let _ = conn
            .send_msg(&ControlMsg::PairResult {
                ok: false,
                error: Some("PIN이 올바르지 않습니다".into()),
            })
            .await;
        state.events.emit(AppEvent::PairingResult {
            peer_name: device.name.clone(),
            ok: false,
            message: "PIN 불일치".into(),
        });
        bail!("PIN 불일치");
    }

    {
        let mut cfg = state.cfg.write().unwrap_or_else(|e| e.into_inner());
        cfg.add_paired(
            device.id.clone(),
            hex::encode(remote_pk),
            device.name.clone(),
            device.arch.clone(),
        );
        let path = crate::config::config_path();
        if let Err(e) = cfg.save(&path) {
            warn!("설정 저장 실패: {e:#}");
        }
    }
    state.pair_failures.lock().remove(&key);
    conn.send_msg(&ControlMsg::PairResult {
        ok: true,
        error: None,
    })
    .await?;
    state.events.emit(AppEvent::PairingResult {
        peer_name: device.name.clone(),
        ok: true,
        message: "새 기기가 등록되었습니다".into(),
    });
    info!("새 기기 페어링: {} ({})", device.name, device.id);
    Ok(())
}

async fn receive_manifest(
    conn: Arc<Conn>,
    device: DeviceInfo,
    remote_pk: [u8; 32],
    state: Arc<ServerState>,
    start: ControlMsg,
) -> Result<()> {
    let (transfer_id, roots, req_parallel, req_range) = match start {
        ControlMsg::ManifestStart {
            transfer_id,
            roots,
            parallel,
            range_mb,
        } => (transfer_id, roots, parallel, range_mb),
        ControlMsg::Cancel { reason } => bail!("송신측 취소: {reason}"),
        other => bail!("매니페스트 시작이 아닌 메시지: {other:?}"),
    };
    if roots.is_empty() {
        bail!("루트가 없는 매니페스트");
    }

    let mut entries: Vec<Entry> = Vec::new();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(300), conn.recv_msg())
            .await
            .context("매니페스트 수신 시간 초과")??;
        match msg {
            ControlMsg::ManifestChunk { entries: mut chunk } => {
                if entries.len() + chunk.len() > MAX_MANIFEST_ENTRIES {
                    bail!("파일이 너무 많습니다");
                }
                entries.append(&mut chunk);
            }
            ControlMsg::ManifestEnd {
                total_files,
                total_bytes,
                total_logical,
            } => {
                debug!(
                    "매니페스트: {} entries, {total_files} files, {total_logical} bytes (wire {total_bytes})",
                    entries.len()
                );
                break;
            }
            ControlMsg::Cancel { reason } => bail!("송신측 취소: {reason}"),
            other => bail!("매니페스트 중 예상치 못한 메시지: {other:?}"),
        }
    }

    let _guard = match state.transfer_lock.try_lock() {
        Ok(g) => g,
        Err(_) => {
            conn.send_msg(&ControlMsg::Plan {
                accepted: false,
                error: Some(t!("다른 전송이 진행 중입니다").into()),
                root_names: Vec::new(),
                skip: Vec::new(),
                parallel: 1,
                token: [0u8; 16],
                total_bytes: 0,
                total_files: 0,
                free_bytes: 0,
            })
            .await?;
            return Ok(());
        }
    };

    let (cfg_snapshot, download_dir) = {
        let c = state.cfg.read().unwrap_or_else(|e| e.into_inner());
        let mut cc = c.clone();
        cc.normalize();
        // The sender chooses the transfer tuning; the receiver clamps it.
        cc.parallel_conns = req_parallel.clamp(1, 32);
        cc.range_mb = req_range.clamp(1, 64);
        (cc, c.download_dir.clone())
    };

    let entries_for_plan = entries;
    let roots_for_plan = roots;
    let download = download_dir.clone();
    let plan_cfg = cfg_snapshot.clone();
    let plan = match tokio::task::spawn_blocking(move || {
        prepare_plan(&download, &roots_for_plan, &entries_for_plan, &plan_cfg)
    })
    .await
    {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => {
            let msg = format!("{e:#}");
            conn.send_msg(&ControlMsg::Plan {
                accepted: false,
                error: Some(msg.clone()),
                root_names: Vec::new(),
                skip: Vec::new(),
                parallel: 1,
                token: [0u8; 16],
                total_bytes: 0,
                total_files: 0,
                free_bytes: 0,
            })
            .await?;
            state.events.log("error", tf!("수신 준비 실패: {}", msg));
            return Ok(());
        }
        Err(e) => bail!("계획 생성 작업 실패: {e}"),
    };

    let token: [u8; 16] = rand::random();
    let session = Arc::new(Session::new(
        transfer_id,
        remote_pk,
        device.name.clone(),
        device.id.clone(),
        plan,
        token,
        cfg_snapshot.range_bytes() as u64,
        cfg_snapshot.parallel_conns,
        download_dir.clone(),
        false,
    ));

    {
        let mut sessions = state.sessions.lock();
        sessions.insert(transfer_id, session.clone());
    }

    let sample: Vec<String> = session.root_names.iter().take(4).cloned().collect();
    let plan_msg = ControlMsg::Plan {
        accepted: true,
        error: None,
        root_names: session.root_names.clone(),
        skip: session.skip_list.clone(),
        parallel: cfg_snapshot.parallel_conns,
        token,
        total_bytes: session.total_bytes,
        total_files: session.total_files,
        free_bytes: fsutil::free_space(&download_dir),
    };
    if let Err(e) = conn.send_msg(&plan_msg).await {
        state.sessions.lock().remove(&transfer_id);
        return Err(e);
    }
    state.events.emit(AppEvent::TransferStarted(TransferInfo {
        id: transfer_id,
        direction: Direction::Receive,
        peer_id: device.id.clone(),
        peer_name: device.name.clone(),
        total_bytes: session.total_bytes,
        total_files: session.total_files,
        started_ms: util::now_ms(),
        sample,
    }));

    let result = run_session(&conn, session.clone(), &state).await;

    {
        let mut sessions = state.sessions.lock();
        sessions.remove(&transfer_id);
    }
    drop(_guard);

    let (ok, message) = match result {
        Ok(()) => (true, t!("전송 완료").to_string()),
        Err(e) => (false, format!("{e:#}")),
    };
    let elapsed = session.started.elapsed().as_millis() as u64;
    let bytes = session.done_bytes.load(Ordering::Relaxed);
    if ok {
        state.events.log(
            "info",
            tf!(
                "받기 완료: {} · {} · {}",
                device.name,
                util::fmt_bytes(bytes),
                util::fmt_eta(elapsed as f64 / 1000.0)
            ),
        );
    } else {
        state
            .events
            .log("error", tf!("받기 실패: {} · {}", device.name, message));
    }
    let _ = conn
        .send_msg(&ControlMsg::Done {
            ok,
            error: if ok { None } else { Some(message.clone()) },
            target_dir: Some(download_dir.display().to_string()),
            elapsed_ms: elapsed,
            bytes,
        })
        .await;
    state
        .events
        .finished(transfer_id, ok, message, Some(&download_dir), elapsed);
    session.cleanup_failed();
    Ok(())
}

async fn reject_bench(conn: &Conn, error: &str) {
    let _ = conn
        .send_msg(&ControlMsg::BenchPlan {
            accepted: false,
            error: Some(error.to_string()),
            plain: false,
            parallel: 0,
            total_bytes: 0,
            ranges: 0,
            token: [0u8; 16],
        })
        .await;
}

#[allow(clippy::too_many_arguments)]
async fn handle_bench(
    conn: Arc<Conn>,
    device: DeviceInfo,
    remote_pk: [u8; 32],
    state: Arc<ServerState>,
    bench_id: u64,
    bytes: u64,
    parallel: u16,
    range_mb: u32,
    requested_plain: bool,
    accepted_plain: bool,
) -> Result<()> {
    if requested_plain && !accepted_plain {
        reject_bench(&conn, "상대 PC가 평문 데이터를 허용하지 않습니다").await;
        return Ok(());
    }
    if !(1024 * 1024..=8 * 1024 * 1024 * 1024).contains(&bytes) {
        reject_bench(&conn, "벤치마크 크기는 1 MiB ~ 8 GiB 사이여야 합니다").await;
        return Ok(());
    }
    let parallel = parallel.clamp(1, 32);
    let range_mb = range_mb.clamp(1, 64);
    let range_bytes = range_mb as u64 * 1024 * 1024;
    let ranges_count = bytes.div_ceil(range_bytes);
    if ranges_count > 2_000_000 {
        reject_bench(&conn, "작업 범위가 너무 많습니다").await;
        return Ok(());
    }

    let _guard = match state.transfer_lock.try_lock() {
        Ok(g) => g,
        Err(_) => {
            reject_bench(&conn, "다른 전송 또는 벤치마크가 진행 중입니다").await;
            return Ok(());
        }
    };

    let mut ranges = Vec::with_capacity(ranges_count as usize);
    let mut pos = 0u64;
    while pos < bytes {
        let len = (bytes - pos).min(range_bytes);
        ranges.push((pos, len));
        pos += len;
    }
    let file = PlannedFile {
        final_path: PathBuf::new(),
        part_path: PathBuf::new(),
        size: bytes,
        sparse: false,
        ranges_done: AtomicU32::new(0),
        ranges,
        mtime_ms: 0,
        attrs: 0,
    };
    let count = file.ranges.len() as u32;
    let plan = PlanOutcome {
        root_names: vec!["__benchmark__".into()],
        files: vec![Some(file)],
        dirs: Vec::new(),
        skip: Vec::new(),
        total_bytes: bytes,
        total_files: 1,
    };
    let token: [u8; 16] = rand::random();
    let session = Arc::new(Session::new(
        bench_id,
        remote_pk,
        device.name.clone(),
        device.id.clone(),
        plan,
        token,
        range_bytes,
        parallel,
        PathBuf::new(),
        true,
    ));
    state.sessions.lock().insert(bench_id, session.clone());

    if let Err(e) = conn
        .send_msg(&ControlMsg::BenchPlan {
            accepted: true,
            error: None,
            plain: accepted_plain,
            parallel,
            total_bytes: bytes,
            ranges: count,
            token,
        })
        .await
    {
        state.sessions.lock().remove(&bench_id);
        return Err(e);
    }

    let result = run_session(&conn, session.clone(), &state).await;
    state.sessions.lock().remove(&bench_id);
    drop(_guard);

    let (ok, error) = match result {
        Ok(()) => (true, None),
        Err(e) => (false, Some(format!("{e:#}"))),
    };
    let elapsed = session.started.elapsed().as_millis() as u64;
    let done = session.done_bytes.load(Ordering::Relaxed);
    let _ = conn
        .send_msg(&ControlMsg::Done {
            ok,
            error,
            target_dir: None,
            elapsed_ms: elapsed,
            bytes: done,
        })
        .await;
    session.cleanup_failed();
    Ok(())
}

async fn run_session(
    conn: &Arc<Conn>,
    session: Arc<Session>,
    state: &Arc<ServerState>,
) -> Result<()> {
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ui_throttle = ProgressThrottle::new(Duration::from_millis(200));
    let mut last_sent = Instant::now() - Duration::from_secs(1);
    let mut last_bytes = 0u64;

    loop {
        tokio::select! {
            _ = tick.tick() => {
                if session.is_finished() || session.is_failed() || session.is_canceled() {
                    break;
                }
                if session.started.elapsed() > Duration::from_secs(15)
                    && session.workers.load(Ordering::Relaxed) == 0
                {
                    session.fail(t!("데이터 연결이 모두 끊겼습니다"));
                    break;
                }
                let bytes = session.done_bytes.load(Ordering::Relaxed);
                let files = session.files_done.load(Ordering::Relaxed);
                if last_sent.elapsed() >= Duration::from_millis(500) {
                    last_sent = Instant::now();
                    let _ = conn.send_msg(&ControlMsg::Progress {
                        bytes_done: bytes,
                        files_done: files,
                        total_bytes: session.total_bytes,
                        total_files: session.total_files,
                    }).await;
                }
                if !session.benchmark && ui_throttle.ready() && bytes != last_bytes {
                    last_bytes = bytes;
                    state.events.progress(
                        session.transfer_id,
                        bytes,
                        files,
                        session.total_bytes,
                        session.total_files,
                    );
                }
            }
            msg = conn.recv_msg() => {
                match msg {
                    Ok(ControlMsg::Cancel { .. }) => {
                        session.cancel();
                        break;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        debug!("제어 연결 끊김: {e:#}");
                        session.cancel();
                        break;
                    }
                }
            }
        }
    }

    if session.is_canceled() || session.is_failed() {
        session.cleanup_failed();
        return Err(anyhow!(
            "{}",
            session
                .failed
                .lock()
                .clone()
                .unwrap_or_else(|| "취소됨".to_string())
        ));
    }
    if !session.is_finished() {
        session.cleanup_failed();
        bail!(t!("전송이 중단되었습니다"));
    }

    let deadline = Instant::now() + Duration::from_secs(15);
    while session.workers.load(Ordering::Relaxed) > 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let s = session.clone();
    tokio::task::spawn_blocking(move || s.finish())
        .await
        .context("마무리 작업 실패")??;
    Ok(())
}

// ---------------------------------------------------------------------------
// Planning
// ---------------------------------------------------------------------------

struct PlannedFile {
    final_path: PathBuf,
    part_path: PathBuf,
    size: u64,
    sparse: bool,
    ranges: Vec<(u64, u64)>,
    mtime_ms: i64,
    attrs: u32,
    ranges_done: AtomicU32,
}

struct PlanOutcome {
    root_names: Vec<String>,
    files: Vec<Option<PlannedFile>>,
    dirs: Vec<(PathBuf, i64, u32)>,
    skip: Vec<crate::proto::SkipRange>,
    total_bytes: u64,
    total_files: u32,
}

fn prepare_plan(
    download_dir: &Path,
    roots: &[RootInfo],
    entries: &[Entry],
    cfg: &Config,
) -> Result<PlanOutcome> {
    fsutil::create_dir_all(download_dir).context("받기 폴더를 만들 수 없습니다")?;

    let mut reserved: HashSet<String> = HashSet::new();
    let mut root_names = Vec::with_capacity(roots.len());
    let mut root_targets: Vec<PathBuf> = Vec::with_capacity(roots.len());
    let mut dirs: Vec<(PathBuf, i64, u32)> = Vec::new();
    let mut symlinks: Vec<(PathBuf, String)> = Vec::new();
    let mut files: Vec<Option<PlannedFile>> = (0..entries.len()).map(|_| None).collect();
    let mut skip_set: HashSet<u32> = HashSet::new();
    let mut total_bytes = 0u64;
    let mut total_files = 0u32;

    // Validate paths upfront. A malformed manifest aborts the transfer instead of
    // risking a path escape.
    let mut symlink_prefixes: Vec<HashSet<String>> = Vec::with_capacity(roots.len());
    let mut seen_rels: Vec<HashSet<String>> = Vec::with_capacity(roots.len());
    for _ in roots {
        symlink_prefixes.push(HashSet::new());
        seen_rels.push(HashSet::new());
    }
    for e in entries {
        if (e.root as usize) >= roots.len() {
            bail!("잘못된 루트 인덱스");
        }
        safe_path::validate_rel(&e.rel).map_err(|err| anyhow!("잘못된 경로 '{}': {err}", e.rel))?;
        if e.kind == EntryKind::File {
            if let Some(extents) = &e.allocated {
                let mut sum = 0u64;
                for r in extents {
                    if r.len == 0
                        || r.offset
                            .checked_add(r.len)
                            .map(|end| end > e.size)
                            .unwrap_or(true)
                    {
                        bail!("잘못된 스파스 범위: {}", e.rel);
                    }
                    sum = sum.saturating_add(r.len);
                }
                if sum > e.size {
                    bail!("스파스 범위 합이 파일 크기를 초과합니다: {}", e.rel);
                }
            }
            let ranges = split_ranges(e, cfg.range_bytes() as u64);
            if ranges.len() > 2_000_000 {
                bail!(
                    "파일 하나의 작업 범위가 너무 많습니다: {} (작업 범위 MiB를 늘리세요)",
                    e.rel
                );
            }
        }
        if e.kind == EntryKind::Symlink {
            symlink_prefixes[e.root as usize].insert(e.rel.to_lowercase());
        }
    }
    let mut blocked: HashSet<u32> = HashSet::new();
    for (i, e) in entries.iter().enumerate() {
        if !seen_rels[e.root as usize].insert(e.rel.to_lowercase()) {
            blocked.insert(i as u32);
            skip_set.insert(i as u32);
            continue;
        }
        if has_symlink_ancestor(e, &symlink_prefixes[e.root as usize]) {
            blocked.insert(i as u32);
            skip_set.insert(i as u32);
        }
    }
    // Descendants of a blocked directory (duplicate case-insensitive name) must
    // not be flattened into the parent by accident.
    for (i, e) in entries.iter().enumerate() {
        if blocked.contains(&(i as u32)) && e.kind == EntryKind::Dir {
            symlink_prefixes[e.root as usize].insert(e.rel.to_lowercase());
        }
    }
    for (i, e) in entries.iter().enumerate() {
        if !blocked.contains(&(i as u32))
            && has_symlink_ancestor(e, &symlink_prefixes[e.root as usize])
        {
            blocked.insert(i as u32);
            skip_set.insert(i as u32);
        }
    }

    // Allocate root destinations.
    for (i, root) in roots.iter().enumerate() {
        let name = util::sanitize_component(&root.name);
        let candidate = download_dir.join(&name);
        let mut final_path = candidate.clone();
        let mut skip_root = false;
        match root.kind {
            EntryKind::Dir => {
                let used_key = safe_path::path_key(&candidate);
                let conflict_in_transfer = reserved.contains(&used_key);
                let real_dir = fsutil::is_real_dir(&candidate);
                if conflict_in_transfer || (fsutil::exists(&candidate) && !real_dir) {
                    final_path = fsutil::unique_child(download_dir, &name, true, &mut reserved);
                } else {
                    reserved.insert(used_key);
                }
                fsutil::create_dir_all(&final_path)
                    .with_context(|| format!("폴더 생성 실패: {}", final_path.display()))?;
                dirs.push((final_path.clone(), root.mtime_ms, root.attrs));
            }
            EntryKind::File | EntryKind::Symlink => {
                let mut target = candidate.clone();
                let mut identical = false;
                if fsutil::exists(&candidate) {
                    if root.kind == EntryKind::File && cfg.skip_identical {
                        if let Some(size) = root_file_size(entries, i) {
                            identical = is_identical_path(&candidate, size, root.mtime_ms);
                        }
                    }
                    if identical {
                        skip_root = true;
                    } else {
                        let dir_conflict = fsutil::is_dir(&candidate);
                        match cfg.collision {
                            CollisionPolicy::Overwrite if !dir_conflict => {
                                reserved.insert(safe_path::path_key(&target));
                            }
                            CollisionPolicy::Skip if !dir_conflict => skip_root = true,
                            _ => {
                                target =
                                    fsutil::unique_child(download_dir, &name, false, &mut reserved);
                            }
                        }
                    }
                } else {
                    reserved.insert(safe_path::path_key(&target));
                }
                final_path = target;
            }
        }
        root_names.push(
            final_path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| name.clone()),
        );
        root_targets.push(final_path);
        if skip_root {
            for (idx, e) in entries.iter().enumerate() {
                if e.root as usize == i {
                    skip_set.insert(idx as u32);
                }
            }
        }
    }

    let mut dir_map: HashMap<String, PathBuf> = HashMap::new();
    for (i, p) in root_targets.iter().enumerate() {
        dir_map.insert(format!("{i}:"), p.clone());
    }

    // Directories first, parents before children.
    let mut dir_indices: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(i, e)| {
            e.kind == EntryKind::Dir
                && !blocked.contains(&(*i as u32))
                && !skip_set.contains(&(*i as u32))
        })
        .map(|(i, _)| i)
        .collect();
    dir_indices.sort_by_key(|i| entries[*i].rel.matches('/').count());

    for idx in dir_indices {
        let e = &entries[idx];
        let (parent_key, raw_name) = split_parent(&e.rel);
        let parent = dir_map
            .get(&format!("{}:{}", e.root, parent_key))
            .cloned()
            .unwrap_or_else(|| root_targets[e.root as usize].clone());
        let name = util::sanitize_component(&raw_name);
        let candidate = parent.join(&name);
        let final_path = if fsutil::is_real_dir(&candidate) {
            let key = safe_path::path_key(&candidate);
            if reserved.insert(key) {
                candidate
            } else {
                fsutil::unique_child(&parent, &name, true, &mut reserved)
            }
        } else if fsutil::exists(&candidate) {
            fsutil::unique_child(&parent, &name, true, &mut reserved)
        } else {
            let key = safe_path::path_key(&candidate);
            if !reserved.insert(key) {
                fsutil::unique_child(&parent, &name, true, &mut reserved)
            } else {
                candidate
            }
        };
        fsutil::create_dir_all(&final_path)
            .with_context(|| format!("폴더 생성 실패: {}", final_path.display()))?;
        dir_map.insert(format!("{}:{}", e.root, e.rel), final_path.clone());
        dirs.push((final_path, e.mtime_ms, e.attrs));
    }

    // Symlinks and files.
    let mut file_indices: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(i, e)| {
            e.kind != EntryKind::Dir
                && !blocked.contains(&(*i as u32))
                && !skip_set.contains(&(*i as u32))
        })
        .map(|(i, _)| i)
        .collect();
    file_indices.sort_by_key(|i| entries[*i].rel.matches('/').count());

    for idx in file_indices {
        let e = &entries[idx];
        let (parent_key, raw_name) = split_parent(&e.rel);
        let parent = dir_map
            .get(&format!("{}:{}", e.root, parent_key))
            .cloned()
            .unwrap_or_else(|| root_targets[e.root as usize].clone());
        let name = if e.rel.is_empty() {
            parent
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| util::sanitize_component(&raw_name))
        } else {
            util::sanitize_component(&raw_name)
        };
        let candidate = if e.rel.is_empty() {
            parent.clone()
        } else {
            parent.join(&name)
        };

        if e.kind == EntryKind::Symlink {
            let target = match &e.link {
                Some(t) => t.clone(),
                None => {
                    skip_set.insert(idx as u32);
                    continue;
                }
            };
            let final_path = if fsutil::exists(&candidate) {
                if let Some(link) = &e.link {
                    if let Ok(existing) = std::fs::read_link(fsutil::ext_path(&candidate)) {
                        if existing.to_string_lossy() == link.as_str() {
                            skip_set.insert(idx as u32);
                            continue;
                        }
                    }
                }
                let dir_conflict = fsutil::is_dir(&candidate);
                match cfg.collision {
                    CollisionPolicy::Rename => {
                        fsutil::unique_child(&parent, &name, false, &mut reserved)
                    }
                    CollisionPolicy::Overwrite if !dir_conflict => {
                        remove_existing(&candidate);
                        reserved.insert(safe_path::path_key(&candidate));
                        candidate
                    }
                    CollisionPolicy::Skip if !dir_conflict => {
                        skip_set.insert(idx as u32);
                        continue;
                    }
                    _ => fsutil::unique_child(&parent, &name, false, &mut reserved),
                }
            } else {
                reserved.insert(safe_path::path_key(&candidate));
                candidate
            };
            symlinks.push((final_path, target));
            continue;
        }

        let mut final_path = candidate.clone();
        if e.rel.is_empty() {
            // Root file/symlink: name allocation already happened above.
            final_path = root_targets[e.root as usize].clone();
        } else if fsutil::exists(&candidate) {
            if cfg.skip_identical
                && !fsutil::is_dir(&candidate)
                && is_identical_path(&candidate, e.size, e.mtime_ms)
            {
                skip_set.insert(idx as u32);
                continue;
            }
            if fsutil::is_dir(&candidate) {
                if cfg.collision == CollisionPolicy::Skip {
                    skip_set.insert(idx as u32);
                    continue;
                }
                final_path = fsutil::unique_child(&parent, &name, false, &mut reserved);
            } else {
                match cfg.collision {
                    CollisionPolicy::Rename => {
                        final_path = fsutil::unique_child(&parent, &name, false, &mut reserved);
                    }
                    CollisionPolicy::Overwrite => {
                        reserved.insert(safe_path::path_key(&candidate));
                    }
                    CollisionPolicy::Skip => {
                        skip_set.insert(idx as u32);
                        continue;
                    }
                }
            }
        } else {
            reserved.insert(safe_path::path_key(&candidate));
        }

        let part_path = part_path_for(&final_path);
        fsutil::remove_file_quiet(&part_path);

        let ranges = split_ranges(e, cfg.range_bytes() as u64);
        total_bytes += ranges.iter().map(|(_, l)| *l).sum::<u64>();
        total_files += 1;
        files[idx] = Some(PlannedFile {
            final_path,
            part_path,
            size: e.size,
            sparse: e.allocated.is_some(),
            ranges_done: AtomicU32::new(0),
            ranges,
            mtime_ms: e.mtime_ms,
            attrs: e.attrs,
        });
    }

    // Create symlinks after directories exist. Creation usually requires
    // Developer Mode / SeCreateSymbolicLinkPrivilege on Windows; failures are
    // logged but do not abort the transfer.
    for (link_path, target) in &symlinks {
        if let Err(e) = fsutil::create_symlink(link_path, target) {
            warn!("심볼릭 링크 생성 실패 {}: {e}", link_path.display());
        }
    }

    let total_ranges: usize = files.iter().flatten().map(|f| f.ranges.len()).sum();
    if total_ranges > 2_000_000 {
        bail!("전체 작업 범위가 너무 많습니다. 작업 범위(MiB)를 늘리세요.");
    }

    // Create zero-range files (empty or fully sparse) immediately.
    for plan in files.iter_mut().flatten() {
        if plan.ranges.is_empty() {
            let f = fsutil::open_read_write(&plan.part_path)?;
            if plan.sparse {
                fsutil::set_sparse(&f);
            }
            fsutil::set_len(&f, plan.size)?;
            drop(f);
        }
    }

    // Apply directory metadata after everything else (deepest first). At this
    // point the list may already be unsorted; sort once.
    dirs.sort_by_key(|(p, _, _)| std::cmp::Reverse(p.components().count()));

    let free = fsutil::free_space(download_dir);
    if free > 0 && free < total_bytes {
        bail!(tf!(
            "저장 공간이 부족합니다 (필요 {}, 남음 {})",
            util::fmt_bytes(total_bytes),
            util::fmt_bytes(free)
        ));
    }

    let skip = compress_ranges(&skip_set);
    if skip.len() > 2000 {
        bail!("건너뛸 파일이 너무 많습니다. '동일 파일 건너뛰기'를 끄고 다시 시도하세요.");
    }

    Ok(PlanOutcome {
        root_names,
        files,
        dirs,
        skip,
        total_bytes,
        total_files,
    })
}

fn compress_ranges(set: &HashSet<u32>) -> Vec<crate::proto::SkipRange> {
    let mut v: Vec<u32> = set.iter().copied().collect();
    v.sort_unstable();
    let mut out = Vec::new();
    let mut i = 0;
    while i < v.len() {
        let start = v[i];
        let mut end = start + 1;
        i += 1;
        while i < v.len() && v[i] == end {
            end += 1;
            i += 1;
        }
        out.push(crate::proto::SkipRange { start, end });
    }
    out
}

fn root_file_size(entries: &[Entry], root: usize) -> Option<u64> {
    entries
        .iter()
        .find(|e| e.root as usize == root && e.rel.is_empty() && e.kind == EntryKind::File)
        .map(|e| e.size)
}

fn split_parent(rel: &str) -> (String, String) {
    match rel.rsplit_once('/') {
        Some((parent, name)) => (parent.to_string(), name.to_string()),
        None => (String::new(), rel.to_string()),
    }
}

/// Temporary name next to the target, always within the 255-char component limit.
fn part_path_for(final_path: &Path) -> PathBuf {
    const SUFFIX: &str = ".rwtpart";
    let name = final_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    if name.encode_utf16().count() + SUFFIX.len() <= 255 {
        let mut p = name;
        p.push_str(SUFFIX);
        return final_path.with_file_name(p);
    }
    let mut hash_input = name.clone();
    hash_input.push_str(&final_path.to_string_lossy());
    let hash = xxhash_rust::xxh3::xxh3_64(hash_input.as_bytes());
    let reserved = 1 + 16 + SUFFIX.len();
    let mut base = String::new();
    let mut units = 0usize;
    for ch in name.chars() {
        let u = ch.len_utf16();
        if units + u + reserved > 255 {
            break;
        }
        units += u;
        base.push(ch);
    }
    final_path.with_file_name(format!("{base}.{hash:016x}{SUFFIX}"))
}

fn has_symlink_ancestor(e: &Entry, symlinks: &HashSet<String>) -> bool {
    if e.rel.is_empty() {
        return false;
    }
    let parts: Vec<&str> = e.rel.split('/').collect();
    let mut prefix = String::new();
    for p in parts.iter().take(parts.len().saturating_sub(1)) {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(p);
        if symlinks.contains(&prefix.to_lowercase()) {
            return true;
        }
    }
    false
}

fn is_identical_path(path: &Path, size: u64, mtime_ms: i64) -> bool {
    match fsutil::meta_info(path) {
        Ok(m) => m.size == size && m.mtime_ms.abs_diff(mtime_ms) <= 2000,
        Err(_) => false,
    }
}

fn remove_existing(path: &Path) {
    if fsutil::is_dir(path) {
        let _ = clear_readonly_tree(path);
        let _ = std::fs::remove_dir_all(fsutil::ext_path(path));
    } else {
        fsutil::remove_file_quiet(path);
    }
}

fn clear_readonly_tree(path: &Path) -> std::io::Result<()> {
    let _ = fsutil::clear_readonly(path);
    if fsutil::is_dir(path) {
        for entry in std::fs::read_dir(fsutil::ext_path(path))? {
            let entry = entry?;
            clear_readonly_tree(&entry.path())?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Range {
    seq: u32,
    file_id: u32,
    offset: u64,
    len: u32,
}

struct Session {
    transfer_id: u64,
    peer_pk: [u8; 32],
    #[allow(dead_code)]
    peer_name: String,
    #[allow(dead_code)]
    peer_id: String,
    root_names: Vec<String>,
    plans: Vec<Option<PlannedFile>>,
    skip_list: Vec<crate::proto::SkipRange>,
    dirs: Vec<(PathBuf, i64, u32)>,
    pending: Mutex<VecDeque<Range>>,
    retries: Mutex<HashMap<u32, u32>>,
    remaining: AtomicU64,
    workers: AtomicU32,
    files_done: AtomicU32,
    done_bytes: AtomicU64,
    total_bytes: u64,
    total_files: u32,
    token: [u8; 16],
    canceled: AtomicBool,
    failed: Mutex<Option<String>>,
    notify: Notify,
    cancel_notify: Notify,
    started: Instant,
    #[allow(dead_code)]
    range_bytes: u64,
    #[allow(dead_code)]
    parallel: u16,
    #[allow(dead_code)]
    download_dir: PathBuf,
    benchmark: bool,
}

impl Session {
    #[allow(clippy::too_many_arguments)]
    fn new(
        transfer_id: u64,
        peer_pk: [u8; 32],
        peer_name: String,
        peer_id: String,
        plan: PlanOutcome,
        token: [u8; 16],
        range_bytes: u64,
        parallel: u16,
        download_dir: PathBuf,
        benchmark: bool,
    ) -> Self {
        let mut pending = VecDeque::new();
        let mut seq = 0u32;
        let mut empty_done = 0u32;
        for (file_id, f) in plan.files.iter().enumerate() {
            if let Some(f) = f {
                if f.ranges.is_empty() {
                    empty_done += 1;
                }
                for (offset, len) in &f.ranges {
                    pending.push_back(Range {
                        seq,
                        file_id: file_id as u32,
                        offset: *offset,
                        len: *len as u32,
                    });
                    seq = seq.wrapping_add(1);
                }
            }
        }
        let remaining = pending.len() as u64;
        Self {
            transfer_id,
            peer_pk,
            peer_name,
            peer_id,
            root_names: plan.root_names,
            plans: plan.files,
            skip_list: plan.skip,
            dirs: plan.dirs,
            pending: Mutex::new(pending),
            retries: Mutex::new(HashMap::new()),
            remaining: AtomicU64::new(remaining),
            workers: AtomicU32::new(0),
            files_done: AtomicU32::new(empty_done),
            done_bytes: AtomicU64::new(0),
            total_bytes: plan.total_bytes,
            total_files: plan.total_files,
            token,
            canceled: AtomicBool::new(false),
            failed: Mutex::new(None),
            notify: Notify::new(),
            cancel_notify: Notify::new(),
            started: Instant::now(),
            range_bytes,
            parallel,
            download_dir,
            benchmark,
        }
    }

    /// Pop a queued range without waiting (used to keep grants pipelined).
    fn try_range(&self) -> Option<Range> {
        if self.canceled.load(Ordering::Relaxed) || self.is_failed() {
            return None;
        }
        self.pending.lock().pop_front()
    }

    async fn next_range(&self) -> Option<Range> {
        loop {
            if self.canceled.load(Ordering::Relaxed) || self.is_failed() {
                return None;
            }
            if let Some(r) = self.pending.lock().pop_front() {
                return Some(r);
            }
            if self.remaining.load(Ordering::Relaxed) == 0 {
                return None;
            }
            self.notify.notified().await;
        }
    }

    fn complete_range(&self, r: Range) {
        if let Some(Some(f)) = self.plans.get(r.file_id as usize) {
            let done = f.ranges_done.fetch_add(1, Ordering::Relaxed) + 1;
            if done == f.ranges.len() as u32 {
                self.files_done.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.done_bytes.fetch_add(r.len as u64, Ordering::Relaxed);
        self.remaining.fetch_sub(1, Ordering::Relaxed);
        self.notify.notify_waiters();
    }

    fn retry_range(&self, r: Range) -> bool {
        let mut retries = self.retries.lock();
        let n = retries.entry(r.seq).or_insert(0);
        *n += 1;
        if *n > 3 {
            return false;
        }
        drop(retries);
        self.pending.lock().push_front(r);
        self.notify.notify_waiters();
        true
    }

    fn fail(&self, msg: impl Into<String>) {
        let mut f = self.failed.lock();
        if f.is_none() {
            *f = Some(msg.into());
        }
        drop(f);
        self.canceled.store(true, Ordering::Relaxed);
        self.notify.notify_waiters();
        self.cancel_notify.notify_waiters();
    }

    fn cancel(&self) {
        self.canceled.store(true, Ordering::Relaxed);
        self.notify.notify_waiters();
        self.cancel_notify.notify_waiters();
    }

    fn is_canceled(&self) -> bool {
        self.canceled.load(Ordering::Relaxed)
    }

    fn is_failed(&self) -> bool {
        self.failed.lock().is_some()
    }

    fn is_finished(&self) -> bool {
        self.remaining.load(Ordering::Relaxed) == 0
    }

    fn finish(&self) -> Result<()> {
        if self.benchmark {
            return Ok(());
        }
        for plan in self.plans.iter().flatten() {
            if !fsutil::exists(&plan.part_path) {
                bail!("임시 파일이 없습니다: {}", plan.part_path.display());
            }
            let f = fsutil::open_read_write(&plan.part_path)
                .with_context(|| format!("임시 파일 열기 실패: {}", plan.part_path.display()))?;
            fsutil::set_len(&f, plan.size).ok();
            drop(f);
            fsutil::rename_replace(&plan.part_path, &plan.final_path).with_context(|| {
                format!(
                    "파일 저장 실패: {} -> {}",
                    plan.part_path.display(),
                    plan.final_path.display()
                )
            })?;
            // Apply attributes after the rename: a read-only source file must not
            // block the rename itself.
            fsutil::apply_meta(&plan.final_path, plan.mtime_ms, plan.attrs).ok();
        }
        for (path, mtime, attrs) in &self.dirs {
            fsutil::apply_meta(path, *mtime, *attrs).ok();
        }
        Ok(())
    }

    fn cleanup_failed(&self) {
        if self.benchmark {
            return;
        }
        for plan in self.plans.iter().flatten() {
            fsutil::remove_file_quiet(&plan.part_path);
        }
    }
}

struct WorkerGuard(Arc<Session>);

impl WorkerGuard {
    fn new(session: Arc<Session>) -> Self {
        session.workers.fetch_add(1, Ordering::Relaxed);
        Self(session)
    }
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.0.workers.fetch_sub(1, Ordering::Relaxed);
        self.0.notify.notify_waiters();
    }
}

/// If a worker disappears in the middle of a range (socket error, write error,
/// early return), put the range back so another connection can finish it.
struct RangeLease {
    session: Arc<Session>,
    range: Range,
    armed: bool,
}

impl RangeLease {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RangeLease {
    fn drop(&mut self) {
        if self.armed
            && !self.session.is_canceled()
            && !self.session.is_failed()
            && !self.session.retry_range(self.range)
        {
            self.session
                .fail(tf!("범위 재시도 한도 초과 (seq {})", self.range.seq));
        }
    }
}

// ---------------------------------------------------------------------------
// Data connections
// ---------------------------------------------------------------------------

async fn handle_data(
    conn: Arc<Conn>,
    transfer_id: u64,
    token: [u8; 16],
    plain: bool,
    remote_pk: [u8; 32],
    state: Arc<ServerState>,
) -> Result<()> {
    let session = { state.sessions.lock().get(&transfer_id).cloned() };
    let session = match session {
        Some(s) => s,
        None => {
            warn!("알 수 없는 전송 ID의 데이터 연결: {transfer_id}");
            return Ok(());
        }
    };
    if session.token != token || session.peer_pk != remote_pk {
        bail!("데이터 연결 인증 실패");
    }
    if session.is_canceled() || session.is_failed() {
        bail!("취소된 전송");
    }
    let _guard = WorkerGuard::new(session.clone());
    conn.send_msg(&ControlMsg::DataReady).await?;
    if plain {
        conn.set_plain(true);
    }
    run_worker(conn, session).await
}

/// Aggregate received bytes before one positional write. Larger blocks mean
/// fewer blocking-pool round trips.
const RX_FLUSH_BYTES: usize = 1024 * 1024;

/// How many ranges may be granted ahead on one data connection. The sender
/// still sends them in order, but it never waits a round trip between ranges.
const GRANT_WINDOW: usize = 4;

async fn send_grant(conn: &Conn, range: Range) -> Result<()> {
    conn.send_msg(&ControlMsg::Grant {
        seq: range.seq,
        file_id: range.file_id,
        offset: range.offset,
        len: range.len,
    })
    .await
}

async fn run_worker(conn: Arc<Conn>, session: Arc<Session>) -> Result<()> {
    let mut cache: HashMap<u32, Arc<std::fs::File>> = HashMap::new();
    let mut buf: Vec<u8> = Vec::with_capacity(RX_FLUSH_BYTES + crate::proto::DATA_CHUNK);
    // Pipelined grants: ranges granted but not finished on this connection.
    let mut window: VecDeque<Range> = VecDeque::new();
    let mut leases: Vec<RangeLease> = Vec::new();

    loop {
        // Keep the sender busy: grant up to GRANT_WINDOW ranges ahead.
        if window.is_empty() {
            match session.next_range().await {
                Some(r) => {
                    send_grant(&conn, r).await?;
                    window.push_back(r);
                    leases.push(RangeLease {
                        session: session.clone(),
                        range: r,
                        armed: true,
                    });
                }
                None => {
                    let _ = conn.send_msg(&ControlMsg::NoMoreWork).await;
                    break;
                }
            }
        }
        while window.len() < GRANT_WINDOW {
            let Some(r) = session.try_range() else {
                break;
            };
            send_grant(&conn, r).await?;
            window.push_back(r);
            leases.push(RangeLease {
                session: session.clone(),
                range: r,
                armed: true,
            });
        }

        let range = *window.front().expect("at least one outstanding range");
        let mut received = 0u64;
        let mut hasher = Xxh3::new();
        let mut buf_offset = range.offset;

        loop {
            if session.is_canceled() {
                return Ok(());
            }
            let frame = tokio::select! {
                _ = session.cancel_notify.notified() => {
                    if session.is_canceled() {
                        return Ok(());
                    }
                    continue;
                }
                res = tokio::time::timeout(Duration::from_secs(300), conn.recv_frame_into(&mut buf)) => {
                    match res {
                        Ok(Ok(f)) => f,
                        Ok(Err(e)) => {
                            debug!("데이터 수신 실패: {e:#}");
                            return Ok(());
                        }
                        Err(_) => {
                            debug!("{}", t!("데이터 수신 시간 초과"));
                            return Ok(());
                        }
                    }
                }
            };
            match frame {
                Frame::Data { seq, len } => {
                    if seq != range.seq {
                        session.fail(t!("데이터 순서 오류"));
                        return Ok(());
                    }
                    received += len as u64;
                    if received > range.len as u64 {
                        session.fail(t!("데이터가 예약된 범위를 초과했습니다"));
                        return Ok(());
                    }
                    let start = buf.len() - len;
                    hasher.update(&buf[start..]);
                    if buf.len() >= RX_FLUSH_BYTES {
                        let chunk = std::mem::take(&mut buf);
                        let n = chunk.len() as u64;
                        buf = write_chunk(&session, &mut cache, range.file_id, buf_offset, chunk)
                            .await?;
                        buf_offset += n;
                    }
                }
                Frame::Msg(ControlMsg::RangeDone { seq, hash }) => {
                    if seq != range.seq {
                        session.fail("범위 완료 순서 오류");
                        return Ok(());
                    }
                    if !buf.is_empty() {
                        let chunk = std::mem::take(&mut buf);
                        buf = write_chunk(&session, &mut cache, range.file_id, buf_offset, chunk)
                            .await?;
                    }
                    let ok = received == range.len as u64 && hasher.digest() == hash;
                    if ok {
                        session.complete_range(range);
                    } else if !session.retry_range(range) {
                        session.fail(tf!(
                            "데이터 검증 실패 (offset {}, len {})",
                            range.offset,
                            range.len
                        ));
                    }
                    break;
                }
                Frame::Msg(ControlMsg::RangeFailed { seq, error }) => {
                    if seq == range.seq {
                        session.fail(tf!("송신측 읽기 실패: {}", error));
                    }
                    return Ok(());
                }
                Frame::Msg(ControlMsg::Cancel { .. }) => {
                    session.cancel();
                    return Ok(());
                }
                other => {
                    session.fail(tf!("예상치 못한 데이터 프레임: {}", format!("{other:?}")));
                    return Ok(());
                }
            }
        }

        window.pop_front();
        if let Some(lease) = leases.first_mut() {
            lease.disarm();
        }
        leases.remove(0);
        if session.is_canceled() || session.is_failed() {
            break;
        }
    }
    Ok(())
}

async fn write_chunk(
    session: &Arc<Session>,
    cache: &mut HashMap<u32, Arc<std::fs::File>>,
    file_id: u32,
    offset: u64,
    data: Vec<u8>,
) -> Result<Vec<u8>> {
    if data.is_empty() || session.benchmark {
        let mut data = data;
        data.clear();
        return Ok(data);
    }
    if let std::collections::hash_map::Entry::Vacant(e) = cache.entry(file_id) {
        let plan = session
            .plans
            .get(file_id as usize)
            .and_then(|p| p.as_ref())
            .ok_or_else(|| anyhow!("파일 계획 없음"))?;
        let path = plan.part_path.clone();
        let size = plan.size;
        let sparse = plan.sparse;
        let f = tokio::task::spawn_blocking(move || -> Result<std::fs::File> {
            let f = fsutil::open_read_write(&path)?;
            if sparse {
                fsutil::set_sparse(&f);
            }
            fsutil::set_len(&f, size)?;
            Ok(f)
        })
        .await
        .context("파일 생성 작업 실패")??;
        e.insert(Arc::new(f));
    }
    let f = cache.get(&file_id).unwrap().clone();
    let mut data = tokio::task::spawn_blocking(move || {
        fsutil::write_all_at(&f, &data, offset)?;
        Ok::<Vec<u8>, anyhow::Error>(data)
    })
    .await
    .context("디스크 쓰기 작업 실패")??;
    data.clear();
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_path_length() {
        let long = "a".repeat(255);
        let p = std::env::temp_dir().join(&long);
        let part = part_path_for(&p);
        let name = part.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.encode_utf16().count() <= 255);
        assert!(name.ends_with(".rwtpart"));
        assert_ne!(name, format!("{long}.rwtpart"));

        let short = std::env::temp_dir().join("a.txt");
        assert_eq!(
            part_path_for(&short).file_name().unwrap().to_string_lossy(),
            "a.txt.rwtpart"
        );
    }

    #[test]
    fn skip_ranges() {
        let set: HashSet<u32> = [1, 2, 3, 10, 12].into_iter().collect();
        let r = compress_ranges(&set);
        assert_eq!(r.len(), 3);
        assert_eq!((r[0].start, r[0].end), (1, 4));
        assert_eq!((r[1].start, r[1].end), (10, 11));
        assert_eq!((r[2].start, r[2].end), (12, 13));
    }

    #[test]
    fn rotating_pin_accepts_only_recent_windows() {
        let seed = [3u8; 32];
        let watch = PinWatch {
            seed,
            // 65s in: current window 2, previous window 1 is still accepted.
            started: Instant::now() - Duration::from_secs(65),
        };
        let (pin, secs) = watch.current();
        assert!(secs > 0.0 && secs <= 30.0, "countdown out of range: {secs}");

        let hash = [7u8; 32];
        let proof = crate::identity::pair_proof(&pin, &hash);
        assert!(watch.verify(&hash, &proof));

        let old = crate::identity::derive_pin(&seed, 0);
        let old_proof = crate::identity::pair_proof(&old, &hash);
        assert!(
            !watch.verify(&hash, &old_proof),
            "stale PIN must be rejected"
        );
    }
}

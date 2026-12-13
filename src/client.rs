//! Sender: pair, scan, stream the manifest and push file ranges over N data connections.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;
use tokio::task::JoinSet;
use tracing::{debug, warn};
use xxhash_rust::xxh3;

use crate::config::SharedConfig;
use crate::events::{AppEvent, BenchMetrics, Direction, EventBus, ProgressThrottle, TransferInfo};
use crate::fsutil;
use crate::identity::Identity;
use crate::manifest::{scan, ScanResult};
use crate::noise::{self, Conn};
use crate::proto::{ControlMsg, DeviceInfo, Entry, DATA_CHUNK, PROTO_VERSION};
use crate::util;
use crate::{t, tf};

#[derive(Debug, thiserror::Error)]
pub enum SendError {
    #[error("PIN 필요")]
    PinRequired { peer: String },
    #[error("PIN 불일치: {0}")]
    WrongPin(String),
    #[error("{0:#}")]
    Other(#[from] anyhow::Error),
}

pub struct SendRequest {
    pub addrs: Vec<SocketAddr>,
    pub expected_id: Option<String>,
    pub expected_pk_hex: Option<String>,
    pub paths: Vec<PathBuf>,
    pub pin: Option<String>,
    pub transfer_id: u64,
    /// Request plaintext data after authentication (experimental).
    pub plain: bool,
}

struct Established {
    conn: Conn,
    addr: SocketAddr,
    peer: DeviceInfo,
    accepted_plain: bool,
    paired_now: bool,
}

/// Connect, authenticate (Noise XX), pair if needed, and negotiate the data mode.
#[allow(clippy::too_many_arguments)]
async fn establish(
    identity: &Identity,
    cfg: &SharedConfig,
    addrs: &[SocketAddr],
    expected_id: Option<&str>,
    expected_pk_hex: Option<&str>,
    pin: Option<&str>,
    plain: bool,
    events: &EventBus,
) -> Result<Established, SendError> {
    let mut last_err = None;
    let mut conn_opt = None;
    let mut chosen_addr = None;
    let mut sorted = addrs.to_vec();
    sort_addrs(&mut sorted);
    for addr in &sorted {
        match noise::connect(*addr, identity, Duration::from_secs(3)).await {
            Ok(c) => {
                conn_opt = Some(c);
                chosen_addr = Some(*addr);
                break;
            }
            Err(e) => {
                last_err = Some(e);
            }
        }
    }
    let conn = match conn_opt {
        Some(c) => c,
        None => {
            return Err(anyhow!(
                "{}{}",
                t!("상대 PC에 연결할 수 없습니다"),
                last_err.map(|e| format!(": {e:#}")).unwrap_or_default()
            )
            .into())
        }
    };
    let addr = chosen_addr.expect("address chosen with connection");
    let remote_pk = hex::encode(conn.remote_static);
    if let Some(expected) = expected_id {
        if !expected.is_empty() {
            let actual = util::short_id(&conn.remote_static);
            if *expected != actual {
                return Err(
                    anyhow!(t!("상대 기기 ID와 공개키가 일치하지 않습니다 (보안 경고)")).into(),
                );
            }
        }
    }
    if let Some(expected) = expected_pk_hex {
        if !expected.eq_ignore_ascii_case(&remote_pk) {
            return Err(anyhow!(t!("상대 기기의 공개키가 이전과 다릅니다 (보안 경고)")).into());
        }
    }

    let my_device = {
        let c = cfg.read().unwrap_or_else(|e| e.into_inner());
        DeviceInfo {
            id: identity.id.clone(),
            name: c.device_name.clone(),
            arch: util::arch_label(),
            proto: PROTO_VERSION,
        }
    };
    conn.send_msg(&ControlMsg::Hello {
        device: my_device,
        plain,
    })
    .await
    .context("Hello 전송 실패")?;

    let ack = recv_msg(&conn, Duration::from_secs(20))
        .await
        .context(t!("상대 응답 시간 초과"))?;
    let (ok, error, paired, allow_pairing, peer, accepted_plain) = match ack {
        ControlMsg::HelloAck {
            ok,
            error,
            paired,
            allow_pairing,
            peer,
            plain,
        } => (ok, error, paired, allow_pairing, peer, plain),
        other => return Err(anyhow!("예상치 못한 응답: {other:?}").into()),
    };
    if !ok {
        return Err(
            anyhow!(error.unwrap_or_else(|| t!("상대가 연결을 거부했습니다").into())).into(),
        );
    }
    if let Some(expected) = expected_id {
        if !expected.is_empty() && *expected != peer.id {
            return Err(anyhow!(t!("상대 기기 ID가 일치하지 않습니다")).into());
        }
    }
    if plain && !accepted_plain {
        events.log(
            "warn",
            t!("상대 PC가 평문 데이터를 허용하지 않아 암호화 전송으로 전환합니다"),
        );
    }

    let mut paired_now = false;
    if !paired {
        if !allow_pairing {
            return Err(anyhow!(
                t!("상대 PC에서 새 기기 연결을 허용하지 않았습니다. 상대 PC 설정에서 페어링을 허용하세요.")
            )
            .into());
        }
        let pin = match pin {
            Some(p) if !p.trim().is_empty() => p.trim().to_string(),
            _ => {
                return Err(SendError::PinRequired {
                    peer: peer.name.clone(),
                })
            }
        };
        send_pair_proof(&conn, &pin).await?;
        {
            let mut c = cfg.write().unwrap_or_else(|e| e.into_inner());
            c.add_paired(
                peer.id.clone(),
                hex::encode(conn.remote_static),
                peer.name.clone(),
                peer.arch.clone(),
            );
            let path = crate::config::config_path();
            if let Err(e) = c.save(&path) {
                warn!("설정 저장 실패: {e:#}");
            }
        }
        paired_now = true;
        events.emit(AppEvent::PairingResult {
            peer_name: peer.name.clone(),
            ok: true,
            message: "기기가 등록되었습니다".into(),
        });
    }

    if accepted_plain {
        conn.set_plain(true);
    }

    Ok(Established {
        conn,
        addr,
        peer,
        accepted_plain,
        paired_now,
    })
}

pub async fn send(
    identity: &Identity,
    cfg: SharedConfig,
    req: SendRequest,
    events: EventBus,
    cancel: Arc<AtomicBool>,
) -> Result<(), SendError> {
    let Established {
        conn,
        addr: chosen_addr,
        peer,
        accepted_plain,
        paired_now,
    } = establish(
        identity,
        &cfg,
        &req.addrs,
        req.expected_id.as_deref(),
        req.expected_pk_hex.as_deref(),
        req.pin.as_deref(),
        req.plain,
        &events,
    )
    .await?;

    events.log("info", tf!("스캔 중: {}개 항목", req.paths.len()));
    let scan_cancel = cancel.clone();
    let paths = req.paths.clone();
    let scanned = tokio::task::spawn_blocking(move || scan(&paths, &scan_cancel))
        .await
        .context("스캔 작업 실패")?
        .map_err(SendError::Other)?;
    if cancel.load(Ordering::Relaxed) {
        let _ = conn
            .send_msg(&ControlMsg::Cancel {
                reason: "사용자 취소".into(),
            })
            .await;
        return Err(anyhow!(t!("취소됨")).into());
    }
    if scanned.roots.len() > 128 {
        return Err(anyhow!(t!(
            "한 번에 128개까지만 보낼 수 있습니다. 상위 폴더를 통째로 선택하세요."
        ))
        .into());
    }
    for w in &scanned.warnings {
        events.log("warn", w.clone());
    }
    if paired_now {
        events.log(
            "info",
            format!(
                "페어링 완료: {} · {}",
                peer.name,
                util::fmt_bytes(scanned.total_bytes)
            ),
        );
    }

    let (parallel, range_mb, parallel_range_bytes) = {
        let c = cfg.read().unwrap_or_else(|e| e.into_inner());
        (c.parallel_conns, c.range_mb, c.range_bytes() as u64)
    };
    send_manifest(&conn, req.transfer_id, &scanned, parallel, range_mb)
        .await
        .map_err(SendError::Other)?;

    let plan = recv_msg(&conn, Duration::from_secs(180))
        .await
        .context("수신측 준비 시간 초과")?;
    let (accepted, error, plan_total, plan_files, parallel, token, skip) = match plan {
        ControlMsg::Plan {
            accepted,
            error,
            parallel,
            token,
            total_bytes,
            total_files,
            skip,
            ..
        } => (
            accepted,
            error,
            total_bytes,
            total_files,
            parallel,
            token,
            skip,
        ),
        ControlMsg::Cancel { reason } => {
            return Err(anyhow!("{}: {reason}", t!("상대가 취소했습니다")).into())
        }
        other => return Err(anyhow!("예상치 못한 계획 응답: {other:?}").into()),
    };
    if !accepted {
        return Err(anyhow!(error.unwrap_or_else(|| "수신측이 전송을 거부했습니다".into())).into());
    }

    let skip_set: HashSet<u32> = {
        let mut set = HashSet::new();
        for r in &skip {
            if r.end > r.start {
                for i in r.start..r.end {
                    set.insert(i);
                }
            }
        }
        set
    };
    let sources: Vec<Option<PathBuf>> = scanned
        .entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            if skip_set.contains(&(i as u32)) || e.kind == crate::proto::EntryKind::Dir {
                None
            } else {
                Some(scanned.source_path(e))
            }
        })
        .collect();

    let sample: Vec<String> = scanned
        .roots
        .iter()
        .take(4)
        .map(|r| r.name.clone())
        .collect();
    events.emit(AppEvent::TransferStarted(TransferInfo {
        id: req.transfer_id,
        direction: Direction::Send,
        peer_id: peer.id.clone(),
        peer_name: peer.name.clone(),
        total_bytes: plan_total,
        total_files: plan_files,
        started_ms: util::now_ms(),
        sample,
    }));
    if plan_total == 0 && plan_files == 0 {
        events.log("info", t!("변경된 파일이 없습니다 (동일 파일 건너뜀)"));
    } else {
        events.log(
            "info",
            tf!(
                "전송 시작: {}개 파일 · {} (연결 {}개)",
                plan_files,
                util::fmt_bytes(plan_total),
                parallel
            ),
        );
    }

    let ctx = Arc::new(SendCtx {
        addr: chosen_addr,
        identity: identity.clone(),
        sources,
        sizes: scanned.entries.iter().map(|e| e.size).collect(),
        skip: skip_set,
        token,
        transfer_id: req.transfer_id,
        cancel: cancel.clone(),
        failed: Mutex::new(None),
        plain: accepted_plain,
        max_range: parallel_range_bytes,
    });

    let mut workers = JoinSet::new();
    let n = if plan_total == 0 {
        0
    } else {
        parallel.clamp(1, 32) as usize
    };
    for _ in 0..n {
        let ctx = ctx.clone();
        let cancel = cancel.clone();
        workers.spawn(async move {
            if let Err(e) = data_worker(ctx).await {
                let _ = cancel; // cancel is polled by the control loop
                Err(e)
            } else {
                Ok(())
            }
        });
    }

    let ctrl = control_loop(&conn, &ctx, &events, &scanned, plan_total, plan_files).await;

    // Let workers observe NoMoreWork / cancellation.
    if ctrl.is_err() {
        workers.shutdown().await;
    } else {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !workers.is_empty() {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                workers.shutdown().await;
                break;
            }
            match tokio::time::timeout(left, workers.join_next()).await {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    workers.shutdown().await;
                    break;
                }
            }
        }
    }

    match ctrl {
        Ok(done) => {
            let msg = if plan_total == 0 && plan_files == 0 {
                "건너뜀 (동일 파일)"
            } else {
                "전송 완료"
            };
            events.finished(
                req.transfer_id,
                true,
                msg,
                done.as_deref().map(std::path::Path::new),
                0,
            );
            Ok(())
        }
        Err(e) => {
            if let Some(msg) = ctx.failed.lock().clone() {
                events.log("error", format!("전송 실패: {msg}"));
            }
            Err(SendError::Other(e))
        }
    }
}

/// Prove knowledge of the receiver's (rotating) PIN for this connection.
async fn send_pair_proof(conn: &Conn, pin: &str) -> Result<(), SendError> {
    let proof = crate::identity::pair_proof(pin, &conn.handshake_hash);
    conn.send_msg(&ControlMsg::PairRequest { proof })
        .await
        .context("PIN 인증 요청 실패")?;
    match recv_msg(conn, Duration::from_secs(30))
        .await
        .context("PIN 인증 응답 시간 초과")?
    {
        ControlMsg::PairResult { ok, error } => {
            if ok {
                Ok(())
            } else {
                Err(SendError::WrongPin(
                    error.unwrap_or_else(|| t!("PIN이 올바르지 않습니다").into()),
                ))
            }
        }
        other => Err(anyhow!("PIN 인증 중 예상치 못한 응답: {other:?}").into()),
    }
}

pub struct ConnectRequest {
    pub addrs: Vec<SocketAddr>,
    pub expected_id: Option<String>,
    pub expected_pk_hex: Option<String>,
    pub pin: Option<String>,
    pub connect_id: u64,
}

#[derive(Debug)]
pub struct ConnectOutcome {
    pub peer: DeviceInfo,
    pub paired_now: bool,
}

/// Establish (and pair on first use) a connection without sending files.
pub async fn connect_peer(
    identity: &Identity,
    cfg: SharedConfig,
    req: ConnectRequest,
    events: EventBus,
) -> Result<ConnectOutcome, SendError> {
    let pin = req
        .pin
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string);
    let Established {
        conn,
        peer,
        paired_now,
        ..
    } = establish(
        identity,
        &cfg,
        &req.addrs,
        req.expected_id.as_deref(),
        req.expected_pk_hex.as_deref(),
        pin.as_deref(),
        false,
        &events,
    )
    .await?;

    // An explicit connect always authenticates with the current PIN, even when
    // the key is already paired. The connection state lasts for this app run.
    if !paired_now {
        match &pin {
            Some(pin) => send_pair_proof(&conn, pin).await?,
            None => {
                return Err(SendError::PinRequired {
                    peer: peer.name.clone(),
                })
            }
        }
    }

    conn.send_msg(&ControlMsg::Ping)
        .await
        .context("연결 확인 전송 실패")
        .map_err(SendError::Other)?;
    let reply = recv_msg(&conn, Duration::from_secs(10))
        .await
        .context("연결 확인 응답 시간 초과")
        .map_err(SendError::Other)?;
    match reply {
        ControlMsg::Pong => {}
        other => {
            return Err(SendError::Other(anyhow!(
                "예상치 못한 연결 확인 응답: {other:?}"
            )))
        }
    }
    Ok(ConnectOutcome { peer, paired_now })
}

async fn send_manifest(
    conn: &Conn,
    transfer_id: u64,
    scan: &ScanResult,
    parallel: u16,
    range_mb: u32,
) -> Result<()> {
    conn.send_msg(&ControlMsg::ManifestStart {
        transfer_id,
        roots: scan.roots.clone(),
        parallel,
        range_mb,
    })
    .await?;
    let mut chunk: Vec<Entry> = Vec::with_capacity(256);
    for e in &scan.entries {
        chunk.push(e.clone());
        if chunk.len().is_multiple_of(8) {
            let size = bincode::serialized_size(&chunk)? as usize;
            if size > 45 * 1024 {
                conn.send_msg(&ControlMsg::ManifestChunk {
                    entries: std::mem::take(&mut chunk),
                })
                .await?;
                chunk = Vec::with_capacity(256);
            }
        }
    }
    if !chunk.is_empty() {
        conn.send_msg(&ControlMsg::ManifestChunk { entries: chunk })
            .await?;
    }
    conn.send_msg(&ControlMsg::ManifestEnd {
        total_files: scan.total_files,
        total_bytes: scan.total_bytes,
        total_logical: scan.total_logical,
    })
    .await?;
    Ok(())
}

async fn control_loop(
    conn: &Conn,
    ctx: &Arc<SendCtx>,
    events: &EventBus,
    _scan: &ScanResult,
    total_bytes: u64,
    total_files: u32,
) -> Result<Option<String>> {
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut throttle = ProgressThrottle::new(Duration::from_millis(200));
    let mut cancel_sent = false;
    let mut last_progress = Instant::now();

    loop {
        tokio::select! {
            _ = tick.tick() => {
                let failed = ctx.failed.lock().clone();
                if let Some(err) = failed {
                    if !cancel_sent {
                        cancel_sent = true;
                        let _ = conn.send_msg(&ControlMsg::Cancel { reason: err }).await;
                    }
                }
                if ctx.cancel.load(Ordering::Relaxed) && !cancel_sent {
                    cancel_sent = true;
                    let _ = conn.send_msg(&ControlMsg::Cancel { reason: "사용자 취소".into() }).await;
                }
            }
            msg = tokio::time::timeout(Duration::from_secs(30), conn.recv_msg()) => {
                let msg = match msg {
                    Ok(Ok(m)) => m,
                    Ok(Err(e)) => return Err(anyhow!("제어 연결 오류: {e:#}")),
                    Err(_) => {
                        if let Some(err) = ctx.failed.lock().clone() {
                            return Err(anyhow!("전송 실패: {err}"));
                        }
                        if ctx.cancel.load(Ordering::Relaxed) {
                            return Err(anyhow!("취소됨"));
                        }
                        continue;
                    }
                };
                match msg {
                    ControlMsg::Progress { bytes_done, files_done, total_bytes: tb, total_files: tf } => {
                        last_progress = Instant::now();
                        if throttle.ready() {
                            events.progress(ctx.transfer_id, bytes_done, files_done, tb, tf);
                        }
                    }
                    ControlMsg::Done { ok, error, target_dir, elapsed_ms, bytes } => {
                        if ok {
                            events.progress(ctx.transfer_id, bytes, total_files, total_bytes, total_files);
                            return Ok(Some(target_dir.unwrap_or_default()));
                        } else {
                            let msg = error.unwrap_or_else(|| "상대가 전송을 중단했습니다".into());
                            return Err(anyhow!("{msg} (elapsed {elapsed_ms}ms)"));
                        }
                    }
                    ControlMsg::Cancel { reason } => {
                        return Err(anyhow!(
                            "{}: {reason}",
                            t!("상대가 취소했습니다")
                        ));
                    }
                    other => {
                        debug!("제어 메시지 무시: {other:?}");
                    }
                }
            }
        }
        if last_progress.elapsed() > Duration::from_secs(120) {
            return Err(anyhow!("수신측 응답이 없습니다"));
        }
    }
}

struct SendCtx {
    addr: SocketAddr,
    identity: Identity,
    sources: Vec<Option<PathBuf>>,
    sizes: Vec<u64>,
    skip: HashSet<u32>,
    token: [u8; 16],
    transfer_id: u64,
    cancel: Arc<AtomicBool>,
    failed: Mutex<Option<String>>,
    plain: bool,
    /// Sender-side work range size; a receiver grant may never exceed it.
    max_range: u64,
}

impl SendCtx {
    fn fail(&self, msg: impl Into<String>) {
        let mut f = self.failed.lock();
        if f.is_none() {
            *f = Some(msg.into());
        }
    }
}

async fn data_worker(ctx: Arc<SendCtx>) -> Result<()> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        if ctx.cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        match data_worker_once(&ctx).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                if ctx.cancel.load(Ordering::Relaxed) {
                    return Ok(());
                }
                if attempt >= 3 {
                    ctx.fail(format!("데이터 연결 실패: {e:#}"));
                    return Err(e);
                }
                tokio::time::sleep(Duration::from_millis(300 * attempt as u64)).await;
            }
        }
    }
}

async fn data_worker_once(ctx: &Arc<SendCtx>) -> Result<()> {
    let conn = Arc::new(
        noise::connect(ctx.addr, &ctx.identity, Duration::from_secs(6))
            .await
            .context("데이터 연결 실패")?,
    );
    conn.send_msg(&ControlMsg::DataHello {
        transfer_id: ctx.transfer_id,
        token: ctx.token,
        plain: ctx.plain,
    })
    .await?;
    let ready = recv_msg(&conn, Duration::from_secs(15)).await?;
    match ready {
        ControlMsg::DataReady => {}
        other => bail!("데이터 연결 준비 실패: {other:?}"),
    }
    if ctx.plain {
        conn.set_plain(true);
    }

    let mut cache: HashMap<u32, Arc<std::fs::File>> = HashMap::new();
    let mut spare: Vec<u8> = Vec::new();
    loop {
        if ctx.cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let msg = loop {
            if ctx.cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            match tokio::time::timeout(Duration::from_secs(2), conn.recv_msg()).await {
                Ok(Ok(m)) => break m,
                Ok(Err(e)) => return Err(e),
                Err(_) => continue,
            }
        };
        match msg {
            ControlMsg::Grant {
                seq,
                file_id,
                offset,
                len,
            } => {
                if ctx.skip.contains(&file_id) {
                    bail!("건너뛴 파일에 대한 요청");
                }
                let size = match ctx.sizes.get(file_id as usize) {
                    Some(s) => *s,
                    None => {
                        let _ = conn
                            .send_msg(&ControlMsg::RangeFailed {
                                seq,
                                error: "알 수 없는 파일 ID".into(),
                            })
                            .await;
                        continue;
                    }
                };
                if len == 0
                    || len as u64 > ctx.max_range
                    || offset.saturating_add(len as u64) > size
                {
                    let _ = conn
                        .send_msg(&ControlMsg::RangeFailed {
                            seq,
                            error: "잘못된 범위 요청".into(),
                        })
                        .await;
                    ctx.fail("수신측이 잘못된 범위를 요청했습니다");
                    return Ok(());
                }
                let path = match ctx.sources.get(file_id as usize).and_then(|p| p.clone()) {
                    Some(p) => p,
                    None => {
                        let _ = conn
                            .send_msg(&ControlMsg::RangeFailed {
                                seq,
                                error: "원본 경로를 찾을 수 없습니다".into(),
                            })
                            .await;
                        continue;
                    }
                };
                if let std::collections::hash_map::Entry::Vacant(e) = cache.entry(file_id) {
                    let f = fsutil::open_read(&path)
                        .with_context(|| format!("원본 열기 실패: {}", path.display()))?;
                    e.insert(Arc::new(f));
                }
                let file = cache.get(&file_id).unwrap().clone();
                let end = offset + len as u64;
                let mut pos = offset;
                let mut hasher = xxhash_rust::xxh3::Xxh3::new();
                let mut pending = Some(spawn_read(
                    file.clone(),
                    pos,
                    (end - pos).min(SEND_BLOCK as u64) as usize,
                    std::mem::take(&mut spare),
                ));

                while let Some(handle) = pending.take() {
                    if ctx.cancel.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    let (data, res) = handle.await.context("파일 읽기 작업 실패")?;
                    if let Err(e) = res {
                        let _ = conn
                            .send_msg(&ControlMsg::RangeFailed {
                                seq,
                                error: format!("{e:#}"),
                            })
                            .await;
                        spare = data;
                        break;
                    }
                    pos += data.len() as u64;
                    // Start the next block before sending this one so a cold
                    // cache or slow disk is hidden behind the network write.
                    if pos < end {
                        let n = (end - pos).min(SEND_BLOCK as u64) as usize;
                        pending =
                            Some(spawn_read(file.clone(), pos, n, std::mem::take(&mut spare)));
                    }
                    hasher.update(&data);
                    for chunk in data.chunks(DATA_CHUNK) {
                        conn.send_data(seq, chunk).await?;
                    }
                    spare = data;
                }

                if pos < end {
                    // The range failed; the receiver was told why.
                    continue;
                }
                conn.send_msg(&ControlMsg::RangeDone {
                    seq,
                    hash: hasher.digest(),
                })
                .await?;
            }
            ControlMsg::NoMoreWork => return Ok(()),
            ControlMsg::Cancel { .. } => return Ok(()),
            other => bail!("예상치 못한 데이터 메시지: {other:?}"),
        }
    }
}

/// Size of one read block. Small enough to keep latency/memory low, large
/// enough to amortize the blocking-pool hop.
const SEND_BLOCK: usize = 2 * 1024 * 1024;

fn spawn_read(
    file: Arc<std::fs::File>,
    offset: u64,
    len: usize,
    mut buf: Vec<u8>,
) -> tokio::task::JoinHandle<(Vec<u8>, std::io::Result<()>)> {
    tokio::task::spawn_blocking(move || {
        if buf.len() < len {
            buf.resize(len, 0);
        } else {
            buf.truncate(len);
        }
        let res = fsutil::read_exact_at(&file, &mut buf[..len], offset);
        (buf, res)
    })
}

async fn recv_msg(conn: &Conn, timeout: Duration) -> Result<ControlMsg> {
    match tokio::time::timeout(timeout, conn.recv_msg()).await {
        Ok(Ok(m)) => Ok(m),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(anyhow!("응답 시간 초과")),
    }
}

fn sort_addrs(addrs: &mut [SocketAddr]) {
    // Keep the discovery order (UDP source first) but push unreachable link-local
    // addresses to the end.
    addrs.sort_by_key(|a| match a {
        SocketAddr::V4(v4) => {
            let ip = v4.ip();
            if ip.is_link_local() || ip.is_unspecified() {
                1
            } else {
                0
            }
        }
        SocketAddr::V6(v6) => {
            if v6.ip().is_unicast_link_local() || v6.ip().is_unspecified() {
                1
            } else {
                0
            }
        }
    });
}

pub struct BenchRequest {
    pub addrs: Vec<SocketAddr>,
    pub expected_id: Option<String>,
    pub expected_pk_hex: Option<String>,
    pub plain: bool,
    pub bytes: u64,
    pub parallel: u16,
    pub range_mb: u32,
    pub bench_id: u64,
}

struct BenchCtx {
    addr: SocketAddr,
    identity: Identity,
    token: [u8; 16],
    bench_id: u64,
    plain: bool,
    cancel: Arc<AtomicBool>,
}

/// Run an in-memory transport benchmark against a paired peer.
/// The receiver discards all bytes (no disk writes).
pub async fn benchmark(
    identity: &Identity,
    cfg: crate::config::SharedConfig,
    req: BenchRequest,
    events: EventBus,
    cancel: Arc<AtomicBool>,
) -> Result<BenchMetrics> {
    let (conn, chosen_addr) = connect_any(&req.addrs, identity, Duration::from_secs(4))
        .await
        .context("벤치마크 대상에 연결할 수 없습니다")?;
    if let Some(expected) = &req.expected_id {
        if !expected.is_empty() && *expected != util::short_id(&conn.remote_static) {
            bail!("상대 기기 ID가 일치하지 않습니다");
        }
    }
    if let Some(expected) = &req.expected_pk_hex {
        if !expected.eq_ignore_ascii_case(&hex::encode(conn.remote_static)) {
            bail!(t!("상대 기기 공개키가 이전과 다릅니다"));
        }
    }

    let device = {
        let c = cfg.read().unwrap_or_else(|e| e.into_inner());
        DeviceInfo {
            id: identity.id.clone(),
            name: c.device_name.clone(),
            arch: util::arch_label(),
            proto: PROTO_VERSION,
        }
    };
    conn.send_msg(&ControlMsg::Hello {
        device,
        plain: req.plain,
    })
    .await?;
    let ack = recv_msg(&conn, Duration::from_secs(15)).await?;
    let (paired, accepted_plain, peer) = match ack {
        ControlMsg::HelloAck {
            ok,
            error,
            paired,
            plain,
            peer,
            ..
        } => {
            if !ok {
                bail!(error.unwrap_or_else(|| "상대가 연결을 거부했습니다".into()));
            }
            (paired, plain, peer)
        }
        other => bail!("예상치 못한 응답: {other:?}"),
    };
    if !paired {
        bail!(t!("벤치마크는 PIN 페어링된 기기에서만 실행할 수 있습니다. 먼저 파일을 한 번 전송해 페어링하세요."));
    }
    if req.plain && !accepted_plain {
        bail!(t!(
            "상대 PC가 평문 데이터를 허용하지 않습니다 (설정 → 평문 허용)"
        ));
    }
    if accepted_plain {
        conn.set_plain(true);
    }
    let _ = peer;

    conn.send_msg(&ControlMsg::BenchRequest {
        bench_id: req.bench_id,
        bytes: req.bytes,
        parallel: req.parallel,
        range_mb: req.range_mb,
        plain: accepted_plain,
    })
    .await?;
    let plan = recv_msg(&conn, Duration::from_secs(30)).await?;
    let (token, parallel, total_bytes, plan_plain) = match plan {
        ControlMsg::BenchPlan {
            accepted,
            error,
            plain,
            parallel,
            total_bytes,
            token,
            ..
        } => {
            if !accepted {
                bail!(error.unwrap_or_else(|| "상대가 벤치마크를 거부했습니다".into()));
            }
            (token, parallel.max(1), total_bytes, plain)
        }
        other => bail!("예상치 못한 계획 응답: {other:?}"),
    };

    let ctx = Arc::new(BenchCtx {
        addr: chosen_addr,
        identity: identity.clone(),
        token,
        bench_id: req.bench_id,
        plain: plan_plain,
        cancel: cancel.clone(),
    });
    let n = parallel.clamp(1, 32) as usize;
    events.emit(AppEvent::BenchStarted {
        bench_id: req.bench_id,
        plain: plan_plain,
        parallel: parallel.clamp(1, 32),
        range_mb: req.range_mb,
        total_bytes,
    });
    let start = Instant::now();
    let mut workers = JoinSet::new();
    for _ in 0..n {
        let ctx = ctx.clone();
        workers.spawn(async move { bench_worker(ctx).await });
    }

    let mut tick = tokio::time::interval(Duration::from_millis(200));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let result = loop {
        tokio::select! {
            _ = tick.tick() => {
                if cancel.load(Ordering::Relaxed) {
                    let _ = conn.send_msg(&ControlMsg::Cancel { reason: "벤치마크 취소".into() }).await;
                    break Err(anyhow!("취소됨"));
                }
            }
            msg = tokio::time::timeout(Duration::from_secs(120), conn.recv_msg()) => {
                let msg = match msg {
                    Ok(Ok(m)) => m,
                    Ok(Err(e)) => break Err(anyhow!("벤치마크 제어 연결 오류: {e:#}")),
                    Err(_) => break Err(anyhow!("벤치마크 응답 시간 초과")),
                };
                match msg {
                    ControlMsg::Progress { bytes_done, total_bytes, .. } => {
                        events.emit(AppEvent::BenchProgress {
                            bench_id: req.bench_id,
                            bytes_done,
                            total_bytes,
                        });
                    }
                    ControlMsg::Done { ok, error, bytes, .. } => {
                        if ok {
                            let elapsed = start.elapsed();
                            let elapsed_ms = elapsed.as_millis() as u64;
                            let bytes = if bytes > 0 { bytes } else { total_bytes };
                            let secs = elapsed.as_secs_f64().max(0.001);
                            break Ok(BenchMetrics {
                                bench_id: req.bench_id,
                                plain: plan_plain,
                                parallel: parallel.clamp(1, 32),
                                range_mb: req.range_mb,
                                bytes,
                                elapsed_ms,
                                throughput_bps: bytes as f64 / secs,
                            });
                        }
                        break Err(anyhow!(error.unwrap_or_else(|| "벤치마크 실패".into())));
                    }
                    _ => {}
                }
            }
        }
    };
    workers.shutdown().await;
    result
}

async fn bench_worker(ctx: Arc<BenchCtx>) -> Result<()> {
    let conn = Arc::new(
        noise::connect(ctx.addr, &ctx.identity, Duration::from_secs(6))
            .await
            .context("벤치마크 데이터 연결 실패")?,
    );
    conn.send_msg(&ControlMsg::DataHello {
        transfer_id: ctx.bench_id,
        token: ctx.token,
        plain: ctx.plain,
    })
    .await?;
    match recv_msg(&conn, Duration::from_secs(15)).await? {
        ControlMsg::DataReady => {}
        other => bail!("벤치마크 데이터 준비 실패: {other:?}"),
    }
    if ctx.plain {
        conn.set_plain(true);
    }
    loop {
        if ctx.cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let msg = loop {
            if ctx.cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            match tokio::time::timeout(Duration::from_secs(2), conn.recv_msg()).await {
                Ok(Ok(m)) => break m,
                Ok(Err(e)) => return Err(e),
                Err(_) => continue,
            }
        };
        match msg {
            ControlMsg::Grant { seq, len, .. } => {
                // Stream zero blocks instead of allocating the whole range.
                let zeros = vec![0u8; SEND_BLOCK.min(len as usize)];
                let mut hasher = xxh3::Xxh3::new();
                let mut remaining = len as u64;
                while remaining > 0 {
                    let n = remaining.min(SEND_BLOCK as u64) as usize;
                    hasher.update(&zeros[..n]);
                    for chunk in zeros[..n].chunks(DATA_CHUNK) {
                        conn.send_data(seq, chunk).await?;
                    }
                    remaining -= n as u64;
                }
                conn.send_msg(&ControlMsg::RangeDone {
                    seq,
                    hash: hasher.digest(),
                })
                .await?;
            }
            ControlMsg::NoMoreWork => return Ok(()),
            ControlMsg::Cancel { .. } => return Ok(()),
            other => bail!("벤치마크 데이터 중 예상치 못한 메시지: {other:?}"),
        }
    }
}

async fn connect_any(
    addrs: &[SocketAddr],
    identity: &Identity,
    timeout: Duration,
) -> Result<(Conn, SocketAddr)> {
    let mut list = addrs.to_vec();
    sort_addrs(&mut list);
    let mut last_err = None;
    for addr in list {
        match noise::connect(addr, identity, timeout).await {
            Ok(c) => return Ok((c, addr)),
            Err(e) => last_err = Some(e),
        }
    }
    bail!(
        "연결할 수 없습니다{}",
        last_err.map(|e| format!(": {e:#}")).unwrap_or_default()
    )
}

/// Connect, perform the Noise handshake and ask for the remote device info.
/// Used by the "connect by IP" dialog. Does not pair or transfer anything.
pub async fn probe(
    addr: SocketAddr,
    identity: &Identity,
) -> Result<(DeviceInfo, [u8; 32]), SendError> {
    let conn = noise::connect(addr, identity, Duration::from_secs(6))
        .await
        .map_err(SendError::Other)?;
    let device = DeviceInfo {
        id: identity.id.clone(),
        name: util::default_device_name(),
        arch: util::arch_label(),
        proto: PROTO_VERSION,
    };
    conn.send_msg(&ControlMsg::Hello {
        device,
        plain: false,
    })
    .await
    .map_err(|e| SendError::Other(e.context("Hello 전송 실패")))?;
    let ack = recv_msg(&conn, Duration::from_secs(15))
        .await
        .map_err(SendError::Other)?;
    match ack {
        ControlMsg::HelloAck { peer, .. } => {
            if peer.id != util::short_id(&conn.remote_static) {
                return Err(SendError::Other(anyhow!(
                    "기기 ID와 공개키가 일치하지 않습니다"
                )));
            }
            Ok((peer, conn.remote_static))
        }
        other => Err(SendError::Other(anyhow!("예상치 못한 응답: {other:?}"))),
    }
}

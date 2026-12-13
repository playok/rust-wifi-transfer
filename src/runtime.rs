//! Background network runtime shared by the GUI and CLI.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

use parking_lot::Mutex;
use tokio::sync::mpsc;

use crate::client::{self, BenchRequest, SendError, SendRequest};
use crate::config::SharedConfig;
use crate::discovery::{with_pairing, Discovery};
use crate::events::{AppEvent, EventBus, PeerInfo};
use crate::identity::Identity;
use crate::server::{self, ServerHandle};
use crate::util;
use crate::{t, tf};

#[derive(Debug)]
pub enum Command {
    Send {
        addrs: Vec<SocketAddr>,
        peer_id: String,
        peer_pk: Option<String>,
        paths: Vec<PathBuf>,
        pin: Option<String>,
        transfer_id: u64,
        plain: bool,
    },
    Cancel(u64),
    Benchmark {
        addrs: Vec<SocketAddr>,
        peer_id: String,
        peer_pk: Option<String>,
        plain: bool,
        bytes: u64,
        parallel: u16,
        range_mb: u32,
        bench_id: u64,
    },
    Probe {
        addr: SocketAddr,
    },
    /// Pair / verify a peer from the device list without sending files.
    Connect {
        addrs: Vec<SocketAddr>,
        peer_id: String,
        peer_pk: Option<String>,
        pin: Option<String>,
        connect_id: u64,
    },
    Restart,
    Shutdown,
}

#[derive(Clone, Default)]
pub struct RuntimeInfo {
    pub pin: Arc<RwLock<Option<String>>>,
    /// Seconds until the PIN rotates (30 second window, fractional for the ring).
    pub pin_secs: Arc<RwLock<Option<f32>>>,
    pub addr: Arc<RwLock<Option<SocketAddr>>>,
    pub error: Arc<RwLock<Option<String>>>,
}

pub struct RuntimeHandle {
    tx: mpsc::UnboundedSender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl RuntimeHandle {
    pub fn send(&self, cmd: Command) -> bool {
        self.tx.send(cmd).is_ok()
    }

    pub fn stop(mut self) {
        let _ = self.tx.send(Command::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for RuntimeHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
        // Do not block process exit on in-flight transfers.
        self.thread.take();
    }
}

pub fn start(
    identity: Identity,
    cfg: SharedConfig,
    events: EventBus,
) -> (RuntimeHandle, RuntimeInfo) {
    let (tx, rx) = mpsc::unbounded_channel();
    let info = RuntimeInfo::default();
    let info_thread = info.clone();
    let thread = std::thread::Builder::new()
        .name("rwifi-net".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("rwifi-io")
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    events.log("error", format!("{}: {e}", t!("네트워크 런타임 생성 실패")));
                    return;
                }
            };
            rt.block_on(net_main(identity, cfg, events, info_thread, rx));
        })
        .expect("spawn network thread");
    (
        RuntimeHandle {
            tx,
            thread: Some(thread),
        },
        info,
    )
}

async fn net_main(
    identity: Identity,
    cfg: SharedConfig,
    events: EventBus,
    info: RuntimeInfo,
    mut rx: mpsc::UnboundedReceiver<Command>,
) {
    let mut services = start_services(&identity, &cfg, &events, &info).await;
    let mut inbox = match crate::inbox::start(crate::config::inbox_path(), events.clone()).await {
        Ok(h) => Some(h),
        Err(e) => {
            events.log(
                "warn",
                format!(
                    "{}: {e:#}",
                    t!("탐색기 '보내기' 수신을 시작하지 못했습니다")
                ),
            );
            None
        }
    };
    let cancels: Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>> = Arc::new(Mutex::new(HashMap::new()));
    let mut pin_ticker = Arc::new(AtomicBool::new(false));
    spawn_pin_ticker(&services.0, &info, &pin_ticker);

    while let Some(cmd) = rx.recv().await {
        match cmd {
            Command::Send {
                addrs,
                peer_id,
                peer_pk,
                paths,
                pin,
                transfer_id,
                plain,
            } => {
                if addrs.is_empty() {
                    events.log("error", t!("상대 주소를 찾을 수 없습니다"));
                    continue;
                }
                let cancel = Arc::new(AtomicBool::new(false));
                cancels.lock().insert(transfer_id, cancel.clone());
                let identity = identity.clone();
                let cfg = cfg.clone();
                let events = events.clone();
                let cancels = cancels.clone();
                tokio::spawn(async move {
                    let req = SendRequest {
                        addrs,
                        expected_id: Some(peer_id),
                        expected_pk_hex: peer_pk,
                        paths,
                        pin,
                        transfer_id,
                        plain,
                    };
                    let res = client::send(&identity, cfg, req, events.clone(), cancel).await;
                    cancels.lock().remove(&transfer_id);
                    match res {
                        Ok(()) => {}
                        Err(SendError::PinRequired { peer }) => {
                            events.emit(AppEvent::PinRequired {
                                transfer_id,
                                peer_name: peer,
                            });
                        }
                        Err(SendError::WrongPin(message)) => {
                            events.emit(AppEvent::PinRejected {
                                transfer_id,
                                message,
                            });
                        }
                        Err(SendError::Other(e)) => {
                            events.log("error", format!("{}: {e:#}", t!("전송 실패")));
                            events.finished(transfer_id, false, format!("{e:#}"), None, 0);
                        }
                    }
                });
            }
            Command::Cancel(id) => {
                if let Some(c) = cancels.lock().get(&id) {
                    c.store(true, Ordering::Relaxed);
                }
                if let Some(server) = &services.0 {
                    server.cancel(id);
                }
            }
            Command::Benchmark {
                addrs,
                peer_id,
                peer_pk,
                plain,
                bytes,
                parallel,
                range_mb,
                bench_id,
            } => {
                if addrs.is_empty() {
                    events.emit(AppEvent::BenchFinished {
                        bench_id,
                        ok: false,
                        message: t!("상대 주소를 찾을 수 없습니다").into(),
                        metrics: None,
                    });
                    continue;
                }
                let cancel = Arc::new(AtomicBool::new(false));
                cancels.lock().insert(bench_id, cancel.clone());
                let identity = identity.clone();
                let cfg = cfg.clone();
                let events = events.clone();
                let cancels = cancels.clone();
                tokio::spawn(async move {
                    let req = BenchRequest {
                        addrs,
                        expected_id: Some(peer_id),
                        expected_pk_hex: peer_pk,
                        plain,
                        bytes,
                        parallel,
                        range_mb,
                        bench_id,
                    };
                    let res = client::benchmark(&identity, cfg, req, events.clone(), cancel).await;
                    cancels.lock().remove(&bench_id);
                    match res {
                        Ok(metrics) => {
                            events.emit(AppEvent::BenchFinished {
                                bench_id,
                                ok: true,
                                message: t!("측정 완료").into(),
                                metrics: Some(metrics),
                            });
                        }
                        Err(e) => {
                            events.emit(AppEvent::BenchFinished {
                                bench_id,
                                ok: false,
                                message: format!("{e:#}"),
                                metrics: None,
                            });
                        }
                    }
                });
            }
            Command::Connect {
                addrs,
                peer_id,
                peer_pk,
                pin,
                connect_id,
            } => {
                if addrs.is_empty() {
                    events.emit(AppEvent::ConnectFinished {
                        connect_id,
                        peer_id,
                        ok: false,
                        message: "상대 주소를 찾을 수 없습니다".into(),
                    });
                    continue;
                }
                let identity = identity.clone();
                let cfg = cfg.clone();
                let events = events.clone();
                let event_peer_id = peer_id.clone();
                tokio::spawn(async move {
                    let req = client::ConnectRequest {
                        addrs,
                        expected_id: Some(peer_id),
                        expected_pk_hex: peer_pk,
                        pin,
                        connect_id,
                    };
                    match client::connect_peer(&identity, cfg, req, events.clone()).await {
                        Ok(outcome) => {
                            events.emit(AppEvent::ConnectFinished {
                                connect_id,
                                peer_id: event_peer_id,
                                ok: true,
                                message: if outcome.paired_now {
                                    tf!("{} 연결 및 페어링 완료", outcome.peer.name)
                                } else {
                                    tf!("{} 연결됨", outcome.peer.name)
                                },
                            });
                        }
                        Err(SendError::PinRequired { peer }) => {
                            events.emit(AppEvent::ConnectPinRequired {
                                connect_id,
                                peer_name: peer,
                            });
                        }
                        Err(SendError::WrongPin(message)) => {
                            events.emit(AppEvent::ConnectPinRejected {
                                connect_id,
                                message,
                            });
                        }
                        Err(SendError::Other(e)) => {
                            events.emit(AppEvent::ConnectFinished {
                                connect_id,
                                peer_id: event_peer_id,
                                ok: false,
                                message: format!("{e:#}"),
                            });
                        }
                    }
                });
            }
            Command::Probe { addr } => {
                let identity = identity.clone();
                let cfg = cfg.clone();
                let events = events.clone();
                tokio::spawn(async move {
                    match client::probe(addr, &identity).await {
                        Ok((dev, pk)) => {
                            let mut peer = PeerInfo {
                                id: dev.id,
                                name: dev.name,
                                arch: dev.arch,
                                addrs: vec![addr],
                                paired: false,
                                fingerprint: Some(util::fingerprint(&pk)),
                                pk_hex: Some(hex::encode(pk)),
                                last_seen_ms: util::now_ms(),
                                mdns: false,
                                udp: false,
                            };
                            peer = with_pairing(peer, &cfg);
                            events.peer(&peer);
                            events.log("info", t!("수동 주소로 PC를 찾았습니다"));
                        }
                        Err(e) => {
                            events.log("error", format!("{}: {e:#}", t!("수동 연결 실패")));
                        }
                    }
                });
            }
            Command::Restart => {
                pin_ticker.store(true, Ordering::Relaxed);
                if let Some(server) = services.0.take() {
                    server.stop();
                    server.join();
                }
                if let Some(disc) = services.1.take() {
                    tokio::task::spawn_blocking(move || drop(disc)).await.ok();
                }
                services = start_services(&identity, &cfg, &events, &info).await;
                pin_ticker = Arc::new(AtomicBool::new(false));
                spawn_pin_ticker(&services.0, &info, &pin_ticker);
            }
            Command::Shutdown => {
                inbox.take();
                break;
            }
        }
    }

    inbox.take();
    if let Some(server) = services.0.take() {
        server.stop();
        server.join();
    }
    if let Some(disc) = services.1.take() {
        tokio::task::spawn_blocking(move || drop(disc)).await.ok();
    }
}

/// Refresh the displayed PIN (and its countdown) while the receiver runs.
fn spawn_pin_ticker(
    server: &Option<server::ServerHandle>,
    info: &RuntimeInfo,
    stop: &Arc<AtomicBool>,
) {
    let Some(server) = server else {
        return;
    };
    let watch = server.pin_watch();
    let info = info.clone();
    let stop = stop.clone();
    tokio::spawn(async move {
        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let (pin, secs) = watch.current();
            *info.pin.write().unwrap_or_else(|e| e.into_inner()) = Some(pin);
            *info.pin_secs.write().unwrap_or_else(|e| e.into_inner()) = Some(secs);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
}

async fn start_services(
    identity: &Identity,
    cfg: &SharedConfig,
    events: &EventBus,
    info: &RuntimeInfo,
) -> (Option<ServerHandle>, Option<Discovery>) {
    let port = {
        let c = cfg.read().unwrap_or_else(|e| e.into_inner());
        c.port
    };
    let bind = SocketAddr::from(([0u8, 0, 0, 0], port));
    let server = match server::start(bind, identity.clone(), cfg.clone(), events.clone()).await {
        Ok(h) => {
            let (pin, secs) = h.pin_watch().current();
            *info.pin.write().unwrap_or_else(|e| e.into_inner()) = Some(pin);
            *info.pin_secs.write().unwrap_or_else(|e| e.into_inner()) = Some(secs);
            *info.addr.write().unwrap_or_else(|e| e.into_inner()) = Some(h.addr);
            *info.error.write().unwrap_or_else(|e| e.into_inner()) = None;
            Some(h)
        }
        Err(e) => {
            *info.pin.write().unwrap_or_else(|e| e.into_inner()) = None;
            *info.pin_secs.write().unwrap_or_else(|e| e.into_inner()) = None;
            *info.error.write().unwrap_or_else(|e| e.into_inner()) = Some(format!(
                "{} (port {port}): {e:#}",
                t!("수신을 시작할 수 없습니다")
            ));
            events.log(
                "error",
                format!(
                    "{} (port {port}): {e:#}",
                    t!("수신 서버를 시작하지 못했습니다")
                ),
            );
            None
        }
    };
    let discovery = match Discovery::start(identity, cfg.clone(), events.clone()) {
        Ok(d) => Some(d),
        Err(e) => {
            events.log(
                "warn",
                format!("{}: {e:#}", t!("기기 검색을 시작하지 못했습니다")),
            );
            None
        }
    };
    (server, discovery)
}

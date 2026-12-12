use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};

use crate::util;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Send,
    Receive,
}

impl Direction {
    pub fn label(self) -> &'static str {
        match self {
            Direction::Send => "보내는 중",
            Direction::Receive => "받는 중",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PeerInfo {
    pub id: String,
    pub name: String,
    pub arch: String,
    pub addrs: Vec<std::net::SocketAddr>,
    pub paired: bool,
    /// Fingerprint of the pinned public key, when paired.
    pub fingerprint: Option<String>,
    /// Static public key (hex), when known (manual probe / paired record).
    pub pk_hex: Option<String>,
    pub last_seen_ms: u64,
    pub mdns: bool,
    pub udp: bool,
}

#[derive(Clone, Debug)]
pub struct TransferInfo {
    pub id: u64,
    pub direction: Direction,
    pub peer_id: String,
    pub peer_name: String,
    pub total_bytes: u64,
    pub total_files: u32,
    pub started_ms: u64,
    /// First few entry names, for display.
    pub sample: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct BenchMetrics {
    pub bench_id: u64,
    pub plain: bool,
    pub parallel: u16,
    pub range_mb: u32,
    pub bytes: u64,
    pub elapsed_ms: u64,
    pub throughput_bps: f64,
}

#[derive(Clone, Debug)]
pub enum AppEvent {
    PeerUpsert(PeerInfo),
    PeerRemove(String),
    Pin(String),
    TransferStarted(TransferInfo),
    TransferProgress {
        id: u64,
        bytes_done: u64,
        files_done: u32,
        total_bytes: u64,
        total_files: u32,
    },
    TransferFinished {
        id: u64,
        ok: bool,
        message: String,
        target_dir: Option<std::path::PathBuf>,
        elapsed_ms: u64,
    },
    PairingResult {
        peer_name: String,
        ok: bool,
        message: String,
    },
    PinRequired {
        transfer_id: u64,
        peer_name: String,
    },
    PinRejected {
        transfer_id: u64,
        message: String,
    },
    /// A peer-list connect attempt needs the PIN of an unpaired receiver.
    ConnectPinRequired {
        connect_id: u64,
        peer_name: String,
    },
    ConnectPinRejected {
        connect_id: u64,
        message: String,
    },
    /// A peer authenticated with this PC's PIN (inbound connect).
    PeerConnected {
        peer_id: String,
        peer_name: String,
    },
    /// Peer-list connect finished (pairing included on first use).
    ConnectFinished {
        connect_id: u64,
        peer_id: String,
        ok: bool,
        message: String,
    },
    /// Paths handed over by Explorer's "Send to" menu via the local inbox.
    QueuedPaths(Vec<std::path::PathBuf>),
    BenchStarted {
        bench_id: u64,
        plain: bool,
        parallel: u16,
        range_mb: u32,
        total_bytes: u64,
    },
    BenchProgress {
        bench_id: u64,
        bytes_done: u64,
        total_bytes: u64,
    },
    BenchFinished {
        bench_id: u64,
        ok: bool,
        message: String,
        metrics: Option<BenchMetrics>,
    },
    Log {
        level: String,
        message: String,
    },
}

/// Cheap cloneable event sink. The UI drains this with `try_recv`.
#[derive(Clone)]
pub struct EventBus {
    tx: Sender<AppEvent>,
}

impl EventBus {
    pub fn new() -> (Self, Receiver<AppEvent>) {
        let (tx, rx) = mpsc::channel();
        (Self { tx }, rx)
    }

    pub fn emit(&self, event: AppEvent) {
        let _ = self.tx.send(event);
    }

    pub fn log(&self, level: &str, message: impl Into<String>) {
        self.emit(AppEvent::Log {
            level: level.to_string(),
            message: message.into(),
        });
    }

    pub fn peer(&self, p: &PeerInfo) {
        self.emit(AppEvent::PeerUpsert(p.clone()));
    }

    pub fn finished(
        &self,
        id: u64,
        ok: bool,
        message: impl Into<String>,
        target_dir: Option<&Path>,
        elapsed_ms: u64,
    ) {
        self.emit(AppEvent::TransferFinished {
            id,
            ok,
            message: message.into(),
            target_dir: target_dir.map(|p| p.to_path_buf()),
            elapsed_ms,
        });
    }

    pub fn progress(
        &self,
        id: u64,
        bytes_done: u64,
        files_done: u32,
        total_bytes: u64,
        total_files: u32,
    ) {
        self.emit(AppEvent::TransferProgress {
            id,
            bytes_done,
            files_done,
            total_bytes,
            total_files,
        });
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new().0
    }
}

/// Small helper for throttled UI progress events.
pub struct ProgressThrottle {
    last: std::time::Instant,
    interval: std::time::Duration,
}

impl ProgressThrottle {
    pub fn new(interval: std::time::Duration) -> Self {
        Self {
            last: std::time::Instant::now() - interval,
            interval,
        }
    }

    pub fn ready(&mut self) -> bool {
        if self.last.elapsed() >= self.interval {
            self.last = std::time::Instant::now();
            true
        } else {
            false
        }
    }
}

pub fn now_label() -> String {
    let ms = util::now_ms();
    let secs = (ms / 1000) % 86_400;
    format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

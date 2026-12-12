use std::path::Path;

/// Maximum entry count accepted in a single manifest. Keeps receiver memory bounded.
pub const MAX_MANIFEST_ENTRIES: usize = 2_000_000;

/// Plaintext chunk size for data messages: the largest payload that fits a
/// Noise frame after the 16 byte tag, the 8 byte safety margin in `send`, and
/// the 5 byte data header (`kind` + `seq`).
pub const DATA_CHUNK: usize = 65_506;

/// Maximum serialized control message size (must stay below the Noise limit).
pub const MAX_CONTROL_MSG: usize = 60 * 1024;

/// Default size of a work range handed to one data connection.
pub const DEFAULT_RANGE_BYTES: u32 = 8 * 1024 * 1024;

pub const PROTO_VERSION: u16 = 5;

pub const SERVICE_TYPE: &str = "_rustwifi._tcp.local.";
pub const UDP_DISCOVERY_PORT: u16 = 45898;
pub const DEFAULT_TCP_PORT: u16 = 45899;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub arch: String,
    pub proto: u16,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct RootInfo {
    pub name: String,
    pub kind: EntryKind,
    pub mtime_ms: i64,
    pub attrs: u32,
    pub link: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug)]
pub struct Extent {
    pub offset: u64,
    pub len: u64,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Entry {
    /// Index into `roots`.
    pub root: u32,
    /// Path inside the root, `/` separated, empty for a root file/symlink.
    pub rel: String,
    pub kind: EntryKind,
    pub size: u64,
    pub mtime_ms: i64,
    pub ctime_ms: i64,
    pub attrs: u32,
    pub link: Option<String>,
    /// Allocated extents for sparse files. `None` means "not sparse, send everything".
    pub allocated: Option<Vec<Extent>>,
}

impl Entry {
    /// Bytes actually sent over the wire for this entry.
    pub fn transfer_len(&self) -> u64 {
        match &self.allocated {
            Some(v) => v.iter().map(|e| e.len).sum(),
            None => self.size,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug)]
pub struct SkipRange {
    pub start: u32,
    /// Exclusive.
    pub end: u32,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub enum ControlMsg {
    Hello {
        device: DeviceInfo,
        /// Request plaintext data after authentication (experimental).
        plain: bool,
    },
    HelloAck {
        ok: bool,
        error: Option<String>,
        paired: bool,
        allow_pairing: bool,
        peer: DeviceInfo,
        /// Whether the receiver accepted plaintext data.
        plain: bool,
    },
    PairRequest {
        proof: Vec<u8>,
    },
    PairResult {
        ok: bool,
        error: Option<String>,
    },
    ManifestStart {
        transfer_id: u64,
        roots: Vec<RootInfo>,
        /// Sender-requested parallelism (receiver clamps).
        parallel: u16,
        /// Sender-requested work range size.
        range_mb: u32,
    },
    ManifestChunk {
        entries: Vec<Entry>,
    },
    ManifestEnd {
        total_files: u64,
        total_bytes: u64,
        total_logical: u64,
    },
    Plan {
        accepted: bool,
        error: Option<String>,
        root_names: Vec<String>,
        /// Entry index ranges that will not be transferred (identical files, etc.).
        skip: Vec<SkipRange>,
        parallel: u16,
        token: [u8; 16],
        /// Bytes that will actually be transferred (after skipping).
        total_bytes: u64,
        total_files: u32,
        free_bytes: u64,
    },
    Progress {
        bytes_done: u64,
        files_done: u32,
        total_bytes: u64,
        total_files: u32,
    },
    Done {
        ok: bool,
        error: Option<String>,
        target_dir: Option<String>,
        elapsed_ms: u64,
        bytes: u64,
    },
    Cancel {
        reason: String,
    },
    DataHello {
        transfer_id: u64,
        token: [u8; 16],
        plain: bool,
    },
    DataReady,
    Grant {
        seq: u32,
        file_id: u32,
        offset: u64,
        len: u32,
    },
    RangeDone {
        seq: u32,
        hash: u64,
    },
    RangeFailed {
        seq: u32,
        error: String,
    },
    NoMoreWork,
    /// In-memory transport benchmark request (no files are written).
    BenchRequest {
        bench_id: u64,
        bytes: u64,
        parallel: u16,
        range_mb: u32,
        plain: bool,
    },
    BenchPlan {
        accepted: bool,
        error: Option<String>,
        /// Effective mode after receiver policy checks.
        plain: bool,
        parallel: u16,
        total_bytes: u64,
        ranges: u32,
        token: [u8; 16],
    },
    /// Connection check used by the peer list: proves reachability and pairing
    /// without sending any file.
    Ping,
    Pong,
}

#[derive(Debug)]
pub enum Frame {
    Msg(ControlMsg),
    /// Payload bytes were appended to the caller's buffer.
    Data {
        seq: u32,
        len: usize,
    },
}

/// Human readable label for an entry kind.
pub fn kind_label(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::File => "파일",
        EntryKind::Dir => "폴더",
        EntryKind::Symlink => "링크",
    }
}

/// Normalize a relative manifest path for the current platform.
pub fn rel_to_path(rel: &str) -> std::path::PathBuf {
    let mut p = std::path::PathBuf::new();
    for part in rel.split('/').filter(|s| !s.is_empty()) {
        p.push(part);
    }
    p
}

pub fn path_join_checked(base: &Path, rel: &str) -> Option<std::path::PathBuf> {
    let mut p = base.to_path_buf();
    for part in rel.split('/').filter(|s| !s.is_empty()) {
        if part == "." || part == ".." {
            return None;
        }
        p.push(part);
    }
    Some(p)
}

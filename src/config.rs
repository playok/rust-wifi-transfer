use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use std::sync::OnceLock;

use anyhow::{Context, Result};

static CONFIG_PATH_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

use crate::i18n::Language;
use crate::proto::{DEFAULT_RANGE_BYTES, DEFAULT_TCP_PORT};
use crate::util;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum CollisionPolicy {
    #[default]
    Rename,
    Overwrite,
    Skip,
}

impl CollisionPolicy {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rename => crate::i18n::t("이름 바꿔 저장"),
            Self::Overwrite => crate::i18n::t("덮어쓰기"),
            Self::Skip => crate::i18n::t("건너뛰기"),
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PairedPeer {
    pub id: String,
    pub public_key: String,
    pub name: String,
    pub arch: String,
    pub added_ms: u64,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Config {
    pub device_name: String,
    pub port: u16,
    pub download_dir: PathBuf,
    pub parallel_conns: u16,
    pub range_mb: u32,
    pub collision: CollisionPolicy,
    pub skip_identical: bool,
    pub allow_pairing: bool,
    /// Send file data without Noise encryption (authentication still happens).
    pub transport_plain: bool,
    /// Allow peers to request plaintext data. Experimental, trusted LAN only.
    pub allow_plaintext: bool,
    /// UI language. Korean is the default.
    pub language: Language,
    pub paired: Vec<PairedPeer>,
    pub discovery_mdns: bool,
    pub discovery_udp: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            device_name: util::default_device_name(),
            port: DEFAULT_TCP_PORT,
            download_dir: default_download_dir(),
            parallel_conns: 8,
            range_mb: DEFAULT_RANGE_BYTES / (1024 * 1024),
            collision: CollisionPolicy::Rename,
            skip_identical: true,
            allow_pairing: true,
            transport_plain: false,
            allow_plaintext: false,
            language: Language::Korean,
            paired: Vec::new(),
            discovery_mdns: true,
            discovery_udp: true,
        }
    }
}

impl Config {
    pub fn load_or_default(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<Config>(&raw) {
                Ok(mut cfg) => {
                    cfg.normalize();
                    cfg
                }
                Err(e) => {
                    tracing::warn!("설정 파일을 읽을 수 없어 기본값을 사용합니다: {e}");
                    let mut cfg = Config::default();
                    cfg.normalize();
                    cfg
                }
            },
            Err(_) => {
                let mut cfg = Config::default();
                cfg.normalize();
                cfg
            }
        }
    }

    pub fn normalize(&mut self) {
        self.port = self.port.max(1024);
        self.parallel_conns = self.parallel_conns.clamp(1, 32);
        self.range_mb = self.range_mb.clamp(1, 64);
        if self.device_name.trim().is_empty() {
            self.device_name = util::default_device_name();
        }
        if self.download_dir.as_os_str().is_empty() {
            self.download_dir = default_download_dir();
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let raw = serde_json::to_string_pretty(self)?;
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "config.json".into());
        let tmp = path.with_file_name(format!("{name}.{}.tmp", std::process::id()));
        fs::write(&tmp, raw)?;
        // std::fs::rename on Windows uses MoveFileEx(MOVEFILE_REPLACE_EXISTING).
        fs::rename(&tmp, path).with_context(|| format!("설정 저장 실패: {}", path.display()))?;
        Ok(())
    }

    pub fn find_paired_by_pk(&self, public_key: &[u8]) -> Option<&PairedPeer> {
        let hex = hex::encode(public_key);
        self.paired.iter().find(|p| p.public_key == hex)
    }

    pub fn find_paired_by_id(&self, id: &str) -> Option<&PairedPeer> {
        self.paired.iter().find(|p| p.id == id)
    }

    pub fn add_paired(&mut self, id: String, public_key_hex: String, name: String, arch: String) {
        if let Some(p) = self
            .paired
            .iter_mut()
            .find(|p| p.public_key == public_key_hex || p.id == id)
        {
            p.id = id;
            p.public_key = public_key_hex;
            p.name = name;
            p.arch = arch;
            p.added_ms = util::now_ms();
        } else {
            self.paired.push(PairedPeer {
                id,
                public_key: public_key_hex,
                name,
                arch,
                added_ms: util::now_ms(),
            });
        }
    }

    pub fn remove_paired(&mut self, public_key_hex: &str) {
        self.paired.retain(|p| p.public_key != public_key_hex);
    }

    pub fn range_bytes(&self) -> u32 {
        self.range_mb.clamp(1, 64) * 1024 * 1024
    }
}

pub type SharedConfig = Arc<RwLock<Config>>;

pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("RustWiFiTransfer")
}

pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("RustWiFiTransfer")
}

pub fn log_dir() -> PathBuf {
    data_dir().join("logs")
}

pub fn config_path() -> PathBuf {
    if let Some(p) = CONFIG_PATH_OVERRIDE.get() {
        p.clone()
    } else {
        config_dir().join("config.json")
    }
}

/// Per-user local IPC info for Explorer's "Send to" shortcut.
pub fn inbox_path() -> PathBuf {
    data_dir().join("inbox.json")
}

/// Used by tests and headless tools to isolate the config file.
pub fn set_config_path_override(path: PathBuf) {
    let _ = CONFIG_PATH_OVERRIDE.set(path);
}

pub fn default_download_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("RustWiFiTransfer")
}

pub fn load_shared() -> (SharedConfig, PathBuf) {
    let path = config_path();
    let cfg = Config::load_or_default(&path);
    crate::i18n::set_language(cfg.language);
    if let Err(e) = std::fs::create_dir_all(&cfg.download_dir) {
        tracing::warn!("받기 폴더 생성 실패: {e}");
    }
    (Arc::new(RwLock::new(cfg)), path)
}

pub fn save_shared(cfg: &SharedConfig, path: &Path) -> Result<()> {
    let guard = cfg.read().unwrap_or_else(|e| e.into_inner());
    guard.save(path)
}

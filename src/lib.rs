//! Rust WiFi Transfer core library.
//!
//! The library is UI-agnostic and contains:
//! - discovery (mDNS + UDP broadcast)
//! - encrypted transport (Noise XX over TCP)
//! - the sender / receiver transfer engines
//! - Windows filesystem helpers (sparse files, long paths, metadata)

pub mod client;
pub mod config;
pub mod discovery;
pub mod events;
pub mod fsutil;
pub mod i18n;
pub mod identity;
pub mod inbox;
pub mod manifest;
pub mod noise;
pub mod proto;
pub mod runtime;
pub mod safe_path;
pub mod sendto;
pub mod server;
pub mod util;

pub use config::{Config, PairedPeer, SharedConfig};
pub use events::{AppEvent, Direction, EventBus, PeerInfo};
pub use identity::Identity;
pub use proto::PROTO_VERSION;

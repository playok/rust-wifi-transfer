use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use rust_wifi_transfer::client::{self, SendRequest};
use rust_wifi_transfer::config::{Config, SharedConfig};
use rust_wifi_transfer::events::EventBus;
use rust_wifi_transfer::identity::Identity;
use rust_wifi_transfer::server;

async fn run_case(label: &str, files: usize, size: usize) {
    let src = tempfile::tempdir().unwrap();
    let dst = tempfile::tempdir().unwrap();
    let cfg_path = tempfile::NamedTempFile::new().unwrap();
    rust_wifi_transfer::config::set_config_path_override(cfg_path.path().to_path_buf());

    let dir = src.path().join("tree");
    std::fs::create_dir(&dir).unwrap();
    let payload = vec![7u8; size];
    for i in 0..files {
        std::fs::write(dir.join(format!("f{i:05}.bin")), &payload).unwrap();
    }

    let sid = Identity::from_secret([51u8; 32]);
    let cid = Identity::from_secret([53u8; 32]);
    let scfg: SharedConfig = Arc::new(RwLock::new(Config {
        device_name: "S".into(),
        download_dir: dst.path().to_path_buf(),
        ..Default::default()
    }));
    let ccfg: SharedConfig = Arc::new(RwLock::new(Config {
        device_name: "C".into(),
        ..Default::default()
    }));
    let (events, _rx) = EventBus::new();
    let h = server::start(
        "127.0.0.1:0".parse().unwrap(),
        sid.clone(),
        scfg,
        events.clone(),
    )
    .await
    .unwrap();

    let total = (files * size) as f64;
    let t = Instant::now();
    let res = client::send(
        &cid,
        ccfg.clone(),
        SendRequest {
            addrs: vec![h.addr],
            expected_id: Some(sid.id.clone()),
            expected_pk_hex: Some(hex::encode(sid.public)),
            paths: vec![dir],
            pin: Some(h.pin_now()),
            transfer_id: 1,
            plain: false,
        },
        events.clone(),
        Arc::new(AtomicBool::new(false)),
    )
    .await;
    let secs = t.elapsed().as_secs_f64();
    assert!(res.is_ok(), "{label}: {res:?}");
    println!(
        "{label}: {:.1} MB/s, {:.0} files/s ({:.2}s)",
        total / 1e6 / secs,
        files as f64 / secs,
        secs
    );
    h.stop();
    tokio::time::sleep(Duration::from_millis(100)).await;
}

/// Real-file loopback cases (disk included). Not part of CI.
///
/// ```text
/// cargo test --release --test perf_files -- --ignored --nocapture
/// ```
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore]
async fn file_cases() {
    run_case("small 5000x8KiB", 5000, 8192).await;
    run_case("large 1x256MiB", 1, 256 * 1024 * 1024).await;
}

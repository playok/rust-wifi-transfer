use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use rust_wifi_transfer::client::{self, BenchRequest, SendRequest};
use rust_wifi_transfer::config::{Config, SharedConfig};
use rust_wifi_transfer::events::EventBus;
use rust_wifi_transfer::identity::Identity;
use rust_wifi_transfer::server;

/// Local loopback throughput matrix (not part of CI).
///
/// ```text
/// cargo test --release --test perf_matrix -- --ignored --nocapture
/// ```
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore]
async fn bench_matrix() {
    let src = tempfile::tempdir().unwrap();
    let dst = tempfile::tempdir().unwrap();
    let cfg_path = tempfile::NamedTempFile::new().unwrap();
    rust_wifi_transfer::config::set_config_path_override(cfg_path.path().to_path_buf());

    let pair_file = src.path().join("pair.txt");
    std::fs::write(&pair_file, b"pair").unwrap();

    let server_id = Identity::from_secret([31u8; 32]);
    let client_id = Identity::from_secret([33u8; 32]);

    let server_cfg: SharedConfig = Arc::new(RwLock::new(Config {
        device_name: "BENCH".into(),
        download_dir: dst.path().to_path_buf(),
        parallel_conns: 8,
        range_mb: 8,
        allow_plaintext: true,
        ..Default::default()
    }));
    let client_cfg: SharedConfig = Arc::new(RwLock::new(Config {
        device_name: "BENCH-C".into(),
        ..Default::default()
    }));

    let (events, _rx) = EventBus::new();
    let handle = server::start(
        "127.0.0.1:0".parse().unwrap(),
        server_id.clone(),
        server_cfg,
        events.clone(),
    )
    .await
    .expect("server");

    let res = client::send(
        &client_id,
        client_cfg.clone(),
        SendRequest {
            addrs: vec![handle.addr],
            expected_id: Some(server_id.id.clone()),
            expected_pk_hex: Some(hex::encode(server_id.public)),
            paths: vec![pair_file],
            pin: Some(handle.pin_now()),
            transfer_id: 9001,
            plain: false,
        },
        events.clone(),
        Arc::new(AtomicBool::new(false)),
    )
    .await;
    assert!(res.is_ok(), "pair failed: {res:?}");

    let bytes = 128 * 1024 * 1024;
    println!("plain  par range  MB/s");
    for plain in [false, true] {
        for parallel in [1u16, 2, 4, 8, 16] {
            for range_mb in [4u32, 8, 16] {
                let req = BenchRequest {
                    addrs: vec![handle.addr],
                    expected_id: Some(server_id.id.clone()),
                    expected_pk_hex: Some(hex::encode(server_id.public)),
                    plain,
                    bytes,
                    parallel,
                    range_mb,
                    bench_id: 1000 + parallel as u64,
                };
                let m = tokio::time::timeout(
                    Duration::from_secs(180),
                    client::benchmark(
                        &client_id,
                        client_cfg.clone(),
                        req,
                        events.clone(),
                        Arc::new(AtomicBool::new(false)),
                    ),
                )
                .await
                .expect("timeout")
                .expect("bench");
                println!(
                    "{:5} {:4} {:5} {:7.1}",
                    if plain { "plain" } else { "noise" },
                    parallel,
                    range_mb,
                    m.throughput_bps / 1e6
                );
            }
        }
    }
    handle.stop();
}

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use rust_wifi_transfer::client::{self, BenchRequest, SendRequest};
use rust_wifi_transfer::config::{Config, SharedConfig};
use rust_wifi_transfer::events::EventBus;
use rust_wifi_transfer::identity::Identity;
use rust_wifi_transfer::server;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn benchmark_and_plain_transfer() {
    let src = tempfile::tempdir().unwrap();
    let dst = tempfile::tempdir().unwrap();
    let cfg_path = tempfile::NamedTempFile::new().unwrap();
    rust_wifi_transfer::config::set_config_path_override(cfg_path.path().to_path_buf());

    let pair_file = src.path().join("pair.txt");
    std::fs::write(&pair_file, b"pair").unwrap();

    let server_id = Identity::from_secret([11u8; 32]);
    let client_id = Identity::from_secret([13u8; 32]);

    let server_cfg: SharedConfig = Arc::new(RwLock::new(Config {
        device_name: "BENCH-SERVER".into(),
        download_dir: dst.path().to_path_buf(),
        parallel_conns: 2,
        range_mb: 1,
        allow_plaintext: true,
        ..Default::default()
    }));
    let client_cfg: SharedConfig = Arc::new(RwLock::new(Config {
        device_name: "BENCH-CLIENT".into(),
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
    .expect("server start");

    // Pair with a tiny file first (benchmark requires a paired peer).
    let pair_req = SendRequest {
        addrs: vec![handle.addr],
        expected_id: Some(server_id.id.clone()),
        expected_pk_hex: Some(hex::encode(server_id.public)),
        paths: vec![pair_file],
        pin: Some(handle.pin.clone()),
        transfer_id: 2001,
        plain: false,
    };
    let res = tokio::time::timeout(
        Duration::from_secs(30),
        client::send(
            &client_id,
            client_cfg.clone(),
            pair_req,
            events.clone(),
            Arc::new(AtomicBool::new(false)),
        ),
    )
    .await
    .expect("pair timeout");
    assert!(res.is_ok(), "pairing send failed: {res:?}");

    let before = std::fs::read_dir(dst.path()).unwrap().count();

    for plain in [false, true] {
        let req = BenchRequest {
            addrs: vec![handle.addr],
            expected_id: Some(server_id.id.clone()),
            expected_pk_hex: Some(hex::encode(server_id.public)),
            plain,
            bytes: 8 * 1024 * 1024,
            parallel: 2,
            range_mb: 2,
            bench_id: if plain { 3002 } else { 3001 },
        };
        let metrics = tokio::time::timeout(
            Duration::from_secs(60),
            client::benchmark(
                &client_id,
                client_cfg.clone(),
                req,
                events.clone(),
                Arc::new(AtomicBool::new(false)),
            ),
        )
        .await
        .expect("benchmark timeout")
        .expect("benchmark failed");
        assert_eq!(metrics.plain, plain);
        assert_eq!(metrics.bytes, 8 * 1024 * 1024);
        assert!(
            metrics.throughput_bps > 1_000_000.0,
            "too slow: {metrics:?}"
        );
    }

    // Benchmark must not write files.
    assert_eq!(std::fs::read_dir(dst.path()).unwrap().count(), before);

    // Actual plaintext file transfer.
    let plain_src = src.path().join("plain.txt");
    std::fs::write(&plain_src, b"plaintext payload").unwrap();
    let req = SendRequest {
        addrs: vec![handle.addr],
        expected_id: Some(server_id.id.clone()),
        expected_pk_hex: Some(hex::encode(server_id.public)),
        paths: vec![plain_src],
        pin: None,
        transfer_id: 3003,
        plain: true,
    };
    let res = tokio::time::timeout(
        Duration::from_secs(30),
        client::send(
            &client_id,
            client_cfg,
            req,
            events,
            Arc::new(AtomicBool::new(false)),
        ),
    )
    .await
    .expect("plain transfer timeout");
    assert!(res.is_ok(), "plain transfer failed: {res:?}");
    assert_eq!(
        std::fs::read(dst.path().join("plain.txt")).unwrap(),
        b"plaintext payload"
    );

    handle.stop();
}

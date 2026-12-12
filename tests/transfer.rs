use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use rust_wifi_transfer::client::{self, SendRequest};
use rust_wifi_transfer::config::{Config, SharedConfig};
use rust_wifi_transfer::events::EventBus;
use rust_wifi_transfer::identity::Identity;
use rust_wifi_transfer::server;

fn seeded_bytes(len: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(len);
    let mut x = 0x1234_5678u32;
    for _ in 0..len {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        v.push((x >> 24) as u8);
    }
    v
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn loopback_transfer_and_skip_identical() {
    let src = tempfile::tempdir().unwrap();
    let dst = tempfile::tempdir().unwrap();
    let cfg_path = tempfile::NamedTempFile::new().unwrap();
    rust_wifi_transfer::config::set_config_path_override(cfg_path.path().to_path_buf());

    let folder = src.path().join("folder");
    std::fs::create_dir_all(folder.join("sub")).unwrap();
    std::fs::create_dir_all(folder.join("empty_dir")).unwrap();
    std::fs::write(folder.join("a.txt"), b"hello world").unwrap();
    std::fs::write(folder.join("한글 이름.txt"), "안녕하세요".as_bytes()).unwrap();
    std::fs::write(folder.join("empty.txt"), b"").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("a.txt", folder.join("link.txt")).unwrap();
    let big = seeded_bytes(3 * 1024 * 1024 + 123);
    std::fs::write(folder.join("sub/b.bin"), &big).unwrap();

    let server_id = Identity::from_secret([7u8; 32]);
    let client_id = Identity::from_secret([9u8; 32]);

    let server_cfg: SharedConfig = Arc::new(RwLock::new(Config {
        device_name: "TEST-SERVER".into(),
        download_dir: dst.path().to_path_buf(),
        parallel_conns: 4,
        range_mb: 1,
        ..Default::default()
    }));
    let client_cfg: SharedConfig = Arc::new(RwLock::new(Config {
        device_name: "TEST-CLIENT".into(),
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

    let req = SendRequest {
        addrs: vec![handle.addr],
        expected_id: Some(server_id.id.clone()),
        expected_pk_hex: Some(hex::encode(server_id.public)),
        paths: vec![folder.clone()],
        pin: Some(handle.pin.clone()),
        transfer_id: 1001,
        plain: false,
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let res = tokio::time::timeout(
        Duration::from_secs(60),
        client::send(
            &client_id,
            client_cfg.clone(),
            req,
            events.clone(),
            cancel.clone(),
        ),
    )
    .await
    .expect("transfer timeout");
    if let Err(e) = &res {
        panic!("send failed: {e:#}");
    }

    let out = dst.path().join("folder");
    assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"hello world");
    assert_eq!(
        std::fs::read(out.join("한글 이름.txt")).unwrap(),
        "안녕하세요".as_bytes()
    );
    assert_eq!(std::fs::read(out.join("empty.txt")).unwrap(), b"");
    assert!(out.join("empty_dir").is_dir());
    assert_eq!(std::fs::read(out.join("sub/b.bin")).unwrap(), big);
    #[cfg(unix)]
    {
        let md = std::fs::symlink_metadata(out.join("link.txt")).unwrap();
        assert!(md.file_type().is_symlink());
        assert_eq!(
            std::fs::read_link(out.join("link.txt")).unwrap(),
            std::path::PathBuf::from("a.txt")
        );
    }

    // No .rwtpart files must remain.
    fn find_part(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let p = e.path();
            if p.is_dir() {
                out.extend(find_part(&p));
            } else if p.to_string_lossy().ends_with(".rwtpart") {
                out.push(p);
            }
        }
        out
    }
    assert!(find_part(dst.path()).is_empty(), "leftover .rwtpart files");

    // Second run: everything is identical, so it must finish successfully and
    // without touching the files.
    let req2 = SendRequest {
        addrs: vec![handle.addr],
        expected_id: Some(server_id.id.clone()),
        expected_pk_hex: Some(hex::encode(server_id.public)),
        paths: vec![folder],
        pin: None,
        transfer_id: 1002,
        plain: false,
    };
    let res2 = tokio::time::timeout(
        Duration::from_secs(30),
        client::send(&client_id, client_cfg.clone(), req2, events.clone(), cancel),
    )
    .await
    .expect("second transfer timeout");
    assert!(res2.is_ok(), "resume/skip run failed: {res2:?}");
    assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"hello world");
    #[cfg(unix)]
    assert!(std::fs::symlink_metadata(out.join("link (2).txt")).is_err());

    // Single-file roots and collision renaming.
    let one = src.path().join("one");
    let two = src.path().join("two");
    std::fs::create_dir_all(&one).unwrap();
    std::fs::create_dir_all(&two).unwrap();
    std::fs::write(one.join("single.txt"), b"first").unwrap();
    std::fs::write(two.join("single.txt"), b"second-longer").unwrap();

    let req3 = SendRequest {
        addrs: vec![handle.addr],
        expected_id: Some(server_id.id.clone()),
        expected_pk_hex: Some(hex::encode(server_id.public)),
        paths: vec![one.join("single.txt")],
        pin: None,
        transfer_id: 1003,
        plain: false,
    };
    let res3 = tokio::time::timeout(
        Duration::from_secs(30),
        client::send(
            &client_id,
            client_cfg.clone(),
            req3,
            events.clone(),
            Arc::new(AtomicBool::new(false)),
        ),
    )
    .await
    .expect("single file timeout");
    assert!(res3.is_ok(), "single file failed: {res3:?}");
    assert_eq!(
        std::fs::read(dst.path().join("single.txt")).unwrap(),
        b"first"
    );

    let req4 = SendRequest {
        addrs: vec![handle.addr],
        expected_id: Some(server_id.id.clone()),
        expected_pk_hex: Some(hex::encode(server_id.public)),
        paths: vec![two.join("single.txt")],
        pin: None,
        transfer_id: 1004,
        plain: false,
    };
    let res4 = tokio::time::timeout(
        Duration::from_secs(30),
        client::send(
            &client_id,
            client_cfg,
            req4,
            events,
            Arc::new(AtomicBool::new(false)),
        ),
    )
    .await
    .expect("collision transfer timeout");
    assert!(res4.is_ok(), "collision send failed: {res4:?}");
    assert_eq!(
        std::fs::read(dst.path().join("single.txt")).unwrap(),
        b"first"
    );
    assert_eq!(
        std::fs::read(dst.path().join("single (2).txt")).unwrap(),
        b"second-longer"
    );

    handle.stop();
}

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use rust_wifi_transfer::client::{self, ConnectRequest, SendRequest};
use rust_wifi_transfer::config::{Config, SharedConfig};
use rust_wifi_transfer::events::EventBus;
use rust_wifi_transfer::identity::Identity;
use rust_wifi_transfer::server;

/// An explicit connect always authenticates with the current PIN. Pairing only
/// pins the key; it never makes a connection without a PIN.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connect_requires_pin_every_session() {
    let dst = tempfile::tempdir().unwrap();
    let cfg_path = tempfile::NamedTempFile::new().unwrap();
    rust_wifi_transfer::config::set_config_path_override(cfg_path.path().to_path_buf());

    let server_id = Identity::from_secret([21u8; 32]);
    let client_id = Identity::from_secret([23u8; 32]);

    let server_cfg: SharedConfig = Arc::new(RwLock::new(Config {
        device_name: "CONNECT-SERVER".into(),
        download_dir: dst.path().to_path_buf(),
        ..Default::default()
    }));
    let client_cfg: SharedConfig = Arc::new(RwLock::new(Config {
        device_name: "CONNECT-CLIENT".into(),
        ..Default::default()
    }));

    let (events, rx) = EventBus::new();
    let handle = server::start(
        "127.0.0.1:0".parse().unwrap(),
        server_id.clone(),
        server_cfg,
        events.clone(),
    )
    .await
    .expect("server start");

    let base = |pin: Option<String>, connect_id: u64| ConnectRequest {
        addrs: vec![handle.addr],
        expected_id: Some(server_id.id.clone()),
        expected_pk_hex: Some(hex::encode(server_id.public)),
        pin,
        connect_id,
    };

    // No PIN -> the sender asks for one and stays unpaired.
    let err = tokio::time::timeout(
        Duration::from_secs(20),
        client::connect_peer(
            &client_id,
            client_cfg.clone(),
            base(None, 4001),
            events.clone(),
        ),
    )
    .await
    .expect("connect timeout")
    .expect_err("PIN must be required");
    assert!(
        matches!(err, client::SendError::PinRequired { .. }),
        "unexpected error: {err:?}"
    );
    assert!(
        client_cfg
            .read()
            .unwrap()
            .find_paired_by_id(&server_id.id)
            .is_none(),
        "PIN-less connect must not pair"
    );

    // Wrong PIN -> rejected, still unpaired.
    let err = tokio::time::timeout(
        Duration::from_secs(20),
        client::connect_peer(
            &client_id,
            client_cfg.clone(),
            base(Some("000000".into()), 4002),
            events.clone(),
        ),
    )
    .await
    .expect("connect timeout")
    .expect_err("wrong PIN must fail");
    assert!(
        matches!(err, client::SendError::WrongPin(_)),
        "unexpected error: {err:?}"
    );

    // Right PIN -> paired.
    let outcome = tokio::time::timeout(
        Duration::from_secs(20),
        client::connect_peer(
            &client_id,
            client_cfg.clone(),
            base(Some(handle.pin_now()), 4003),
            events.clone(),
        ),
    )
    .await
    .expect("connect timeout")
    .expect("pairing connect failed");
    assert_eq!(outcome.peer.id, server_id.id);
    assert!(outcome.paired_now);

    // The receiving side must learn about the inbound authenticated peer so its
    // device list can show "connected" too.
    let mut notified = false;
    for _ in 0..100 {
        while let Ok(ev) = rx.try_recv() {
            if matches!(
                ev,
                rust_wifi_transfer::events::AppEvent::PeerConnected { ref peer_id, .. }
                    if *peer_id == client_id.id
            ) {
                notified = true;
            }
        }
        if notified {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(notified, "receiver was not notified about the connection");
    assert!(
        client_cfg
            .read()
            .unwrap()
            .find_paired_by_id(&server_id.id)
            .is_some(),
        "pairing must be saved"
    );

    // Second connect without a PIN must still be rejected.
    let err = tokio::time::timeout(
        Duration::from_secs(20),
        client::connect_peer(
            &client_id,
            client_cfg.clone(),
            base(None, 4004),
            events.clone(),
        ),
    )
    .await
    .expect("connect timeout")
    .expect_err("a paired peer still needs a PIN per connection");
    assert!(
        matches!(err, client::SendError::PinRequired { .. }),
        "unexpected error: {err:?}"
    );

    // With the current PIN it re-authenticates without pairing again.
    let outcome = tokio::time::timeout(
        Duration::from_secs(20),
        client::connect_peer(
            &client_id,
            client_cfg.clone(),
            base(Some(handle.pin_now()), 4005),
            events.clone(),
        ),
    )
    .await
    .expect("connect timeout")
    .expect("authenticated connect failed");
    assert!(!outcome.paired_now);
    assert_eq!(outcome.peer.name, "CONNECT-SERVER");

    // Sending afterwards must not ask for a PIN either.
    let payload = dst.path().join("payload.txt");
    std::fs::write(&payload, b"connected peer").unwrap();
    let res = tokio::time::timeout(
        Duration::from_secs(30),
        client::send(
            &client_id,
            client_cfg.clone(),
            SendRequest {
                addrs: vec![handle.addr],
                expected_id: Some(server_id.id.clone()),
                expected_pk_hex: Some(hex::encode(server_id.public)),
                paths: vec![payload],
                pin: None,
                transfer_id: 4100,
                plain: false,
            },
            events.clone(),
            Arc::new(AtomicBool::new(false)),
        ),
    )
    .await
    .expect("send timeout");
    assert!(res.is_ok(), "send failed: {res:?}");
    assert_eq!(
        std::fs::read(dst.path().join("payload.txt")).unwrap(),
        b"connected peer"
    );

    handle.stop();
}

use std::time::Duration;

use rust_wifi_transfer::events::{AppEvent, EventBus};
use rust_wifi_transfer::inbox;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forward_to_running_instance() {
    let dir = tempfile::tempdir().unwrap();
    let info = dir.path().join("inbox.json");
    let (events, rx) = EventBus::new();
    let handle = inbox::start(info.clone(), events)
        .await
        .expect("inbox start");

    let paths = vec![dir.path().join("한글 파일.txt"), dir.path().join("a b.txt")];
    let info2 = info.clone();
    let paths2 = paths.clone();
    tokio::task::spawn_blocking(move || inbox::forward_to(&info2, &paths2))
        .await
        .expect("join")
        .expect("forward");

    let ev = rx.recv_timeout(Duration::from_secs(5)).expect("event");
    match ev {
        AppEvent::QueuedPaths(got) => assert_eq!(got, paths),
        other => panic!("unexpected event: {other:?}"),
    }

    drop(handle);
    assert!(!info.exists(), "inbox file must be removed on shutdown");
}

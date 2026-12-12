//! Headless CLI: `rust-wifi-transfer-cli recv` / `rust-wifi-transfer-cli send` / `rust-wifi-transfer-cli probe`.
//!
//! Useful for a PC that should only receive (no GUI), for scripted setup, and
//! for testing on a network where discovery is blocked.

use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rust_wifi_transfer::client::{self, SendError, SendRequest};
use rust_wifi_transfer::config;
use rust_wifi_transfer::events::{AppEvent, Direction, EventBus};
use rust_wifi_transfer::identity::Identity;
use rust_wifi_transfer::runtime;
use rust_wifi_transfer::util;

const USAGE: &str = "\
Rust WiFi Transfer CLI

사용법:
  rust-wifi-transfer-cli recv [--dir <받기 폴더>] [--port <포트>] [--name <이름>]
  rust-wifi-transfer-cli send <IP[:포트]> [--pin <6자리>] [--name <이름>] <경로>...
  rust-wifi-transfer-cli probe <IP[:포트]>

환경 변수:
  RUSTWIFI_CONFIG=<설정 파일 경로>   (기본: %APPDATA%\\RustWiFiTransfer\\config.json)
";

fn main() {
    init_logging();
    let code = match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("오류: {e:#}");
            1
        }
    };
    std::process::exit(code);
}

fn run() -> anyhow::Result<()> {
    if let Ok(path) = std::env::var("RUSTWIFI_CONFIG") {
        config::set_config_path_override(PathBuf::from(path));
    }
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print!("{USAGE}");
        return Ok(());
    }
    let cmd = args.remove(0);
    match cmd.as_str() {
        "recv" => recv(args),
        "send" => send(args),
        "probe" => probe(args),
        other => {
            eprintln!("알 수 없는 명령: {other}\n\n{USAGE}");
            anyhow::bail!("unknown command");
        }
    }
}

fn take_flag(args: &mut Vec<String>, name: &str) -> Option<String> {
    if let Some(i) = args.iter().position(|a| a == name) {
        args.remove(i);
        if i < args.len() {
            Some(args.remove(i))
        } else {
            None
        }
    } else {
        None
    }
}

fn recv(mut args: Vec<String>) -> anyhow::Result<()> {
    let dir = take_flag(&mut args, "--dir").map(PathBuf::from);
    let port = take_flag(&mut args, "--port").and_then(|p| p.parse::<u16>().ok());
    let name = take_flag(&mut args, "--name");

    let (cfg, _path) = config::load_shared();
    let download_dir = {
        let mut c = cfg.write().unwrap_or_else(|e| e.into_inner());
        if let Some(d) = dir {
            c.download_dir = d;
        }
        if let Some(p) = port {
            c.port = p;
        }
        if let Some(n) = name {
            c.device_name = n;
        }
        c.normalize();
        std::fs::create_dir_all(&c.download_dir)?;
        c.download_dir.clone()
    };
    let identity = Identity::load_or_create(&config::config_dir())?;
    let (events, rx) = EventBus::new();
    let _printer = spawn_printer(rx);
    let (rt, info) = runtime::start(identity, cfg, events.clone());
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(100));
        if info.pin.read().unwrap_or_else(|e| e.into_inner()).is_some() {
            break;
        }
    }
    let pin = info.pin.read().unwrap_or_else(|e| e.into_inner()).clone();
    let addr = *info.addr.read().unwrap_or_else(|e| e.into_inner());
    println!("Rust WiFi Transfer 수신 대기");
    if let Some(a) = addr {
        println!("  포트: {}", a.port());
    }
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for i in interfaces {
            if let if_addrs::IfAddr::V4(v4) = i.addr {
                if !v4.ip.is_loopback() && !v4.ip.is_unspecified() {
                    println!("  주소: {}:{}", v4.ip, addr.map(|a| a.port()).unwrap_or(0));
                }
            }
        }
    }
    let initial_pin = pin.unwrap_or_else(|| "(서버 시작 실패)".into());
    println!("  PIN : {initial_pin}  (30초마다 자동 갱신)");
    println!("  저장: {}", download_dir.display());
    println!("Ctrl+C로 종료");

    // Print the rotating PIN whenever it changes.
    {
        let info = info.clone();
        let mut last = Some(initial_pin);
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(500));
            let current = info.pin.read().unwrap_or_else(|e| e.into_inner()).clone();
            if current != last {
                if let Some(p) = &current {
                    println!("  PIN : {p}  (갱신)");
                }
                last = current;
            }
        });
    }

    let rt2 = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt2.block_on(async {
        let _ = tokio::signal::ctrl_c().await;
    });
    rt.stop();
    Ok(())
}

fn send(mut args: Vec<String>) -> anyhow::Result<()> {
    let pin = take_flag(&mut args, "--pin");
    let name = take_flag(&mut args, "--name");
    let addr_str = args
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("대상 IP가 필요합니다"))?;
    args.remove(0);
    let paths: Vec<PathBuf> = args.into_iter().map(PathBuf::from).collect();
    if paths.is_empty() {
        anyhow::bail!("전송할 파일/폴더 경로가 필요합니다");
    }

    let (cfg, _path) = config::load_shared();
    if let Some(n) = name {
        cfg.write().unwrap_or_else(|e| e.into_inner()).device_name = n;
    }
    let port = cfg.read().unwrap_or_else(|e| e.into_inner()).port;
    let addr = parse_addr(&addr_str, port)?;
    let identity = Identity::load_or_create(&config::config_dir())?;
    let (events, rx) = EventBus::new();
    let _printer = spawn_printer(rx);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let mut pin = pin;
    let result = rt.block_on(client::send(
        &identity,
        cfg.clone(),
        SendRequest {
            addrs: vec![addr],
            expected_id: None,
            expected_pk_hex: None,
            paths: paths.clone(),
            pin: pin.clone(),
            transfer_id: util::random_u64(),
            plain: false,
        },
        events.clone(),
        Arc::new(AtomicBool::new(false)),
    ));

    let result = match result {
        Err(SendError::PinRequired { peer }) => {
            println!("'{peer}' 페어링이 필요합니다.");
            if pin.is_none() {
                print!("상대 PC 화면의 6자리 PIN: ");
                std::io::stdout().flush()?;
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                pin = Some(line.trim().to_string());
            }
            rt.block_on(client::send(
                &identity,
                cfg,
                SendRequest {
                    addrs: vec![addr],
                    expected_id: None,
                    expected_pk_hex: None,
                    paths,
                    pin,
                    transfer_id: util::random_u64(),
                    plain: false,
                },
                events,
                Arc::new(AtomicBool::new(false)),
            ))
        }
        other => other,
    };

    match result {
        Ok(()) => Ok(()),
        Err(e) => anyhow::bail!("{e}"),
    }
}

fn probe(mut args: Vec<String>) -> anyhow::Result<()> {
    let addr_str = args
        .pop()
        .ok_or_else(|| anyhow::anyhow!("대상 IP가 필요합니다"))?;
    let (cfg, _) = config::load_shared();
    let port = cfg.read().unwrap_or_else(|e| e.into_inner()).port;
    let addr = parse_addr(&addr_str, port)?;
    let identity = Identity::load_or_create(&config::config_dir())?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (dev, pk) = rt.block_on(client::probe(addr, &identity))?;
    println!(
        "{} ({}) · id={} · 지문 {}",
        dev.name,
        dev.arch,
        dev.id,
        util::fingerprint(&pk)
    );
    Ok(())
}

fn parse_addr(raw: &str, default_port: u16) -> anyhow::Result<SocketAddr> {
    if let Ok(a) = raw.parse::<SocketAddr>() {
        return Ok(a);
    }
    Ok(format!("{raw}:{default_port}").parse()?)
}

fn spawn_printer(rx: std::sync::mpsc::Receiver<AppEvent>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut last = Instant::now() - Duration::from_secs(10);
        let mut last_bytes = 0u64;
        while let Ok(ev) = rx.recv() {
            match ev {
                AppEvent::Log { level, message } => {
                    if level == "error" {
                        eprintln!("[{level}] {message}");
                    } else {
                        println!("[{level}] {message}");
                    }
                }
                AppEvent::TransferStarted(t) => {
                    let dir = match t.direction {
                        Direction::Send => "보냄",
                        Direction::Receive => "받음",
                    };
                    println!(
                        "{dir} 시작: {} · {} · {}개 파일",
                        t.peer_name,
                        util::fmt_bytes(t.total_bytes),
                        t.total_files
                    );
                }
                AppEvent::TransferProgress {
                    bytes_done,
                    total_bytes,
                    files_done,
                    total_files,
                    ..
                } => {
                    if last.elapsed() >= Duration::from_secs(1) {
                        last = Instant::now();
                        let inst = bytes_done.saturating_sub(last_bytes) as f64;
                        last_bytes = bytes_done;
                        let pct = if total_bytes > 0 {
                            bytes_done as f64 / total_bytes as f64 * 100.0
                        } else {
                            100.0
                        };
                        println!(
                            "  {:.1}% · {} / {} · {}개 파일 · {}",
                            pct,
                            util::fmt_bytes(bytes_done),
                            util::fmt_bytes(total_bytes),
                            files_done,
                            util::fmt_speed(inst)
                        );
                        let _ = total_files;
                    }
                }
                AppEvent::TransferFinished { ok, message, .. } => {
                    if ok {
                        println!("완료: {message}");
                    } else {
                        eprintln!("실패: {message}");
                    }
                }
                AppEvent::PairingResult {
                    peer_name,
                    ok,
                    message,
                } => {
                    println!(
                        "페어링 {}: {} · {}",
                        if ok { "성공" } else { "실패" },
                        peer_name,
                        message
                    );
                }
                AppEvent::PeerUpsert(_)
                | AppEvent::PeerRemove(_)
                | AppEvent::Pin(_)
                | AppEvent::QueuedPaths(_) => {}
                AppEvent::PinRequired { peer_name, .. } => {
                    println!("PIN 필요: {peer_name}");
                }
                AppEvent::PinRejected { message, .. } => {
                    eprintln!("PIN 오류: {message}");
                }
                AppEvent::ConnectPinRequired { peer_name, .. } => {
                    println!("연결 PIN 필요: {peer_name}");
                }
                AppEvent::ConnectPinRejected { message, .. } => {
                    eprintln!("연결 PIN 오류: {message}");
                }
                AppEvent::PeerConnected { peer_name, .. } => {
                    println!("연결됨: {peer_name}");
                }
                AppEvent::ConnectFinished { ok, message, .. } => {
                    if ok {
                        println!("{message}");
                    } else {
                        eprintln!("연결 실패: {message}");
                    }
                }
                AppEvent::BenchStarted {
                    plain,
                    parallel,
                    total_bytes,
                    ..
                } => {
                    println!(
                        "벤치마크 시작: {} · {} 연결 · {}",
                        if plain { "TCP plain" } else { "TCP+Noise" },
                        parallel,
                        util::fmt_bytes(total_bytes)
                    );
                }
                AppEvent::BenchProgress {
                    bytes_done,
                    total_bytes,
                    ..
                } => {
                    if total_bytes > 0 {
                        println!("  {:.0}%", bytes_done as f64 / total_bytes as f64 * 100.0);
                    }
                }
                AppEvent::BenchFinished {
                    ok,
                    message,
                    metrics,
                    ..
                } => {
                    if ok {
                        if let Some(m) = metrics {
                            println!(
                                "벤치마크 완료: {} · {}/s · {}ms",
                                if m.plain { "TCP plain" } else { "TCP+Noise" },
                                util::fmt_bytes(m.throughput_bps as u64),
                                m.elapsed_ms
                            );
                        } else {
                            println!("벤치마크 완료: {message}");
                        }
                    } else {
                        eprintln!("벤치마크 실패: {message}");
                    }
                }
            }
        }
    })
}

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

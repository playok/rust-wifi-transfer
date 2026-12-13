#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ui;

use std::path::PathBuf;
use std::sync::Arc;

use fs2::FileExt;
use rust_wifi_transfer::config;
use rust_wifi_transfer::events::EventBus;
use rust_wifi_transfer::i18n;
use rust_wifi_transfer::identity::Identity;
use rust_wifi_transfer::runtime;
use rust_wifi_transfer::t;

fn main() {
    let _log_guard = init_logging();
    if let Err(e) = run() {
        tracing::error!("{}: {e:#}", t!("시작 실패"));
        rfd::MessageDialog::new()
            .set_title(t!("Rust WiFi Transfer 시작 실패"))
            .set_description(format!("{e:#}"))
            .set_level(rfd::MessageLevel::Error)
            .show();
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    if let Ok(path) = std::env::var("RUSTWIFI_CONFIG") {
        config::set_config_path_override(std::path::PathBuf::from(path));
    }
    let initial_paths = collect_path_args();
    let _lock = match acquire_instance_lock() {
        Some(f) => f,
        None => {
            if !initial_paths.is_empty() {
                match rust_wifi_transfer::inbox::forward(&initial_paths) {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        rfd::MessageDialog::new()
                            .set_title("Rust WiFi Transfer")
                            .set_description(format!(
                                "{}\n\n{e:#}",
                                t!("실행 중인 Rust WiFi Transfer에 파일을 전달하지 못했습니다.")
                            ))
                            .set_level(rfd::MessageLevel::Error)
                            .show();
                        return Ok(());
                    }
                }
            }
            rfd::MessageDialog::new()
                .set_title("Rust WiFi Transfer")
                .set_description(t!(
                    "Rust WiFi Transfer가 이미 실행 중입니다. 작업 표시줄의 창을 확인하세요."
                ))
                .show();
            return Ok(());
        }
    };

    let (cfg, cfg_path) = config::load_shared();
    i18n::set_language(cfg.read().unwrap_or_else(|e| e.into_inner()).language);
    ensure_download_dir(&cfg);
    let identity = Identity::load_or_create(&config::config_dir())?;
    let (events, event_rx) = EventBus::new();
    let (runtime, info) = runtime::start(identity.clone(), cfg.clone(), events.clone());

    let icon = Arc::new(ui::make_icon());
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1060.0, 720.0])
            .with_min_inner_size([880.0, 560.0])
            .with_title("Rust WiFi Transfer")
            .with_icon(icon),
        ..Default::default()
    };

    let result = eframe::run_native(
        "RustWiFiTransfer",
        options,
        Box::new(move |cc| {
            Ok(Box::new(ui::App::new(
                cc,
                identity,
                cfg,
                cfg_path,
                event_rx,
                runtime,
                info,
                initial_paths,
            )))
        }),
    );
    if let Err(e) = result {
        anyhow::bail!("{}: {e}", t!("GUI 초기화 실패"));
    }
    Ok(())
}

fn ensure_download_dir(cfg: &config::SharedConfig) {
    let dir = cfg
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .download_dir
        .clone();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!("{} ({}): {e}", t!("받기 폴더 생성 실패"), dir.display());
    }
}

/// File/folder paths passed by Explorer's "Send to" (or by dropping files onto
/// the executable). Flags such as `--foo` are ignored.
fn collect_path_args() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for arg in std::env::args_os().skip(1) {
        let path = PathBuf::from(arg);
        let text = path.to_string_lossy();
        if text.is_empty() || text.starts_with("--") {
            continue;
        }
        if seen.insert(path.clone()) {
            out.push(path);
        }
    }
    out
}

fn init_logging() -> tracing_appender::non_blocking::WorkerGuard {
    let dir = config::log_dir();
    let _ = std::fs::create_dir_all(&dir);
    let file_appender = tracing_appender::rolling::daily(&dir, "rustwifitransfer.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,rust_wifi_transfer=debug"));
    let _ = tracing_subscriber::fmt()
        .with_writer(non_blocking)
        .with_env_filter(filter)
        .with_ansi(false)
        .try_init();
    guard
}

/// A process-lifetime file lock prevents two instances from fighting over the
/// listening port and tray-less UI.
fn acquire_instance_lock() -> Option<std::fs::File> {
    let dir = config::data_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("rustwifitransfer.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)
        .ok()?;
    if file.try_lock_exclusive().is_ok() {
        Some(file)
    } else {
        None
    }
}

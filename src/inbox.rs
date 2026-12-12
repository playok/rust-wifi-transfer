//! Local IPC used by the Explorer "Send to" shortcut.
//!
//! The primary instance listens on 127.0.0.1:<ephemeral> and writes a small
//! `inbox.json` (port + random token) into the per-user data directory. A second
//! process (launched by Explorer for selected files) forwards the paths and
//! exits. Only loopback + a per-user token can deliver paths.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::events::{AppEvent, EventBus};

const VERSION: u16 = 1;
const MAX_PAYLOAD: usize = 4 * 1024 * 1024;
const MAX_PATHS: usize = 50_000;

#[derive(Serialize, Deserialize)]
struct InboxFile {
    version: u16,
    port: u16,
    token: String,
    pid: u32,
}

#[derive(Serialize, Deserialize)]
struct ForwardMsg {
    token: String,
    paths: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Ack {
    ok: bool,
    error: Option<String>,
}

pub struct InboxHandle {
    info_path: PathBuf,
    token: String,
    shutdown: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl InboxHandle {
    fn shutdown_inner(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(t) = self.task.take() {
            t.abort();
        }
        remove_info_if_ours(&self.info_path, &self.token);
    }
}

impl Drop for InboxHandle {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

pub async fn start(info_path: PathBuf, events: EventBus) -> Result<InboxHandle> {
    if let Some(parent) = info_path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .context("SendTo 수신 포트 바인딩 실패")?;
    let port = listener.local_addr()?.port();
    let token = hex::encode(rand::random::<[u8; 32]>());
    write_info(&info_path, port, &token, std::process::id())?;

    let (tx, mut rx) = watch::channel(false);
    let token_for_task = token.clone();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = rx.changed() => break,
                accepted = listener.accept() => {
                    match accepted {
                        Ok((mut stream, _)) => {
                            let token = token_for_task.clone();
                            let events = events.clone();
                            tokio::spawn(async move {
                                if let Err(e) = handle_client(&mut stream, &token, &events).await {
                                    tracing::debug!("SendTo 전달 실패: {e:#}");
                                }
                            });
                        }
                        Err(e) => {
                            tracing::warn!("SendTo accept 오류: {e}");
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                    }
                }
            }
        }
    });

    Ok(InboxHandle {
        info_path,
        token,
        shutdown: tx,
        task: Some(task),
    })
}

async fn handle_client(
    stream: &mut tokio::net::TcpStream,
    token: &str,
    events: &EventBus,
) -> Result<()> {
    let fut = async {
        let mut len_buf = [0u8; 4];
        stream.read_exact(&mut len_buf).await?;
        let n = u32::from_le_bytes(len_buf) as usize;
        if n == 0 || n > MAX_PAYLOAD {
            bail!("잘못된 요청 크기");
        }
        let mut payload = vec![0u8; n];
        stream.read_exact(&mut payload).await?;
        let msg: ForwardMsg = serde_json::from_slice(&payload).context("요청 형식 오류")?;
        let token_ok = msg.token.len() == token.len()
            && bool::from(msg.token.as_bytes().ct_eq(token.as_bytes()));
        if !token_ok {
            bail!("토큰 불일치");
        }
        let mut seen = HashSet::new();
        let mut paths = Vec::new();
        for p in msg.paths.into_iter().take(MAX_PATHS) {
            if p.is_empty() || !seen.insert(p.clone()) {
                continue;
            }
            paths.push(PathBuf::from(p));
        }
        if paths.is_empty() {
            bail!("전달할 경로 없음");
        }
        events.emit(AppEvent::QueuedPaths(paths));
        Ok::<(), anyhow::Error>(())
    };

    let result = tokio::time::timeout(Duration::from_secs(5), fut).await;
    let (ok, error) = match result {
        Ok(Ok(())) => (true, None),
        Ok(Err(e)) => (false, Some(format!("{e:#}"))),
        Err(_) => (false, Some("시간 초과".into())),
    };
    let ack = serde_json::to_vec(&Ack { ok, error })?;
    stream.write_all(&(ack.len() as u32).to_le_bytes()).await?;
    stream.write_all(&ack).await?;
    Ok(())
}

/// Forward paths to the primary instance. Blocking; used by the short-lived
/// second process launched by Explorer.
pub fn forward(paths: &[PathBuf]) -> Result<()> {
    forward_to(&crate::config::inbox_path(), paths)
}

pub fn forward_to(info_path: &Path, paths: &[PathBuf]) -> Result<()> {
    let raw = std::fs::read_to_string(info_path)
        .with_context(|| "실행 중인 Rust WiFi Transfer 인스턴스를 찾을 수 없습니다")?;
    let info: InboxFile = serde_json::from_str(&raw).context("SendTo 정보 파일 형식 오류")?;
    if info.version != VERSION {
        bail!("Rust WiFi Transfer 버전이 다릅니다. 양쪽 PC를 같은 버전으로 맞추세요.");
    }
    if info.port == 0 {
        bail!("잘못된 SendTo 포트");
    }
    let mut seen = HashSet::new();
    let list: Vec<String> = paths
        .iter()
        .filter_map(|p| {
            let s = p.to_string_lossy().to_string();
            if s.is_empty() || !seen.insert(s.clone()) {
                None
            } else {
                Some(s)
            }
        })
        .take(MAX_PATHS)
        .collect();
    if list.is_empty() {
        bail!("전달할 파일/폴더가 없습니다");
    }
    let payload = serde_json::to_vec(&ForwardMsg {
        token: info.token.clone(),
        paths: list,
    })?;
    if payload.len() > MAX_PAYLOAD {
        bail!("한 번에 전달할 경로가 너무 많습니다");
    }

    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, info.port));
    let mut last_err: Option<String> = None;
    // The primary may still be starting its inbox; retry briefly.
    for _ in 0..20 {
        match TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
            Ok(mut stream) => {
                stream.set_write_timeout(Some(Duration::from_secs(3)))?;
                stream.set_read_timeout(Some(Duration::from_secs(3)))?;
                stream.write_all(&(payload.len() as u32).to_le_bytes())?;
                stream.write_all(&payload)?;
                let mut len_buf = [0u8; 4];
                stream.read_exact(&mut len_buf)?;
                let n = u32::from_le_bytes(len_buf) as usize;
                if n == 0 || n > 64 * 1024 {
                    bail!("잘못된 SendTo 응답");
                }
                let mut buf = vec![0u8; n];
                stream.read_exact(&mut buf)?;
                let ack: Ack = serde_json::from_slice(&buf).context("SendTo 응답 형식 오류")?;
                if !ack.ok {
                    bail!(
                        "{}",
                        ack.error
                            .unwrap_or_else(|| "Rust WiFi Transfer가 요청을 거부했습니다".into())
                    );
                }
                #[cfg(windows)]
                activate_process_window(info.pid);
                return Ok(());
            }
            Err(e) => {
                last_err = Some(e.to_string());
                std::thread::sleep(Duration::from_millis(150));
            }
        }
    }
    bail!(
        "실행 중인 Rust WiFi Transfer에 연결할 수 없습니다{}",
        last_err.map(|e| format!(": {e}")).unwrap_or_default()
    )
}

/// Bring the primary instance's window to the foreground (Windows). Called by
/// the short-lived SendTo process so a minimized Rust WiFi Transfer pops up immediately.
#[cfg(windows)]
fn activate_process_window(pid: u32) {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible, SetForegroundWindow, ShowWindow,
        SW_RESTORE,
    };

    struct Ctx {
        pid: u32,
        hwnd: isize,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        let mut window_pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut window_pid));
        if window_pid == ctx.pid {
            if IsWindowVisible(hwnd).as_bool() {
                ctx.hwnd = hwnd.0 as isize;
                return BOOL(0);
            }
            if ctx.hwnd == 0 {
                ctx.hwnd = hwnd.0 as isize;
            }
        }
        BOOL(1)
    }

    let mut ctx = Ctx { pid, hwnd: 0 };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize));
        if ctx.hwnd != 0 {
            let hwnd = HWND(ctx.hwnd as _);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

fn write_info(path: &Path, port: u16, token: &str, pid: u32) -> Result<()> {
    let raw = serde_json::to_vec_pretty(&InboxFile {
        version: VERSION,
        port,
        token: token.to_string(),
        pid,
    })?;
    let tmp = path.with_file_name(format!("inbox.{pid}.tmp"));
    std::fs::write(&tmp, raw)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).context("SendTo 정보 파일 저장 실패")?;
    Ok(())
}

fn remove_info_if_ours(path: &Path, token: &str) {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return;
    };
    if let Ok(info) = serde_json::from_str::<InboxFile>(&raw) {
        if info.token == token {
            let _ = std::fs::remove_file(path);
        }
    }
}

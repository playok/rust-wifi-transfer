//! Adds Rust WiFi Transfer to Explorer's per-user "Send to" menu (`%APPDATA%\Microsoft\Windows\SendTo`).
//!
//! This is intentionally installer-free: a shortcut is enough because Explorer
//! appends the selected file/folder paths as command-line arguments. A second
//! Rust WiFi Transfer process forwards them to the running instance over the local inbox.

use std::path::PathBuf;

use anyhow::{bail, Result};

#[cfg(windows)]
use anyhow::Context;

pub fn shortcut_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let appdata = std::env::var_os("APPDATA")?;
        Some(
            PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("SendTo")
                .join("Rust WiFi Transfer.lnk"),
        )
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub fn is_installed() -> bool {
    shortcut_path().map(|p| p.exists()).unwrap_or(false)
}

/// Old name used before the rename; removed on install/remove so the menu is clean.
#[cfg(windows)]
fn legacy_shortcut_path() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("SendTo")
            .join("PCDrop.lnk"),
    )
}

#[cfg(windows)]
pub fn install() -> Result<PathBuf> {
    use std::os::windows::process::CommandExt;

    let lnk = shortcut_path().context("APPDATA 경로를 찾을 수 없습니다")?;
    let exe = std::env::current_exe().context("현재 실행 파일 경로를 찾을 수 없습니다")?;
    let dir = exe
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    if let Some(parent) = lnk.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if let Some(old) = legacy_shortcut_path() {
        let _ = std::fs::remove_file(old);
    }
    let script = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $s = $ws.CreateShortcut({lnk}); \
         $s.TargetPath = {exe}; \
         $s.WorkingDirectory = {dir}; \
         $s.Description = 'Send with Rust WiFi Transfer'; \
         $s.IconLocation = {icon}; \
         $s.Save()",
        lnk = ps_quote(&lnk.to_string_lossy()),
        exe = ps_quote(&exe.to_string_lossy()),
        dir = ps_quote(&dir.to_string_lossy()),
        icon = ps_quote(&format!("{},0", exe.display())),
    );
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .context("PowerShell 실행 실패")?;
    if !out.status.success() {
        bail!(
            "바로가기 생성 실패: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    if !lnk.exists() {
        bail!("바로가기 파일이 생성되지 않았습니다: {}", lnk.display());
    }
    Ok(lnk)
}

#[cfg(not(windows))]
pub fn install() -> Result<PathBuf> {
    bail!("탐색기 '보내기' 메뉴는 Windows에서만 지원합니다")
}

#[cfg(windows)]
pub fn remove() -> Result<()> {
    let lnk = shortcut_path().context("APPDATA 경로를 찾을 수 없습니다")?;
    if let Some(old) = legacy_shortcut_path() {
        let _ = std::fs::remove_file(old);
    }
    match std::fs::remove_file(&lnk) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("바로가기 삭제 실패: {}", lnk.display())),
    }
}

#[cfg(not(windows))]
pub fn remove() -> Result<()> {
    bail!("탐색기 '보내기' 메뉴는 Windows에서만 지원합니다")
}

#[cfg(windows)]
fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

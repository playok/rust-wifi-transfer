//! Validation and sanitizing of untrusted manifest paths (zip-slip protection).

use crate::util;

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

pub fn is_reserved_name(component: &str) -> bool {
    let base = component.split('.').next().unwrap_or(component);
    let base = base.trim();
    RESERVED.iter().any(|r| base.eq_ignore_ascii_case(r))
}

pub fn validate_component(component: &str) -> Result<(), String> {
    if component.is_empty() {
        return Err("빈 파일 이름".into());
    }
    if component == "." || component == ".." {
        return Err("상대 경로가 허용되지 않습니다".into());
    }
    if component.encode_utf16().count() > 255 {
        return Err("파일 이름이 너무 깁니다".into());
    }
    if component.ends_with(' ') || component.ends_with('.') {
        return Err("파일 이름이 공백 또는 점으로 끝납니다".into());
    }
    for c in component.chars() {
        if (c as u32) < 0x20 {
            return Err("파일 이름에 제어 문자가 있습니다".into());
        }
        if matches!(c, '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*') {
            return Err(format!("파일 이름에 사용할 수 없는 문자: {c}"));
        }
    }
    if is_reserved_name(component) {
        return Err(format!("예약된 이름: {component}"));
    }
    Ok(())
}

/// Validate a manifest relative path (`/` separated). Empty is allowed
/// (used for a root file).
pub fn validate_rel(rel: &str) -> Result<(), String> {
    if rel.len() > 30_000 {
        return Err("경로가 너무 깁니다".into());
    }
    if rel.is_empty() {
        return Ok(());
    }
    if rel.starts_with('/') || rel.ends_with('/') {
        return Err("잘못된 경로 형식".into());
    }
    for part in rel.split('/') {
        validate_component(part)?;
    }
    Ok(())
}

/// Sanitize a single component without failing the whole transfer.
pub fn sanitize(component: &str) -> String {
    util::sanitize_component(component)
}

/// Build a case-insensitive key for Windows path collision tracking.
pub fn path_key(path: &std::path::Path) -> String {
    let mut s = path.to_string_lossy().replace('/', "\\");
    if cfg!(windows) {
        s = s.to_lowercase();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid() {
        assert!(validate_rel("a/b/c.txt").is_ok());
        assert!(validate_rel("한글 폴더/파일.txt").is_ok());
        assert!(validate_rel("").is_ok());
    }

    #[test]
    fn traversal() {
        assert!(validate_rel("../evil").is_err());
        assert!(validate_rel("a/../../evil").is_err());
        assert!(validate_rel("a//b").is_err());
        assert!(validate_rel("/abs").is_err());
    }

    #[test]
    fn windows_names() {
        assert!(validate_component("CON").is_err());
        assert!(validate_component("con.txt").is_err());
        assert!(validate_component("a:b").is_err());
        assert!(validate_component("name.").is_err());
        assert!(validate_component("name ").is_err());
    }
}

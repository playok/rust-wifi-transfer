use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn system_time_ms(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

pub fn ms_to_system_time(ms: i64) -> SystemTime {
    if ms >= 0 {
        UNIX_EPOCH + Duration::from_millis(ms as u64)
    } else {
        UNIX_EPOCH - Duration::from_millis(ms.unsigned_abs())
    }
}

pub fn arch_label() -> String {
    match std::env::consts::ARCH {
        "x86_64" => "x64".to_string(),
        "aarch64" => "ARM64".to_string(),
        "x86" => "x86".to_string(),
        other => other.to_string(),
    }
}

pub fn default_device_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "PC".to_string())
}

pub fn fmt_bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

pub fn fmt_speed(bytes_per_sec: f64) -> String {
    format!("{}/s", fmt_bytes(bytes_per_sec.max(0.0) as u64))
}

pub fn fmt_eta(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "-".to_string();
    }
    let s = secs as u64;
    if s >= 3600 {
        format!("{}시간 {:02}분", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{}분 {:02}초", s / 60, s % 60)
    } else {
        format!("{s}초")
    }
}

/// Stable, short, human readable id derived from the static public key.
pub fn short_id(public_key: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(public_key);
    hex::encode(&h.finalize()[..8])
}

/// `abcd-efgh-ijkl` style fingerprint, used only for display.
pub fn fingerprint(public_key: &[u8]) -> String {
    let h = short_id(public_key);
    let mut out = String::new();
    for (i, c) in h.chars().enumerate() {
        if i > 0 && i % 4 == 0 {
            out.push('-');
        }
        out.push(c);
    }
    out
}

pub fn random_u64() -> u64 {
    rand::random()
}

pub fn random_token() -> [u8; 16] {
    rand::random()
}

/// Make a string safe to use as a single Windows file name component.
pub fn sanitize_component(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 0x20 => '_',
            c => c,
        })
        .collect();
    while s.ends_with(' ') || s.ends_with('.') {
        s.pop();
    }
    if s.is_empty() {
        s.push('_');
    }
    if crate::safe_path::is_reserved_name(&s) {
        s.insert(0, '_');
    }
    // NTFS component limit is 255 UTF-16 code units.
    if s.encode_utf16().count() > 255 {
        let mut truncated = String::new();
        let mut units = 0usize;
        for ch in s.chars() {
            let u = ch.len_utf16();
            if units + u > 255 {
                break;
            }
            units += u;
            truncated.push(ch);
        }
        s = truncated;
        while s.ends_with(' ') || s.ends_with('.') {
            s.pop();
        }
    }
    s
}

pub fn display_path(p: &std::path::Path) -> String {
    p.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes() {
        assert_eq!(fmt_bytes(0), "0 B");
        assert_eq!(fmt_bytes(1536), "1.5 KiB");
    }

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_component("a:b*c?"), "a_b_c_");
        assert_eq!(sanitize_component("name. "), "name");
        assert_eq!(sanitize_component("CON"), "_CON");
    }
}

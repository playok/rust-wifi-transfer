//! Filesystem helpers with Windows specifics: long paths, sparse files,
//! attribute preservation and positional I/O.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use crate::proto::Extent;
use crate::util;

#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;

pub const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
pub const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
pub const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x20;
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
pub const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;

#[derive(Clone, Copy)]
pub struct MetaInfo {
    pub size: u64,
    pub mtime_ms: i64,
    pub ctime_ms: i64,
    pub attrs: u32,
}

pub fn meta_info(path: &Path) -> io::Result<MetaInfo> {
    let m = std::fs::symlink_metadata(path)?;
    Ok(MetaInfo {
        size: m.len(),
        mtime_ms: m.modified().map(util::system_time_ms).unwrap_or(0),
        ctime_ms: m.created().map(util::system_time_ms).unwrap_or(0),
        attrs: raw_attrs(&m),
    })
}

fn raw_attrs(m: &std::fs::Metadata) -> u32 {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes()
    }
    #[cfg(not(windows))]
    {
        let _ = m;
        0
    }
}

/// Prefix a path with `\\?\` (or `\\?\UNC\`) so that the Win32 layer accepts
/// paths longer than MAX_PATH.
#[cfg(windows)]
pub fn ext_path(path: &Path) -> PathBuf {
    use std::ffi::OsString;
    use std::path::Component;

    let s = path.as_os_str();
    if s.to_string_lossy().starts_with(r"\\?\") {
        return path.to_path_buf();
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
    };
    let mut comps = abs.components();
    match comps.next() {
        Some(Component::Prefix(prefix)) => {
            let prefix_s = prefix.as_os_str().to_string_lossy().to_string();
            if prefix_s.starts_with(r"\\") {
                // UNC: \\server\share -> \\?\UNC\server\share
                let rest = abs
                    .strip_prefix(prefix.as_os_str())
                    .unwrap_or(&abs)
                    .to_string_lossy()
                    .trim_start_matches('\\')
                    .to_string();
                PathBuf::from(format!(r"\\?\UNC\{}", rest))
            } else {
                let mut out = OsString::from(r"\\?\");
                out.push(abs.as_os_str());
                PathBuf::from(out)
            }
        }
        _ => {
            let mut out = OsString::from(r"\\?\");
            out.push(abs.as_os_str());
            PathBuf::from(out)
        }
    }
}

#[cfg(not(windows))]
pub fn ext_path(path: &Path) -> PathBuf {
    path.to_path_buf()
}

pub fn create_dir_all(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(ext_path(path))
}

/// Open a file for buffered sequential reading. Uses FILE_FLAG_SEQUENTIAL_SCAN
/// on Windows so the cache manager can read ahead aggressively.
pub fn open_read(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
        opts.custom_flags(FILE_FLAG_SEQUENTIAL_SCAN);
    }
    opts.open(ext_path(path))
}

pub fn open_write_new(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(ext_path(path))
}

pub fn open_read_write(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(ext_path(path))
}

/// Positional read. Safe to call concurrently for disjoint ranges.
pub fn pread(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        file.seek_read(buf, offset)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_at(buf, offset)
    }
    #[cfg(not(any(windows, unix)))]
    {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = file.try_clone()?;
        f.seek(SeekFrom::Start(offset))?;
        f.read(buf)
    }
}

pub fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    let mut done = 0usize;
    while done < buf.len() {
        let n = pread(file, &mut buf[done..], offset + done as u64)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "파일이 예상보다 짧습니다",
            ));
        }
        done += n;
    }
    Ok(())
}

pub fn pwrite(file: &File, buf: &[u8], offset: u64) -> io::Result<usize> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        file.seek_write(buf, offset)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.write_at(buf, offset)
    }
    #[cfg(not(any(windows, unix)))]
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = file.try_clone()?;
        f.seek(SeekFrom::Start(offset))?;
        f.write(buf)
    }
}

pub fn write_all_at(file: &File, buf: &[u8], offset: u64) -> io::Result<()> {
    let mut done = 0usize;
    while done < buf.len() {
        let n = pwrite(file, &buf[done..], offset + done as u64)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "디스크 쓰기 실패"));
        }
        done += n;
    }
    Ok(())
}

pub fn set_len(file: &File, size: u64) -> io::Result<()> {
    file.set_len(size)
}

pub fn free_space(path: &Path) -> u64 {
    fs2::available_space(ext_path(path)).unwrap_or(0)
}

pub fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(ext_path(path)).is_ok()
}

pub fn is_dir(path: &Path) -> bool {
    std::fs::metadata(ext_path(path))
        .map(|m| m.is_dir())
        .unwrap_or(false)
}

/// True only for a real directory (not a symlink or junction).
pub fn is_real_dir(path: &Path) -> bool {
    match std::fs::symlink_metadata(ext_path(path)) {
        Ok(m) => m.is_dir() && raw_attrs(&m) & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        Err(_) => false,
    }
}

/// Create a symlink. On Windows the target type (file/dir) determines which
/// API is used. Creating symlinks requires Developer Mode or SeCreateSymbolicLinkPrivilege.
pub fn create_symlink(link_path: &Path, target: &str) -> io::Result<()> {
    let target_path = Path::new(target);
    let resolved = if target_path.is_absolute() {
        target_path.to_path_buf()
    } else {
        link_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(target_path)
    };
    let target_is_dir = std::fs::metadata(ext_path(&resolved))
        .map(|m| m.is_dir())
        .unwrap_or(false);
    #[cfg(windows)]
    {
        if target_is_dir {
            std::os::windows::fs::symlink_dir(target, ext_path(link_path))
        } else {
            std::os::windows::fs::symlink_file(target, ext_path(link_path))
        }
    }
    #[cfg(unix)]
    {
        let _ = target_is_dir;
        std::os::unix::fs::symlink(target, ext_path(link_path))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (link_path, target, target_is_dir);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "symlink not supported",
        ))
    }
}

pub fn remove_file_quiet(path: &Path) {
    let _ = clear_readonly(path);
    let _ = std::fs::remove_file(ext_path(path));
}

pub fn rename_replace(from: &Path, to: &Path) -> io::Result<()> {
    let _ = clear_readonly(to);
    std::fs::rename(ext_path(from), ext_path(to))
}

pub fn clear_readonly(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{
            GetFileAttributesW, SetFileAttributesW, FILE_FLAGS_AND_ATTRIBUTES,
            INVALID_FILE_ATTRIBUTES,
        };
        let wide: Vec<u16> = ext_path(path)
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let attrs = GetFileAttributesW(PCWSTR(wide.as_ptr()));
            if attrs == INVALID_FILE_ATTRIBUTES {
                return Err(io::Error::last_os_error());
            }
            let new = FILE_FLAGS_AND_ATTRIBUTES(attrs & !FILE_ATTRIBUTE_READONLY);
            SetFileAttributesW(PCWSTR(wide.as_ptr()), new)
                .map_err(|e| io::Error::other(e.to_string()))?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(path)?.permissions();
        let mode = perms.mode();
        perms.set_mode(mode | 0o200);
        std::fs::set_permissions(path, perms)
    }
}

/// Apply mtime and Windows attributes. Best effort: failures are returned for logging.
#[allow(deprecated)]
pub fn apply_meta(path: &Path, mtime_ms: i64, attrs: u32) -> io::Result<()> {
    let t = util::ms_to_system_time(mtime_ms);
    let ft = filetime::FileTime::from_system_time(t);
    let _ = filetime::set_file_times(ext_path(path), ft, ft);

    #[cfg(windows)]
    {
        // Preserve only harmless attributes. Never set DIRECTORY or REPARSE_POINT.
        let mask = FILE_ATTRIBUTE_READONLY
            | FILE_ATTRIBUTE_HIDDEN
            | FILE_ATTRIBUTE_SYSTEM
            | FILE_ATTRIBUTE_ARCHIVE;
        let value = attrs & mask;
        if value != 0 {
            use std::os::windows::ffi::OsStrExt;
            use windows::core::PCWSTR;
            use windows::Win32::Storage::FileSystem::{
                SetFileAttributesW, FILE_FLAGS_AND_ATTRIBUTES,
            };
            let wide: Vec<u16> = ext_path(path)
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            unsafe {
                SetFileAttributesW(PCWSTR(wide.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(value))
                    .map_err(|e| io::Error::other(e.to_string()))?;
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = attrs;
    }
    Ok(())
}

/// Mark a file sparse. Returns true on success.
#[cfg(windows)]
pub fn set_sparse(file: &File) -> bool {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Ioctl::FSCTL_SET_SPARSE;
    use windows::Win32::System::IO::DeviceIoControl;
    let handle = HANDLE(file.as_raw_handle());
    let mut returned = 0u32;
    unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_SPARSE,
            None,
            0,
            None,
            0,
            Some(&mut returned),
            None,
        )
        .is_ok()
    }
}

#[cfg(not(windows))]
pub fn set_sparse(_file: &File) -> bool {
    false
}

/// Query allocated extents of a sparse file. Returns `None` if the file is not
/// sparse (or the query is unsupported), in which case the caller transfers the
/// whole logical range.
#[cfg(windows)]
pub fn sparse_extents(file: &File, size: u64) -> Option<Vec<Extent>> {
    use windows::Win32::Foundation::{ERROR_MORE_DATA, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        FileStandardInfo, GetFileInformationByHandleEx, FILE_STANDARD_INFO,
    };
    use windows::Win32::System::Ioctl::{
        FILE_ALLOCATED_RANGE_BUFFER, FSCTL_QUERY_ALLOCATED_RANGES,
    };
    use windows::Win32::System::IO::DeviceIoControl;

    if size == 0 {
        return Some(Vec::new());
    }
    let handle = HANDLE(file.as_raw_handle());
    let mut std_info = FILE_STANDARD_INFO::default();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileStandardInfo,
            &mut std_info as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
        )
    };
    if ok.is_err() {
        return None;
    }
    if std_info.AllocationSize >= std_info.EndOfFile {
        return None;
    }

    const ENTRIES: usize = 512;
    let mut out = vec![FILE_ALLOCATED_RANGE_BUFFER::default(); ENTRIES];
    let mut ranges: Vec<Extent> = Vec::new();
    let mut offset = 0i64;
    while offset < size as i64 {
        let input = FILE_ALLOCATED_RANGE_BUFFER {
            FileOffset: offset,
            Length: size as i64 - offset,
        };
        let mut returned = 0u32;
        let res = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_QUERY_ALLOCATED_RANGES,
                Some(&input as *const _ as *const core::ffi::c_void),
                std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>() as u32,
                Some(out.as_mut_ptr() as *mut core::ffi::c_void),
                (out.len() * std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>()) as u32,
                Some(&mut returned),
                None,
            )
        };
        let more = match res {
            Ok(()) => false,
            Err(e) => {
                if e.code() == ERROR_MORE_DATA.to_hresult() && returned > 0 {
                    true
                } else {
                    return None;
                }
            }
        };
        let count = (returned as usize) / std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>();
        for r in out.iter().take(count) {
            if r.Length > 0 {
                ranges.push(Extent {
                    offset: r.FileOffset.max(0) as u64,
                    len: r.Length as u64,
                });
            }
        }
        if !more {
            break;
        }
        offset = match ranges.last() {
            Some(r) => (r.offset + r.len) as i64,
            None => break,
        };
    }
    Some(ranges)
}

#[cfg(not(windows))]
pub fn sparse_extents(_file: &File, _size: u64) -> Option<Vec<Extent>> {
    None
}

/// True if the file is a reparse point that we cannot replicate (cloud
/// placeholder, appexec link, ...). Symlinks and junctions are handled
/// separately with `read_link`.
pub fn is_unsupported_reparse(attrs: u32, path: &Path) -> bool {
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return false;
    }
    std::fs::read_link(ext_path(path)).is_err()
}

/// Allocate a unique name inside `parent` (case-insensitive on Windows).
pub fn unique_child(
    parent: &Path,
    name: &str,
    is_dir: bool,
    reserved: &mut std::collections::HashSet<String>,
) -> PathBuf {
    let mut candidate = name.to_string();
    let mut n = 2u32;
    loop {
        let path = parent.join(&candidate);
        let key = crate::safe_path::path_key(&path);
        if !reserved.contains(&key) && !exists(&path) {
            reserved.insert(key);
            return path;
        }
        // If it already exists as a directory and we want a directory, merging is
        // handled by the caller; here we always pick a fresh name.
        let (stem, ext) = split_name(name, is_dir);
        let suffix = if ext.is_empty() {
            format!(" ({n})")
        } else {
            format!(" ({n}).{ext}")
        };
        candidate = fit_component(&stem, &suffix);
        n += 1;
        if n > 10_000 {
            // Practically unreachable; fall back to a random suffix.
            candidate = format!(
                "{stem}-{}{}",
                util::random_u64() % 100000,
                if ext.is_empty() {
                    String::new()
                } else {
                    format!(".{ext}")
                }
            );
        }
    }
}

fn split_name(name: &str, is_dir: bool) -> (String, String) {
    if is_dir {
        return (name.to_string(), String::new());
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), ext.to_string()),
        _ => (name.to_string(), String::new()),
    }
}

/// Keep a component within the NTFS 255 UTF-16 limit.
fn fit_component(component: &str, suffix: &str) -> String {
    let suffix_units = suffix.encode_utf16().count();
    if component.encode_utf16().count() + suffix_units <= 255 {
        return format!("{component}{suffix}");
    }
    let mut out = String::new();
    let mut units = 0usize;
    for ch in component.chars() {
        let u = ch.len_utf16();
        if units + u + suffix_units > 255 {
            break;
        }
        units += u;
        out.push(ch);
    }
    while out.ends_with(' ') || out.ends_with('.') {
        out.pop();
    }
    format!("{out}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positional_io() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.bin");
        let f = open_read_write(&path).unwrap();
        set_len(&f, 1024).unwrap();
        write_all_at(&f, b"hello", 100).unwrap();
        let mut buf = [0u8; 5];
        read_exact_at(&f, &mut buf, 100).unwrap();
        assert_eq!(&buf, b"hello");
    }

    #[test]
    fn unique_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"x").unwrap();
        let mut reserved = Default::default();
        let p = unique_child(dir.path(), "a.txt", false, &mut reserved);
        assert_eq!(p.file_name().unwrap(), "a (2).txt");
    }
}

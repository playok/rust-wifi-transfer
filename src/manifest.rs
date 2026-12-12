//! Build a transfer manifest from dropped files/folders without reading file data.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{bail, Context, Result};
use walkdir::WalkDir;

use crate::fsutil;
use crate::proto::{Entry, EntryKind, Extent, RootInfo, MAX_MANIFEST_ENTRIES};
use crate::util;

pub struct ScanResult {
    pub roots: Vec<RootInfo>,
    /// Local source path for each root (not sent over the wire).
    pub root_paths: Vec<PathBuf>,
    pub entries: Vec<Entry>,
    pub total_bytes: u64,
    pub total_logical: u64,
    pub total_files: u64,
    pub total_dirs: u64,
    pub warnings: Vec<String>,
}

impl ScanResult {
    pub fn source_path(&self, entry: &Entry) -> PathBuf {
        let base = &self.root_paths[entry.root as usize];
        if entry.rel.is_empty() {
            base.clone()
        } else {
            let mut p = base.clone();
            for part in entry.rel.split('/') {
                p.push(part);
            }
            p
        }
    }
}

pub fn scan(paths: &[PathBuf], cancel: &AtomicBool) -> Result<ScanResult> {
    if paths.is_empty() {
        bail!("전송할 파일이 없습니다");
    }

    let mut out = ScanResult {
        roots: Vec::new(),
        root_paths: Vec::new(),
        entries: Vec::new(),
        total_bytes: 0,
        total_logical: 0,
        total_files: 0,
        total_dirs: 0,
        warnings: Vec::new(),
    };

    for path in paths {
        if cancel.load(Ordering::Relaxed) {
            bail!("취소됨");
        }
        let abs = std::path::absolute(path).unwrap_or_else(|_| path.clone());
        let meta = std::fs::symlink_metadata(&abs)
            .with_context(|| format!("경로를 읽을 수 없습니다: {}", abs.display()))?;
        let name = abs
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|n| !n.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!("드라이브 루트는 전송할 수 없습니다: {}", abs.display())
            })?;

        let attrs = meta_attrs(&meta);
        let mtime = meta.modified().map(util::system_time_ms).unwrap_or(0);
        let root_index = out.roots.len() as u32;

        if meta.file_type().is_symlink() || (attrs & fsutil::FILE_ATTRIBUTE_REPARSE_POINT != 0) {
            match std::fs::read_link(&abs) {
                Ok(target) => {
                    out.roots.push(RootInfo {
                        name: name.clone(),
                        kind: EntryKind::Symlink,
                        mtime_ms: mtime,
                        attrs,
                        link: Some(target.to_string_lossy().to_string()),
                    });
                    out.root_paths.push(abs.clone());
                    out.entries.push(Entry {
                        root: root_index,
                        rel: String::new(),
                        kind: EntryKind::Symlink,
                        size: 0,
                        mtime_ms: mtime,
                        ctime_ms: meta.created().map(util::system_time_ms).unwrap_or(0),
                        attrs,
                        link: Some(target.to_string_lossy().to_string()),
                        allocated: None,
                    });
                }
                Err(_) => {
                    out.warnings
                        .push(format!("링크를 읽을 수 없어 건너뜀: {}", abs.display()));
                }
            }
            continue;
        }

        if meta.is_dir() {
            out.roots.push(RootInfo {
                name: name.clone(),
                kind: EntryKind::Dir,
                mtime_ms: mtime,
                attrs,
                link: None,
            });
            out.root_paths.push(abs.clone());
            scan_dir(&abs, root_index, &mut out, cancel)?;
        } else if meta.is_file() {
            out.roots.push(RootInfo {
                name: name.clone(),
                kind: EntryKind::File,
                mtime_ms: mtime,
                attrs,
                link: None,
            });
            out.root_paths.push(abs.clone());
            let size = meta.len();
            let allocated = if size > 0 && attrs & fsutil::FILE_ATTRIBUTE_SPARSE_FILE != 0 {
                fsutil::open_read(&abs)
                    .ok()
                    .and_then(|f| fsutil::sparse_extents(&f, size))
            } else {
                None
            };
            let entry = Entry {
                root: root_index,
                rel: String::new(),
                kind: EntryKind::File,
                size,
                mtime_ms: mtime,
                ctime_ms: meta.created().map(util::system_time_ms).unwrap_or(0),
                attrs,
                link: None,
                allocated,
            };
            out.total_bytes += entry.transfer_len();
            out.total_logical += size;
            out.total_files += 1;
            out.entries.push(entry);
        } else {
            out.warnings
                .push(format!("지원하지 않는 파일 형식: {}", abs.display()));
        }

        if out.entries.len() > MAX_MANIFEST_ENTRIES {
            bail!("파일이 너무 많습니다 (최대 {MAX_MANIFEST_ENTRIES}개)");
        }
    }

    if out.roots.is_empty() {
        bail!("전송할 수 있는 항목이 없습니다");
    }
    Ok(out)
}

fn scan_dir(root: &Path, root_index: u32, out: &mut ScanResult, cancel: &AtomicBool) -> Result<()> {
    let mut seen: HashSet<String> = HashSet::new();
    for item in WalkDir::new(root).follow_links(false).into_iter() {
        if cancel.load(Ordering::Relaxed) {
            bail!("취소됨");
        }
        let item = match item {
            Ok(i) => i,
            Err(e) => {
                out.warnings.push(format!("읽기 오류: {e}"));
                continue;
            }
        };
        if item.depth() == 0 {
            continue;
        }
        let path = item.path();
        let rel = match path.strip_prefix(root) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let rel = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join("/");
        if rel.is_empty() || !seen.insert(rel.clone()) {
            continue;
        }
        let meta = match std::fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) => {
                out.warnings
                    .push(format!("속성 읽기 실패 {}: {e}", path.display()));
                continue;
            }
        };
        let attrs = meta_attrs(&meta);
        let mtime = meta.modified().map(util::system_time_ms).unwrap_or(0);
        let ctime = meta.created().map(util::system_time_ms).unwrap_or(0);

        if meta.file_type().is_symlink() || (attrs & fsutil::FILE_ATTRIBUTE_REPARSE_POINT != 0) {
            match std::fs::read_link(path) {
                Ok(target) => {
                    out.entries.push(Entry {
                        root: root_index,
                        rel,
                        kind: EntryKind::Symlink,
                        size: 0,
                        mtime_ms: mtime,
                        ctime_ms: ctime,
                        attrs,
                        link: Some(target.to_string_lossy().to_string()),
                        allocated: None,
                    });
                }
                Err(_) => {
                    out.warnings.push(format!(
                        "클라우드/재분석 지점은 건너뜁니다: {}",
                        path.display()
                    ));
                }
            }
            continue;
        }

        if meta.is_dir() {
            out.total_dirs += 1;
            out.entries.push(Entry {
                root: root_index,
                rel,
                kind: EntryKind::Dir,
                size: 0,
                mtime_ms: mtime,
                ctime_ms: ctime,
                attrs,
                link: None,
                allocated: None,
            });
        } else if meta.is_file() {
            let size = meta.len();
            let allocated = if size > 0 && attrs & fsutil::FILE_ATTRIBUTE_SPARSE_FILE != 0 {
                fsutil::open_read(path)
                    .ok()
                    .and_then(|f| fsutil::sparse_extents(&f, size))
            } else {
                None
            };
            let entry = Entry {
                root: root_index,
                rel,
                kind: EntryKind::File,
                size,
                mtime_ms: mtime,
                ctime_ms: ctime,
                attrs,
                link: None,
                allocated,
            };
            out.total_bytes += entry.transfer_len();
            out.total_logical += size;
            out.total_files += 1;
            out.entries.push(entry);
        }

        if out.entries.len() > MAX_MANIFEST_ENTRIES {
            bail!("파일이 너무 많습니다 (최대 {MAX_MANIFEST_ENTRIES}개)");
        }
    }
    Ok(())
}

fn meta_attrs(meta: &std::fs::Metadata) -> u32 {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes()
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        0
    }
}

/// Split a file's transfer size into work ranges.
pub fn split_ranges(entry: &Entry, range_size: u64) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    match &entry.allocated {
        Some(extents) => {
            for e in extents {
                push_split(&mut out, e.offset, e.len, range_size);
            }
        }
        None => push_split(&mut out, 0, entry.size, range_size),
    }
    out
}

fn push_split(out: &mut Vec<(u64, u64)>, offset: u64, len: u64, range_size: u64) {
    let range_size = range_size.max(64 * 1024);
    let mut pos = offset;
    let end = offset.saturating_add(len);
    while pos < end {
        let n = (end - pos).min(range_size);
        out.push((pos, n));
        pos += n;
    }
}

pub fn total_extent_len(extents: &[Extent]) -> u64 {
    extents.iter().map(|e| e.len).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_even() {
        let e = Entry {
            root: 0,
            rel: "a".into(),
            kind: EntryKind::File,
            size: 3 * 65536 + 5,
            mtime_ms: 0,
            ctime_ms: 0,
            attrs: 0,
            link: None,
            allocated: None,
        };
        let r = split_ranges(&e, 65536);
        assert_eq!(
            r,
            vec![(0, 65536), (65536, 65536), (131072, 65536), (196608, 5)]
        );
    }

    #[test]
    fn scan_tree() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("a.txt"), b"hello").unwrap();
        std::fs::write(dir.path().join("sub/b.bin"), b"12345678").unwrap();
        let cancel = AtomicBool::new(false);
        let scan = scan(&[dir.path().to_path_buf()], &cancel).unwrap();
        assert_eq!(scan.roots.len(), 1);
        assert_eq!(scan.total_files, 2);
        assert_eq!(scan.total_logical, 13);
        assert_eq!(scan.roots[0].kind, EntryKind::Dir);
    }
}

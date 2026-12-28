//! 打包源安全遍历：全程 `symlink_metadata` 不跟随符号链接与 Windows
//! NTFS Junction/ReparsePoint，跳过设备/FIFO 等特殊文件并记录报告项；
//! 结果按归档内相对路径字典序排序，保证同一批源文件新建出的归档结构稳定可复现。

use crate::error::{ArchiveError, ArchiveErrorCode};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct PackSourceItem {
    pub full_path: PathBuf,
    /// 归档内路径（始终以 '/' 分隔，不含前导 '/'）。
    pub archive_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime_unix_s: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct SkippedItem {
    /// 归档内相对路径（脱敏展示名，不含宿主绝对路径）。
    pub path: String,
    /// "symlink" | "special" | "invalidName"
    pub kind: &'static str,
}

#[derive(Debug, Default)]
pub struct WalkedSources {
    pub items: Vec<PackSourceItem>,
    pub total_bytes: u64,
    pub skipped: Vec<SkippedItem>,
}

fn is_reparse_or_symlink(md: &fs::Metadata) -> bool {
    if md.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (md.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn mtime_of(md: &fs::Metadata) -> Option<i64> {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

/// `sources` 为 (宿主完整路径, 归档顶层显示名)。
pub fn walk_sources_no_follow(
    sources: &[(PathBuf, String)],
) -> Result<WalkedSources, ArchiveError> {
    let mut out = WalkedSources::default();
    let mut stack: Vec<(PathBuf, String)> = sources.to_vec();
    let mut guard = 0usize;
    while let Some((full, archive_path)) = stack.pop() {
        guard += 1;
        if guard > 200_000 {
            return Err(ArchiveError::new(
                ArchiveErrorCode::QuotaExceeded,
                "source tree walk exceeded item guard",
            ));
        }
        let md = fs::symlink_metadata(&full)
            .map_err(|e| ArchiveError::io(format!("symlink_metadata failed: {e}")))?;
        if is_reparse_or_symlink(&md) {
            out.skipped.push(SkippedItem {
                path: archive_path,
                kind: "symlink",
            });
            continue;
        }
        if md.is_dir() {
            out.items.push(PackSourceItem {
                full_path: full.clone(),
                archive_path: archive_path.clone(),
                is_dir: true,
                size: 0,
                mtime_unix_s: mtime_of(&md),
            });
            let mut children: Vec<_> = fs::read_dir(&full)
                .map_err(|e| ArchiveError::io(format!("read_dir failed: {e}")))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| ArchiveError::io(format!("read_dir entry failed: {e}")))?;
            children.sort_by_key(|e| e.file_name());
            for entry in children.into_iter().rev() {
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    out.skipped.push(SkippedItem {
                        path: format!("{archive_path}/<non-utf8>"),
                        kind: "invalidName",
                    });
                    continue;
                };
                let child_archive = if archive_path.is_empty() {
                    name_str.to_string()
                } else {
                    format!("{archive_path}/{name_str}")
                };
                stack.push((entry.path(), child_archive));
            }
        } else if md.is_file() {
            out.items.push(PackSourceItem {
                full_path: full,
                archive_path,
                is_dir: false,
                size: md.len(),
                mtime_unix_s: mtime_of(&md),
            });
            out.total_bytes = out.total_bytes.saturating_add(md.len());
        } else {
            out.skipped.push(SkippedItem {
                path: archive_path,
                kind: "special",
            });
        }
    }
    out.items
        .sort_by(|a, b| a.archive_path.cmp(&b.archive_path));
    out.skipped.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// 校验归档内相对路径（打包侧防御性检查，避免把非法路径写进包）。
pub fn validate_archive_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.len() > 1024 {
        return false;
    }
    for comp in path.split('/') {
        if comp.is_empty()
            || comp == "."
            || comp == ".."
            || comp.contains('\\')
            || comp.contains(':')
        {
            return false;
        }
    }
    true
}

/// 仅用于测试/诊断：判断路径是否位于 `base` 内（不跟随链接）。
pub fn is_within(base: &Path, candidate: &Path) -> bool {
    candidate.starts_with(base)
}

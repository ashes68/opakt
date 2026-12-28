//! Opakt 多格式支持 · 格式无关核心层。
//!
//! 职责（严格单向、无环）：
//! - SafeExtractor 唯一安全解压管道（`safe_pipe`）：路径净化、增量预检、实时配额、
//!   Staging 事务与三档冲突提交策略、取消标记；
//! - 打包源安全遍历 `walk`（不跟随 symlink / NTFS Junction）；
//! - 魔数嗅探 `sniff`；
//! - 统一格式能力矩阵 `capability`、统一完整性等级；
//! - 统一错误模型 `error`；
//! - ZIP 文件名编码 `name_codec`、纯 Rust Zstd 帧编解码 `zstd_pure`。
//!
//! 注意：本 crate 以及任何格式适配 crate 的正式代码中，禁止出现启动外部命令行压缩
//! 工具或 Job Object 强杀子进程的代码；测试所需外部参照工具只允许存在于 `tests/`。

pub mod capability;
pub mod error;
pub mod name_codec;
pub mod safe_pipe;
pub mod sniff;
pub mod walk;
pub mod zstd_pure;

pub use capability::{
    all_capabilities, capability_for, is_tar_family, FormatCapabilityMatrix, IntegrityLevel,
    FORMAT_IDS, FORMAT_PAKT, FORMAT_SEVENZ, FORMAT_TAR, FORMAT_TAR_BZ2, FORMAT_TAR_GZ,
    FORMAT_TAR_XZ, FORMAT_TAR_ZST, FORMAT_ZIP, ZIP_FILENAME_PRIVACY_WARNING,
};
pub use error::{ArchiveError, ArchiveErrorCode};
pub use safe_pipe::{
    cancel_io_error, commit_staged_batch, commit_staged_file, drain_to_eof, preflight_plan,
    publish_file_no_replace, sanitize_member_name, scan_target_conflicts,
    strip_verbatim_for_display, write_file_atomic, write_staged_file, CancelErrorMarker,
    CommitPolicy, CommitSummary, ExtractError, IncrementalPreflight, LiveBudget, PathRejectReason,
    PlannedEntry, PlannedKind, PreflightError, RawEntryMeta, SafePolicy, StagedFileItem,
    StagingArea,
};
pub use sniff::{sniff_path, SniffOutcome};
pub use walk::{walk_sources_no_follow, PackSourceItem, SkippedItem, WalkedSources};

use std::path::Path;
use std::sync::atomic::AtomicBool;

/// 统一进度回调载荷（与格式无关）。
#[derive(Debug, Clone, Copy)]
pub struct ProgressUpdate {
    pub phase: &'static str,
    pub processed_bytes: u64,
    pub total_bytes: Option<u64>,
    pub completed: u64,
    pub total: Option<u64>,
}

/// 统一取消旗标类型（与 Pakt 的取消令牌分开：适配器层用 std 原子布尔）。
pub type CancelFlag = std::sync::Arc<AtomicBool>;

/// 解压/校验进度回调。
pub type ProgressFn<'a> = &'a (dyn Fn(ProgressUpdate) + Send + Sync);

/// 解压同名冲突策略（与 `safe_pipe::CommitPolicy` 一一对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConflictMode {
    #[default]
    FailAndRollback,
    SkipExisting,
    OverwriteWithBackup,
}

impl From<ConflictMode> for CommitPolicy {
    fn from(mode: ConflictMode) -> Self {
        match mode {
            ConflictMode::FailAndRollback => CommitPolicy::FailAndRollback,
            ConflictMode::SkipExisting => CommitPolicy::SkipExisting,
            ConflictMode::OverwriteWithBackup => CommitPolicy::OverwriteWithBackup,
        }
    }
}

/// 解压结果中的单个已落盘条目。
#[derive(Debug, Clone)]
pub struct ExtractedItem {
    pub path: String,
    pub kind: &'static str, // "file" | "directory"
    pub bytes: u64,
}

/// 解压/打包过程中的提示级警告（路径为包内相对路径，绝不含宿主绝对路径）。
#[derive(Debug, Clone)]
pub struct ArchiveWarning {
    pub path: String,
    pub kind: &'static str,
    /// 固定用户文案。
    pub message: &'static str,
}

impl ArchiveWarning {
    pub fn skipped_symlink(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            kind: "skipped_symlink",
            message: "已跳过符号链接/硬链接条目（不会还原链接）",
        }
    }

    pub fn skipped_special(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            kind: "skipped_special_file",
            message: "已跳过特殊文件条目（设备/命名管道等）",
        }
    }

    pub fn skipped_anti_item(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            kind: "skipped_anti_item",
            message: "已跳过 7z 删除标记条目（anti-item）",
        }
    }
}

/// 解压结果（所有格式统一）。
#[derive(Debug, Clone, Default)]
pub struct ExtractOutcome {
    pub extracted: Vec<ExtractedItem>,
    pub warnings: Vec<ArchiveWarning>,
    pub skipped_existing: Vec<String>,
    pub replaced_with_backup: usize,
    pub processed_bytes: u64,
}

/// 校验结果（所有格式统一）。
#[derive(Debug, Clone)]
pub struct VerifyOutcome {
    pub integrity_level: IntegrityLevel,
    pub entries_checked: usize,
    pub password_used: bool,
    /// 加密 ZIP 未提供密码时只能做中央目录结构预检，绝不宣称校验通过。
    pub central_directory_only: bool,
    pub processed_bytes: u64,
    /// 7z 等格式的方法汇总（如含 PPMd 的慢速提示）。
    pub methods_summary: Vec<String>,
}

/// 安全创建目录：逐级检查非 reparse point / Junction，已存在为目录时视作成功。
/// 返回是否本次新建。
pub fn ensure_dir_safe(dest_canon: &Path, components: &[String]) -> Result<bool, ArchiveError> {
    if components.is_empty() {
        return Err(ArchiveError::new(
            ArchiveErrorCode::PathRejected,
            "empty components",
        ));
    }
    for c in components {
        if c.is_empty() || c == "." || c == ".." || c.contains('/') || c.contains('\\') {
            return Err(ArchiveError::new(
                ArchiveErrorCode::PathRejected,
                "non-pure component",
            ));
        }
    }
    let mut cur = dest_canon.to_path_buf();
    let mut created = false;
    for (idx, comp) in components.iter().enumerate() {
        cur.push(comp);
        let is_last = idx + 1 == components.len();
        match std::fs::symlink_metadata(&cur) {
            Ok(md) => {
                let is_reparse = md.file_type().is_symlink() || {
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::MetadataExt;
                        (md.file_attributes() & 0x0400) != 0
                    }
                    #[cfg(not(windows))]
                    {
                        false
                    }
                };
                if is_reparse {
                    return Err(ArchiveError::new(
                        ArchiveErrorCode::ReparseEscapeBlocked,
                        strip_verbatim_for_display(&cur),
                    ));
                }
                if !md.is_dir() {
                    if is_last {
                        return Err(ArchiveError::new(
                            ArchiveErrorCode::FileDirConflict,
                            format!("{comp} exists as file"),
                        ));
                    }
                    return Err(ArchiveError::new(
                        ArchiveErrorCode::ReparseEscapeBlocked,
                        strip_verbatim_for_display(&cur),
                    ));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&cur)
                    .map_err(|err| ArchiveError::io(format!("create_dir failed: {err}")))?;
                created = true;
            }
            Err(e) => return Err(ArchiveError::io(format!("symlink_metadata failed: {e}"))),
        }
    }
    Ok(created)
}

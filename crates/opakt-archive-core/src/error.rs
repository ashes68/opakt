//! 统一错误模型：格式适配器只产出 [`ArchiveError`]，由 Bridge 映射为稳定的
//! `BridgeError.code` 白名单字符串，绝不把宿主路径或底层 Debug 字符串透传给前端。

use crate::safe_pipe::{ExtractError, PreflightError};
use std::fmt;

/// 稳定的错误码枚举。所有 `as_str()` 返回值都属于 Bridge 契约白名单。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveErrorCode {
    UnsupportedFormat,
    UnsupportedSingleStreamCompression,
    PasswordRequired,
    WrongPassword,
    LegacyEncryptionWeak,
    CorruptedData,
    IncompleteArchive,
    KdfTooExpensive,
    MemoryLimitExceeded,
    QuotaExceeded,
    PathRejected,
    NameCollision,
    FileDirConflict,
    ReparseEscapeBlocked,
    ExistsNoOverwrite,
    TargetConflicts,
    RecoveryBackupPreserved,
    InsufficientDiskSpace,
    PackExistsError,
    PasswordUnsupportedByFormat,
    Cancelled,
    IoError,
    Internal,
    InvalidRequest,
}

impl ArchiveErrorCode {
    pub const ALL: &'static [ArchiveErrorCode] = &[
        Self::UnsupportedFormat,
        Self::UnsupportedSingleStreamCompression,
        Self::PasswordRequired,
        Self::WrongPassword,
        Self::LegacyEncryptionWeak,
        Self::CorruptedData,
        Self::IncompleteArchive,
        Self::KdfTooExpensive,
        Self::MemoryLimitExceeded,
        Self::QuotaExceeded,
        Self::PathRejected,
        Self::NameCollision,
        Self::FileDirConflict,
        Self::ReparseEscapeBlocked,
        Self::ExistsNoOverwrite,
        Self::TargetConflicts,
        Self::RecoveryBackupPreserved,
        Self::InsufficientDiskSpace,
        Self::PackExistsError,
        Self::PasswordUnsupportedByFormat,
        Self::Cancelled,
        Self::IoError,
        Self::Internal,
        Self::InvalidRequest,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedFormat => "unsupported_format",
            Self::UnsupportedSingleStreamCompression => "unsupported_single_stream_compression",
            Self::PasswordRequired => "password_required",
            Self::WrongPassword => "wrong_password",
            Self::LegacyEncryptionWeak => "legacy_encryption_weak",
            Self::CorruptedData => "corrupted_data",
            Self::IncompleteArchive => "incomplete_archive",
            Self::KdfTooExpensive => "kdf_too_expensive",
            Self::MemoryLimitExceeded => "memory_limit_exceeded",
            Self::QuotaExceeded => "quota_exceeded",
            Self::PathRejected => "path_rejected",
            Self::NameCollision => "name_collision",
            Self::FileDirConflict => "file_dir_conflict",
            Self::ReparseEscapeBlocked => "reparse_escape_blocked",
            Self::ExistsNoOverwrite => "exists_no_overwrite",
            Self::TargetConflicts => "target_conflicts",
            Self::RecoveryBackupPreserved => "recovery_backup_preserved",
            Self::InsufficientDiskSpace => "insufficient_disk_space",
            Self::PackExistsError => "pack_exists_error",
            Self::PasswordUnsupportedByFormat => "password_unsupported_by_format",
            Self::Cancelled => "cancelled",
            Self::IoError => "io_error",
            Self::Internal => "internal",
            Self::InvalidRequest => "invalid_request",
        }
    }
}

/// 适配器内部错误：`detail` 只用于后端日志/开发记录，前端只看到 `code`。
#[derive(Debug, Clone)]
pub struct ArchiveError {
    pub code: ArchiveErrorCode,
    pub detail: String,
    /// 仅 `TargetConflicts` 使用：包内脱敏相对路径清单（绝不含宿主绝对路径）。
    pub conflict_paths: Vec<String>,
    /// 仅 `LegacyEncryptionWeak` 提示级使用：不阻断解压，由上层在报告中标注。
    pub weak_encryption_label: Option<String>,
}

impl ArchiveError {
    pub fn new(code: ArchiveErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            conflict_paths: Vec::new(),
            weak_encryption_label: None,
        }
    }

    pub fn cancelled() -> Self {
        Self::new(ArchiveErrorCode::Cancelled, "operation cancelled")
    }

    pub fn io(detail: impl Into<String>) -> Self {
        Self::new(ArchiveErrorCode::IoError, detail)
    }

    pub fn corrupted(detail: impl Into<String>) -> Self {
        Self::new(ArchiveErrorCode::CorruptedData, detail)
    }

    pub fn incomplete(detail: impl Into<String>) -> Self {
        Self::new(ArchiveErrorCode::IncompleteArchive, detail)
    }

    pub fn wrong_password(detail: impl Into<String>) -> Self {
        Self::new(ArchiveErrorCode::WrongPassword, detail)
    }

    pub fn password_required(detail: impl Into<String>) -> Self {
        Self::new(ArchiveErrorCode::PasswordRequired, detail)
    }

    pub fn unsupported(detail: impl Into<String>) -> Self {
        Self::new(ArchiveErrorCode::UnsupportedFormat, detail)
    }

    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(ArchiveErrorCode::Internal, detail)
    }

    pub fn invalid_request(detail: impl Into<String>) -> Self {
        Self::new(ArchiveErrorCode::InvalidRequest, detail)
    }

    pub fn is_cancelled(&self) -> bool {
        self.code == ArchiveErrorCode::Cancelled
    }
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.detail)
    }
}

impl std::error::Error for ArchiveError {}

impl From<ExtractError> for ArchiveError {
    fn from(err: ExtractError) -> Self {
        match err {
            ExtractError::Cancelled => Self::cancelled(),
            ExtractError::UnsafeParentLink { path } => {
                Self::new(ArchiveErrorCode::ReparseEscapeBlocked, path)
            }
            ExtractError::AlreadyExists { path } => {
                Self::new(ArchiveErrorCode::ExistsNoOverwrite, path)
            }
            ExtractError::DiskFullOrLowSpace {
                available,
                min_required,
            } => Self::new(
                ArchiveErrorCode::InsufficientDiskSpace,
                format!("available={available} min_required={min_required}"),
            ),
            ExtractError::QuotaExceeded { written, limit } => Self::new(
                ArchiveErrorCode::QuotaExceeded,
                format!("written={written} limit={limit}"),
            ),
            ExtractError::TruncatedEntry { expected, actual } => Self::new(
                ArchiveErrorCode::CorruptedData,
                format!("truncated entry: expected={expected} actual={actual}"),
            ),
            ExtractError::CrcMismatch { expected, actual } => Self::new(
                ArchiveErrorCode::CorruptedData,
                format!("crc mismatch: expected={expected:08x} actual={actual:08x}"),
            ),
            ExtractError::Io(io_err) => {
                let msg = io_err.to_string();
                if let Some(rest) = msg.strip_prefix("TARGET_CONFLICTS:") {
                    let paths = rest
                        .split(" | ")
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect::<Vec<_>>();
                    let mut e = Self::new(ArchiveErrorCode::TargetConflicts, "target conflicts");
                    e.conflict_paths = paths;
                    return e;
                }
                if msg.contains("部分文件恢复需人工确认") || msg.contains("备份已完整保留未删")
                {
                    return Self::new(ArchiveErrorCode::RecoveryBackupPreserved, msg);
                }
                Self::new(ArchiveErrorCode::IoError, msg)
            }
        }
    }
}

impl From<PreflightError> for ArchiveError {
    fn from(err: PreflightError) -> Self {
        match err {
            PreflightError::TooManyEntries { max, actual } => Self::new(
                ArchiveErrorCode::QuotaExceeded,
                format!("entries {actual} > {max}"),
            ),
            PreflightError::TotalSizeLimitExceeded { max, declared } => Self::new(
                ArchiveErrorCode::QuotaExceeded,
                format!("total declared {declared} > {max}"),
            ),
            PreflightError::EntrySizeLimitExceeded {
                name,
                max,
                declared,
            } => Self::new(
                ArchiveErrorCode::QuotaExceeded,
                format!("entry '{name}' declared {declared} > {max}"),
            ),
            PreflightError::UnsafePath { name, reason } => Self::new(
                ArchiveErrorCode::PathRejected,
                format!("'{name}': {reason}"),
            ),
            PreflightError::NameCollision { a, b } => {
                Self::new(ArchiveErrorCode::NameCollision, format!("'{a}' vs '{b}'"))
            }
            PreflightError::FileDirectoryConflict {
                file_path,
                conflicting_path,
            } => Self::new(
                ArchiveErrorCode::FileDirConflict,
                format!("file '{file_path}' conflicts with '{conflicting_path}'"),
            ),
            PreflightError::DestinationInvalid(msg) => {
                if msg.contains("链接") || msg.contains("Junction") || msg.contains("重解析") {
                    Self::new(ArchiveErrorCode::ReparseEscapeBlocked, msg)
                } else {
                    Self::new(ArchiveErrorCode::Internal, msg)
                }
            }
        }
    }
}

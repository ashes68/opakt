//! Opakt bridge service.
//!
//! The bridge is UI-framework agnostic: Tauri commands and a future C ABI call
//! the same `OpaktService`. The UI receives opaque selection/destination/
//! operation ids and small DTOs only; it never receives a filesystem path, a
//! key, or archive plaintext. Password copies are zeroized when a call returns.

use opakt_pakt::{
    extract_archive_with_policy, name_policy_label, open_archive, pack_archive_with_control,
    probe_archive, verify_archive_with_policy, ArchiveHeader, CancelToken, ConcurrencyModeKind,
    ConcurrencyPolicy, Credential, ExecutionSummary, ExtractWarningKindInfo, ExtractedKindInfo,
    FecProfile, OpenedArchive, PackCodec, PackConfig, PaktExtractFailure, PaktExtractReport,
    PaktFailure, PaktFailureKind, PaktPhase, PaktProgress, VerifiedArchive, XzProfile,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

pub mod changelog;
mod multiformat;

pub use multiformat::*;

pub const BRIDGE_API_VERSION: &str = "p0d-v1";
pub const PRODUCT_NAME: &str = "Opakt";
pub const PHASE_NAME: &str = "P0-D";
pub const OPERATION_EVENT_NAME: &str = "opakt-operation";

// 规范格式 ID（全链路唯一标识，与 opakt-archive-core 及设计文档 §1.1 一致）。
pub const FORMAT_ID_PAKT: &str = "pakt";
pub const FORMAT_ID_ZIP: &str = "zip";
pub const FORMAT_ID_TAR: &str = "tar";
pub const FORMAT_ID_TAR_GZ: &str = "tar.gz";
pub const FORMAT_ID_TAR_XZ: &str = "tar.xz";
pub const FORMAT_ID_TAR_ZST: &str = "tar.zst";
pub const FORMAT_ID_TAR_BZ2: &str = "tar.bz2";
pub const FORMAT_ID_SEVENZ: &str = "7z";
pub const FORMAT_ID_RAR: &str = "rar";
pub const FORMAT_IDS: &[&str] = &[
    FORMAT_ID_PAKT,
    FORMAT_ID_ZIP,
    FORMAT_ID_TAR,
    FORMAT_ID_TAR_GZ,
    FORMAT_ID_TAR_XZ,
    FORMAT_ID_TAR_ZST,
    FORMAT_ID_TAR_BZ2,
    FORMAT_ID_SEVENZ,
    FORMAT_ID_RAR,
];

// 统一错误码白名单（契约稳定字符串）。
pub const ERR_UNSUPPORTED_FORMAT: &str = "unsupported_format";
pub const ERR_UNSUPPORTED_SINGLE_STREAM: &str = "unsupported_single_stream_compression";
pub const ERR_PASSWORD_REQUIRED: &str = "password_required";
pub const ERR_WRONG_PASSWORD: &str = "wrong_password";
pub const ERR_LEGACY_ENCRYPTION_WEAK: &str = "legacy_encryption_weak";
pub const ERR_CORRUPTED_DATA: &str = "corrupted_data";
pub const ERR_INCOMPLETE_ARCHIVE: &str = "incomplete_archive";
pub const ERR_KDF_TOO_EXPENSIVE: &str = "kdf_too_expensive";
pub const ERR_MEMORY_LIMIT_EXCEEDED: &str = "memory_limit_exceeded";
pub const ERR_QUOTA_EXCEEDED: &str = "quota_exceeded";
pub const ERR_PATH_REJECTED: &str = "path_rejected";
pub const ERR_NAME_COLLISION: &str = "name_collision";
pub const ERR_FILE_DIR_CONFLICT: &str = "file_dir_conflict";
pub const ERR_REPARSE_ESCAPE_BLOCKED: &str = "reparse_escape_blocked";
pub const ERR_EXISTS_NO_OVERWRITE: &str = "exists_no_overwrite";
pub const ERR_TARGET_CONFLICTS: &str = "target_conflicts";
pub const ERR_RECOVERY_BACKUP_PRESERVED: &str = "recovery_backup_preserved";
pub const ERR_INSUFFICIENT_DISK_SPACE: &str = "insufficient_disk_space";
pub const ERR_PACK_EXISTS: &str = "pack_exists_error";
pub const ERR_PASSWORD_UNSUPPORTED_BY_FORMAT: &str = "password_unsupported_by_format";
pub const ERR_CANCELLED: &str = "cancelled";
pub const ERR_INVALID_REQUEST: &str = "invalid_request";
pub const ERR_IO_ERROR_LOWER: &str = "io_error";
pub const ERR_INTERNAL_LOWER: &str = "internal";
// Pakt 旗舰路径保留的历史大写错误码（p0c-v1 兼容）。
pub const ERR_INTERNAL_ERROR: &str = "INTERNAL_ERROR";
pub const ERR_IO_ERROR: &str = "IO_ERROR";
pub const ERR_INVALID_SELECTION: &str = "INVALID_SELECTION";
pub const ERR_SELECTION_NOT_FOUND: &str = "SELECTION_NOT_FOUND";
pub const ERR_INVALID_DESTINATION: &str = "INVALID_DESTINATION";
pub const ERR_INVALID_OUTPUT: &str = "INVALID_OUTPUT";
pub const ERR_INVALID_REQUEST_UPPER: &str = "INVALID_REQUEST";
pub const ERR_CANCELLED_UPPER: &str = "CANCELLED";
pub const ERR_PAKT_ERROR: &str = "PAKT_ERROR";
pub const ERR_INVALID_EXTERNAL_URL: &str = "INVALID_EXTERNAL_URL";
pub const ERR_OPEN_EXTERNAL_FAILED: &str = "OPEN_EXTERNAL_FAILED";

/// 全部合法 `BridgeError.code` 取值（契约测试据此校验映射输出不越界）。
pub const ERROR_CODE_WHITELIST: &[&str] = &[
    ERR_UNSUPPORTED_FORMAT,
    ERR_UNSUPPORTED_SINGLE_STREAM,
    ERR_PASSWORD_REQUIRED,
    ERR_WRONG_PASSWORD,
    ERR_LEGACY_ENCRYPTION_WEAK,
    ERR_CORRUPTED_DATA,
    ERR_INCOMPLETE_ARCHIVE,
    ERR_KDF_TOO_EXPENSIVE,
    ERR_MEMORY_LIMIT_EXCEEDED,
    ERR_QUOTA_EXCEEDED,
    ERR_PATH_REJECTED,
    ERR_NAME_COLLISION,
    ERR_FILE_DIR_CONFLICT,
    ERR_REPARSE_ESCAPE_BLOCKED,
    ERR_EXISTS_NO_OVERWRITE,
    ERR_TARGET_CONFLICTS,
    ERR_RECOVERY_BACKUP_PRESERVED,
    ERR_INSUFFICIENT_DISK_SPACE,
    ERR_PACK_EXISTS,
    ERR_PASSWORD_UNSUPPORTED_BY_FORMAT,
    ERR_CANCELLED,
    ERR_INVALID_REQUEST,
    ERR_IO_ERROR_LOWER,
    ERR_INTERNAL_LOWER,
    ERR_INTERNAL_ERROR,
    ERR_IO_ERROR,
    ERR_INVALID_SELECTION,
    ERR_SELECTION_NOT_FOUND,
    ERR_INVALID_DESTINATION,
    ERR_INVALID_OUTPUT,
    ERR_INVALID_REQUEST_UPPER,
    ERR_CANCELLED_UPPER,
    ERR_PAKT_ERROR,
    ERR_INVALID_EXTERNAL_URL,
    ERR_OPEN_EXTERNAL_FAILED,
];

// ---------------------------------------------------------------------------
// Wire DTOs (camelCase JSON)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FormatCapabilityDto {
    pub id: String,
    pub label: String,
    pub read: bool,
    pub write: bool,
    pub list: bool,
    pub verify: bool,
    pub extract_member: bool,
    pub notes: String,
    /// 驱动前端新建表单与详情徽标的能力矩阵。
    pub capabilities_matrix: FormatCapabilityMatrixDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CapabilitiesDto {
    pub api_version: String,
    pub phase: String,
    pub product: String,
    pub offline_only: bool,
    pub formats: Vec<FormatCapabilityDto>,
    pub credentials: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SelectionDto {
    pub selection_id: String,
    pub display_name: String,
    pub size_bytes: u64,
}

/// Opaque handle for a backend-picked destination folder.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DestinationDto {
    pub destination_id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveHeaderDto {
    pub format: String,
    pub format_version: u16,
    pub suite_id: u16,
    pub suite_name: String,
    pub flags_raw: u32,
    pub plaintext: bool,
    pub signed: bool,
    pub fec: bool,
    pub file_size: u64,
    pub total_bricks: u64,
    pub generation: u64,
    pub key_slot_count: u16,
    pub max_decoder_mem_kib: u32,
    pub max_frame_raw: u32,
    pub used_mirror: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProbeArchiveDto {
    pub operation_id: String,
    pub header: ArchiveHeaderDto,
    pub requires_password: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveEntryDto {
    pub index: usize,
    pub path: String,
    pub kind: String,
    pub kind_code: u8,
    pub size: u64,
    pub mode: String,
    pub mode_raw: u16,
    pub mtime_unix_ms: Option<i64>,
    pub has_content_hash: bool,
    /// 该条目内容是否加密（ZIP/7z 条目级；Pakt 由整包加密决定，条目级恒 false）。
    #[serde(default)]
    pub encrypted: bool,
    /// 压缩方法标签（如 "Deflate"、"LZMA2"）；未知时为 None。
    #[serde(default)]
    pub method: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OpenArchiveDto {
    pub operation_id: String,
    pub header: ArchiveHeaderDto,
    pub name_policy: u8,
    pub name_policy_label: String,
    pub entries: Vec<ArchiveEntryDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VerifyArchiveDto {
    pub operation_id: String,
    pub entries_verified: usize,
    pub merkle_root_hex: String,
    pub used_mirror: bool,
    pub name_policy: u8,
    pub name_policy_label: String,
    pub signature_fingerprint_hex: Option<String>,
    /// Opakt never converts a signature fingerprint into a trust verdict.
    pub signature_trust: String,
    pub external_root_checked: bool,
    /// Pakt 1.0 concurrency plan and runtime accounting summary (additive).
    #[serde(default)]
    pub execution: Option<ExecutionSummaryDto>,
}

/// Progress/start event emitted for a running controlled operation.
///
/// `phase = None` means the operation was registered and started; `cancel`
/// can be requested as soon as the frontend receives this event.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OperationEventDto {
    pub operation_id: String,
    pub kind: String,
    pub phase: Option<String>,
    pub completed_bricks: u64,
    pub total_bricks: Option<u64>,
    pub processed_bytes: u64,
    pub total_bytes: Option<u64>,
}

impl OperationEventDto {
    fn started(operation_id: String, kind: &str) -> Self {
        Self {
            operation_id,
            kind: kind.to_string(),
            phase: None,
            completed_bricks: 0,
            total_bricks: None,
            processed_bytes: 0,
            total_bytes: None,
        }
    }

    fn progress(operation_id: &str, kind: &str, progress: PaktProgress) -> Self {
        Self {
            operation_id: operation_id.to_string(),
            kind: kind.to_string(),
            phase: Some(phase_label(progress.phase).to_string()),
            completed_bricks: progress.completed_bricks,
            total_bricks: progress.total_bricks,
            processed_bytes: progress.processed_bytes,
            total_bytes: progress.total_bytes,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExtractedEntryDto {
    pub path: String,
    pub kind: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExtractWarningDto {
    pub path: String,
    pub kind: String,
    /// Fixed user-facing copy; raw host I/O detail is intentionally not sent
    /// to the frontend (it may contain host paths).
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExtractReportDto {
    pub extracted: Vec<ExtractedEntryDto>,
    pub warnings: Vec<ExtractWarningDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExtractArchiveDto {
    pub operation_id: String,
    pub mode: String,
    pub requested_member_count: usize,
    pub report: ExtractReportDto,
    /// Planned concurrency info; `actual` is None because upstream extract
    /// does not emit an aggregate ExecutionReport.
    #[serde(default)]
    pub execution: Option<ExecutionSummaryDto>,
}

/// Error returned by the extract command, mirroring Pakt's
/// `ExtractFailure { error, report }`: the report carries entries/warnings
/// committed before a failure or cancellation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExtractFailureDto {
    pub error: BridgeError,
    pub report: Box<ExtractReportDto>,
}

impl ExtractFailureDto {
    pub fn empty(error: BridgeError) -> Self {
        Self {
            error,
            report: Box::default(),
        }
    }
}

/// Options for creating a new archive, aligned with Pakt CLI `pack`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PackOptionsDto {
    /// `"auto"` (CLI default rule) or `"store"`, `"paktlz"`, `"zstd"`, `"xz"`.
    #[serde(default = "default_pack_codec")]
    pub codec: String,
    #[serde(default)]
    pub compete: bool,
    /// `"off"` (default), `"light"` (auto stripes, r=1), `"balanced"` (auto
    /// stripes, r=2), `"strong"` (fixed 16:2), or legacy `"16,2"` / `"4,2"`.
    /// Legacy `"4,2"` is a high-redundancy option with ~50% parity overhead.
    #[serde(default = "default_pack_fec")]
    pub fec: String,
    #[serde(default)]
    pub dict_auto: bool,
    /// Optional XZ profile: "max", "balanced" or "fast". None = default Max.
    /// Only accepted when codec resolves to XZ or compete is enabled.
    #[serde(default)]
    pub xz_profile: Option<String>,
    /// Concurrency policy: "auto" (device-aware planner), "off" (1 thread),
    /// or "fixed" (bounded by `threads`, 1..=64). Default "auto" for desktop.
    #[serde(default = "default_pack_concurrency")]
    pub concurrency: String,
    /// Worker thread request used when `concurrency == "fixed"`.
    #[serde(default = "default_pack_threads")]
    pub threads: usize,
}

fn default_pack_codec() -> String {
    "auto".to_string()
}

fn default_pack_fec() -> String {
    "off".to_string()
}

fn default_pack_concurrency() -> String {
    "auto".to_string()
}

fn default_pack_threads() -> usize {
    4
}

impl Default for PackOptionsDto {
    fn default() -> Self {
        Self {
            codec: default_pack_codec(),
            compete: false,
            fec: default_pack_fec(),
            dict_auto: false,
            xz_profile: None,
            concurrency: default_pack_concurrency(),
            threads: default_pack_threads(),
        }
    }
}

/// Opaque handle for a file or folder selected as a pack source.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PackSourceDto {
    pub source_id: String,
    pub display_name: String,
    pub kind: String,
    pub size_bytes: u64,
}

/// Opaque handle for a chosen output `.pakt` path (never exposes full host path).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PackOutputDto {
    pub output_id: String,
    pub display_name: String,
    pub folder_name: String,
}

/// Summary of a newly created archive. `selection_id` lets the UI open the
/// freshly created archive with the existing open flow without a second picker.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PackArchiveDto {
    pub operation_id: String,
    pub selection_id: Option<String>,
    pub output_name: String,
    pub archive_bytes: u64,
    pub logical_input_bytes: u64,
    pub entry_count: usize,
    pub data_bricks: u64,
    pub total_bricks: u64,
    pub plaintext: bool,
    pub fec: bool,
    pub codec_label: String,
    pub dictionary_bytes: usize,
    pub dict_auto_fallback: Option<String>,
    pub merkle_root_hex: String,
    #[serde(default)]
    pub execution: Option<ExecutionSummaryDto>,
}

/// Scheduler-accounting summary for one operation. Values such as
/// `peak_reserved_kib` and `window_budget_kib` are Pakt internal task budget
/// accounting, NOT process RSS (resident memory).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionSummaryDto {
    pub operation: String,
    pub mode: String,
    pub storage_class: String,
    pub storage_auto_detected: bool,
    pub threads: usize,
    pub planned_route: String,
    pub planned_slots: usize,
    pub task_reserve_kib: u64,
    pub window_budget_kib: u64,
    pub reason_code: String,
    pub explain: String,
    pub actual: Option<ActualExecutionDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ActualExecutionDto {
    pub route: String,
    pub planned_slots: usize,
    pub completed_tasks: u64,
    pub peak_in_flight_slots: usize,
    pub peak_reserved_kib: u64,
    pub planned_peak_reserved_kib: u64,
    pub within_planned_peak: bool,
}

fn execution_dto(summary: ExecutionSummary) -> ExecutionSummaryDto {
    ExecutionSummaryDto {
        operation: summary.operation.to_string(),
        mode: summary.mode_label.to_string(),
        storage_class: summary.storage_class_label.to_string(),
        storage_auto_detected: summary.storage_auto_detected,
        threads: summary.threads,
        planned_route: summary.planned_route.to_string(),
        planned_slots: summary.planned_slots,
        task_reserve_kib: summary.task_reserve_kib,
        window_budget_kib: summary.window_budget_kib,
        reason_code: summary.reason_code.to_string(),
        explain: summary.explain,
        actual: summary.actual.map(|actual| ActualExecutionDto {
            route: actual.route_label.to_string(),
            planned_slots: actual.planned_slots,
            completed_tasks: actual.completed_tasks,
            peak_in_flight_slots: actual.peak_in_flight_slots,
            peak_reserved_kib: actual.peak_reserved_kib,
            planned_peak_reserved_kib: actual.planned_peak_reserved_kib,
            within_planned_peak: actual.within_planned_peak,
        }),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeError {
    pub code: String,
    pub pakt_code: Option<u8>,
    pub pakt_name: Option<String>,
    pub message: String,
    /// 仅 `target_conflicts`：包内脱敏相对路径清单（不含宿主绝对路径）。
    #[serde(default)]
    pub conflict_rel_paths: Vec<String>,
}

impl BridgeError {
    pub fn internal() -> Self {
        Self {
            code: "INTERNAL_ERROR".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "内部状态异常，请重试；若持续出现请重启 Opakt。".to_string(),
            conflict_rel_paths: Vec::new(),
        }
    }

    pub fn io_error() -> Self {
        Self {
            code: "IO_ERROR".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "文件读写失败，请确认归档与目标位置均可访问，并检查磁盘空间。".to_string(),
            conflict_rel_paths: Vec::new(),
        }
    }

    pub fn invalid_selection() -> Self {
        Self {
            code: "INVALID_SELECTION".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "所选项目不是可读取的普通文件。".to_string(),
            conflict_rel_paths: Vec::new(),
        }
    }

    pub fn selection_not_found() -> Self {
        Self {
            code: "SELECTION_NOT_FOUND".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "该文件选择已失效，请重新选择归档。".to_string(),
            conflict_rel_paths: Vec::new(),
        }
    }

    pub fn invalid_destination() -> Self {
        Self {
            code: "INVALID_DESTINATION".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "目标位置不是可用的普通文件夹，请重新选择。".to_string(),
            conflict_rel_paths: Vec::new(),
        }
    }

    pub fn invalid_request() -> Self {
        Self {
            code: "INVALID_REQUEST".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "请求参数无效。".to_string(),
            conflict_rel_paths: Vec::new(),
        }
    }

    pub fn invalid_extract_request() -> Self {
        Self {
            code: "INVALID_REQUEST".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "提取参数无效：所选成员必须为归档中存在的普通文件且不能重复，目标位置也必须仍是可用文件夹。"
                .to_string(),
            conflict_rel_paths: Vec::new(),
        }
    }

    pub fn cancelled() -> Self {
        Self {
            code: "CANCELLED".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "操作已取消。".to_string(),
            conflict_rel_paths: Vec::new(),
        }
    }

    pub fn invalid_pack_request(message: &str) -> Self {
        Self {
            code: "INVALID_REQUEST".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: message.to_string(),
            conflict_rel_paths: Vec::new(),
        }
    }

    pub fn pack_exists_error() -> Self {
        Self {
            code: "PAKT_ERROR".to_string(),
            pakt_code: Some(opakt_pakt::e_path_pakt_code()),
            pakt_name: Some("E_PATH".to_string()),
            message: "目标文件已存在，不会覆盖已有文件。请换一个新的文件名，或先自行移走原文件。"
                .to_string(),
            conflict_rel_paths: Vec::new(),
        }
    }

    /// 多格式新建路径的目标已存在错误（p0d-v1 稳定小写 code）。
    pub fn pack_exists() -> Self {
        Self {
            code: ERR_PACK_EXISTS.to_string(),
            pakt_code: Some(opakt_pakt::e_path_pakt_code()),
            pakt_name: Some("E_PATH".to_string()),
            message: "目标文件已存在，不会覆盖已有文件。请换一个新的文件名，或先自行移走原文件。"
                .to_string(),
            conflict_rel_paths: Vec::new(),
        }
    }

    pub fn invalid_pack_source() -> Self {
        Self {
            code: "INVALID_SELECTION".to_string(),
            pakt_code: None,
            pakt_name: None,
            message:
                "所选项目不是可读取的文件或文件夹（不支持符号链接与非 UTF-8 文件名），请重新选择。"
                    .to_string(),
            conflict_rel_paths: Vec::new(),
        }
    }

    pub fn invalid_pack_output() -> Self {
        Self {
            code: "INVALID_OUTPUT".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "保存位置已失效或目录不可写，请重新选择输出位置。".to_string(),
            conflict_rel_paths: Vec::new(),
        }
    }
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for BridgeError {}

impl From<PaktFailure> for BridgeError {
    fn from(value: PaktFailure) -> Self {
        match value.kind() {
            PaktFailureKind::Io => Self::io_error(),
            PaktFailureKind::InvalidInput => Self::invalid_selection(),
            PaktFailureKind::Argument => Self::invalid_extract_request(),
            PaktFailureKind::Cancelled => Self::cancelled(),
            PaktFailureKind::Protocol => {
                let pakt_code = value.pakt_code();
                let pakt_name = value.pakt_name().unwrap_or("UNKNOWN").to_string();
                let message = match pakt_code {
                    Some(code) => {
                        format!("PAKT 引擎返回错误：{pakt_name} (0x{code:02X})")
                    }
                    None => format!("PAKT 引擎返回错误：{pakt_name}"),
                };
                Self {
                    code: "PAKT_ERROR".to_string(),
                    pakt_code,
                    pakt_name: Some(pakt_name),
                    message,
                    conflict_rel_paths: Vec::new(),
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Service
// ---------------------------------------------------------------------------

struct Selection {
    path: PathBuf,
}

struct Destination {
    path: PathBuf,
}

#[derive(Clone)]
struct PackSource {
    path: PathBuf,
    display_name: String,
    kind: u8,
    size_bytes: u64,
}

impl PackSource {
    fn to_dto(&self, source_id: &str) -> PackSourceDto {
        PackSourceDto {
            source_id: source_id.to_string(),
            display_name: self.display_name.clone(),
            kind: if self.kind == 2 { "directory" } else { "file" }.to_string(),
            size_bytes: self.size_bytes,
        }
    }
}

struct ServiceState {
    selections: HashMap<String, Selection>,
    destinations: HashMap<String, Destination>,
    pack_sources: HashMap<String, PackSource>,
    pack_outputs: HashMap<String, PathBuf>,
    operations: HashMap<String, CancelToken>,
    /// 多格式适配器的合作式取消旗标（与 Pakt CancelToken 并行登记）。
    cancel_flags: HashMap<String, Arc<AtomicBool>>,
    next_selection: u64,
    next_destination: u64,
    next_pack_source: u64,
    next_pack_output: u64,
    next_operation: u64,
    salt: u64,
}

struct ActiveOperationGuard<'a> {
    state: &'a Mutex<ServiceState>,
    operation_id: String,
}

impl Drop for ActiveOperationGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            state.operations.remove(&self.operation_id);
            state.cancel_flags.remove(&self.operation_id);
        }
    }
}

/// Process-local Opakt service. It owns selected archive paths and chosen
/// destination folders; callers only ever receive opaque ids.
pub struct OpaktService {
    state: Mutex<ServiceState>,
    sessions: multiformat::SessionRegistry,
}

impl Default for OpaktService {
    fn default() -> Self {
        Self::new()
    }
}

impl OpaktService {
    pub fn new() -> Self {
        let salt = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| (duration.as_nanos() as u64) & 0xffff_ffff)
            .unwrap_or(0);
        Self {
            state: Mutex::new(ServiceState {
                selections: HashMap::new(),
                destinations: HashMap::new(),
                pack_sources: HashMap::new(),
                pack_outputs: HashMap::new(),
                operations: HashMap::new(),
                cancel_flags: HashMap::new(),
                next_selection: 0,
                next_destination: 0,
                next_pack_source: 0,
                next_pack_output: 0,
                next_operation: 0,
                salt,
            }),
            sessions: multiformat::SessionRegistry::new(),
        }
    }

    pub fn capabilities(&self) -> CapabilitiesDto {
        multiformat::build_capabilities()
    }

    /// Register a path returned by the backend-owned native picker. The front
    /// end only receives an opaque id, a display name and the file size.
    pub fn register_selection(&self, path: PathBuf) -> Result<SelectionDto, BridgeError> {
        let metadata = std::fs::metadata(&path).map_err(|_| BridgeError::io_error())?;
        if !metadata.is_file() {
            return Err(BridgeError::invalid_selection());
        }
        let display_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .ok_or_else(BridgeError::invalid_selection)?;

        let mut state = self.state.lock().map_err(|_| BridgeError::internal())?;
        state.next_selection = state
            .next_selection
            .checked_add(1)
            .ok_or_else(BridgeError::internal)?;
        let selection_id = format!("sel-{:08x}-{:06}", state.salt, state.next_selection);
        let size_bytes = metadata.len();
        state
            .selections
            .insert(selection_id.clone(), Selection { path });
        Ok(SelectionDto {
            selection_id,
            display_name,
            size_bytes,
        })
    }

    /// Register a destination folder returned by the backend-owned native
    /// folder picker. The frontend only receives an opaque id and basename.
    pub fn register_destination(&self, path: PathBuf) -> Result<DestinationDto, BridgeError> {
        let metadata = std::fs::metadata(&path).map_err(|_| BridgeError::invalid_destination())?;
        if !metadata.is_dir() {
            return Err(BridgeError::invalid_destination());
        }
        let display_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| "所选文件夹".to_string());

        let mut state = self.state.lock().map_err(|_| BridgeError::internal())?;
        state.next_destination = state
            .next_destination
            .checked_add(1)
            .ok_or_else(BridgeError::internal)?;
        let destination_id = format!("dest-{:08x}-{:06}", state.salt, state.next_destination);
        state
            .destinations
            .insert(destination_id.clone(), Destination { path });
        Ok(DestinationDto {
            destination_id,
            display_name,
        })
    }

    /// State ①: unauthenticated metadata probe. The result does not prove
    /// archive authenticity or integrity.
    pub fn probe_archive(&self, selection_id: &str) -> Result<ProbeArchiveDto, BridgeError> {
        let (path, operation_id) = self.resolve_and_allocate(selection_id)?;
        let probe = probe_archive(&path).map_err(BridgeError::from)?;
        Ok(ProbeArchiveDto {
            operation_id,
            requires_password: !probe.header.plaintext,
            header: header_dto(probe.header),
        })
    }

    /// State ②: structure-validated open and member list. Does not verify all
    /// data bricks and is not "整档校验通过".
    pub fn open_archive(
        &self,
        selection_id: &str,
        password: Option<String>,
    ) -> Result<OpenArchiveDto, BridgeError> {
        let (path, operation_id) = self.resolve_and_allocate(selection_id)?;
        let opened = with_credential(password, |credential| open_archive(&path, credential))?;
        Ok(opened_dto(operation_id, opened))
    }

    /// State ④: full archive verification without progress callbacks.
    pub fn verify_archive(
        &self,
        selection_id: &str,
        password: Option<String>,
    ) -> Result<VerifyArchiveDto, BridgeError> {
        self.verify_archive_controlled(selection_id, password, |_| {})
    }

    /// Controlled full archive verification: registers an opaque operation id
    /// for cancellation, emits started/progress events, and returns the same
    /// verdict DTO as [`OpaktService::verify_archive`].
    pub fn verify_archive_controlled<F>(
        &self,
        selection_id: &str,
        password: Option<String>,
        observer: F,
    ) -> Result<VerifyArchiveDto, BridgeError>
    where
        F: Fn(OperationEventDto) + Send + Sync,
    {
        let (path, operation_id) = self.resolve_and_allocate(selection_id)?;
        let token = self.register_operation(&operation_id)?;
        let _guard = ActiveOperationGuard {
            state: &self.state,
            operation_id: operation_id.clone(),
        };
        observer(OperationEventDto::started(operation_id.clone(), "verify"));
        let verified = with_credential(password, |credential| {
            verify_archive_with_policy(
                &path,
                credential,
                &token,
                |progress| {
                    observer(OperationEventDto::progress(
                        &operation_id,
                        "verify",
                        progress,
                    ));
                },
                ConcurrencyPolicy::default(),
            )
        })?;
        Ok(verify_dto(operation_id, verified))
    }

    /// Extract all entries (empty `members`) or selected regular files from a
    /// registered archive into a registered destination folder, emitting
    /// started/progress events. Failures and cancellations return
    /// [`ExtractFailureDto`] with the partial report from Pakt.
    pub fn extract_archive_controlled<F>(
        &self,
        selection_id: &str,
        password: Option<String>,
        destination_id: &str,
        members: Vec<String>,
        observer: F,
    ) -> Result<ExtractArchiveDto, ExtractFailureDto>
    where
        F: Fn(OperationEventDto) + Send + Sync,
    {
        let destination_path = match self.resolve_destination(destination_id) {
            Ok(path) => path,
            Err(error) => return Err(ExtractFailureDto::empty(error)),
        };
        let (archive_path, operation_id) = match self.resolve_and_allocate(selection_id) {
            Ok(pair) => pair,
            Err(error) => return Err(ExtractFailureDto::empty(error)),
        };
        if members.len() > 100_000 || members.iter().any(|m| m.is_empty() || m.len() > 4096) {
            return Err(ExtractFailureDto::empty(
                BridgeError::invalid_extract_request(),
            ));
        }
        let mode = if members.is_empty() {
            "full"
        } else {
            "selected"
        };
        let token = match self.register_operation(&operation_id) {
            Ok(token) => token,
            Err(error) => return Err(ExtractFailureDto::empty(error)),
        };
        let _guard = ActiveOperationGuard {
            state: &self.state,
            operation_id: operation_id.clone(),
        };
        observer(OperationEventDto::started(operation_id.clone(), "extract"));

        let password = password.map(Zeroizing::new);
        let credential = Credential::from_password(password.as_deref().map(|value| value.as_str()));
        let result = extract_archive_with_policy(
            &archive_path,
            &destination_path,
            credential,
            &members,
            &token,
            |progress| {
                observer(OperationEventDto::progress(
                    &operation_id,
                    "extract",
                    progress,
                ));
            },
            ConcurrencyPolicy::default(),
        );
        match result {
            Ok((report, execution)) => Ok(ExtractArchiveDto {
                operation_id,
                mode: mode.to_string(),
                requested_member_count: members.len(),
                report: extract_report_dto(report),
                execution: Some(execution_dto(execution)),
            }),
            Err(PaktExtractFailure { failure, report }) => Err(ExtractFailureDto {
                error: failure.into(),
                report: Box::new(extract_report_dto(report)),
            }),
        }
    }

    /// Request cooperative cancellation of a registered operation. Returns
    /// `false` when the operation already finished or was never registered.
    pub fn cancel_operation(&self, operation_id: &str) -> Result<bool, BridgeError> {
        if operation_id.is_empty() || operation_id.len() > 64 {
            return Err(BridgeError::invalid_request());
        }
        let state = self.state.lock().map_err(|_| BridgeError::internal())?;
        if let Some(flag) = state.cancel_flags.get(operation_id) {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let Some(token) = state.operations.get(operation_id) else {
            return Ok(state.cancel_flags.contains_key(operation_id));
        };
        token.cancel();
        Ok(true)
    }

    fn register_operation(&self, operation_id: &str) -> Result<CancelToken, BridgeError> {
        let token = CancelToken::new();
        let mut state = self.state.lock().map_err(|_| BridgeError::internal())?;
        state
            .operations
            .insert(operation_id.to_string(), token.clone());
        Ok(token)
    }

    /// 为多格式操作登记合作式取消旗标。
    fn register_cancel_flag(&self, operation_id: &str) -> Result<Arc<AtomicBool>, BridgeError> {
        let flag = Arc::new(AtomicBool::new(false));
        let mut state = self.state.lock().map_err(|_| BridgeError::internal())?;
        state
            .cancel_flags
            .insert(operation_id.to_string(), flag.clone());
        Ok(flag)
    }

    fn resolve_destination(&self, destination_id: &str) -> Result<PathBuf, BridgeError> {
        if destination_id.is_empty() || destination_id.len() > 128 {
            return Err(BridgeError::invalid_destination());
        }
        let state = self.state.lock().map_err(|_| BridgeError::internal())?;
        state
            .destinations
            .get(destination_id)
            .map(|destination| destination.path.clone())
            .ok_or_else(BridgeError::invalid_destination)
    }

    fn resolve_and_allocate(&self, selection_id: &str) -> Result<(PathBuf, String), BridgeError> {
        if selection_id.is_empty() || selection_id.len() > 128 {
            return Err(BridgeError::invalid_request());
        }
        let mut state = self.state.lock().map_err(|_| BridgeError::internal())?;
        let path = state
            .selections
            .get(selection_id)
            .map(|selection| selection.path.clone())
            .ok_or_else(BridgeError::selection_not_found)?;
        let operation_id = allocate_op_id_in_state(&mut state)?;
        Ok((path, operation_id))
    }

    /// Register a file or folder as a pack source (idempotent per exact path).
    pub fn register_pack_source(&self, path: PathBuf) -> Result<PackSourceDto, BridgeError> {
        {
            let state = self.state.lock().map_err(|_| BridgeError::internal())?;
            for (id, source) in &state.pack_sources {
                if source.path == path {
                    return Ok(source.to_dto(id));
                }
            }
        }

        let metadata = std::fs::symlink_metadata(&path).map_err(|_| BridgeError::io_error())?;
        if metadata.file_type().is_symlink() || !(metadata.is_file() || metadata.is_dir()) {
            return Err(BridgeError::invalid_pack_source());
        }
        let display_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .ok_or_else(BridgeError::invalid_pack_source)?;
        let kind: u8 = if metadata.is_dir() { 2 } else { 1 };
        let size_bytes = if metadata.is_file() {
            metadata.len()
        } else {
            estimate_tree_bytes(&path)
        };

        let mut state = self.state.lock().map_err(|_| BridgeError::internal())?;
        // Re-check inside the write lock in case two calls raced.
        for (id, source) in &state.pack_sources {
            if source.path == path {
                return Ok(source.to_dto(id));
            }
        }
        state.next_pack_source = state
            .next_pack_source
            .checked_add(1)
            .ok_or_else(BridgeError::internal)?;
        let source_id = format!("psrc-{:08x}-{:06}", state.salt, state.next_pack_source);
        let source = PackSource {
            path,
            display_name,
            kind,
            size_bytes,
        };
        let dto = source.to_dto(&source_id);
        state.pack_sources.insert(source_id, source);
        Ok(dto)
    }

    /// Register an output `.pakt` path. Appends `.pakt` if missing and refuses
    /// any path that already exists (never deletes or touches it).
    pub fn register_pack_output(&self, mut path: PathBuf) -> Result<PackOutputDto, BridgeError> {
        let has_pakt_ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("pakt"))
            .unwrap_or(false);
        if !has_pakt_ext {
            path.set_extension("pakt");
        }
        self.register_pack_output_exact(path, true)
    }

    /// Register a pack output path without forcing the `.pakt` suffix; the
    /// caller (unified multi-format create) has already resolved the suffix.
    pub fn register_pack_output_for(
        &self,
        mut path: PathBuf,
        format_id: &str,
    ) -> Result<PackOutputDto, BridgeError> {
        let ext = opakt_archive_core::capability_for(format_id)
            .map(|cap| cap.default_extension)
            .ok_or_else(|| BridgeError::invalid_pack_request("不支持的压缩格式。"))?;
        // 规范扩展名 + 常见等价别名（用户已输入别名时保留其写法）。
        let accepted: &[&str] = match format_id {
            "tar.gz" => &[".tar.gz", ".tgz"],
            "tar.xz" => &[".tar.xz", ".txz"],
            "tar.zst" => &[".tar.zst", ".tzst"],
            "tar.bz2" => &[".tar.bz2", ".tbz2", ".tbz"],
            _ => &[],
        };
        let lower = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.to_ascii_lowercase())
            .unwrap_or_default();
        let has_ext = lower.ends_with(ext) || accepted.iter().any(|alias| lower.ends_with(alias));
        if !has_ext {
            let mut os = path.into_os_string();
            os.push(ext);
            path = PathBuf::from(os);
        }
        self.register_pack_output_exact(path, false)
    }

    fn register_pack_output_exact(
        &self,
        path: PathBuf,
        legacy_pakt_code: bool,
    ) -> Result<PackOutputDto, BridgeError> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(BridgeError::invalid_pack_output)?;
        let parent_meta =
            std::fs::metadata(parent).map_err(|_| BridgeError::invalid_pack_output())?;
        if !parent_meta.is_dir() {
            return Err(BridgeError::invalid_pack_output());
        }
        if path.exists() {
            return Err(if legacy_pakt_code {
                BridgeError::pack_exists_error()
            } else {
                BridgeError::pack_exists()
            });
        }

        let display_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .ok_or_else(BridgeError::invalid_pack_output)?;
        let folder_name = parent
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| parent.to_string_lossy().into_owned());

        let mut state = self.state.lock().map_err(|_| BridgeError::internal())?;
        state.next_pack_output = state
            .next_pack_output
            .checked_add(1)
            .ok_or_else(BridgeError::internal)?;
        let output_id = format!("pout-{:08x}-{:06}", state.salt, state.next_pack_output);
        state.pack_outputs.insert(output_id.clone(), path);
        Ok(PackOutputDto {
            output_id,
            display_name,
            folder_name,
        })
    }

    /// Create a new `.pakt` archive with progress events and cancellation.
    /// On failure or cancellation no partial archive is published.
    pub fn pack_archive_controlled<F>(
        &self,
        source_ids: &[String],
        output_id: &str,
        encrypt: bool,
        password: Option<String>,
        options: &PackOptionsDto,
        observer: F,
    ) -> Result<PackArchiveDto, BridgeError>
    where
        F: Fn(OperationEventDto) + Send + Sync,
    {
        if source_ids.is_empty() || source_ids.len() > 10_000 {
            return Err(BridgeError::invalid_pack_request(
                "请至少添加一个要打包的文件或文件夹。",
            ));
        }
        if output_id.is_empty() || output_id.len() > 128 {
            return Err(BridgeError::invalid_pack_output());
        }

        let pack_codec = if options.codec == "auto" {
            None
        } else {
            Some(PackCodec::from_label(&options.codec).ok_or_else(|| {
                BridgeError::invalid_pack_request("不支持的压缩编码方式，请重新选择。")
            })?)
        };
        let (fec, fec_profile) = match options.fec.as_str() {
            "off" => (None, None),
            "light" => (None, Some(FecProfile::Light)),
            "balanced" => (None, Some(FecProfile::Balanced)),
            "strong" => (None, Some(FecProfile::Strong)),
            "16,2" => (Some((16u16, 2u16)), None),
            "4,2" => (Some((4u16, 2u16)), None),
            _ => {
                return Err(BridgeError::invalid_pack_request(
                    "不支持的纠错保护（FEC）档位，请重新选择。",
                ));
            }
        };
        let xz_profile = match options.xz_profile.as_deref() {
            None => None,
            Some("max") => Some(XzProfile::Max),
            Some("balanced") => Some(XzProfile::Balanced),
            Some("fast") => Some(XzProfile::Fast),
            _ => {
                return Err(BridgeError::invalid_pack_request(
                    "不支持的 XZ 档位，请选择 Max、Balanced 或 Fast。",
                ));
            }
        };
        if xz_profile.is_some() && !options.compete && pack_codec != Some(PackCodec::Xz) {
            return Err(BridgeError::invalid_pack_request(
                "XZ 档位仅在压缩方式选择 XZ，或开启「逐块自动竞争」时生效。",
            ));
        }
        let concurrency_mode = match options.concurrency.as_str() {
            "auto" => ConcurrencyModeKind::Auto,
            "off" => ConcurrencyModeKind::Off,
            "fixed" => ConcurrencyModeKind::Fixed,
            _ => {
                return Err(BridgeError::invalid_pack_request(
                    "并发模式无效，请选择自动、单线程或指定线程数。",
                ));
            }
        };
        if concurrency_mode == ConcurrencyModeKind::Fixed && !(1..=64).contains(&options.threads) {
            return Err(BridgeError::invalid_pack_request(
                "并发线程数须在 1 到 64 之间。",
            ));
        }
        let config = PackConfig {
            codec: pack_codec,
            compete: options.compete,
            fec,
            fec_profile,
            dict_auto: options.dict_auto,
            xz_profile,
            concurrency: ConcurrencyPolicy {
                mode: concurrency_mode,
                threads: options.threads,
                storage_hint: Default::default(),
            },
        };
        config.validate().map_err(|_| {
            BridgeError::invalid_pack_request(
                "打包参数超出允许范围（请检查纠错保护 FEC 与并发设置）。",
            )
        })?;

        if encrypt && password.as_deref().unwrap_or("").is_empty() {
            return Err(BridgeError::invalid_pack_request(
                "已选择口令加密，请填写非空口令；如不需要加密请选择「不加密」。",
            ));
        }

        let (input_paths, out_path, operation_id) = {
            let mut state = self.state.lock().map_err(|_| BridgeError::internal())?;
            let mut sources: Vec<PackSource> = Vec::with_capacity(source_ids.len());
            let mut seen_names: HashSet<String> = HashSet::new();
            for sid in source_ids {
                if sid.is_empty() || sid.len() > 128 {
                    return Err(BridgeError::invalid_pack_request("源文件标识无效。"));
                }
                let source = state.pack_sources.get(sid).cloned().ok_or_else(|| {
                    BridgeError::invalid_pack_request("某项源文件选择已失效，请移除后重新添加。")
                })?;
                if !seen_names.insert(source.display_name.clone()) {
                    return Err(BridgeError::invalid_pack_request(&format!(
                        "待打包列表中有重名项「{}」，同一层级下不能有同名文件/文件夹，请移除其中一个。",
                        source.display_name
                    )));
                }
                sources.push(source);
            }
            let out_path = state
                .pack_outputs
                .get(output_id)
                .cloned()
                .ok_or_else(BridgeError::invalid_pack_output)?;
            if out_path.exists() {
                return Err(BridgeError::pack_exists_error());
            }
            let operation_id = allocate_op_id_in_state(&mut state)?;
            let paths = sources.into_iter().map(|s| s.path).collect::<Vec<_>>();
            (paths, out_path, operation_id)
        };

        let token = self.register_operation(&operation_id)?;
        let _guard = ActiveOperationGuard {
            state: &self.state,
            operation_id: operation_id.clone(),
        };
        observer(OperationEventDto::started(operation_id.clone(), "pack"));

        let password = password.map(Zeroizing::new);
        let credential = if encrypt {
            Credential::Password(password.as_deref().map(|s| s.as_str()).unwrap_or(""))
        } else {
            Credential::Plaintext
        };
        let out_display_name = out_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("archive.pakt")
            .to_string();

        match pack_archive_with_control(
            &out_path,
            &input_paths,
            credential,
            &config,
            &token,
            |progress| {
                observer(OperationEventDto::progress(&operation_id, "pack", progress));
            },
        ) {
            Ok(summary) => {
                let selection_id = self
                    .register_selection(out_path.clone())
                    .ok()
                    .map(|s| s.selection_id);
                Ok(PackArchiveDto {
                    operation_id,
                    selection_id,
                    output_name: out_display_name,
                    archive_bytes: summary.archive_len,
                    logical_input_bytes: summary.logical_input_bytes,
                    entry_count: summary.entry_count,
                    data_bricks: summary.data_bricks,
                    total_bricks: summary.total_bricks,
                    plaintext: summary.plaintext,
                    fec: summary.fec,
                    codec_label: summary.codec_label,
                    dictionary_bytes: summary.dictionary_bytes,
                    dict_auto_fallback: summary.dict_auto_fallback.map(str::to_owned),
                    merkle_root_hex: hex(&summary.merkle_root),
                    execution: Some(execution_dto(summary.execution)),
                })
            }
            Err(failure) => Err(map_pack_failure(failure)),
        }
    }
}

fn allocate_op_id_in_state(state: &mut ServiceState) -> Result<String, BridgeError> {
    state.next_operation = state
        .next_operation
        .checked_add(1)
        .ok_or_else(BridgeError::internal)?;
    Ok(format!("op-{:06}", state.next_operation))
}

fn estimate_tree_bytes(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    let mut visited = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > 50_000 {
                return total;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir() {
                stack.push(path);
            }
        }
    }
    total
}

fn map_pack_failure(error: PaktFailure) -> BridgeError {
    let kind = error.kind();
    let pakt_name = error.pakt_name();
    match kind {
        PaktFailureKind::Cancelled => BridgeError {
            code: "CANCELLED".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "打包已取消，未生成压缩包文件，临时文件已清理。".to_string(),
            conflict_rel_paths: Vec::new(),
        },
        PaktFailureKind::Argument => BridgeError::invalid_pack_request(
            "打包参数无效：请检查源文件列表和纠错保护（FEC）参数设置。",
        ),
        PaktFailureKind::InvalidInput => BridgeError {
            code: "INVALID_SELECTION".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "源文件已不存在或不可读取，请检查待打包列表后重试。".to_string(),
            conflict_rel_paths: Vec::new(),
        },
        PaktFailureKind::Io => BridgeError {
            code: "IO_ERROR".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "读写源文件或写入目标位置失败，请检查文件是否被占用、目录权限与磁盘剩余空间。"
                .to_string(),
            conflict_rel_paths: Vec::new(),
        },
        PaktFailureKind::Protocol => match pakt_name {
            Some("E_PATH") => BridgeError {
                code: "PAKT_ERROR".to_string(),
                pakt_code: Some(opakt_pakt::e_path_pakt_code()),
                pakt_name: Some("E_PATH".to_string()),
                message: "目标文件已存在，或源路径含符号链接、非法字符、重名碰撞。不会覆盖已有文件，请检查后重试（E_PATH）。".to_string(),
                conflict_rel_paths: Vec::new(),
            },
            Some("E_ARG") => BridgeError {
                code: "PAKT_ERROR".to_string(),
                pakt_code: Some(opakt_pakt::e_arg_pakt_code()),
                pakt_name: Some("E_ARG".to_string()),
                message: "Pakt 参数检查未通过：若启用了纠错保护（FEC），数据块可能不足以凑满一个完整条带，请换用轻量/均衡档、关闭 FEC 或增加文件量（E_ARG）。".to_string(),
                conflict_rel_paths: Vec::new(),
            },
            _ => error.into(),
        },
    }
}

fn with_credential<T>(
    password: Option<String>,
    call: impl FnOnce(Credential<'_>) -> Result<T, PaktFailure>,
) -> Result<T, BridgeError> {
    let password = password.map(Zeroizing::new);
    let credential = Credential::from_password(password.as_deref().map(|value| value.as_str()));
    call(credential).map_err(BridgeError::from)
}

fn phase_label(phase: PaktPhase) -> &'static str {
    match phase {
        PaktPhase::Verify => "verify",
        PaktPhase::StreamFile => "streamFile",
        PaktPhase::Extract => "extract",
        PaktPhase::Pack => "pack",
        PaktPhase::Sign => "sign",
        PaktPhase::Repair => "repair",
        PaktPhase::Rekey => "rekey",
    }
}

fn extract_report_dto(report: PaktExtractReport) -> ExtractReportDto {
    ExtractReportDto {
        extracted: report
            .extracted
            .into_iter()
            .map(|entry| ExtractedEntryDto {
                path: entry.path,
                kind: match entry.kind {
                    ExtractedKindInfo::File => "file",
                    ExtractedKindInfo::Directory => "directory",
                }
                .to_string(),
                bytes: entry.bytes,
            })
            .collect(),
        warnings: report
            .warnings
            .into_iter()
            .map(|warning| {
                let (kind, message) = match warning.kind {
                    ExtractWarningKindInfo::FileMtime => {
                        ("fileMtime", "文件修改时间未恢复（不影响内容完整性）")
                    }
                    ExtractWarningKindInfo::FileMode => {
                        ("fileMode", "文件权限未恢复（不影响内容完整性）")
                    }
                    ExtractWarningKindInfo::DirectoryMtime => {
                        ("directoryMtime", "目录修改时间未恢复（不影响内容完整性）")
                    }
                    ExtractWarningKindInfo::DirectoryMode => {
                        ("directoryMode", "目录权限未恢复（不影响内容完整性）")
                    }
                };
                ExtractWarningDto {
                    path: warning.path,
                    kind: kind.to_string(),
                    message: message.to_string(),
                }
            })
            .collect(),
    }
}

fn header_dto(header: ArchiveHeader) -> ArchiveHeaderDto {
    ArchiveHeaderDto {
        format: opakt_pakt::FORMAT_LABEL.to_string(),
        format_version: header.format_version,
        suite_id: header.suite_id,
        suite_name: header.suite_name,
        flags_raw: header.flags_raw,
        plaintext: header.plaintext,
        signed: header.signed,
        fec: header.fec,
        file_size: header.file_size,
        total_bricks: header.total_bricks,
        generation: header.generation,
        key_slot_count: header.key_slot_count,
        max_decoder_mem_kib: header.max_decoder_mem_kib,
        max_frame_raw: header.max_frame_raw,
        used_mirror: header.used_mirror,
    }
}

fn opened_dto(operation_id: String, opened: OpenedArchive) -> OpenArchiveDto {
    let entries = opened
        .entries
        .into_iter()
        .map(|entry| ArchiveEntryDto {
            index: entry.index,
            path: entry.path,
            kind: kind_label(entry.kind).to_string(),
            kind_code: entry.kind,
            size: entry.size,
            mode: format!("{:04o}", entry.mode & 0o7777),
            mode_raw: entry.mode,
            mtime_unix_ms: mtime_to_unix_ms(entry.mtime_ns),
            has_content_hash: entry.has_content_hash,
            encrypted: false,
            method: None,
        })
        .collect();
    OpenArchiveDto {
        operation_id,
        header: header_dto(opened.header),
        name_policy: opened.name_policy,
        name_policy_label: name_policy_label(opened.name_policy).to_string(),
        entries,
    }
}

fn verify_dto(operation_id: String, verified: VerifiedArchive) -> VerifyArchiveDto {
    VerifyArchiveDto {
        operation_id,
        entries_verified: verified.entries_verified,
        merkle_root_hex: hex(&verified.merkle_root),
        used_mirror: verified.used_mirror,
        name_policy: verified.name_policy,
        name_policy_label: name_policy_label(verified.name_policy).to_string(),
        signature_fingerprint_hex: verified.signature_fingerprint.as_ref().map(|fp| hex(fp)),
        signature_trust: "not_evaluated".to_string(),
        external_root_checked: false,
        execution: Some(execution_dto(verified.execution)),
    }
}

fn kind_label(kind: u8) -> &'static str {
    match kind {
        1 => "file",
        2 => "directory",
        _ => "other",
    }
}

fn mtime_to_unix_ms(mtime_ns: i64) -> Option<i64> {
    if mtime_ns > 0 {
        Some(mtime_ns.div_euclid(1_000_000))
    } else {
        None
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

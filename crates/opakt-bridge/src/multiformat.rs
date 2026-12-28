//! 多格式 Bridge API（p0d-v1）：Pakt / ZIP / TAR 家族 / 7z / RAR（只读）的统一打开、
//! 分页浏览、校验、提取与新建（RAR 不支持新建）。与既有 Pakt 旗舰接口共存：
//! 旧接口保持不变，本模块提供泛化后的统一入口与新增 DTO。
//!
//! 安全边界：
//! - 密码只在本进程内以 `Zeroizing` 持有，绝不回传前端；
//! - 错误只透出稳定 `code`、脱敏中文文案与包内相对冲突路径，不含宿主绝对路径；
//! - 未输入密码的加密 ZIP 校验只返回 `central_directory_only = true`，绝不宣称通过。

use crate::{
    allocate_op_id_in_state, ActiveOperationGuard, ArchiveEntryDto, ArchiveHeaderDto, BridgeError,
    CapabilitiesDto, ExecutionSummaryDto, ExtractFailureDto, ExtractReportDto, ExtractWarningDto,
    ExtractedEntryDto, FormatCapabilityDto, OpaktService, OperationEventDto, PackOptionsDto,
    PackSource, ERR_CANCELLED, ERR_INVALID_REQUEST, ERR_PASSWORD_UNSUPPORTED_BY_FORMAT,
    ERR_UNSUPPORTED_FORMAT, ERR_UNSUPPORTED_SINGLE_STREAM, ERR_WRONG_PASSWORD,
};
use opakt_archive_core::capability::{
    all_capabilities, capability_for, is_tar_family, CodecOption, FormatCapabilityMatrix,
    IntegrityLevel,
};
use opakt_archive_core::sniff::SINGLE_STREAM_IDS;
use opakt_archive_core::{
    sniff_path, ArchiveError, ArchiveErrorCode, ArchiveWarning, ConflictMode, ProgressUpdate,
    SafePolicy, FORMAT_IDS as CORE_FORMAT_IDS,
};
use opakt_rar::{RarEntryKind, RarListing};
use opakt_sevenz::{SevenZCreateMethod, SevenZCreateSpec, SevenZEntryKind, SevenZListing};
use opakt_tar::{TarEntryKind, TarListing, TarOuter};
use opakt_zip::{PasswordEncoding, ZipCreateMethod, ZipEncryption, ZipEntryKind, ZipListing};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const SESSION_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_SESSIONS: usize = 8;
const PAGE_DEFAULT_LIMIT: usize = 200;
const PAGE_MAX_LIMIT: usize = 1000;

// ---------------------------------------------------------------------------
// 能力矩阵 DTO
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CodecOptionDto {
    pub id: String,
    pub label: String,
    pub default: bool,
    pub advanced: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LevelRangeDto {
    pub min: i32,
    pub max: i32,
    #[serde(rename = "default")]
    pub default_level: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FormatCapabilityMatrixDto {
    pub format_id: String,
    pub label: String,
    pub can_create: bool,
    pub can_extract: bool,
    pub can_list_without_password_when_encrypted: Option<bool>,
    pub codecs_create: Vec<CodecOptionDto>,
    pub level_range: Option<LevelRangeDto>,
    pub supports_password: bool,
    pub password_encryption_label: String,
    pub filename_privacy_warning: Option<String>,
    pub supports_encrypt_filenames: bool,
    pub supports_solid: bool,
    pub supports_fec: bool,
    pub supports_dict_auto: bool,
    pub supports_compete: bool,
    pub supported_compression_methods_read: Vec<String>,
    pub default_extension: String,
    pub notes: Vec<String>,
}

fn codec_dto(codec: &CodecOption) -> CodecOptionDto {
    CodecOptionDto {
        id: codec.id.to_string(),
        label: codec.label.to_string(),
        default: codec.default,
        advanced: codec.advanced,
    }
}

impl From<FormatCapabilityMatrix> for FormatCapabilityMatrixDto {
    fn from(matrix: FormatCapabilityMatrix) -> Self {
        Self {
            format_id: matrix.format_id.to_string(),
            label: matrix.label.to_string(),
            can_create: matrix.can_create,
            can_extract: matrix.can_extract,
            can_list_without_password_when_encrypted: matrix
                .can_list_without_password_when_encrypted,
            codecs_create: matrix.codecs_create.iter().map(codec_dto).collect(),
            level_range: matrix
                .level_range
                .map(|(min, max, default_level)| LevelRangeDto {
                    min,
                    max,
                    default_level,
                }),
            supports_password: matrix.supports_password,
            password_encryption_label: matrix.password_encryption_label.to_string(),
            filename_privacy_warning: matrix.filename_privacy_warning.map(str::to_owned),
            supports_encrypt_filenames: matrix.supports_encrypt_filenames,
            supports_solid: matrix.supports_solid,
            supports_fec: matrix.supports_fec,
            supports_dict_auto: matrix.supports_dict_auto,
            supports_compete: matrix.supports_compete,
            supported_compression_methods_read: matrix
                .supported_compression_methods_read
                .iter()
                .map(|s| s.to_string())
                .collect(),
            default_extension: matrix.default_extension.to_string(),
            notes: matrix.notes.iter().map(|s| s.to_string()).collect(),
        }
    }
}

pub(crate) fn build_capabilities() -> CapabilitiesDto {
    let mut formats = Vec::new();
    for matrix in all_capabilities() {
        let matrix_dto: FormatCapabilityMatrixDto = matrix.clone().into();
        formats.push(FormatCapabilityDto {
            id: matrix.format_id.to_string(),
            label: matrix.label.to_string(),
            read: true,
            write: matrix.can_create,
            list: true,
            verify: true,
            extract_member: true,
            notes: matrix.notes.join(" "),
            capabilities_matrix: matrix_dto,
        });
    }
    CapabilitiesDto {
        api_version: crate::BRIDGE_API_VERSION.to_string(),
        phase: crate::PHASE_NAME.to_string(),
        product: crate::PRODUCT_NAME.to_string(),
        offline_only: true,
        formats,
        credentials: vec!["plaintext".to_string(), "password".to_string()],
        notes: vec![
            "新建压缩包时始终生成独立新文件，不修改也不覆盖已有文件".to_string(),
            "提取不覆盖目标已有成员；遇到同名冲突时可选择跳过同名、覆盖并备份原文件，或取消提取"
                .to_string(),
            "TAR 家族不带密码加密；ZIP 密码只加密内容不隐藏文件名；7z 可同时加密文件名".to_string(),
            "RAR 当前仅支持只读浏览、校验与提取，不支持新建或修改；多卷分卷 RAR 暂不支持"
                .to_string(),
            "不同格式的校验强度不同：以压缩包详情中的完整性等级为准，不夸大为逐文件认证"
                .to_string(),
        ],
    }
}

// ---------------------------------------------------------------------------
// 通用摘要 + 格式专属载荷
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FormatSpecificDto {
    Pakt {
        header: Box<ArchiveHeaderDto>,
        #[serde(default)]
        merkle_root_hex: Option<String>,
    },
    Zip {
        has_zip64: bool,
        aes_entries: u64,
        zipcrypto_entries: u64,
    },
    SevenZ {
        solid_blocks: u64,
        encrypted_header: bool,
    },
    Tar {
        outer: String,
        data_checksum_kind: String,
    },
    Rar {
        version: String,
        solid: bool,
        encrypted_header: bool,
        has_recovery_record: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveSummaryDto {
    pub format: String,
    pub format_label: String,
    pub format_mismatch: bool,
    pub file_size: u64,
    pub entry_count: Option<u64>,
    pub total_uncompressed_bytes: Option<u64>,
    pub encrypted: bool,
    pub header_encrypted: bool,
    pub requires_password_for_listing: bool,
    pub encryption_label: String,
    pub integrity_level: String,
    pub integrity_label: String,
    pub methods_summary: Vec<String>,
    pub solid: Option<bool>,
    pub format_specific: Option<FormatSpecificDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EntryPageDto {
    pub entries: Vec<ArchiveEntryDto>,
    pub total_filtered: usize,
    pub offset: usize,
    pub limit: usize,
    pub has_more: bool,
}

impl EntryPageDto {
    fn empty(limit: usize) -> Self {
        Self {
            entries: Vec::new(),
            total_filtered: 0,
            offset: 0,
            limit,
            has_more: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OpenSessionDto {
    /// 正常打开时为不可猜测的 128-bit 随机会话 ID；`requires_password = true`
    /// 时为空字符串（尚未列出任何条目，输入密码后重新调用打开即可）。
    pub session_id: String,
    pub summary: ArchiveSummaryDto,
    pub requires_password: bool,
    pub page: EntryPageDto,
}

// ---------------------------------------------------------------------------
// 统一新建 DTO
// ---------------------------------------------------------------------------

fn default_pack_concurrency() -> String {
    "auto".to_string()
}

fn default_pack_threads() -> usize {
    4
}

fn default_zip_method() -> String {
    "deflate".to_string()
}

fn default_zip_level() -> Option<i32> {
    Some(6)
}

fn default_zip_encoding() -> Option<String> {
    None
}

fn default_7z_method() -> String {
    "lzma2".to_string()
}

fn default_7z_level() -> Option<i32> {
    None
}

fn default_true() -> bool {
    true
}

/// 统一新建请求：按 `targetFormat` 强类型隔离各格式字段。
///
/// 注意：前端传入的原始 JSON 必须先经 [`parse_create_spec`] 做键集合白名单校验，
/// 该函数会拒绝跨格式字段（例如给 `tar` 传 `password`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "targetFormat",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CreateArchiveSpecDto {
    #[serde(rename = "pakt")]
    Pakt {
        #[serde(default = "crate::default_pack_codec")]
        codec: String,
        #[serde(default)]
        compete: bool,
        #[serde(default = "crate::default_pack_fec")]
        fec: String,
        #[serde(default)]
        dict_auto: bool,
        #[serde(default)]
        password: Option<String>,
        #[serde(default)]
        xz_profile: Option<String>,
        #[serde(default = "default_pack_concurrency")]
        concurrency: String,
        #[serde(default = "default_pack_threads")]
        threads: usize,
    },
    #[serde(rename = "zip")]
    Zip {
        #[serde(default = "default_zip_method")]
        method: String,
        #[serde(default = "default_zip_level")]
        level: Option<i32>,
        #[serde(default)]
        password: Option<String>,
        #[serde(default = "default_zip_encoding")]
        password_encoding_hint: Option<String>,
    },
    #[serde(rename = "7z")]
    SevenZ {
        #[serde(default = "default_7z_method")]
        method: String,
        #[serde(default = "default_7z_level")]
        level: Option<i32>,
        #[serde(default)]
        solid: bool,
        #[serde(default)]
        dictionary_mib: Option<u32>,
        #[serde(default)]
        password: Option<String>,
        #[serde(default = "default_true")]
        encrypt_filenames: bool,
    },
    #[serde(rename = "tar")]
    Tar {
        outer: String,
        #[serde(default)]
        level: Option<i32>,
    },
}

const PAKT_KEYS: &[&str] = &[
    "targetFormat",
    "codec",
    "compete",
    "fec",
    "dictAuto",
    "password",
    "xzProfile",
    "concurrency",
    "threads",
];
const ZIP_KEYS: &[&str] = &[
    "targetFormat",
    "method",
    "level",
    "password",
    "passwordEncodingHint",
];
const SEVENZ_KEYS: &[&str] = &[
    "targetFormat",
    "method",
    "level",
    "solid",
    "dictionaryMib",
    "password",
    "encryptFilenames",
];
const TAR_KEYS: &[&str] = &["targetFormat", "outer", "level"];

fn invalid_req(message: impl Into<String>) -> BridgeError {
    BridgeError {
        code: ERR_INVALID_REQUEST.to_string(),
        pakt_code: None,
        pakt_name: None,
        message: message.into(),
        conflict_rel_paths: Vec::new(),
    }
}

fn make_error(code: &str, message: impl Into<String>) -> BridgeError {
    BridgeError {
        code: code.to_string(),
        pakt_code: None,
        pakt_name: None,
        message: message.into(),
        conflict_rel_paths: Vec::new(),
    }
}

/// 严格解析新建请求：先按 `targetFormat` 做键集合白名单校验，再反序列化。
///
/// - 给 TAR 家族传 `password` 等加密字段 → `password_unsupported_by_format`；
/// - 其他跨格式字段（如给 zip 传 `fec`、给 7z 传 PPMd 方法）→ `invalid_request` 并指明字段。
pub fn parse_create_spec(value: &serde_json::Value) -> Result<CreateArchiveSpecDto, BridgeError> {
    let Some(obj) = value.as_object() else {
        return Err(invalid_req("新建参数格式无效：应为 JSON 对象。"));
    };
    let Some(target) = obj.get("targetFormat").and_then(|v| v.as_str()) else {
        return Err(invalid_req("新建参数缺少 targetFormat 字段。"));
    };
    if target == "rar" {
        return Err(invalid_req(
            "RAR 为只读格式：Opakt 当前仅支持浏览、校验与提取 RAR，不支持新建 RAR 压缩包。",
        ));
    }
    let allowed: &[&str] = match target {
        "pakt" => PAKT_KEYS,
        "zip" => ZIP_KEYS,
        "7z" => SEVENZ_KEYS,
        "tar" => TAR_KEYS,
        other => {
            return Err(invalid_req(format!(
                "不支持的压缩格式标识「{other}」（支持 pakt、zip、tar、7z）。"
            )));
        }
    };
    for (key, val) in obj {
        if allowed.contains(&key.as_str()) {
            continue;
        }
        if target == "tar" && (key == "password" || key == "encryptFilenames" || key == "solid") {
            if key == "password" && !val.is_null() {
                return Err(make_error(
                    ERR_PASSWORD_UNSUPPORTED_BY_FORMAT,
                    "TAR 格式不支持密码加密（TAR 系列没有内建加密），未创建压缩包。需要加密请选择 Pakt、7z 或 ZIP。",
                ));
            }
            return Err(invalid_req(format!(
                "TAR 格式不支持「{key}」字段，请移除后再试。"
            )));
        }
        return Err(invalid_req(format!(
            "「{target}」新建请求包含不支持的字段「{key}」。"
        )));
    }
    serde_json::from_value::<CreateArchiveSpecDto>(value.clone())
        .map_err(|e| invalid_req(format!("新建参数无效：{e}")))
}

/// 新建结果（统一报告 DTO）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PaktPackStatsDto {
    pub data_bricks: u64,
    pub total_bricks: u64,
    pub dictionary_bytes: usize,
    pub dict_auto_fallback: Option<String>,
    pub merkle_root_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CreateArchiveDto {
    pub operation_id: String,
    pub selection_id: Option<String>,
    pub output_name: String,
    pub output_bytes: u64,
    pub logical_input_bytes: u64,
    pub entry_count: usize,
    pub skipped_items: Vec<ExtractWarningDto>,
    pub format: String,
    pub format_label: String,
    pub codec_label: String,
    pub plaintext: bool,
    pub integrity_label: String,
    #[serde(default)]
    pub pakt_stats: Option<PaktPackStatsDto>,
    #[serde(default)]
    pub execution: Option<ExecutionSummaryDto>,
}

/// 统一校验结果（所有格式）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VerifyAnyDto {
    pub operation_id: String,
    pub format: String,
    pub format_label: String,
    pub entries_checked: usize,
    pub integrity_level: String,
    pub integrity_label: String,
    pub password_used: bool,
    /// 加密 ZIP 未输入密码时仅检查了中央目录结构，**不代表校验通过**。
    pub central_directory_only: bool,
    pub processed_bytes: u64,
    pub methods_summary: Vec<String>,
    #[serde(default)]
    pub merkle_root_hex: Option<String>,
    #[serde(default)]
    pub execution: Option<ExecutionSummaryDto>,
}

/// 统一提取结果（所有格式）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExtractAnyDto {
    pub operation_id: String,
    pub format: String,
    pub mode: String,
    pub requested_member_count: usize,
    pub report: ExtractReportDto,
    pub skipped_existing: Vec<String>,
    pub replaced_with_backup: usize,
    pub processed_bytes: u64,
    #[serde(default)]
    pub execution: Option<ExecutionSummaryDto>,
}

// ---------------------------------------------------------------------------
// 错误映射
// ---------------------------------------------------------------------------

/// 把适配器错误映射为稳定的 `BridgeError`（仅白名单 code + 脱敏中文文案）。
pub fn bridge_error_from_archive(err: ArchiveError) -> BridgeError {
    let (message, conflict_paths) = match err.code {
        ArchiveErrorCode::UnsupportedFormat => (
            "无法识别的文件格式或使用了当前不支持的算法：当前支持 Pakt、ZIP、TAR 家族、7z 与 RAR（只读）。"
                .to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::UnsupportedSingleStreamCompression => (
            "这是单文件压缩流（.gz/.xz/.zst/.bz2），不是归档包；Opakt 暂不支持直接解压单文件压缩流。"
                .to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::PasswordRequired => (
            "此压缩包需要输入密码才能继续。".to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::WrongPassword => (
            "密码不正确，请检查大小写与输入法后重试。".to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::LegacyEncryptionWeak => (
            "该压缩包使用旧式 ZipCrypto 加密（较弱），仅做兼容打开，不建议用于新归档。"
                .to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::CorruptedData => (
            "压缩包数据损坏或校验失败，未写入任何不完整文件。".to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::IncompleteArchive => (
            "压缩包不完整（可能未下载完或被截断）。".to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::KdfTooExpensive => (
            "压缩包的加密参数超出安全上限，为保护设备已拒绝解压。".to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::MemoryLimitExceeded => (
            "解压所需内存超出安全上限，为保护设备已拒绝解压。".to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::QuotaExceeded => (
            "压缩包规模超出安全配额（防解压炸弹），已拒绝继续。".to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::PathRejected => (
            "压缩包内存在不安全或不合法的文件路径，已全部拦截且未写入文件。".to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::NameCollision => (
            "压缩包内存在大小写重名等冲突，已中止且未写入任何文件。".to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::FileDirConflict => (
            "压缩包内存在文件与目录路径冲突，已中止且未写入任何文件。".to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::ReparseEscapeBlocked => (
            "目标目录中含有指向外部的链接（符号链接/Junction），为防止文件被写到其他位置已中止。"
                .to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::ExistsNoOverwrite => (
            "目标位置已存在同名文件，未覆盖。".to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::TargetConflicts => (
            "目标位置已存在同名文件或路径冲突，请选择处理方式。".to_string(),
            err.conflict_paths.clone(),
        ),
        ArchiveErrorCode::RecoveryBackupPreserved => (
            "写入中途发生存储故障，为保护您的原文件，原文件备份已保留在目标目录的隐藏恢复目录中，请勿删除。"
                .to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::InsufficientDiskSpace => (
            "磁盘剩余空间不足，已安全回滚，未留下不完整文件。".to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::PackExistsError => (
            "目标文件已存在，不会覆盖已有文件。请换一个新的文件名，或先自行移走原文件。"
                .to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::PasswordUnsupportedByFormat => (
            "该格式不支持密码加密（TAR 系列没有内建加密），未创建压缩包。需要加密请选择 Pakt、7z 或 ZIP。"
                .to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::Cancelled => ("操作已取消，未留下不完整文件。".to_string(), Vec::new()),
        ArchiveErrorCode::IoError => (
            "文件读写失败，请确认归档与目标位置均可访问，并检查磁盘空间。".to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::Internal => (
            "内部状态异常，请重试；若持续出现请重启 Opakt。".to_string(),
            Vec::new(),
        ),
        ArchiveErrorCode::InvalidRequest => (
            "请求参数无效（或所选成员不在压缩包中/不是普通文件），请检查后重试。".to_string(),
            Vec::new(),
        ),
    };
    BridgeError {
        code: err.code.as_str().to_string(),
        pakt_code: None,
        pakt_name: None,
        message,
        conflict_rel_paths: conflict_paths,
    }
}

fn map_pakt_failure_any(failure: opakt_pakt::PaktFailure) -> BridgeError {
    if matches!(failure.kind(), opakt_pakt::PaktFailureKind::Protocol)
        && failure.pakt_name() == Some("E_UNLOCK_FAILED")
    {
        return make_error(
            ERR_WRONG_PASSWORD,
            "密码不正确，请检查大小写与输入法后重试。",
        );
    }
    BridgeError::from(failure)
}

fn unsupported_unknown() -> BridgeError {
    make_error(
        ERR_UNSUPPORTED_FORMAT,
        "无法识别的文件格式：不是受支持的压缩包（当前支持 Pakt、ZIP、TAR 家族、7z 与 RAR 只读）。",
    )
}

fn unsupported_single_stream() -> BridgeError {
    make_error(
        ERR_UNSUPPORTED_SINGLE_STREAM,
        "这是单文件压缩流（.gz/.xz/.zst/.bz2），不是归档包；Opakt 暂不支持直接解压单文件压缩流。",
    )
}

// ---------------------------------------------------------------------------
// 目标路由
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Pakt,
    Zip,
    Tar(TarOuter),
    SevenZ,
    Rar,
}

struct Routed {
    target: Target,
    format_id: &'static str,
    format_label: &'static str,
    format_mismatch: bool,
    file_size: u64,
}

fn route_path(path: &Path) -> Result<Routed, BridgeError> {
    let file_size = std::fs::metadata(path)
        .map_err(|_| BridgeError::io_error())?
        .len();
    let outcome = sniff_path(path).map_err(bridge_error_from_archive)?;
    let mismatch = outcome.extension_mismatch;
    let id = outcome.format_id;
    if SINGLE_STREAM_IDS.contains(&id) {
        return Err(unsupported_single_stream());
    }
    if id == "unknown" {
        return Err(unsupported_unknown());
    }
    let (target, format_label) = match id {
        "pakt" => (Target::Pakt, "Pakt"),
        "zip" => (Target::Zip, opakt_zip::FORMAT_LABEL),
        "7z" => (Target::SevenZ, opakt_sevenz::FORMAT_LABEL),
        "rar" => (Target::Rar, opakt_rar::FORMAT_LABEL),
        other => {
            let Some(outer) = TarOuter::from_format_id(other) else {
                return Err(unsupported_unknown());
            };
            (Target::Tar(outer), outer.label())
        }
    };
    Ok(Routed {
        target,
        format_id: id,
        format_label,
        format_mismatch: mismatch,
        file_size,
    })
}

fn format_label_for(format_id: &str) -> &'static str {
    match format_id {
        "pakt" => "Pakt",
        "zip" => opakt_zip::FORMAT_LABEL,
        "7z" => opakt_sevenz::FORMAT_LABEL,
        "rar" => opakt_rar::FORMAT_LABEL,
        other => TarOuter::from_format_id(other)
            .map(|outer| outer.label())
            .unwrap_or("压缩包"),
    }
}

// ---------------------------------------------------------------------------
// 会话表（TTL 30 分钟 + LRU 最多 8 个）
// ---------------------------------------------------------------------------

struct Session {
    #[allow(dead_code)]
    summary: ArchiveSummaryDto,
    entries: Vec<ArchiveEntryDto>,
    #[allow(dead_code)]
    requires_password: bool,
    /// 二级锁：全局表锁只做句柄路由，翻页/过滤在会话独立锁内执行。
    list_lock: Mutex<()>,
}

struct SessionSlot {
    session: Arc<Session>,
    last_access: Instant,
}

pub(crate) struct SessionRegistry {
    table: Mutex<HashMap<String, SessionSlot>>,
}

impl SessionRegistry {
    pub(crate) fn new() -> Self {
        Self {
            table: Mutex::new(HashMap::new()),
        }
    }

    fn purge_locked(map: &mut HashMap<String, SessionSlot>) {
        let now = Instant::now();
        map.retain(|_, slot| now.duration_since(slot.last_access) < SESSION_TTL);
    }

    fn insert(&self, session: Session) -> Result<String, BridgeError> {
        let mut map = self.table.lock().map_err(|_| BridgeError::internal())?;
        Self::purge_locked(&mut map);
        while map.len() >= MAX_SESSIONS {
            let Some(oldest) = map
                .iter()
                .min_by_key(|(_, slot)| slot.last_access)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            map.remove(&oldest);
        }
        let mut session_id = String::new();
        for _ in 0..8 {
            let mut bytes = [0u8; 16];
            getrandom::fill(&mut bytes).map_err(|_| BridgeError::internal())?;
            let candidate = hex_lower(&bytes);
            if !map.contains_key(&candidate) {
                session_id = candidate;
                break;
            }
        }
        if session_id.is_empty() {
            return Err(BridgeError::internal());
        }
        map.insert(
            session_id.clone(),
            SessionSlot {
                session: Arc::new(session),
                last_access: Instant::now(),
            },
        );
        Ok(session_id)
    }

    fn get(&self, session_id: &str) -> Result<Option<Arc<Session>>, BridgeError> {
        let mut map = self.table.lock().map_err(|_| BridgeError::internal())?;
        Self::purge_locked(&mut map);
        match map.get_mut(session_id) {
            Some(slot) => {
                slot.last_access = Instant::now();
                Ok(Some(slot.session.clone()))
            }
            None => Ok(None),
        }
    }

    fn remove(&self, session_id: &str) -> Result<bool, BridgeError> {
        let mut map = self.table.lock().map_err(|_| BridgeError::internal())?;
        Self::purge_locked(&mut map);
        Ok(map.remove(session_id).is_some())
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn mode_from_unix(unix_mode: Option<u32>) -> (String, u16) {
    match unix_mode {
        Some(m) => {
            let perm = (m & 0o7777) as u16;
            (format!("{perm:04o}"), perm)
        }
        None => ("—".to_string(), 0),
    }
}

// ---------------------------------------------------------------------------
// 条目映射
// ---------------------------------------------------------------------------

fn zip_entry_dto(entry: &opakt_zip::ZipEntryInfo) -> ArchiveEntryDto {
    let (kind, kind_code) = match entry.kind {
        ZipEntryKind::File => ("file", 1u8),
        ZipEntryKind::Directory => ("directory", 2u8),
        ZipEntryKind::Symlink | ZipEntryKind::Special => ("other", 0u8),
    };
    let (mode, mode_raw) = mode_from_unix(entry.unix_mode);
    let encrypted = entry.encryption != ZipEncryption::None;
    ArchiveEntryDto {
        index: entry.index,
        path: entry.path.clone(),
        kind: kind.to_string(),
        kind_code,
        size: entry.size,
        mode,
        mode_raw,
        mtime_unix_ms: entry.mtime_unix_ms,
        has_content_hash: false,
        encrypted,
        method: Some(entry.method.clone()),
    }
}

fn zip_entries(listing: &ZipListing) -> Vec<ArchiveEntryDto> {
    listing.entries.iter().map(zip_entry_dto).collect()
}

fn zip_summary(listing: &ZipListing, routed: &Routed) -> ArchiveSummaryDto {
    let encrypted = listing.aes_entries + listing.zipcrypto_entries > 0;
    let encryption_label = if listing.aes_entries > 0 && listing.zipcrypto_entries > 0 {
        "AES-256 与旧式 ZipCrypto 混合（ZipCrypto 较弱）"
    } else if listing.aes_entries > 0 {
        "AES-256 加密（只加密内容，不隐藏文件名）"
    } else if listing.zipcrypto_entries > 0 {
        "ZipCrypto（旧式弱加密，仅兼容读取）"
    } else {
        "未加密"
    };
    let integrity = if listing.aes_entries > 0 {
        IntegrityLevel::AesStreamMac
    } else {
        IntegrityLevel::Crc32PerEntry
    };
    ArchiveSummaryDto {
        format: routed.format_id.to_string(),
        format_label: routed.format_label.to_string(),
        format_mismatch: routed.format_mismatch,
        file_size: listing.file_size,
        entry_count: Some(listing.entries.len() as u64),
        total_uncompressed_bytes: Some(listing.total_uncompressed_bytes),
        encrypted,
        header_encrypted: false,
        requires_password_for_listing: false,
        encryption_label: encryption_label.to_string(),
        integrity_level: integrity.as_str().to_string(),
        integrity_label: integrity.label().to_string(),
        methods_summary: listing.methods_summary.clone(),
        solid: None,
        format_specific: Some(FormatSpecificDto::Zip {
            has_zip64: listing.has_zip64,
            aes_entries: listing.aes_entries,
            zipcrypto_entries: listing.zipcrypto_entries,
        }),
    }
}

fn tar_entries(listing: &TarListing) -> Vec<ArchiveEntryDto> {
    listing
        .entries
        .iter()
        .map(|entry| {
            let (kind, kind_code) = match entry.kind {
                TarEntryKind::File => ("file", 1u8),
                TarEntryKind::Directory => ("directory", 2u8),
                TarEntryKind::Link | TarEntryKind::Special => ("other", 0u8),
            };
            let (mode, mode_raw) = mode_from_unix(entry.mode);
            ArchiveEntryDto {
                index: entry.index,
                path: entry.path.clone(),
                kind: kind.to_string(),
                kind_code,
                size: entry.size,
                mode,
                mode_raw,
                mtime_unix_ms: entry.mtime_unix_s.and_then(|s| s.checked_mul(1000)),
                has_content_hash: false,
                encrypted: false,
                method: None,
            }
        })
        .collect()
}

fn tar_summary(listing: &TarListing, routed: &Routed, outer: TarOuter) -> ArchiveSummaryDto {
    let integrity = outer.integrity_level();
    let method = match outer {
        TarOuter::Tar => "不压缩（仅打包）",
        TarOuter::Gz => "gzip",
        TarOuter::Xz => "XZ",
        TarOuter::Zst => "Zstandard",
        TarOuter::Bz2 => "bzip2",
    };
    ArchiveSummaryDto {
        format: routed.format_id.to_string(),
        format_label: routed.format_label.to_string(),
        format_mismatch: routed.format_mismatch,
        file_size: listing.file_size,
        entry_count: Some(listing.entries.len() as u64),
        total_uncompressed_bytes: Some(listing.total_uncompressed_bytes),
        encrypted: false,
        header_encrypted: false,
        requires_password_for_listing: false,
        encryption_label: "未加密（TAR 格式无内建加密）".to_string(),
        integrity_level: integrity.as_str().to_string(),
        integrity_label: integrity.label().to_string(),
        methods_summary: vec![method.to_string()],
        solid: None,
        format_specific: Some(FormatSpecificDto::Tar {
            outer: outer.outer_tag().to_string(),
            data_checksum_kind: outer.data_checksum_kind().to_string(),
        }),
    }
}

fn sevenz_entries(listing: &SevenZListing) -> Vec<ArchiveEntryDto> {
    listing
        .entries
        .iter()
        .map(|entry| {
            let (kind, kind_code) = match entry.kind {
                SevenZEntryKind::File => ("file", 1u8),
                SevenZEntryKind::Directory => ("directory", 2u8),
                SevenZEntryKind::Symlink | SevenZEntryKind::Special | SevenZEntryKind::AntiItem => {
                    ("other", 0u8)
                }
            };
            let (mode, mode_raw) = mode_from_unix(entry.unix_mode);
            ArchiveEntryDto {
                index: entry.index,
                path: entry.path.clone(),
                kind: kind.to_string(),
                kind_code,
                size: entry.size,
                mode,
                mode_raw,
                mtime_unix_ms: entry.mtime_unix_ms,
                has_content_hash: false,
                encrypted: entry.encrypted,
                method: None,
            }
        })
        .collect()
}

fn sevenz_summary(listing: &SevenZListing, routed: &Routed) -> ArchiveSummaryDto {
    let encryption_label = if listing.header_encrypted {
        "AES-256 加密（文件名已加密）"
    } else if listing.encrypted {
        "AES-256 加密（文件名未加密）"
    } else {
        "未加密"
    };
    let mut methods = listing.methods_summary.clone();
    if listing.slow_ppmd && !methods.iter().any(|m| m.contains("PPMd")) {
        methods.push("PPMd（解压较慢）".to_string());
    }
    let integrity = IntegrityLevel::Crc32PerEntry;
    ArchiveSummaryDto {
        format: routed.format_id.to_string(),
        format_label: routed.format_label.to_string(),
        format_mismatch: routed.format_mismatch,
        file_size: listing.file_size,
        entry_count: Some(listing.entries.len() as u64),
        total_uncompressed_bytes: Some(listing.total_uncompressed_bytes),
        encrypted: listing.encrypted,
        header_encrypted: listing.header_encrypted,
        requires_password_for_listing: listing.requires_password_for_listing,
        encryption_label: encryption_label.to_string(),
        integrity_level: integrity.as_str().to_string(),
        integrity_label: integrity.label().to_string(),
        methods_summary: methods,
        solid: Some(listing.solid),
        format_specific: Some(FormatSpecificDto::SevenZ {
            solid_blocks: if listing.solid { 1 } else { 0 },
            encrypted_header: listing.header_encrypted,
        }),
    }
}

fn rar_entries(listing: &RarListing) -> Vec<ArchiveEntryDto> {
    listing
        .entries
        .iter()
        .map(|entry| {
            let (kind, kind_code) = match entry.kind {
                RarEntryKind::File => ("file", 1u8),
                RarEntryKind::Directory => ("directory", 2u8),
                RarEntryKind::Link => ("other", 0u8),
            };
            let (mode, mode_raw) = mode_from_unix(None);
            ArchiveEntryDto {
                index: entry.index,
                path: entry.path.clone(),
                kind: kind.to_string(),
                kind_code,
                size: entry.size,
                mode,
                mode_raw,
                mtime_unix_ms: entry.mtime_unix_ms,
                has_content_hash: false,
                encrypted: entry.encrypted,
                method: entry.method.clone(),
            }
        })
        .collect()
}

fn rar_summary(listing: &RarListing, routed: &Routed) -> ArchiveSummaryDto {
    let encryption_label = if listing.header_encrypted {
        "RAR 加密（文件名已加密）"
    } else if listing.encrypted {
        "RAR 加密（仅内容加密）"
    } else {
        "未加密"
    };
    let integrity = IntegrityLevel::Crc32PerEntry;
    ArchiveSummaryDto {
        format: routed.format_id.to_string(),
        format_label: routed.format_label.to_string(),
        format_mismatch: routed.format_mismatch,
        file_size: listing.file_size,
        entry_count: Some(listing.entries.len() as u64),
        total_uncompressed_bytes: Some(listing.total_uncompressed_bytes),
        encrypted: listing.encrypted,
        header_encrypted: listing.header_encrypted,
        requires_password_for_listing: listing.requires_password_for_listing,
        encryption_label: encryption_label.to_string(),
        integrity_level: integrity.as_str().to_string(),
        integrity_label: integrity.label().to_string(),
        methods_summary: listing.methods_summary.clone(),
        solid: Some(listing.solid),
        format_specific: Some(FormatSpecificDto::Rar {
            version: listing.version.clone(),
            solid: listing.solid,
            encrypted_header: listing.header_encrypted,
            has_recovery_record: listing.has_recovery_record,
        }),
    }
}

fn pakt_entries(opened: &opakt_pakt::OpenedArchive) -> Vec<ArchiveEntryDto> {
    opened
        .entries
        .iter()
        .map(|entry| ArchiveEntryDto {
            index: entry.index,
            path: entry.path.clone(),
            kind: crate::kind_label(entry.kind).to_string(),
            kind_code: entry.kind,
            size: entry.size,
            mode: format!("{:04o}", entry.mode & 0o7777),
            mode_raw: entry.mode,
            mtime_unix_ms: crate::mtime_to_unix_ms(entry.mtime_ns),
            has_content_hash: entry.has_content_hash,
            encrypted: false,
            method: None,
        })
        .collect()
}

fn pakt_summary_from_header(
    header: ArchiveHeaderDto,
    routed: &Routed,
    requires_password_for_listing: bool,
) -> ArchiveSummaryDto {
    let encrypted = !header.plaintext;
    let integrity = if encrypted {
        IntegrityLevel::AeadAndMerkle
    } else {
        IntegrityLevel::MerkleIntegrity
    };
    let encryption_label = if encrypted {
        "Pakt 认证加密"
    } else {
        "未加密"
    };
    ArchiveSummaryDto {
        format: routed.format_id.to_string(),
        format_label: routed.format_label.to_string(),
        format_mismatch: routed.format_mismatch,
        file_size: header.file_size,
        entry_count: None,
        total_uncompressed_bytes: None,
        encrypted,
        header_encrypted: encrypted,
        requires_password_for_listing,
        encryption_label: encryption_label.to_string(),
        integrity_level: integrity.as_str().to_string(),
        integrity_label: integrity.label().to_string(),
        methods_summary: vec![header.suite_name.clone()],
        solid: Some(false),
        format_specific: Some(FormatSpecificDto::Pakt {
            header: Box::new(header),
            merkle_root_hex: None,
        }),
    }
}

// ---------------------------------------------------------------------------
// 进度映射
// ---------------------------------------------------------------------------

fn generic_event(operation_id: &str, kind: &str, update: ProgressUpdate) -> OperationEventDto {
    OperationEventDto {
        operation_id: operation_id.to_string(),
        kind: kind.to_string(),
        phase: Some(update.phase.to_string()),
        completed_bricks: 0,
        total_bricks: None,
        processed_bytes: update.processed_bytes,
        total_bytes: update.total_bytes,
    }
}

fn warning_dto(warning: &ArchiveWarning) -> ExtractWarningDto {
    ExtractWarningDto {
        path: warning.path.clone(),
        kind: warning.kind.to_string(),
        message: warning.message.to_string(),
    }
}

// ---------------------------------------------------------------------------
// OpaktService 多格式方法
// ---------------------------------------------------------------------------

impl OpaktService {
    fn resolve_selection_path(&self, selection_id: &str) -> Result<PathBuf, BridgeError> {
        if selection_id.is_empty() || selection_id.len() > 128 {
            return Err(BridgeError::invalid_request());
        }
        let state = self.state.lock().map_err(|_| BridgeError::internal())?;
        state
            .selections
            .get(selection_id)
            .map(|selection| selection.path.clone())
            .ok_or_else(BridgeError::selection_not_found)
    }

    /// 打开任意受支持格式的压缩包（魔数优先路由），返回通用摘要与分页条目首页。
    ///
    /// - 7z 开启文件名加密（或 Pakt 加密包）且未提供口令时返回
    ///   `requires_password = true`、空 `session_id` 与空页，不报错；
    /// - 加密 ZIP 无口令仍可列出目录（`requires_password = false`），
    ///   但 `summary.encrypted = true`，提取/校验时再要求口令。
    pub fn open_archive_session(
        &self,
        selection_id: &str,
        password: Option<String>,
    ) -> Result<OpenSessionDto, BridgeError> {
        let path = self.resolve_selection_path(selection_id)?;
        let routed = route_path(&path)?;
        let password = password.map(Zeroizing::new);
        let pw: Option<&str> = password.as_deref().map(|s| s.as_str());

        let (summary, entries, requires_password) = match routed.target {
            Target::Pakt => {
                let probe = opakt_pakt::probe_archive(&path).map_err(map_pakt_failure_any)?;
                let plaintext = probe.header.plaintext;
                let header = crate::header_dto(probe.header);
                if !plaintext && pw.is_none_or(str::is_empty) {
                    let summary = pakt_summary_from_header(header, &routed, true);
                    return Ok(OpenSessionDto {
                        session_id: String::new(),
                        summary,
                        requires_password: true,
                        page: EntryPageDto::empty(PAGE_DEFAULT_LIMIT),
                    });
                }
                let credential = opakt_pakt::Credential::from_password(pw);
                let opened =
                    opakt_pakt::open_archive(&path, credential).map_err(map_pakt_failure_any)?;
                let entries = pakt_entries(&opened);
                let entry_count = opened.entries.len() as u64;
                let total_uncompressed_bytes = opened
                    .entries
                    .iter()
                    .filter(|e| e.kind == 1)
                    .map(|e| e.size)
                    .sum::<u64>();
                let header = crate::header_dto(opened.header);
                let mut summary = pakt_summary_from_header(header, &routed, false);
                summary.entry_count = Some(entry_count);
                summary.total_uncompressed_bytes = Some(total_uncompressed_bytes);
                (summary, entries, false)
            }
            Target::Zip => {
                let listing = opakt_zip::open(&path).map_err(bridge_error_from_archive)?;
                let summary = zip_summary(&listing, &routed);
                let entries = zip_entries(&listing);
                (summary, entries, false)
            }
            Target::Tar(outer) => {
                let listing = opakt_tar::open(&path, outer).map_err(bridge_error_from_archive)?;
                let summary = tar_summary(&listing, &routed, outer);
                let entries = tar_entries(&listing);
                (summary, entries, false)
            }
            Target::SevenZ => match opakt_sevenz::open(&path, pw) {
                Ok(listing) => {
                    let summary = sevenz_summary(&listing, &routed);
                    let entries = sevenz_entries(&listing);
                    (summary, entries, false)
                }
                Err(err) if err.code == ArchiveErrorCode::PasswordRequired => {
                    let integrity = IntegrityLevel::Crc32PerEntry;
                    let summary = ArchiveSummaryDto {
                        format: routed.format_id.to_string(),
                        format_label: routed.format_label.to_string(),
                        format_mismatch: routed.format_mismatch,
                        file_size: routed.file_size,
                        entry_count: None,
                        total_uncompressed_bytes: None,
                        encrypted: true,
                        header_encrypted: true,
                        requires_password_for_listing: true,
                        encryption_label: "AES-256 加密（文件名已加密，需要口令查看目录）"
                            .to_string(),
                        integrity_level: integrity.as_str().to_string(),
                        integrity_label: integrity.label().to_string(),
                        methods_summary: Vec::new(),
                        solid: None,
                        format_specific: Some(FormatSpecificDto::SevenZ {
                            solid_blocks: 0,
                            encrypted_header: true,
                        }),
                    };
                    return Ok(OpenSessionDto {
                        session_id: String::new(),
                        summary,
                        requires_password: true,
                        page: EntryPageDto::empty(PAGE_DEFAULT_LIMIT),
                    });
                }
                Err(err) => return Err(bridge_error_from_archive(err)),
            },
            Target::Rar => match opakt_rar::open(&path, pw) {
                Ok(listing) => {
                    let summary = rar_summary(&listing, &routed);
                    let entries = rar_entries(&listing);
                    (summary, entries, false)
                }
                Err(err) if err.code == ArchiveErrorCode::PasswordRequired => {
                    let integrity = IntegrityLevel::Crc32PerEntry;
                    let summary = ArchiveSummaryDto {
                        format: routed.format_id.to_string(),
                        format_label: routed.format_label.to_string(),
                        format_mismatch: routed.format_mismatch,
                        file_size: routed.file_size,
                        entry_count: None,
                        total_uncompressed_bytes: None,
                        encrypted: true,
                        header_encrypted: true,
                        requires_password_for_listing: true,
                        encryption_label: "RAR 加密（文件名已加密，需要口令查看目录）".to_string(),
                        integrity_level: integrity.as_str().to_string(),
                        integrity_label: integrity.label().to_string(),
                        methods_summary: Vec::new(),
                        solid: None,
                        format_specific: Some(FormatSpecificDto::Rar {
                            version: String::new(),
                            solid: false,
                            encrypted_header: true,
                            has_recovery_record: false,
                        }),
                    };
                    return Ok(OpenSessionDto {
                        session_id: String::new(),
                        summary,
                        requires_password: true,
                        page: EntryPageDto::empty(PAGE_DEFAULT_LIMIT),
                    });
                }
                Err(err) => return Err(bridge_error_from_archive(err)),
            },
        };

        let page = slice_page(&entries, 0, PAGE_DEFAULT_LIMIT, "");
        let session_id = self.sessions.insert(Session {
            summary: summary.clone(),
            entries,
            requires_password,
            list_lock: Mutex::new(()),
        })?;
        Ok(OpenSessionDto {
            session_id,
            summary,
            requires_password,
            page,
        })
    }

    /// 分页 + 关键字过滤列出会话中的条目。`limit` 钳制在 1..=1000。
    pub fn list_entries_page(
        &self,
        session_id: &str,
        offset: usize,
        limit: usize,
        search_query: Option<String>,
    ) -> Result<EntryPageDto, BridgeError> {
        if session_id.is_empty() || session_id.len() > 64 {
            return Err(invalid_req("会话已过期或已关闭，请重新打开压缩包。"));
        }
        let Some(session) = self.sessions.get(session_id)? else {
            return Err(invalid_req("会话已过期或已关闭，请重新打开压缩包。"));
        };
        let _guard = session
            .list_lock
            .lock()
            .map_err(|_| BridgeError::internal())?;
        let limit = limit.clamp(1, PAGE_MAX_LIMIT);
        let query = search_query.unwrap_or_default();
        Ok(slice_page(&session.entries, offset, limit, query.trim()))
    }

    /// 主动关闭分页会话，释放后端条目缓存。
    pub fn close_archive_session(&self, session_id: &str) -> Result<bool, BridgeError> {
        if session_id.is_empty() || session_id.len() > 64 {
            return Ok(false);
        }
        self.sessions.remove(session_id)
    }

    /// （测试/诊断用）当前会话表中未过期的会话数量。
    pub fn open_session_count(&self) -> usize {
        match self.sessions.table.lock() {
            Ok(mut map) => {
                SessionRegistry::purge_locked(&mut map);
                map.len()
            }
            Err(_) => 0,
        }
    }

    /// 统一校验：返回完整性等级、条目数、是否使用密码、是否仅检查了中央目录结构。
    pub fn verify_archive_any_controlled<F>(
        &self,
        selection_id: &str,
        password: Option<String>,
        observer: F,
    ) -> Result<VerifyAnyDto, BridgeError>
    where
        F: Fn(OperationEventDto) + Send + Sync,
    {
        let path = self.resolve_selection_path(selection_id)?;
        let routed = route_path(&path)?;
        let password = password.map(Zeroizing::new);
        let pw: Option<&str> = password.as_deref().map(|s| s.as_str());

        match routed.target {
            Target::Pakt => {
                let probe = opakt_pakt::probe_archive(&path).map_err(map_pakt_failure_any)?;
                let plaintext = probe.header.plaintext;
                let dto = self.verify_archive_controlled(
                    selection_id,
                    password.as_deref().cloned(),
                    observer,
                )?;
                let integrity = if plaintext {
                    IntegrityLevel::MerkleIntegrity
                } else {
                    IntegrityLevel::AeadAndMerkle
                };
                let base = if plaintext {
                    "Merkle 哈希完整性保护"
                } else {
                    "已认证加密 / Merkle 完整性保护"
                };
                Ok(VerifyAnyDto {
                    operation_id: dto.operation_id,
                    format: routed.format_id.to_string(),
                    format_label: routed.format_label.to_string(),
                    entries_checked: dto.entries_verified,
                    integrity_level: integrity.as_str().to_string(),
                    integrity_label: base.to_string(),
                    password_used: !plaintext && pw.is_some_and(|p| !p.is_empty()),
                    central_directory_only: false,
                    processed_bytes: 0,
                    methods_summary: Vec::new(),
                    merkle_root_hex: Some(dto.merkle_root_hex),
                    execution: dto.execution,
                })
            }
            _ => {
                let (operation_id, cancel) = self.allocate_generic_operation()?;
                let _guard = ActiveOperationGuard {
                    state: &self.state,
                    operation_id: operation_id.clone(),
                };
                observer(OperationEventDto::started(operation_id.clone(), "verify"));
                let progress = |update: ProgressUpdate| {
                    observer(generic_event(&operation_id, "verify", update));
                };
                let outcome = match routed.target {
                    Target::Zip => opakt_zip::verify(&path, pw, &cancel, &progress),
                    Target::Tar(outer) => opakt_tar::verify(&path, outer, &cancel, &progress),
                    Target::SevenZ => opakt_sevenz::verify(&path, pw, &cancel, &progress),
                    Target::Rar => opakt_rar::verify(&path, pw, &cancel, &progress),
                    Target::Pakt => unreachable!(),
                }
                .map_err(bridge_error_from_archive)?;
                Ok(VerifyAnyDto {
                    operation_id,
                    format: routed.format_id.to_string(),
                    format_label: routed.format_label.to_string(),
                    entries_checked: outcome.entries_checked,
                    integrity_level: outcome.integrity_level.as_str().to_string(),
                    integrity_label: outcome.integrity_level.label().to_string(),
                    password_used: outcome.password_used,
                    central_directory_only: outcome.central_directory_only,
                    processed_bytes: outcome.processed_bytes,
                    methods_summary: outcome.methods_summary,
                    merkle_root_hex: None,
                    execution: None,
                })
            }
        }
    }

    /// 统一提取：全部条目（`members` 为空）或所选普通文件。
    ///
    /// `conflict`：`"fail_and_rollback"`（默认）| `"skip_existing"` | `"overwrite_with_backup"`。
    /// 默认策略下若目标已有同名成员，返回 `code = "target_conflicts"` 且
    /// `conflictRelPaths` 列出包内相对路径，前端据此弹出三选一。
    pub fn extract_archive_any_controlled<F>(
        &self,
        selection_id: &str,
        password: Option<String>,
        destination_id: &str,
        members: Vec<String>,
        conflict: &str,
        observer: F,
    ) -> Result<ExtractAnyDto, ExtractFailureDto>
    where
        F: Fn(OperationEventDto) + Send + Sync,
    {
        let conflict_mode = match conflict {
            "" | "fail_and_rollback" | "failAndRollback" => ConflictMode::FailAndRollback,
            "skip_existing" | "skipExisting" => ConflictMode::SkipExisting,
            "overwrite_with_backup" | "overwriteWithBackup" => ConflictMode::OverwriteWithBackup,
            _ => {
                return Err(ExtractFailureDto::empty(invalid_req(
                    "同名冲突处理方式无效，请选择跳过同名、覆盖并备份或取消提取。",
                )));
            }
        };
        if members.len() > 100_000 || members.iter().any(|m| m.is_empty() || m.len() > 4096) {
            return Err(ExtractFailureDto::empty(
                BridgeError::invalid_extract_request(),
            ));
        }
        let destination_path = match self.resolve_destination(destination_id) {
            Ok(path) => path,
            Err(error) => return Err(ExtractFailureDto::empty(error)),
        };
        let archive_path = match self.resolve_selection_path(selection_id) {
            Ok(path) => path,
            Err(error) => return Err(ExtractFailureDto::empty(error)),
        };
        let routed = match route_path(&archive_path) {
            Ok(routed) => routed,
            Err(error) => return Err(ExtractFailureDto::empty(error)),
        };
        let mode = if members.is_empty() {
            "full"
        } else {
            "selected"
        };

        match routed.target {
            Target::Pakt => {
                if conflict_mode != ConflictMode::FailAndRollback {
                    return Err(ExtractFailureDto::empty(invalid_req(
                        "Pakt 压缩包提取不会覆盖已有文件，不支持跳过/覆盖冲突策略。",
                    )));
                }
                let dto = self
                    .extract_archive_controlled(
                        selection_id,
                        password,
                        destination_id,
                        members,
                        observer,
                    )
                    .map_err(|failure| ExtractFailureDto {
                        error: failure.error,
                        report: failure.report,
                    })?;
                let processed_bytes: u64 = dto.report.extracted.iter().map(|e| e.bytes).sum();
                Ok(ExtractAnyDto {
                    operation_id: dto.operation_id,
                    format: routed.format_id.to_string(),
                    mode: dto.mode,
                    requested_member_count: dto.requested_member_count,
                    report: dto.report,
                    skipped_existing: Vec::new(),
                    replaced_with_backup: 0,
                    processed_bytes,
                    execution: dto.execution,
                })
            }
            _ => {
                let (operation_id, cancel) = match self.allocate_generic_operation() {
                    Ok(pair) => pair,
                    Err(error) => return Err(ExtractFailureDto::empty(error)),
                };
                let _guard = ActiveOperationGuard {
                    state: &self.state,
                    operation_id: operation_id.clone(),
                };
                observer(OperationEventDto::started(operation_id.clone(), "extract"));
                let progress = |update: ProgressUpdate| {
                    observer(generic_event(&operation_id, "extract", update));
                };
                let password = password.map(Zeroizing::new);
                let pw: Option<&str> = password.as_deref().map(|s| s.as_str());
                let policy = SafePolicy::default();
                let result = match routed.target {
                    Target::Zip => opakt_zip::extract(
                        &archive_path,
                        &destination_path,
                        pw,
                        &members,
                        conflict_mode,
                        &cancel,
                        &policy,
                        &progress,
                    ),
                    Target::Tar(outer) => opakt_tar::extract(
                        &archive_path,
                        &destination_path,
                        outer,
                        &members,
                        conflict_mode,
                        &cancel,
                        &policy,
                        &progress,
                    ),
                    Target::SevenZ => opakt_sevenz::extract(
                        &archive_path,
                        &destination_path,
                        pw,
                        &members,
                        conflict_mode,
                        &cancel,
                        &policy,
                        &progress,
                    ),
                    Target::Rar => opakt_rar::extract(
                        &archive_path,
                        &destination_path,
                        pw,
                        &members,
                        conflict_mode,
                        &cancel,
                        &policy,
                        &progress,
                    ),
                    Target::Pakt => unreachable!(),
                };
                match result {
                    Ok(outcome) => Ok(ExtractAnyDto {
                        operation_id,
                        format: routed.format_id.to_string(),
                        mode: mode.to_string(),
                        requested_member_count: members.len(),
                        report: ExtractReportDto {
                            extracted: outcome
                                .extracted
                                .iter()
                                .map(|item| ExtractedEntryDto {
                                    path: item.path.clone(),
                                    kind: item.kind.to_string(),
                                    bytes: item.bytes,
                                })
                                .collect(),
                            warnings: outcome.warnings.iter().map(warning_dto).collect(),
                        },
                        skipped_existing: outcome.skipped_existing,
                        replaced_with_backup: outcome.replaced_with_backup,
                        processed_bytes: outcome.processed_bytes,
                        execution: None,
                    }),
                    Err(err) => Err(ExtractFailureDto {
                        error: bridge_error_from_archive(err),
                        report: Box::default(),
                    }),
                }
            }
        }
    }

    /// 统一新建压缩包：`spec` 已在 [`parse_create_spec`] 中做过键集合白名单校验。
    pub fn create_archive_controlled<F>(
        &self,
        source_ids: &[String],
        output_id: &str,
        spec: &CreateArchiveSpecDto,
        observer: F,
    ) -> Result<CreateArchiveDto, BridgeError>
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

        if let CreateArchiveSpecDto::Pakt {
            codec,
            compete,
            fec,
            dict_auto,
            password,
            xz_profile,
            concurrency,
            threads,
        } = spec
        {
            let options = PackOptionsDto {
                codec: codec.clone(),
                compete: *compete,
                fec: fec.clone(),
                dict_auto: *dict_auto,
                xz_profile: xz_profile.clone(),
                concurrency: concurrency.clone(),
                threads: *threads,
            };
            let encrypt = password.as_deref().is_some_and(|p| !p.is_empty());
            let packed = self.pack_archive_controlled(
                source_ids,
                output_id,
                encrypt,
                password.clone(),
                &options,
                observer,
            )?;
            let integrity = if packed.plaintext {
                IntegrityLevel::MerkleIntegrity
            } else {
                IntegrityLevel::AeadAndMerkle
            };
            return Ok(CreateArchiveDto {
                operation_id: packed.operation_id,
                selection_id: packed.selection_id,
                output_name: packed.output_name,
                output_bytes: packed.archive_bytes,
                logical_input_bytes: packed.logical_input_bytes,
                entry_count: packed.entry_count,
                skipped_items: Vec::new(),
                format: crate::FORMAT_ID_PAKT.to_string(),
                format_label: "Pakt".to_string(),
                codec_label: packed.codec_label,
                plaintext: packed.plaintext,
                integrity_label: integrity.label().to_string(),
                pakt_stats: Some(PaktPackStatsDto {
                    data_bricks: packed.data_bricks,
                    total_bricks: packed.total_bricks,
                    dictionary_bytes: packed.dictionary_bytes,
                    dict_auto_fallback: packed.dict_auto_fallback,
                    merkle_root_hex: packed.merkle_root_hex,
                }),
                execution: packed.execution,
            });
        }

        // 解析目标格式与适配器参数（写第一个字节前完成全部校验）。
        let format_id: &'static str = match spec {
            CreateArchiveSpecDto::Pakt { .. } => unreachable!(),
            CreateArchiveSpecDto::Zip { .. } => opakt_zip::FORMAT_ID,
            CreateArchiveSpecDto::SevenZ { .. } => opakt_sevenz::FORMAT_ID,
            CreateArchiveSpecDto::Tar { outer, .. } => parse_tar_outer(outer)?.format_id(),
        };

        let (sources, out_path) = {
            let state = self.state.lock().map_err(|_| BridgeError::internal())?;
            let mut sources: Vec<PackSource> = Vec::with_capacity(source_ids.len());
            for sid in source_ids {
                if sid.is_empty() || sid.len() > 128 {
                    return Err(BridgeError::invalid_pack_request("源文件标识无效。"));
                }
                let source = state.pack_sources.get(sid).cloned().ok_or_else(|| {
                    BridgeError::invalid_pack_request("某项源文件选择已失效，请移除后重新添加。")
                })?;
                sources.push(source);
            }
            let out_path = state
                .pack_outputs
                .get(output_id)
                .cloned()
                .ok_or_else(BridgeError::invalid_pack_output)?;
            (sources, out_path)
        };

        let (operation_id, cancel) = self.allocate_generic_operation()?;
        let _guard = ActiveOperationGuard {
            state: &self.state,
            operation_id: operation_id.clone(),
        };
        observer(OperationEventDto::started(operation_id.clone(), "pack"));
        let progress = |update: ProgressUpdate| {
            observer(generic_event(&operation_id, "pack", update));
        };

        let source_pairs: Vec<(PathBuf, String)> = sources
            .iter()
            .map(|s| (s.path.clone(), s.display_name.clone()))
            .collect();

        let (
            output_bytes,
            logical_input_bytes,
            entry_count,
            skipped,
            codec_label,
            plaintext,
            integrity,
        ) = match spec {
            CreateArchiveSpecDto::Zip {
                method,
                level,
                password,
                password_encoding_hint,
            } => {
                let method = match method.to_ascii_lowercase().as_str() {
                    "deflate" => ZipCreateMethod::Deflate,
                    "store" => ZipCreateMethod::Store,
                    other => {
                        return Err(invalid_req(format!(
                                "ZIP 压缩方式无效「{other}」（支持 deflate、store）；新建加密 ZIP 固定为 AES-256。"
                            )));
                    }
                };
                let password_encoding = match password_encoding_hint.as_deref() {
                    None | Some("utf8") | Some("UTF-8") | Some("Utf8") => PasswordEncoding::Utf8,
                    Some("gbk") | Some("GBK") | Some("Gbk") => PasswordEncoding::Gbk,
                    Some(_) => {
                        return Err(invalid_req("ZIP 密码编码提示无效（支持 utf8 或 gbk）。"));
                    }
                };
                let password = password.clone().map(Zeroizing::new);
                let create_spec = opakt_zip::ZipCreateSpec {
                    method,
                    level: *level,
                    password: password.as_ref().map(|p| (**p).clone()),
                    password_encoding,
                };
                let encrypted = create_spec.password.is_some();
                let outcome =
                    opakt_zip::create(&out_path, &source_pairs, &create_spec, &cancel, &progress)
                        .map_err(map_create_error)?;
                let integrity = if encrypted {
                    IntegrityLevel::AesStreamMac
                } else {
                    IntegrityLevel::Crc32PerEntry
                };
                (
                    outcome.output_bytes,
                    outcome.logical_input_bytes,
                    outcome.entry_count,
                    outcome.skipped_items,
                    outcome.codec_label,
                    outcome.plaintext,
                    integrity,
                )
            }
            CreateArchiveSpecDto::SevenZ {
                method,
                level,
                solid,
                dictionary_mib,
                password,
                encrypt_filenames,
            } => {
                let method = match method.to_ascii_lowercase().as_str() {
                    "lzma2" => SevenZCreateMethod::Lzma2,
                    "lzma" => SevenZCreateMethod::Lzma,
                    "bzip2" => SevenZCreateMethod::Bzip2,
                    "deflate" => SevenZCreateMethod::Deflate,
                    "copy" => SevenZCreateMethod::Copy,
                    "ppmd" => {
                        return Err(invalid_req(
                                "7z 新建不支持 PPMd（PPMd 仅支持读取旧包，解压较慢）；请选择 LZMA2、Copy、LZMA、BZip2 或 Deflate。",
                            ));
                    }
                    other => {
                        return Err(invalid_req(format!(
                                "7z 压缩方式无效「{other}」（支持 lzma2、copy、lzma、bzip2、deflate）。"
                            )));
                    }
                };
                let dict_size = match dictionary_mib {
                    None => None,
                    Some(mib) => {
                        let bytes = mib.checked_mul(1024 * 1024).ok_or_else(|| {
                            invalid_req("7z 字典大小无效（支持 1/4/8/16/32/64 MiB）。")
                        })?;
                        Some(bytes)
                    }
                };
                let password = password.clone().map(Zeroizing::new);
                let encrypt_header = password.is_some() && *encrypt_filenames;
                let create_spec = SevenZCreateSpec {
                    method,
                    level: *level,
                    dict_size,
                    password: password.as_ref().map(|p| (**p).clone()),
                    encrypt_header,
                    solid: *solid,
                };
                create_spec.validate().map_err(map_create_error)?;
                let outcome = opakt_sevenz::create(
                    &out_path,
                    &source_pairs,
                    &create_spec,
                    &cancel,
                    &progress,
                )
                .map_err(map_create_error)?;
                (
                    outcome.output_bytes,
                    outcome.logical_input_bytes,
                    outcome.entry_count,
                    outcome.skipped_items,
                    outcome.codec_label,
                    outcome.plaintext,
                    IntegrityLevel::Crc32PerEntry,
                )
            }
            CreateArchiveSpecDto::Tar { outer, level } => {
                let outer = parse_tar_outer(outer)?;
                let create_spec = opakt_tar::TarCreateSpec { level: *level };
                let outcome = opakt_tar::create(
                    &out_path,
                    &source_pairs,
                    outer,
                    &create_spec,
                    &cancel,
                    &progress,
                )
                .map_err(map_create_error)?;
                (
                    outcome.output_bytes,
                    outcome.logical_input_bytes,
                    outcome.entry_count,
                    outcome.skipped_items,
                    outcome.codec_label,
                    outcome.plaintext,
                    outer.integrity_level(),
                )
            }
            CreateArchiveSpecDto::Pakt { .. } => unreachable!(),
        };

        let output_name = out_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("archive")
            .to_string();
        let selection_id = self
            .register_selection(out_path.clone())
            .ok()
            .map(|s| s.selection_id);
        Ok(CreateArchiveDto {
            operation_id,
            selection_id,
            output_name,
            output_bytes,
            logical_input_bytes,
            entry_count,
            skipped_items: skipped.iter().map(warning_dto).collect(),
            format: format_id.to_string(),
            format_label: format_label_for(format_id).to_string(),
            codec_label,
            plaintext,
            integrity_label: integrity.label().to_string(),
            pakt_stats: None,
            execution: None,
        })
    }

    fn allocate_generic_operation(&self) -> Result<(String, Arc<AtomicBool>), BridgeError> {
        let operation_id = {
            let mut state = self.state.lock().map_err(|_| BridgeError::internal())?;
            allocate_op_id_in_state(&mut state)?
        };
        let flag = self.register_cancel_flag(&operation_id)?;
        Ok((operation_id, flag))
    }
}

fn parse_tar_outer(outer: &str) -> Result<TarOuter, BridgeError> {
    match outer.to_ascii_lowercase().as_str() {
        "none" => Ok(TarOuter::Tar),
        "gz" => Ok(TarOuter::Gz),
        "xz" => Ok(TarOuter::Xz),
        "zst" => Ok(TarOuter::Zst),
        "bz2" => Ok(TarOuter::Bz2),
        other => Err(invalid_req(format!(
            "TAR 外层压缩方式无效「{other}」（支持 none、gz、xz、zst、bz2）。"
        ))),
    }
}

fn map_create_error(err: ArchiveError) -> BridgeError {
    let mut mapped = bridge_error_from_archive(err);
    if mapped.code == ERR_CANCELLED {
        mapped.message = "打包已取消，未生成压缩包文件，临时文件已清理。".to_string();
    }
    mapped
}

fn slice_page(
    entries: &[ArchiveEntryDto],
    offset: usize,
    limit: usize,
    query: &str,
) -> EntryPageDto {
    let filtered: Vec<&ArchiveEntryDto> = if query.is_empty() {
        entries.iter().collect()
    } else {
        let needle = query.to_lowercase();
        entries
            .iter()
            .filter(|entry| entry.path.to_lowercase().contains(&needle))
            .collect()
    };
    let total_filtered = filtered.len();
    let page_entries: Vec<ArchiveEntryDto> = if offset >= total_filtered {
        Vec::new()
    } else {
        let end = offset.saturating_add(limit).min(total_filtered);
        filtered[offset..end].iter().map(|e| (*e).clone()).collect()
    };
    EntryPageDto {
        entries: page_entries,
        total_filtered,
        offset,
        limit,
        has_more: offset.saturating_add(limit) < total_filtered,
    }
}

/// 契约用：确认桥接层与核心层的规范格式 ID 列表完全一致。
pub fn format_ids_match_core() -> bool {
    crate::FORMAT_IDS == CORE_FORMAT_IDS
}

/// 契约用：给定格式 ID 的能力矩阵（不存在返回 None）。
pub fn capability_matrix_dto(format_id: &str) -> Option<FormatCapabilityMatrixDto> {
    capability_for(format_id).map(FormatCapabilityMatrixDto::from)
}

/// 契约用：TAR 家族判定。
pub fn is_tar_family_id(format_id: &str) -> bool {
    is_tar_family(format_id)
}

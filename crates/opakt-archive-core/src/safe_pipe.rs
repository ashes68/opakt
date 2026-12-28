//! 格式无关安全解压管道原型（阶段 0 Spike）
//! 设计原则：
//! - 不信任归档头部声明的大小做内存预分配（固定 64 KiB 流缓冲）；
//! - 纯字符串级路径清洗（同时切 '/' 与 '\'，拒绝盘符/UNC/ADS 冒号/父目录/保留设备名/末尾点空格/控制字符）；
//! - 全包预检：大小写碰撞、文件与目录树冲突、数量与声明大小上限，发现问题整包拒绝（fail-fast）；
//! - 特殊条目（symlink / 设备节点 / fifo / 7z anti-item）默认跳过并计数，绝不创建或跟随；
//! - 目标根 canonicalize 后使用；每次写条目前逐级检查祖先无 reparse point / junction；
//! - 每条目写同目录 .opakt-part 临时文件（create_new 原子排他创建），读到 EOF + CRC 通过 + 配额未超后，
//!   调内核级「不覆盖重命名」（Win32 MoveFileExW flags=0 / Linux renameat2 RENAME_NOREPLACE）提交；
//! - RAII TempFileGuard 保证取消、错误、提前返回或 panic 时临时文件一定被清理；
//! - 绝不覆盖任何已存在的用户文件。

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;

const COPY_BUF_SIZE: usize = 64 * 1024;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct SafePolicy {
    pub max_total_bytes: u64,
    pub max_entry_bytes: u64,
    pub max_entries: usize,
    pub max_path_utf8_bytes: usize,
    pub max_component_utf16_units: usize,
    pub max_components: usize,
    pub min_free_disk_bytes: u64,
    pub free_disk_check_interval_bytes: u64,
}

impl Default for SafePolicy {
    fn default() -> Self {
        Self {
            max_total_bytes: 32 * 1024 * 1024 * 1024,
            max_entry_bytes: 16 * 1024 * 1024 * 1024,
            max_entries: 100_000,
            max_path_utf8_bytes: 1024,
            max_component_utf16_units: 255,
            max_components: 64,
            min_free_disk_bytes: 256 * 1024 * 1024,
            free_disk_check_interval_bytes: 64 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathRejectReason {
    Empty,
    AbsoluteOrUnc,
    ParentComponent,
    EmptyInnerComponent,
    AdOrDriveColon,
    TrailingDotOrSpace,
    ReservedDeviceName,
    WindowsInvalidChar,
    ControlOrNulChar,
    TooManyComponents,
    PathTooLong,
    ComponentTooLong,
    InvalidReplacementChar,
}

impl fmt::Display for PathRejectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::Empty => "路径为空或只剩分隔符",
            Self::AbsoluteOrUnc => "绝对路径、盘符路径或 UNC 路径",
            Self::ParentComponent => "包含父目录引用 '..'（路径穿越）",
            Self::EmptyInnerComponent => "包含重复分隔符产生空组件",
            Self::AdOrDriveColon => "包含冒号（NTFS 备用数据流 ADS 或盘符前缀风险）",
            Self::TrailingDotOrSpace => "组件以点或空格结尾（Windows 规范化绕过风险）",
            Self::ReservedDeviceName => "命中 Windows 保留设备名（CON/NUL/COMx/LPTx 等）",
            Self::WindowsInvalidChar => "包含 Windows 非法文件名字符（< > \" | ? *）",
            Self::ControlOrNulChar => "包含 NUL 字节或控制字符（截断/日志与终端转义注入风险）",
            Self::TooManyComponents => "目录嵌套层级过深",
            Self::PathTooLong => "相对路径总长度超过安全上限",
            Self::ComponentTooLong => "单个路径组件超过 255 UTF-16 码元",
            Self::InvalidReplacementChar => "包含 U+FFFD（文件名编码解码失败残留字符）",
        };
        f.write_str(msg)
    }
}

fn is_reserved_windows_component(comp: &str) -> bool {
    // 映射 Unicode 上标数字：COM¹ / LPT² 在 Windows 上同样被识别为设备名
    let normalized: String = comp
        .chars()
        .map(|c| match c {
            '\u{00B9}' => '1',
            '\u{00B2}' => '2',
            '\u{00B3}' => '3',
            other => other,
        })
        .collect();
    let base = normalized.split('.').next().unwrap_or("");
    if base.eq_ignore_ascii_case("CONIN$") || base.eq_ignore_ascii_case("CONOUT$") {
        return true;
    }
    let up = base.to_ascii_uppercase();
    matches!(up.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (up.len() == 4
            && (up.starts_with("COM") || up.starts_with("LPT"))
            && matches!(up.as_bytes()[3], b'1'..=b'9'))
}

/// 纯字符串级清洗（不先转 PathBuf，避免 Windows PathBuf push 对 `C:foo` / `/abs` 的特殊替换语义）。
pub fn sanitize_member_name(
    raw: &str,
    policy: &SafePolicy,
) -> Result<(Vec<String>, bool), PathRejectReason> {
    if raw.contains('\0') || raw.contains('\u{FFFD}') {
        return if raw.contains('\0') {
            Err(PathRejectReason::ControlOrNulChar)
        } else {
            Err(PathRejectReason::InvalidReplacementChar)
        };
    }
    for ch in raw.chars() {
        if (ch < '\u{20}') || ch == '\u{7F}' {
            return Err(PathRejectReason::ControlOrNulChar);
        }
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(PathRejectReason::AbsoluteOrUnc);
    }
    if raw.len() > policy.max_path_utf8_bytes {
        return Err(PathRejectReason::PathTooLong);
    }

    let is_dir = raw.ends_with('/') || raw.ends_with('\\');
    let mut comps: Vec<String> = Vec::new();
    for comp in raw.split(['/', '\\']) {
        if comp.is_empty() {
            // 末尾分隔符（目录标记）忽略；开头已在上面拦截；中间双分隔符拒绝
            continue;
        }
        if comp == "." {
            continue; // tar 常见 "./foo" 前缀，安全消除
        }
        if comp == ".." {
            return Err(PathRejectReason::ParentComponent);
        }
        if comp.len() >= 2 && comp.as_bytes()[1] == b':' && comp.as_bytes()[0].is_ascii_alphabetic()
        {
            return Err(PathRejectReason::AbsoluteOrUnc);
        }
        if comp.contains(':') {
            return Err(PathRejectReason::AdOrDriveColon);
        }
        if comp.ends_with('.') || comp.ends_with(' ') {
            return Err(PathRejectReason::TrailingDotOrSpace);
        }
        if is_reserved_windows_component(comp) {
            return Err(PathRejectReason::ReservedDeviceName);
        }
        if comp
            .chars()
            .any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
        {
            return Err(PathRejectReason::WindowsInvalidChar);
        }
        if comp.encode_utf16().count() > policy.max_component_utf16_units {
            return Err(PathRejectReason::ComponentTooLong);
        }
        comps.push(comp.to_string());
        if comps.len() > policy.max_components {
            return Err(PathRejectReason::TooManyComponents);
        }
    }

    if comps.is_empty() {
        return Err(PathRejectReason::Empty);
    }
    // 注意：raw.split 遇到 "a//b" 会产生中间空串。上面用 continue 忽略了所有空串，需严格区分「末尾目录斜杠」与「中间空组件」。
    let trimmed_end = raw.trim_end_matches(['/', '\\']);
    if trimmed_end.split(['/', '\\']).any(|c| c.is_empty()) {
        // 此时只剩开头分隔符（已拒）或中间连续分隔符
        return Err(PathRejectReason::EmptyInnerComponent);
    }
    Ok((comps, is_dir))
}

#[derive(Debug, Clone)]
pub struct RawEntryMeta {
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    pub symlink: bool,
    pub special_file: bool,
    pub anti_item: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedKind {
    File,
    Dir,
    SkipSymlink,
    SkipSpecial,
    SkipAntiItem,
}

#[derive(Debug, Clone)]
pub struct PlannedEntry {
    pub original_name: String,
    pub components: Vec<String>,
    pub size: u64,
    pub kind: PlannedKind,
}

#[derive(Debug)]
pub enum PreflightError {
    TooManyEntries {
        max: usize,
        actual: usize,
    },
    TotalSizeLimitExceeded {
        max: u64,
        declared: u64,
    },
    EntrySizeLimitExceeded {
        name: String,
        max: u64,
        declared: u64,
    },
    UnsafePath {
        name: String,
        reason: PathRejectReason,
    },
    NameCollision {
        a: String,
        b: String,
    },
    FileDirectoryConflict {
        file_path: String,
        conflicting_path: String,
    },
    DestinationInvalid(String),
}

impl fmt::Display for PreflightError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyEntries { max, actual } => write!(f, "条目数 {actual} 超过上限 {max}"),
            Self::TotalSizeLimitExceeded { max, declared } => {
                write!(f, "声明总解压大小 {declared} 超过上限 {max}")
            }
            Self::EntrySizeLimitExceeded {
                name,
                max,
                declared,
            } => {
                write!(f, "条目 '{name}' 声明大小 {declared} 超过单文件上限 {max}")
            }
            Self::UnsafePath { name, reason } => write!(f, "不安全路径 '{name}'：{reason}"),
            Self::NameCollision { a, b } => write!(f, "路径重名/大小写冲突：'{a}' 与 '{b}'"),
            Self::FileDirectoryConflict {
                file_path,
                conflicting_path,
            } => write!(
                f,
                "文件与目录路径冲突：文件 '{file_path}' 是 '{conflicting_path}' 的祖先路径"
            ),
            Self::DestinationInvalid(msg) => write!(f, "目标目录无效：{msg}"),
        }
    }
}

fn key_of(comps: &[String]) -> String {
    let lower: Vec<String> = comps.iter().map(|s| s.to_lowercase()).collect();
    lower.join("\0")
}

/// 增量安全预检器：支持 TAR 等单向不可 Seek 流的逐条预检。
/// `preflight_plan`（可 Seek 格式两阶段预检）内部同样直接调用它，保证规则 100% 同源。
pub struct IncrementalPreflight {
    canon: PathBuf,
    policy: SafePolicy,
    count: usize,
    total_declared: u64,
    explicit_dirs: BTreeMap<String, String>,
    implicit_dirs: BTreeMap<String, String>,
    files_map: BTreeMap<String, String>,
    planned: Vec<PlannedEntry>,
}

impl IncrementalPreflight {
    pub fn new(dest_dir: &Path, policy: &SafePolicy) -> Result<Self, PreflightError> {
        let canon = fs::canonicalize(dest_dir)
            .map_err(|e| PreflightError::DestinationInvalid(e.to_string()))?;
        if !canon.is_dir() {
            return Err(PreflightError::DestinationInvalid(
                "目标路径不是目录".into(),
            ));
        }
        Ok(Self {
            canon,
            policy: policy.clone(),
            count: 0,
            total_declared: 0,
            explicit_dirs: BTreeMap::new(),
            implicit_dirs: BTreeMap::new(),
            files_map: BTreeMap::new(),
            planned: Vec::new(),
        })
    }

    pub fn planned(&self) -> &[PlannedEntry] {
        &self.planned
    }

    /// 检查单条元数据并登记到预检状态；返回该条目在 `planned()` 中的索引。
    /// 与顺序无关地拦截：路径穿越、绝对路径、ADS、盘符、非法字符、设备保留名、超长组件/路径/深度、
    /// 同名大小写冲突、文件/目录双向冲突、已存在祖先 reparse point、条目数与声明总字节配额。
    pub fn check_one(&mut self, e: &RawEntryMeta) -> Result<usize, PreflightError> {
        self.count += 1;
        if self.count > self.policy.max_entries {
            return Err(PreflightError::TooManyEntries {
                max: self.policy.max_entries,
                actual: self.count,
            });
        }

        let kind = if e.anti_item {
            PlannedKind::SkipAntiItem
        } else if e.symlink {
            PlannedKind::SkipSymlink
        } else if e.special_file {
            PlannedKind::SkipSpecial
        } else if e.is_dir {
            PlannedKind::Dir
        } else {
            PlannedKind::File
        };
        let is_skip = matches!(
            kind,
            PlannedKind::SkipSymlink | PlannedKind::SkipSpecial | PlannedKind::SkipAntiItem
        );
        let (components, trailing_dir) = match is_skip {
            true => match sanitize_member_name(&e.name, &self.policy) {
                Ok((c, _)) => (c, false),
                Err(_) => (Vec::new(), false),
            },
            false => sanitize_member_name(&e.name, &self.policy).map_err(|reason| {
                PreflightError::UnsafePath {
                    name: e.name.clone(),
                    reason,
                }
            })?,
        };
        let is_dir_kind = matches!(kind, PlannedKind::Dir) || trailing_dir;
        let final_kind = if matches!(kind, PlannedKind::File) && is_dir_kind {
            PlannedKind::Dir
        } else {
            kind
        };

        if matches!(final_kind, PlannedKind::File) {
            if e.size > self.policy.max_entry_bytes {
                return Err(PreflightError::EntrySizeLimitExceeded {
                    name: e.name.clone(),
                    max: self.policy.max_entry_bytes,
                    declared: e.size,
                });
            }
            self.total_declared = self.total_declared.checked_add(e.size).ok_or(
                PreflightError::TotalSizeLimitExceeded {
                    max: self.policy.max_total_bytes,
                    declared: u64::MAX,
                },
            )?;
            if self.total_declared > self.policy.max_total_bytes {
                return Err(PreflightError::TotalSizeLimitExceeded {
                    max: self.policy.max_total_bytes,
                    declared: self.total_declared,
                });
            }
        }

        if !components.is_empty()
            && !matches!(
                final_kind,
                PlannedKind::SkipSymlink | PlannedKind::SkipSpecial | PlannedKind::SkipAntiItem
            )
        {
            // 1) 目标已存在祖先 reparse point 预检
            let mut cur = self.canon.clone();
            let check_depth = if matches!(final_kind, PlannedKind::Dir) {
                components.len()
            } else {
                components.len().saturating_sub(1)
            };
            for comp in components.iter().take(check_depth) {
                cur.push(comp);
                match fs::symlink_metadata(&cur) {
                    Ok(md) => {
                        if metadata_is_reparse(&md) || !md.is_dir() {
                            return Err(PreflightError::DestinationInvalid(format!(
                                "目标目录下已存在的祖先 '{}' 是链接/Junction或普通文件，拒绝写入以防逃逸",
                                cur.display()
                            )));
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => break,
                    Err(err) => return Err(PreflightError::DestinationInvalid(err.to_string())),
                }
            }

            // 2) 登记隐式祖先目录
            for depth in 1..components.len() {
                self.implicit_dirs
                    .entry(key_of(&components[..depth]))
                    .or_insert_with(|| e.name.clone());
            }

            let k = key_of(&components);
            if matches!(final_kind, PlannedKind::File) {
                if let Some(dir_name) = self.explicit_dirs.get(&k) {
                    return Err(PreflightError::NameCollision {
                        a: e.name.clone(),
                        b: format!("{}（同名目录）", dir_name),
                    });
                }
                if let Some(child_name) = self.implicit_dirs.get(&k) {
                    return Err(PreflightError::FileDirectoryConflict {
                        file_path: e.name.clone(),
                        conflicting_path: child_name.clone(),
                    });
                }
                if let Some(prev) = self.files_map.get(&k) {
                    return Err(PreflightError::NameCollision {
                        a: prev.clone(),
                        b: e.name.clone(),
                    });
                }
            } else if matches!(final_kind, PlannedKind::Dir) {
                // 若同路径已是文件，冲突（兼容「同名文件 + 同名目录」双顺序）
                if let Some(file_name) = self.files_map.get(&k) {
                    if file_name != &e.name || true {
                        return Err(PreflightError::NameCollision {
                            a: e.name.clone(),
                            b: format!("{}（同名文件）", file_name),
                        });
                    }
                }
            }

            // 3) 祖先前缀是已登记文件的冲突（文件 a 在前，目录 a/ 或子路径 a/b 在后）
            for depth in 1..components.len() {
                let prefix_key = key_of(&components[..depth]);
                if let Some(existing_file) = self.files_map.get(&prefix_key) {
                    return Err(PreflightError::FileDirectoryConflict {
                        file_path: existing_file.clone(),
                        conflicting_path: e.name.clone(),
                    });
                }
            }

            if matches!(final_kind, PlannedKind::File) {
                self.files_map.insert(k, e.name.clone());
            } else if matches!(final_kind, PlannedKind::Dir) {
                self.explicit_dirs
                    .entry(k)
                    .or_insert_with(|| e.name.clone());
            }
        }

        self.planned.push(PlannedEntry {
            original_name: e.name.clone(),
            components,
            size: e.size,
            kind: final_kind,
        });
        Ok(self.planned.len() - 1)
    }
}

pub fn preflight_plan(
    entries: &[RawEntryMeta],
    dest_dir: &Path,
    policy: &SafePolicy,
) -> Result<(PathBuf, Vec<PlannedEntry>), PreflightError> {
    let mut inc = IncrementalPreflight::new(dest_dir, policy)?;
    for e in entries {
        inc.check_one(e)?;
    }
    Ok((inc.canon.clone(), inc.planned))
}

/// 强制排空底层解压流到 EOF，触发 gzip/xz/zstd/bzip2 尾部 CRC 与 footer 校验（防 TAR 结束块之后截断/篡改静默漏检）。
pub fn drain_to_eof(reader: &mut dyn Read) -> io::Result<u64> {
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return Ok(total),
            Ok(n) => total += n as u64,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

pub struct LiveBudget {
    pub written_bytes: u64,
    pub max_total_bytes: u64,
}

impl LiveBudget {
    pub fn new(max_total_bytes: u64) -> Self {
        Self {
            written_bytes: 0,
            max_total_bytes,
        }
    }
}

#[derive(Debug)]
pub enum ExtractError {
    Cancelled,
    UnsafeParentLink { path: String },
    AlreadyExists { path: String },
    DiskFullOrLowSpace { available: u64, min_required: u64 },
    QuotaExceeded { written: u64, limit: u64 },
    TruncatedEntry { expected: u64, actual: u64 },
    CrcMismatch { expected: u32, actual: u32 },
    Io(io::Error),
}

impl fmt::Display for ExtractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("操作已取消"),
            Self::UnsafeParentLink { path } => write!(
                f,
                "目标父路径不安全（符号链接/重解析点/非目录/非纯净组件），拒绝写入：{path}"
            ),
            Self::AlreadyExists { path } => write!(f, "目标文件已存在，按不覆盖原则跳过：{path}"),
            Self::DiskFullOrLowSpace {
                available,
                min_required,
            } => write!(
                f,
                "目标磁盘可用空间不足（可用 {available}，安全余量要求 {min_required}）"
            ),
            Self::QuotaExceeded { written, limit } => {
                write!(f, "解压字节 {written} 超过安全配额 {limit}")
            }
            Self::TruncatedEntry { expected, actual } => {
                write!(f, "条目实际字节数 {actual} 与声明 {expected} 不符")
            }
            Self::CrcMismatch { expected, actual } => {
                write!(
                    f,
                    "CRC32 校验失败（期望 {expected:08x}，实际 {actual:08x}）"
                )
            }
            Self::Io(e) => write!(f, "I/O 错误：{e}"),
        }
    }
}

impl From<io::Error> for ExtractError {
    fn from(e: io::Error) -> Self {
        if e.get_ref()
            .and_then(|r| r.downcast_ref::<CancelErrorMarker>())
            .is_some()
        {
            return Self::Cancelled;
        }
        ExtractError::Io(e)
    }
}

#[derive(Debug)]
pub struct CancelErrorMarker;
impl fmt::Display for CancelErrorMarker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("opakt operation cancelled by user")
    }
}
impl std::error::Error for CancelErrorMarker {}

pub fn cancel_io_error() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, CancelErrorMarker)
}

struct TempFileGuard {
    path: PathBuf,
    committed: bool,
}
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn metadata_is_reparse(md: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        (md.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 || md.file_type().is_symlink()
    }
    #[cfg(not(windows))]
    {
        md.file_type().is_symlink()
    }
}

fn validate_pure_components(components: &[String]) -> Result<(), ExtractError> {
    if components.is_empty() {
        return Err(ExtractError::UnsafeParentLink {
            path: "empty components".into(),
        });
    }
    for c in components {
        if c.is_empty()
            || c == "."
            || c == ".."
            || c.contains('/')
            || c.contains('\\')
            || (cfg!(windows) && c.contains(':'))
        {
            return Err(ExtractError::UnsafeParentLink {
                path: format!("组件非纯净单级名称（含斜杠/冒号/空串/相对点）：{:?}", c),
            });
        }
    }
    Ok(())
}

fn ensure_safe_dirs_and_target(
    dest_canon: &Path,
    components: &[String],
    create_dirs: bool,
) -> Result<PathBuf, ExtractError> {
    validate_pure_components(components)?;
    let mut cur = dest_canon.to_path_buf();
    for (idx, comp) in components.iter().enumerate() {
        let is_last = idx + 1 == components.len();
        cur.push(comp);
        match fs::symlink_metadata(&cur) {
            Ok(md) => {
                if is_last {
                    if metadata_is_reparse(&md) {
                        return Err(ExtractError::UnsafeParentLink {
                            path: cur.display().to_string(),
                        });
                    }
                    return Err(ExtractError::AlreadyExists {
                        path: cur.display().to_string(),
                    });
                }
                if !md.is_dir() || metadata_is_reparse(&md) {
                    return Err(ExtractError::UnsafeParentLink {
                        path: cur.display().to_string(),
                    });
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if is_last {
                    break;
                }
                if !create_dirs {
                    return Err(ExtractError::Io(e));
                }
                fs::create_dir(&cur)?;
                let md = fs::symlink_metadata(&cur)?;
                if metadata_is_reparse(&md) {
                    return Err(ExtractError::UnsafeParentLink {
                        path: cur.display().to_string(),
                    });
                }
            }
            Err(e) => return Err(ExtractError::Io(e)),
        }
    }
    Ok(cur)
}

#[cfg(windows)]
fn atomic_rename_no_replace(src: &Path, dst: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let mut src_w: Vec<u16> = src.as_os_str().encode_wide().collect();
    src_w.push(0);
    let mut dst_w: Vec<u16> = dst.as_os_str().encode_wide().collect();
    dst_w.push(0);
    // flags = 0：不带 MOVEFILE_REPLACE_EXISTING，目标存在时由内核原子返回失败
    let ok = unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), 0) };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(unix)]
fn atomic_rename_no_replace(src: &Path, dst: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_src =
        CString::new(src.as_os_str().as_bytes()).map_err(|_| io::Error::other("nul in path"))?;
    let c_dst =
        CString::new(dst.as_os_str().as_bytes()).map_err(|_| io::Error::other("nul in path"))?;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    unsafe {
        let ret = libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            c_src.as_ptr(),
            libc::AT_FDCWD,
            c_dst.as_ptr(),
            1u32, // RENAME_NOREPLACE
        );
        if ret == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        // macOS 不支持 renameat2 RENAME_NOREPLACE，用 renamex_np RENAME_EXCL (0x4)
        unsafe {
            let ret = libc::renamex_np(c_src.as_ptr(), c_dst.as_ptr(), 0x4);
            if ret == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
    }
}

pub fn available_disk_bytes(path: &Path) -> io::Result<u64> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        // 安全根卷提取：只传卷根（如 "C:\" 或 "\\server\share\"）给 GetDiskFreeSpaceExW。
        // 注意：不能把超长目录完整路径剥掉 \\?\ 后直接传，否则 >260 字符时必报 ERROR_PATH_NOT_FOUND(3)！
        let raw = path.to_string_lossy();
        let clean: String = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else {
            raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
        };
        let clean_root: String = if clean.as_bytes().get(1) == Some(&b':') && clean.len() >= 2 {
            format!("{}\\", &clean[..2])
        } else if clean.starts_with(r"\\") {
            // UNC \\server\share\ -> 截取到第 4 个反斜杠为止
            let positions: Vec<usize> = clean.match_indices('\\').map(|(i, _)| i).collect();
            if positions.len() >= 4 {
                clean[..positions[3] + 1].to_string()
            } else {
                clean.trim_end_matches('\\').to_string() + "\\"
            }
        } else {
            clean.trim_end_matches('\\').to_string() + "\\"
        };
        let mut w: Vec<u16> = clean_root.encode_utf16().collect();
        w.push(0);
        let mut avail: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                w.as_ptr(),
                &mut avail,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok != 0 {
            Ok(avail)
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(windows))]
    {
        let mut p = path.to_path_buf();
        while !p.exists() {
            if !p.pop() {
                break;
            }
        }
        // statvfs
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c = CString::new(p.as_os_str().as_bytes()).map_err(|_| io::Error::other("nul"))?;
        unsafe {
            let mut st: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(c.as_ptr(), &mut st) == 0 {
                Ok(st.f_bavail as u64 * st.f_frsize as u64)
            } else {
                Err(io::Error::last_os_error())
            }
        }
    }
}

/// 把单个文件条目流写入目标并原子提交（不覆盖）。
/// 调用方只负责把格式库解出的明文流交给本函数，本函数负责所有写盘安全、配额、取消、CRC 与原子提交。
#[allow(clippy::too_many_arguments)]
pub fn write_file_atomic<R: Read + ?Sized>(
    dest_canon: &Path,
    components: &[String],
    reader: &mut R,
    declared_size: u64,
    expected_crc32: Option<u32>,
    cancel: &AtomicBool,
    budget: &mut LiveBudget,
    policy: &SafePolicy,
) -> Result<u64, ExtractError> {
    write_file_impl(
        dest_canon,
        components,
        reader,
        declared_size,
        expected_crc32,
        cancel,
        budget,
        policy,
        true,
    )
    .map(|(_, n)| n)
}

#[allow(clippy::too_many_arguments)]
fn write_file_impl<R: Read + ?Sized>(
    dest_canon: &Path,
    components: &[String],
    reader: &mut R,
    declared_size: u64,
    expected_crc32: Option<u32>,
    cancel: &AtomicBool,
    budget: &mut LiveBudget,
    policy: &SafePolicy,
    do_sync_all: bool,
) -> Result<(PathBuf, u64), ExtractError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(ExtractError::Cancelled);
    }
    if declared_size > policy.max_entry_bytes {
        return Err(ExtractError::QuotaExceeded {
            written: declared_size,
            limit: policy.max_entry_bytes,
        });
    }
    let final_path = ensure_safe_dirs_and_target(dest_canon, components, true)?;
    if let Some(parent) = final_path.parent() {
        let avail = available_disk_bytes(parent)?;
        if avail
            < policy.min_free_disk_bytes.saturating_add(
                declared_size
                    .min(policy.max_entry_bytes)
                    .min(64 * 1024 * 1024),
            )
        {
            // 可用空间必须大于安全余量（声明大小参与预检但不作为分配依据，流式真写时按实际字节持续复查）
            return Err(ExtractError::DiskFullOrLowSpace {
                available: avail,
                min_required: policy.min_free_disk_bytes,
            });
        }
    }

    let parent_dir = final_path
        .parent()
        .ok_or_else(|| ExtractError::Io(io::Error::other("no parent")))?;
    let mut tmp_file: Option<File> = None;
    let mut tmp_path = PathBuf::new();
    for _ in 0..64 {
        let c = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64)
            .unwrap_or(0);
        tmp_path = parent_dir.join(format!(
            ".opakt-part-{:x}-{:x}-{:x}.tmp",
            std::process::id(),
            c,
            nanos
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
        {
            Ok(f) => {
                tmp_file = Some(f);
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(ExtractError::Io(e)),
        }
    }
    let mut file = tmp_file
        .ok_or_else(|| ExtractError::Io(io::Error::other("cannot create unique temp file")))?;
    let mut guard = TempFileGuard {
        path: tmp_path.clone(),
        committed: false,
    };

    let mut buf = vec![0u8; COPY_BUF_SIZE]; // 固定 64 KiB，与声明大小无关
    let mut hasher = crc32fast::Hasher::new();
    let mut entry_written: u64 = 0;
    let mut since_disk_check: u64 = 0;

    let copy_res: Result<(), ExtractError> = (|| {
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(ExtractError::Cancelled);
            }
            let n = match reader.read(&mut buf) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(ExtractError::Cancelled);
                    }
                    continue;
                }
                Err(e) => {
                    if e.get_ref()
                        .and_then(|r| r.downcast_ref::<CancelErrorMarker>())
                        .is_some()
                    {
                        return Err(ExtractError::Cancelled);
                    }
                    return Err(ExtractError::Io(e));
                }
            };
            if n == 0 {
                break;
            }
            entry_written = entry_written.saturating_add(n as u64);
            budget.written_bytes = budget.written_bytes.saturating_add(n as u64);
            if entry_written > policy.max_entry_bytes {
                return Err(ExtractError::QuotaExceeded {
                    written: entry_written,
                    limit: policy.max_entry_bytes,
                });
            }
            if budget.written_bytes > budget.max_total_bytes
                || budget.written_bytes > policy.max_total_bytes
            {
                return Err(ExtractError::QuotaExceeded {
                    written: budget.written_bytes,
                    limit: budget.max_total_bytes.min(policy.max_total_bytes),
                });
            }
            if entry_written > declared_size {
                return Err(ExtractError::QuotaExceeded {
                    written: entry_written,
                    limit: declared_size,
                });
            }
            if expected_crc32.is_some() {
                hasher.update(&buf[..n]);
            }
            file.write_all(&buf[..n])?;
            since_disk_check += n as u64;
            if since_disk_check >= policy.free_disk_check_interval_bytes {
                since_disk_check = 0;
                let avail = available_disk_bytes(parent_dir)?;
                if avail < policy.min_free_disk_bytes {
                    return Err(ExtractError::DiskFullOrLowSpace {
                        available: avail,
                        min_required: policy.min_free_disk_bytes,
                    });
                }
            }
        }
        if entry_written != declared_size {
            return Err(ExtractError::TruncatedEntry {
                expected: declared_size,
                actual: entry_written,
            });
        }
        if let Some(exp) = expected_crc32 {
            let actual = hasher.finalize();
            if actual != exp {
                return Err(ExtractError::CrcMismatch {
                    expected: exp,
                    actual,
                });
            }
        }
        Ok(())
    })();

    if let Err(e) = copy_res {
        drop(file);
        return Err(e); // guard Drop 删除临时文件
    }

    file.flush()?;
    if do_sync_all {
        // 仅直写最终目录时逐文件 sync_all；Staging 暂存写（write_staged_file）跳过该热点，实测性能差异见 hardening 测试
        file.sync_all()?;
    }
    drop(file);

    // 提交前再次校验目标路径未被替换为链接且仍不存在，再用内核级不覆盖重命名
    let final_checked = ensure_safe_dirs_and_target(dest_canon, components, false)?;
    if let Err(e) = atomic_rename_no_replace(&tmp_path, &final_checked) {
        if e.raw_os_error() == Some(80)
            || e.raw_os_error() == Some(183)
            || e.kind() == io::ErrorKind::AlreadyExists
        {
            return Err(ExtractError::AlreadyExists {
                path: final_checked.display().to_string(),
            });
        }
        return Err(ExtractError::Io(e));
    }
    guard.committed = true;
    Ok((final_checked, entry_written))
}

/// 唯一的 Staging 原子提交入口：所有格式适配器与事务层必须调用本函数，禁止自行裸写 rename/create_dir_all！
/// 内部强制执行：逐级 symlink_metadata 检查目标祖先非 reparse point/Junction 且非普通文件 -> 目标不存在 -> MoveFileExW(flags=0) 原子不覆盖提交。
pub fn commit_staged_file(
    staging_root: &Path,
    dest_canon: &Path,
    components: &[String],
) -> Result<PathBuf, ExtractError> {
    if components.is_empty() {
        return Err(ExtractError::UnsafeParentLink {
            path: "empty components".into(),
        });
    }
    let src = components
        .iter()
        .fold(staging_root.to_path_buf(), |mut acc, c| {
            acc.push(c);
            acc
        });
    // ensure_safe_dirs_and_target(..., true) 对中间缺失目录逐级 create_dir 并立即复查 reparse point，
    // 对最后目标若已存在立即返回 AlreadyExists（绝不覆盖）
    let final_checked = ensure_safe_dirs_and_target(dest_canon, components, true)?;
    atomic_rename_no_replace(&src, &final_checked).map_err(|e| {
        if e.raw_os_error() == Some(80)
            || e.raw_os_error() == Some(183)
            || e.kind() == std::io::ErrorKind::AlreadyExists
        {
            ExtractError::AlreadyExists {
                path: final_checked.display().to_string(),
            }
        } else {
            ExtractError::Io(e)
        }
    })?;
    Ok(final_checked)
}

// ==================== 阶段 0 加固轮（v1.1）：Staging RAII、长路径与三档原子批提交 ====================

/// 去掉 Windows `\\?\` verbatim 前缀用于错误消息展示（绝不把未经脱敏的完整路径发给前端）。
pub fn strip_verbatim_for_display(p: &Path) -> String {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    }
}

/// 确保路径为 Windows verbatim 绝对路径（支持 >260 字符长路径）。
/// 已存在路径用 `fs::canonicalize`（Windows std 原生返回 `\\?\` 前缀）；不存在路径基于父目录 canonicalize 拼接。
pub fn canonical_or_verbatim(path: &Path) -> io::Result<PathBuf> {
    if let Ok(c) = fs::canonicalize(path) {
        return Ok(c);
    }
    #[cfg(windows)]
    {
        let mut ancestor = path.to_path_buf();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        loop {
            if let Ok(c) = fs::canonicalize(&ancestor) {
                let mut out = c;
                for t in tail.iter().rev() {
                    out.push(t);
                }
                return Ok(out);
            }
            let name = ancestor
                .file_name()
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "no existing ancestor for path")
                })?
                .to_os_string();
            tail.push(name);
            if !ancestor.pop() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "no existing ancestor for path",
                ));
            }
        }
    }
    #[cfg(not(windows))]
    {
        let mut p = path.to_path_buf();
        if p.is_relative() {
            p = std::env::current_dir()?.join(p);
        }
        Ok(p)
    }
}

fn ensure_root_safe_dir(root: &Path) -> Result<(), ExtractError> {
    let md = fs::symlink_metadata(root).map_err(ExtractError::Io)?;
    if !md.is_dir() || metadata_is_reparse(&md) {
        return Err(ExtractError::UnsafeParentLink {
            path: strip_verbatim_for_display(root),
        });
    }
    Ok(())
}

/// 把单个文件条目流写入 Staging 暂存根（跳过逐文件 sync_all 热点；不直接触碰最终目标路径）。
/// 提交给最终目标时必须统一通过 `commit_staged_batch`。
#[allow(clippy::too_many_arguments)]
pub fn write_staged_file<R: Read + ?Sized>(
    staging_canon: &Path,
    components: &[String],
    reader: &mut R,
    declared_size: u64,
    expected_crc32: Option<u32>,
    cancel: &AtomicBool,
    budget: &mut LiveBudget,
    policy: &SafePolicy,
) -> Result<u64, ExtractError> {
    ensure_root_safe_dir(staging_canon)?;
    write_file_impl(
        staging_canon,
        components,
        reader,
        declared_size,
        expected_crc32,
        cancel,
        budget,
        policy,
        false,
    )
    .map(|(_, n)| n)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitPolicy {
    /// 任一目标已存在则整批拒绝回滚（最安全默认，返回详细冲突清单供上层提示）
    FailAndRollback,
    /// 同名已存在项跳过（保留用户原文件不动），其余新文件正常提交，结果记入 skipped_existing
    SkipExisting,
    /// 用户显式选择覆盖：先把目标旧文件原子移入 staging/.opakt-backup，再放入新文件；
    /// 若后续任何文件失败，自动删除已放新文件并把备份旧文件原样移回（绝不丢用户旧文件）
    OverwriteWithBackup,
}

#[derive(Debug, Clone)]
pub struct StagedFileItem {
    pub components: Vec<String>,
    /// 包内相对路径展示名（不含宿主绝对路径），用于冲突清单和报告
    pub display_name: String,
}

#[derive(Debug, Default)]
pub struct CommitSummary {
    pub committed: usize,
    pub skipped_existing: Vec<String>,
    pub replaced_with_backup: usize,
}

struct JournalEntry {
    target: PathBuf,
    backup: Option<PathBuf>,
    placed_new: bool,
}

/// RAII Staging 目录守卫：在目标目录 `dest_canon` 内（同卷！绝不放系统 %TEMP%）创建隐藏暂存目录。
/// Drop 自动清理：普通失败只清理暂存文件与本次创建的空目录；若存在未恢复备份（`.opakt-backup` 非空）则保留目录不删，避免销毁用户数据。
pub struct StagingArea {
    pub path: PathBuf,
    pub canon: PathBuf,
    dest_canon: PathBuf,
    armed: bool,
}

impl StagingArea {
    pub fn create(dest_dir: &Path) -> Result<Self, ExtractError> {
        let dest_canon = canonical_or_verbatim(dest_dir).map_err(ExtractError::Io)?;
        ensure_root_safe_dir(&dest_canon)?;
        for _ in 0..64 {
            let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos() as u64)
                .unwrap_or(0);
            let p = dest_canon.join(format!(
                ".opakt-staging-{:x}-{:x}-{:x}.tmp",
                std::process::id(),
                seq,
                nanos
            ));
            match fs::create_dir(&p) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(ExtractError::Io(e)),
            }
            #[cfg(windows)]
            {
                use std::os::windows::ffi::OsStrExt;
                const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
                let mut w: Vec<u16> = p.as_os_str().encode_wide().collect();
                w.push(0);
                unsafe {
                    windows_sys::Win32::Storage::FileSystem::SetFileAttributesW(
                        w.as_ptr(),
                        FILE_ATTRIBUTE_HIDDEN,
                    );
                }
            }
            let canon = canonical_or_verbatim(&p).map_err(ExtractError::Io)?;
            return Ok(Self {
                path: p,
                canon,
                dest_canon,
                armed: true,
            });
        }
        Err(ExtractError::Io(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "cannot allocate unique staging dir",
        )))
    }

    fn cleanup_if_safe(&self) {
        let backup_dir = self.path.join(".opakt-backup");
        // 若 backup 目录非空，说明存在未能自动恢复原位的用户旧文件，严禁整体删除 staging！
        if let Ok(rd) = fs::read_dir(&backup_dir) {
            let mut it = rd;
            if let Some(Ok(_)) = it.next() {
                return;
            }
        }
        if self.path.exists() {
            let _ = remove_tree_force_verbatim(&self.path);
        }
    }

    /// 显式收尾并清理自身暂存残留（已提交文件已移走；SkipExisting 留下的未提交暂存副本一并安全清理）。
    pub fn close(mut self) {
        self.cleanup_if_safe();
        self.armed = false;
    }

    pub fn dest_canon(&self) -> &Path {
        &self.dest_canon
    }
}

impl Drop for StagingArea {
    fn drop(&mut self) {
        if self.armed {
            self.cleanup_if_safe();
        }
    }
}

/// 原子不覆盖发布新建归档文件（同卷 rename 不覆盖；创建归档临时 `.tmp` 成功后调用）。
/// 已存在时返回 `AlreadyExists` 错误（上层映射为 `pack_exists_error`），绝不覆盖用户文件。
pub fn publish_file_no_replace(tmp: &Path, target: &Path) -> io::Result<()> {
    atomic_rename_no_replace(tmp, target)
}

/// 仅供清理我们自己的 staging 树使用（不用于用户目录回滚！用户目录回滚只删日志内明确的新建文件并对新建目录调 remove_dir）。
#[allow(clippy::permissions_set_readonly_false)]
fn remove_tree_force_verbatim(p: &Path) -> io::Result<()> {
    if !p.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(p)? {
        let entry = entry?;
        let path = entry.path();
        let md = fs::symlink_metadata(&path)?;
        if md.is_dir() && !metadata_is_reparse(&md) {
            remove_tree_force_verbatim(&path)?;
        } else {
            let mut perm = md.permissions();
            if perm.readonly() {
                perm.set_readonly(false);
                let _ = fs::set_permissions(&path, perm);
            }
            fs::remove_file(&path)?;
        }
    }
    fs::remove_dir(p)
}

/// 只逐级确保父目录存在且安全（不查最后一级目标文件是否存在），返回最终完整目标路径。
/// 新建的每一级目录记录到 `created_dirs`（回滚时逆序 `fs::remove_dir` 只删空目录，绝不删用户并发放入的文件）。
fn ensure_parent_dirs_safe(
    dest_canon: &Path,
    components: &[String],
    created_dirs: &mut Vec<PathBuf>,
) -> Result<PathBuf, ExtractError> {
    validate_pure_components(components)?;
    let mut cur = dest_canon.to_path_buf();
    for (idx, comp) in components.iter().enumerate() {
        let is_last = idx + 1 == components.len();
        cur.push(comp);
        match fs::symlink_metadata(&cur) {
            Ok(md) => {
                if is_last {
                    if metadata_is_reparse(&md) {
                        return Err(ExtractError::UnsafeParentLink {
                            path: strip_verbatim_for_display(&cur),
                        });
                    }
                    continue;
                }
                if !md.is_dir() || metadata_is_reparse(&md) {
                    return Err(ExtractError::UnsafeParentLink {
                        path: strip_verbatim_for_display(&cur),
                    });
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if is_last {
                    break;
                }
                fs::create_dir(&cur).map_err(ExtractError::Io)?;
                let md2 = fs::symlink_metadata(&cur).map_err(ExtractError::Io)?;
                if metadata_is_reparse(&md2) || !md2.is_dir() {
                    return Err(ExtractError::UnsafeParentLink {
                        path: strip_verbatim_for_display(&cur),
                    });
                }
                created_dirs.push(cur.clone());
            }
            Err(e) => return Err(ExtractError::Io(e)),
        }
    }
    Ok(cur)
}

/// 冲突预扫描：在执行提交前一次性列出所有与目标已存在文件冲突的包内相对路径（供 UI 弹窗让用户三选一）。
/// 返回的是 `StagedFileItem.display_name`（包内名字，不含宿主路径）。
pub fn scan_target_conflicts(dest_canon: &Path, items: &[StagedFileItem]) -> Vec<String> {
    let mut out = Vec::new();
    for it in items {
        if it.components.is_empty() {
            continue;
        }
        let target = it
            .components
            .iter()
            .fold(dest_canon.to_path_buf(), |mut acc, c| {
                acc.push(c);
                acc
            });
        if fs::symlink_metadata(&target).is_ok() {
            out.push(it.display_name.clone());
            continue;
        }
        // 祖先路径非目录冲突：例如目标已有普通文件 `sub`，而包内条目为 `sub/inner.txt`
        let mut ancestor = dest_canon.to_path_buf();
        for (idx, c) in it
            .components
            .iter()
            .enumerate()
            .take(it.components.len() - 1)
        {
            ancestor.push(c);
            if let Ok(md) = fs::symlink_metadata(&ancestor) {
                if !md.is_dir() {
                    let _ = idx;
                    out.push(format!("{} (父路径被非目录占据)", it.display_name));
                    break;
                }
            } else {
                break;
            }
        }
    }
    out
}

/// 唯一的多文件 Staging 批提交入口。
/// 安全铁律：
/// 1. 提交窗口（进入本函数后）不可被外部取消打断——函数签名不接受 cancel；要么整批成功，要么内部完整回滚/恢复原状。
/// 2. 提交前强制检查 staging_root 与 dest_canon 同卷（防止把 staging 放在系统临时盘导致跨盘拷贝破坏原子性）。
/// 3. `FailAndRollback` 下发现任何目标已存在，在动第一个字节前立即报错回滚（返回友好冲突相对路径）。
/// 4. `OverwriteWithBackup` 下先把旧文件移入 `.opakt-backup`，任一失败立即逆序恢复所有旧文件、删除所有本次新文件，
///    并逆序 `fs::remove_dir` 本次新建且仍为空的目录（绝不递归删除用户目录！）。
/// 5. 若发生极端异常导致个别备份无法自动归位，保留 `.opakt-backup` 原封不动并在错误消息中明示，绝不销毁用户数据。
pub fn commit_staged_batch(
    staging_root: &Path,
    dest_canon: &Path,
    items: &[StagedFileItem],
    policy: CommitPolicy,
) -> Result<CommitSummary, ExtractError> {
    ensure_root_safe_dir(staging_root)?;
    ensure_root_safe_dir(dest_canon)?;
    if !staging_root.starts_with(dest_canon) {
        return Err(ExtractError::Io(io::Error::other(
            "安全拒绝：Staging 目录必须位于目标目录内（同卷原子移动要求），禁止使用外部临时目录",
        )));
    }

    let mut summary = CommitSummary::default();

    // 阶段 A：无侵入冲突预检（动文件前汇总所有冲突）
    let conflicts = scan_target_conflicts(dest_canon, items);
    match policy {
        CommitPolicy::FailAndRollback if !conflicts.is_empty() => {
            return Err(ExtractError::Io(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("TARGET_CONFLICTS:{}", conflicts.join(" | ")),
            )));
        }
        _ => {}
    }

    let backup_dir = staging_root.join(".opakt-backup");
    let mut journal: Vec<JournalEntry> = Vec::new();
    let mut created_dirs: Vec<PathBuf> = Vec::new();

    let run_batch = |journal: &mut Vec<JournalEntry>,
                     created_dirs: &mut Vec<PathBuf>,
                     summary: &mut CommitSummary|
     -> Result<(), ExtractError> {
        for (idx, it) in items.iter().enumerate() {
            if it.components.is_empty() {
                return Err(ExtractError::UnsafeParentLink {
                    path: "empty components".into(),
                });
            }
            let src = it
                .components
                .iter()
                .fold(staging_root.to_path_buf(), |mut acc, c| {
                    acc.push(c);
                    acc
                });
            // 若该条目因 SkipExisting 策略前面已被跳过，跳过逻辑在下方目标检查里处理
            let target = ensure_parent_dirs_safe(dest_canon, &it.components, created_dirs)?;
            let exists = fs::symlink_metadata(&target).is_ok();
            if exists {
                match policy {
                    CommitPolicy::FailAndRollback => {
                        return Err(ExtractError::AlreadyExists {
                            path: it.display_name.clone(),
                        });
                    }
                    CommitPolicy::SkipExisting => {
                        summary.skipped_existing.push(it.display_name.clone());
                        continue;
                    }
                    CommitPolicy::OverwriteWithBackup => {
                        // 若是目录，绝不以文件覆盖目录
                        let md = fs::symlink_metadata(&target).map_err(ExtractError::Io)?;
                        if md.is_dir() || metadata_is_reparse(&md) {
                            return Err(ExtractError::Io(io::Error::other(format!(
                                "同名目标是目录或链接，拒绝覆盖：{}",
                                it.display_name
                            ))));
                        }
                    }
                }
            }

            let mut bak_path: Option<PathBuf> = None;
            if exists && matches!(policy, CommitPolicy::OverwriteWithBackup) {
                if bak_path.is_none() {
                    fs::create_dir_all(&backup_dir).map_err(ExtractError::Io)?;
                }
                let bp = backup_dir.join(format!("bak-{:06}.bin", idx));
                // 同卷原子移动旧文件到备份区；若旧文件被占用 rename 失败则中止，不覆盖
                fs::rename(&target, &bp).map_err(ExtractError::Io)?;
                bak_path = Some(bp.clone());
                journal.push(JournalEntry {
                    target: target.clone(),
                    backup: Some(bp),
                    placed_new: false,
                });
            }

            // 目标位置现在必为空（不存在或旧文件已被挪走），仍用不覆盖移动兜底防并发竞争
            atomic_rename_no_replace(&src, &target).map_err(|e| {
                if e.kind() == io::ErrorKind::AlreadyExists
                    || matches!(e.raw_os_error(), Some(80 | 183))
                {
                    ExtractError::AlreadyExists {
                        path: it.display_name.clone(),
                    }
                } else {
                    ExtractError::Io(e)
                }
            })?;

            if bak_path.is_some() {
                if let Some(last) = journal.last_mut() {
                    last.placed_new = true;
                }
                summary.replaced_with_backup += 1;
            } else {
                journal.push(JournalEntry {
                    target: target.clone(),
                    backup: None,
                    placed_new: true,
                });
            }
            summary.committed += 1;
        }
        Ok(())
    };

    if let Err(err) = run_batch(&mut journal, &mut created_dirs, &mut summary) {
        let mut restore_failures: Vec<String> = Vec::new();
        // 逆序回滚：先处理新文件与旧文件归位
        for entry in journal.iter().rev() {
            if let Some(bp) = &entry.backup {
                if entry.placed_new {
                    if let Err(e) = fs::remove_file(&entry.target) {
                        if e.kind() != io::ErrorKind::NotFound {
                            restore_failures.push(format!(
                                "remove_new({}): {}",
                                strip_verbatim_for_display(&entry.target),
                                e
                            ));
                            // 删不掉新文件就不能硬覆盖它，保留备份待恢复
                            continue;
                        }
                    }
                }
                if bp.exists() {
                    if let Err(e) = atomic_rename_no_replace(bp, &entry.target) {
                        restore_failures.push(format!(
                            "restore_old({} -> {}): {}（原文件保留在备份中，未丢失）",
                            strip_verbatim_for_display(bp),
                            strip_verbatim_for_display(&entry.target),
                            e
                        ));
                    }
                }
            } else if entry.placed_new {
                if let Err(e) = fs::remove_file(&entry.target) {
                    if e.kind() != io::ErrorKind::NotFound {
                        restore_failures.push(format!(
                            "remove_new({}): {}",
                            strip_verbatim_for_display(&entry.target),
                            e
                        ));
                    }
                }
            }
        }
        // 逆序删除本次新建且仍为空的目录（只 remove_dir，绝不 remove_dir_all）
        for d in created_dirs.iter().rev() {
            let _ = fs::remove_dir(d);
        }
        if restore_failures.is_empty() {
            // 全部恢复成功，.opakt-backup 已空，清掉空备份目录
            let _ = fs::remove_dir(&backup_dir);
        }
        if !restore_failures.is_empty() {
            return Err(ExtractError::Io(io::Error::other(format!(
                "批提交失败({})；部分文件恢复需人工确认，备份已完整保留未删：{}",
                err,
                restore_failures.join("; ")
            ))));
        }
        return Err(err);
    }

    // 全部成功：删除备份区里的旧文件副本（仅 OverwriteWithBackup 显式策略才有内容）
    if backup_dir.exists() {
        let _ = remove_tree_force_verbatim(&backup_dir);
    }
    Ok(summary)
}

//! Opakt ZIP 适配器：读写全能力，所有落盘经 `opakt-archive-core` 的唯一安全解压管道。
//!
//! 关键约束（来自《Opakt 多格式支持架构与安全设计 v1.1》）：
//! - 列目录只用中央目录元数据（`by_index_data`），加密条目无密码也能列出文件名；
//! - 文件名用 `name_codec` 严格解码（ASCII → UTF-8 flag 严格 → GBK 严格回退 → CP437）；
//! - AES 条目以流尾 HMAC-SHA1 认证（读至 EOF 才最终确认），非 AES 条目再做管道 CRC32 复核；
//! - ZipCrypto 仅读兼容并提示弱加密；错误密码存在 1/256 头部碰撞概率，靠 Staging 事务
//!   在 CRC 失败时整批回滚保证 0 残留；
//! - 新建加密固定 AES-256，非 ASCII 密码默认 UTF-8 可选 GBK；新建不提供 ZipCrypto。

use opakt_archive_core::name_codec::decode_zip_name;
use opakt_archive_core::safe_pipe::{
    commit_staged_batch, preflight_plan, publish_file_no_replace, scan_target_conflicts,
    write_staged_file, ExtractError, LiveBudget, PlannedKind, RawEntryMeta, SafePolicy,
    StagedFileItem, StagingArea,
};
use opakt_archive_core::walk::{validate_archive_path, walk_sources_no_follow, SkippedItem};
use opakt_archive_core::{
    ensure_dir_safe, ArchiveError, ArchiveErrorCode, ArchiveWarning, ConflictMode, ExtractOutcome,
    ExtractedItem, IntegrityLevel, ProgressFn, ProgressUpdate, VerifyOutcome,
};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;
use zip::read::ZipFile;
use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{AesMode, CompressionMethod, ZipArchive, ZipWriter};

pub const FORMAT_ID: &str = "zip";
pub const FORMAT_LABEL: &str = "ZIP 压缩包";
pub const FORMAT_LABEL_EN: &str = "ZIP archive";

const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);

// ---------------------------------------------------------------------------
// 公共数据模型
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZipEncryption {
    None,
    Aes256,
    ZipCrypto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZipEntryKind {
    File,
    Directory,
    Symlink,
    Special,
}

#[derive(Debug, Clone)]
pub struct ZipEntryInfo {
    pub index: usize,
    pub path: String,
    pub kind: ZipEntryKind,
    pub size: u64,
    pub compressed_size: u64,
    pub encryption: ZipEncryption,
    pub method: String,
    pub crc32: u32,
    pub mtime_unix_ms: Option<i64>,
    pub unix_mode: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct ZipListing {
    pub file_size: u64,
    pub entries: Vec<ZipEntryInfo>,
    pub total_uncompressed_bytes: u64,
    pub aes_entries: u64,
    pub zipcrypto_entries: u64,
    pub has_zip64: bool,
    pub methods_summary: Vec<String>,
    pub legacy_encryption_weak: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZipCreateMethod {
    Deflate,
    Store,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordEncoding {
    Utf8,
    Gbk,
}

#[derive(Debug, Clone)]
pub struct ZipCreateSpec {
    pub method: ZipCreateMethod,
    pub level: Option<i32>,
    pub password: Option<String>,
    pub password_encoding: PasswordEncoding,
}

impl ZipCreateSpec {
    pub fn validate(&self) -> Result<(), ArchiveError> {
        match self.method {
            ZipCreateMethod::Deflate => {
                if let Some(level) = self.level {
                    if !(1..=9).contains(&level) {
                        return Err(ArchiveError::invalid_request(
                            "ZIP Deflate 压缩级别须在 1 到 9 之间",
                        ));
                    }
                }
            }
            ZipCreateMethod::Store => {
                if self.level.is_some() {
                    return Err(ArchiveError::invalid_request(
                        "ZIP 仅存储（Store）模式不能指定压缩级别",
                    ));
                }
            }
        }
        if let Some(password) = &self.password {
            if password.is_empty() {
                return Err(ArchiveError::invalid_request("ZIP 加密口令不能为空"));
            }
            if self.password_encoding == PasswordEncoding::Gbk {
                let (_, _, had_errors) = encoding_rs::GBK.encode(password);
                if had_errors {
                    return Err(ArchiveError::invalid_request(
                        "ZIP 口令包含无法用 GBK 编码的字符",
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct ZipCreateOutcome {
    pub output_bytes: u64,
    pub logical_input_bytes: u64,
    pub entry_count: usize,
    pub skipped_items: Vec<ArchiveWarning>,
    pub codec_label: String,
    pub plaintext: bool,
}

// ---------------------------------------------------------------------------
// 错误映射
// ---------------------------------------------------------------------------

fn map_io_err(err: io::Error, encrypted: bool) -> ArchiveError {
    match err.kind() {
        io::ErrorKind::UnexpectedEof => ArchiveError::incomplete(format!("zip: {err}")),
        io::ErrorKind::InvalidData => {
            if encrypted {
                ArchiveError::wrong_password(format!("zip: {err}"))
            } else {
                ArchiveError::corrupted(format!("zip: {err}"))
            }
        }
        io::ErrorKind::OutOfMemory => {
            ArchiveError::new(ArchiveErrorCode::MemoryLimitExceeded, format!("zip: {err}"))
        }
        _ => ArchiveError::io(format!("zip: {err}")),
    }
}

fn map_zip_err(err: ZipError, encrypted: bool) -> ArchiveError {
    match err {
        ZipError::InvalidPassword => ArchiveError::wrong_password("zip: invalid password"),
        ZipError::UnsupportedArchive(msg) if msg == ZipError::PASSWORD_REQUIRED => {
            ArchiveError::password_required("zip: password required")
        }
        ZipError::UnsupportedArchive(msg) => ArchiveError::unsupported(format!("zip: {msg}")),
        ZipError::CompressionMethodNotSupported(id) => {
            ArchiveError::unsupported(format!("zip: compression method {id} unsupported"))
        }
        ZipError::Io(io_err) => map_io_err(io_err, encrypted),
        ZipError::InvalidArchive(msg) => {
            let text = msg.to_string();
            let lower = text.to_ascii_lowercase();
            if lower.contains("could not find central directory")
                || lower.contains("central directory")
                || lower.contains("eocd")
                || lower.contains("end of central")
            {
                ArchiveError::incomplete(format!("zip: {text}"))
            } else {
                ArchiveError::corrupted(format!("zip: {text}"))
            }
        }
        ZipError::DecompressedSizeLimitExceeded { size, limit } => ArchiveError::new(
            ArchiveErrorCode::QuotaExceeded,
            format!("zip: declared size {size} > limit {limit}"),
        ),
        ZipError::DecompressedSizeUnknown => {
            ArchiveError::corrupted("zip: decompressed size unknown")
        }
        ZipError::FileNotFound => ArchiveError::invalid_request("zip: entry not found"),
        other => ArchiveError::corrupted(format!("zip: {other}")),
    }
}

// ---------------------------------------------------------------------------
// 元数据与列目录
// ---------------------------------------------------------------------------

fn method_label(method: CompressionMethod) -> String {
    match method {
        CompressionMethod::Stored => "Store".to_string(),
        CompressionMethod::Deflated => "Deflate".to_string(),
        CompressionMethod::Bzip2 => "BZip2".to_string(),
        CompressionMethod::Aes => "AES".to_string(),
        other => format!("{other:?}"),
    }
}

fn datetime_to_unix_ms(dt: &zip::DateTime) -> Option<i64> {
    let y = dt.year() as i64;
    if y < 1980 {
        return None;
    }
    let m = dt.month() as i64;
    let d = dt.day() as i64;
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let secs =
        days * 86400 + dt.hour() as i64 * 3600 + dt.minute() as i64 * 60 + dt.second() as i64;
    Some(secs * 1000)
}

fn entry_kind(is_dir: bool, unix_mode: Option<u32>, is_symlink: bool) -> ZipEntryKind {
    let fmt = unix_mode.unwrap_or(0) & 0o170000;
    if is_symlink || fmt == 0o120000 {
        ZipEntryKind::Symlink
    } else if is_dir || fmt == 0o040000 {
        ZipEntryKind::Directory
    } else if fmt != 0 && fmt != 0o100000 && fmt != 0o040000 {
        ZipEntryKind::Special
    } else {
        ZipEntryKind::File
    }
}

fn decode_entry_name(raw: &[u8], flags: u16) -> Result<String, ArchiveError> {
    let utf8_flag = flags & 0x0800 != 0;
    decode_zip_name(raw, utf8_flag)
        .map(|decoded| decoded.name)
        .map_err(|reason| {
            ArchiveError::new(
                ArchiveErrorCode::PathRejected,
                format!("zip name: {reason}"),
            )
        })
}

/// 打开中央目录并列出全部条目（无需密码；加密条目只读取元数据）。
pub fn open(path: &Path) -> Result<ZipListing, ArchiveError> {
    let file = File::open(path).map_err(|e| ArchiveError::io(format!("open zip: {e}")))?;
    let file_size = file
        .metadata()
        .map_err(|e| ArchiveError::io(format!("zip metadata: {e}")))?
        .len();
    let mut archive = ZipArchive::new(file).map_err(|e| map_zip_err(e, false))?;
    let len = archive.len();
    let mut entries = Vec::with_capacity(len);
    let mut total_uncompressed_bytes = 0u64;
    let mut aes_entries = 0u64;
    let mut zipcrypto_entries = 0u64;
    let mut has_zip64 = len >= 0xFFFF;
    let mut methods: Vec<String> = Vec::new();
    for i in 0..len {
        let entry = archive
            .by_index_data(i)
            .map_err(|e| map_zip_err(e, false))?;
        let flags = entry.flags().as_u16();
        let raw_name = entry.name_raw();
        let mut name = decode_entry_name(raw_name, flags)?;
        let raw_method = entry.compression();
        let flag_encrypted = entry.encrypted() || entry.flags().is_encrypted();
        let kind = entry_kind(entry.is_dir(), entry.unix_mode(), entry.is_symlink());
        let size = entry.size();
        let compressed = entry.compressed_size();
        let crc32 = entry.crc32();
        let mtime_unix_ms = entry.last_modified().as_ref().and_then(datetime_to_unix_ms);
        let unix_mode = entry.unix_mode();
        drop(entry);
        // zip 9.x 的 AES 条目 compression() 返回内层实际方法（如 Deflate），AES 标记位于
        // 0x9901 extra field；ZipFileEntry 不暴露 extra fields，改用库的 AES 元数据读取
        // （只读盐值与校验值，不需要密码）。仅按加密标志位会误判成 ZipCrypto。
        let aes_mode = archive
            .get_aes_verification_key_and_salt(i)
            .map_err(|e| map_zip_err(e, false))?
            .map(|info| info.aes_mode);
        let is_aes = matches!(raw_method, CompressionMethod::Aes) || aes_mode.is_some();
        let is_encrypted = flag_encrypted || is_aes;
        let encryption = if is_aes {
            ZipEncryption::Aes256
        } else if is_encrypted {
            ZipEncryption::ZipCrypto
        } else {
            ZipEncryption::None
        };
        let is_dir = kind == ZipEntryKind::Directory;
        if is_dir && !name.ends_with('/') {
            name.push('/');
        }
        if is_aes {
            aes_entries += 1;
        } else if encryption == ZipEncryption::ZipCrypto {
            zipcrypto_entries += 1;
        }
        if size > 0xFFFF_FFFF || compressed > 0xFFFF_FFFF {
            has_zip64 = true;
        }
        if !is_dir {
            total_uncompressed_bytes = total_uncompressed_bytes.saturating_add(size);
        }
        let method = method_label(raw_method);
        if !methods.contains(&method) {
            methods.push(method.clone());
        }
        entries.push(ZipEntryInfo {
            index: i,
            path: name,
            kind,
            size,
            compressed_size: compressed,
            encryption,
            method,
            crc32,
            mtime_unix_ms,
            unix_mode,
        });
    }
    let legacy_encryption_weak = zipcrypto_entries > 0;
    Ok(ZipListing {
        file_size,
        entries,
        total_uncompressed_bytes,
        aes_entries,
        zipcrypto_entries,
        has_zip64,
        methods_summary: methods,
        legacy_encryption_weak,
    })
}

/// 中文/非 ASCII 密码候选：UTF-8 优先，失败再尝试 GBK。
fn password_candidates(password: Option<&str>) -> Vec<Vec<u8>> {
    let Some(p) = password else {
        return Vec::new();
    };
    let utf8 = p.as_bytes().to_vec();
    let mut out = vec![utf8.clone()];
    if !p.is_ascii() {
        let (gbk, _, had_errors) = encoding_rs::GBK.encode(p);
        if !had_errors && gbk.as_ref() != utf8.as_slice() {
            out.push(gbk.into_owned());
        }
    }
    out
}

fn read_entry_checked<R: Read>(
    reader: &mut R,
    cancel: &AtomicBool,
    processed: &mut u64,
    total: u64,
    progress: ProgressFn,
    last_emit: &mut Instant,
) -> Result<(), ArchiveError> {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::cancelled());
        }
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(map_io_err(e, true)),
        };
        *processed = processed.saturating_add(n as u64);
        if last_emit.elapsed() >= PROGRESS_INTERVAL {
            *last_emit = Instant::now();
            progress(ProgressUpdate {
                phase: "verify",
                processed_bytes: *processed,
                total_bytes: Some(total),
                completed: 0,
                total: None,
            });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 校验
// ---------------------------------------------------------------------------

/// 完整数据校验：加密条目需要密码才能读流验证；未提供密码时只做中央目录结构预检
/// （返回 `central_directory_only = true`，绝不显示「校验通过」）。
pub fn verify(
    path: &Path,
    password: Option<&str>,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<VerifyOutcome, ArchiveError> {
    let listing = open(path)?;
    let file = File::open(path).map_err(|e| ArchiveError::io(format!("open zip: {e}")))?;
    let mut archive = ZipArchive::new(file).map_err(|e| map_zip_err(e, false))?;
    let candidates = password_candidates(password);
    let total = listing.total_uncompressed_bytes;
    let mut processed = 0u64;
    let mut last_emit = Instant::now();
    let encrypted_entries = listing.aes_entries + listing.zipcrypto_entries;
    let password_used = encrypted_entries > 0 && !candidates.is_empty();
    let integrity_level = if listing.aes_entries > 0 {
        IntegrityLevel::AesStreamMac
    } else {
        IntegrityLevel::Crc32PerEntry
    };

    if encrypted_entries > 0 && candidates.is_empty() {
        progress(ProgressUpdate {
            phase: "verify",
            processed_bytes: 0,
            total_bytes: Some(total),
            completed: 0,
            total: None,
        });
        return Ok(VerifyOutcome {
            integrity_level,
            entries_checked: listing.entries.len(),
            password_used: false,
            central_directory_only: true,
            processed_bytes: 0,
            methods_summary: listing.methods_summary,
        });
    }

    let mut checked = 0usize;
    let mut working_candidate: Option<usize> = None;
    for entry in &listing.entries {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::cancelled());
        }
        if entry.kind != ZipEntryKind::File {
            checked += 1;
            continue;
        }
        match entry.encryption {
            ZipEncryption::None => {
                let mut f = archive
                    .by_index(entry.index)
                    .map_err(|e| map_zip_err(e, false))?;
                read_entry_checked(
                    &mut f,
                    cancel,
                    &mut processed,
                    total,
                    progress,
                    &mut last_emit,
                )?;
                checked += 1;
            }
            ZipEncryption::Aes256 | ZipEncryption::ZipCrypto => {
                if candidates.is_empty() {
                    return Err(ArchiveError::password_required("zip: encrypted entry"));
                }
                let start = working_candidate.unwrap_or(0);
                let mut order: Vec<usize> = (0..candidates.len()).collect();
                if start < candidates.len() && start != 0 {
                    order.retain(|&i| i != start);
                    order.insert(0, start);
                }
                let mut success = false;
                let mut last_err: Option<ArchiveError> = None;
                for cand_idx in order {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(ArchiveError::cancelled());
                    }
                    let opened = archive.by_index_decrypt(entry.index, &candidates[cand_idx]);
                    let mut f = match opened {
                        Ok(f) => f,
                        Err(ZipError::InvalidPassword) => {
                            last_err = Some(ArchiveError::wrong_password("zip: invalid password"));
                            continue;
                        }
                        Err(e) => return Err(map_zip_err(e, true)),
                    };
                    match read_entry_checked(
                        &mut f,
                        cancel,
                        &mut processed,
                        total,
                        progress,
                        &mut last_emit,
                    ) {
                        Ok(()) => {
                            working_candidate = Some(cand_idx);
                            success = true;
                            break;
                        }
                        Err(err) => {
                            let retryable = matches!(
                                err.code,
                                ArchiveErrorCode::WrongPassword | ArchiveErrorCode::CorruptedData
                            );
                            last_err = Some(err);
                            if !retryable {
                                break;
                            }
                        }
                    }
                }
                if !success {
                    return Err(last_err
                        .unwrap_or_else(|| ArchiveError::wrong_password("zip: invalid password")));
                }
                checked += 1;
            }
        }
    }
    progress(ProgressUpdate {
        phase: "verify",
        processed_bytes: processed,
        total_bytes: Some(total),
        completed: checked as u64,
        total: Some(listing.entries.len() as u64),
    });
    Ok(VerifyOutcome {
        integrity_level,
        entries_checked: checked,
        password_used,
        central_directory_only: false,
        processed_bytes: processed,
        methods_summary: listing.methods_summary,
    })
}

// ---------------------------------------------------------------------------
// 提取
// ---------------------------------------------------------------------------

struct ProgressReader<'a, R: Read> {
    inner: R,
    processed: &'a mut u64,
    total: u64,
    last_emit: Instant,
    progress: ProgressFn<'a>,
}

impl<R: Read> Read for ProgressReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            *self.processed = self.processed.saturating_add(n as u64);
            if self.last_emit.elapsed() >= PROGRESS_INTERVAL {
                self.last_emit = Instant::now();
                (self.progress)(ProgressUpdate {
                    phase: "extract",
                    processed_bytes: *self.processed,
                    total_bytes: Some(self.total),
                    completed: 0,
                    total: None,
                });
            }
        }
        Ok(n)
    }
}

fn raw_meta_of_entry(entry: &ZipEntryInfo) -> RawEntryMeta {
    RawEntryMeta {
        name: entry.path.clone(),
        size: if entry.kind == ZipEntryKind::File {
            entry.size
        } else {
            0
        },
        is_dir: entry.kind == ZipEntryKind::Directory,
        symlink: entry.kind == ZipEntryKind::Symlink,
        special_file: entry.kind == ZipEntryKind::Special,
        anti_item: false,
    }
}

fn warning_for_skip(entry: &ZipEntryInfo) -> Option<ArchiveWarning> {
    match entry.kind {
        ZipEntryKind::Symlink => Some(ArchiveWarning::skipped_symlink(entry.path.clone())),
        ZipEntryKind::Special => Some(ArchiveWarning::skipped_special(entry.path.clone())),
        _ => None,
    }
}

/// 提取全部或所选普通文件。同名冲突按 `conflict` 三档处理；`FailAndRollback` 在写盘前
/// 预扫描冲突并返回 `target_conflicts`（携带仅包内相对路径清单）。
#[allow(clippy::too_many_arguments)]
pub fn extract(
    path: &Path,
    dest_dir: &Path,
    password: Option<&str>,
    selected: &[String],
    conflict: ConflictMode,
    cancel: &AtomicBool,
    policy: &SafePolicy,
    progress: ProgressFn,
) -> Result<ExtractOutcome, ArchiveError> {
    fs::create_dir_all(dest_dir).map_err(|e| ArchiveError::io(format!("create dest: {e}")))?;
    let listing = open(path)?;

    // 所选成员校验：必须存在于归档、是普通文件、不重复。
    let selected_set: Option<HashSet<&str>> = if selected.is_empty() {
        None
    } else {
        if selected.len() > 100_000 {
            return Err(ArchiveError::invalid_request("too many selected members"));
        }
        let mut set = HashSet::new();
        for name in selected {
            if name.is_empty() || name.len() > 4096 || !set.insert(name.as_str()) {
                return Err(ArchiveError::invalid_request("invalid selected member"));
            }
        }
        Some(set)
    };
    if let Some(set) = &selected_set {
        let by_name: HashMap<&str, &ZipEntryInfo> = listing
            .entries
            .iter()
            .map(|e| (e.path.as_str(), e))
            .collect();
        for name in set.iter() {
            match by_name.get(name) {
                Some(entry) if entry.kind == ZipEntryKind::File => {}
                _ => {
                    return Err(ArchiveError::invalid_request(format!(
                        "selected member not a regular file: {name}"
                    )))
                }
            }
        }
    }

    let metas: Vec<RawEntryMeta> = listing.entries.iter().map(raw_meta_of_entry).collect();
    let (dest_canon, planned) = preflight_plan(&metas, dest_dir, policy)?;

    // 将预检计划下标映射回 ZIP 条目下标（预检计划与 metas 顺序严格一一对应）。
    let in_scope = |name: &str| -> bool {
        match &selected_set {
            Some(set) => set.contains(name),
            None => true,
        }
    };
    let mut file_plans: Vec<usize> = Vec::new();
    let mut dir_plans: Vec<usize> = Vec::new();
    let mut warnings: Vec<ArchiveWarning> = Vec::new();
    for (plan_idx, plan) in planned.iter().enumerate() {
        let entry = &listing.entries[plan_idx];
        match plan.kind {
            PlannedKind::File => {
                if in_scope(&plan.original_name) {
                    file_plans.push(plan_idx);
                }
            }
            PlannedKind::Dir => {
                if selected_set.is_none() {
                    dir_plans.push(plan_idx);
                }
            }
            PlannedKind::SkipSymlink | PlannedKind::SkipSpecial | PlannedKind::SkipAntiItem => {
                if selected_set.is_none() {
                    if let Some(w) = warning_for_skip(entry) {
                        warnings.push(w);
                    }
                }
            }
        }
    }

    // 写盘前冲突预扫描（含显式目录目标被文件占据的冲突）。
    if conflict == ConflictMode::FailAndRollback {
        let items: Vec<StagedFileItem> = file_plans
            .iter()
            .map(|&idx| StagedFileItem {
                components: planned[idx].components.clone(),
                display_name: planned[idx].original_name.clone(),
            })
            .collect();
        let mut conflicts = scan_target_conflicts(&dest_canon, &items);
        for &idx in &dir_plans {
            let target = planned[idx]
                .components
                .iter()
                .fold(dest_canon.clone(), |mut acc, c| {
                    acc.push(c);
                    acc
                });
            if let Ok(md) = fs::symlink_metadata(&target) {
                if md.file_type().is_symlink() || !md.is_dir() {
                    conflicts.push(format!("{} (目录路径被占用)", planned[idx].original_name));
                }
            }
        }
        conflicts.sort();
        conflicts.dedup();
        if !conflicts.is_empty() {
            let mut err = ArchiveError::new(
                ArchiveErrorCode::TargetConflicts,
                "target conflicts detected before extraction",
            );
            err.conflict_paths = conflicts;
            return Err(err);
        }
    }

    let total_selected: u64 = file_plans
        .iter()
        .map(|&idx| listing.entries[idx].size)
        .sum();
    let candidates = password_candidates(password);
    let mut processed = 0u64;
    let staging = StagingArea::create(dest_dir).map_err(ArchiveError::from)?;
    let staging_canon = staging.canon.clone();
    let mut budget = LiveBudget::new(policy.max_total_bytes);
    let mut staged_items: Vec<StagedFileItem> = Vec::with_capacity(file_plans.len());
    let mut staged_sizes: Vec<u64> = Vec::with_capacity(file_plans.len());
    let mut working_candidate: Option<usize> = None;

    let file = File::open(path).map_err(|e| ArchiveError::io(format!("open zip: {e}")))?;
    let mut archive = ZipArchive::new(file).map_err(|e| map_zip_err(e, false))?;

    let extract_result: Result<(), ArchiveError> = (|| {
        for &plan_idx in &file_plans {
            if cancel.load(Ordering::Relaxed) {
                return Err(ArchiveError::cancelled());
            }
            let plan = &planned[plan_idx];
            let entry = &listing.entries[plan_idx];
            let idx = entry.index;
            let expected_crc = if entry.encryption == ZipEncryption::None {
                Some(entry.crc32)
            } else {
                None
            };
            match entry.encryption {
                ZipEncryption::None => {
                    let mut f = archive.by_index(idx).map_err(|e| map_zip_err(e, false))?;
                    let mut pr = ProgressReader {
                        inner: &mut f,
                        processed: &mut processed,
                        total: total_selected,
                        last_emit: Instant::now(),
                        progress,
                    };
                    let n = write_staged_file(
                        &staging_canon,
                        &plan.components,
                        &mut pr,
                        plan.size,
                        expected_crc,
                        cancel,
                        &mut budget,
                        policy,
                    )?;
                    staged_sizes.push(n);
                }
                ZipEncryption::Aes256 | ZipEncryption::ZipCrypto => {
                    if candidates.is_empty() {
                        return Err(ArchiveError::password_required("zip: encrypted entry"));
                    }
                    let start = working_candidate.unwrap_or(0);
                    let mut order: Vec<usize> = (0..candidates.len()).collect();
                    if start < candidates.len() && start != 0 {
                        order.retain(|&i| i != start);
                        order.insert(0, start);
                    }
                    let mut success = false;
                    let mut last_err: Option<ArchiveError> = None;
                    for cand_idx in order {
                        if cancel.load(Ordering::Relaxed) {
                            return Err(ArchiveError::cancelled());
                        }
                        let opened = archive.by_index_decrypt(idx, &candidates[cand_idx]);
                        let mut f = match opened {
                            Ok(f) => f,
                            Err(ZipError::InvalidPassword) => {
                                last_err =
                                    Some(ArchiveError::wrong_password("zip: invalid password"));
                                continue;
                            }
                            Err(e) => return Err(map_zip_err(e, true)),
                        };
                        let is_aes = f
                            .extra_data_fields()
                            .any(|ef| matches!(ef, zip::ExtraField::AeXEncryption(_)));
                        let eff_crc = if is_aes { None } else { Some(f.crc32()) };
                        let before = processed;
                        let mut pr = ProgressReader {
                            inner: &mut f,
                            processed: &mut processed,
                            total: total_selected,
                            last_emit: Instant::now(),
                            progress,
                        };
                        let write_res = write_staged_file(
                            &staging_canon,
                            &plan.components,
                            &mut pr,
                            plan.size,
                            eff_crc,
                            cancel,
                            &mut budget,
                            policy,
                        );
                        match write_res {
                            Ok(n) => {
                                working_candidate = Some(cand_idx);
                                staged_sizes.push(n);
                                success = true;
                                break;
                            }
                            Err(ExtractError::Cancelled) => return Err(ArchiveError::cancelled()),
                            Err(err) => {
                                // 密码候选重试前回退已计进度（暂存临时文件由 RAII 清理）。
                                processed = before;
                                let ae: ArchiveError = err.into();
                                let retryable = matches!(
                                    ae.code,
                                    ArchiveErrorCode::WrongPassword
                                        | ArchiveErrorCode::CorruptedData
                                );
                                last_err = Some(if retryable {
                                    ArchiveError::wrong_password(
                                        "zip: wrong password or corrupt entry",
                                    )
                                } else {
                                    ae
                                });
                                if !retryable {
                                    return Err(last_err.unwrap());
                                }
                            }
                        }
                    }
                    if !success {
                        return Err(last_err.unwrap_or_else(|| {
                            ArchiveError::wrong_password("zip: invalid password")
                        }));
                    }
                }
            }
            staged_items.push(StagedFileItem {
                components: plan.components.clone(),
                display_name: plan.original_name.clone(),
            });
        }
        Ok(())
    })();

    extract_result?;

    let summary = commit_staged_batch(&staging_canon, &dest_canon, &staged_items, conflict.into())
        .map_err(ArchiveError::from)?;
    staging.close();

    // 显式目录条目：提交文件后按需创建（空目录得以保留）。
    let mut extracted: Vec<ExtractedItem> = Vec::new();
    for (i, &plan_idx) in file_plans.iter().enumerate() {
        let display = planned[plan_idx]
            .original_name
            .trim_end_matches('/')
            .to_string();
        if summary
            .skipped_existing
            .iter()
            .any(|s| s == &planned[plan_idx].original_name)
        {
            continue;
        }
        extracted.push(ExtractedItem {
            path: display,
            kind: "file",
            bytes: *staged_sizes.get(i).unwrap_or(&0),
        });
    }
    for &plan_idx in &dir_plans {
        let plan = &planned[plan_idx];
        let _created = ensure_dir_safe(&dest_canon, &plan.components)?;
        extracted.push(ExtractedItem {
            path: plan.original_name.trim_end_matches('/').to_string(),
            kind: "directory",
            bytes: 0,
        });
    }
    progress(ProgressUpdate {
        phase: "extract",
        processed_bytes: processed,
        total_bytes: Some(total_selected),
        completed: extracted.len() as u64,
        total: Some((file_plans.len() + dir_plans.len()) as u64),
    });
    Ok(ExtractOutcome {
        extracted,
        warnings,
        skipped_existing: summary.skipped_existing,
        replaced_with_backup: summary.replaced_with_backup,
        processed_bytes: processed,
    })
}

// ---------------------------------------------------------------------------
// 新建
// ---------------------------------------------------------------------------

struct TempOutGuard {
    path: PathBuf,
    published: bool,
}

impl Drop for TempOutGuard {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn tmp_output_path(parent: &Path, stem: &str) -> PathBuf {
    let seq = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    parent.join(format!(
        ".{stem}.opakt-{:x}-{seq:x}.tmp",
        std::process::id()
    ))
}

fn skipped_warning(item: &SkippedItem) -> ArchiveWarning {
    match item.kind {
        "symlink" => ArchiveWarning {
            path: item.path.clone(),
            kind: "skipped_symlink",
            message: "已跳过符号链接/联接项，防止打包外部文件",
        },
        "special" => ArchiveWarning {
            path: item.path.clone(),
            kind: "skipped_special_file",
            message: "已跳过设备/命名管道等特殊文件",
        },
        _ => ArchiveWarning {
            path: item.path.clone(),
            kind: "skipped_invalid_name",
            message: "已跳过文件名不是合法 UTF-8 的条目",
        },
    }
}

/// 新建 ZIP：临时 `.tmp` 写完后原子不覆盖发布；目标已存在返回 `pack_exists_error`。
pub fn create(
    out_path: &Path,
    sources: &[(PathBuf, String)],
    spec: &ZipCreateSpec,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<ZipCreateOutcome, ArchiveError> {
    spec.validate()?;
    if out_path.exists() {
        return Err(ArchiveError::new(
            ArchiveErrorCode::PackExistsError,
            "target already exists",
        ));
    }
    let parent = out_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| ArchiveError::invalid_request("output path has no parent"))?;
    if !parent.is_dir() {
        return Err(ArchiveError::io("output parent is not a directory"));
    }
    let walked = walk_sources_no_follow(sources)?;
    for item in &walked.items {
        if !validate_archive_path(&item.archive_path) {
            return Err(ArchiveError::new(
                ArchiveErrorCode::PathRejected,
                format!("invalid archive path: {}", item.archive_path),
            ));
        }
    }
    let password_bytes: Option<Zeroizing<Vec<u8>>> = match &spec.password {
        Some(p) if !p.is_empty() => {
            let bytes = match spec.password_encoding {
                PasswordEncoding::Utf8 => p.as_bytes().to_vec(),
                PasswordEncoding::Gbk => {
                    let (encoded, _, had_errors) = encoding_rs::GBK.encode(p);
                    if had_errors {
                        return Err(ArchiveError::invalid_request(
                            "ZIP password cannot be encoded as GBK",
                        ));
                    }
                    encoded.into_owned()
                }
            };
            Some(Zeroizing::new(bytes))
        }
        _ => None,
    };
    let name = out_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("archive.zip");
    let tmp_path = tmp_output_path(parent, name);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|e| ArchiveError::io(format!("create tmp output: {e}")))?;
    let mut guard = TempOutGuard {
        path: tmp_path.clone(),
        published: false,
    };
    let mut writer = ZipWriter::new(file).set_auto_large_file();
    let method = match spec.method {
        ZipCreateMethod::Deflate => CompressionMethod::Deflated,
        ZipCreateMethod::Store => CompressionMethod::Stored,
    };
    let level = match spec.method {
        ZipCreateMethod::Deflate => Some(spec.level.unwrap_or(6) as i64),
        ZipCreateMethod::Store => None,
    };
    let mut file_opts = SimpleFileOptions::default()
        .compression_method(method)
        .compression_level(level)
        .unix_permissions(0o644);
    if let Some(pw) = password_bytes.as_deref() {
        file_opts = file_opts.with_aes_encryption_bytes(AesMode::Aes256, pw);
    }
    let dir_opts: SimpleFileOptions = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .unix_permissions(0o755);

    let total = walked.total_bytes;
    let mut processed = 0u64;
    let mut last_emit = Instant::now();
    let mut entry_count = 0usize;
    let mut buf = vec![0u8; 64 * 1024];
    let build_result: Result<(), ArchiveError> = (|| {
        for item in &walked.items {
            if cancel.load(Ordering::Relaxed) {
                return Err(ArchiveError::cancelled());
            }
            if item.is_dir {
                let mut dir_name = item.archive_path.clone();
                if !dir_name.ends_with('/') {
                    dir_name.push('/');
                }
                writer
                    .add_directory(&dir_name, dir_opts)
                    .map_err(|e| map_zip_err(e, false))?;
                entry_count += 1;
                continue;
            }
            writer
                .start_file(&item.archive_path, file_opts)
                .map_err(|e| map_zip_err(e, false))?;
            let mut src = File::open(&item.full_path)
                .map_err(|e| ArchiveError::io(format!("open source: {e}")))?;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ArchiveError::cancelled());
                }
                let n = src
                    .read(&mut buf)
                    .map_err(|e| ArchiveError::io(format!("read source: {e}")))?;
                if n == 0 {
                    break;
                }
                writer
                    .write_all(&buf[..n])
                    .map_err(|e| map_io_err(e, false))?;
                processed = processed.saturating_add(n as u64);
                if last_emit.elapsed() >= PROGRESS_INTERVAL {
                    last_emit = Instant::now();
                    progress(ProgressUpdate {
                        phase: "pack",
                        processed_bytes: processed,
                        total_bytes: Some(total),
                        completed: entry_count as u64,
                        total: Some(walked.items.len() as u64),
                    });
                }
            }
            entry_count += 1;
        }
        Ok(())
    })();
    if let Err(err) = build_result {
        // 丢弃 writer 前先释放文件句柄（drop），由 guard 删除临时文件。
        drop(writer);
        return Err(err);
    }
    let finished = writer.finish().map_err(|e| map_zip_err(e, false))?;
    let _ = finished.sync_all();
    drop(finished);
    publish_file_no_replace(&tmp_path, out_path).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists || matches!(e.raw_os_error(), Some(80 | 183)) {
            ArchiveError::new(ArchiveErrorCode::PackExistsError, "target already exists")
        } else {
            ArchiveError::io(format!("publish output: {e}"))
        }
    })?;
    guard.published = true;
    let output_bytes = fs::metadata(out_path)
        .map(|m| m.len())
        .map_err(|e| ArchiveError::io(format!("output metadata: {e}")))?;
    progress(ProgressUpdate {
        phase: "pack",
        processed_bytes: processed,
        total_bytes: Some(total),
        completed: entry_count as u64,
        total: Some(walked.items.len() as u64),
    });
    let codec_label = match spec.method {
        ZipCreateMethod::Deflate => format!("Deflate（级别 {}）", spec.level.unwrap_or(6)),
        ZipCreateMethod::Store => "仅存储（Store）".to_string(),
    };
    Ok(ZipCreateOutcome {
        output_bytes,
        logical_input_bytes: walked.total_bytes,
        entry_count,
        skipped_items: walked.skipped.iter().map(skipped_warning).collect(),
        codec_label,
        plaintext: password_bytes.is_none(),
    })
}

// 保留 ZipFile 类型引用（供上层文档/类型推断检查）。
#[allow(dead_code)]
fn _assert_zipfile_type<R: Read>(_f: &ZipFile<'_, R>) {}

#[allow(dead_code)]
fn _ensure_error_codes_used() {
    let _ = ArchiveErrorCode::LegacyEncryptionWeak.as_str();
}

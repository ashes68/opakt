//! Opakt 7z 适配器：读兼容 LZMA2/LZMA/BZip2/Deflate/Copy/PPMd/BCJ/Delta，
//! 写主推 LZMA2（默认 L1、默认字典 16 MiB，可选 1/4/8/16/32/64 MiB）、Copy 与高级
//! LZMA/BZip2/Deflate；**不提供 PPMd 新建**。
//!
//! 关键约束（来自《Opakt 多格式支持架构与安全设计 v1.1》）：
//! - 文件名含 U+FFFD 一律拒绝（不猜测编码）；
//! - `mhe=on` 无密码时返回 `password_required`；错密码/损坏由库错误分类，取消读取通过
//!   `CancelFile` 注入取消标记，绝不把取消误报为 `wrong_password`；
//! - 提取必须用 `for_each_entries_with_decision`：未选条目返回 `Continue`（排空并校验），
//!   绝不能 `SkipBlock`；固实包内选提按规范名映射计划下标 + `seen_plan_idx` 防重复写入；
//! - 字典/解码器内存上限 512 MiB（`MaxMemLimited` → `memory_limit_exceeded`）；
//! - 写取消通过 `Lzma2Options::set_cancellation(Arc<AtomicBool>)` 与计数读入器注入；
//!   取消后不调用 `finish` 并删除 `.tmp`；
//! - 写输出先 `.tmp` 后原子不覆盖发布，目标已存在返回 `pack_exists_error`。

use opakt_archive_core::safe_pipe::{
    cancel_io_error, commit_staged_batch, preflight_plan, publish_file_no_replace,
    scan_target_conflicts, write_staged_file, ExtractError, LiveBudget, PlannedKind, RawEntryMeta,
    SafePolicy, StagedFileItem, StagingArea,
};
use opakt_archive_core::walk::{validate_archive_path, walk_sources_no_follow, SkippedItem};
use opakt_archive_core::{
    ensure_dir_safe, ArchiveError, ArchiveErrorCode, ArchiveWarning, ConflictMode, ExtractOutcome,
    ExtractedItem, IntegrityLevel, ProgressFn, ProgressUpdate, VerifyOutcome,
};
use sevenz_rust2::encoder_options::{
    AesEncoderOptions, Bzip2Options, DeflateOptions, EncoderOptions, Lzma2Options, LzmaOptions,
};
use sevenz_rust2::{
    Archive, ArchiveReader, ArchiveWriter, EncoderCancelled, EncoderConfiguration, EncoderMethod,
    EntryDecision, Error as SevenZError, Password, SourceReader,
};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

pub const FORMAT_ID: &str = "7z";
pub const FORMAT_LABEL: &str = "7z 压缩包";
/// 解码器字典/头部内存上限（KiB）。
pub const MEM_LIMIT_KB: usize = 512 * 1024;

const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);
const S_IFMT: u32 = 0o170000;
const S_IFLNK: u32 = 0o120000;
const S_IFREG: u32 = 0o100000;
const S_IFDIR: u32 = 0o040000;
const FILETIME_UNIX_DIFF_SECS: u64 = 11_644_473_600;

// ---------------------------------------------------------------------------
// 公共数据模型
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SevenZEntryKind {
    File,
    Directory,
    Symlink,
    Special,
    AntiItem,
}

#[derive(Debug, Clone)]
pub struct SevenZEntryInfo {
    pub index: usize,
    pub path: String,
    pub kind: SevenZEntryKind,
    pub size: u64,
    pub encrypted: bool,
    pub mtime_unix_ms: Option<i64>,
    pub windows_attributes: Option<u32>,
    pub unix_mode: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct SevenZListing {
    pub file_size: u64,
    pub entries: Vec<SevenZEntryInfo>,
    pub total_uncompressed_bytes: u64,
    pub encrypted: bool,
    pub header_encrypted: bool,
    pub requires_password_for_listing: bool,
    pub solid: bool,
    pub methods_summary: Vec<String>,
    pub slow_ppmd: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SevenZCreateMethod {
    Lzma2,
    Lzma,
    Bzip2,
    Deflate,
    Copy,
}

#[derive(Debug, Clone)]
pub struct SevenZCreateSpec {
    pub method: SevenZCreateMethod,
    pub level: Option<i32>,
    pub dict_size: Option<u32>,
    pub password: Option<String>,
    pub encrypt_header: bool,
    pub solid: bool,
}

impl SevenZCreateSpec {
    pub fn validate(&self) -> Result<(), ArchiveError> {
        let level = self.level.unwrap_or(1);
        if !(1..=7).contains(&level) {
            return Err(ArchiveError::invalid_request(
                "7z 压缩级别须在 1 到 7 之间（1 为标准快速，5–7 为高压缩率慢速档）",
            ));
        }
        match self.method {
            SevenZCreateMethod::Copy => {
                if self.level.is_some() {
                    return Err(ArchiveError::invalid_request(
                        "7z 仅存储（Copy）模式不能指定压缩级别",
                    ));
                }
                if self.dict_size.is_some() {
                    return Err(ArchiveError::invalid_request(
                        "7z 仅存储（Copy）模式不能指定字典大小",
                    ));
                }
            }
            SevenZCreateMethod::Lzma2 | SevenZCreateMethod::Lzma => {}
            SevenZCreateMethod::Bzip2 | SevenZCreateMethod::Deflate => {
                if self.dict_size.is_some() {
                    return Err(ArchiveError::invalid_request(
                        "只有 LZMA2 / LZMA 支持自定义字典大小",
                    ));
                }
            }
        }
        if let Some(dict) = self.dict_size {
            #[allow(clippy::identity_op)]
            const ALLOWED: [u32; 6] = [
                1 * 1024 * 1024,
                4 * 1024 * 1024,
                8 * 1024 * 1024,
                16 * 1024 * 1024,
                32 * 1024 * 1024,
                64 * 1024 * 1024,
            ];
            if !ALLOWED.contains(&dict) {
                return Err(ArchiveError::invalid_request(
                    "7z 字典大小只支持 1/4/8/16/32/64 MiB",
                ));
            }
        }
        if let Some(password) = &self.password {
            if password.is_empty() {
                return Err(ArchiveError::invalid_request("7z 加密口令不能为空"));
            }
        } else if self.encrypt_header {
            return Err(ArchiveError::invalid_request(
                "开启「同时加密文件名」前必须设置密码",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct SevenZCreateOutcome {
    pub output_bytes: u64,
    pub logical_input_bytes: u64,
    pub entry_count: usize,
    pub skipped_items: Vec<ArchiveWarning>,
    pub codec_label: String,
    pub plaintext: bool,
}

// ---------------------------------------------------------------------------
// 读取器包装（取消注入）
// ---------------------------------------------------------------------------

struct CancelFile {
    inner: File,
    flag: Arc<AtomicBool>,
}

impl Read for CancelFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.flag.load(Ordering::Relaxed) {
            return Err(cancel_io_error());
        }
        self.inner.read(buf)
    }
}

impl Seek for CancelFile {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

fn err_has_cancel_marker(io_e: &io::Error) -> bool {
    if let Some(inner) = io_e.get_ref() {
        if inner
            .downcast_ref::<opakt_archive_core::CancelErrorMarker>()
            .is_some()
            || inner.downcast_ref::<EncoderCancelled>().is_some()
        {
            return true;
        }
    }
    if let Some(inner) = io_e.get_ref().and_then(|r| r.source()) {
        let mut cur: Option<&dyn std::error::Error> = Some(inner);
        while let Some(e) = cur {
            if e.downcast_ref::<opakt_archive_core::CancelErrorMarker>()
                .is_some()
                || e.downcast_ref::<EncoderCancelled>().is_some()
            {
                return true;
            }
            cur = e.source();
        }
    }
    false
}

fn classify_7z_error(e: &SevenZError, cancel_flag: &AtomicBool) -> ArchiveError {
    if cancel_flag.load(Ordering::Relaxed) {
        return ArchiveError::cancelled();
    }
    match e {
        SevenZError::PasswordRequired => ArchiveError::password_required("7z: password required"),
        SevenZError::MaybeBadPassword(io_e) => {
            if err_has_cancel_marker(io_e) {
                ArchiveError::cancelled()
            } else {
                ArchiveError::wrong_password(format!("7z: {io_e}"))
            }
        }
        SevenZError::ChecksumVerificationFailed => {
            ArchiveError::corrupted("7z: checksum verification failed")
        }
        SevenZError::NextHeaderCrcMismatch => {
            ArchiveError::corrupted("7z: next header CRC mismatch")
        }
        SevenZError::MaxMemLimited { max_kb, actaul_kb } => ArchiveError::new(
            ArchiveErrorCode::MemoryLimitExceeded,
            format!("7z: memory limit {max_kb} KiB exceeded ({actaul_kb} KiB)"),
        ),
        SevenZError::EntryLimitExceeded { max, actual } => ArchiveError::new(
            ArchiveErrorCode::QuotaExceeded,
            format!("7z: entries {actual} > {max}"),
        ),
        SevenZError::TotalSizeLimitExceeded { max, actual } => ArchiveError::new(
            ArchiveErrorCode::QuotaExceeded,
            format!("7z: total size {actual} > {max}"),
        ),
        SevenZError::BadSignature(_) => ArchiveError::unsupported("7z: bad signature"),
        SevenZError::UnsupportedVersion { major, minor } => {
            ArchiveError::unsupported(format!("7z: unsupported version {major}.{minor}"))
        }
        SevenZError::UnsupportedCompressionMethod(m) => {
            ArchiveError::unsupported(format!("7z: unsupported method {m}"))
        }
        SevenZError::Unsupported(msg) | SevenZError::Other(msg) => {
            if msg.to_ascii_lowercase().contains("unsupported")
                || msg.to_ascii_lowercase().contains("not supported")
            {
                ArchiveError::unsupported(format!("7z: {msg}"))
            } else {
                ArchiveError::corrupted(format!("7z: {msg}"))
            }
        }
        SevenZError::ExternalUnsupported => {
            ArchiveError::unsupported("7z: external header stream unsupported")
        }
        SevenZError::BadTerminatedStreamsInfo(_)
        | SevenZError::BadTerminatedUnpackInfo
        | SevenZError::BadTerminatedPackInfo(_)
        | SevenZError::BadTerminatedSubStreamsInfo
        | SevenZError::BadTerminatedHeader(_) => ArchiveError::corrupted("7z: malformed header"),
        SevenZError::Io(io_e, ctx) => {
            if err_has_cancel_marker(io_e) {
                ArchiveError::cancelled()
            } else if io_e.kind() == io::ErrorKind::OutOfMemory {
                ArchiveError::new(
                    ArchiveErrorCode::MemoryLimitExceeded,
                    format!("7z: {ctx}: {io_e}"),
                )
            } else if io_e.kind() == io::ErrorKind::UnexpectedEof {
                ArchiveError::incomplete(format!("7z: {ctx}: {io_e}"))
            } else if io_e.kind() == io::ErrorKind::InvalidData {
                ArchiveError::corrupted(format!("7z: {ctx}: {io_e}"))
            } else {
                ArchiveError::io(format!("7z: {ctx}: {io_e}"))
            }
        }
        SevenZError::FileOpen(io_e, ctx) => ArchiveError::io(format!("7z: {ctx}: {io_e}")),
        SevenZError::FileNotFound => ArchiveError::invalid_request("7z: file not found"),
    }
}

fn method_name(id: &[u8]) -> String {
    if id == EncoderMethod::ID_LZMA2 {
        "LZMA2".into()
    } else if id == EncoderMethod::ID_LZMA {
        "LZMA".into()
    } else if id == EncoderMethod::ID_BZIP2 {
        "BZip2".into()
    } else if id == EncoderMethod::ID_DEFLATE {
        "Deflate".into()
    } else if id == EncoderMethod::ID_COPY {
        "Copy".into()
    } else if id == EncoderMethod::ID_PPMD {
        "PPMd".into()
    } else if id == EncoderMethod::ID_AES256_SHA256 {
        "AES-256".into()
    } else if id == EncoderMethod::ID_BCJ_X86
        || id == EncoderMethod::ID_BCJ_PPC
        || id == EncoderMethod::ID_BCJ_IA64
        || id == EncoderMethod::ID_BCJ_ARM
        || id == EncoderMethod::ID_BCJ_ARM64
        || id == EncoderMethod::ID_BCJ_ARM_THUMB
        || id == EncoderMethod::ID_BCJ_SPARC
        || id == EncoderMethod::ID_BCJ_RISCV
    {
        "BCJ 过滤器".into()
    } else if id == EncoderMethod::ID_BCJ2 {
        "BCJ2 过滤器".into()
    } else if id == EncoderMethod::ID_DELTA {
        "Delta 过滤器".into()
    } else if id == EncoderMethod::ID_DEFLATE64 {
        "Deflate64".into()
    } else if id == EncoderMethod::ID_ZSTD {
        "Zstd".into()
    } else if id == EncoderMethod::ID_BROTLI {
        "Brotli".into()
    } else if id == EncoderMethod::ID_LZ4 {
        "LZ4".into()
    } else {
        let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
        format!("未知方法({hex})")
    }
}

fn unix_mode_of(entry: &sevenz_rust2::ArchiveEntry) -> Option<u32> {
    if entry.has_windows_attributes {
        Some((entry.windows_attributes >> 16) & 0xFFFF)
    } else {
        None
    }
}

fn entry_kind_of(entry: &sevenz_rust2::ArchiveEntry) -> SevenZEntryKind {
    if entry.is_anti_item {
        return SevenZEntryKind::AntiItem;
    }
    if entry.is_directory {
        return SevenZEntryKind::Directory;
    }
    let fmt = unix_mode_of(entry).unwrap_or(0) & S_IFMT;
    if fmt == S_IFLNK {
        SevenZEntryKind::Symlink
    } else if fmt != 0 && fmt != S_IFREG && fmt != S_IFDIR {
        SevenZEntryKind::Special
    } else {
        SevenZEntryKind::File
    }
}

fn check_name(name: &str) -> Result<(), ArchiveError> {
    if name.contains('\u{FFFD}') {
        return Err(ArchiveError::new(
            ArchiveErrorCode::PathRejected,
            "7z: 条目名含 U+FFFD 替换字符，安全策略拒绝猜测编码",
        ));
    }
    Ok(())
}

fn nt_time_to_unix_ms(entry: &sevenz_rust2::ArchiveEntry) -> Option<i64> {
    if !entry.has_last_modified_date {
        return None;
    }
    let ft: u64 = entry.last_modified_date.into();
    let secs = ft / 10_000_000;
    if secs < FILETIME_UNIX_DIFF_SECS {
        return None;
    }
    Some(((secs - FILETIME_UNIX_DIFF_SECS) as i64) * 1000)
}

fn raw_meta_of(entry: &sevenz_rust2::ArchiveEntry) -> RawEntryMeta {
    let kind = entry_kind_of(entry);
    RawEntryMeta {
        name: entry.name.clone(),
        size: if kind == SevenZEntryKind::File {
            entry.size
        } else {
            0
        },
        is_dir: kind == SevenZEntryKind::Directory,
        symlink: kind == SevenZEntryKind::Symlink,
        special_file: kind == SevenZEntryKind::Special,
        anti_item: kind == SevenZEntryKind::AntiItem,
    }
}

/// 读取归档元数据（仅头部，不解压内容）。
fn read_archive(
    path: &Path,
    password: Option<&str>,
    memory_limit_kb: usize,
) -> Result<Archive, ArchiveError> {
    let mut f = File::open(path).map_err(|e| ArchiveError::io(format!("open 7z: {e}")))?;
    let pw = match password {
        Some(p) => Password::from(p),
        None => Password::empty(),
    };
    Archive::read_with_memory_limit(&mut f, &pw, memory_limit_kb).map_err(|e| {
        let cancel = AtomicBool::new(false);
        classify_7z_error(&e, &cancel)
    })
}

/// 打开并列出 7z 目录。`mhe=on` 且未提供密码时返回 `password_required`；
/// 元数据中同时给出 `header_encrypted` / `encrypted` / `solid` / `methods_summary`。
pub fn open(path: &Path, password: Option<&str>) -> Result<SevenZListing, ArchiveError> {
    let file_size = fs::metadata(path)
        .map_err(|e| ArchiveError::io(format!("7z metadata: {e}")))?
        .len();

    // 先用空密码探测头部是否加密（header clear 时能成功读出元数据）。
    let header_encrypted = match read_archive(path, None, MEM_LIMIT_KB) {
        Ok(_) => false,
        Err(err) if err.code == ArchiveErrorCode::PasswordRequired => true,
        Err(err) => return Err(err),
    };
    if header_encrypted && password.is_none() {
        return Err(ArchiveError::password_required(
            "7z: 文件名已加密，需要口令才能查看目录",
        ));
    }
    let archive = read_archive(path, password, MEM_LIMIT_KB)?;

    let mut entries = Vec::with_capacity(archive.files.len());
    let mut total_uncompressed_bytes = 0u64;
    let mut any_encrypted = header_encrypted;
    for (index, entry) in archive.files.iter().enumerate() {
        check_name(&entry.name)?;
        let kind = entry_kind_of(entry);
        let encrypted = archive.is_file_encrypted(index);
        if encrypted {
            any_encrypted = true;
        }
        let size = if kind == SevenZEntryKind::File {
            entry.size
        } else {
            0
        };
        if kind == SevenZEntryKind::File {
            total_uncompressed_bytes = total_uncompressed_bytes.saturating_add(size);
        }
        let unix_mode = unix_mode_of(entry);
        entries.push(SevenZEntryInfo {
            index,
            path: entry.name.clone(),
            kind,
            size,
            encrypted,
            mtime_unix_ms: nt_time_to_unix_ms(entry),
            windows_attributes: if entry.has_windows_attributes {
                Some(entry.windows_attributes)
            } else {
                None
            },
            unix_mode,
        });
    }

    let mut methods_summary: Vec<String> = Vec::new();
    let mut slow_ppmd = false;
    for block in &archive.blocks {
        for coder in &block.coders {
            let id = coder.encoder_method_id();
            if id == EncoderMethod::ID_PPMD {
                slow_ppmd = true;
            }
            let name = method_name(id);
            if !methods_summary.contains(&name) {
                methods_summary.push(name);
            }
        }
    }

    Ok(SevenZListing {
        file_size,
        entries,
        total_uncompressed_bytes,
        encrypted: any_encrypted,
        header_encrypted,
        requires_password_for_listing: header_encrypted,
        solid: archive.is_solid,
        methods_summary,
        slow_ppmd,
    })
}

// ---------------------------------------------------------------------------
// 校验
// ---------------------------------------------------------------------------

/// 完整校验：解密/解码全部数据块并读至流尾（触发 CRC 与 AES 认证校验）。
pub fn verify(
    path: &Path,
    password: Option<&str>,
    cancel: &Arc<AtomicBool>,
    progress: ProgressFn,
) -> Result<VerifyOutcome, ArchiveError> {
    // 元数据先行：头部加密且无密码直接给出 password_required。
    let archive = read_archive(path, password, MEM_LIMIT_KB)?;
    let methods_summary: Vec<String> = {
        let mut out = Vec::new();
        for block in &archive.blocks {
            for coder in &block.coders {
                let n = method_name(coder.encoder_method_id());
                if !out.contains(&n) {
                    out.push(n);
                }
            }
        }
        out
    };
    let pw = match password {
        Some(p) => Password::from(p),
        None => Password::empty(),
    };
    let reader_file = CancelFile {
        inner: File::open(path).map_err(|e| ArchiveError::io(format!("open 7z: {e}")))?,
        flag: cancel.clone(),
    };
    let mut ar = ArchiveReader::new_with_memory_limit(reader_file, pw, MEM_LIMIT_KB)
        .map_err(|e| classify_7z_error(&e, cancel))?;

    let mut processed = 0u64;
    let mut checked = 0usize;
    let mut last_emit = Instant::now();
    let mut buf = vec![0u8; 64 * 1024];
    let mut read_err: Option<ArchiveError> = None;
    let result = ar.for_each_entries_with_decision(|entry, stream| {
        if cancel.load(Ordering::Relaxed) {
            return Err(SevenZError::from(cancel_io_error()));
        }
        if entry.is_directory || entry.is_anti_item {
            checked += 1;
            return Ok(EntryDecision::Continue);
        }
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(SevenZError::from(cancel_io_error()));
            }
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    processed = processed.saturating_add(n as u64);
                    if last_emit.elapsed() >= PROGRESS_INTERVAL {
                        last_emit = Instant::now();
                        progress(ProgressUpdate {
                            phase: "verify",
                            processed_bytes: processed,
                            total_bytes: None,
                            completed: checked as u64,
                            total: None,
                        });
                    }
                }
                Err(e) => {
                    if err_has_cancel_marker(&e) || cancel.load(Ordering::Relaxed) {
                        return Err(SevenZError::from(cancel_io_error()));
                    }
                    read_err = Some(if e.kind() == io::ErrorKind::OutOfMemory {
                        ArchiveError::new(ArchiveErrorCode::MemoryLimitExceeded, format!("7z: {e}"))
                    } else if e.kind() == io::ErrorKind::InvalidData {
                        ArchiveError::wrong_password(format!("7z: verify stream: {e}"))
                    } else {
                        ArchiveError::io(format!("7z: verify stream: {e}"))
                    });
                    return Err(SevenZError::from(cancel_io_error()));
                }
            }
        }
        checked += 1;
        Ok(EntryDecision::Continue)
    });
    if let Some(err) = read_err {
        return Err(err);
    }
    if let Err(e) = result {
        return Err(classify_7z_error(&e, cancel));
    }
    progress(ProgressUpdate {
        phase: "verify",
        processed_bytes: processed,
        total_bytes: Some(processed),
        completed: checked as u64,
        total: Some(checked as u64),
    });
    Ok(VerifyOutcome {
        integrity_level: IntegrityLevel::Crc32PerEntry,
        entries_checked: checked,
        password_used: password.is_some(),
        central_directory_only: false,
        processed_bytes: processed,
        methods_summary,
    })
}

// ---------------------------------------------------------------------------
// 提取
// ---------------------------------------------------------------------------

struct CountingStream<'a> {
    inner: &'a mut dyn Read,
    cancel: &'a AtomicBool,
    processed: &'a mut u64,
    last_emit: Instant,
    progress: ProgressFn<'a>,
}

impl Read for CountingStream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(cancel_io_error());
        }
        let n = self.inner.read(buf)?;
        if n > 0 {
            *self.processed = self.processed.saturating_add(n as u64);
            if self.last_emit.elapsed() >= PROGRESS_INTERVAL {
                self.last_emit = Instant::now();
                (self.progress)(ProgressUpdate {
                    phase: "extract",
                    processed_bytes: *self.processed,
                    total_bytes: None,
                    completed: 0,
                    total: None,
                });
            }
        }
        Ok(n)
    }
}

/// 提取全部或所选普通文件。未选条目走 `EntryDecision::Continue`（排空并校验 CRC/认证），
/// 绝不 `SkipBlock`；同名冲突按三档策略在提交前处理。
#[allow(clippy::too_many_arguments)]
pub fn extract(
    path: &Path,
    dest_dir: &Path,
    password: Option<&str>,
    selected: &[String],
    conflict: ConflictMode,
    cancel: &Arc<AtomicBool>,
    policy: &SafePolicy,
    progress: ProgressFn,
) -> Result<ExtractOutcome, ArchiveError> {
    fs::create_dir_all(dest_dir).map_err(|e| ArchiveError::io(format!("create dest: {e}")))?;
    let selected_set: Option<HashSet<String>> = if selected.is_empty() {
        None
    } else {
        if selected.len() > 100_000 {
            return Err(ArchiveError::invalid_request("too many selected members"));
        }
        let mut set = HashSet::new();
        for name in selected {
            if name.is_empty() || name.len() > 4096 || !set.insert(name.clone()) {
                return Err(ArchiveError::invalid_request("invalid selected member"));
            }
        }
        Some(set)
    };
    let mut found_selected: HashSet<String> = HashSet::new();

    // 第一步：只读元数据做全量预检。
    let archive = read_archive(path, password, MEM_LIMIT_KB)?;
    for entry in &archive.files {
        check_name(&entry.name)?;
    }
    let metas: Vec<RawEntryMeta> = archive.files.iter().map(raw_meta_of).collect();
    let (dest_canon, planned) =
        preflight_plan(&metas, dest_dir, policy).map_err(ArchiveError::from)?;
    drop(archive);

    let mut by_name: HashMap<String, usize> = HashMap::with_capacity(planned.len());
    for (i, p) in planned.iter().enumerate() {
        by_name.insert(p.original_name.clone(), i);
    }

    let staging = StagingArea::create(dest_dir).map_err(ArchiveError::from)?;
    let staging_canon = staging.canon.clone();
    let mut budget = LiveBudget::new(policy.max_total_bytes);
    let mut processed = 0u64;
    let mut staged_items: Vec<StagedFileItem> = Vec::new();
    let mut staged_sizes: Vec<u64> = Vec::new();
    let mut seen_plan_idx: HashSet<usize> = HashSet::new();
    let mut write_err: Option<ArchiveError> = None;

    let pw = match password {
        Some(p) => Password::from(p),
        None => Password::empty(),
    };
    let reader_file = CancelFile {
        inner: File::open(path).map_err(|e| ArchiveError::io(format!("open 7z: {e}")))?,
        flag: cancel.clone(),
    };
    let mut ar = ArchiveReader::new_with_memory_limit(reader_file, pw, MEM_LIMIT_KB)
        .map_err(|e| classify_7z_error(&e, cancel))?;

    let iter_res = ar.for_each_entries_with_decision(|entry, stream| {
        if cancel.load(Ordering::Relaxed) {
            return Err(SevenZError::from(cancel_io_error()));
        }
        if let Err(err) = check_name(&entry.name) {
            write_err = Some(err);
            return Err(SevenZError::from(cancel_io_error()));
        }
        let plan_idx_opt = by_name.get(&entry.name).copied().or_else(|| {
            let trimmed = entry.name.trim_end_matches('/');
            planned
                .iter()
                .position(|p| p.original_name.trim_end_matches('/') == trimmed)
        });
        let Some(my_idx) = plan_idx_opt else {
            return Ok(EntryDecision::Continue);
        };
        if !seen_plan_idx.insert(my_idx) {
            write_err = Some(ArchiveError::corrupted(format!(
                "7z: duplicate entry name {}",
                entry.name
            )));
            return Err(SevenZError::from(cancel_io_error()));
        }
        let plan = &planned[my_idx];
        if plan.kind != PlannedKind::File {
            return Ok(EntryDecision::Continue);
        }
        if let Some(set) = &selected_set {
            if !set.contains(&plan.original_name) {
                return Ok(EntryDecision::Continue);
            }
            found_selected.insert(plan.original_name.clone());
        }
        let mut counting = CountingStream {
            inner: stream,
            cancel,
            processed: &mut processed,
            last_emit: Instant::now(),
            progress,
        };
        match write_staged_file(
            &staging_canon,
            &plan.components,
            &mut counting,
            plan.size,
            None,
            cancel,
            &mut budget,
            policy,
        ) {
            Ok(n) => {
                staged_sizes.push(n);
                staged_items.push(StagedFileItem {
                    components: plan.components.clone(),
                    display_name: plan.original_name.clone(),
                });
            }
            Err(err) => {
                write_err = Some(match err {
                    ExtractError::Cancelled => ArchiveError::cancelled(),
                    other => other.into(),
                });
                return Err(SevenZError::from(cancel_io_error()));
            }
        }
        Ok(EntryDecision::Continue)
    });

    if let Some(err) = write_err {
        return Err(err);
    }
    if let Err(e) = iter_res {
        return Err(classify_7z_error(&e, cancel));
    }
    if let Some(set) = &selected_set {
        for name in set {
            if !found_selected.contains(name) {
                return Err(ArchiveError::invalid_request(format!(
                    "selected member not a regular file or not found: {name}"
                )));
            }
        }
    }

    // 计划中的提示项：symlink / special / anti-item（仅全部提取模式）。
    let mut warnings: Vec<ArchiveWarning> = Vec::new();
    let mut dir_plans: Vec<(Vec<String>, String)> = Vec::new();
    if selected_set.is_none() {
        for p in &planned {
            match p.kind {
                PlannedKind::Dir => dir_plans.push((p.components.clone(), p.original_name.clone())),
                PlannedKind::SkipSymlink => {
                    warnings.push(ArchiveWarning::skipped_symlink(p.original_name.clone()))
                }
                PlannedKind::SkipSpecial => {
                    warnings.push(ArchiveWarning::skipped_special(p.original_name.clone()))
                }
                PlannedKind::SkipAntiItem => {
                    warnings.push(ArchiveWarning::skipped_anti_item(p.original_name.clone()))
                }
                _ => {}
            }
        }
    }

    // 提交前同名冲突策略。
    if conflict == ConflictMode::FailAndRollback {
        let mut conflicts = scan_target_conflicts(&dest_canon, &staged_items);
        for (comps, name) in &dir_plans {
            let target = comps.iter().fold(dest_canon.clone(), |mut acc, c| {
                acc.push(c);
                acc
            });
            if let Ok(md) = fs::symlink_metadata(&target) {
                if md.file_type().is_symlink() || !md.is_dir() {
                    conflicts.push(format!("{name} (目录路径被占用)"));
                }
            }
        }
        conflicts.sort();
        conflicts.dedup();
        if !conflicts.is_empty() {
            let mut err = ArchiveError::new(
                ArchiveErrorCode::TargetConflicts,
                "target conflicts detected before commit",
            );
            err.conflict_paths = conflicts;
            return Err(err);
        }
    }

    let summary = commit_staged_batch(&staging_canon, &dest_canon, &staged_items, conflict.into())
        .map_err(ArchiveError::from)?;
    staging.close();

    let mut extracted: Vec<ExtractedItem> = Vec::new();
    for (i, item) in staged_items.iter().enumerate() {
        if summary
            .skipped_existing
            .iter()
            .any(|s| s == &item.display_name)
        {
            continue;
        }
        extracted.push(ExtractedItem {
            path: item.display_name.trim_end_matches('/').to_string(),
            kind: "file",
            bytes: *staged_sizes.get(i).unwrap_or(&0),
        });
    }
    for (comps, name) in &dir_plans {
        let _created = ensure_dir_safe(&dest_canon, comps)?;
        extracted.push(ExtractedItem {
            path: name.trim_end_matches('/').to_string(),
            kind: "directory",
            bytes: 0,
        });
    }
    progress(ProgressUpdate {
        phase: "extract",
        processed_bytes: processed,
        total_bytes: Some(processed),
        completed: extracted.len() as u64,
        total: Some((staged_items.len() + dir_plans.len()) as u64),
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

struct PackCountingReader<'a> {
    inner: File,
    cancel: Arc<AtomicBool>,
    processed: Arc<AtomicU64>,
    last_emit: Arc<Mutex<Instant>>,
    progress: ProgressFn<'a>,
}

impl Read for PackCountingReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("opakt-cancelled"));
        }
        let n = self.inner.read(buf)?;
        if n > 0 {
            let total = self
                .processed
                .fetch_add(n as u64, Ordering::Relaxed)
                .saturating_add(n as u64);
            let mut guard = match self.last_emit.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            if guard.elapsed() >= PROGRESS_INTERVAL {
                *guard = Instant::now();
                drop(guard);
                (self.progress)(ProgressUpdate {
                    phase: "pack",
                    processed_bytes: total,
                    total_bytes: None,
                    completed: 0,
                    total: None,
                });
            }
        }
        Ok(n)
    }
}

fn build_methods(
    spec: &SevenZCreateSpec,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<EncoderConfiguration>, ArchiveError> {
    let level = spec.level.unwrap_or(1).clamp(1, 7) as u32;
    // LZMA2 默认字典 16 MiB（可选 1/4/8/16/32/64）。
    let dict = spec.dict_size.unwrap_or(16 * 1024 * 1024);
    let compression = match spec.method {
        SevenZCreateMethod::Lzma2 => {
            let mut cfg = Lzma2Options::from_level(level);
            cfg.set_dictionary_size(dict);
            cfg.set_cancellation(cancel.clone());
            EncoderConfiguration::new(EncoderMethod::LZMA2).with_options(EncoderOptions::Lzma2(cfg))
        }
        SevenZCreateMethod::Lzma => {
            let mut cfg = LzmaOptions::from_level(level);
            cfg.set_dictionary_size(dict);
            EncoderConfiguration::new(EncoderMethod::LZMA).with_options(EncoderOptions::Lzma(cfg))
        }
        SevenZCreateMethod::Bzip2 => EncoderConfiguration::new(EncoderMethod::BZIP2)
            .with_options(EncoderOptions::Bzip2(Bzip2Options::from_level(level))),
        SevenZCreateMethod::Deflate => EncoderConfiguration::new(EncoderMethod::DEFLATE)
            .with_options(EncoderOptions::Deflate(DeflateOptions::from_level(level))),
        SevenZCreateMethod::Copy => EncoderConfiguration::new(EncoderMethod::COPY),
    };
    let mut methods = Vec::with_capacity(2);
    if let Some(password) = &spec.password {
        if !password.is_empty() {
            methods.push(EncoderConfiguration::from(AesEncoderOptions::new(
                Password::from(password.as_str()),
            )));
        }
    }
    methods.push(compression);
    Ok(methods)
}

fn write_error_is_cancel(err: &SevenZError, cancel: &AtomicBool) -> bool {
    if cancel.load(Ordering::Relaxed) {
        return true;
    }
    match err {
        SevenZError::Io(io_e, _) | SevenZError::MaybeBadPassword(io_e) => {
            err_has_cancel_marker(io_e)
        }
        other => format!("{other:?}").contains("EncoderCancelled"),
    }
}

/// 新建 7z：默认级别 L1；AES-256 可选同时加密文件名（`encrypt_header`，默认开启语义由上层传入）；
/// 可选固实压缩（`solid`）。临时 `.tmp` 写完后原子不覆盖发布。
pub fn create(
    out_path: &Path,
    sources: &[(PathBuf, String)],
    spec: &SevenZCreateSpec,
    cancel: &Arc<AtomicBool>,
    progress: ProgressFn,
) -> Result<SevenZCreateOutcome, ArchiveError> {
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
    let _password_guard: Option<Zeroizing<String>> =
        spec.password.as_ref().map(|p| Zeroizing::new(p.clone()));
    let methods = build_methods(spec, cancel)?;

    let stem = out_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("archive.7z");
    let tmp_path = tmp_output_path(parent, stem);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|e| ArchiveError::io(format!("create tmp output: {e}")))?;
    let mut guard = TempOutGuard {
        path: tmp_path.clone(),
        published: false,
    };
    let mut writer = match ArchiveWriter::new(file) {
        Ok(w) => w,
        Err(e) => {
            let c = AtomicBool::new(cancel.load(Ordering::Relaxed));
            return Err(classify_7z_error(&e, &c));
        }
    };
    writer.set_content_methods(methods);
    writer.set_encrypt_header(spec.password.is_some() && spec.encrypt_header);

    let total = walked.total_bytes;
    let processed = Arc::new(AtomicU64::new(0));
    let last_emit = Arc::new(Mutex::new(Instant::now()));
    let mut entry_count = 0usize;
    let build_result: Result<(), ArchiveError> = (|| {
        if spec.solid {
            // 目录条目先单独写入（不参与固实块），再一次性固实写入全部普通文件。
            for item in &walked.items {
                if !item.is_dir {
                    continue;
                }
                if cancel.load(Ordering::Relaxed) {
                    return Err(ArchiveError::cancelled());
                }
                let mut name = item.archive_path.clone();
                if !name.ends_with('/') {
                    name.push('/');
                }
                writer
                    .push_archive_entry::<File>(
                        sevenz_rust2::ArchiveEntry::new_directory(&name),
                        None,
                    )
                    .map_err(|e| {
                        if write_error_is_cancel(&e, cancel) {
                            ArchiveError::cancelled()
                        } else {
                            let c = AtomicBool::new(false);
                            classify_7z_error(&e, &c)
                        }
                    })?;
                entry_count += 1;
            }
            let mut entries = Vec::new();
            let mut readers = Vec::new();
            for item in &walked.items {
                if item.is_dir {
                    continue;
                }
                if cancel.load(Ordering::Relaxed) {
                    return Err(ArchiveError::cancelled());
                }
                let mut entry = sevenz_rust2::ArchiveEntry::from_path(
                    &item.full_path,
                    item.archive_path.clone(),
                );
                entry.name = item.archive_path.clone();
                let f = File::open(&item.full_path)
                    .map_err(|e| ArchiveError::io(format!("open source: {e}")))?;
                let counting = PackCountingReader {
                    inner: f,
                    cancel: cancel.clone(),
                    processed: processed.clone(),
                    last_emit: last_emit.clone(),
                    progress,
                };
                entries.push(entry);
                readers.push(SourceReader::new(counting));
                entry_count += 1;
            }
            if !entries.is_empty() {
                writer.push_archive_entries(entries, readers).map_err(|e| {
                    if write_error_is_cancel(&e, cancel) {
                        ArchiveError::cancelled()
                    } else {
                        let c = AtomicBool::new(false);
                        classify_7z_error(&e, &c)
                    }
                })?;
            }
        } else {
            for item in &walked.items {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ArchiveError::cancelled());
                }
                if item.is_dir {
                    let mut name = item.archive_path.clone();
                    if !name.ends_with('/') {
                        name.push('/');
                    }
                    writer
                        .push_archive_entry::<File>(
                            sevenz_rust2::ArchiveEntry::new_directory(&name),
                            None,
                        )
                        .map_err(|e| {
                            if write_error_is_cancel(&e, cancel) {
                                ArchiveError::cancelled()
                            } else {
                                let c = AtomicBool::new(false);
                                classify_7z_error(&e, &c)
                            }
                        })?;
                    entry_count += 1;
                    continue;
                }
                let mut entry = sevenz_rust2::ArchiveEntry::from_path(
                    &item.full_path,
                    item.archive_path.clone(),
                );
                entry.name = item.archive_path.clone();
                let f = File::open(&item.full_path)
                    .map_err(|e| ArchiveError::io(format!("open source: {e}")))?;
                let counting = PackCountingReader {
                    inner: f,
                    cancel: cancel.clone(),
                    processed: processed.clone(),
                    last_emit: last_emit.clone(),
                    progress,
                };
                writer
                    .push_archive_entry(entry, Some(counting))
                    .map_err(|e| {
                        if write_error_is_cancel(&e, cancel) {
                            ArchiveError::cancelled()
                        } else {
                            let c = AtomicBool::new(false);
                            classify_7z_error(&e, &c)
                        }
                    })?;
                entry_count += 1;
            }
        }
        Ok(())
    })();
    if let Err(err) = build_result {
        // 取消/失败：不调用 finish，丢弃 writer，由 guard 删除 .tmp。
        drop(writer);
        return Err(err);
    }
    let finished = match writer.finish() {
        Ok(f) => f,
        Err(e) => {
            if cancel.load(Ordering::Relaxed) {
                return Err(ArchiveError::cancelled());
            }
            return Err(ArchiveError::io(format!("7z finish: {e}")));
        }
    };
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
    let processed_total = processed.load(Ordering::Relaxed);
    progress(ProgressUpdate {
        phase: "pack",
        processed_bytes: processed_total,
        total_bytes: Some(total),
        completed: entry_count as u64,
        total: Some(walked.items.len() as u64),
    });
    let level = spec.level.unwrap_or(1);
    let codec_label = match spec.method {
        SevenZCreateMethod::Lzma2 => format!(
            "LZMA2（级别 {level}，字典 {} MiB）",
            spec.dict_size.unwrap_or(16 * 1024 * 1024) / (1024 * 1024)
        ),
        SevenZCreateMethod::Lzma => format!(
            "LZMA（级别 {level}，字典 {} MiB）",
            spec.dict_size.unwrap_or(16 * 1024 * 1024) / (1024 * 1024)
        ),
        SevenZCreateMethod::Bzip2 => format!("BZip2（级别 {level}）"),
        SevenZCreateMethod::Deflate => format!("Deflate（级别 {level}）"),
        SevenZCreateMethod::Copy => "仅存储（Copy）".to_string(),
    };
    Ok(SevenZCreateOutcome {
        output_bytes,
        logical_input_bytes: walked.total_bytes,
        entry_count,
        skipped_items: walked.skipped.iter().map(skipped_warning).collect(),
        codec_label,
        plaintext: spec.password.is_none(),
    })
}

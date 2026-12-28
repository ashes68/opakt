//! Opakt RAR 只读适配器：支持 RAR4 / RAR5 的浏览、校验与提取（不新建、不修改）。
//!
//! 安全约束（与多格式安全管线一致）：
//! - 仅使用纯 Rust `unrar-rs`（`crypto-rust`，零 C 依赖），不调用外部命令行工具；
//! - 条目名先经 `unrar-rs` 路径净化，再走统一的 `IncrementalPreflight` 与 Staging 事务；
//! - 符号链接/硬链接条目一律跳过并在报告中提示，不还原链接；
//! - 提取采用流式解码 + 暂存文件，校验失败/取消不会留下半截文件；
//! - 多卷分卷 RAR 暂不支持，遇到时返回 `incomplete_archive`。

use opakt_archive_core::safe_pipe::{
    cancel_io_error, commit_staged_batch, scan_target_conflicts, write_staged_file, ExtractError,
    IncrementalPreflight, LiveBudget, PlannedKind, RawEntryMeta, SafePolicy, StagedFileItem,
    StagingArea,
};
use opakt_archive_core::{
    ensure_dir_safe, ArchiveError, ArchiveErrorCode, ArchiveWarning, ConflictMode, ExtractOutcome,
    ExtractedItem, IntegrityLevel, ProgressFn, ProgressUpdate, VerifyOutcome,
};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use unrar_rs::{ArchiveFormat, CompressionMethod, Limits, RarArchive, RarError};

pub const FORMAT_ID: &str = "rar";
pub const FORMAT_LABEL: &str = "RAR 压缩包";
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);
const PIPE_CHUNKS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RarEntryKind {
    File,
    Directory,
    Link,
}

#[derive(Debug, Clone)]
pub struct RarEntryInfo {
    pub index: usize,
    pub path: String,
    pub kind: RarEntryKind,
    pub size: u64,
    pub compressed_size: u64,
    pub encrypted: bool,
    pub method: Option<String>,
    pub mtime_unix_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct RarListing {
    pub file_size: u64,
    /// "RAR5" / "RAR4" / "RAR1.4"
    pub version: String,
    pub entries: Vec<RarEntryInfo>,
    pub total_uncompressed_bytes: u64,
    pub encrypted: bool,
    pub header_encrypted: bool,
    pub requires_password_for_listing: bool,
    pub solid: bool,
    pub methods_summary: Vec<String>,
    pub has_recovery_record: bool,
}

fn version_label(format: ArchiveFormat) -> &'static str {
    match format {
        ArchiveFormat::Rar5 => "RAR5",
        ArchiveFormat::Rar4 => "RAR4",
        ArchiveFormat::Rar14 => "RAR1.4",
    }
}

fn method_label(method: CompressionMethod) -> &'static str {
    match method {
        CompressionMethod::Store => "Store",
        CompressionMethod::Fastest => "最快",
        CompressionMethod::Fast => "较快",
        CompressionMethod::Normal => "标准",
        CompressionMethod::Good => "较好",
        CompressionMethod::Best => "最佳",
        CompressionMethod::Unknown(_) => "未知方法",
    }
}

fn system_time_to_unix_ms(t: Option<SystemTime>) -> Option<i64> {
    t.and_then(|v| v.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok())
}

fn map_rar_error(err: RarError, password_given: bool) -> ArchiveError {
    match err {
        RarError::EncryptedArchive | RarError::EncryptedMember { .. } => {
            if password_given {
                ArchiveError::wrong_password("rar: encrypted member/header rejected")
            } else {
                ArchiveError::password_required("rar: password required")
            }
        }
        RarError::InvalidPassword | RarError::WrongPassword { .. } => {
            ArchiveError::wrong_password("rar: wrong password")
        }
        RarError::ResourceLimit { .. }
        | RarError::AllocationFailed { .. }
        | RarError::DictionaryTooLarge { .. }
        | RarError::WindowAllocatorFailed { .. } => {
            ArchiveError::new(ArchiveErrorCode::MemoryLimitExceeded, "rar: resource limit")
        }
        RarError::CorruptArchive { detail } => ArchiveError::corrupted(format!("rar: {detail}")),
        RarError::BlockHeaderChecksumMismatch { .. }
        | RarError::HeaderCrcMismatch { .. }
        | RarError::DataCrcMismatch { .. }
        | RarError::PackedDataCrcMismatch { .. }
        | RarError::Blake2Mismatch { .. }
        | RarError::PackedDataBlake2Mismatch { .. }
        | RarError::InvalidVint { .. }
        | RarError::InvalidHuffmanTable => ArchiveError::corrupted("rar: checksum/header invalid"),
        RarError::TruncatedHeader { .. }
        | RarError::TruncatedData { .. }
        | RarError::MissingVolume { .. }
        | RarError::VolumeProviderRequired { .. } => {
            ArchiveError::incomplete("rar: truncated or multi-volume archive")
        }
        RarError::UnsupportedCompression { .. }
        | RarError::UnsupportedEncryption { .. }
        | RarError::UnsupportedEncryptionKdf { .. }
        | RarError::UnsupportedFilter { .. }
        | RarError::UnsupportedFormat { .. }
        | RarError::InvalidSignature => {
            ArchiveError::unsupported("rar: unsupported feature or algorithm")
        }
        RarError::UnsafeLinkTarget { .. } | RarError::UnsupportedLinkType { .. } => {
            ArchiveError::new(ArchiveErrorCode::PathRejected, "rar: unsafe link target")
        }
        RarError::MemberNotFound { .. } | RarError::MemberIndexOutOfRange { .. } => {
            ArchiveError::invalid_request("rar: member not found")
        }
        RarError::Io(e) => ArchiveError::io(format!("rar io: {e}")),
        other => ArchiveError::internal(format!("rar: {other}")),
    }
}

fn open_archive(path: &Path, password: Option<&str>) -> Result<RarArchive, ArchiveError> {
    let file_size = fs::metadata(path)
        .map_err(|e| ArchiveError::io(format!("rar metadata: {e}")))?
        .len();
    // 仅含 7/8 字节签名的截断文件：unrar-rs 会宽容地当成空归档，必须提前拒绝。
    if file_size < 20 {
        return Err(ArchiveError::incomplete("rar: truncated archive header"));
    }
    let file = File::open(path).map_err(|e| ArchiveError::io(format!("open rar: {e}")))?;
    let pw = password.filter(|p| !p.is_empty());
    let password_given = pw.is_some();
    let mut archive = match pw {
        Some(p) => RarArchive::open_with_password(file, p),
        None => RarArchive::open(file),
    }
    .map_err(|e| map_rar_error(e, password_given))?;
    archive.set_limits(Limits::default());
    archive.set_verify(true);
    if let Some(p) = pw {
        archive.set_password(p);
    }
    let meta = archive.metadata();
    let volume_count = meta.volume_count.unwrap_or(1);
    if archive.more_volumes() || volume_count > 1 || archive.present_volumes().len() > 1 {
        return Err(ArchiveError::incomplete(
            "rar: multi-volume archives are not supported in this build",
        ));
    }
    Ok(archive)
}

fn build_listing(archive: &RarArchive, file_size: u64) -> RarListing {
    let meta = archive.metadata();
    let version = version_label(meta.format).to_string();
    let header_encrypted = meta.is_encrypted;
    let mut entries = Vec::new();
    let mut total_uncompressed_bytes = 0u64;
    let mut any_encrypted = header_encrypted;
    let mut methods: Vec<String> = Vec::new();
    for (index, info) in archive.entries().enumerate() {
        let kind = if info.is_directory {
            RarEntryKind::Directory
        } else if info.is_symlink || info.is_hardlink {
            RarEntryKind::Link
        } else {
            RarEntryKind::File
        };
        let size = if kind == RarEntryKind::File {
            info.unpacked_size.unwrap_or(0)
        } else {
            0
        };
        if kind == RarEntryKind::File {
            total_uncompressed_bytes = total_uncompressed_bytes.saturating_add(size);
        }
        let encrypted = info.is_encrypted || header_encrypted;
        any_encrypted |= encrypted;
        let method = if kind == RarEntryKind::File {
            let label = format!("{} · {}", version, method_label(info.compression.method));
            if !methods.contains(&label) {
                methods.push(label.clone());
            }
            Some(label)
        } else {
            None
        };
        entries.push(RarEntryInfo {
            index,
            path: info.name,
            kind,
            size,
            compressed_size: info.compressed_size,
            encrypted,
            method,
            mtime_unix_ms: system_time_to_unix_ms(info.mtime),
        });
    }
    let mut methods_summary = vec![version.clone()];
    if meta.is_solid {
        methods_summary.push("固实压缩".to_string());
    }
    if any_encrypted {
        methods_summary.push("RAR 加密".to_string());
    }
    RarListing {
        file_size,
        version,
        entries,
        total_uncompressed_bytes,
        encrypted: any_encrypted,
        header_encrypted,
        requires_password_for_listing: header_encrypted,
        solid: meta.is_solid,
        methods_summary,
        has_recovery_record: meta.has_recovery_record,
    }
}

/// 读取 RAR 目录（加密头且未提供口令时返回 `password_required`）。
pub fn open(path: &Path, password: Option<&str>) -> Result<RarListing, ArchiveError> {
    let file_size = fs::metadata(path)
        .map_err(|e| ArchiveError::io(format!("rar metadata: {e}")))?
        .len();
    let archive = open_archive(path, password)?;
    Ok(build_listing(&archive, file_size))
}

struct SinkWriter<'a> {
    cancel: &'a AtomicBool,
    processed: &'a mut u64,
    completed: &'a mut u64,
    last_emit: Instant,
    progress: ProgressFn<'a>,
}

impl Write for SinkWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(cancel_io_error());
        }
        *self.processed = self.processed.saturating_add(buf.len() as u64);
        if self.last_emit.elapsed() >= PROGRESS_INTERVAL {
            self.last_emit = Instant::now();
            (self.progress)(ProgressUpdate {
                phase: "verify",
                processed_bytes: *self.processed,
                total_bytes: None,
                completed: *self.completed,
                total: None,
            });
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 完整校验：按归档顺序逐条解码所有普通文件并由 unrar-rs 校验 CRC32/BLAKE2sp；
/// 不还原链接，不落盘。取消时尽快返回 `cancelled`。
pub fn verify(
    path: &Path,
    password: Option<&str>,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<VerifyOutcome, ArchiveError> {
    let password_given = password.is_some_and(|p| !p.is_empty());
    let mut archive = open_archive(path, password)?;
    let entry_count = archive.len();
    let mut processed = 0u64;
    let mut checked = 0u64;
    let solid = archive.is_solid();
    for index in 0..entry_count {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::cancelled());
        }
        let Some(info) = archive.member_info(index) else {
            continue;
        };
        let is_link = info.is_symlink || info.is_hardlink;
        if info.is_directory || is_link {
            if solid && !info.is_directory && is_link {
                // 固实归档里链接条目可能依赖前序字典；按顺序消费但不还原。
                let _ = archive
                    .by_index(index)
                    .and_then(|e| e.skip())
                    .map_err(|e| map_rar_error(e, password_given))?;
            }
            continue;
        }
        let mut sink = SinkWriter {
            cancel,
            processed: &mut processed,
            completed: &mut checked,
            last_emit: Instant::now(),
            progress,
        };
        let copy_res = archive
            .by_index(index)
            .and_then(|entry| entry.copy_to(&mut sink));
        match copy_res {
            Ok(_bytes) => {
                checked += 1;
            }
            Err(err) => {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ArchiveError::cancelled());
                }
                return Err(map_rar_error(err, password_given));
            }
        }
    }
    progress(ProgressUpdate {
        phase: "verify",
        processed_bytes: processed,
        total_bytes: Some(processed),
        completed: checked,
        total: Some(checked),
    });
    Ok(VerifyOutcome {
        integrity_level: IntegrityLevel::Crc32PerEntry,
        entries_checked: checked as usize,
        password_used: password_given,
        central_directory_only: false,
        processed_bytes: processed,
        methods_summary: vec![version_label(archive.format()).to_string()],
    })
}

// ---------------------------------------------------------------------------
// 提取：流式解码通过有界通道送入统一 SafeExtractor 暂存管道
// ---------------------------------------------------------------------------

struct ChannelWriter<'a> {
    tx: SyncSender<Vec<u8>>,
    cancel: &'a AtomicBool,
}

impl Write for ChannelWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(cancel_io_error());
        }
        if buf.is_empty() {
            return Ok(0);
        }
        self.tx
            .send(buf.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "opakt rar pipe closed"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct ChannelReader<'a> {
    rx: Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
    cancel: &'a AtomicBool,
}

impl io::Read for ChannelReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(cancel_io_error());
        }
        loop {
            if self.pos < self.buf.len() {
                let n = (self.buf.len() - self.pos).min(out.len());
                out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                return Ok(n);
            }
            match self.rx.recv() {
                Ok(chunk) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    self.buf = chunk;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn extract_entry_via_pipe(
    archive: &mut RarArchive,
    index: usize,
    declared_size: u64,
    components: &[String],
    staging_canon: &Path,
    cancel: &AtomicBool,
    budget: &mut LiveBudget,
    policy: &SafePolicy,
    password_given: bool,
) -> Result<u64, ArchiveError> {
    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(PIPE_CHUNKS);
    let (write_res, rar_res) = std::thread::scope(|scope| {
        let handle = scope.spawn(move || -> Result<(), RarError> {
            let entry = archive.by_index(index)?;
            let mut writer = ChannelWriter { tx, cancel };
            entry.copy_to(&mut writer).map(|_| ())
        });
        let write_res = {
            let mut reader = ChannelReader {
                rx,
                buf: Vec::new(),
                pos: 0,
                cancel,
            };
            write_staged_file(
                staging_canon,
                components,
                &mut reader,
                declared_size,
                None,
                cancel,
                budget,
                policy,
            )
        };
        let rar_res = match handle.join() {
            Ok(result) => result,
            Err(_) => Err(RarError::Internal {
                detail: "rar decoder thread panicked".to_string(),
            }),
        };
        (write_res, rar_res)
    });

    if cancel.load(Ordering::Relaxed) {
        return Err(ArchiveError::cancelled());
    }
    match (write_res, rar_res) {
        (Ok(written), Ok(())) => Ok(written),
        (Err(ExtractError::Cancelled), _) => Err(ArchiveError::cancelled()),
        // 写入端因为解码线程断流而报截断/IO 时，优先暴露真实的 RAR 解码/校验错误。
        (Err(w), Err(r))
            if matches!(w, ExtractError::TruncatedEntry { .. } | ExtractError::Io(_)) =>
        {
            let _ = w;
            Err(map_rar_error(r, password_given))
        }
        (Err(e), _) => Err(map_extract_error(&e)),
        (Ok(_), Err(r)) => Err(map_rar_error(r, password_given)),
    }
}

fn map_extract_error(e: &ExtractError) -> ArchiveError {
    match e {
        ExtractError::QuotaExceeded { .. } => ArchiveError::new(
            ArchiveErrorCode::QuotaExceeded,
            "rar extract quota exceeded",
        ),
        ExtractError::UnsafeParentLink { .. } => ArchiveError::new(
            ArchiveErrorCode::ReparseEscapeBlocked,
            "rar extract unsafe parent link",
        ),
        ExtractError::AlreadyExists { .. } => {
            ArchiveError::new(ArchiveErrorCode::ExistsNoOverwrite, "rar target exists")
        }
        ExtractError::DiskFullOrLowSpace { .. } => ArchiveError::new(
            ArchiveErrorCode::InsufficientDiskSpace,
            "rar extract insufficient disk space",
        ),
        ExtractError::Cancelled => ArchiveError::cancelled(),
        ExtractError::CrcMismatch { .. } => ArchiveError::corrupted("rar extract crc mismatch"),
        ExtractError::TruncatedEntry { .. } => ArchiveError::corrupted("rar extract truncated"),
        ExtractError::Io(_) => ArchiveError::io("rar extract io error"),
    }
}

fn warning_for_plan(path: &str, kind: PlannedKind) -> Option<ArchiveWarning> {
    match kind {
        PlannedKind::SkipSymlink => Some(ArchiveWarning::skipped_symlink(path.to_string())),
        PlannedKind::SkipSpecial => Some(ArchiveWarning::skipped_special(path.to_string())),
        PlannedKind::SkipAntiItem => Some(ArchiveWarning::skipped_anti_item(path.to_string())),
        _ => None,
    }
}

/// 流式单遍安全提取。全部条目（`selected` 为空）或所选普通文件。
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

    let password_given = password.is_some_and(|p| !p.is_empty());
    let mut archive = open_archive(path, password)?;
    let solid = archive.is_solid();
    let entry_count = archive.len();

    let mut inc = IncrementalPreflight::new(dest_dir, policy).map_err(ArchiveError::from)?;
    let staging = StagingArea::create(dest_dir).map_err(ArchiveError::from)?;
    let dest_canon = staging.dest_canon().to_path_buf();
    let staging_canon = staging.canon.clone();
    let mut budget = LiveBudget::new(policy.max_total_bytes);
    let mut processed = 0u64;
    let mut warnings: Vec<ArchiveWarning> = Vec::new();
    let mut staged_items: Vec<StagedFileItem> = Vec::new();
    let mut staged_sizes: Vec<u64> = Vec::new();
    let mut dir_plans: Vec<Vec<String>> = Vec::new();
    let mut dir_names: Vec<String> = Vec::new();

    let extract_result: Result<(), ArchiveError> = (|| {
        for index in 0..entry_count {
            if cancel.load(Ordering::Relaxed) {
                return Err(ArchiveError::cancelled());
            }
            let Some(info) = archive.member_info(index) else {
                continue;
            };
            let is_link = info.is_symlink || info.is_hardlink;
            let is_dir = info.is_directory;
            let is_file = !is_dir && !is_link;
            if is_file && info.unpacked_size.is_none() {
                return Err(ArchiveError::incomplete(
                    "rar: member size unknown (truncated or split archive)",
                ));
            }
            let size = if is_file {
                info.unpacked_size.unwrap_or(0)
            } else {
                0
            };
            let meta = RawEntryMeta {
                name: info.name.clone(),
                size,
                is_dir,
                symlink: is_link,
                special_file: false,
                anti_item: false,
            };
            let plan_idx = inc.check_one(&meta).map_err(ArchiveError::from)?;
            let plan = inc.planned()[plan_idx].clone();
            match plan.kind {
                PlannedKind::File => {
                    let want = selected_set
                        .as_ref()
                        .is_none_or(|set| set.contains(&plan.original_name));
                    if !want {
                        if solid {
                            // 固实归档必须按索引顺序推进解码状态；只丢弃未选中的成员输出。
                            archive
                                .by_index(index)
                                .and_then(|e| e.skip())
                                .map_err(|e| map_rar_error(e, password_given))?;
                        }
                        continue;
                    }
                    if selected_set.is_some() {
                        found_selected.insert(plan.original_name.clone());
                    }
                    let written = extract_entry_via_pipe(
                        &mut archive,
                        index,
                        plan.size,
                        &plan.components,
                        &staging_canon,
                        cancel,
                        &mut budget,
                        policy,
                        password_given,
                    )?;
                    processed = processed.saturating_add(written);
                    staged_sizes.push(written);
                    staged_items.push(StagedFileItem {
                        components: plan.components.clone(),
                        display_name: plan.original_name.clone(),
                    });
                }
                PlannedKind::Dir => {
                    if selected_set.is_none() {
                        dir_plans.push(plan.components.clone());
                        dir_names.push(plan.original_name.clone());
                    }
                }
                other => {
                    if selected_set.is_none() {
                        if let Some(w) = warning_for_plan(&plan.original_name, other) {
                            warnings.push(w);
                        }
                    }
                }
            }
        }
        Ok(())
    })();
    extract_result?;

    if let Some(set) = &selected_set {
        for name in set {
            if !found_selected.contains(name) {
                return Err(ArchiveError::invalid_request(format!(
                    "selected member not a regular file or not found: {name}"
                )));
            }
        }
    }

    if conflict == ConflictMode::FailAndRollback {
        let mut conflicts = scan_target_conflicts(&dest_canon, &staged_items);
        for (comps, name) in dir_plans.iter().zip(dir_names.iter()) {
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
                "rar target conflicts detected before commit",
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
    for (comps, name) in dir_plans.iter().zip(dir_names.iter()) {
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

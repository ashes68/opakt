//! Opakt TAR 家族适配器：`.tar` / `.tar.gz` / `.tar.xz` / `.tar.zst` / `.tar.bz2`。
//!
//! 关键约束（来自《Opakt 多格式支持架构与安全设计 v1.1》）：
//! - TAR 家族不支持密码加密：需要加密请选 Pakt / 7z / ZIP(AES-256)；
//! - 条目名必须为合法 UTF-8，绝不猜测编码；
//! - 流式单遍提取：IncrementalPreflight + Staging 全或无事务 + 提交前冲突策略；
//! - TAR 迭代结束后必须排空外层流至 EOF 以触发 gzip/xz/zstd/bzip2 尾部校验，
//!   并拒绝 TAR 结束块之后的尾随非零数据；
//! - bzip2 使用 `MultiBzDecoder`（禁止单成员解码器），多成员流全部解压并校验；
//! - XZ 解压内存上限 512 MiB；zstd 单帧窗口上限 128 MiB（在 zstd_pure 内强制）；
//! - 提取时 symlink / hardlink / gnu_longlink / fifo / 设备条目全部跳过并记 warning。

use bzip2::read::MultiBzDecoder;
use bzip2::write::BzEncoder;
use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression as GzLevel;
use lzma_rust2::{XzOptions, XzReader, XzWriter};
use opakt_archive_core::safe_pipe::{
    commit_staged_batch, drain_to_eof, sanitize_member_name, scan_target_conflicts,
    write_staged_file, ExtractError, IncrementalPreflight, LiveBudget, PlannedKind, RawEntryMeta,
    SafePolicy, StagedFileItem, StagingArea,
};
use opakt_archive_core::walk::{validate_archive_path, walk_sources_no_follow, SkippedItem};
use opakt_archive_core::zstd_pure::{ZstdFrameReader, ZstdFrameWriter};
use opakt_archive_core::{
    ensure_dir_safe, ArchiveError, ArchiveErrorCode, ArchiveWarning, ConflictMode, ExtractOutcome,
    ExtractedItem, IntegrityLevel, ProgressFn, ProgressUpdate, VerifyOutcome,
};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const XZ_MEM_LIMIT_KB: u32 = 512 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TarOuter {
    Tar,
    Gz,
    Xz,
    Zst,
    Bz2,
}

impl TarOuter {
    pub const ALL: [TarOuter; 5] = [
        TarOuter::Tar,
        TarOuter::Gz,
        TarOuter::Xz,
        TarOuter::Zst,
        TarOuter::Bz2,
    ];

    pub fn format_id(self) -> &'static str {
        match self {
            TarOuter::Tar => "tar",
            TarOuter::Gz => "tar.gz",
            TarOuter::Xz => "tar.xz",
            TarOuter::Zst => "tar.zst",
            TarOuter::Bz2 => "tar.bz2",
        }
    }

    pub fn from_format_id(id: &str) -> Option<Self> {
        match id {
            "tar" => Some(TarOuter::Tar),
            "tar.gz" => Some(TarOuter::Gz),
            "tar.xz" => Some(TarOuter::Xz),
            "tar.zst" => Some(TarOuter::Zst),
            "tar.bz2" => Some(TarOuter::Bz2),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TarOuter::Tar => "TAR 归档（不压缩）",
            TarOuter::Gz => "TAR.GZ 压缩归档",
            TarOuter::Xz => "TAR.XZ 压缩归档",
            TarOuter::Zst => "TAR.ZST 压缩归档",
            TarOuter::Bz2 => "TAR.BZ2 压缩归档",
        }
    }

    /// 包内 `formatSpecific.tag == "Tar"` 对应的两个字段值。
    pub fn outer_tag(self) -> &'static str {
        match self {
            TarOuter::Tar => "none",
            TarOuter::Gz => "gz",
            TarOuter::Xz => "xz",
            TarOuter::Zst => "zst",
            TarOuter::Bz2 => "bz2",
        }
    }

    pub fn data_checksum_kind(self) -> &'static str {
        match self {
            TarOuter::Tar => "tarHeaderChecksumOnly",
            _ => "outerStreamChecksum",
        }
    }

    pub fn integrity_level(self) -> IntegrityLevel {
        match self {
            TarOuter::Tar => IntegrityLevel::TarHeaderChecksumOnly,
            _ => IntegrityLevel::OuterStreamChecksum,
        }
    }

    pub fn default_level(self) -> Option<i32> {
        match self {
            TarOuter::Tar => None,
            TarOuter::Gz | TarOuter::Xz | TarOuter::Bz2 => Some(6),
            TarOuter::Zst => Some(3),
        }
    }

    pub fn validate_level(self, level: Option<i32>) -> Result<(), ArchiveError> {
        match self {
            TarOuter::Tar => {
                if level.is_some() {
                    return Err(ArchiveError::invalid_request(
                        "不压缩的 TAR 归档不能指定压缩级别",
                    ));
                }
                Ok(())
            }
            TarOuter::Gz | TarOuter::Xz | TarOuter::Bz2 => match level {
                None => Ok(()),
                Some(l) if (0..=9).contains(&l) => Ok(()),
                Some(_) => Err(ArchiveError::invalid_request(
                    "TAR 外层压缩级别须在 0 到 9 之间",
                )),
            },
            TarOuter::Zst => match level {
                None => Ok(()),
                Some(l) if (1..=3).contains(&l) => Ok(()),
                Some(_) => Err(ArchiveError::invalid_request(
                    "TAR.ZST 压缩级别须在 1 到 3 之间",
                )),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TarEntryKind {
    File,
    Directory,
    Link,
    Special,
}

#[derive(Debug, Clone)]
pub struct TarEntryInfo {
    pub index: usize,
    pub path: String,
    pub kind: TarEntryKind,
    pub size: u64,
    pub mtime_unix_s: Option<i64>,
    pub mode: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct TarListing {
    pub outer: TarOuter,
    pub file_size: u64,
    pub entries: Vec<TarEntryInfo>,
    pub total_uncompressed_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct TarCreateSpec {
    pub level: Option<i32>,
}

#[derive(Debug, Clone)]
pub struct TarCreateOutcome {
    pub output_bytes: u64,
    pub logical_input_bytes: u64,
    pub entry_count: usize,
    pub skipped_items: Vec<ArchiveWarning>,
    pub codec_label: String,
    pub plaintext: bool,
}

// ---------------------------------------------------------------------------
// 错误与流工具
// ---------------------------------------------------------------------------

fn map_stream_err(err: io::Error, ctx: &str) -> ArchiveError {
    match err.kind() {
        io::ErrorKind::OutOfMemory => ArchiveError::new(
            ArchiveErrorCode::MemoryLimitExceeded,
            format!("{ctx}: {err}"),
        ),
        io::ErrorKind::UnexpectedEof => ArchiveError::incomplete(format!("{ctx}: {err}")),
        io::ErrorKind::InvalidData => ArchiveError::corrupted(format!("{ctx}: {err}")),
        _ => {
            let text = err.to_string();
            if text.contains("opakt-cancelled") {
                ArchiveError::cancelled()
            } else if text.contains("mem_limit") || text.contains("memory too big") {
                ArchiveError::new(
                    ArchiveErrorCode::MemoryLimitExceeded,
                    format!("{ctx}: {text}"),
                )
            } else {
                ArchiveError::io(format!("{ctx}: {text}"))
            }
        }
    }
}

fn open_outer_reader(path: &Path, outer: TarOuter) -> Result<Box<dyn Read>, ArchiveError> {
    let f = File::open(path).map_err(|e| ArchiveError::io(format!("open tar: {e}")))?;
    Ok(match outer {
        TarOuter::Tar => Box::new(io::BufReader::new(f)),
        TarOuter::Gz => Box::new(MultiGzDecoder::new(io::BufReader::new(f))),
        TarOuter::Xz => Box::new(XzReader::new_mem_limit(
            io::BufReader::new(f),
            true,
            XZ_MEM_LIMIT_KB,
        )),
        TarOuter::Zst => {
            Box::new(ZstdFrameReader::new(f).map_err(|e| map_stream_err(e, "tar.zst"))?)
        }
        TarOuter::Bz2 => Box::new(MultiBzDecoder::new(io::BufReader::new(f))),
    })
}

/// 排空 TAR 结束块之后的底层解压流：既触发外层完整性校验（gzip CRC32/ISIZE、xz index、
/// zstd frame checksum、bzip2 块 CRC），又拒绝尾随非零数据。
fn drain_and_verify_tail(
    reader: &mut dyn Read,
    cancel: &AtomicBool,
    ctx: &str,
) -> Result<u64, ArchiveError> {
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::cancelled());
        }
        match reader.read(&mut buf) {
            Ok(0) => return Ok(total),
            Ok(n) => {
                if buf[..n].iter().any(|&b| b != 0) {
                    return Err(ArchiveError::corrupted(
                        "tar: trailing non-zero data after EOF blocks",
                    ));
                }
                total = total.saturating_add(n as u64);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(map_stream_err(e, ctx)),
        }
    }
}

fn classify_entry(et: tar::EntryType) -> TarEntryKind {
    if et.is_dir() {
        TarEntryKind::Directory
    } else if et.is_symlink() || et.is_hard_link() || et.is_gnu_longlink() {
        TarEntryKind::Link
    } else if et.is_file() {
        TarEntryKind::File
    } else {
        // 字符/块设备、FIFO、GNU sparse 以及其他未知类型一律按特殊文件安全跳过。
        TarEntryKind::Special
    }
}

#[allow(clippy::type_complexity)]
fn read_entry_header_info(
    entry: &tar::Entry<'_, Box<dyn Read>>,
) -> Result<(String, TarEntryKind, u64, Option<i64>, Option<u32>), ArchiveError> {
    let path_bytes = entry.path_bytes();
    let name = std::str::from_utf8(&path_bytes)
        .map_err(|_| {
            ArchiveError::new(
                ArchiveErrorCode::PathRejected,
                "TAR_NON_UTF8_NAME: 条目文件名不是合法 UTF-8，安全策略拒绝猜测编码",
            )
        })?
        .to_string();
    let et = entry.header().entry_type();
    let kind = classify_entry(et);
    let size = if kind == TarEntryKind::File {
        entry.size()
    } else {
        0
    };
    let mtime = entry.header().mtime().ok().map(|m| m as i64);
    let mode = entry.header().mode().ok();
    Ok((name, kind, size, mtime, mode))
}

// ---------------------------------------------------------------------------
// 列目录
// ---------------------------------------------------------------------------

/// 流式扫描 TAR 头并列出全部条目（不读取文件数据内容，仅跳过）。
pub fn open(path: &Path, outer: TarOuter) -> Result<TarListing, ArchiveError> {
    let file_size = fs::metadata(path)
        .map_err(|e| ArchiveError::io(format!("tar metadata: {e}")))?
        .len();
    let reader = open_outer_reader(path, outer)?;
    let mut archive = tar::Archive::new(reader);
    let mut entries = Vec::new();
    let mut total_uncompressed_bytes = 0u64;
    let iter = archive
        .entries()
        .map_err(|e| map_stream_err(e, "tar entries"))?;
    for (index, entry_res) in iter.enumerate() {
        let entry = entry_res.map_err(|e| map_stream_err(e, "tar entry header"))?;
        let (name, kind, size, mtime, mode) = read_entry_header_info(&entry)?;
        if kind == TarEntryKind::File {
            total_uncompressed_bytes = total_uncompressed_bytes.saturating_add(size);
        }
        entries.push(TarEntryInfo {
            index,
            path: name,
            kind,
            size,
            mtime_unix_s: mtime,
            mode,
        });
    }
    Ok(TarListing {
        outer,
        file_size,
        entries,
        total_uncompressed_bytes,
    })
}

// ---------------------------------------------------------------------------
// 校验
// ---------------------------------------------------------------------------

/// 完整校验：逐条读取文件数据（触发外层流解压与完整性），校验路径净化、UTF-8 名称，
/// 最后排空外层流到底层 EOF 并拒绝尾随非零数据。
pub fn verify(
    path: &Path,
    outer: TarOuter,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<VerifyOutcome, ArchiveError> {
    let _ = TarOuter::validate_level(outer, outer.default_level());
    let reader = open_outer_reader(path, outer)?;
    let mut archive = tar::Archive::new(reader);
    let policy = SafePolicy::default();
    let mut budget = LiveBudget::new(policy.max_total_bytes);
    let mut processed = 0u64;
    let mut checked = 0usize;
    let mut last_emit = Instant::now();
    let mut buf = vec![0u8; 64 * 1024];
    {
        let mut iter = archive
            .entries()
            .map_err(|e| map_stream_err(e, "tar entries"))?;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(ArchiveError::cancelled());
            }
            let entry_res = match iter.next() {
                Some(r) => r,
                None => break,
            };
            let mut entry = entry_res.map_err(|e| map_stream_err(e, "tar entry header"))?;
            let (name, kind, size, _mtime, _mode) = read_entry_header_info(&entry)?;
            if sanitize_member_name(&name, &policy).is_err() {
                return Err(ArchiveError::new(
                    ArchiveErrorCode::PathRejected,
                    format!("tar entry rejected: {name}"),
                ));
            }
            if kind == TarEntryKind::File {
                let mut read_total = 0u64;
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(ArchiveError::cancelled());
                    }
                    let n = match entry.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => n,
                        Err(e) => return Err(map_stream_err(e, "tar entry data")),
                    };
                    read_total = read_total.saturating_add(n as u64);
                    processed = processed.saturating_add(n as u64);
                    if read_total > size {
                        return Err(ArchiveError::corrupted(
                            "tar: entry larger than declared size",
                        ));
                    }
                    budget.written_bytes = budget.written_bytes.saturating_add(n as u64);
                    if budget.written_bytes > budget.max_total_bytes && budget.max_total_bytes > 0 {
                        return Err(ArchiveError::new(
                            ArchiveErrorCode::QuotaExceeded,
                            "tar: total declared size exceeds quota",
                        ));
                    }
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
                if read_total != size {
                    return Err(ArchiveError::incomplete(format!(
                        "tar: entry truncated ({read_total}/{size})"
                    )));
                }
                checked += 1;
            } else {
                checked += 1;
            }
        }
    }
    let mut inner = archive.into_inner();
    drain_and_verify_tail(&mut inner, cancel, "tar tail")?;
    progress(ProgressUpdate {
        phase: "verify",
        processed_bytes: processed,
        total_bytes: Some(processed),
        completed: checked as u64,
        total: Some(checked as u64),
    });
    Ok(VerifyOutcome {
        integrity_level: outer.integrity_level(),
        entries_checked: checked,
        password_used: false,
        central_directory_only: false,
        processed_bytes: processed,
        methods_summary: vec![outer.outer_tag().to_string()],
    })
}

// ---------------------------------------------------------------------------
// 提取
// ---------------------------------------------------------------------------

struct ProgressReader<'a, R: Read> {
    inner: R,
    cancel: &'a AtomicBool,
    processed: &'a mut u64,
    total: Option<u64>,
    last_emit: Instant,
    progress: ProgressFn<'a>,
}

impl<R: Read> Read for ProgressReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("opakt-cancelled"));
        }
        let n = self.inner.read(buf)?;
        if n > 0 {
            *self.processed = self.processed.saturating_add(n as u64);
            if self.last_emit.elapsed() >= PROGRESS_INTERVAL {
                self.last_emit = Instant::now();
                (self.progress)(ProgressUpdate {
                    phase: "extract",
                    processed_bytes: *self.processed,
                    total_bytes: self.total,
                    completed: 0,
                    total: None,
                });
            }
        }
        Ok(n)
    }
}

fn warning_for_kind(path: &str, kind: PlannedKind) -> Option<ArchiveWarning> {
    match kind {
        PlannedKind::SkipSymlink => Some(ArchiveWarning::skipped_symlink(path.to_string())),
        PlannedKind::SkipSpecial => Some(ArchiveWarning::skipped_special(path.to_string())),
        PlannedKind::SkipAntiItem => Some(ArchiveWarning::skipped_anti_item(path.to_string())),
        _ => None,
    }
}

/// 流式单遍安全提取（全部/所选普通文件）。`FailAndRollback` 在提交前检测到冲突时返回
/// `target_conflicts` 并清理暂存残留，不修改目标目录。
#[allow(clippy::too_many_arguments)]
pub fn extract(
    path: &Path,
    dest_dir: &Path,
    outer: TarOuter,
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

    let reader = open_outer_reader(path, outer)?;
    let mut archive = tar::Archive::new(reader);

    let extract_result: Result<(), ArchiveError> = (|| {
        let mut iter = archive
            .entries()
            .map_err(|e| map_stream_err(e, "tar entries"))?;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(ArchiveError::cancelled());
            }
            let entry_res = match iter.next() {
                Some(r) => r,
                None => break,
            };
            let mut entry = entry_res.map_err(|e| map_stream_err(e, "tar entry header"))?;
            let (name, kind, size, _mtime, _mode) = read_entry_header_info(&entry)?;
            let meta = RawEntryMeta {
                name: name.clone(),
                size,
                is_dir: kind == TarEntryKind::Directory,
                symlink: kind == TarEntryKind::Link,
                special_file: kind == TarEntryKind::Special,
                anti_item: false,
            };
            let plan_idx = inc.check_one(&meta).map_err(ArchiveError::from)?;
            let plan = inc.planned()[plan_idx].clone();
            match plan.kind {
                PlannedKind::File => {
                    if let Some(set) = &selected_set {
                        if !set.contains(&plan.original_name) {
                            continue;
                        }
                        found_selected.insert(plan.original_name.clone());
                    }
                    let mut pr = ProgressReader {
                        inner: &mut entry,
                        cancel,
                        processed: &mut processed,
                        total: None,
                        last_emit: Instant::now(),
                        progress,
                    };
                    let n = write_staged_file(
                        &staging_canon,
                        &plan.components,
                        &mut pr,
                        plan.size,
                        None,
                        cancel,
                        &mut budget,
                        policy,
                    )
                    .map_err(ArchiveError::from)?;
                    staged_sizes.push(n);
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
                        if let Some(w) = warning_for_kind(&plan.original_name, other) {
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

    // 排空外层压缩流并拒绝尾随非零数据（发现损坏/截断则整体失败、暂存自动清理）。
    let mut inner = archive.into_inner();
    drain_and_verify_tail(&mut inner, cancel, "tar tail")?;

    // 提交前同名冲突策略。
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

struct CountingReader<'a, R: Read> {
    inner: R,
    cancel: &'a AtomicBool,
    processed: &'a mut u64,
    last_emit: &'a mut Instant,
    progress: ProgressFn<'a>,
}

impl<R: Read> Read for CountingReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("opakt-cancelled"));
        }
        let n = self.inner.read(buf)?;
        if n > 0 {
            *self.processed = self.processed.saturating_add(n as u64);
            if self.last_emit.elapsed() >= PROGRESS_INTERVAL {
                *self.last_emit = Instant::now();
                (self.progress)(ProgressUpdate {
                    phase: "pack",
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

fn write_all_tar<W: Write>(
    writer: W,
    walked: &opakt_archive_core::WalkedSources,
    cancel: &AtomicBool,
    processed: &mut u64,
    last_emit: &mut Instant,
    progress: ProgressFn,
) -> Result<(W, usize), ArchiveError> {
    let mut builder = tar::Builder::new(writer);
    builder.follow_symlinks(false);
    builder.mode(tar::HeaderMode::Complete);
    let mut entry_count = 0usize;
    let result: Result<(), ArchiveError> = (|| {
        for item in &walked.items {
            if cancel.load(Ordering::Relaxed) {
                return Err(ArchiveError::cancelled());
            }
            let mut hdr = tar::Header::new_gnu();
            if item.is_dir {
                let mut name = item.archive_path.clone();
                if !name.ends_with('/') {
                    name.push('/');
                }
                hdr.set_entry_type(tar::EntryType::Directory);
                hdr.set_mode(0o755);
                hdr.set_size(0);
                hdr.set_mtime(item.mtime_unix_s.unwrap_or(0).max(0) as u64);
                builder
                    .append_data(&mut hdr, &name, io::empty())
                    .map_err(|e| map_stream_err(e, "tar append dir"))?;
            } else {
                let f = File::open(&item.full_path)
                    .map_err(|e| ArchiveError::io(format!("open source: {e}")))?;
                hdr.set_entry_type(tar::EntryType::Regular);
                hdr.set_mode(0o644);
                hdr.set_size(item.size);
                hdr.set_mtime(item.mtime_unix_s.unwrap_or(0).max(0) as u64);
                let mut counting = CountingReader {
                    inner: f,
                    cancel,
                    processed,
                    last_emit,
                    progress,
                };
                builder
                    .append_data(&mut hdr, &item.archive_path, &mut counting)
                    .map_err(|e| {
                        if cancel.load(Ordering::Relaxed) {
                            ArchiveError::cancelled()
                        } else {
                            map_stream_err(e, "tar append file")
                        }
                    })?;
            }
            entry_count += 1;
        }
        Ok(())
    })();
    match result {
        Ok(()) => {}
        Err(err) => {
            // 丢弃 builder 与内层 writer（由调用方 guard 清理 tmp）。
            return Err(err);
        }
    }
    builder
        .finish()
        .map_err(|e| map_stream_err(e, "tar finish"))?;
    let writer = builder
        .into_inner()
        .map_err(|e| map_stream_err(e, "tar into_inner"))?;
    Ok((writer, entry_count))
}

/// 新建 TAR 家族归档：写临时 `.tmp` 后原子不覆盖发布。
pub fn create(
    out_path: &Path,
    sources: &[(PathBuf, String)],
    outer: TarOuter,
    spec: &TarCreateSpec,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<TarCreateOutcome, ArchiveError> {
    let level = spec.level;
    outer.validate_level(level)?;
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
    let stem = out_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("archive.tar");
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
    let total = walked.total_bytes;
    let mut processed = 0u64;
    let mut last_emit = Instant::now();
    let result: Result<usize, ArchiveError> = (|| match outer {
        TarOuter::Tar => {
            let (f, count) = write_all_tar(
                file,
                &walked,
                cancel,
                &mut processed,
                &mut last_emit,
                progress,
            )?;
            let _ = f.sync_all();
            Ok(count)
        }
        TarOuter::Gz => {
            let gz = GzEncoder::new(file, GzLevel::new(level.unwrap_or(6) as u32));
            let (gz, count) = write_all_tar(
                gz,
                &walked,
                cancel,
                &mut processed,
                &mut last_emit,
                progress,
            )?;
            let f = gz
                .finish()
                .map_err(|e| map_stream_err(e, "tar.gz finish"))?;
            let _ = f.sync_all();
            Ok(count)
        }
        TarOuter::Xz => {
            let xz = XzWriter::new(file, XzOptions::with_preset(level.unwrap_or(6) as u32))
                .map_err(|e| map_stream_err(e, "tar.xz init"))?;
            let (xz, count) = write_all_tar(
                xz,
                &walked,
                cancel,
                &mut processed,
                &mut last_emit,
                progress,
            )?;
            let f = xz
                .finish()
                .map_err(|e| map_stream_err(e, "tar.xz finish"))?;
            let _ = f.sync_all();
            Ok(count)
        }
        TarOuter::Zst => {
            let zw = ZstdFrameWriter::new(file, level.unwrap_or(3));
            let (zw, count) = write_all_tar(
                zw,
                &walked,
                cancel,
                &mut processed,
                &mut last_emit,
                progress,
            )?;
            let f = zw
                .finish()
                .map_err(|e| map_stream_err(e, "tar.zst finish"))?;
            let _ = f.sync_all();
            Ok(count)
        }
        TarOuter::Bz2 => {
            let bz = BzEncoder::new(file, bzip2::Compression::new(level.unwrap_or(6) as u32));
            let (bz, count) = write_all_tar(
                bz,
                &walked,
                cancel,
                &mut processed,
                &mut last_emit,
                progress,
            )?;
            let f = bz
                .finish()
                .map_err(|e| map_stream_err(e, "tar.bz2 finish"))?;
            let _ = f.sync_all();
            Ok(count)
        }
    })();
    let entry_count = match result {
        Ok(count) => count,
        Err(err) => {
            drop(guard);
            return Err(err);
        }
    };
    let _ = guard.path.clone();
    opakt_archive_core::publish_file_no_replace(&tmp_path, out_path).map_err(|e| {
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
    let codec_label = match outer {
        TarOuter::Tar => "不压缩（仅打包 TAR）".to_string(),
        TarOuter::Gz => format!("gzip（级别 {}）", level.unwrap_or(6)),
        TarOuter::Xz => format!("XZ（级别 {}）", level.unwrap_or(6)),
        TarOuter::Zst => format!("Zstandard（级别 {}）", level.unwrap_or(3)),
        TarOuter::Bz2 => format!("bzip2（级别 {}）", level.unwrap_or(6)),
    };
    Ok(TarCreateOutcome {
        output_bytes,
        logical_input_bytes: walked.total_bytes,
        entry_count,
        skipped_items: walked.skipped.iter().map(skipped_warning).collect(),
        codec_label,
        plaintext: true,
    })
}

// 引用保留：drain_to_eof 作为核心层公开 API 由 Bridge 级自检使用。
#[allow(dead_code)]
fn _keep_core_symbols_used() {
    let _ = drain_to_eof;
    let _ = ExtractError::Cancelled;
}

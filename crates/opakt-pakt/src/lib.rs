//! Adapter between Opakt and the `pakt-engine` public surface.
//!
//! Scope is intentionally narrow:
//! * unauthenticated metadata probe (`inspect_archive_source`);
//! * structure-validated open + member listing (`ArchiveReader::open`);
//! * whole-archive verification, with optional progress/cancellation
//!   (`verify_archive_source_with_control`);
//! * full or selected-regular-file extraction, with progress/cancellation and
//!   the structured Pakt extract report (`extract_archive_with_control`);
//! * new-archive creation (Pakt 1.0 `pack_paths_with_context`) aligned with Pakt CLI
//!   `pack` defaults: PaktLz FAST when `--codec` is omitted (Store base under
//!   `--compete`), `portable` name policy, content hashes on, optional FEC and
//!   shared-dictionary training, with progress and cooperative cancellation.
//!
//! In-place modification of existing archives, signing (`signing_key`),
//! recipient-key encryption, identity files, repair and rekey remain outside
//! this adapter. Only `pakt-engine`'s public crate-root exports are used here;
//! no `pakt-cli` and no private modules.

pub mod concurrency;

use concurrency::{plan_for_hint, with_actual_report};
use pakt_engine::{
    extract_archive_with_control as pakt_extract_archive_with_control, inspect_archive_source,
    pack_paths_with_context, pack_paths_with_context_and_fec_profile,
    verify_archive_source_with_context, ArchiveReader, Codec, EngineError, ErrorCode,
    ExecutionRecorder, ExtractFailure, ExtractOptions, ExtractReport, ExtractWarningKind,
    ExtractedKind, FecParams, FileSource, OperationContext, OperationControl, PackOptions,
    PaktError, ProgressEvent, ProgressObserver, ProgressPhase, Secret, WorkloadHint,
    WorkloadOperation, NAME_POLICY_PORTABLE,
};
use std::path::{Path, PathBuf};

pub use concurrency::{ConcurrencyModeKind, ConcurrencyPolicy, ExecutionSummary, StorageClassHint};
pub use pakt_engine::{CancelToken, FecProfile, XzProfile};

pub const FORMAT_LABEL: &str = "PAKT-1";

// Frozen PAKT-1 superblock flag bits (docs/spec-pakt-1.md §2.2).
const SB_FLAG_SIGNED: u32 = 0x0000_0001;
const SB_FLAG_FEC: u32 = 0x0000_0002;
const SB_FLAG_PLAINTEXT: u32 = 0x0000_0008;

const SUITE_XCHACHA20_POLY1305: u16 = 1;
const SUITE_AES_256_GCM: u16 = 2;

/// Credentials accepted by the adapter.
///
/// Recipient public keys and identity files are deliberately not exposed yet;
/// they require additional key-management UX and are not needed to validate
/// read/verify/extraction boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credential<'a> {
    Plaintext,
    Password(&'a str),
}

impl<'a> Credential<'a> {
    /// Empty or missing password means the plaintext path, matching the UI
    /// where an empty password field unlocks plaintext archives only.
    pub fn from_password(password: Option<&'a str>) -> Self {
        match password {
            Some(value) if !value.is_empty() => Self::Password(value),
            _ => Self::Plaintext,
        }
    }

    fn as_pakt(self) -> Secret<'a> {
        match self {
            Self::Plaintext => Secret::Plaintext,
            Self::Password(value) => Secret::Password(value),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaktFailureKind {
    /// Host/filesystem I/O failure. Bridge must not leak host paths/context.
    Io,
    /// The selected input path is missing/unreadable/not a regular file.
    InvalidInput,
    /// Dynamic caller-argument failure (`EngineError::Arg`, e.g. a selected
    /// member is missing, duplicated, or not a regular file).
    Argument,
    /// Protocol, authentication, format or static argument failure with a
    /// frozen PAKT-1 error code.
    Protocol,
    /// Cooperative cancellation (`EngineError::Cancelled`).
    Cancelled,
}

/// Adapter error. `context` is Pakt's fixed diagnostic string and must not be
/// parsed for control flow or shown as a stable message to end users.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaktFailure {
    kind: PaktFailureKind,
    pakt_code: Option<u8>,
    pakt_name: Option<&'static str>,
    context: Option<&'static str>,
}

impl PaktFailure {
    fn io() -> Self {
        Self {
            kind: PaktFailureKind::Io,
            pakt_code: None,
            pakt_name: None,
            context: None,
        }
    }

    fn invalid_input() -> Self {
        Self {
            kind: PaktFailureKind::InvalidInput,
            pakt_code: None,
            pakt_name: None,
            context: None,
        }
    }

    fn argument() -> Self {
        Self {
            kind: PaktFailureKind::Argument,
            pakt_code: None,
            pakt_name: None,
            context: None,
        }
    }

    fn cancelled() -> Self {
        Self {
            kind: PaktFailureKind::Cancelled,
            pakt_code: None,
            pakt_name: None,
            context: None,
        }
    }

    fn from_pakt(error: PaktError) -> Self {
        Self {
            kind: PaktFailureKind::Protocol,
            pakt_code: Some(error.code.code()),
            pakt_name: Some(error.code.name()),
            context: Some(error.context),
        }
    }

    fn from_engine(error: EngineError) -> Self {
        match error {
            EngineError::Pakt(error) => Self::from_pakt(error),
            EngineError::Io { .. } => Self::io(),
            EngineError::Arg(_) => Self::argument(),
            EngineError::Cancelled => Self::cancelled(),
        }
    }

    pub fn kind(&self) -> PaktFailureKind {
        self.kind
    }

    /// Frozen PAKT-1 error code number, when the failure came from Pakt.
    pub fn pakt_code(&self) -> Option<u8> {
        self.pakt_code
    }

    /// Frozen PAKT-1 error name, when the failure came from Pakt.
    pub fn pakt_name(&self) -> Option<&'static str> {
        self.pakt_name
    }

    /// Pakt's fixed diagnostic context; for tests/logs only, not UI branching.
    pub fn context(&self) -> Option<&'static str> {
        self.context
    }
}

/// Normalized progress phase exposed to the bridge/UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaktPhase {
    Verify,
    StreamFile,
    Extract,
    Pack,
    Sign,
    Repair,
    Rekey,
}

/// Normalized progress snapshot (mirrors Pakt's `ProgressEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaktProgress {
    pub phase: PaktPhase,
    pub completed_bricks: u64,
    pub total_bricks: Option<u64>,
    pub processed_bytes: u64,
    pub total_bytes: Option<u64>,
}

fn progress_from_pakt(event: ProgressEvent) -> PaktProgress {
    let phase = match event.phase {
        ProgressPhase::Verify => PaktPhase::Verify,
        ProgressPhase::StreamFile => PaktPhase::StreamFile,
        ProgressPhase::Extract => PaktPhase::Extract,
        ProgressPhase::Pack => PaktPhase::Pack,
        ProgressPhase::Sign => PaktPhase::Sign,
        ProgressPhase::Repair => PaktPhase::Repair,
        ProgressPhase::Rekey => PaktPhase::Rekey,
    };
    PaktProgress {
        phase,
        completed_bricks: event.completed_bricks,
        total_bricks: event.total_bricks,
        processed_bytes: event.processed_bytes,
        total_bytes: event.total_bytes,
    }
}

/// Header fields needed by the workbench. `merkle_root` is intentionally
/// absent here: an inspected root is unauthenticated and must not be presented
/// as a verified result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveHeader {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveProbe {
    pub header: ArchiveHeader,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaktEntry {
    pub index: usize,
    pub path: String,
    pub kind: u8,
    pub size: u64,
    pub mode: u16,
    pub mtime_ns: i64,
    pub has_content_hash: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedArchive {
    pub header: ArchiveHeader,
    pub name_policy: u8,
    pub entries: Vec<PaktEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedArchive {
    pub header: ArchiveHeader,
    pub name_policy: u8,
    pub entries_verified: usize,
    pub merkle_root: [u8; 32],
    pub used_mirror: bool,
    pub signature_fingerprint: Option<[u8; 32]>,
    pub execution: ExecutionSummary,
}

/// Kind of an extracted entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractedKindInfo {
    File,
    Directory,
}

/// One successfully extracted entry, in manifest/selection order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedEntryInfo {
    pub path: String,
    pub kind: ExtractedKindInfo,
    pub bytes: u64,
}

/// Category of a best-effort metadata restoration warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractWarningKindInfo {
    FileMtime,
    FileMode,
    DirectoryMtime,
    DirectoryMode,
}

/// Non-fatal extraction warning. `detail` is kept inside Rust only; the
/// bridge must not forward raw underlying I/O text to the frontend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractWarningInfo {
    pub path: String,
    pub kind: ExtractWarningKindInfo,
    pub detail: String,
}

/// Result of a successful full or selected extraction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaktExtractReport {
    pub extracted: Vec<ExtractedEntryInfo>,
    pub warnings: Vec<ExtractWarningInfo>,
}

/// Extraction failure carrying the entries/warnings completed before it
/// failed, matching Pakt's `ExtractFailure { error, report }` semantics.
#[derive(Debug)]
pub struct PaktExtractFailure {
    pub failure: PaktFailure,
    pub report: PaktExtractReport,
}

macro_rules! header_from_superblock {
    ($sb:expr, $file_size:expr, $used_mirror:expr) => {{
        let sb = $sb;
        let flags = sb.flags;
        ArchiveHeader {
            format_version: sb.format_version,
            suite_id: sb.suite_id,
            suite_name: suite_name(sb.suite_id).to_string(),
            flags_raw: flags,
            plaintext: flags & SB_FLAG_PLAINTEXT != 0,
            signed: flags & SB_FLAG_SIGNED != 0,
            fec: flags & SB_FLAG_FEC != 0,
            file_size: $file_size,
            total_bricks: sb.total_bricks,
            generation: sb.generation,
            key_slot_count: sb.key_slot_count,
            max_decoder_mem_kib: sb.max_decoder_mem_kib,
            max_frame_raw: sb.max_frame_raw,
            used_mirror: $used_mirror,
        }
    }};
}

fn suite_name(suite_id: u16) -> &'static str {
    match suite_id {
        SUITE_XCHACHA20_POLY1305 => "XChaCha20-Poly1305",
        SUITE_AES_256_GCM => "AES-256-GCM",
        _ => "unknown-suite",
    }
}

fn check_input_file(path: &Path) -> Result<(), PaktFailure> {
    let metadata = std::fs::metadata(path).map_err(|_| PaktFailure::io())?;
    if !metadata.is_file() {
        return Err(PaktFailure::invalid_input());
    }
    Ok(())
}

/// Unauthenticated metadata probe: proves only that the trailing superblock
/// fields parse. It does not unlock keys, validate the manifest or verify
/// archive integrity.
pub fn probe_archive(path: &Path) -> Result<ArchiveProbe, PaktFailure> {
    check_input_file(path)?;
    let source = FileSource::open(path).map_err(PaktFailure::from_pakt)?;
    let len = source.len();
    let info = inspect_archive_source(&source, len).map_err(PaktFailure::from_pakt)?;
    Ok(ArchiveProbe {
        header: header_from_superblock!(&info.superblock, len, info.used_mirror),
    })
}

/// Unlock and structurally open an archive, then list its manifest entries.
///
/// Success proves the superblock, directory, manifest, dictionary/FEC tables
/// and cross-table rules validated. It does **not** verify every data brick.
pub fn open_archive(path: &Path, credential: Credential<'_>) -> Result<OpenedArchive, PaktFailure> {
    check_input_file(path)?;
    let source = FileSource::open(path).map_err(PaktFailure::from_pakt)?;
    let len = source.len();
    let _info = inspect_archive_source(&source, len).map_err(PaktFailure::from_pakt)?;
    let reader =
        ArchiveReader::open(source, len, credential.as_pakt()).map_err(PaktFailure::from_pakt)?;
    let used_mirror = reader.used_mirror();
    let header = header_from_superblock!(reader.superblock(), len, used_mirror);
    let entries = reader
        .entries()
        .iter()
        .enumerate()
        .map(|(index, entry)| PaktEntry {
            index,
            path: entry.path.clone(),
            kind: entry.kind,
            size: entry.size,
            mode: entry.mode,
            mtime_ns: entry.mtime_ns,
            has_content_hash: entry.content_hash.is_some(),
        })
        .collect();
    Ok(OpenedArchive {
        header,
        name_policy: reader.name_policy(),
        entries,
    })
}

/// Whole-archive verification without progress/cancellation reporting.
///
/// Kept for callers that only need the final verdict; the UI path uses
/// [`verify_archive_with_control`].
pub fn verify_archive(
    path: &Path,
    credential: Credential<'_>,
) -> Result<VerifiedArchive, PaktFailure> {
    verify_archive_with_control(path, credential, &CancelToken::new(), |_| {})
}

/// Full verification with cooperative cancellation and progress snapshots:
/// every brick's AEAD, Merkle root, FEC `parity_mac`, `sb_mac` and signature
/// block (if present).
///
/// Opakt does not accept an external `expect_root` anchor yet, and the
/// returned `signature_fingerprint` is a key fingerprint, not a trust verdict.
pub fn verify_archive_with_control(
    path: &Path,
    credential: Credential<'_>,
    cancel: &CancelToken,
    observer: impl Fn(PaktProgress) + Send + Sync,
) -> Result<VerifiedArchive, PaktFailure> {
    verify_archive_with_policy(
        path,
        credential,
        cancel,
        observer,
        ConcurrencyPolicy::default(),
    )
}

/// Whole-archive verification with an explicit concurrency policy. Brick and
/// single-brick frame parallelism come from Pakt 1.0 `ReadOptions` planned via
/// `tuning::plan_execution`, and the attached `ExecutionRecorder` reports the
/// runtime route and scheduler-accounting peaks.
pub fn verify_archive_with_policy(
    path: &Path,
    credential: Credential<'_>,
    cancel: &CancelToken,
    observer: impl Fn(PaktProgress) + Send + Sync,
    policy: ConcurrencyPolicy,
) -> Result<VerifiedArchive, PaktFailure> {
    check_input_file(path)?;
    let source = FileSource::open(path).map_err(|_| PaktFailure::io())?;
    let len = source.len();
    let mut hint = WorkloadHint::new(WorkloadOperation::Verify).with_input_bytes(len);
    if let Ok(info) = inspect_archive_source(&source, len) {
        let bricks = info
            .superblock
            .total_bricks
            .saturating_sub(u64::from(info.superblock.manifest_brick_count));
        hint = hint.with_estimated_bricks(bricks);
    }
    let planned =
        plan_for_hint("verify", policy, &hint, Some(path)).map_err(|_| PaktFailure::argument())?;
    let progress = |event: ProgressEvent| observer(progress_from_pakt(event));
    let control = OperationControl {
        progress: Some(&progress as &dyn ProgressObserver),
        cancel: Some(cancel),
    };
    let recorder = ExecutionRecorder::new();
    let context = OperationContext::from_control(control).with_recorder(&recorder);
    let summary = verify_archive_source_with_context(
        &source,
        len,
        credential.as_pakt(),
        None,
        planned.read,
        context,
    );
    let summary = match summary {
        Ok(value) => value,
        Err(error) if cancel.is_cancelled() && is_cancel_sentinel(&error) => {
            return Err(PaktFailure::cancelled());
        }
        Err(error) => return Err(PaktFailure::from_engine(error)),
    };
    let used_mirror = summary.used_mirror;
    let header = header_from_superblock!(&summary.superblock, len, used_mirror);
    Ok(VerifiedArchive {
        header,
        name_policy: summary.name_policy,
        entries_verified: summary.entries.len(),
        merkle_root: summary.merkle_root,
        used_mirror,
        signature_fingerprint: summary.signature_fingerprint,
        execution: with_actual_report(planned.summary, recorder.report()),
    })
}

/// Extract all entries (`members` empty) or selected regular files (`members`
/// non-empty) with progress snapshots and cooperative cancellation.
///
/// Semantics are delegated to Pakt's `extract_archive_with_control`:
/// * full extraction verifies the whole archive before touching the
///   destination;
/// * selected extraction streams only the selected regular files;
/// * existing destination entries are never overwritten (`E_PATH`);
/// * a failed/cancelled extraction returns the entries already committed in
///   [`PaktExtractFailure::report`]; uncommitted per-file temporary output is
///   removed by Pakt.
pub fn extract_archive_with_control(
    path: &Path,
    dest_dir: &Path,
    credential: Credential<'_>,
    members: &[String],
    cancel: &CancelToken,
    observer: impl Fn(PaktProgress) + Send + Sync,
) -> Result<PaktExtractReport, PaktExtractFailure> {
    extract_archive_with_policy(
        path,
        dest_dir,
        credential,
        members,
        cancel,
        observer,
        ConcurrencyPolicy::default(),
    )
    .map(|(report, _)| report)
}

/// Extract with a planned `ReadOptions` policy applied to Pakt's internal
/// whole-archive pre-verification and member streaming. Upstream does not emit
/// an aggregate `ExecutionReport` for extract, so `execution.actual` stays `None`.
pub fn extract_archive_with_policy(
    path: &Path,
    dest_dir: &Path,
    credential: Credential<'_>,
    members: &[String],
    cancel: &CancelToken,
    observer: impl Fn(PaktProgress) + Send + Sync,
    policy: ConcurrencyPolicy,
) -> Result<(PaktExtractReport, ExecutionSummary), PaktExtractFailure> {
    if let Err(failure) = check_input_file(path) {
        return Err(PaktExtractFailure {
            failure,
            report: PaktExtractReport::default(),
        });
    }
    let mut hint = WorkloadHint::new(WorkloadOperation::Extract);
    if let Ok(source) = FileSource::open(path) {
        let len = source.len();
        hint = hint.with_input_bytes(len);
        if let Ok(info) = inspect_archive_source(&source, len) {
            let bricks = info
                .superblock
                .total_bricks
                .saturating_sub(u64::from(info.superblock.manifest_brick_count));
            hint = hint.with_estimated_bricks(bricks);
        }
    }
    let planned =
        plan_for_hint("extract", policy, &hint, Some(path)).map_err(|_| PaktExtractFailure {
            failure: PaktFailure::argument(),
            report: PaktExtractReport::default(),
        })?;
    let progress = |event: ProgressEvent| observer(progress_from_pakt(event));
    let control = OperationControl {
        progress: Some(&progress as &dyn ProgressObserver),
        cancel: Some(cancel),
    };
    let options = ExtractOptions { read: planned.read };
    match pakt_extract_archive_with_control(
        path,
        dest_dir,
        credential.as_pakt(),
        members,
        &options,
        control,
    ) {
        Ok(report) => Ok((extract_report_from_pakt(report), planned.summary)),
        Err(ExtractFailure { error, report }) => {
            let failure = if cancel.is_cancelled() && is_cancel_sentinel(&error) {
                PaktFailure::cancelled()
            } else {
                PaktFailure::from_engine(error)
            };
            Err(PaktExtractFailure {
                failure,
                report: extract_report_from_pakt(report),
            })
        }
    }
}

/// Pakt routes some preflight/source cancellations through `PaktError`
/// (`E_ARG`, context `operation cancelled`) via `from_source_pakt` rather than
/// `EngineError::Cancelled`. Only reclassify when our own token is cancelled.
fn is_cancel_sentinel(error: &EngineError) -> bool {
    match error {
        EngineError::Pakt(pakt) => {
            pakt.code == ErrorCode::Arg && pakt.context == "operation cancelled"
        }
        _ => false,
    }
}

fn extract_report_from_pakt(report: ExtractReport) -> PaktExtractReport {
    PaktExtractReport {
        extracted: report
            .extracted
            .into_iter()
            .map(|entry| ExtractedEntryInfo {
                path: entry.path,
                kind: match entry.kind {
                    ExtractedKind::File => ExtractedKindInfo::File,
                    ExtractedKind::Directory => ExtractedKindInfo::Directory,
                },
                bytes: entry.bytes,
            })
            .collect(),
        warnings: report
            .warnings
            .into_iter()
            .map(|warning| ExtractWarningInfo {
                path: warning.path,
                kind: match warning.kind {
                    ExtractWarningKind::FileMtime => ExtractWarningKindInfo::FileMtime,
                    ExtractWarningKind::FileMode => ExtractWarningKindInfo::FileMode,
                    ExtractWarningKind::DirectoryMtime => ExtractWarningKindInfo::DirectoryMtime,
                    ExtractWarningKind::DirectoryMode => ExtractWarningKindInfo::DirectoryMode,
                },
                detail: warning.detail,
            })
            .collect(),
    }
}

/// Pakt `ErrorCode::Path` numeric code (`E_PATH`).
pub fn e_path_pakt_code() -> u8 {
    ErrorCode::Path.code()
}

/// Pakt `ErrorCode::Arg` numeric code (`E_ARG`).
pub fn e_arg_pakt_code() -> u8 {
    ErrorCode::Arg.code()
}

/// Codecs exposed by Pakt CLI `pack --codec` (`store`, `paktlz`, `zstd`, `xz`).
///
/// Experimental `paktlz-hc` is intentionally not exposed, matching Pakt CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackCodec {
    Store,
    PaktLz,
    Zstd,
    Xz,
}

impl PackCodec {
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "store" => Some(Self::Store),
            "paktlz" => Some(Self::PaktLz),
            "zstd" => Some(Self::Zstd),
            "xz" => Some(Self::Xz),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Store => "store",
            Self::PaktLz => "paktlz",
            Self::Zstd => "zstd",
            Self::Xz => "xz",
        }
    }

    fn to_engine(self) -> Codec {
        match self {
            Self::Store => Codec::Store,
            Self::PaktLz => Codec::PaktLz,
            Self::Zstd => Codec::Zstd,
            Self::Xz => Codec::Xz,
        }
    }
}

/// User-facing pack configuration aligned with Pakt CLI `pack` defaults.
///
/// Note that `pakt_engine::PackOptions::default()` uses `Store` (no compression),
/// whereas Pakt CLI `pack` defaults to `paktlz` FAST (4 MiB frames) unless
/// `--compete` is given. This config mirrors the CLI rule:
/// `codec.unwrap_or(if compete { Store } else { PaktLz })`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PackConfig {
    /// `None` = CLI `--codec` omitted: PaktLz FAST (`Store` when `compete` is true).
    pub codec: Option<PackCodec>,
    pub compete: bool,
    /// Explicit legacy FEC parameters (`(k, r)`); mutually exclusive with
    /// [`Self::fec_profile`].
    pub fec: Option<(u16, u16)>,
    /// Pakt FEC profile: `Light` (r=1) / `Balanced` (r=2) auto-split each
    /// contiguous data-brick segment into evenly sized `k <= 64` stripes and
    /// cover tail bricks; `Strong` maps to fixed 16,2.
    pub fec_profile: Option<FecProfile>,
    pub dict_auto: bool,
    /// Explicit `--xz-profile` equivalent. `None` uses `XzProfile::Max`.
    /// Only valid with XZ codec or `compete` (mirrors Pakt CLI validation).
    pub xz_profile: Option<XzProfile>,
    /// Concurrency planning policy (Auto by default on desktop).
    pub concurrency: ConcurrencyPolicy,
}

impl PackConfig {
    pub fn validate(&self) -> Result<(), PaktFailure> {
        if self.fec.is_some() && self.fec_profile.is_some() {
            return Err(PaktFailure::argument());
        }
        if let Some((data, parity)) = self.fec {
            let ok = (data == 16 && parity == 2) || (data == 4 && parity == 2);
            if !ok {
                return Err(PaktFailure::argument());
            }
        }
        let effective = self.codec.unwrap_or(if self.compete {
            PackCodec::Store
        } else {
            PackCodec::PaktLz
        });
        if self.xz_profile.is_some() && !self.compete && effective != PackCodec::Xz {
            return Err(PaktFailure::argument());
        }
        if !self.concurrency.is_valid() {
            return Err(PaktFailure::argument());
        }
        Ok(())
    }
}

/// Summary of a completed new-archive pack, mirroring Pakt `PackSummary`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackedArchive {
    pub archive_len: u64,
    pub entry_count: usize,
    pub total_bricks: u64,
    pub data_bricks: u64,
    pub manifest_brick_count: u32,
    pub logical_input_bytes: u64,
    pub merkle_root: [u8; 32],
    pub dictionary_bytes: usize,
    pub dict_auto_fallback: Option<&'static str>,
    pub signed: bool,
    pub plaintext: bool,
    pub fec: bool,
    pub codec_label: String,
    pub execution: ExecutionSummary,
}

/// Create a brand-new `.pakt` archive with progress snapshots and cooperative cancellation.
///
/// Semantics match Pakt `pack_paths_with_control` and CLI `pack`:
/// * `inputs` must contain at least one file or directory; symlinks are rejected (`E_PATH`);
/// * `out_path` **must not exist** (`E_PATH` otherwise) — existing files are never overwritten;
/// * output is written to a same-directory temporary file and atomically renamed only on
///   full success; failure or cancellation removes temporary output and never creates
///   a partial archive at `out_path`;
/// * `Credential::Password("")` is rejected (`E_ARG`), matching CLI `password must not be empty`.
pub fn pack_archive_with_control(
    out_path: &Path,
    inputs: &[PathBuf],
    credential: Credential<'_>,
    config: &PackConfig,
    cancel: &CancelToken,
    observer: impl Fn(PaktProgress) + Send + Sync,
) -> Result<PackedArchive, PaktFailure> {
    if inputs.is_empty() {
        return Err(PaktFailure::argument());
    }
    if let Credential::Password(password) = credential {
        if password.is_empty() {
            return Err(PaktFailure::argument());
        }
    }
    config.validate()?;

    let engine_codec = config
        .codec
        .map(PackCodec::to_engine)
        .unwrap_or(if config.compete {
            Codec::Store
        } else {
            Codec::PaktLz
        });
    let codec_label = if config.compete {
        "compete".to_string()
    } else {
        config
            .codec
            .unwrap_or(PackCodec::PaktLz)
            .label()
            .to_string()
    };
    let fec_params = match config.fec {
        Some((k, r)) => Some(FecParams::new(k, r).map_err(|_| PaktFailure::argument())?),
        None => None,
    };

    let options = PackOptions {
        codec: engine_codec,
        xz_profile: config.xz_profile.unwrap_or(XzProfile::Max),
        compete: config.compete,
        content_hash: true,
        filters: Vec::new(),
        dict_auto: config.dict_auto,
        isolate: false,
        fec: fec_params,
        name_policy: NAME_POLICY_PORTABLE,
        signing_key: None,
    };
    let input_bytes = estimate_input_bytes(inputs);
    let hint = WorkloadHint::for_pack(&options, Some(input_bytes));
    let planned = plan_for_hint("pack", config.concurrency, &hint, Some(out_path))
        .map_err(|_| PaktFailure::argument())?;

    let progress = |event: ProgressEvent| observer(progress_from_pakt(event));
    let control = OperationControl {
        progress: Some(&progress as &dyn ProgressObserver),
        cancel: Some(cancel),
    };
    let recorder = ExecutionRecorder::new();
    let context = OperationContext::from_control(control).with_recorder(&recorder);

    let summary_result = match config.fec_profile {
        Some(profile) => pack_paths_with_context_and_fec_profile(
            out_path,
            inputs,
            credential.as_pakt(),
            &options,
            planned.write,
            context,
            profile,
        ),
        None => pack_paths_with_context(
            out_path,
            inputs,
            credential.as_pakt(),
            &options,
            planned.write,
            context,
        ),
    };
    let summary = summary_result.map_err(|error| {
        if cancel.is_cancelled() && is_cancel_sentinel(&error) {
            PaktFailure::cancelled()
        } else {
            PaktFailure::from_engine(error)
        }
    })?;

    Ok(PackedArchive {
        archive_len: summary.archive_len,
        entry_count: summary.entry_count,
        total_bricks: summary.total_bricks,
        data_bricks: summary.data_bricks,
        manifest_brick_count: summary.manifest_brick_count,
        logical_input_bytes: summary.logical_input_bytes,
        merkle_root: summary.merkle_root,
        dictionary_bytes: summary.dictionary_bytes,
        dict_auto_fallback: summary.dict_auto_fallback,
        signed: summary.signed,
        plaintext: matches!(credential, Credential::Plaintext),
        fec: config.fec.is_some() || config.fec_profile.is_some(),
        codec_label,
        execution: with_actual_report(planned.summary, recorder.report()),
    })
}

/// Best-effort logical byte estimate for workload planning (never alters pack inputs).
/// Capped at 50,000 directory entries so planning never stalls on huge trees.
fn estimate_input_bytes(inputs: &[impl AsRef<Path>]) -> u64 {
    let mut total = 0u64;
    let mut visited = 0usize;
    let mut stack: Vec<PathBuf> = inputs.iter().map(|p| p.as_ref().to_path_buf()).collect();
    while let Some(path) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            total = total.saturating_add(meta.len());
            continue;
        }
        if meta.is_dir() {
            let Ok(entries) = std::fs::read_dir(&path) else {
                continue;
            };
            for entry in entries.flatten() {
                visited += 1;
                if visited > 50_000 {
                    return total;
                }
                stack.push(entry.path());
            }
        }
    }
    total
}

/// Human-readable PAKT name-policy label. `0` is loose, `1` is portable
/// (strict path/collision checks).
pub fn name_policy_label(policy: u8) -> &'static str {
    match policy {
        0 => "loose",
        1 => "portable",
        _ => "unknown",
    }
}

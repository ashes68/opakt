//! opakt-rar 只读适配器基础集成测试。
//! fixtures 为公开小型 RAR 样本（来自 muja/unrar.rs 测试数据，仅作互操作回归）。

use opakt_archive_core::safe_pipe::SafePolicy;
use opakt_archive_core::{ArchiveErrorCode, ConflictMode};
use opakt_rar::{extract, open, verify, RarEntryKind};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn temp_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "opakt-rar-test-{}-{}-{}",
        std::process::id(),
        tag,
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn noop_progress(_: opakt_archive_core::ProgressUpdate) {}

#[test]
fn opens_rar5_solid_listing() {
    let listing = open(&fixture("rar5-solid.rar"), None).expect("open rar5");
    assert_eq!(listing.version, "RAR5");
    assert!(listing.solid);
    assert!(!listing.encrypted);
    assert!(!listing.header_encrypted);
    assert_eq!(listing.entries.len(), 1);
    let entry = &listing.entries[0];
    assert_eq!(entry.path, ".gitignore");
    assert_eq!(entry.kind, RarEntryKind::File);
    assert_eq!(entry.size, 18);
    assert!(!entry.encrypted);
    assert!(entry.method.is_some());
}

#[test]
fn opens_rar4_listing() {
    let listing = open(&fixture("rar4-plain.rar"), None).expect("open rar4");
    assert_eq!(listing.version, "RAR4");
    assert!(!listing.solid);
    assert_eq!(listing.entries.len(), 1);
    assert_eq!(listing.entries[0].path, "VERSION");
    assert_eq!(listing.entries[0].size, 11);
}

#[test]
fn rar4_encrypted_members_request_password() {
    let listing = open(&fixture("rar4-encrypted.rar"), None).expect("list encrypted rar4");
    assert!(listing.encrypted);
    assert!(!listing.header_encrypted);
    assert!(listing.entries[0].encrypted);
    let cancel = AtomicBool::new(false);
    let err = verify(
        &fixture("rar4-encrypted.rar"),
        None,
        &cancel,
        &noop_progress,
    )
    .unwrap_err();
    assert_eq!(err.code, ArchiveErrorCode::PasswordRequired);
    let dest = temp_dir("rar4-encrypted");
    let err = extract(
        &fixture("rar4-encrypted.rar"),
        &dest,
        None,
        &[],
        ConflictMode::FailAndRollback,
        &cancel,
        &SafePolicy::default(),
        &noop_progress,
    )
    .unwrap_err();
    assert_eq!(err.code, ArchiveErrorCode::PasswordRequired);
    let _ = fs::remove_dir_all(&dest);
}

#[test]
fn encrypted_header_requires_password() {
    let err = open(&fixture("rar5-encrypted-header.rar"), None).unwrap_err();
    assert_eq!(err.code, ArchiveErrorCode::PasswordRequired);
    let err = open(
        &fixture("rar5-encrypted-header.rar"),
        Some("definitely-wrong"),
    )
    .unwrap_err();
    assert_eq!(err.code, ArchiveErrorCode::WrongPassword);
}

#[test]
fn verify_reads_all_members() {
    let cancel = AtomicBool::new(false);
    let ticks = AtomicU64::new(0);
    let outcome = verify(&fixture("rar5-recovery.rar"), None, &cancel, &|_| {
        ticks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    })
    .expect("verify rar5");
    assert_eq!(outcome.entries_checked, 1);
    assert_eq!(outcome.processed_bytes, 18);
    assert!(!outcome.central_directory_only);
    assert!(!outcome.password_used);
    assert_eq!(
        outcome.integrity_level,
        opakt_archive_core::IntegrityLevel::Crc32PerEntry
    );
    let _ = ticks;
}

#[test]
fn extracts_all_and_selected_files() {
    let cancel = AtomicBool::new(false);
    let dest = temp_dir("extract-all");
    let result = extract(
        &fixture("rar5-solid.rar"),
        &dest,
        None,
        &[],
        ConflictMode::FailAndRollback,
        &cancel,
        &SafePolicy::default(),
        &noop_progress,
    )
    .expect("extract all");
    assert_eq!(result.extracted.len(), 1);
    assert_eq!(result.extracted[0].path, ".gitignore");
    let content = fs::read_to_string(dest.join(".gitignore")).unwrap();
    assert_eq!(content.replace("\r\n", "\n"), "target\nCargo.lock\n");
    let _ = fs::remove_dir_all(&dest);

    let dest2 = temp_dir("extract-selected");
    let selected = vec!["VERSION".to_string()];
    let result = extract(
        &fixture("rar4-plain.rar"),
        &dest2,
        None,
        &selected,
        ConflictMode::FailAndRollback,
        &cancel,
        &SafePolicy::default(),
        &noop_progress,
    )
    .expect("extract selected");
    assert_eq!(result.extracted.len(), 1);
    assert_eq!(result.extracted[0].path, "VERSION");
    assert_eq!(fs::read_to_string(dest2.join("VERSION")).unwrap().len(), 11);
    let _ = fs::remove_dir_all(&dest2);

    let dest3 = temp_dir("extract-missing");
    let err = extract(
        &fixture("rar4-plain.rar"),
        &dest3,
        None,
        &["no-such-file.txt".to_string()],
        ConflictMode::FailAndRollback,
        &cancel,
        &SafePolicy::default(),
        &noop_progress,
    )
    .unwrap_err();
    assert_eq!(err.code, ArchiveErrorCode::InvalidRequest);
    assert!(!dest3.join("no-such-file.txt").exists());
    let _ = fs::remove_dir_all(&dest3);
}

#[test]
fn conflict_policies_keep_or_backup_existing_target() {
    let cancel = AtomicBool::new(false);
    let dest = temp_dir("conflict");
    let target = dest.join(".gitignore");
    fs::write(&target, b"user-owned").unwrap();

    let err = extract(
        &fixture("rar5-solid.rar"),
        &dest,
        None,
        &[],
        ConflictMode::FailAndRollback,
        &cancel,
        &SafePolicy::default(),
        &noop_progress,
    )
    .unwrap_err();
    assert_eq!(err.code, ArchiveErrorCode::TargetConflicts);
    assert_eq!(fs::read(&target).unwrap(), b"user-owned");

    let skipped = extract(
        &fixture("rar5-solid.rar"),
        &dest,
        None,
        &[],
        ConflictMode::SkipExisting,
        &cancel,
        &SafePolicy::default(),
        &noop_progress,
    )
    .expect("skip existing");
    assert_eq!(skipped.skipped_existing.len(), 1);
    assert_eq!(fs::read(&target).unwrap(), b"user-owned");

    let replaced = extract(
        &fixture("rar5-solid.rar"),
        &dest,
        None,
        &[],
        ConflictMode::OverwriteWithBackup,
        &cancel,
        &SafePolicy::default(),
        &noop_progress,
    )
    .expect("overwrite with backup");
    assert_eq!(replaced.replaced_with_backup, 1);
    assert_eq!(fs::read_to_string(&target).unwrap().len(), 18);
    let _ = fs::remove_dir_all(&dest);
}

#[test]
fn corrupt_rar_is_rejected_without_output() {
    let dir = temp_dir("corrupt");
    let bad = dir.join("bad.rar");
    let mut bytes = fs::read(fixture("rar5-solid.rar")).unwrap();
    // 翻转压缩数据区中部字节，必须由 CRC 校验拦截。
    let pos = 75;
    bytes[pos] ^= 0xFF;
    fs::write(&bad, bytes).unwrap();
    let cancel = AtomicBool::new(false);
    let err = verify(&bad, None, &cancel, &noop_progress).unwrap_err();
    assert_eq!(err.code, ArchiveErrorCode::CorruptedData);

    let tiny = dir.join("tiny.rar");
    fs::write(&tiny, b"Rar!\x1a\x07\x01\x00").unwrap();
    let err = open(&tiny, None).unwrap_err();
    assert_eq!(err.code, ArchiveErrorCode::IncompleteArchive);
    let _ = fs::remove_dir_all(&dir);
}

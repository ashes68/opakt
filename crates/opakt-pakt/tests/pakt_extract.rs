use opakt_pakt::{
    extract_archive_with_control, verify_archive_with_control, CancelToken, Credential,
    ExtractedKindInfo, PaktFailureKind, PaktPhase, PaktProgress,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/corpus")
        .join(name)
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "opakt-pakt-{label}-{}-{}-{stamp}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn members(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|value| (*value).to_string()).collect()
}

#[test]
fn verify_with_control_reports_bricks_and_final_total() {
    let events: Mutex<Vec<PaktProgress>> = Mutex::new(Vec::new());
    let verified = verify_archive_with_control(
        &fixture("p0a-plain.pakt"),
        Credential::Plaintext,
        &CancelToken::new(),
        |progress| events.lock().expect("events lock").push(progress),
    )
    .expect("controlled verify plaintext");
    let events = events.into_inner().expect("events inner");

    assert_eq!(verified.entries_verified, 4);
    assert_eq!(
        events.first().map(|event| event.phase),
        Some(PaktPhase::Verify)
    );
    assert!(events.iter().all(|event| event.phase == PaktPhase::Verify));
    assert!(events.iter().all(|event| event.total_bricks == Some(2)));
    assert_eq!(events.last().map(|event| event.completed_bricks), Some(2));
    assert_eq!(
        events.last().and_then(|event| event.total_bytes),
        Some(13471)
    );
    assert!(events
        .last()
        .is_some_and(|event| event.processed_bytes > 1198 && event.processed_bytes < 13471));
}

#[test]
fn pre_cancelled_verify_reports_cancelled_without_result() {
    let token = CancelToken::new();
    token.cancel();
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let failure = verify_archive_with_control(
        &fixture("p0a-plain.pakt"),
        Credential::Plaintext,
        &token,
        |_| {
            calls.fetch_add(1, Ordering::Relaxed);
        },
    )
    .expect_err("pre-cancelled verify must stop");
    assert_eq!(failure.kind(), PaktFailureKind::Cancelled);
    assert_eq!(failure.pakt_code(), None);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[test]
fn full_extract_matches_corpus_and_reports_verify_then_extract() {
    let temp = TempDir::new("full");
    let dest = temp.path().join("out");
    let events: Mutex<Vec<PaktProgress>> = Mutex::new(Vec::new());

    let report = extract_archive_with_control(
        &fixture("p0a-plain.pakt"),
        &dest,
        Credential::Plaintext,
        &[],
        &CancelToken::new(),
        |progress| events.lock().expect("events lock").push(progress),
    )
    .expect("full extraction");
    let events = events.into_inner().expect("events inner");

    assert_eq!(report.extracted.len(), 4);
    assert!(report
        .extracted
        .iter()
        .all(|entry| entry.kind == ExtractedKindInfo::File));
    let paths: Vec<&str> = report
        .extracted
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    assert_eq!(
        paths,
        ["empty.txt", "notes.md", "numbers.bin", "readme.txt"]
    );
    assert_eq!(report.extracted[2].bytes, 1024);
    assert!(report.warnings.is_empty());

    assert_eq!(
        std::fs::read(dest.join("numbers.bin")).expect("read extracted numbers"),
        std::fs::read(corpus("data/numbers.bin")).expect("read corpus numbers")
    );
    assert_eq!(
        std::fs::read(dest.join("readme.txt")).expect("read extracted readme"),
        std::fs::read(corpus("readme.txt")).expect("read corpus readme")
    );
    assert_eq!(
        std::fs::read(dest.join("empty.txt")).expect("read extracted empty"),
        std::fs::read(corpus("empty.txt")).expect("read corpus empty")
    );
    assert_eq!(
        std::fs::read(dest.join("notes.md")).expect("read extracted notes"),
        std::fs::read(corpus("notes.md")).expect("read corpus notes")
    );

    assert!(events.iter().any(|event| event.phase == PaktPhase::Verify));
    assert!(events.iter().any(|event| event.phase == PaktPhase::Extract));
    let extract_events: Vec<_> = events
        .iter()
        .filter(|event| event.phase == PaktPhase::Extract)
        .collect();
    assert_eq!(extract_events.len(), 4);
    let last = extract_events.last().expect("extract progress");
    assert_eq!(last.completed_bricks, 0);
    assert_eq!(last.total_bricks, None);
    assert_eq!(last.total_bytes, Some(1198));
    assert_eq!(last.processed_bytes, 1198);
}

#[test]
fn selected_extract_only_writes_selected_member_without_verify_phase() {
    let temp = TempDir::new("selected");
    let dest = temp.path().join("out");
    let events: Mutex<Vec<PaktProgress>> = Mutex::new(Vec::new());

    let report = extract_archive_with_control(
        &fixture("p0a-plain.pakt"),
        &dest,
        Credential::Plaintext,
        &members(&["numbers.bin"]),
        &CancelToken::new(),
        |progress| events.lock().expect("events lock").push(progress),
    )
    .expect("selected extraction");
    let events = events.into_inner().expect("events inner");

    assert_eq!(report.extracted.len(), 1);
    assert_eq!(report.extracted[0].path, "numbers.bin");
    assert_eq!(report.extracted[0].bytes, 1024);
    assert_eq!(
        std::fs::read(dest.join("numbers.bin")).expect("read selected member"),
        std::fs::read(corpus("data/numbers.bin")).expect("read corpus numbers")
    );
    assert!(!dest.join("readme.txt").exists());
    assert!(!dest.join("empty.txt").exists());
    assert!(events
        .iter()
        .all(|event| { matches!(event.phase, PaktPhase::StreamFile | PaktPhase::Extract) }));
    assert!(events
        .iter()
        .any(|event| event.phase == PaktPhase::StreamFile));
    let last = events.last().expect("selected extract progress");
    assert_eq!(last.phase, PaktPhase::Extract);
    assert_eq!(last.processed_bytes, 1024);
    assert_eq!(last.total_bytes, Some(1024));
}

#[test]
fn extract_never_overwrites_existing_entry_and_rejects_before_writing() {
    let temp = TempDir::new("conflict");
    let dest = temp.path().join("out");
    std::fs::create_dir_all(&dest).expect("create output dir");
    std::fs::write(dest.join("numbers.bin"), b"sentinel").expect("write sentinel");

    let failure = extract_archive_with_control(
        &fixture("p0a-plain.pakt"),
        &dest,
        Credential::Plaintext,
        &[],
        &CancelToken::new(),
        |_| {},
    )
    .expect_err("existing destination entry must not be overwritten");

    assert_eq!(failure.failure.kind(), PaktFailureKind::Protocol);
    assert_eq!(failure.failure.pakt_name(), Some("E_PATH"));
    assert_eq!(failure.failure.pakt_code(), Some(0x13));
    assert_eq!(
        std::fs::read(dest.join("numbers.bin")).expect("read sentinel"),
        b"sentinel"
    );
    // Pakt 全量提取融合扫描（34eb797）在校验与写临时文件前先做目标占用预检：
    // 冲突直接 E_PATH 且不发布任何条目，因此报告里没有此前已“提交”的条目。
    assert!(
        failure.report.extracted.is_empty(),
        "全量提取遇到占用应在写入前整体拒绝，不产生已发布条目"
    );
    assert!(!dest.join("readme.txt").exists());
    assert!(!dest.join("empty.txt").exists());
    assert!(!dest.join("notes.md").exists());
}

#[test]
fn full_extract_cancel_during_verify_leaves_destination_untouched() {
    let temp = TempDir::new("cancel-verify");
    let dest = temp.path().join("out");
    let token = CancelToken::new();
    let observer_token = token.clone();

    let failure = extract_archive_with_control(
        &fixture("p0a-plain.pakt"),
        &dest,
        Credential::Plaintext,
        &[],
        &token,
        move |progress| {
            if progress.phase == PaktPhase::Verify {
                observer_token.cancel();
            }
        },
    )
    .expect_err("cancelling during full verification must stop before creating output");

    assert_eq!(failure.failure.kind(), PaktFailureKind::Cancelled);
    assert!(failure.report.extracted.is_empty());
    assert!(!dest.exists());
}

#[test]
fn selected_extract_cancel_after_first_entry_keeps_committed_member() {
    let temp = TempDir::new("cancel-extract");
    let dest = temp.path().join("out");
    let token = CancelToken::new();
    let observer_token = token.clone();

    let failure = extract_archive_with_control(
        &fixture("p0a-plain.pakt"),
        &dest,
        Credential::Plaintext,
        &members(&["empty.txt", "notes.md"]),
        &token,
        move |progress| {
            if progress.phase == PaktPhase::Extract {
                observer_token.cancel();
            }
        },
    )
    .expect_err("cancellation must stop before the second committed entry");

    assert_eq!(failure.failure.kind(), PaktFailureKind::Cancelled);
    let extracted: Vec<&str> = failure
        .report
        .extracted
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    assert_eq!(extracted, ["empty.txt"]);
    assert!(dest.join("empty.txt").exists());
    assert!(!dest.join("notes.md").exists());
}

#[test]
fn selected_extract_rejects_missing_member_before_writing() {
    let temp = TempDir::new("missing-member");
    let dest = temp.path().join("out");

    let failure = extract_archive_with_control(
        &fixture("p0a-plain.pakt"),
        &dest,
        Credential::Plaintext,
        &members(&["missing.txt"]),
        &CancelToken::new(),
        |_| {},
    )
    .expect_err("missing member must fail before creating destination");

    assert_eq!(failure.failure.kind(), PaktFailureKind::Argument);
    assert!(failure.report.extracted.is_empty());
    assert!(!dest.exists());
}

#[test]
fn encrypted_extract_requires_password_and_keeps_destination_empty_on_failure() {
    let temp = TempDir::new("encrypted");
    let wrong_dest = temp.path().join("wrong");
    let wrong = extract_archive_with_control(
        &fixture("p0a-encrypted.pakt"),
        &wrong_dest,
        Credential::Plaintext,
        &[],
        &CancelToken::new(),
        |_| {},
    )
    .expect_err("missing password must fail");
    assert_eq!(wrong.failure.kind(), PaktFailureKind::Protocol);
    assert_eq!(wrong.failure.pakt_name(), Some("E_UNLOCK_FAILED"));
    assert!(wrong.report.extracted.is_empty());
    assert!(!wrong_dest.exists());

    let good_dest = temp.path().join("good");
    let report = extract_archive_with_control(
        &fixture("p0a-encrypted.pakt"),
        &good_dest,
        Credential::Password("p0a-demo-pass"),
        &[],
        &CancelToken::new(),
        |_| {},
    )
    .expect("correct password extracts encrypted archive");
    assert_eq!(report.extracted.len(), 4);
    assert!(report
        .warnings
        .iter()
        .all(|warning| !warning.path.is_empty()));
    assert!(good_dest.join("readme.txt").exists());
}

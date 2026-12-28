use opakt_bridge::{ExtractFailureDto, OpaktService, OperationEventDto, PHASE_NAME};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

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
            "opakt-bridge-{label}-{}-{}-{stamp}",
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

type EventLog = Arc<Mutex<Vec<OperationEventDto>>>;

fn event_log() -> EventLog {
    Arc::new(Mutex::new(Vec::new()))
}

fn observer(log: EventLog) -> impl Fn(OperationEventDto) + Send + Sync {
    move |event| log.lock().expect("event log lock").push(event)
}

fn make_dest(temp: &TempDir, name: &str) -> PathBuf {
    let path = temp.path().join(name);
    std::fs::create_dir_all(&path).expect("create destination dir");
    path
}

fn assert_corpus_extracted(dest: &Path) {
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
}

const PLAIN_ROOT: &str = "dad0be79634db02deb601dc231b9ffad941fc9c9337051876c3f6d83107ad108";
const ENCRYPTED_ROOT: &str = "a05ba5fbaf2837d143b351e0b82d33e5c21d61e2a3e9432e3573ffa9c6d5fef0";

#[test]
fn capabilities_are_honest_about_pack_and_read_scope() {
    let service = OpaktService::new();
    let caps = service.capabilities();
    assert_eq!(caps.api_version, "p0d-v1");
    assert_eq!(caps.phase, PHASE_NAME);
    assert_eq!(PHASE_NAME, "P0-D");
    assert!(caps.offline_only);
    assert_eq!(caps.formats.len(), opakt_bridge::FORMAT_IDS.len());
    let pakt = caps
        .formats
        .iter()
        .find(|format| format.id == "pakt")
        .expect("pakt capability row");
    assert_eq!(pakt.id, "pakt");
    assert!(pakt.read);
    assert!(pakt.write);
    assert!(pakt.list);
    assert!(pakt.verify);
    assert!(pakt.extract_member);
    assert!(pakt.notes.contains("取消"));
    assert!(caps
        .notes
        .iter()
        .any(|note| note.contains("提取") || note.contains("压缩包")));
}

#[test]
fn register_selection_never_exposes_path() {
    let service = OpaktService::new();
    let selection = service
        .register_selection(fixture("p0a-plain.pakt"))
        .expect("register plaintext selection");
    assert!(selection.selection_id.starts_with("sel-"));
    assert_eq!(selection.display_name, "p0a-plain.pakt");
    assert_eq!(selection.size_bytes, 13_471);

    let json = serde_json::to_value(&selection).expect("serialize selection");
    let object = json.as_object().expect("selection JSON object");
    assert!(object.contains_key("selectionId"));
    assert!(object.contains_key("displayName"));
    assert!(object.contains_key("sizeBytes"));
    assert!(!object.contains_key("path"));
    assert!(!json.to_string().contains("Desktop"));
}

#[test]
fn register_destination_never_exposes_path() {
    let temp = TempDir::new("dest");
    let folder = make_dest(&temp, "导出目标");
    let service = OpaktService::new();
    let destination = service
        .register_destination(folder)
        .expect("register destination");
    assert!(destination.destination_id.starts_with("dest-"));
    assert_eq!(destination.display_name, "导出目标");

    let json = serde_json::to_value(&destination).expect("serialize destination");
    let object = json.as_object().expect("destination JSON object");
    assert!(object.contains_key("destinationId"));
    assert!(object.contains_key("displayName"));
    assert!(!object.contains_key("path"));
    let json_text = json.to_string();
    assert!(!json_text.contains("Desktop"));
    assert!(!json_text.contains(temp.path().to_string_lossy().as_ref()));

    let file = fixture("p0a-plain.pakt");
    let file_error = service
        .register_destination(file)
        .expect_err("file is not a destination folder");
    assert_eq!(file_error.code, "INVALID_DESTINATION");

    let missing_error = service
        .register_destination(temp.path().join("missing"))
        .expect_err("missing destination must fail");
    assert_eq!(missing_error.code, "INVALID_DESTINATION");
}

#[test]
fn open_and_verify_plaintext_through_opaque_ids() {
    let service = OpaktService::new();
    let selection = service
        .register_selection(fixture("p0a-plain.pakt"))
        .expect("register");

    let probe = service
        .probe_archive(&selection.selection_id)
        .expect("probe");
    assert!(!probe.requires_password);
    assert!(probe.header.plaintext);
    assert!(probe.operation_id.starts_with("op-"));

    let opened = service
        .open_archive(&selection.selection_id, None)
        .expect("open plaintext");
    assert_eq!(opened.entries.len(), 4);
    assert_eq!(opened.name_policy, 1);
    assert_eq!(opened.name_policy_label, "portable");
    assert_eq!(opened.entries[2].path, "numbers.bin");
    assert_eq!(opened.entries[2].size, 1024);
    assert_eq!(opened.entries[2].kind, "file");
    assert_eq!(opened.entries[2].kind_code, 1);
    assert!(opened.entries[2].has_content_hash);

    let verified = service
        .verify_archive(&selection.selection_id, None)
        .expect("verify plaintext");
    assert_eq!(verified.entries_verified, 4);
    assert_eq!(verified.merkle_root_hex, PLAIN_ROOT);
    assert!(!verified.used_mirror);
    assert!(verified.signature_fingerprint_hex.is_none());
    assert_eq!(verified.signature_trust, "not_evaluated");
    assert!(!verified.external_root_checked);
}

#[test]
fn encrypted_archive_requires_password_and_never_leaks_it() {
    let service = OpaktService::new();
    let selection = service
        .register_selection(fixture("p0a-encrypted.pakt"))
        .expect("register encrypted");

    let probe = service
        .probe_archive(&selection.selection_id)
        .expect("probe encrypted");
    assert!(probe.requires_password);
    assert!(!probe.header.plaintext);

    let missing = service
        .open_archive(&selection.selection_id, None)
        .expect_err("missing password must fail");
    assert_eq!(missing.code, "PAKT_ERROR");
    assert_eq!(missing.pakt_code, Some(0x09));
    assert_eq!(missing.pakt_name.as_deref(), Some("E_UNLOCK_FAILED"));
    assert!(!missing.message.contains("p0a-demo-pass"));
    assert!(!missing.message.contains("Desktop"));

    let opened = service
        .open_archive(&selection.selection_id, Some("p0a-demo-pass".to_string()))
        .expect("correct password opens encrypted archive");
    assert_eq!(opened.entries.len(), 4);
    let opened_json = serde_json::to_string(&opened).expect("serialize opened");
    assert!(!opened_json.contains("p0a-demo-pass"));

    let verified = service
        .verify_archive(&selection.selection_id, Some("p0a-demo-pass".to_string()))
        .expect("verify encrypted");
    assert_eq!(verified.entries_verified, 4);
    assert_eq!(verified.merkle_root_hex, ENCRYPTED_ROOT);
}

#[test]
fn verify_controlled_emits_started_and_brick_progress() {
    let service = OpaktService::new();
    let selection = service
        .register_selection(fixture("p0a-plain.pakt"))
        .expect("register");
    let log = event_log();
    let verified = service
        .verify_archive_controlled(&selection.selection_id, None, observer(log.clone()))
        .expect("controlled verify");
    let events = log.lock().expect("events lock").clone();

    assert_eq!(verified.entries_verified, 4);
    assert_eq!(verified.merkle_root_hex, PLAIN_ROOT);
    assert_eq!(events[0].kind, "verify");
    assert_eq!(events[0].phase, None);
    assert_eq!(events[0].operation_id, verified.operation_id);
    assert!(events.iter().skip(1).all(|event| event.kind == "verify"));
    assert!(events
        .iter()
        .skip(1)
        .any(|event| event.phase.as_deref() == Some("verify")
            && event.total_bricks == Some(2)
            && event.completed_bricks == 2));
    assert!(!service
        .cancel_operation(&verified.operation_id)
        .expect("cancel lookup after finish"));
}

#[test]
fn verify_controlled_can_be_cancelled_through_registry() {
    let service = Arc::new(OpaktService::new());
    let selection = service
        .register_selection(fixture("p0a-plain.pakt"))
        .expect("register");
    let events: EventLog = event_log();
    let cancel_results: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));
    let service_for_observer = service.clone();
    let events_for_observer = events.clone();
    let cancel_for_observer = cancel_results.clone();
    let observer = move |event: OperationEventDto| {
        if event.phase.is_some() {
            let cancelled = service_for_observer
                .cancel_operation(&event.operation_id)
                .expect("cancel active operation");
            cancel_for_observer
                .lock()
                .expect("cancel lock")
                .push(cancelled);
        }
        events_for_observer.lock().expect("events lock").push(event);
    };
    let error = service
        .verify_archive_controlled(&selection.selection_id, None, observer)
        .expect_err("cancelled verify must not report success");
    assert_eq!(error.code, "CANCELLED");
    assert_eq!(error.pakt_code, None);
    assert_eq!(error.pakt_name, None);
    assert!(cancel_results
        .lock()
        .expect("cancel lock")
        .iter()
        .any(|value| *value));
    let recorded = events.lock().expect("events lock").clone();
    let operation_id = recorded
        .first()
        .expect("started event")
        .operation_id
        .clone();
    assert!(!service
        .cancel_operation(&operation_id)
        .expect("lookup after cancellation"));
}

#[test]
fn full_extract_reports_progress_and_writes_corpus() {
    let temp = TempDir::new("full");
    let dest = make_dest(&temp, "out");
    let service = OpaktService::new();
    let selection = service
        .register_selection(fixture("p0a-plain.pakt"))
        .expect("register");
    let destination = service
        .register_destination(dest.clone())
        .expect("register destination");
    let log = event_log();
    let extracted = service
        .extract_archive_controlled(
            &selection.selection_id,
            None,
            &destination.destination_id,
            Vec::new(),
            observer(log.clone()),
        )
        .expect("full extraction");
    let events = log.lock().expect("events lock").clone();

    assert_eq!(extracted.mode, "full");
    assert_eq!(extracted.requested_member_count, 0);
    assert_eq!(extracted.report.extracted.len(), 4);
    assert_eq!(extracted.report.extracted[2].path, "numbers.bin");
    assert_eq!(extracted.report.extracted[2].kind, "file");
    assert_eq!(extracted.report.extracted[2].bytes, 1024);
    assert_corpus_extracted(&dest);

    let json = serde_json::to_string(&extracted).expect("serialize extract result");
    assert!(json.contains("\"extracted\""));
    assert!(!json.contains("Desktop"));
    assert!(!json.contains(temp.path().to_string_lossy().as_ref()));

    assert_eq!(events[0].kind, "extract");
    assert_eq!(events[0].phase, None);
    assert_eq!(events[0].operation_id, extracted.operation_id);
    assert!(events
        .iter()
        .skip(1)
        .any(|event| event.phase.as_deref() == Some("verify")));
    // 自 Pakt 全量提取融合扫描（34eb797）起，整档校验阶段只发 verify 砖进度，
    // 不再按砖交错 streamFile；streamFile 仅保留给按成员选择提取路径。
    assert!(events
        .iter()
        .skip(1)
        .all(|event| event.phase.as_deref() != Some("streamFile")));
    let last = events.last().expect("last progress event");
    assert_eq!(last.phase.as_deref(), Some("extract"));
    assert_eq!(last.processed_bytes, 1198);
    assert_eq!(last.total_bytes, Some(1198));
}

#[test]
fn selected_extract_only_writes_selected_member_without_verify_phase() {
    let temp = TempDir::new("selected");
    let dest = make_dest(&temp, "out");
    let service = OpaktService::new();
    let selection = service
        .register_selection(fixture("p0a-plain.pakt"))
        .expect("register");
    let destination = service
        .register_destination(dest.clone())
        .expect("register destination");
    let log = event_log();
    let extracted = service
        .extract_archive_controlled(
            &selection.selection_id,
            None,
            &destination.destination_id,
            vec!["numbers.bin".to_string()],
            observer(log.clone()),
        )
        .expect("selected extraction");
    let events = log.lock().expect("events lock").clone();

    assert_eq!(extracted.mode, "selected");
    assert_eq!(extracted.requested_member_count, 1);
    assert_eq!(extracted.report.extracted.len(), 1);
    assert_eq!(extracted.report.extracted[0].path, "numbers.bin");
    assert_eq!(
        std::fs::read(dest.join("numbers.bin")).expect("read numbers"),
        std::fs::read(corpus("data/numbers.bin")).expect("read corpus numbers")
    );
    assert!(!dest.join("readme.txt").exists());
    assert!(!dest.join("notes.md").exists());

    assert!(events
        .iter()
        .skip(1)
        .all(|event| matches!(event.phase.as_deref(), Some("streamFile" | "extract"))));
    assert!(events
        .iter()
        .skip(1)
        .any(|event| event.phase.as_deref() == Some("streamFile")));
    let last = events.last().expect("last event");
    assert_eq!(last.phase.as_deref(), Some("extract"));
    assert_eq!(last.processed_bytes, 1024);
    assert_eq!(last.total_bytes, Some(1024));
}

#[test]
fn full_extract_conflict_is_rejected_before_writing_anything() {
    let temp = TempDir::new("conflict");
    let dest = make_dest(&temp, "out");
    std::fs::write(dest.join("numbers.bin"), b"sentinel").expect("write sentinel");
    let service = OpaktService::new();
    let selection = service
        .register_selection(fixture("p0a-plain.pakt"))
        .expect("register");
    let destination = service
        .register_destination(dest.clone())
        .expect("register destination");
    let log = event_log();
    let failure: ExtractFailureDto = service
        .extract_archive_controlled(
            &selection.selection_id,
            None,
            &destination.destination_id,
            Vec::new(),
            observer(log),
        )
        .expect_err("existing entry must cause E_PATH");

    assert_eq!(failure.error.code, "PAKT_ERROR");
    assert_eq!(failure.error.pakt_code, Some(0x13));
    assert_eq!(failure.error.pakt_name.as_deref(), Some("E_PATH"));
    // Pakt 全量提取融合扫描（34eb797）在校验与写临时文件前先做目标占用预检：
    // 冲突直接 E_PATH 且不发布任何条目，因此报告里没有此前已“提交”的条目。
    assert!(
        failure.report.extracted.is_empty(),
        "全量提取遇到占用应在写入前整体拒绝，不产生已发布条目"
    );
    assert_eq!(
        std::fs::read(dest.join("numbers.bin")).expect("read sentinel"),
        b"sentinel"
    );
    assert!(!dest.join("readme.txt").exists());
    assert!(!dest.join("empty.txt").exists());
    assert!(!dest.join("notes.md").exists());

    let json = serde_json::to_string(&failure).expect("serialize failure");
    assert!(!json.contains("Desktop"));
    assert!(!json.contains(temp.path().to_string_lossy().as_ref()));
    assert!(!failure.error.message.contains("Desktop"));
}

#[test]
fn selected_extract_cancel_preserves_partial_report_and_committed_member() {
    let temp = TempDir::new("cancel");
    let dest = make_dest(&temp, "out");
    let service = Arc::new(OpaktService::new());
    let selection = service
        .register_selection(fixture("p0a-plain.pakt"))
        .expect("register");
    let destination = service
        .register_destination(dest.clone())
        .expect("register destination");
    let service_for_observer = service.clone();
    let log = event_log();
    let log_for_observer = log.clone();
    let observer = move |event: OperationEventDto| {
        if event.phase.as_deref() == Some("extract") {
            let _ = service_for_observer.cancel_operation(&event.operation_id);
        }
        log_for_observer.lock().expect("events lock").push(event);
    };
    let failure = service
        .extract_archive_controlled(
            &selection.selection_id,
            None,
            &destination.destination_id,
            vec!["empty.txt".to_string(), "notes.md".to_string()],
            observer,
        )
        .expect_err("cancelled extraction must return a failure envelope");

    assert_eq!(failure.error.code, "CANCELLED");
    assert_eq!(failure.error.pakt_code, None);
    let extracted: Vec<&str> = failure
        .report
        .extracted
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    assert_eq!(extracted, ["empty.txt"]);
    assert!(dest.join("empty.txt").exists());
    assert!(!dest.join("notes.md").exists());

    let recorded = log.lock().expect("events lock").clone();
    let operation_id = recorded[0].operation_id.clone();
    assert!(!service
        .cancel_operation(&operation_id)
        .expect("lookup after cancel"));
}

#[test]
fn extract_rejects_invalid_members_and_destination_without_writing() {
    let temp = TempDir::new("invalid");
    let dest = make_dest(&temp, "out");
    let service = OpaktService::new();
    let selection = service
        .register_selection(fixture("p0a-plain.pakt"))
        .expect("register");
    let destination = service
        .register_destination(dest.clone())
        .expect("register destination");

    let missing = service
        .extract_archive_controlled(
            &selection.selection_id,
            None,
            &destination.destination_id,
            vec!["missing.txt".to_string()],
            |_| {},
        )
        .expect_err("missing member must fail");
    assert_eq!(missing.error.code, "INVALID_REQUEST");
    assert!(missing.report.extracted.is_empty());

    let duplicate = service
        .extract_archive_controlled(
            &selection.selection_id,
            None,
            &destination.destination_id,
            vec!["numbers.bin".to_string(), "numbers.bin".to_string()],
            |_| {},
        )
        .expect_err("duplicate member must fail");
    assert_eq!(duplicate.error.code, "INVALID_REQUEST");
    assert!(duplicate.report.extracted.is_empty());
    assert_eq!(
        std::fs::read_dir(&dest).expect("read empty dest").count(),
        0
    );

    let bad_dest = service
        .extract_archive_controlled(
            &selection.selection_id,
            None,
            "dest-missing",
            Vec::new(),
            |_| {},
        )
        .expect_err("unknown destination must fail");
    assert_eq!(bad_dest.error.code, "INVALID_DESTINATION");

    let bad_selection = service
        .extract_archive_controlled(
            "sel-missing",
            None,
            &destination.destination_id,
            Vec::new(),
            |_| {},
        )
        .expect_err("unknown selection must fail");
    assert_eq!(bad_selection.error.code, "SELECTION_NOT_FOUND");
}

#[test]
fn extract_io_error_hides_host_path() {
    let temp = TempDir::new("io");
    let dest = temp.path().join("out");
    std::fs::create_dir_all(&dest).expect("create provisional dest");
    let service = OpaktService::new();
    let selection = service
        .register_selection(fixture("p0a-plain.pakt"))
        .expect("register");
    let destination = service
        .register_destination(dest.clone())
        .expect("register destination");
    std::fs::remove_dir(&dest).expect("remove dest dir");
    std::fs::write(&dest, b"occupied").expect("replace dest with file");

    let failure = service
        .extract_archive_controlled(
            &selection.selection_id,
            None,
            &destination.destination_id,
            vec!["numbers.bin".to_string()],
            |_| {},
        )
        .expect_err("destination replaced by file must fail");
    assert_eq!(failure.error.code, "IO_ERROR");
    assert_eq!(failure.error.pakt_code, None);
    assert!(failure.report.extracted.is_empty());
    assert!(!failure.error.message.contains("Desktop"));
    assert!(!failure
        .error
        .message
        .contains(temp.path().to_string_lossy().as_ref()));
}

#[test]
fn cancel_operation_unknown_and_invalid_ids() {
    let service = OpaktService::new();
    assert!(!service
        .cancel_operation("op-999999")
        .expect("unknown operation is not an error"));
    let empty = service
        .cancel_operation("")
        .expect_err("empty operation id must be rejected");
    assert_eq!(empty.code, "INVALID_REQUEST");
    let long = service
        .cancel_operation(&"x".repeat(65))
        .expect_err("overlong operation id must be rejected");
    assert_eq!(long.code, "INVALID_REQUEST");
}

#[test]
fn unknown_or_invalid_selection_is_rejected() {
    let service = OpaktService::new();
    let unknown = service
        .probe_archive("sel-does-not-exist")
        .expect_err("unknown selection");
    assert_eq!(unknown.code, "SELECTION_NOT_FOUND");

    let empty = service
        .open_archive("", None)
        .expect_err("empty selection id");
    assert_eq!(empty.code, "INVALID_REQUEST");

    let directory = service
        .register_selection(fixture("corpus"))
        .expect_err("directory must be rejected");
    assert_eq!(directory.code, "INVALID_SELECTION");

    let missing = service
        .register_selection(fixture("missing.pakt"))
        .expect_err("missing file must be rejected");
    assert_eq!(missing.code, "IO_ERROR");
}

#[test]
fn wire_dtos_use_camel_case() {
    let service = OpaktService::new();
    let selection = service
        .register_selection(fixture("p0a-plain.pakt"))
        .expect("register");
    let opened = service
        .open_archive(&selection.selection_id, None)
        .expect("open");
    let json = serde_json::to_value(&opened).expect("serialize");
    assert!(json.get("operationId").is_some());
    assert!(json.get("namePolicyLabel").is_some());
    assert!(json["header"].get("suiteName").is_some());
    assert!(json["header"].get("fileSize").is_some());
    assert!(json["entries"][0].get("mtimeUnixMs").is_some());
    assert!(json["entries"][0].get("hasContentHash").is_some());

    let started = OperationEventDto {
        operation_id: "op-000001".to_string(),
        kind: "verify".to_string(),
        phase: None,
        completed_bricks: 0,
        total_bricks: None,
        processed_bytes: 0,
        total_bytes: None,
    };
    let json = serde_json::to_value(&started).expect("serialize event");
    assert!(json.get("operationId").is_some());
    assert!(json.get("completedBricks").is_some());
    assert!(json.get("totalBytes").is_some());
}

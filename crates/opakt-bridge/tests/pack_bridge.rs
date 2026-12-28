use opakt_bridge::{OpaktService, PackOptionsDto};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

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
            "opakt-bridge-pack-{label}-{}-{}-{stamp}",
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

fn pseudo_random_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed
        .wrapping_mul(2862933555777941757)
        .wrapping_add(3037000493);
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state = state
            .wrapping_mul(2862933555777941757)
            .wrapping_add(3037000493);
        out.push((state >> 40) as u8);
    }
    out
}

fn make_fixture_tree(base: &Path) -> PathBuf {
    let dir = base.join("docs-src");
    std::fs::create_dir_all(dir.join("inner")).unwrap();
    std::fs::write(
        dir.join("readme.txt"),
        "Opakt 打包桥接测试内容。\n".repeat(300).as_bytes(),
    )
    .unwrap();
    std::fs::write(dir.join("inner/data.bin"), pseudo_random_bytes(8192, 3)).unwrap();
    dir
}

#[test]
fn pack_source_registration_is_idempotent_and_reports_directory_size() {
    let tmp = TempDir::new("sources");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();

    let s1 = service
        .register_pack_source(src.clone())
        .expect("register dir");
    assert_eq!(s1.kind, "directory");
    assert_eq!(s1.display_name, "docs-src");
    assert_eq!(
        s1.size_bytes,
        8192 + "Opakt 打包桥接测试内容。\n".len() as u64 * 300
    );
    assert!(!format!("{s1:?}").contains(&tmp.path().to_string_lossy().to_string()));

    // Same exact path returns the same opaque id (deduplicated).
    let s2 = service.register_pack_source(src).unwrap();
    assert_eq!(s1.source_id, s2.source_id);

    let file_src = service
        .register_pack_source(tmp.path().join("docs-src/readme.txt"))
        .unwrap();
    assert_eq!(file_src.kind, "file");
    assert_ne!(file_src.source_id, s1.source_id);

    // Missing file returns an IO error.
    assert!(service
        .register_pack_source(tmp.path().join("missing.txt"))
        .is_err());
}

#[test]
fn pack_output_appends_extension_and_refuses_existing_file() {
    let tmp = TempDir::new("outputs");
    let service = OpaktService::new();

    let out = service
        .register_pack_output(tmp.path().join("我的备份"))
        .expect("register output without extension");
    assert_eq!(out.display_name, "我的备份.pakt");
    assert!(!format!("{out:?}").contains(&tmp.path().to_string_lossy().to_string()));

    let occupied = tmp.path().join("occupied.pakt");
    std::fs::write(&occupied, b"keep").unwrap();
    let err = service.register_pack_output(occupied.clone()).unwrap_err();
    assert_eq!(err.pakt_name.as_deref(), Some("E_PATH"));
    assert_eq!(std::fs::read(&occupied).unwrap(), b"keep");
}

#[test]
fn pack_controlled_emits_started_and_pack_progress_and_opens_result() {
    let tmp = TempDir::new("controlled");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let s = service.register_pack_source(src).unwrap();
    let out_path = tmp.path().join("created.pakt");
    let o = service.register_pack_output(out_path.clone()).unwrap();

    type ProgressSnapshot = (Option<String>, u64, Option<u64>);
    let events: Arc<Mutex<Vec<ProgressSnapshot>>> = Arc::new(Mutex::new(Vec::new()));
    let ev_clone = events.clone();
    let result = service
        .pack_archive_controlled(
            std::slice::from_ref(&s.source_id),
            &o.output_id,
            false,
            None,
            &PackOptionsDto::default(),
            move |e| {
                ev_clone
                    .lock()
                    .unwrap()
                    .push((e.phase, e.processed_bytes, e.total_bytes));
            },
        )
        .expect("controlled pack succeeds");

    let evs = events.lock().unwrap();
    assert_eq!(evs[0].0, None, "first event must be started (phase null)");
    assert!(evs
        .iter()
        .any(|(phase, processed, _)| phase.as_deref() == Some("pack") && *processed > 0));
    assert!(evs
        .iter()
        .any(|(_, _, total)| *total == Some(result.logical_input_bytes)));
    drop(evs);

    assert_eq!(result.output_name, "created.pakt");
    assert_eq!(
        result.archive_bytes,
        std::fs::metadata(&out_path).unwrap().len()
    );
    assert_eq!(result.codec_label, "paktlz");
    assert!(result.plaintext);

    // Returned selection id can be opened immediately through the bridge.
    let sel = result
        .selection_id
        .expect("selection id registered for new pack");
    let opened = service
        .open_archive(&sel, None)
        .expect("open newly packed archive");
    assert_eq!(opened.entries.len(), result.entry_count);

    // Operation token is removed from registry after completion.
    assert!(!service.cancel_operation(&result.operation_id).unwrap());
}

#[test]
fn pack_password_rules_and_encryption_mode_match_intent() {
    let tmp = TempDir::new("pw-rules");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let s = service.register_pack_source(src).unwrap();

    // encrypt=true with empty password rejected before starting.
    let out1 = tmp.path().join("p1.pakt");
    let o1 = service.register_pack_output(out1.clone()).unwrap();
    let err = service
        .pack_archive_controlled(
            std::slice::from_ref(&s.source_id),
            &o1.output_id,
            true,
            None,
            &PackOptionsDto::default(),
            |_| {},
        )
        .unwrap_err();
    assert_eq!(err.code, "INVALID_REQUEST");
    assert!(err.message.contains("口令"));
    assert!(!out1.exists());

    // encrypt=true with password produces an encrypted archive.
    let out2 = tmp.path().join("p2.pakt");
    let o2 = service.register_pack_output(out2.clone()).unwrap();
    let r2 = service
        .pack_archive_controlled(
            std::slice::from_ref(&s.source_id),
            &o2.output_id,
            true,
            Some("bridge-pass".to_string()),
            &PackOptionsDto::default(),
            |_| {},
        )
        .expect("encrypted pack");
    assert!(!r2.plaintext);
    assert!(service
        .open_archive(&r2.selection_id.clone().unwrap(), None)
        .is_err());
    assert!(service
        .open_archive(
            &r2.selection_id.clone().unwrap(),
            Some("bridge-pass".to_string())
        )
        .is_ok());

    // encrypt=false ignores any stale password string and produces plaintext.
    let out3 = tmp.path().join("p3.pakt");
    let o3 = service.register_pack_output(out3).unwrap();
    let r3 = service
        .pack_archive_controlled(
            std::slice::from_ref(&s.source_id),
            &o3.output_id,
            false,
            Some("stale-password".to_string()),
            &PackOptionsDto::default(),
            |_| {},
        )
        .unwrap();
    assert!(r3.plaintext);
}

#[test]
fn pack_race_on_existing_output_still_never_overwrites() {
    let tmp = TempDir::new("race-e-path");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let s = service.register_pack_source(src).unwrap();

    let out_path = tmp.path().join("race.pakt");
    let o = service.register_pack_output(out_path.clone()).unwrap();
    // Another program creates the file after the user picked the name.
    std::fs::write(&out_path, b"CREATED-BY-SOMEONE-ELSE").unwrap();

    let err = service
        .pack_archive_controlled(
            std::slice::from_ref(&s.source_id),
            &o.output_id,
            false,
            None,
            &PackOptionsDto::default(),
            |_| {},
        )
        .unwrap_err();
    assert_eq!(err.code, "PAKT_ERROR");
    assert_eq!(err.pakt_name.as_deref(), Some("E_PATH"));
    assert_eq!(
        std::fs::read(&out_path).unwrap(),
        b"CREATED-BY-SOMEONE-ELSE"
    );
}

#[test]
fn pack_rejects_duplicate_top_level_names_before_emitting_events() {
    let tmp = TempDir::new("dup-names");
    std::fs::create_dir_all(tmp.path().join("a")).unwrap();
    std::fs::create_dir_all(tmp.path().join("b")).unwrap();
    std::fs::write(tmp.path().join("a/report.txt"), b"one").unwrap();
    std::fs::write(tmp.path().join("b/report.txt"), b"two").unwrap();

    let service = OpaktService::new();
    let s1 = service
        .register_pack_source(tmp.path().join("a/report.txt"))
        .unwrap();
    let s2 = service
        .register_pack_source(tmp.path().join("b/report.txt"))
        .unwrap();
    let out_path = tmp.path().join("dup.pakt");
    let o = service.register_pack_output(out_path.clone()).unwrap();

    let called = std::sync::atomic::AtomicBool::new(false);
    let err = service
        .pack_archive_controlled(
            &[s1.source_id, s2.source_id],
            &o.output_id,
            false,
            None,
            &PackOptionsDto::default(),
            |_| called.store(true, Ordering::Relaxed),
        )
        .unwrap_err();
    assert_eq!(err.code, "INVALID_REQUEST");
    assert!(err.message.contains("report.txt"));
    assert!(
        !called.load(Ordering::Relaxed),
        "must not start operation on invalid request"
    );
    assert!(!out_path.exists());
}

#[test]
fn pack_cancel_from_progress_event_cleans_registry_and_publishes_nothing() {
    let tmp = TempDir::new("cancel-mid");
    let big = tmp.path().join("large-random.bin");
    std::fs::write(&big, pseudo_random_bytes(24 * 1024 * 1024, 42)).unwrap();

    let service = OpaktService::new();
    let s = service.register_pack_source(big).unwrap();
    let out_path = tmp.path().join("cancelled.pakt");
    let o = service.register_pack_output(out_path.clone()).unwrap();

    let cancelled_requested = std::sync::atomic::AtomicBool::new(false);
    let cancelled_flag = &cancelled_requested;
    let options = PackOptionsDto {
        codec: "store".to_string(),
        ..PackOptionsDto::default()
    };
    let err = service
        .pack_archive_controlled(
            std::slice::from_ref(&s.source_id),
            &o.output_id,
            false,
            None,
            &options,
            |e| {
                if e.kind == "pack" && e.phase.is_some() && e.processed_bytes >= 4 * 1024 * 1024 {
                    cancelled_flag.store(true, Ordering::Relaxed);
                    service.cancel_operation(&e.operation_id).unwrap();
                }
            },
        )
        .unwrap_err();

    assert!(
        cancelled_requested.load(Ordering::Relaxed),
        "observer never triggered cancel"
    );
    assert_eq!(err.code, "CANCELLED");
    assert!(err.message.contains("未生成"));
    assert!(
        !out_path.exists(),
        "cancelled pack must not publish archive"
    );
}

#[test]
fn pack_options_reject_experimental_codec_and_invalid_fec() {
    let tmp = TempDir::new("opt-validation");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let s = service.register_pack_source(src).unwrap();

    for (codec, fec) in [
        ("paktlz-hc", "off"),
        ("lzma", "off"),
        ("auto", "3,1"),
        ("auto", "bogus"),
        ("auto", "turbo"),
    ] {
        let out_path = tmp.path().join(format!("bad-{codec}-{fec}.pakt"));
        let o = service.register_pack_output(out_path.clone()).unwrap();
        let opts = PackOptionsDto {
            codec: codec.to_string(),
            fec: fec.to_string(),
            ..PackOptionsDto::default()
        };
        let err = service
            .pack_archive_controlled(
                std::slice::from_ref(&s.source_id),
                &o.output_id,
                false,
                None,
                &opts,
                |_| {},
            )
            .unwrap_err();
        assert_eq!(err.code, "INVALID_REQUEST", "codec={codec} fec={fec}");
        assert!(!out_path.exists());
    }
}

#[test]
fn pack_compete_mode_and_small_fec_e_arg_mapping() {
    let tmp = TempDir::new("compete-fec");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let s = service.register_pack_source(src).unwrap();

    // Compete with auto codec works and reports "compete".
    let out1 = tmp.path().join("compete.pakt");
    let o1 = service.register_pack_output(out1).unwrap();
    let r = service
        .pack_archive_controlled(
            std::slice::from_ref(&s.source_id),
            &o1.output_id,
            false,
            None,
            &PackOptionsDto {
                codec: "auto".into(),
                compete: true,
                ..PackOptionsDto::default()
            },
            |_| {},
        )
        .expect("compete pack");
    assert_eq!(r.codec_label, "compete");

    // Tiny source with standard 16,2 FEC -> actionable E_ARG message and no file.
    let tiny = tmp.path().join("tiny.txt");
    std::fs::write(&tiny, b"tiny").unwrap();
    let st = service.register_pack_source(tiny).unwrap();
    let out2 = tmp.path().join("tiny-fec.pakt");
    let o2 = service.register_pack_output(out2.clone()).unwrap();
    let err = service
        .pack_archive_controlled(
            &[st.source_id],
            &o2.output_id,
            false,
            None,
            &PackOptionsDto {
                fec: "16,2".into(),
                ..PackOptionsDto::default()
            },
            |_| {},
        )
        .unwrap_err();
    assert_eq!(err.code, "PAKT_ERROR");
    assert_eq!(err.pakt_name.as_deref(), Some("E_ARG"));
    assert!(err.message.contains("FEC"));
    assert!(!out2.exists());
}

#[test]
fn pack_fec_profiles_map_through_bridge_and_legacy_42_still_works() {
    let tmp = TempDir::new("fec-profiles");
    let src = tmp.path().join("five-bricks");
    std::fs::create_dir_all(&src).unwrap();
    for i in 0..5 {
        std::fs::write(src.join(format!("z{i}.bin")), vec![0u8; 4 * 1024 * 1024]).unwrap();
    }
    let service = OpaktService::new();
    let s = service.register_pack_source(src).unwrap();

    for (label, fec, expected_fec) in [
        ("light", "light", true),
        ("balanced", "balanced", true),
        ("legacy-4-2", "4,2", true),
    ] {
        let out = tmp.path().join(format!("{label}.pakt"));
        let o = service.register_pack_output(out.clone()).unwrap();
        let result = service
            .pack_archive_controlled(
                std::slice::from_ref(&s.source_id),
                &o.output_id,
                false,
                None,
                &PackOptionsDto {
                    codec: "paktlz".into(),
                    fec: fec.into(),
                    ..PackOptionsDto::default()
                },
                |_| {},
            )
            .unwrap_or_else(|err| panic!("{label} pack failed: {err:?}"));
        assert_eq!(result.fec, expected_fec, "{label} result.fec");
        assert!(out.exists(), "{label} output must exist");
    }

    // "strong" maps to fixed 16,2: five bricks are insufficient -> E_ARG, not INVALID_REQUEST.
    let strong_out = tmp.path().join("strong.pakt");
    let strong_o = service.register_pack_output(strong_out.clone()).unwrap();
    let err = service
        .pack_archive_controlled(
            std::slice::from_ref(&s.source_id),
            &strong_o.output_id,
            false,
            None,
            &PackOptionsDto {
                codec: "paktlz".into(),
                fec: "strong".into(),
                ..PackOptionsDto::default()
            },
            |_| {},
        )
        .unwrap_err();
    assert_eq!(err.code, "PAKT_ERROR", "unexpected: {err:?}");
    assert_eq!(err.pakt_name.as_deref(), Some("E_ARG"));
    assert!(!strong_out.exists());
}

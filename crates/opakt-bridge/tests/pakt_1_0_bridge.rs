use opakt_bridge::{OpaktService, PackOptionsDto, BRIDGE_API_VERSION};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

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
            "opakt-bridge-pakt10-{label}-{}-{}-{stamp}",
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

fn compressible(len: usize) -> Vec<u8> {
    let unit = b"Opakt bridge Pakt 1.0 alignment payload with natural repetition.\n";
    let mut out = Vec::with_capacity(len + unit.len());
    let mut i = 0u64;
    while out.len() < len {
        i += 1;
        out.extend_from_slice(unit);
        out.extend_from_slice(format!("rec-{i:06} ").as_bytes());
    }
    out.truncate(len);
    out
}

#[test]
fn pack_options_dto_backward_compatible_deserialization() {
    let legacy = r#"{"codec":"paktlz","compete":false,"fec":"off","dictAuto":true}"#;
    let parsed: PackOptionsDto = serde_json::from_str(legacy).expect("legacy payload parses");
    assert_eq!(parsed.codec, "paktlz");
    assert!(parsed.dict_auto);
    assert_eq!(parsed.xz_profile, None);
    assert_eq!(parsed.concurrency, "auto");
    assert_eq!(parsed.threads, 4);

    let empty: PackOptionsDto = serde_json::from_str("{}").expect("empty payload defaults");
    assert_eq!(empty, PackOptionsDto::default());
    assert_eq!(BRIDGE_API_VERSION, "p0c-v1");
}

#[test]
fn pack_validation_reports_specific_xz_and_concurrency_messages() {
    let tmp = TempDir::new("validation");
    let src_file = tmp.path().join("in.txt");
    std::fs::write(&src_file, b"small input").unwrap();
    let service = OpaktService::new();
    let src = service.register_pack_source(src_file).unwrap();

    let cases = vec![
        (
            PackOptionsDto {
                codec: "store".into(),
                xz_profile: Some("fast".into()),
                ..PackOptionsDto::default()
            },
            "XZ 档位",
        ),
        (
            PackOptionsDto {
                xz_profile: Some("turbo".into()),
                ..PackOptionsDto::default()
            },
            "XZ 档位",
        ),
        (
            PackOptionsDto {
                concurrency: "fixed".into(),
                threads: 0,
                ..PackOptionsDto::default()
            },
            "1 到 64",
        ),
        (
            PackOptionsDto {
                concurrency: "fixed".into(),
                threads: 65,
                ..PackOptionsDto::default()
            },
            "1 到 64",
        ),
        (
            PackOptionsDto {
                concurrency: "ludicrous".into(),
                ..PackOptionsDto::default()
            },
            "并发模式",
        ),
    ];

    for (idx, (opts, expect_substr)) in cases.into_iter().enumerate() {
        let out = tmp.path().join(format!("reject-{idx}.pakt"));
        let output = service.register_pack_output(out.clone()).unwrap();
        let err = service
            .pack_archive_controlled(
                std::slice::from_ref(&src.source_id),
                &output.output_id,
                false,
                None,
                &opts,
                |_| {},
            )
            .expect_err("invalid option must be rejected");
        assert_eq!(err.code, "INVALID_REQUEST");
        assert!(
            err.message.contains(expect_substr),
            "expected message containing '{expect_substr}', got '{}'",
            err.message
        );
        assert!(!out.exists(), "failed validation leaves no file");
    }
}

#[test]
fn pack_verify_extract_return_execution_summaries_without_path_leak() {
    let tmp = TempDir::new("e2e");
    let data = compressible(10 * 1024 * 1024);
    let src_file = tmp.path().join("payload.txt");
    std::fs::write(&src_file, &data).unwrap();

    let service = OpaktService::new();
    let src = service.register_pack_source(src_file).unwrap();
    let out_path = tmp.path().join("created.pakt");
    let output = service.register_pack_output(out_path.clone()).unwrap();

    let opts = PackOptionsDto {
        codec: "xz".into(),
        xz_profile: Some("fast".into()),
        concurrency: "fixed".into(),
        threads: 2,
        ..PackOptionsDto::default()
    };
    let pack = service
        .pack_archive_controlled(
            std::slice::from_ref(&src.source_id),
            &output.output_id,
            false,
            None,
            &opts,
            |_| {},
        )
        .expect("pack xz fast with fixed concurrency");
    assert_eq!(pack.codec_label, "xz");
    let exec = pack.execution.as_ref().expect("pack execution summary");
    assert_eq!(exec.operation, "pack");
    assert_eq!(exec.mode, "fixed");
    assert!(exec.actual.as_ref().is_some_and(|a| a.within_planned_peak));

    let sel_id = pack.selection_id.clone().expect("selection registered");
    let verify = service
        .verify_archive_controlled(&sel_id, None, |_| {})
        .expect("verify ok");
    assert_eq!(verify.merkle_root_hex, pack.merkle_root_hex);
    let vexec = verify.execution.as_ref().expect("verify execution summary");
    assert_eq!(vexec.operation, "verify");
    assert!(vexec.actual.as_ref().is_some_and(|a| a.within_planned_peak));

    let dest = tmp.path().join("dest-folder");
    std::fs::create_dir_all(&dest).unwrap();
    let dest_dto = service.register_destination(dest.clone()).unwrap();
    let extract = service
        .extract_archive_controlled(&sel_id, None, &dest_dto.destination_id, Vec::new(), |_| {})
        .expect("extract ok");
    let eexec = extract
        .execution
        .as_ref()
        .expect("extract execution summary");
    assert_eq!(eexec.operation, "extract");
    assert!(
        eexec.actual.is_none(),
        "extract has no aggregate actual report"
    );

    // Locate extracted file (full extract of single top-level file writes payload.txt or folder/payload.txt).
    let candidate1 = dest.join("payload.txt");
    let candidate2 = dest.join("dest-folder/payload.txt");
    let content = if candidate1.exists() {
        std::fs::read(candidate1).unwrap()
    } else if candidate2.exists() {
        std::fs::read(candidate2).unwrap()
    } else {
        // Walk one level to find payload.txt (top-level dir archive wraps under folder name).
        let mut found = None;
        for entry in std::fs::read_dir(&dest).unwrap().flatten() {
            let p = entry.path().join("payload.txt");
            if p.exists() {
                found = Some(std::fs::read(p).unwrap());
            }
        }
        found.expect("extracted payload.txt found")
    };
    assert_eq!(content, data);

    let caps = service.capabilities();
    assert_eq!(caps.api_version, "p0c-v1");
    assert!(caps.formats[0].notes.contains("pakt-engine 1.0.1"));
    assert!(!caps.formats[0].notes.contains("preview.2"));

    // Privacy invariant: DTOs never serialize host temp directory paths.
    let tmp_str = tmp.path().to_string_lossy().to_string();
    let json = serde_json::to_string(&serde_json::json!({
        "pack": pack,
        "verify": verify,
        "extract": extract,
    }))
    .unwrap();
    assert!(
        !json.contains(&tmp_str),
        "execution summary or DTO must not leak host filesystem paths"
    );
}

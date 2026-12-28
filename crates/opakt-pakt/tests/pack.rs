use opakt_pakt::{
    extract_archive_with_control, open_archive, pack_archive_with_control, probe_archive,
    verify_archive, verify_archive_with_control, CancelToken, Credential, FecProfile, PackCodec,
    PackConfig, PaktFailureKind, PaktPhase,
};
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
            "opakt-pack-{label}-{}-{}-{stamp}",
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
    let mut state = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        out.push((state >> 56) as u8);
    }
    out
}

fn make_sample_tree(base: &Path) -> (PathBuf, usize) {
    let src = base.join("sample-src");
    std::fs::create_dir_all(src.join("sub")).expect("create sub dir");
    std::fs::create_dir_all(src.join("emptydir")).expect("create empty dir");
    let text =
        "Opakt 打包对齐测试：中文内容与自然文本重复片段，用于验证 PaktLZ 压缩效果。\n".repeat(400);
    let binary = pseudo_random_bytes(4096, 7);
    std::fs::write(src.join("hello.txt"), text.as_bytes()).expect("write hello.txt");
    std::fs::write(src.join("sub/nested.bin"), &binary).expect("write nested.bin");
    std::fs::write(src.join("empty.txt"), b"").expect("write empty.txt");
    let logical = text.len() + binary.len();
    (src, logical)
}

#[test]
fn default_config_matches_cli_paktlz_and_roundtrips() {
    let tmp = TempDir::new("default-rt");
    let (src, logical) = make_sample_tree(tmp.path());
    let out = tmp.path().join("out.pakt");

    let saw_pack_phase = std::sync::atomic::AtomicBool::new(false);
    let summary = pack_archive_with_control(
        &out,
        std::slice::from_ref(&src),
        Credential::Plaintext,
        &PackConfig::default(),
        &CancelToken::new(),
        |p| {
            if p.phase == PaktPhase::Pack {
                saw_pack_phase.store(true, Ordering::Relaxed);
            }
        },
    )
    .expect("default pack succeeds");

    assert!(
        saw_pack_phase.load(Ordering::Relaxed),
        "expected pack progress events"
    );
    assert_eq!(summary.codec_label, "paktlz");
    assert!(summary.plaintext);
    assert!(!summary.signed);
    assert!(!summary.fec);
    assert_eq!(summary.archive_len, std::fs::metadata(&out).unwrap().len());
    assert_eq!(summary.logical_input_bytes, logical as u64);
    assert!(
        summary.archive_len < summary.logical_input_bytes / 2,
        "PaktLZ default should compress repetitive text well: {} vs {}",
        summary.archive_len,
        summary.logical_input_bytes
    );

    let probe = probe_archive(&out).expect("probe packed archive");
    assert!(probe.header.plaintext);

    let opened = open_archive(&out, Credential::Plaintext).expect("open packed archive");
    assert_eq!(opened.name_policy, 1, "name policy must be portable (1)");
    assert_eq!(summary.logical_input_bytes, logical as u64);
    let paths: Vec<&str> = opened.entries.iter().map(|e| e.path.as_str()).collect();
    for expected in [
        "sample-src/hello.txt",
        "sample-src/sub/nested.bin",
        "sample-src/empty.txt",
        "sample-src/emptydir",
    ] {
        assert!(paths.contains(&expected), "missing {expected} in {paths:?}");
    }

    let verified = verify_archive(&out, Credential::Plaintext).expect("verify packed archive");
    assert_eq!(verified.entries_verified, opened.entries.len());

    let dest = tmp.path().join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    let report = extract_archive_with_control(
        &out,
        &dest,
        Credential::Plaintext,
        &[],
        &CancelToken::new(),
        |_| {},
    )
    .expect("extract packed archive");
    assert!(report.warnings.is_empty());
    assert_eq!(
        std::fs::read(dest.join("sample-src/hello.txt")).unwrap(),
        std::fs::read(src.join("hello.txt")).unwrap()
    );
    assert_eq!(
        std::fs::read(dest.join("sample-src/sub/nested.bin")).unwrap(),
        std::fs::read(src.join("sub/nested.bin")).unwrap()
    );
    assert!(dest.join("sample-src/emptydir").is_dir());
}

#[test]
fn password_pack_encrypts_and_rejects_empty_password() {
    let tmp = TempDir::new("password");
    let (src, _) = make_sample_tree(tmp.path());
    let out = tmp.path().join("encrypted.pakt");

    let summary = pack_archive_with_control(
        &out,
        std::slice::from_ref(&src),
        Credential::Password("pack-demo-123"),
        &PackConfig::default(),
        &CancelToken::new(),
        |_| {},
    )
    .expect("password pack");
    assert!(!summary.plaintext);

    let probe = probe_archive(&out).expect("probe encrypted");
    assert!(!probe.header.plaintext);
    assert!(open_archive(&out, Credential::Plaintext).is_err());

    let opened = open_archive(&out, Credential::Password("pack-demo-123")).expect("open with pw");
    assert!(!opened.entries.is_empty());
    verify_archive_with_control(
        &out,
        Credential::Password("pack-demo-123"),
        &CancelToken::new(),
        |_| {},
    )
    .expect("verify encrypted archive");

    // Wrong password must not open.
    assert!(open_archive(&out, Credential::Password("wrong-pass")).is_err());

    // Empty password in password mode is rejected like Pakt CLI.
    let empty_pw_out = tmp.path().join("empty-pw.pakt");
    let err = pack_archive_with_control(
        &empty_pw_out,
        std::slice::from_ref(&src),
        Credential::Password(""),
        &PackConfig::default(),
        &CancelToken::new(),
        |_| {},
    )
    .expect_err("empty password must fail");
    assert_eq!(err.kind(), PaktFailureKind::Argument);
    assert!(!empty_pw_out.exists());
}

#[test]
fn all_cli_codecs_and_compete_pack_valid_archives() {
    let tmp = TempDir::new("codecs");
    let (src, _) = make_sample_tree(tmp.path());

    let cases: Vec<(PackConfig, &str)> = vec![
        (
            PackConfig {
                codec: Some(PackCodec::Store),
                ..PackConfig::default()
            },
            "store",
        ),
        (
            PackConfig {
                codec: Some(PackCodec::PaktLz),
                ..PackConfig::default()
            },
            "paktlz",
        ),
        (
            PackConfig {
                codec: Some(PackCodec::Zstd),
                ..PackConfig::default()
            },
            "zstd",
        ),
        (
            PackConfig {
                codec: Some(PackCodec::Xz),
                ..PackConfig::default()
            },
            "xz",
        ),
        (
            PackConfig {
                codec: None,
                compete: true,
                ..PackConfig::default()
            },
            "compete",
        ),
    ];

    let mut sizes = std::collections::HashMap::new();
    for (config, label) in cases {
        let out = tmp.path().join(format!("{label}.pakt"));
        let summary = pack_archive_with_control(
            &out,
            std::slice::from_ref(&src),
            Credential::Plaintext,
            &config,
            &CancelToken::new(),
            |_| {},
        )
        .unwrap_or_else(|err| panic!("pack with {label} failed: {err:?}"));
        assert_eq!(summary.codec_label, label);
        verify_archive(&out, Credential::Plaintext).expect("verify codec archive");
        sizes.insert(label, summary.archive_len);
    }
    assert!(
        sizes["store"] > sizes["zstd"],
        "store (no compression) should be larger than zstd: {:?}",
        sizes
    );
}

#[test]
fn existing_output_is_never_overwritten_e_path() {
    let tmp = TempDir::new("no-overwrite");
    let (src, _) = make_sample_tree(tmp.path());
    let out = tmp.path().join("occupied.pakt");
    std::fs::write(&out, b"KEEP-THIS-SENTINEL").unwrap();

    let err = pack_archive_with_control(
        &out,
        std::slice::from_ref(&src),
        Credential::Plaintext,
        &PackConfig::default(),
        &CancelToken::new(),
        |_| {},
    )
    .expect_err("must refuse existing output");
    assert_eq!(err.kind(), PaktFailureKind::Protocol);
    assert_eq!(err.pakt_name(), Some("E_PATH"));
    assert_eq!(std::fs::read(&out).unwrap(), b"KEEP-THIS-SENTINEL");
}

#[test]
fn empty_inputs_rejected_without_creating_output() {
    let tmp = TempDir::new("empty-inputs");
    let out = tmp.path().join("nope.pakt");
    let err = pack_archive_with_control(
        &out,
        &[] as &[PathBuf],
        Credential::Plaintext,
        &PackConfig::default(),
        &CancelToken::new(),
        |_| {},
    )
    .expect_err("empty inputs must fail");
    assert_eq!(err.kind(), PaktFailureKind::Argument);
    assert!(!out.exists());
}

#[test]
fn symlink_input_rejected_e_path_when_supported() {
    let tmp = TempDir::new("symlink");
    let (src, _) = make_sample_tree(tmp.path());
    let link = tmp.path().join("linked-file.txt");

    #[cfg(windows)]
    let created = std::os::windows::fs::symlink_file(src.join("hello.txt"), &link);
    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(src.join("hello.txt"), &link);
    #[cfg(not(any(windows, unix)))]
    let created: std::io::Result<()> = Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "unsupported",
    ));

    if let Ok(()) = created {
        let out = tmp.path().join("symlink-out.pakt");
        let err = pack_archive_with_control(
            &out,
            &[link],
            Credential::Plaintext,
            &PackConfig::default(),
            &CancelToken::new(),
            |_| {},
        )
        .expect_err("Pakt rejects symlink inputs");
        assert_eq!(err.pakt_name(), Some("E_PATH"), "unexpected error: {err:?}");
        assert!(!out.exists());
    }
}

#[test]
fn cancellation_before_and_mid_run_leaves_no_output_or_temp_files() {
    let tmp = TempDir::new("cancel");

    // 1) Cancelled before invocation.
    let pre_token = CancelToken::new();
    pre_token.cancel();
    let pre_out = tmp.path().join("pre.pakt");
    let pre_err = pack_archive_with_control(
        &pre_out,
        &[tmp.path().join("whatever")],
        Credential::Plaintext,
        &PackConfig::default(),
        &pre_token,
        |_| {},
    )
    .expect_err("pre-cancelled run must fail");
    assert_eq!(pre_err.kind(), PaktFailureKind::Cancelled);
    assert!(!pre_out.exists());

    // 2) Cancel mid-run on a large incompressible store pack (~24 MiB).
    let big = tmp.path().join("big.bin");
    std::fs::write(&big, pseudo_random_bytes(24 * 1024 * 1024, 99)).unwrap();
    let mid_out = tmp.path().join("mid.pakt");
    let token = CancelToken::new();
    let cancel_handle = token.clone();
    let requested = std::sync::atomic::AtomicBool::new(false);
    let err = pack_archive_with_control(
        &mid_out,
        std::slice::from_ref(&big),
        Credential::Plaintext,
        &PackConfig {
            codec: Some(PackCodec::Store),
            ..PackConfig::default()
        },
        &token,
        |p| {
            if p.processed_bytes >= 4 * 1024 * 1024 {
                requested.store(true, Ordering::Relaxed);
                cancel_handle.cancel();
            }
        },
    )
    .expect_err("mid-run cancellation must fail");
    assert!(
        requested.load(Ordering::Relaxed),
        "test should have requested cancellation mid-run"
    );
    assert_eq!(err.kind(), PaktFailureKind::Cancelled);
    assert!(
        !mid_out.exists(),
        "cancelled pack must not publish out_path"
    );

    // No leftover temporary files from the cancelled archive in tmp dir.
    let leftovers: Vec<String> = std::fs::read_dir(tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "big.bin" && name != "sample-src")
        .collect();
    // Only legitimate directories/files from this test exist; no archive temp remnants.
    assert!(
        leftovers.iter().all(|n| !n.ends_with(".pakt")),
        "unexpected archive/temp remnants: {leftovers:?}"
    );
}

#[test]
fn fec_packing_and_no_stripe_e_arg_behavior_match_pakt() {
    let tmp = TempDir::new("fec");

    // 1) Compact FEC (4,2) with enough data for complete stripes.
    let big = tmp.path().join("fec-src.bin");
    std::fs::write(&big, pseudo_random_bytes(32 * 1024 * 1024, 123)).unwrap();
    let fec_out = tmp.path().join("fec.pakt");
    let summary = pack_archive_with_control(
        &fec_out,
        std::slice::from_ref(&big),
        Credential::Plaintext,
        &PackConfig {
            codec: Some(PackCodec::Store),
            fec: Some((4, 2)),
            ..PackConfig::default()
        },
        &CancelToken::new(),
        |_| {},
    )
    .expect("compact FEC pack with sufficient data");
    assert!(summary.fec);
    assert!(
        summary.data_bricks >= 4,
        "data_bricks={}",
        summary.data_bricks
    );
    let probe = probe_archive(&fec_out).unwrap();
    assert!(probe.header.fec, "FEC flag must be set on packed archive");
    verify_archive(&fec_out, Credential::Plaintext).expect("verify FEC archive");

    // 2) Bare-default FEC (16,2) on a tiny 4 KiB input cannot form one full stripe:
    // Pakt returns E_ARG and leaves no output file.
    let small = tmp.path().join("tiny.txt");
    std::fs::write(&small, b"tiny payload for fec stripe test").unwrap();
    let small_out = tmp.path().join("tiny-fec.pakt");
    let err = pack_archive_with_control(
        &small_out,
        std::slice::from_ref(&small),
        Credential::Plaintext,
        &PackConfig {
            fec: Some((16, 2)),
            ..PackConfig::default()
        },
        &CancelToken::new(),
        |_| {},
    )
    .expect_err("insufficient bricks for FEC stripe must fail");
    assert_eq!(err.pakt_name(), Some("E_ARG"), "unexpected kind: {err:?}");
    assert!(
        !small_out.exists(),
        "E_ARG FEC failure must leave no output"
    );

    // 3) Invalid FEC ratio rejected up front.
    let bad_out = tmp.path().join("bad-fec.pakt");
    let bad_err = pack_archive_with_control(
        &bad_out,
        std::slice::from_ref(&small),
        Credential::Plaintext,
        &PackConfig {
            fec: Some((3, 1)),
            ..PackConfig::default()
        },
        &CancelToken::new(),
        |_| {},
    )
    .expect_err("k=3 is below Pakt minimum 4");
    assert_eq!(bad_err.kind(), PaktFailureKind::Argument);
    assert!(!bad_out.exists());
}

#[test]
fn fec_profile_light_balanced_succeed_and_conflict_is_rejected() {
    let tmp = TempDir::new("fec-profile");
    let input_dir = tmp.path().join("profile-src");
    std::fs::create_dir_all(&input_dir).unwrap();
    // PaktLz uses 4 MiB frames; five 4 MiB zero files become five data bricks,
    // enough for auto profile stripes but not for fixed 16:2.
    for i in 0..5 {
        std::fs::write(
            input_dir.join(format!("z{i}.bin")),
            vec![0u8; 4 * 1024 * 1024],
        )
        .unwrap();
    }

    for (label, profile) in [
        ("light", FecProfile::Light),
        ("balanced", FecProfile::Balanced),
    ] {
        let out = tmp.path().join(format!("{label}.pakt"));
        let summary = pack_archive_with_control(
            &out,
            std::slice::from_ref(&input_dir),
            Credential::Plaintext,
            &PackConfig {
                codec: Some(PackCodec::PaktLz),
                fec_profile: Some(profile),
                ..PackConfig::default()
            },
            &CancelToken::new(),
            |_| {},
        )
        .unwrap_or_else(|err| panic!("{label} profile must pack five bricks: {err:?}"));
        assert!(summary.fec, "{label} summary must flag FEC");
        let probe = probe_archive(&out).unwrap();
        assert!(probe.header.fec, "{label} archive header must flag FEC");
        verify_archive(&out, Credential::Plaintext)
            .unwrap_or_else(|err| panic!("{label} verify failed: {err:?}"));
    }

    // Strong maps to fixed 16,2 and therefore rejects a five-brick archive.
    let strong_out = tmp.path().join("strong.pakt");
    let strong_err = pack_archive_with_control(
        &strong_out,
        std::slice::from_ref(&input_dir),
        Credential::Plaintext,
        &PackConfig {
            codec: Some(PackCodec::PaktLz),
            fec_profile: Some(FecProfile::Strong),
            ..PackConfig::default()
        },
        &CancelToken::new(),
        |_| {},
    )
    .expect_err("strong 16:2 needs 16 bricks");
    assert_eq!(strong_err.pakt_name(), Some("E_ARG"));
    assert!(!strong_out.exists());

    // Explicit legacy FEC and a profile are mutually exclusive.
    let conflict_out = tmp.path().join("conflict.pakt");
    let conflict = pack_archive_with_control(
        &conflict_out,
        std::slice::from_ref(&input_dir),
        Credential::Plaintext,
        &PackConfig {
            codec: Some(PackCodec::PaktLz),
            fec: Some((4, 2)),
            fec_profile: Some(FecProfile::Light),
            ..PackConfig::default()
        },
        &CancelToken::new(),
        |_| {},
    )
    .expect_err("fec and fec_profile must conflict");
    assert_eq!(conflict.kind(), PaktFailureKind::Argument);
    assert!(!conflict_out.exists());
}

use opakt_pakt::{
    extract_archive_with_policy, open_archive, pack_archive_with_control,
    verify_archive_with_policy, CancelToken, ConcurrencyModeKind, ConcurrencyPolicy, Credential,
    PackCodec, PackConfig, PaktFailureKind, StorageClassHint, XzProfile,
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
            "opakt-pakt10-{label}-{}-{}-{stamp}",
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

fn compressible_bytes(len: usize, seed: u8) -> Vec<u8> {
    let unit = b"Opakt Pakt 1.0 multithread alignment sample line for repeated text patterns.\n";
    let mut out = Vec::with_capacity(len + unit.len());
    let mut counter = 0u64;
    while out.len() < len {
        counter += 1;
        out.extend_from_slice(unit);
        out.extend_from_slice(format!("{counter:08x}{seed:02x} ").as_bytes());
    }
    out.truncate(len);
    out
}

fn policy_fixed(threads: usize, storage_hint: StorageClassHint) -> ConcurrencyPolicy {
    ConcurrencyPolicy {
        mode: ConcurrencyModeKind::Fixed,
        threads,
        storage_hint,
    }
}

#[test]
fn xz_profiles_roundtrip_and_respect_cli_scope() {
    let tmp = TempDir::new("xz-profiles");
    let src_dir = tmp.path().join("src");
    std::fs::create_dir_all(&src_dir).unwrap();
    let data = compressible_bytes(512 * 1024, 3);
    std::fs::write(src_dir.join("a.txt"), &data).unwrap();
    let inputs = vec![src_dir.join("a.txt")];

    // Invalid combinations mirror CLI `--xz-profile requires --codec xz or --compete`.
    for (codec, compete) in [
        (None, false),
        (Some(PackCodec::PaktLz), false),
        (Some(PackCodec::Zstd), false),
        (Some(PackCodec::Store), false),
    ] {
        let out = tmp.path().join(format!("bad-{codec:?}-{compete}.pakt"));
        let cfg = PackConfig {
            codec,
            compete,
            xz_profile: Some(XzProfile::Fast),
            ..PackConfig::default()
        };
        let err = pack_archive_with_control(
            &out,
            &inputs,
            Credential::Plaintext,
            &cfg,
            &CancelToken::new(),
            |_| {},
        )
        .expect_err("non-XZ without compete must reject xz_profile");
        assert_eq!(err.kind(), PaktFailureKind::Argument);
        assert!(!out.exists(), "rejected profile must leave no archive");
    }

    for profile in [XzProfile::Max, XzProfile::Balanced, XzProfile::Fast] {
        let out = tmp.path().join(format!("xz-{}.pakt", profile.as_str()));
        let cfg = PackConfig {
            codec: Some(PackCodec::Xz),
            xz_profile: Some(profile),
            concurrency: ConcurrencyPolicy::default(),
            ..PackConfig::default()
        };
        let packed = pack_archive_with_control(
            &out,
            &inputs,
            Credential::Plaintext,
            &cfg,
            &CancelToken::new(),
            |_| {},
        )
        .expect("xz profile pack");
        assert_eq!(packed.codec_label, "xz");
        let exec = &packed.execution;
        assert_eq!(exec.operation, "pack");
        let actual = exec.actual.as_ref().expect("pack actual report attached");
        assert!(actual.within_planned_peak, "scheduler budget respected");

        let verified = verify_archive_with_policy(
            &out,
            Credential::Plaintext,
            &CancelToken::new(),
            |_| {},
            ConcurrencyPolicy::default(),
        )
        .expect("verify packed");
        assert!(verified.execution.actual.is_some());

        let dest = tmp.path().join(format!("out-{}", profile.as_str()));
        std::fs::create_dir_all(&dest).unwrap();
        let (report, exec) = extract_archive_with_policy(
            &out,
            &dest,
            Credential::Plaintext,
            &[],
            &CancelToken::new(),
            |_| {},
            ConcurrencyPolicy::default(),
        )
        .expect("extract packed");
        assert!(
            exec.actual.is_none(),
            "extract has no aggregate report upstream"
        );
        assert_eq!(report.extracted.len(), 1);
        assert_eq!(
            std::fs::read(dest.join("a.txt")).unwrap(),
            data,
            "roundtrip content identical"
        );
    }

    // Explicit profile is allowed in compete mode regardless of base codec.
    let compete_out = tmp.path().join("compete-xz.pakt");
    let compete_cfg = PackConfig {
        codec: None,
        compete: true,
        xz_profile: Some(XzProfile::Balanced),
        ..PackConfig::default()
    };
    let packed = pack_archive_with_control(
        &compete_out,
        &inputs,
        Credential::Plaintext,
        &compete_cfg,
        &CancelToken::new(),
        |_| {},
    )
    .expect("compete with xz profile");
    assert_eq!(packed.codec_label, "compete");
    assert!(verify_archive_with_policy(
        &compete_out,
        Credential::Plaintext,
        &CancelToken::new(),
        |_| {},
        policy_fixed(2, StorageClassHint::Auto),
    )
    .is_ok());
}

#[test]
fn xz_incompressible_input_falls_back_without_bloat() {
    let tmp = TempDir::new("xz-fallback");
    let file = tmp.path().join("random.bin");
    let raw = pseudo_random_bytes(2 * 1024 * 1024, 0xabcd);
    std::fs::write(&file, &raw).unwrap();

    for profile in [XzProfile::Max, XzProfile::Balanced, XzProfile::Fast] {
        let out = tmp.path().join(format!("rand-{}.pakt", profile.as_str()));
        let cfg = PackConfig {
            codec: Some(PackCodec::Xz),
            xz_profile: Some(profile),
            ..PackConfig::default()
        };
        let packed = pack_archive_with_control(
            &out,
            std::slice::from_ref(&file),
            Credential::Plaintext,
            &cfg,
            &CancelToken::new(),
            |_| {},
        )
        .expect("xz random pack");
        assert!(
            packed.archive_len < raw.len() as u64 + 96 * 1024,
            "incompressible data must not bloat via XZ fallback: archive={} raw={}",
            packed.archive_len,
            raw.len()
        );
        let dest = tmp.path().join(format!("dest-{}", profile.as_str()));
        std::fs::create_dir_all(&dest).unwrap();
        extract_archive_with_policy(
            &out,
            &dest,
            Credential::Plaintext,
            &[],
            &CancelToken::new(),
            |_| {},
            policy_fixed(2, StorageClassHint::Auto),
        )
        .expect("extract fallback archive");
        assert_eq!(std::fs::read(dest.join("random.bin")).unwrap(), raw);
    }
}

#[test]
fn fixed_multithread_store_seal_and_frame_routes_report_consistently() {
    let tmp = TempDir::new("mt-pack");

    // 1) Pure STORE: 24 MiB random (> 20 MiB brick cap -> >= 2 bricks).
    let store_file = tmp.path().join("big-store.bin");
    std::fs::write(&store_file, pseudo_random_bytes(24 * 1024 * 1024, 11)).unwrap();
    let store_out = tmp.path().join("store-mt.pakt");
    let store_cfg = PackConfig {
        codec: Some(PackCodec::Store),
        concurrency: policy_fixed(4, StorageClassHint::Nvme),
        ..PackConfig::default()
    };
    let store_packed = pack_archive_with_control(
        &store_out,
        std::slice::from_ref(&store_file),
        Credential::Plaintext,
        &store_cfg,
        &CancelToken::new(),
        |_| {},
    )
    .expect("store mt pack");
    assert_eq!(store_packed.execution.mode_label, "fixed");
    assert_eq!(store_packed.execution.storage_class_label, "nvme");
    assert!(store_packed.execution.actual.is_some());
    assert!(
        store_packed
            .execution
            .actual
            .as_ref()
            .unwrap()
            .within_planned_peak
    );

    // 2) PaktLz 24 MiB compressible -> multiple 4 MiB frames -> frame parallel plan.
    let lz_file = tmp.path().join("text-data.bin");
    std::fs::write(&lz_file, compressible_bytes(24 * 1024 * 1024, 5)).unwrap();
    let lz_out = tmp.path().join("lz-mt.pakt");
    let lz_cfg = PackConfig {
        codec: Some(PackCodec::PaktLz),
        concurrency: policy_fixed(4, StorageClassHint::Nvme),
        ..PackConfig::default()
    };
    let lz_packed = pack_archive_with_control(
        &lz_out,
        std::slice::from_ref(&lz_file),
        Credential::Plaintext,
        &lz_cfg,
        &CancelToken::new(),
        |_| {},
    )
    .expect("paktlz mt pack");
    assert_eq!(lz_packed.execution.planned_route, "frame-parallel");
    assert!(lz_packed.execution.planned_slots >= 2);
    let actual = lz_packed.execution.actual.as_ref().unwrap();
    assert_eq!(actual.route_label, "frame-parallel");
    assert!(actual.within_planned_peak);

    // Single-thread vs multi-thread verify and extract both yield identical content.
    let v_off = verify_archive_with_policy(
        &lz_out,
        Credential::Plaintext,
        &CancelToken::new(),
        |_| {},
        ConcurrencyPolicy {
            mode: ConcurrencyModeKind::Off,
            ..ConcurrencyPolicy::default()
        },
    )
    .unwrap();
    assert_eq!(v_off.execution.threads, 1);
    assert_eq!(v_off.execution.planned_route, "sequential");

    let v_mt = verify_archive_with_policy(
        &lz_out,
        Credential::Plaintext,
        &CancelToken::new(),
        |_| {},
        policy_fixed(4, StorageClassHint::Nvme),
    )
    .unwrap();
    assert_eq!(v_off.merkle_root, v_mt.merkle_root);
    assert_eq!(v_off.entries_verified, v_mt.entries_verified);

    let dest = tmp.path().join("extract-dest");
    std::fs::create_dir_all(&dest).unwrap();
    extract_archive_with_policy(
        &lz_out,
        &dest,
        Credential::Plaintext,
        &[],
        &CancelToken::new(),
        |_| {},
        policy_fixed(4, StorageClassHint::Nvme),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(dest.join("text-data.bin")).unwrap(),
        std::fs::read(&lz_file).unwrap()
    );
}

#[test]
fn concurrency_policy_bounds_and_cancel_mapping_hold() {
    let tmp = TempDir::new("policy-bounds");
    let file = tmp.path().join("in.txt");
    std::fs::write(&file, b"hello pakt 1.0").unwrap();

    for threads in [0usize, 65usize, 1000usize] {
        let cfg = PackConfig {
            concurrency: policy_fixed(threads, StorageClassHint::Auto),
            ..PackConfig::default()
        };
        let out = tmp.path().join(format!("invalid-{threads}.pakt"));
        let err = pack_archive_with_control(
            &out,
            std::slice::from_ref(&file),
            Credential::Plaintext,
            &cfg,
            &CancelToken::new(),
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err.kind(), PaktFailureKind::Argument);
        assert!(!out.exists());
    }

    // Single-thread fixed boundary is valid and produces sequential options.
    let one_out = tmp.path().join("t1.pakt");
    let one_cfg = PackConfig {
        concurrency: policy_fixed(1, StorageClassHint::Auto),
        ..PackConfig::default()
    };
    let one_packed = pack_archive_with_control(
        &one_out,
        std::slice::from_ref(&file),
        Credential::Plaintext,
        &one_cfg,
        &CancelToken::new(),
        |_| {},
    )
    .unwrap();
    assert_eq!(one_packed.execution.threads, 1);
    assert_eq!(one_packed.execution.planned_route, "sequential");

    // Pre-cancelled verify/extract under multi-thread policy map to Cancelled.
    let cancel = CancelToken::new();
    cancel.cancel();
    let v_err = verify_archive_with_policy(
        &one_out,
        Credential::Plaintext,
        &cancel,
        |_| {},
        policy_fixed(4, StorageClassHint::Auto),
    )
    .unwrap_err();
    assert_eq!(v_err.kind(), PaktFailureKind::Cancelled);

    let dest = tmp.path().join("cancel-dest");
    std::fs::create_dir_all(&dest).unwrap();
    let e_err = extract_archive_with_policy(
        &one_out,
        &dest,
        Credential::Plaintext,
        &[],
        &cancel,
        |_| {},
        policy_fixed(4, StorageClassHint::Auto),
    )
    .unwrap_err();
    assert_eq!(e_err.failure.kind(), PaktFailureKind::Cancelled);
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);

    // Existing archives created with new options remain openable via structure open.
    let opened = open_archive(&one_out, Credential::Plaintext).unwrap();
    assert_eq!(opened.entries.len(), 1);
}

#[test]
fn auto_storage_hint_never_panics_and_labels_validly() {
    let tmp = TempDir::new("auto-storage");
    let file = tmp.path().join("probe.txt");
    std::fs::write(&file, compressible_bytes(64 * 1024, 1)).unwrap();
    let out = tmp.path().join("auto.pakt");
    let cfg = PackConfig {
        concurrency: ConcurrencyPolicy::default(), // Auto + StorageClassHint::Auto
        ..PackConfig::default()
    };
    let packed = pack_archive_with_control(
        &out,
        std::slice::from_ref(&file),
        Credential::Plaintext,
        &cfg,
        &CancelToken::new(),
        |_| {},
    )
    .unwrap();
    let label = packed.execution.storage_class_label;
    assert!(
        ["nvme", "sata-ssd", "hdd", "removable", "network", "unknown"].contains(&label),
        "unexpected storage label: {label}"
    );
    println!(
        "host auto-detected storage_class={} auto_detected={} planned_route={} reason={}",
        label,
        packed.execution.storage_auto_detected,
        packed.execution.planned_route,
        packed.execution.reason_code
    );
}

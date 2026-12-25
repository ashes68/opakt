use opakt_pakt::{
    name_policy_label, open_archive, probe_archive, verify_archive, Credential, PaktFailureKind,
};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

const PLAIN_MERKLE: &str = "dad0be79634db02deb601dc231b9ffad941fc9c9337051876c3f6d83107ad108";
const ENCRYPTED_MERKLE: &str = "a05ba5fbaf2837d143b351e0b82d33e5c21d61e2a3e9432e3573ffa9c6d5fef0";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn probe_reads_unauthenticated_plaintext_header() {
    let probe = probe_archive(&fixture("p0a-plain.pakt")).expect("probe plaintext fixture");
    let h = probe.header;
    assert_eq!(h.format_version, 1);
    assert_eq!(h.suite_id, 1);
    assert_eq!(h.suite_name, "XChaCha20-Poly1305");
    assert!(h.plaintext);
    assert!(!h.signed);
    assert!(!h.fec);
    assert_eq!(h.file_size, 13_471);
    assert_eq!(h.total_bricks, 2);
    assert_eq!(h.generation, 1);
    assert_eq!(h.key_slot_count, 1);
    assert_eq!(h.max_decoder_mem_kib, 24_576);
    assert_eq!(h.max_frame_raw, 4_194_304);
    assert!(!h.used_mirror);
}

#[test]
fn probe_detects_encrypted_archive_without_unlocking() {
    let probe = probe_archive(&fixture("p0a-encrypted.pakt")).expect("probe encrypted fixture");
    assert!(!probe.header.plaintext);
    assert_eq!(probe.header.suite_id, 1);
    assert_eq!(probe.header.file_size, 13_522);
}

#[test]
fn open_plaintext_lists_entries_and_policy() {
    let opened =
        open_archive(&fixture("p0a-plain.pakt"), Credential::Plaintext).expect("open plaintext");
    assert_eq!(opened.name_policy, 1);
    assert_eq!(name_policy_label(opened.name_policy), "portable");
    assert_eq!(opened.entries.len(), 4);
    let paths: Vec<&str> = opened.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(
        paths,
        ["empty.txt", "notes.md", "numbers.bin", "readme.txt"]
    );
    assert!(opened.entries.iter().all(|e| e.kind == 1));
    assert!(opened.entries.iter().all(|e| e.has_content_hash));
    let empty = opened
        .entries
        .iter()
        .find(|e| e.path == "empty.txt")
        .expect("empty entry");
    assert_eq!(empty.size, 0);
    let numbers = opened
        .entries
        .iter()
        .find(|e| e.path == "numbers.bin")
        .expect("numbers entry");
    assert_eq!(numbers.size, 1024);
    let readme = opened
        .entries
        .iter()
        .find(|e| e.path == "readme.txt")
        .expect("readme entry");
    assert_eq!(readme.size, 86);
    assert!(readme.mode != 0);
}

#[test]
fn open_encrypted_requires_correct_password() {
    let missing = open_archive(&fixture("p0a-encrypted.pakt"), Credential::Plaintext)
        .expect_err("plaintext credential must not unlock encrypted archive");
    assert_eq!(missing.kind(), PaktFailureKind::Protocol);
    assert_eq!(missing.pakt_name(), Some("E_UNLOCK_FAILED"));

    let wrong = open_archive(
        &fixture("p0a-encrypted.pakt"),
        Credential::Password("wrong-password"),
    )
    .expect_err("wrong password must fail");
    assert_eq!(wrong.pakt_name(), Some("E_UNLOCK_FAILED"));

    let opened = open_archive(
        &fixture("p0a-encrypted.pakt"),
        Credential::Password("p0a-demo-pass"),
    )
    .expect("correct password opens archive");
    assert_eq!(opened.entries.len(), 4);
    assert!(!opened.header.plaintext);
}

#[test]
fn verify_plaintext_returns_full_summary() {
    let verified =
        verify_archive(&fixture("p0a-plain.pakt"), Credential::Plaintext).expect("verify plain");
    assert_eq!(verified.entries_verified, 4);
    assert_eq!(hex(&verified.merkle_root), PLAIN_MERKLE);
    assert!(!verified.used_mirror);
    assert_eq!(verified.name_policy, 1);
    assert!(verified.signature_fingerprint.is_none());
}

#[test]
fn verify_encrypted_returns_full_summary() {
    let verified = verify_archive(
        &fixture("p0a-encrypted.pakt"),
        Credential::Password("p0a-demo-pass"),
    )
    .expect("verify encrypted");
    assert_eq!(verified.entries_verified, 4);
    assert_eq!(hex(&verified.merkle_root), ENCRYPTED_MERKLE);
    assert!(!verified.used_mirror);
    assert!(verified.signature_fingerprint.is_none());
}

#[test]
fn verify_rejects_tampered_payload() {
    let original = std::fs::read(fixture("p0a-plain.pakt")).expect("read plaintext fixture bytes");
    let mut tampered = original.clone();
    let mid = tampered.len() / 2;
    tampered[mid] ^= 0x01;

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp = std::env::temp_dir().join(format!(
        "opakt-pakt-tampered-{}-{stamp}.pakt",
        std::process::id()
    ));
    std::fs::write(&temp, &tampered).expect("write tampered copy");

    let result = verify_archive(&temp, Credential::Plaintext);
    let _ = std::fs::remove_file(&temp);

    let error = result.expect_err("tampered payload must fail verification");
    assert_eq!(error.kind(), PaktFailureKind::Protocol);
    assert!(error.pakt_code().is_some());
    assert!(error.pakt_name().is_some());
}

#[test]
fn missing_or_directory_input_is_reported_without_panic() {
    let missing_path = fixture("does-not-exist.pakt");
    let missing = probe_archive(&missing_path).expect_err("missing file must fail");
    assert_eq!(missing.kind(), PaktFailureKind::Io);

    let directory = fixture("corpus");
    let invalid = probe_archive(&directory).expect_err("directory must be rejected");
    assert_eq!(invalid.kind(), PaktFailureKind::InvalidInput);
}

#[test]
fn credential_from_password_maps_empty_to_plaintext() {
    assert_eq!(Credential::from_password(None), Credential::Plaintext);
    assert_eq!(Credential::from_password(Some("")), Credential::Plaintext);
    assert_eq!(
        Credential::from_password(Some("secret")),
        Credential::Password("secret")
    );
}

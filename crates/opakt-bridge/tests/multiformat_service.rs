//! p0d-v1 多格式服务集成测试：用真实临时文件走通 新建 → 打开（分页/密码）→ 校验 →
//! 提取（全量/所选/三档冲突）全链路，覆盖 Pakt / ZIP（Deflate/Store/AES）/ TAR 五外层 / 7z。

use opakt_bridge::*;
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
            "opakt-mf-{label}-{}-{}-{stamp}",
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

const README_REL: &str = "docs-src/readme.txt";
const DATA_REL: &str = "docs-src/inner/data.bin";
const UNICODE_REL: &str = "docs-src/中文 文件.txt";

fn make_fixture_tree(base: &Path) -> PathBuf {
    let dir = base.join("docs-src");
    std::fs::create_dir_all(dir.join("inner")).unwrap();
    std::fs::write(
        dir.join("readme.txt"),
        "Opakt 多格式桥接测试内容。\n".repeat(300).as_bytes(),
    )
    .unwrap();
    std::fs::write(dir.join("inner/data.bin"), pseudo_random_bytes(8192, 7)).unwrap();
    std::fs::write(dir.join("中文 文件.txt"), "中文内容 utf-8\n".as_bytes()).unwrap();
    dir
}

fn register_source(service: &OpaktService, src: &Path) -> String {
    service
        .register_pack_source(src.to_path_buf())
        .unwrap()
        .source_id
}

fn create_archive(
    service: &OpaktService,
    source_id: &str,
    out_path: &Path,
    format_id: &str,
    spec: serde_json::Value,
) -> CreateArchiveDto {
    let output = service
        .register_pack_output_for(out_path.to_path_buf(), format_id)
        .expect("register output");
    let parsed = parse_create_spec(&spec).expect("parse spec");
    service
        .create_archive_controlled(&[source_id.to_string()], &output.output_id, &parsed, |_| {})
        .expect("create archive")
}

fn open(service: &OpaktService, archive: &Path, password: Option<&str>) -> OpenSessionDto {
    let sel = service.register_selection(archive.to_path_buf()).unwrap();
    service
        .open_archive_session(&sel.selection_id, password.map(str::to_string))
        .unwrap_or_else(|e| {
            let head: Vec<u8> = std::fs::read(archive)
                .map(|b| b.into_iter().take(16).collect())
                .unwrap_or_default();
            panic!("open session {archive:?} failed: {e:?}; head={head:02x?}")
        })
}

fn all_entries(service: &OpaktService, session: &OpenSessionDto) -> Vec<ArchiveEntryDto> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    loop {
        let page = service
            .list_entries_page(&session.session_id, offset, 1000, None)
            .unwrap();
        out.extend(page.entries);
        if !page.has_more {
            break;
        }
        offset += page.limit;
    }
    out
}

fn verify(
    service: &OpaktService,
    archive: &Path,
    password: Option<&str>,
) -> Result<VerifyAnyDto, BridgeError> {
    let sel = service.register_selection(archive.to_path_buf()).unwrap();
    service.verify_archive_any_controlled(&sel.selection_id, password.map(str::to_string), |_| {})
}

fn extract(
    service: &OpaktService,
    archive: &Path,
    password: Option<&str>,
    dest: &Path,
    members: Vec<String>,
    conflict: &str,
) -> Result<ExtractAnyDto, ExtractFailureDto> {
    let sel = service.register_selection(archive.to_path_buf()).unwrap();
    let dst = service.register_destination(dest.to_path_buf()).unwrap();
    service.extract_archive_any_controlled(
        &sel.selection_id,
        password.map(str::to_string),
        &dst.destination_id,
        members,
        conflict,
        |_| {},
    )
}

fn assert_tree_matches(src: &Path, dest: &Path) {
    for (name, expected) in [
        ("readme.txt", std::fs::read(src.join("readme.txt")).unwrap()),
        (
            "inner/data.bin",
            std::fs::read(src.join("inner/data.bin")).unwrap(),
        ),
        (
            "中文 文件.txt",
            std::fs::read(src.join("中文 文件.txt")).unwrap(),
        ),
    ] {
        let path = dest.join("docs-src").join(name);
        let actual =
            std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        assert_eq!(actual, expected, "content mismatch for {name}");
    }
}

#[test]
fn zip_deflate_full_roundtrip_and_paging() {
    let tmp = TempDir::new("zip-rt");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let source_id = register_source(&service, &src);
    let archive = tmp.path().join("out.zip");
    let created = create_archive(
        &service,
        &source_id,
        &archive,
        "zip",
        serde_json::json!({"targetFormat": "zip", "method": "deflate", "level": 6}),
    );
    assert_eq!(created.format, "zip");
    assert!(created.plaintext);
    assert_eq!(created.integrity_label, "条目 CRC 校验");
    assert!(created.pakt_stats.is_none());
    assert!(archive.exists());

    let session = open(&service, &archive, None);
    assert!(!session.requires_password);
    assert_eq!(session.summary.format, "zip");
    assert!(!session.summary.encrypted);
    assert_eq!(session.summary.integrity_level, "Crc32PerEntry");
    assert_eq!(session.session_id.len(), 32);
    assert!(session.session_id.chars().all(|c| c.is_ascii_hexdigit()));
    assert!(session
        .summary
        .methods_summary
        .iter()
        .any(|m| m == "Deflate"));

    let entries = all_entries(&service, &session);
    let paths: Vec<&str> = entries
        .iter()
        .map(|e| e.path.trim_end_matches('/'))
        .collect();
    assert!(paths.contains(&README_REL), "paths={paths:?}");
    assert!(paths.contains(&DATA_REL), "paths={paths:?}");
    assert!(paths.contains(&UNICODE_REL), "paths={paths:?}");
    let readme = entries
        .iter()
        .find(|e| e.path.trim_end_matches('/') == README_REL)
        .unwrap();
    assert_eq!(readme.kind, "file");
    assert_eq!(readme.method.as_deref(), Some("Deflate"));
    assert!(!readme.encrypted);

    // 分页 + 搜索
    let first = service
        .list_entries_page(&session.session_id, 0, 1, None)
        .unwrap();
    assert_eq!(first.entries.len(), 1);
    assert_eq!(first.total_filtered, entries.len());
    assert!(first.has_more);
    let filtered = service
        .list_entries_page(&session.session_id, 0, 100, Some("readme".to_string()))
        .unwrap();
    assert_eq!(filtered.total_filtered, 1);
    assert_eq!(filtered.entries[0].path.trim_end_matches('/'), README_REL);
    assert!(!filtered.has_more);
    // 超界 limit 被钳制，不报错
    let clamped = service
        .list_entries_page(&session.session_id, 0, 999_999, None)
        .unwrap();
    assert_eq!(clamped.limit, 1000);

    let verified = verify(&service, &archive, None).unwrap();
    assert_eq!(verified.format, "zip");
    assert_eq!(verified.entries_checked, entries.len());
    assert_eq!(verified.integrity_level, "Crc32PerEntry");
    assert!(!verified.central_directory_only);
    assert!(!verified.password_used);

    let dest = tmp.path().join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    let outcome = extract(&service, &archive, None, &dest, Vec::new(), "").unwrap();
    assert_eq!(outcome.format, "zip");
    assert_eq!(outcome.mode, "full");
    assert!(outcome.report.warnings.is_empty());
    assert_tree_matches(&src, &dest);

    assert!(service.close_archive_session(&session.session_id).unwrap());
    let expired = service
        .list_entries_page(&session.session_id, 0, 10, None)
        .unwrap_err();
    assert_eq!(expired.code, ERR_INVALID_REQUEST);
}

#[test]
fn zip_store_requires_no_level_and_aes256_flow() {
    let tmp = TempDir::new("zip-aes");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let source_id = register_source(&service, &src);

    // Store 带 level 必须被拒绝（不做静默忽略）
    let out_store_bad = tmp.path().join("bad-store.zip");
    let output = service
        .register_pack_output_for(out_store_bad.clone(), "zip")
        .unwrap();
    let parsed = parse_create_spec(
        &serde_json::json!({"targetFormat": "zip", "method": "store", "level": 5}),
    )
    .unwrap();
    let err = service
        .create_archive_controlled(
            std::slice::from_ref(&source_id),
            &output.output_id,
            &parsed,
            |_| {},
        )
        .unwrap_err();
    assert_eq!(err.code, ERR_INVALID_REQUEST);
    assert!(!out_store_bad.exists());

    let out_store = tmp.path().join("store.zip");
    let created = create_archive(
        &service,
        &source_id,
        &out_store,
        "zip",
        serde_json::json!({"targetFormat": "zip", "method": "store", "level": null}),
    );
    assert!(
        created.codec_label.to_lowercase().contains("store")
            || created.codec_label.contains("存储")
    );
    let listing = open(&service, &out_store, None);
    assert!(listing.summary.methods_summary.iter().all(|m| m == "Store"));

    // AES-256 加密 ZIP
    let archive = tmp.path().join("aes.zip");
    let created = create_archive(
        &service,
        &source_id,
        &archive,
        "zip",
        serde_json::json!({"targetFormat": "zip", "method": "deflate", "level": 6, "password": "ZipPw!23"}),
    );
    assert!(!created.plaintext);
    assert!(created.integrity_label.contains("AES-256"));

    let session = open(&service, &archive, None);
    assert!(
        !session.requires_password,
        "ZIP lists names without password"
    );
    assert!(session.summary.encrypted);
    assert!(!session.summary.header_encrypted);
    assert!(session.summary.encryption_label.contains("AES-256"));
    assert_eq!(session.summary.integrity_level, "AesStreamMac");
    match session.summary.format_specific.as_ref().unwrap() {
        FormatSpecificDto::Zip {
            aes_entries,
            zipcrypto_entries,
            ..
        } => {
            assert!(
                *aes_entries >= 2,
                "three file entries encrypted: {aes_entries}"
            );
            assert_eq!(*zipcrypto_entries, 0);
        }
        other => panic!("unexpected formatSpecific {other:?}"),
    }

    // 无密码 verify：只能做中央目录结构预检，绝不宣称校验通过
    let verified = verify(&service, &archive, None).unwrap();
    assert!(verified.central_directory_only);
    assert!(!verified.password_used);
    assert_eq!(verified.integrity_level, "AesStreamMac");

    let wrong = verify(&service, &archive, Some("bad-password")).unwrap_err();
    assert_eq!(wrong.code, ERR_WRONG_PASSWORD);

    let ok = verify(&service, &archive, Some("ZipPw!23")).unwrap();
    assert!(!ok.central_directory_only);
    assert!(ok.password_used);
    assert_eq!(ok.entries_checked, all_entries(&service, &session).len());

    let dest = tmp.path().join("dest-no-pw");
    std::fs::create_dir_all(&dest).unwrap();
    let fail = extract(&service, &archive, None, &dest, Vec::new(), "").unwrap_err();
    assert_eq!(fail.error.code, ERR_PASSWORD_REQUIRED);
    assert!(
        std::fs::read_dir(&dest).unwrap().next().is_none(),
        "nothing written without password"
    );

    let fail = extract(
        &service,
        &archive,
        Some("bad-password"),
        &dest,
        Vec::new(),
        "",
    )
    .unwrap_err();
    assert_eq!(fail.error.code, ERR_WRONG_PASSWORD);

    let ok = extract(&service, &archive, Some("ZipPw!23"), &dest, Vec::new(), "").unwrap();
    assert!(ok.report.warnings.is_empty());
    assert_tree_matches(&src, &dest);
}

#[test]
fn tar_family_five_outers_roundtrip() {
    let tmp = TempDir::new("tar-rt");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let source_id = register_source(&service, &src);

    let cases = [
        ("none", "tar", ".tar", "TarHeaderChecksumOnly", "none"),
        ("gz", "tar.gz", ".tar.gz", "OuterStreamChecksum", "gz"),
        ("xz", "tar.xz", ".tar.xz", "OuterStreamChecksum", "xz"),
        ("zst", "tar.zst", ".tar.zst", "OuterStreamChecksum", "zst"),
        ("bz2", "tar.bz2", ".tar.bz2", "OuterStreamChecksum", "bz2"),
    ];
    for (outer, format_id, ext, integrity, outer_tag) in cases {
        let archive = tmp.path().join(format!("bundle{ext}"));
        let created = create_archive(
            &service,
            &source_id,
            &archive,
            format_id,
            serde_json::json!({"targetFormat": "tar", "outer": outer}),
        );
        assert_eq!(created.format, format_id, "{outer}");
        assert_eq!(created.pakt_stats, None);
        assert!(created.plaintext);

        let session = open(&service, &archive, None);
        assert_eq!(session.summary.format, format_id, "{outer}");
        assert!(!session.summary.format_mismatch);
        assert!(!session.summary.encrypted);
        assert_eq!(session.summary.integrity_level, integrity, "{outer}");
        match session.summary.format_specific.as_ref().unwrap() {
            FormatSpecificDto::Tar {
                outer: tag,
                data_checksum_kind,
            } => {
                assert_eq!(tag, outer_tag);
                if outer == "none" {
                    assert_eq!(data_checksum_kind, "tarHeaderChecksumOnly");
                } else {
                    assert_eq!(data_checksum_kind, "outerStreamChecksum");
                }
            }
            other => panic!("unexpected formatSpecific {other:?}"),
        }
        let entries = all_entries(&service, &session);
        assert!(
            entries.iter().any(|e| e.path == README_REL),
            "{outer}: entries={:?}",
            entries.iter().map(|e| &e.path).collect::<Vec<_>>()
        );
        assert!(entries.iter().any(|e| e.path == UNICODE_REL));

        let verified = verify(&service, &archive, None).unwrap();
        assert_eq!(verified.format, format_id);
        assert_eq!(verified.integrity_level, integrity);
        assert_eq!(verified.entries_checked, entries.len());
        assert!(!verified.central_directory_only);

        let dest = tmp.path().join(format!("dest-{outer}"));
        std::fs::create_dir_all(&dest).unwrap();
        let outcome = extract(&service, &archive, None, &dest, Vec::new(), "").unwrap();
        assert_eq!(outcome.format, format_id);
        assert_tree_matches(&src, &dest);
    }
}

#[test]
fn sevenz_plain_list_verify_extract() {
    let tmp = TempDir::new("7z-plain");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let source_id = register_source(&service, &src);
    let archive = tmp.path().join("plain.7z");
    let created = create_archive(
        &service,
        &source_id,
        &archive,
        "7z",
        serde_json::json!({"targetFormat": "7z", "method": "lzma2", "level": 1}),
    );
    assert_eq!(created.format, "7z");
    assert!(created.plaintext);

    let session = open(&service, &archive, None);
    assert!(!session.requires_password);
    assert_eq!(session.summary.format, "7z");
    assert!(!session.summary.encrypted);
    assert_eq!(session.summary.integrity_level, "Crc32PerEntry");
    assert_eq!(session.summary.solid, Some(false));
    match session.summary.format_specific.as_ref().unwrap() {
        FormatSpecificDto::SevenZ {
            encrypted_header,
            solid_blocks,
        } => {
            assert!(!encrypted_header);
            assert_eq!(*solid_blocks, 0);
        }
        other => panic!("unexpected formatSpecific {other:?}"),
    }
    let entries = all_entries(&service, &session);
    assert!(entries.iter().any(|e| e.path == README_REL));
    assert!(entries.iter().any(|e| e.path == DATA_REL));
    assert!(entries.iter().any(|e| e.path == UNICODE_REL));

    let verified = verify(&service, &archive, None).unwrap();
    assert_eq!(verified.format, "7z");
    assert_eq!(verified.entries_checked, entries.len());
    assert_eq!(verified.integrity_level, "Crc32PerEntry");
    assert!(!verified.central_directory_only);
    assert!(
        verified.methods_summary.iter().any(|m| m == "LZMA2"),
        "{:?}",
        verified.methods_summary
    );

    let dest = tmp.path().join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    let outcome = extract(&service, &archive, None, &dest, Vec::new(), "").unwrap();
    assert_eq!(outcome.format, "7z");
    assert_tree_matches(&src, &dest);
}

#[test]
fn sevenz_encrypted_header_and_password_flow() {
    let tmp = TempDir::new("7z-aes");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let source_id = register_source(&service, &src);

    // 默认 encryptFilenames = true
    let archive = tmp.path().join("mhe.7z");
    let created = create_archive(
        &service,
        &source_id,
        &archive,
        "7z",
        serde_json::json!({"targetFormat": "7z", "password": "SevenPw!9", "level": 1}),
    );
    assert!(!created.plaintext);

    let locked = open(&service, &archive, None);
    assert!(locked.requires_password);
    assert!(locked.session_id.is_empty());
    assert!(locked.page.entries.is_empty());
    assert!(locked.summary.header_encrypted);
    assert!(locked.summary.requires_password_for_listing);
    assert_eq!(locked.summary.integrity_level, "Crc32PerEntry");
    match locked.summary.format_specific.as_ref().unwrap() {
        FormatSpecificDto::SevenZ {
            encrypted_header, ..
        } => assert!(encrypted_header),
        other => panic!("unexpected formatSpecific {other:?}"),
    }

    let sel = service.register_selection(archive.clone()).unwrap();
    let err = service
        .open_archive_session(&sel.selection_id, Some("wrong".into()))
        .unwrap_err();
    assert_eq!(err.code, ERR_WRONG_PASSWORD);
    assert!(ERROR_CODE_WHITELIST.contains(&err.code.as_str()));

    let err = verify(&service, &archive, None).unwrap_err();
    assert_eq!(err.code, ERR_PASSWORD_REQUIRED);
    let err = verify(&service, &archive, Some("wrong")).unwrap_err();
    assert_eq!(err.code, ERR_WRONG_PASSWORD);

    let verified = verify(&service, &archive, Some("SevenPw!9")).unwrap();
    assert!(verified.password_used);
    assert!(!verified.central_directory_only);
    let session = open(&service, &archive, Some("SevenPw!9"));
    assert!(!session.session_id.is_empty());
    assert!(!session.requires_password);
    let entries = all_entries(&service, &session);
    assert_eq!(verified.entries_checked, entries.len());
    assert!(entries
        .iter()
        .filter(|e| e.kind == "file")
        .all(|e| e.encrypted));
    assert!(entries.iter().any(|e| e.kind == "file"));

    let dest = tmp.path().join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    let err = extract(&service, &archive, Some("wrong"), &dest, Vec::new(), "").unwrap_err();
    assert_eq!(err.error.code, ERR_WRONG_PASSWORD);
    assert!(std::fs::read_dir(&dest).unwrap().next().is_none());
    extract(&service, &archive, Some("SevenPw!9"), &dest, Vec::new(), "").unwrap();
    assert_tree_matches(&src, &dest);

    // 关闭「同时加密文件名」：无密码可列出目录，但数据仍加密
    let nomhe = tmp.path().join("nomhe.7z");
    create_archive(
        &service,
        &source_id,
        &nomhe,
        "7z",
        serde_json::json!({"targetFormat": "7z", "password": "SevenPw!9", "encryptFilenames": false, "level": 1}),
    );
    let listed = open(&service, &nomhe, None);
    assert!(!listed.requires_password);
    assert!(!listed.session_id.is_empty());
    assert!(listed.summary.encrypted);
    assert!(!listed.summary.header_encrypted);
    assert!(!listed.summary.requires_password_for_listing);
    assert!(all_entries(&service, &listed)
        .iter()
        .any(|e| e.path == README_REL));
    let err = verify(&service, &nomhe, None).unwrap_err();
    assert_eq!(err.code, ERR_PASSWORD_REQUIRED);
    let ok = verify(&service, &nomhe, Some("SevenPw!9")).unwrap();
    assert!(ok.password_used);
    assert!(!ok.central_directory_only);
}

#[test]
fn sevenz_create_rejects_ppmd_and_invalid_options() {
    let tmp = TempDir::new("7z-bad");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let source_id = register_source(&service, &src);

    let out = tmp.path().join("ppmd.7z");
    let output = service.register_pack_output_for(out.clone(), "7z").unwrap();
    let spec =
        parse_create_spec(&serde_json::json!({"targetFormat": "7z", "method": "ppmd"})).unwrap();
    let err = service
        .create_archive_controlled(
            std::slice::from_ref(&source_id),
            &output.output_id,
            &spec,
            |_| {},
        )
        .unwrap_err();
    assert_eq!(err.code, ERR_INVALID_REQUEST);
    assert!(err.message.contains("PPMd"));
    assert!(!out.exists(), "rejected create must not leave a file");

    let out2 = tmp.path().join("copy-level.7z");
    let output2 = service
        .register_pack_output_for(out2.clone(), "7z")
        .unwrap();
    let spec =
        parse_create_spec(&serde_json::json!({"targetFormat": "7z", "method": "copy", "level": 3}))
            .unwrap();
    let err = service
        .create_archive_controlled(
            std::slice::from_ref(&source_id),
            &output2.output_id,
            &spec,
            |_| {},
        )
        .unwrap_err();
    assert_eq!(err.code, ERR_INVALID_REQUEST);
    assert!(!out2.exists());

    let out3 = tmp.path().join("dict-bad.7z");
    let output3 = service
        .register_pack_output_for(out3.clone(), "7z")
        .unwrap();
    let spec = parse_create_spec(
        &serde_json::json!({"targetFormat": "7z", "method": "lzma2", "dictionaryMib": 3}),
    )
    .unwrap();
    let err = service
        .create_archive_controlled(
            std::slice::from_ref(&source_id),
            &output3.output_id,
            &spec,
            |_| {},
        )
        .unwrap_err();
    assert_eq!(err.code, ERR_INVALID_REQUEST);
    assert!(!out3.exists());
}

#[test]
fn conflict_modes_and_selected_extraction() {
    let tmp = TempDir::new("zip-conflict");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let source_id = register_source(&service, &src);
    let archive = tmp.path().join("c.zip");
    create_archive(
        &service,
        &source_id,
        &archive,
        "zip",
        serde_json::json!({"targetFormat": "zip"}),
    );
    let source_readme = std::fs::read(src.join("readme.txt")).unwrap();

    // 默认 FailAndRollback：返回 target_conflicts + 相对路径，且什么都不写
    let dest_fail = tmp.path().join("dest-fail");
    std::fs::create_dir_all(dest_fail.join("docs-src")).unwrap();
    std::fs::write(dest_fail.join("docs-src/readme.txt"), b"OLD").unwrap();
    let failure = extract(&service, &archive, None, &dest_fail, Vec::new(), "").unwrap_err();
    assert_eq!(failure.error.code, ERR_TARGET_CONFLICTS);
    assert!(
        failure
            .error
            .conflict_rel_paths
            .iter()
            .any(|p| p == README_REL),
        "{:?}",
        failure.error.conflict_rel_paths
    );
    assert_eq!(
        std::fs::read(dest_fail.join("docs-src/readme.txt")).unwrap(),
        b"OLD"
    );
    assert!(
        !dest_fail.join("docs-src/inner/data.bin").exists(),
        "nothing else committed"
    );

    // skip_existing
    let dest_skip = tmp.path().join("dest-skip");
    std::fs::create_dir_all(dest_skip.join("docs-src")).unwrap();
    std::fs::write(dest_skip.join("docs-src/readme.txt"), b"OLD").unwrap();
    let outcome = extract(
        &service,
        &archive,
        None,
        &dest_skip,
        Vec::new(),
        "skip_existing",
    )
    .unwrap();
    assert_eq!(
        std::fs::read(dest_skip.join("docs-src/readme.txt")).unwrap(),
        b"OLD"
    );
    assert!(outcome.skipped_existing.iter().any(|p| p == README_REL));
    assert!(dest_skip.join("docs-src/inner/data.bin").exists());
    assert_eq!(outcome.replaced_with_backup, 0);

    // overwrite_with_backup
    let dest_over = tmp.path().join("dest-over");
    std::fs::create_dir_all(dest_over.join("docs-src")).unwrap();
    std::fs::write(dest_over.join("docs-src/readme.txt"), b"OLD").unwrap();
    let outcome = extract(
        &service,
        &archive,
        None,
        &dest_over,
        Vec::new(),
        "overwrite_with_backup",
    )
    .unwrap();
    assert_eq!(
        std::fs::read(dest_over.join("docs-src/readme.txt")).unwrap(),
        source_readme
    );
    assert!(outcome.replaced_with_backup >= 1);
    assert_tree_matches(&src, &dest_over);

    // 仅提取所选普通文件
    let dest_sel = tmp.path().join("dest-selected");
    std::fs::create_dir_all(&dest_sel).unwrap();
    let outcome = extract(
        &service,
        &archive,
        None,
        &dest_sel,
        vec![README_REL.to_string()],
        "",
    )
    .unwrap();
    assert_eq!(outcome.mode, "selected");
    assert_eq!(outcome.requested_member_count, 1);
    assert_eq!(outcome.report.extracted.len(), 1);
    assert_eq!(
        std::fs::read(dest_sel.join("docs-src/readme.txt")).unwrap(),
        source_readme
    );
    assert!(!dest_sel.join("docs-src/inner/data.bin").exists());

    // 所选成员不存在 → 拒绝且不写盘
    let dest_bad = tmp.path().join("dest-badsel");
    std::fs::create_dir_all(&dest_bad).unwrap();
    let failure = extract(
        &service,
        &archive,
        None,
        &dest_bad,
        vec!["nope.txt".to_string()],
        "",
    )
    .unwrap_err();
    assert_eq!(failure.error.code, ERR_INVALID_REQUEST);
    assert!(std::fs::read_dir(&dest_bad).unwrap().next().is_none());

    // 非法 conflict 值
    let failure = extract(&service, &archive, None, &dest_bad, Vec::new(), "whatever").unwrap_err();
    assert_eq!(failure.error.code, ERR_INVALID_REQUEST);
}

#[test]
fn pakt_unified_create_open_verify_extract() {
    let tmp = TempDir::new("pakt-unified");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let source_id = register_source(&service, &src);

    let archive = tmp.path().join("plain.pakt");
    let created = create_archive(
        &service,
        &source_id,
        &archive,
        "pakt",
        serde_json::json!({"targetFormat": "pakt", "codec": "paktlz"}),
    );
    assert_eq!(created.format, "pakt");
    assert!(created.plaintext);
    let stats = created.pakt_stats.expect("pakt stats present");
    assert_eq!(stats.merkle_root_hex.len(), 64);
    assert!(created.execution.is_some());

    let session = open(&service, &archive, None);
    assert_eq!(session.summary.format, "pakt");
    assert!(!session.requires_password);
    assert_eq!(session.summary.integrity_level, "MerkleIntegrity");
    match session.summary.format_specific.as_ref().unwrap() {
        FormatSpecificDto::Pakt {
            merkle_root_hex, ..
        } => assert!(merkle_root_hex.is_none()),
        other => panic!("unexpected formatSpecific {other:?}"),
    }
    let entries = all_entries(&service, &session);
    assert!(entries.iter().any(|e| e.path == README_REL));

    let verified = verify(&service, &archive, None).unwrap();
    assert_eq!(verified.format, "pakt");
    assert_eq!(verified.integrity_level, "MerkleIntegrity");
    assert_eq!(
        verified.merkle_root_hex.as_deref(),
        Some(stats.merkle_root_hex.as_str())
    );
    assert!(!verified.central_directory_only);

    let dest = tmp.path().join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    let outcome = extract(&service, &archive, None, &dest, Vec::new(), "").unwrap();
    assert_eq!(outcome.format, "pakt");
    assert_tree_matches(&src, &dest);

    // 加密 Pakt：无密码时打开返回 requires_password
    let enc_archive = tmp.path().join("enc.pakt");
    let created = create_archive(
        &service,
        &source_id,
        &enc_archive,
        "pakt",
        serde_json::json!({"targetFormat": "pakt", "codec": "paktlz", "password": "PaktPw!7"}),
    );
    assert!(!created.plaintext);
    let locked = open(&service, &enc_archive, None);
    assert!(locked.requires_password);
    assert!(locked.session_id.is_empty());
    assert_eq!(locked.summary.integrity_level, "AeadAndMerkle");
    let unlocked = open(&service, &enc_archive, Some("PaktPw!7"));
    assert!(!unlocked.requires_password);
    assert!(!unlocked.session_id.is_empty());
    assert!(all_entries(&service, &unlocked)
        .iter()
        .any(|e| e.path == README_REL));
    let verified = verify(&service, &enc_archive, Some("PaktPw!7")).unwrap();
    assert!(verified.password_used);
    assert_eq!(verified.integrity_level, "AeadAndMerkle");
    let dest2 = tmp.path().join("dest2");
    std::fs::create_dir_all(&dest2).unwrap();
    extract(
        &service,
        &enc_archive,
        Some("PaktPw!7"),
        &dest2,
        Vec::new(),
        "",
    )
    .unwrap();
    assert_tree_matches(&src, &dest2);
}

fn minimal_gzip_stored_hello() -> Vec<u8> {
    // gzip 头 + 单个 stored deflate 块("hello") + CRC32/ISIZE
    let mut out = vec![0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0, 0x03];
    out.extend_from_slice(&[0x01, 0x05, 0x00, 0xfa, 0xff]);
    out.extend_from_slice(b"hello");
    out.extend_from_slice(&0x3610_a686u32.to_le_bytes());
    out.extend_from_slice(&5u32.to_le_bytes());
    out
}

#[test]
fn unsupported_inputs_and_extension_mismatch() {
    let tmp = TempDir::new("unsupported");
    let service = OpaktService::new();
    let sel_and_open = |path: &Path| {
        let sel = service.register_selection(path.to_path_buf()).unwrap();
        service.open_archive_session(&sel.selection_id, None)
    };

    let text = tmp.path().join("note.txt");
    std::fs::write(&text, b"definitely not an archive").unwrap();
    assert_eq!(
        sel_and_open(&text).unwrap_err().code,
        ERR_UNSUPPORTED_FORMAT
    );

    let gz = tmp.path().join("single.gz");
    std::fs::write(&gz, minimal_gzip_stored_hello()).unwrap();
    assert_eq!(
        sel_and_open(&gz).unwrap_err().code,
        ERR_UNSUPPORTED_SINGLE_STREAM
    );

    let rar = tmp.path().join("old.rar");
    std::fs::write(&rar, b"Rar!\x1a\x07\x00xxxx").unwrap();
    assert_eq!(sel_and_open(&rar).unwrap_err().code, ERR_INCOMPLETE_ARCHIVE);

    // 魔数优先：ZIP 内容改名为 .tar 也能识别，并标记 formatMismatch
    let src = make_fixture_tree(tmp.path());
    let source_id = register_source(&service, &src);
    let zip = tmp.path().join("real.zip");
    create_archive(
        &service,
        &source_id,
        &zip,
        "zip",
        serde_json::json!({"targetFormat": "zip"}),
    );
    let sneaky = tmp.path().join("renamed.tar");
    std::fs::copy(&zip, &sneaky).unwrap();
    let session = sel_and_open(&sneaky).unwrap();
    assert_eq!(session.summary.format, "zip");
    assert!(session.summary.format_mismatch);
}

#[test]
fn output_registration_extends_and_never_overwrites() {
    let tmp = TempDir::new("outputs");
    let service = OpaktService::new();

    let plain = service
        .register_pack_output_for(tmp.path().join("bundle"), "zip")
        .unwrap();
    assert_eq!(plain.display_name, "bundle.zip");

    let alias = service
        .register_pack_output_for(tmp.path().join("bundle.tgz"), "tar.gz")
        .unwrap();
    assert_eq!(alias.display_name, "bundle.tgz");

    let existing = tmp.path().join("already.zip");
    std::fs::write(&existing, b"keep me").unwrap();
    let err = service
        .register_pack_output_for(existing.clone(), "zip")
        .unwrap_err();
    assert_eq!(err.code, ERR_PACK_EXISTS);
    assert_eq!(std::fs::read(&existing).unwrap(), b"keep me");

    // 注册后目标被外部占用：创建仍必须拒绝且不覆盖
    let src = make_fixture_tree(tmp.path());
    let source_id = register_source(&service, &src);
    let out = tmp.path().join("raced.zip");
    let output = service
        .register_pack_output_for(out.clone(), "zip")
        .unwrap();
    std::fs::write(&out, b"someone else").unwrap();
    let spec = parse_create_spec(&serde_json::json!({"targetFormat": "zip"})).unwrap();
    let err = service
        .create_archive_controlled(&[source_id], &output.output_id, &spec, |_| {})
        .unwrap_err();
    assert_eq!(err.code, ERR_PACK_EXISTS);
    assert_eq!(std::fs::read(&out).unwrap(), b"someone else");
}

#[test]
fn sessions_are_random_and_capped_at_lru_eight() {
    let tmp = TempDir::new("sessions");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let source_id = register_source(&service, &src);
    let archive = tmp.path().join("s.zip");
    create_archive(
        &service,
        &source_id,
        &archive,
        "zip",
        serde_json::json!({"targetFormat": "zip"}),
    );
    let mut ids = Vec::new();
    for _ in 0..9 {
        let session = open(&service, &archive, None);
        assert_eq!(session.session_id.len(), 32);
        ids.push(session.session_id);
    }
    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(unique.len(), 9, "session ids must be unique");
    assert_eq!(service.open_session_count(), 8);
    // 最早的会话已被 LRU 淘汰
    let err = service.list_entries_page(&ids[0], 0, 10, None).unwrap_err();
    assert_eq!(err.code, ERR_INVALID_REQUEST);
    assert!(service.list_entries_page(&ids[8], 0, 10, None).is_ok());
}

#[test]
fn progress_events_carry_phase_and_operation_id() {
    let tmp = TempDir::new("events");
    let src = make_fixture_tree(tmp.path());
    let service = OpaktService::new();
    let source_id = register_source(&service, &src);
    let archive = tmp.path().join("e.7z");

    let events: Arc<Mutex<Vec<OperationEventDto>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let output = service
        .register_pack_output_for(archive.clone(), "7z")
        .unwrap();
    let spec = parse_create_spec(&serde_json::json!({"targetFormat": "7z", "level": 1})).unwrap();
    let created = service
        .create_archive_controlled(&[source_id], &output.output_id, &spec, move |ev| {
            sink.lock().unwrap().push(ev);
        })
        .unwrap();
    let recorded = events.lock().unwrap().clone();
    assert!(!recorded.is_empty());
    assert!(recorded[0].phase.is_none(), "first event is started");
    assert_eq!(recorded[0].kind, "pack");
    assert!(recorded
        .iter()
        .all(|ev| ev.operation_id == created.operation_id));
    assert!(recorded
        .iter()
        .skip(1)
        .all(|ev| ev.phase.as_deref() == Some("pack")));

    let sel = service.register_selection(archive.clone()).unwrap();
    let verify_events = Arc::new(Mutex::new(Vec::new()));
    let vsink = verify_events.clone();
    service
        .verify_archive_any_controlled(&sel.selection_id, None, move |ev| {
            vsink.lock().unwrap().push(ev);
        })
        .unwrap();
    let recorded = verify_events.lock().unwrap().clone();
    assert_eq!(recorded[0].kind, "verify");
    assert!(recorded
        .iter()
        .skip(1)
        .all(|ev| ev.phase.as_deref() == Some("verify")));

    assert!(!service.cancel_operation("op-999999").unwrap());
}

#[test]
fn rar_read_only_open_verify_extract_and_password_flow() {
    let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../opakt-rar/tests/fixtures");
    let plain = fixture_dir.join("rar5-solid.rar");
    let encrypted_header = fixture_dir.join("rar5-encrypted-header.rar");
    let service = OpaktService::new();

    let session = open(&service, &plain, None);
    assert!(!session.requires_password);
    assert_eq!(session.summary.format, "rar");
    assert_eq!(session.summary.format_label, "RAR 压缩包");
    assert_eq!(session.summary.integrity_level, "Crc32PerEntry");
    assert_eq!(session.summary.solid, Some(true));
    assert!(!session.summary.encrypted);
    match session
        .summary
        .format_specific
        .as_ref()
        .expect("rar details")
    {
        FormatSpecificDto::Rar {
            version,
            solid,
            encrypted_header,
            has_recovery_record,
        } => {
            assert_eq!(version, "RAR5");
            assert!(*solid);
            assert!(!*encrypted_header);
            assert!(!*has_recovery_record);
        }
        other => panic!("unexpected format specific: {other:?}"),
    }
    let entries = all_entries(&service, &session);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, ".gitignore");
    assert_eq!(entries[0].kind, "file");
    assert!(entries[0]
        .method
        .as_deref()
        .is_some_and(|m| m.contains("RAR5")));

    let verified = verify(&service, &plain, None).expect("verify rar");
    assert_eq!(verified.format, "rar");
    assert_eq!(verified.entries_checked, 1);
    assert_eq!(verified.processed_bytes, 18);
    assert!(!verified.central_directory_only);
    assert!(!verified.password_used);

    let dest = TempDir::new("rar-extract");
    let extracted = extract(
        &service,
        &plain,
        None,
        dest.path(),
        vec![],
        "fail_and_rollback",
    )
    .expect("extract rar");
    assert_eq!(extracted.format, "rar");
    assert_eq!(extracted.report.extracted.len(), 1);
    assert_eq!(
        std::fs::read(dest.path().join(".gitignore")).unwrap().len(),
        18
    );

    // 加密文件头：不带口令返回 requires_password 而不是错误；错误口令返回稳定错误码。
    let pending = open(&service, &encrypted_header, None);
    assert!(pending.requires_password);
    assert!(pending.session_id.is_empty());
    assert!(pending.summary.encrypted && pending.summary.header_encrypted);
    assert!(pending.summary.requires_password_for_listing);
    assert!(matches!(
        pending.summary.format_specific,
        Some(FormatSpecificDto::Rar {
            encrypted_header: true,
            ..
        })
    ));
    let sel = service
        .register_selection(encrypted_header.clone())
        .unwrap();
    let err = service
        .open_archive_session(&sel.selection_id, Some("wrong-password".to_string()))
        .unwrap_err();
    assert_eq!(err.code, ERR_WRONG_PASSWORD);

    // RAR 只读：新建参数必须被拒绝。
    let err = parse_create_spec(&serde_json::json!({"targetFormat": "rar"})).unwrap_err();
    assert_eq!(err.code, ERR_INVALID_REQUEST);
    assert!(err.message.contains("只读"), "message: {}", err.message);
}

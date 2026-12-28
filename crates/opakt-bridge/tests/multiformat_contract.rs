//! p0d-v1 契约测试：版本常量、格式 ID、能力矩阵、错误码白名单、
//! 新建参数强类型白名单（TAR + password 必须拒绝）与 DTO 序列化形状。

use opakt_archive_core::ArchiveErrorCode;
use opakt_bridge::*;
use serde_json::json;

fn tar_spec(outer: &str) -> serde_json::Value {
    json!({
        "targetFormat": "tar",
        "outer": outer
    })
}

#[test]
fn bridge_api_version_and_phase_are_p0d_v1() {
    assert_eq!(BRIDGE_API_VERSION, "p0d-v1");
    assert_eq!(PHASE_NAME, "P0-D");
    let service = OpaktService::new();
    let caps = service.capabilities();
    assert_eq!(caps.api_version, "p0d-v1");
    assert_eq!(caps.phase, "P0-D");
}

#[test]
fn format_ids_match_design_table_without_duplicates() {
    assert_eq!(
        FORMAT_IDS,
        &["pakt", "zip", "tar", "tar.gz", "tar.xz", "tar.zst", "tar.bz2", "7z", "rar"]
    );
    assert!(format_ids_match_core());
    let mut set = std::collections::HashSet::new();
    for id in FORMAT_IDS {
        assert!(set.insert(*id), "duplicate format id: {id}");
        assert!(is_tar_family_id(id) == id.starts_with("tar"));
    }
}

#[test]
fn capabilities_expose_matrix_for_every_format() {
    let caps = OpaktService::new().capabilities();
    assert_eq!(caps.formats.len(), FORMAT_IDS.len());
    for id in FORMAT_IDS {
        let entry = caps
            .formats
            .iter()
            .find(|f| f.id == *id)
            .unwrap_or_else(|| panic!("missing format capability {id}"));
        assert_eq!(entry.capabilities_matrix.format_id, *id);
        if *id == "rar" {
            assert!(entry.read && entry.list && entry.verify && entry.extract_member);
            assert!(!entry.write, "RAR is read-only");
            assert!(!entry.capabilities_matrix.can_create);
            assert!(entry.capabilities_matrix.codecs_create.is_empty());
        } else {
            assert!(
                entry.read && entry.write && entry.list && entry.verify && entry.extract_member
            );
            assert!(!entry.capabilities_matrix.codecs_create.is_empty());
            assert_eq!(
                entry
                    .capabilities_matrix
                    .codecs_create
                    .iter()
                    .filter(|c| c.default)
                    .count(),
                1,
                "{id} must have exactly one default codec"
            );
        }
    }

    let zip = caps.formats.iter().find(|f| f.id == "zip").unwrap();
    assert!(zip.capabilities_matrix.supports_password);
    assert_eq!(
        zip.capabilities_matrix.filename_privacy_warning.as_deref(),
        Some(opakt_archive_core::ZIP_FILENAME_PRIVACY_WARNING)
    );
    assert!(!zip.capabilities_matrix.supports_encrypt_filenames);
    assert!(!zip.capabilities_matrix.supports_solid);

    let sevenz = caps.formats.iter().find(|f| f.id == "7z").unwrap();
    assert!(sevenz.capabilities_matrix.supports_password);
    assert!(sevenz.capabilities_matrix.supports_encrypt_filenames);
    assert!(sevenz.capabilities_matrix.supports_solid);
    assert_eq!(
        sevenz
            .capabilities_matrix
            .level_range
            .as_ref()
            .map(|r| (r.min, r.max, r.default_level)),
        Some((1, 7, 1))
    );

    for id in ["tar", "tar.gz", "tar.xz", "tar.zst", "tar.bz2"] {
        let tar = caps.formats.iter().find(|f| f.id == id).unwrap();
        assert!(
            !tar.capabilities_matrix.supports_password,
            "{id} must not support password"
        );
        assert!(tar.capabilities_matrix.filename_privacy_warning.is_none());
    }
}

#[test]
fn every_archive_error_code_maps_into_error_code_whitelist() {
    for code in ArchiveErrorCode::ALL {
        let err = bridge_error_from_archive(opakt_archive_core::ArchiveError::new(
            *code,
            "internal detail /secret/path",
        ));
        assert!(
            ERROR_CODE_WHITELIST.contains(&err.code.as_str()),
            "code {code:?} mapped to non-whitelisted {}",
            err.code
        );
        assert!(!err.message.is_empty());
        assert!(
            !err.message.contains("/secret/path"),
            "raw detail must never leak into user-facing message"
        );
    }
    // 既有 Pakt 路径构造器也必须在白名单内。
    for err in [
        BridgeError::internal(),
        BridgeError::io_error(),
        BridgeError::invalid_selection(),
        BridgeError::selection_not_found(),
        BridgeError::invalid_destination(),
        BridgeError::invalid_request(),
        BridgeError::invalid_extract_request(),
        BridgeError::cancelled(),
        BridgeError::invalid_pack_request("x"),
        BridgeError::pack_exists_error(),
        BridgeError::pack_exists(),
        BridgeError::invalid_pack_source(),
        BridgeError::invalid_pack_output(),
    ] {
        assert!(
            ERROR_CODE_WHITELIST.contains(&err.code.as_str()),
            "non-whitelisted constructor code {}",
            err.code
        );
    }
}

#[test]
fn target_conflicts_error_carries_relative_paths_only() {
    let mut err = opakt_archive_core::ArchiveError::new(ArchiveErrorCode::TargetConflicts, "x");
    err.conflict_paths = vec!["docs/readme.txt".to_string(), "inner/a.bin".to_string()];
    let mapped = bridge_error_from_archive(err);
    assert_eq!(mapped.code, ERR_TARGET_CONFLICTS);
    assert_eq!(
        mapped.conflict_rel_paths,
        vec!["docs/readme.txt", "inner/a.bin"]
    );
    let wire = serde_json::to_value(&mapped).unwrap();
    assert_eq!(wire["code"], "target_conflicts");
    assert_eq!(wire["conflictRelPaths"][0], "docs/readme.txt");
}

#[test]
fn create_spec_tags_serialize_to_canonical_format_ids() {
    let pakt = CreateArchiveSpecDto::Pakt {
        codec: "auto".into(),
        compete: false,
        fec: "off".into(),
        dict_auto: false,
        password: None,
        xz_profile: None,
        concurrency: "auto".into(),
        threads: 4,
    };
    let zip = CreateArchiveSpecDto::Zip {
        method: "deflate".into(),
        level: Some(6),
        password: None,
        password_encoding_hint: None,
    };
    let sevenz = CreateArchiveSpecDto::SevenZ {
        method: "lzma2".into(),
        level: None,
        solid: false,
        dictionary_mib: None,
        password: None,
        encrypt_filenames: true,
    };
    let tar = CreateArchiveSpecDto::Tar {
        outer: "gz".into(),
        level: None,
    };
    assert_eq!(serde_json::to_value(&pakt).unwrap()["targetFormat"], "pakt");
    assert_eq!(serde_json::to_value(&zip).unwrap()["targetFormat"], "zip");
    assert_eq!(serde_json::to_value(&sevenz).unwrap()["targetFormat"], "7z");
    assert_eq!(serde_json::to_value(&tar).unwrap()["targetFormat"], "tar");
}

#[test]
fn tar_with_password_is_rejected_at_parse_time() {
    let mut spec = tar_spec("gz");
    spec["password"] = json!("secret");
    let err = parse_create_spec(&spec).expect_err("TAR + password must fail");
    assert_eq!(err.code, ERR_PASSWORD_UNSUPPORTED_BY_FORMAT);
    assert!(err.message.contains("TAR"));

    let mut spec = tar_spec("none");
    spec["encryptFilenames"] = json!(true);
    let err = parse_create_spec(&spec).expect_err("TAR + encryptFilenames must fail");
    assert_eq!(err.code, ERR_INVALID_REQUEST);
}

#[test]
fn cross_format_fields_are_rejected_with_field_name() {
    let zip_fec = json!({"targetFormat": "zip", "method": "deflate", "fec": "16,2"});
    let err = parse_create_spec(&zip_fec).unwrap_err();
    assert_eq!(err.code, ERR_INVALID_REQUEST);
    assert!(err.message.contains("fec"));

    let unknown_format = json!({"targetFormat": "rar"});
    let err = parse_create_spec(&unknown_format).unwrap_err();
    assert_eq!(err.code, ERR_INVALID_REQUEST);

    let missing_tag = json!({"outer": "gz"});
    let err = parse_create_spec(&missing_tag).unwrap_err();
    assert_eq!(err.code, ERR_INVALID_REQUEST);
}

#[test]
fn valid_create_specs_parse_with_defaults() {
    let zip = parse_create_spec(&json!({"targetFormat": "zip"})).unwrap();
    match zip {
        CreateArchiveSpecDto::Zip { method, level, .. } => {
            assert_eq!(method, "deflate");
            assert_eq!(level, Some(6));
        }
        _ => panic!("expected zip"),
    }
    let sevenz = parse_create_spec(&json!({"targetFormat": "7z", "password": "pw"})).unwrap();
    match sevenz {
        CreateArchiveSpecDto::SevenZ {
            method,
            level,
            solid,
            encrypt_filenames,
            ..
        } => {
            assert_eq!(method, "lzma2");
            assert_eq!(level, None);
            assert!(!solid);
            assert!(encrypt_filenames, "encrypt_filenames defaults to true");
        }
        _ => panic!("expected 7z"),
    }
    for outer in ["none", "gz", "xz", "zst", "bz2"] {
        let parsed = parse_create_spec(&tar_spec(outer)).unwrap();
        assert!(matches!(parsed, CreateArchiveSpecDto::Tar { .. }));
    }
}

#[test]
fn format_specific_dto_uses_kind_tag() {
    let zip = FormatSpecificDto::Zip {
        has_zip64: false,
        aes_entries: 0,
        zipcrypto_entries: 0,
    };
    let zip_wire = serde_json::to_value(&zip).unwrap();
    assert_eq!(zip_wire["kind"], "zip");
    assert!(
        zip_wire.get("hasZip64").is_some(),
        "fields must be camelCase: {zip_wire}"
    );
    assert!(zip_wire.get("aesEntries").is_some());
    let sevenz = FormatSpecificDto::SevenZ {
        solid_blocks: 1,
        encrypted_header: false,
    };
    let sz_wire = serde_json::to_value(&sevenz).unwrap();
    assert_eq!(sz_wire["kind"], "sevenZ");
    assert!(sz_wire.get("solidBlocks").is_some() && sz_wire.get("encryptedHeader").is_some());
    let tar = FormatSpecificDto::Tar {
        outer: "gz".into(),
        data_checksum_kind: "outerStreamChecksum".into(),
    };
    assert_eq!(serde_json::to_value(&tar).unwrap()["kind"], "tar");
}

#[test]
fn legacy_archive_entry_json_still_deserializes() {
    let legacy = json!({
        "index": 0,
        "path": "a.txt",
        "kind": "file",
        "kindCode": 1,
        "size": 5,
        "mode": "0644",
        "modeRaw": 420,
        "mtimeUnixMs": null,
        "hasContentHash": false
    });
    let entry: ArchiveEntryDto = serde_json::from_value(legacy).expect("legacy entry must parse");
    assert!(!entry.encrypted);
    assert!(entry.method.is_none());
}

#[test]
fn capability_matrix_dto_lookup_unknown_is_none() {
    assert!(capability_matrix_dto("rar").is_some());
    let rar = capability_matrix_dto("rar").unwrap();
    assert!(!rar.can_create && rar.codecs_create.is_empty() && rar.supports_solid);
    assert!(capability_matrix_dto("iso").is_none());
    assert!(capability_matrix_dto("tar.zst").is_some());
}

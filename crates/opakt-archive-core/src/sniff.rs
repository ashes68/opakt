//! 魔数优先的格式嗅探（防线 1）：不信任扩展名，读取文件头（必要时试探外层压缩流
//! 解压后的前 512 字节是否为合法 TAR 头）判定真实格式；扩展名仅作为不一致提示。

use crate::capability::{
    FORMAT_PAKT, FORMAT_RAR, FORMAT_SEVENZ, FORMAT_TAR, FORMAT_TAR_BZ2, FORMAT_TAR_GZ,
    FORMAT_TAR_XZ, FORMAT_TAR_ZST, FORMAT_ZIP,
};
use crate::error::ArchiveError;
use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const PAKT_MAGIC: &[u8; 8] = b"PAKTARCH";

/// 单文件裸压缩流（非归档）格式 ID，Bridge 映射为 `unsupported_single_stream_compression`。
pub const SINGLE_STREAM_IDS: &[&str] = &["gz", "xz", "zst", "bz2"];

#[derive(Debug, Clone)]
pub struct SniffOutcome {
    /// 规范格式 ID，或 "unknown" / "rar" / 单文件裸流 ID。
    pub format_id: &'static str,
    pub extension_hint: Option<&'static str>,
    pub extension_mismatch: bool,
}

/// 按文件名后缀给出扩展名提示（仅用于不一致提示，不参与真实路由）。
pub fn extension_hint_for(file_name: &str) -> Option<&'static str> {
    let lower = file_name.to_ascii_lowercase();
    const TABLE: &[(&str, &str)] = &[
        (".pakt", FORMAT_PAKT),
        (".zip", FORMAT_ZIP),
        (".7z", FORMAT_SEVENZ),
        (".tar.gz", FORMAT_TAR_GZ),
        (".tgz", FORMAT_TAR_GZ),
        (".tar.xz", FORMAT_TAR_XZ),
        (".txz", FORMAT_TAR_XZ),
        (".tar.zst", FORMAT_TAR_ZST),
        (".tzst", FORMAT_TAR_ZST),
        (".tar.bz2", FORMAT_TAR_BZ2),
        (".tbz2", FORMAT_TAR_BZ2),
        (".tbz", FORMAT_TAR_BZ2),
        (".tar", FORMAT_TAR),
        (".rar", FORMAT_RAR),
    ];
    for (ext, id) in TABLE {
        if lower.ends_with(ext) {
            return Some(id);
        }
    }
    None
}

fn parse_octal(field: &[u8]) -> Option<u32> {
    let mut any = false;
    let mut value: u32 = 0;
    for &b in field {
        match b {
            b'0'..=b'7' => {
                any = true;
                value = value.checked_mul(8)?.checked_add((b - b'0') as u32)?;
            }
            b' ' | 0 => continue,
            _ => return None,
        }
    }
    if any {
        Some(value)
    } else {
        None
    }
}

/// 512 字节 TAR 头校验和验证（同时兼容 GNU/USTAR 八进制校验和字段）。
pub fn tar_header_checksum_valid(block: &[u8]) -> bool {
    if block.len() < 512 {
        return false;
    }
    let Some(expected) = parse_octal(&block[148..156]) else {
        return false;
    };
    let mut sum: u32 = 0;
    for (i, &b) in block[..512].iter().enumerate() {
        if (148..156).contains(&i) {
            sum = sum.wrapping_add(0x20);
        } else {
            sum = sum.wrapping_add(b as u32);
        }
    }
    sum == expected
}

pub fn looks_like_tar_prefix(block: &[u8]) -> bool {
    if block.len() < 512 {
        return false;
    }
    tar_header_checksum_valid(block)
}

fn read_prefix(path: &Path) -> Result<Vec<u8>, ArchiveError> {
    let mut f = File::open(path).map_err(|e| ArchiveError::io(format!("open for sniff: {e}")))?;
    let mut buf = vec![0u8; 600];
    let mut filled = 0usize;
    while filled < buf.len() {
        match f.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(ArchiveError::io(format!("read for sniff: {e}"))),
        }
    }
    buf.truncate(filled);
    Ok(buf)
}

/// Pakt 1.0 起超级块位于文件尾部（主超级块 512B + 镜像 512B，各带 `PAKTARCH`/`PAKTSB01`
/// 魔数），文件头是砖数据而非 `PAKTARCH`。仅在头部魔数未命中时作为补充判定。
fn looks_like_pakt_tail(path: &Path) -> bool {
    use std::io::{Seek, SeekFrom};
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let Ok(len) = f.metadata().map(|m| m.len()) else {
        return false;
    };
    if len < 1024 {
        return false;
    }
    if f.seek(SeekFrom::End(-1024)).is_err() {
        return false;
    }
    let mut tail = [0u8; 1024];
    let mut filled = 0usize;
    while filled < tail.len() {
        match f.read(&mut tail[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        }
    }
    if filled < 1024 {
        return false;
    }
    let primary = &tail[..512];
    let mirror = &tail[512..];
    let valid = |sb: &[u8]| -> bool { &sb[..8] == PAKT_MAGIC && &sb[504..512] == b"PAKTSB01" };
    valid(primary) || valid(mirror)
}

fn probe_inner_tar<F>(open: F) -> bool
where
    F: FnOnce() -> Option<Box<dyn Read>>,
{
    let Some(mut reader) = open() else {
        return false;
    };
    let mut block = vec![0u8; 512];
    let mut filled = 0usize;
    while filled < 512 {
        match reader.read(&mut block[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(_) => return false,
        }
    }
    filled >= 512 && tar_header_checksum_valid(&block)
}

/// 嗅探文件真实格式。
pub fn sniff_path(path: &Path) -> Result<SniffOutcome, ArchiveError> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();
    let hint = extension_hint_for(&file_name);
    let prefix = read_prefix(path)?;

    let detected: &'static str =
        if (prefix.len() >= 8 && &prefix[..8] == PAKT_MAGIC) || looks_like_pakt_tail(path) {
            FORMAT_PAKT
        } else if prefix.len() >= 4
            && (prefix.starts_with(b"PK\x03\x04")
                || prefix.starts_with(b"PK\x05\x06")
                || prefix.starts_with(b"PK\x07\x08"))
        {
            FORMAT_ZIP
        } else if prefix.len() >= 6 && &prefix[..6] == b"7z\xBC\xAF\x27\x1C" {
            FORMAT_SEVENZ
        } else if prefix.len() >= 6 && &prefix[..6] == b"Rar!\x1A\x07" {
            FORMAT_RAR
        } else if prefix.len() >= 2 && prefix[0] == 0x1F && prefix[1] == 0x8B {
            let is_tar = probe_inner_tar(|| {
                let f = File::open(path).ok()?;
                Some(Box::new(flate2::read::MultiGzDecoder::new(f)))
            });
            if is_tar {
                FORMAT_TAR_GZ
            } else {
                "gz"
            }
        } else if prefix.len() >= 6 && &prefix[..6] == b"\xFD7zXZ\x00" {
            let is_tar = probe_inner_tar(|| {
                let f = File::open(path).ok()?;
                Some(Box::new(lzma_rust2::XzReader::new_mem_limit(
                    f,
                    true,
                    512 * 1024,
                )))
            });
            if is_tar {
                FORMAT_TAR_XZ
            } else {
                "xz"
            }
        } else if prefix.len() >= 4 && &prefix[..4] == b"\x28\xB5\x2F\xFD" {
            let is_tar = probe_inner_tar(|| {
                let f = File::open(path).ok()?;
                crate::zstd_pure::ZstdFrameReader::new(f)
                    .ok()
                    .map(|r| Box::new(r) as Box<dyn Read>)
            });
            if is_tar {
                FORMAT_TAR_ZST
            } else {
                "zst"
            }
        } else if prefix.len() >= 3 && &prefix[..3] == b"BZh" {
            let is_tar = probe_inner_tar(|| {
                let f = File::open(path).ok()?;
                Some(Box::new(bzip2::read::MultiBzDecoder::new(f)))
            });
            if is_tar {
                FORMAT_TAR_BZ2
            } else {
                "bz2"
            }
        } else if looks_like_tar_prefix(&prefix) {
            FORMAT_TAR
        } else {
            // 全零块的空 TAR（没有任何条目时仅有两个 512B 全零结束块）配合 .tar 扩展名识别
            let all_zero = !prefix.is_empty() && prefix.iter().all(|&b| b == 0);
            if all_zero && hint == Some(FORMAT_TAR) {
                FORMAT_TAR
            } else {
                "unknown"
            }
        };

    let extension_mismatch = match hint {
        Some(h) => h != detected && detected != "unknown",
        None => false,
    };
    Ok(SniffOutcome {
        format_id: detected,
        extension_hint: hint,
        extension_mismatch,
    })
}

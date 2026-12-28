//! ZIP 文件名编码精确判定（基于公开 `ZipFile::flags().as_u16()` 与 `name_raw()`）：
//! 实测 zip 9.10.1 的 `ZipFile::name()` 完全不看 UTF-8 flag 位（仅按「是否恰好是合法 UTF-8」判断，否则 CP437），
//! 因此生产适配层不能直接用 `name()`，而应自己按 PKZIP APPNOTE 规范：
//! 1. 纯 ASCII 直接返回；
//! 2. UTF-8 flag (bit 11, 0x0800) 置位：严格按 UTF-8 解码；失败即拒绝（绝不回退 GBK，防编码混淆攻击）；
//! 3. 无 UTF-8 flag：在简中 Windows 默认代码页语境下先严格 GBK 解码（无错误替换字符），
//!    失败（如西欧 CP437 单字节 0x82 后接 '.' 非法 GBK 序列）再回退 CP437；
//!    两者均失败才拒绝。绝不把 U+FFFD 带入路径清洗。

use encoding_rs::{GBK, UTF_8};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameEncodingSource {
    Ascii,
    Utf8Flag,
    GbkFallback,
    Cp437Fallback,
}

#[derive(Debug, Clone)]
pub struct DecodedName {
    pub name: String,
    pub source: NameEncodingSource,
}

fn decode_cp437(raw: &[u8]) -> String {
    const CP437_HIGH: [char; 128] = [
        'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ',
        'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú',
        'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡',
        '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟',
        '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘',
        '┌', '█', '▄', '▌', '▐', '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ',
        '∞', 'φ', 'ε', '∩', '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²',
        '■', '\u{00A0}',
    ];
    raw.iter()
        .map(|&b| {
            if b < 0x80 {
                b as char
            } else {
                CP437_HIGH[(b - 0x80) as usize]
            }
        })
        .collect()
}

pub fn decode_zip_name(name_raw: &[u8], utf8_flag: bool) -> Result<DecodedName, &'static str> {
    if name_raw.is_empty() {
        return Err("空文件名");
    }
    if name_raw.iter().all(|b| b.is_ascii()) {
        return Ok(DecodedName {
            name: String::from_utf8(name_raw.to_vec()).map_err(|_| "ASCII 解码失败")?,
            source: NameEncodingSource::Ascii,
        });
    }
    if utf8_flag {
        let s = std::str::from_utf8(name_raw)
            .map_err(|_| "条目声明 UTF-8 flag 但原始字节不是合法 UTF-8")?;
        return Ok(DecodedName {
            name: s.to_string(),
            source: NameEncodingSource::Utf8Flag,
        });
    }
    // 无 UTF-8 flag：先试严格 GBK
    let (cow_gbk, _, had_errors_gbk) = GBK.decode(name_raw);
    if !had_errors_gbk && !cow_gbk.contains('\u{FFFD}') {
        return Ok(DecodedName {
            name: cow_gbk.into_owned(),
            source: NameEncodingSource::GbkFallback,
        });
    }
    // GBK 失败 -> 回退 CP437（CP437 双射映射，每个字节都有唯一字符）
    let _ = UTF_8;
    Ok(DecodedName {
        name: decode_cp437(name_raw),
        source: NameEncodingSource::Cp437Fallback,
    })
}

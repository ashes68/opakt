//! 统一格式能力矩阵与完整性等级（驱动前端新建表单与详情徽标，绝不夸大安全保证）。

/// 规范格式 ID（全链路唯一标识）。
pub const FORMAT_PAKT: &str = "pakt";
pub const FORMAT_ZIP: &str = "zip";
pub const FORMAT_TAR: &str = "tar";
pub const FORMAT_TAR_GZ: &str = "tar.gz";
pub const FORMAT_TAR_XZ: &str = "tar.xz";
pub const FORMAT_TAR_ZST: &str = "tar.zst";
pub const FORMAT_TAR_BZ2: &str = "tar.bz2";
pub const FORMAT_SEVENZ: &str = "7z";
pub const FORMAT_RAR: &str = "rar";

/// 全部已支持的规范格式 ID，顺序固定（含只读 RAR）。
pub const FORMAT_IDS: &[&str] = &[
    FORMAT_PAKT,
    FORMAT_ZIP,
    FORMAT_TAR,
    FORMAT_TAR_GZ,
    FORMAT_TAR_XZ,
    FORMAT_TAR_ZST,
    FORMAT_TAR_BZ2,
    FORMAT_SEVENZ,
    FORMAT_RAR,
];

/// ZIP 加密不隐藏文件名的固定隐私警示。
pub const ZIP_FILENAME_PRIVACY_WARNING: &str = "ZIP 密码只加密内容、不加密文件名（别人不输入密码也能看到你的文件名列表）；想连文件名一起隐藏请选 7z（默认开启文件名加密）或 Pakt。";
/// 7z 关闭「同时加密文件名」时的固定警示。
pub const SEVENZ_NO_MHE_WARNING: &str = "已关闭「同时加密文件名」：文件内容会被加密，但别人不输入密码也能看到文件名列表。想隐藏文件名请勾选「同时加密文件名」。";

/// 统一完整性等级（UI 徽标分级）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrityLevel {
    /// Pakt（启用加密/Merkle）：密码学认证加密 + Merkle 内容哈希树。
    AeadAndMerkle,
    /// Pakt 明文（有 Merkle）：BLAKE3 哈希树完整性保护（不含机密性）。
    MerkleIntegrity,
    /// ZIP AES-256 条目：流尾 10 字节 HMAC-SHA1 认证码。
    AesStreamMac,
    /// ZIP 明文 / 7z：条目 CRC 检错码（抗意外损坏，不抗恶意伪造）。
    Crc32PerEntry,
    /// .tar.gz/.tar.xz/.tar.zst/.tar.bz2：整个压缩流尾部校验。
    OuterStreamChecksum,
    /// 裸 .tar：只有 512B 头校验和，文件内容字节无内建校验码。
    TarHeaderChecksumOnly,
}

impl IntegrityLevel {
    /// 与设计文档 §4.3 表格中的枚举名一致的稳定字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AeadAndMerkle => "AeadAndMerkle",
            Self::MerkleIntegrity => "MerkleIntegrity",
            Self::AesStreamMac => "AesStreamMac",
            Self::Crc32PerEntry => "Crc32PerEntry",
            Self::OuterStreamChecksum => "OuterStreamChecksum",
            Self::TarHeaderChecksumOnly => "TarHeaderChecksumOnly",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::AeadAndMerkle => "已认证加密 / Merkle 完整性保护",
            Self::MerkleIntegrity => "Merkle 哈希完整性保护",
            Self::AesStreamMac => "AES-256 加密保护（含流完整性校验）",
            Self::Crc32PerEntry => "条目 CRC 校验",
            Self::OuterStreamChecksum => "外层压缩流完整性校验（非逐文件认证）",
            Self::TarHeaderChecksumOnly => "仅头部校验（TAR 裸包文件数据无内建校验）",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CodecOption {
    pub id: &'static str,
    pub label: &'static str,
    pub default: bool,
    pub advanced: bool,
}

#[derive(Debug, Clone)]
pub struct FormatCapabilityMatrix {
    pub format_id: &'static str,
    pub label: &'static str,
    pub can_create: bool,
    pub can_extract: bool,
    /// 加密包是否可在无密码情况下列出目录（ZIP 恒 true；7z 由 mhe 决定，静态给 None）。
    pub can_list_without_password_when_encrypted: Option<bool>,
    pub codecs_create: Vec<CodecOption>,
    /// (min, max, default)
    pub level_range: Option<(i32, i32, i32)>,
    pub supports_password: bool,
    pub password_encryption_label: &'static str,
    pub filename_privacy_warning: Option<&'static str>,
    pub supports_encrypt_filenames: bool,
    pub supports_solid: bool,
    pub supports_fec: bool,
    pub supports_dict_auto: bool,
    pub supports_compete: bool,
    pub supported_compression_methods_read: &'static [&'static str],
    pub default_extension: &'static str,
    pub notes: &'static [&'static str],
}

fn codec(id: &'static str, label: &'static str, default: bool, advanced: bool) -> CodecOption {
    CodecOption {
        id,
        label,
        default,
        advanced,
    }
}

pub fn pakt_capability() -> FormatCapabilityMatrix {
    FormatCapabilityMatrix {
        format_id: FORMAT_PAKT,
        label: "Pakt",
        can_create: true,
        can_extract: true,
        can_list_without_password_when_encrypted: Some(true),
        codecs_create: vec![
            codec("auto", "自动（默认 PaktLZ，快速兼顾压缩率）", true, false),
            codec("paktlz", "PaktLZ（自研快速压缩）", false, false),
            codec("zstd", "Zstandard（通用压缩）", false, false),
            codec("xz", "XZ（高压缩率，耗时较长）", false, false),
            codec("store", "仅存储（不压缩，速度最快）", false, false),
        ],
        level_range: None,
        supports_password: true,
        password_encryption_label: "Pakt 认证加密（自定义归档口令）",
        filename_privacy_warning: None,
        supports_encrypt_filenames: true,
        supports_solid: false,
        supports_fec: true,
        supports_dict_auto: true,
        supports_compete: true,
        supported_compression_methods_read: &["PaktLZ", "Zstd", "XZ", "Store"],
        default_extension: ".pakt",
        notes: &[
            "Pakt 是 Opakt 的旗舰格式：自带认证加密、Merkle 完整性树与纠错保护（FEC）。",
            "先整档校验再提取，支持和签名指纹展示（指纹不等于发布者身份可信）。",
            "基于 pakt-engine 1.0.1，支持协作取消：取消前已发布的成员会保留，未完成的临时文件自动清理。",
        ],
    }
}

pub fn zip_capability() -> FormatCapabilityMatrix {
    FormatCapabilityMatrix {
        format_id: FORMAT_ZIP,
        label: "ZIP 压缩包",
        can_create: true,
        can_extract: true,
        can_list_without_password_when_encrypted: Some(true),
        codecs_create: vec![
            codec("deflate", "Deflate（推荐，通用压缩）", true, false),
            codec("store", "仅存储（不压缩，速度最快）", false, false),
        ],
        level_range: Some((1, 9, 6)),
        supports_password: true,
        password_encryption_label: "AES-256（Windows 10/11 资源管理器自带解压不支持 AES-256）",
        filename_privacy_warning: Some(ZIP_FILENAME_PRIVACY_WARNING),
        supports_encrypt_filenames: false,
        supports_solid: false,
        supports_fec: false,
        supports_dict_auto: false,
        supports_compete: false,
        supported_compression_methods_read: &["Store", "Deflate", "BZip2"],
        default_extension: ".zip",
        notes: &[
            "新建加密 ZIP 固定使用 AES-256；旧式 ZipCrypto 仅做读兼容并提示弱加密。",
            "AES-256 加密包可被 7-Zip、WinRAR、Bandizip 等主流工具打开；Windows 10/11 资源管理器自带解压不支持 AES-256。",
        ],
    }
}

fn tar_capability_for(
    format_id: &'static str,
    label: &'static str,
    default_codec: &'static str,
    default_extension: &'static str,
    level_range: Option<(i32, i32, i32)>,
    notes: &'static [&'static str],
) -> FormatCapabilityMatrix {
    FormatCapabilityMatrix {
        format_id,
        label,
        can_create: true,
        can_extract: true,
        can_list_without_password_when_encrypted: None,
        codecs_create: vec![
            codec("none", "不压缩（仅打包）", default_codec == "none", false),
            codec("gz", "gzip（Deflate，通用）", default_codec == "gz", false),
            codec(
                "xz",
                "XZ（高压缩率，耗时较长）",
                default_codec == "xz",
                false,
            ),
            codec("zst", "Zstandard（速度快）", default_codec == "zst", false),
            codec("bz2", "bzip2（兼容旧工具）", default_codec == "bz2", false),
        ],
        level_range,
        supports_password: false,
        password_encryption_label: "不支持密码加密（TAR 格式本身无加密）",
        filename_privacy_warning: None,
        supports_encrypt_filenames: false,
        supports_solid: false,
        supports_fec: false,
        supports_dict_auto: false,
        supports_compete: false,
        supported_compression_methods_read: &[],
        default_extension,
        notes,
    }
}

pub fn tar_capability(format_id: &str) -> Option<FormatCapabilityMatrix> {
    match format_id {
        FORMAT_TAR => Some(tar_capability_for(
            FORMAT_TAR,
            "TAR 归档（不压缩）",
            "none",
            ".tar",
            None,
            &[
                "TAR 只打包不加密：需要密码加密请选择 Pakt、7z 或 ZIP（AES-256）。",
                "裸 .tar 仅头部校验和：文件内容字节没有内建校验码。",
                "符号链接、硬链接、设备与命名管道条目会被跳过并在报告中提示。",
            ],
        )),
        FORMAT_TAR_GZ => Some(tar_capability_for(
            FORMAT_TAR_GZ,
            "TAR.GZ 压缩归档",
            "gz",
            ".tar.gz",
            Some((0, 9, 6)),
            &[
                "TAR 只打包不加密：需要密码加密请选择 Pakt、7z 或 ZIP（AES-256）。",
                "gzip 外层流带 CRC32 完整性校验（整条压缩流，非逐文件认证）。",
            ],
        )),
        FORMAT_TAR_XZ => Some(tar_capability_for(
            FORMAT_TAR_XZ,
            "TAR.XZ 压缩归档",
            "xz",
            ".tar.xz",
            Some((0, 9, 6)),
            &[
                "TAR 只打包不加密：需要密码加密请选择 Pakt、7z 或 ZIP（AES-256）。",
                "解压内存预算默认 512 MiB，超出上限会拒绝解压以保护设备。",
            ],
        )),
        FORMAT_TAR_ZST => Some(tar_capability_for(
            FORMAT_TAR_ZST,
            "TAR.ZST 压缩归档",
            "zst",
            ".tar.zst",
            Some((1, 3, 3)),
            &[
                "TAR 只打包不加密：需要密码加密请选择 Pakt、7z 或 ZIP（AES-256）。",
                "zstd 每帧强制校验 XXH64，单帧窗口上限 128 MiB。",
            ],
        )),
        FORMAT_TAR_BZ2 => Some(tar_capability_for(
            FORMAT_TAR_BZ2,
            "TAR.BZ2 压缩归档",
            "bz2",
            ".tar.bz2",
            Some((1, 9, 6)),
            &[
                "TAR 只打包不加密：需要密码加密请选择 Pakt、7z 或 ZIP（AES-256）。",
                "支持多成员 bzip2 流，止于首个 TAR 结束块并强制校验外层全部字节。",
            ],
        )),
        _ => None,
    }
}

pub fn sevenz_capability() -> FormatCapabilityMatrix {
    FormatCapabilityMatrix {
        format_id: FORMAT_SEVENZ,
        label: "7z 压缩包",
        can_create: true,
        can_extract: true,
        can_list_without_password_when_encrypted: None,
        codecs_create: vec![
            codec("lzma2", "LZMA2（推荐，高压缩率）", true, false),
            codec("copy", "仅存储（不压缩，速度最快）", false, false),
            codec("lzma", "LZMA（高级兼容选项）", false, true),
            codec("bzip2", "BZip2（高级兼容选项）", false, true),
            codec("deflate", "Deflate（高级兼容选项）", false, true),
        ],
        level_range: Some((1, 7, 1)),
        supports_password: true,
        password_encryption_label: "AES-256（可选同时加密文件名）",
        filename_privacy_warning: Some(SEVENZ_NO_MHE_WARNING),
        supports_encrypt_filenames: true,
        supports_solid: true,
        supports_fec: false,
        supports_dict_auto: true,
        supports_compete: false,
        supported_compression_methods_read: &[
            "LZMA2",
            "LZMA",
            "BZip2",
            "Deflate",
            "Copy",
            "PPMd（解压较慢）",
            "BCJ",
            "Delta",
        ],
        default_extension: ".7z",
        notes: &[
            "7z 可同时加密文件名（默认开启），无密码时看不到文件名列表。",
            "新建默认标准快速压缩（L1）；L5–L7 为高压缩率慢速档（约 3 MiB/s 量级/线程）。",
            "PPMd 条目仅支持读取，解压较慢（约为官方工具耗时的 21 倍）；不支持新建 PPMd。",
        ],
    }
}

/// RAR 只读能力：仅浏览、校验与提取，不支持新建或修改（不提供 codecs_create）。
pub fn rar_capability() -> FormatCapabilityMatrix {
    FormatCapabilityMatrix {
        format_id: FORMAT_RAR,
        label: "RAR 压缩包（只读）",
        can_create: false,
        can_extract: true,
        can_list_without_password_when_encrypted: None,
        codecs_create: Vec::new(),
        level_range: None,
        supports_password: true,
        password_encryption_label: "仅支持读取/提取已加密 RAR（RAR4 AES-128 / RAR5 AES-256），不支持新建加密 RAR",
        filename_privacy_warning: None,
        supports_encrypt_filenames: false,
        supports_solid: true,
        supports_fec: false,
        supports_dict_auto: false,
        supports_compete: false,
        supported_compression_methods_read: &["Store", "RAR4", "RAR5", "PPMd"],
        default_extension: ".rar",
        notes: &[
            "RAR 仅支持只读浏览、校验与提取（基于纯 Rust unrar-rs），不支持新建或修改 RAR 压缩包。",
            "支持 RAR4（1.5/2.0/2.9）与 RAR5、固实归档、加密内容与加密文件头；多卷分卷 RAR 暂不支持。",
            "符号链接、硬链接条目会跳过并在报告中提示；单个文件按 CRC32 / BLAKE2sp 校验。",
        ],
    }
}

/// 全格式能力矩阵（顺序与 [`FORMAT_IDS`] 一致）。
pub fn all_capabilities() -> Vec<FormatCapabilityMatrix> {
    let mut out = vec![pakt_capability(), zip_capability()];
    for id in [
        FORMAT_TAR,
        FORMAT_TAR_GZ,
        FORMAT_TAR_XZ,
        FORMAT_TAR_ZST,
        FORMAT_TAR_BZ2,
    ] {
        if let Some(cap) = tar_capability(id) {
            out.push(cap);
        }
    }
    out.push(sevenz_capability());
    out.push(rar_capability());
    out
}

pub fn capability_for(format_id: &str) -> Option<FormatCapabilityMatrix> {
    match format_id {
        FORMAT_PAKT => Some(pakt_capability()),
        FORMAT_ZIP => Some(zip_capability()),
        FORMAT_SEVENZ => Some(sevenz_capability()),
        FORMAT_RAR => Some(rar_capability()),
        other => tar_capability(other),
    }
}

/// 是否支持通过 Opakt 新建该格式（RAR 为只读，不支持新建）。
pub fn is_writable_format(format_id: &str) -> bool {
    format_id != FORMAT_RAR
}

/// 是否为 TAR 家族格式 ID。
pub fn is_tar_family(format_id: &str) -> bool {
    matches!(
        format_id,
        FORMAT_TAR | FORMAT_TAR_GZ | FORMAT_TAR_XZ | FORMAT_TAR_ZST | FORMAT_TAR_BZ2
    )
}

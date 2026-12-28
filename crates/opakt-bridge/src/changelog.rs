//! Version and release-notes module (online GitHub sync + multi-tier offline fallback).
//!
//! Design invariants:
//! - Archive processing never touches the network. This module only reaches GitHub
//!   when the caller explicitly invokes [`ChangelogService::sync_online`]; local reads
//!   (`local_snapshot`) never perform network I/O.
//! - Online sync tries the GitHub REST API first and automatically falls back to the
//!   public `releases.atom` feed when the shared-IP anonymous API quota is exhausted
//!   (HTTP 403/429) or the API is unreachable. Atom HTML is converted to restricted
//!   Markdown text in Rust; the UI never receives raw HTML from this module.
//! - Online results are cached on disk with atomic replacement. Any sync failure
//!   leaves an existing good cache untouched and falls back to
//!   cache (when newer than bundled) or the compile-time bundled `CHANGELOG.md`.

use crate::BridgeError;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CHANGELOG_API_VERSION: &str = "changelog-v1";
pub const RELEASES_API_URL: &str =
    "https://api.github.com/repos/ashes68/opakt/releases?per_page=30";
pub const RELEASES_ATOM_URL: &str = "https://github.com/ashes68/opakt/releases.atom";
pub const RELEASES_PAGE_URL: &str = "https://github.com/ashes68/opakt/releases";
pub const MAX_HTTP_BODY_BYTES: usize = 4 * 1024 * 1024;

const CACHE_SCHEMA_VERSION: u32 = 1;
const CACHE_FILE_NAME: &str = "changelog-cache-v1.json";
const CACHE_TMP_FILE_NAME: &str = "changelog-cache-v1.json.tmp";
const MAX_CACHE_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_RELEASES_RETURNED: usize = 50;
const MAX_SINGLE_BODY_BYTES: usize = 256 * 1024;
const MAX_TAG_LEN: usize = 128;
const BEGIN_MARK: &str = "<!-- opakt-releases:begin -->";
const END_MARK: &str = "<!-- opakt-releases:end -->";

// ---------------------------------------------------------------------------
// Wire DTOs and transport abstraction
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FetchKind {
    GithubApi,
    AtomFeed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchRequest {
    pub kind: FetchKind,
}

#[derive(Debug, Clone)]
pub struct FetchResponse {
    pub status_code: u32,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchFailureKind {
    OfflineOrDns,
    Timeout,
    Tls,
    RateLimited,
    HttpStatus,
    BodyTooLarge,
    InvalidResponse,
    UnsupportedPlatform,
    Transport,
}

#[derive(Debug, Clone)]
pub struct FetchError {
    pub kind: FetchFailureKind,
    pub status_code: Option<u32>,
    pub detail: String,
}

impl FetchError {
    pub fn new(kind: FetchFailureKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            status_code: None,
            detail: detail.into(),
        }
    }

    pub fn with_status(kind: FetchFailureKind, status: u32, detail: impl Into<String>) -> Self {
        Self {
            kind,
            status_code: Some(status),
            detail: detail.into(),
        }
    }
}

/// Blocking HTTPS GET of a fixed GitHub endpoint. Callers must invoke on a
/// blocking worker (`spawn_blocking`), never on the UI/main thread.
pub trait ChangelogFetcher: Send + Sync {
    fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, FetchError>;

    /// Optional transport-level origin label for the most recent successful
    /// response (e.g. `"api-mirror"` when a desktop mirror fallback served the
    /// request). Default returns `None`, keeping official `"api"`/`"atom"`.
    fn last_channel_label(&self) -> Option<String> {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangelogSource {
    Bundled,
    Cache,
    Github,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum NoticeKind {
    #[default]
    Info,
    Warn,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseNoteDto {
    pub version: String,
    pub tag: String,
    pub name: String,
    pub published_at: String,
    pub published_date: String,
    pub prerelease: bool,
    pub html_url: String,
    pub body_markdown: String,
    pub is_current: bool,
    pub is_newer: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChangelogSnapshotDto {
    pub api_version: String,
    pub current_version: String,
    pub source: ChangelogSource,
    pub channel: String,
    pub fetched_at_unix_ms: Option<i64>,
    pub bundled_latest_version: Option<String>,
    pub bundled_has_current: bool,
    pub has_cache: bool,
    pub releases: Vec<ReleaseNoteDto>,
    pub update_available: bool,
    pub latest_version: Option<String>,
    pub notice: Option<String>,
    pub notice_kind: NoticeKind,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheFileDto {
    schema_version: u32,
    fetched_at_unix_ms: i64,
    channel: String,
    releases: Vec<ReleaseNoteDto>,
}

// ---------------------------------------------------------------------------
// Helpers: time, locking, URLs
// ---------------------------------------------------------------------------

fn unix_ms_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

fn lock_unpoisoned(m: &Mutex<()>) -> MutexGuard<'_, ()> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn is_valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= MAX_TAG_LEN
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
}

fn make_release_html_url(tag: &str) -> Option<String> {
    if !is_valid_tag(tag) {
        return None;
    }
    Some(format!("{RELEASES_PAGE_URL}/tag/{tag}"))
}

fn normalize_version_key(raw: &str) -> Option<Version> {
    Version::parse(raw.trim().trim_start_matches(['v', 'V'])).ok()
}

fn clean_body(mut body: String) -> String {
    body = body.replace("\r\n", "\n").replace('\0', "");
    let trimmed = body.trim();
    if trimmed.len() <= MAX_SINGLE_BODY_BYTES {
        return trimmed.to_string();
    }
    // Truncate on a valid UTF-8 char boundary, then mark the omission clearly.
    let mut end = MAX_SINGLE_BODY_BYTES;
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    body = format!(
        "{}\n\n> （该版本说明过长，已截断显示；完整内容请查看 GitHub Releases 原页。）",
        &trimmed[..end]
    );
    body
}

fn parse_semver_releases_ordered(items: Vec<ReleaseNoteDto>) -> Vec<ReleaseNoteDto> {
    let mut keyed: Vec<(Option<Version>, ReleaseNoteDto)> = items
        .into_iter()
        .map(|mut item| {
            let ver = normalize_version_key(&item.version);
            if let Some(v) = &ver {
                item.version = v.to_string();
            }
            (ver, item)
        })
        .collect();
    keyed.sort_by(|(va, a), (vb, b)| {
        vb.cmp(va)
            .then_with(|| b.published_at.cmp(&a.published_at))
            .then_with(|| b.published_date.cmp(&a.published_date))
            .then_with(|| a.tag.cmp(&b.tag))
    });
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for (_, item) in keyed {
        if seen.iter().any(|v| v == &item.version) {
            continue;
        }
        if out.len() >= MAX_RELEASES_RETURNED {
            break;
        }
        seen.push(item.version.clone());
        out.push(item);
    }
    out
}

fn annotate_releases(
    mut releases: Vec<ReleaseNoteDto>,
    current_version: &str,
    current_semver: Option<&Version>,
) -> Vec<ReleaseNoteDto> {
    for r in &mut releases {
        r.is_current =
            if let (Some(cv), Some(rv)) = (current_semver, normalize_version_key(&r.version)) {
                cv == &rv
            } else {
                r.version == current_version || r.tag == format!("v{current_version}")
            };
        r.is_newer = match (current_semver, normalize_version_key(&r.version)) {
            (Some(cv), Some(rv)) => &rv > cv,
            _ => false,
        };
    }
    releases
}

// ---------------------------------------------------------------------------
// Strict external https:// URL validation (defense-in-depth before ShellExecuteW)
// ---------------------------------------------------------------------------

fn invalid_url_error(message: &str) -> BridgeError {
    BridgeError {
        code: "INVALID_EXTERNAL_URL".to_string(),
        pakt_code: None,
        pakt_name: None,
        message: message.to_string(),
        conflict_rel_paths: Vec::new(),
    }
}

/// Accepts only plain public `https://<domain>[/<ascii>]` URLs:
/// no userinfo, no custom port, no non-ASCII/control/shell chars, and the host
/// must be a dotted domain whose TLD is alphabetic (so `localhost` and bare IP
/// literals are rejected). Caller passes the result directly to the OS browser.
pub fn validate_external_https_url(url: &str) -> Result<String, BridgeError> {
    if url.is_empty() || url != url.trim() || url.len() > 2048 {
        return Err(invalid_url_error(
            "外部链接为空、包含首尾空白或超过长度限制。",
        ));
    }
    if !url.starts_with("https://") {
        return Err(invalid_url_error(
            "出于安全考虑，仅允许打开 https:// 链接。",
        ));
    }
    for ch in url.chars() {
        if ch.is_control()
            || ch.is_whitespace()
            || !ch.is_ascii()
            || matches!(
                ch,
                '"' | '\'' | '<' | '>' | '`' | '\\' | '|' | '^' | '{' | '}' | '@'
            )
        {
            return Err(invalid_url_error("链接包含不允许的字符。"));
        }
    }
    let rest = &url["https://".len()..];
    if rest.contains("..") {
        return Err(invalid_url_error("链接包含不规范的路径段。"));
    }
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..auth_end];
    if host.is_empty() || host.len() > 253 || host.contains(':') {
        return Err(invalid_url_error("链接域名无效。"));
    }
    if host.starts_with('.')
        || host.ends_with('.')
        || host.starts_with('-')
        || host.ends_with('-')
        || host.contains("..")
    {
        return Err(invalid_url_error("链接域名格式无效。"));
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err(invalid_url_error("链接域名包含非法字符。"));
    }
    if host
        .split('.')
        .any(|label| label.is_empty() || label.starts_with('-') || label.ends_with('-'))
    {
        return Err(invalid_url_error("链接域名标签格式无效。"));
    }
    let Some(dot_pos) = host.rfind('.') else {
        return Err(invalid_url_error(
            "链接域名必须包含有效后缀（不支持 localhost）。",
        ));
    };
    let tld = &host[dot_pos + 1..];
    if tld.len() < 2 || !tld.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Err(invalid_url_error(
            "不允许打开 localhost 或 IP 地址形式的链接。",
        ));
    }
    Ok(url.to_string())
}

// ---------------------------------------------------------------------------
// Bundled CHANGELOG.md parsing
// ---------------------------------------------------------------------------

fn parse_heading_section_line(line: &str) -> Option<(String, String)> {
    // Accepts "## [0.1.0-preview.2] · 2026-12-25" or "## [v0.1.0] - 2026-12-25" or "## [0.1.0]".
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix("## [")?;
    let close = rest.find(']')?;
    let raw_ver = rest[..close].trim();
    if raw_ver.eq_ignore_ascii_case("unreleased") {
        return None;
    }
    normalize_version_key(raw_ver)?;
    let after = rest[close + 1..].trim();
    let mut date = String::new();
    if !after.is_empty() {
        let candidate = after.trim_start_matches(['·', '-', '–', '—']).trim();
        let b = candidate.as_bytes();
        if b.len() >= 10
            && b[4] == b'-'
            && b[7] == b'-'
            && b[..4].iter().all(|c| c.is_ascii_digit())
            && b[5..7].iter().all(|c| c.is_ascii_digit())
            && b[8..10].iter().all(|c| c.is_ascii_digit())
        {
            // Safe to slice at byte 10: all bytes 0..10 are verified single-byte ASCII.
            date = candidate[..10].to_string();
        }
    }
    let tag = if raw_ver.starts_with('v') || raw_ver.starts_with('V') {
        format!("v{}", &raw_ver[1..])
    } else {
        format!("v{raw_ver}")
    };
    Some((tag, date))
}

fn unquote_meta_value(raw: &str) -> String {
    raw.trim().trim_matches('`').trim().to_string()
}

fn parse_bundled_markdown(
    markdown: &str,
    current_version: &str,
    current_semver: Option<&Version>,
) -> Vec<ReleaseNoteDto> {
    let text = markdown.replace("\r\n", "\n");
    let body = match (text.find(BEGIN_MARK), text.find(END_MARK)) {
        (Some(s), Some(e)) if e > s => &text[s + BEGIN_MARK.len()..e],
        _ => text.as_str(),
    };

    struct Section {
        tag: String,
        date: String,
        prerelease_meta: Option<bool>,
        body_lines: Vec<String>,
        header_zone: bool,
    }

    let mut sections: Vec<Section> = Vec::new();
    let mut current: Option<Section> = None;

    for line in body.lines() {
        if let Some((tag, date)) = parse_heading_section_line(line) {
            if let Some(prev) = current.take() {
                sections.push(prev);
            }
            current = Some(Section {
                tag,
                date,
                prerelease_meta: None,
                body_lines: Vec::new(),
                header_zone: true,
            });
            continue;
        }
        let Some(sec) = current.as_mut() else {
            continue;
        };
        let trimmed = line.trim();
        if sec.header_zone {
            if trimmed.is_empty() {
                continue;
            }
            if let Some(val) = trimmed.strip_prefix("- tag:") {
                let candidate = unquote_meta_value(val);
                if is_valid_tag(&candidate) {
                    sec.tag = candidate;
                    continue;
                }
            }
            if let Some(val) = trimmed.strip_prefix("- prerelease:") {
                match unquote_meta_value(val).as_str() {
                    "true" => sec.prerelease_meta = Some(true),
                    "false" => sec.prerelease_meta = Some(false),
                    _ => {}
                }
                continue;
            }
        }
        sec.header_zone = false;
        sec.body_lines.push(line.to_string());
    }
    if let Some(prev) = current.take() {
        sections.push(prev);
    }

    let mut items: Vec<ReleaseNoteDto> = Vec::new();
    for sec in sections {
        let Some(html_url) = make_release_html_url(&sec.tag) else {
            continue;
        };
        let Some(ver) = normalize_version_key(&sec.tag) else {
            continue;
        };
        let version_str = ver.to_string();
        let prerelease = sec.prerelease_meta.unwrap_or(!ver.pre.is_empty());
        let body_markdown = clean_body(sec.body_lines.join("\n"));
        items.push(ReleaseNoteDto {
            version: version_str,
            tag: sec.tag,
            name: String::new(),
            published_at: String::new(),
            published_date: sec.date,
            prerelease,
            html_url,
            body_markdown: if body_markdown.is_empty() {
                "（此版本暂无详细说明，可点击「查看原页」前往 GitHub Releases 查看。）".to_string()
            } else {
                body_markdown
            },
            is_current: false,
            is_newer: false,
        });
    }
    annotate_releases(
        parse_semver_releases_ordered(items),
        current_version,
        current_semver,
    )
}

// ---------------------------------------------------------------------------
// GitHub REST JSON & Atom XML parsing (Atom HTML -> restricted Markdown)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct GhReleaseRaw {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
}

fn build_note_from_parts(
    tag: &str,
    name: Option<String>,
    body: String,
    prerelease: bool,
    published_at: String,
) -> Option<ReleaseNoteDto> {
    if !is_valid_tag(tag) {
        return None;
    }
    let ver = normalize_version_key(tag)?;
    let html_url = make_release_html_url(tag)?;
    let published_date = if published_at.len() >= 10 {
        published_at[..10].to_string()
    } else {
        String::new()
    };
    Some(ReleaseNoteDto {
        version: ver.to_string(),
        tag: tag.to_string(),
        name: name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| tag.to_string()),
        published_at,
        published_date,
        prerelease,
        html_url,
        body_markdown: clean_body(body),
        is_current: false,
        is_newer: false,
    })
}

pub fn parse_github_api_json(text: &str) -> Result<Vec<ReleaseNoteDto>, FetchError> {
    let raw: Vec<GhReleaseRaw> = serde_json::from_str(text).map_err(|e| {
        FetchError::new(
            FetchFailureKind::InvalidResponse,
            format!("GitHub API 响应 JSON 解析失败：{e}"),
        )
    })?;
    let items: Vec<ReleaseNoteDto> = raw
        .into_iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            build_note_from_parts(
                r.tag_name.trim(),
                r.name,
                r.body.unwrap_or_default(),
                r.prerelease,
                r.published_at.unwrap_or_default(),
            )
        })
        .collect();
    Ok(parse_semver_releases_ordered(items))
}

pub fn decode_xml_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find('&') {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + 1..];
        let Some(semi) = after.find(';') else {
            out.push('&');
            rest = after;
            continue;
        };
        // Only allow short entity names to avoid swallowing huge text spans.
        if semi > 12 {
            out.push('&');
            rest = after;
            continue;
        }
        let entity = &after[..semi];
        let decoded: Option<char> = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            _ => {
                if let Some(hex) = entity
                    .strip_prefix("#x")
                    .or_else(|| entity.strip_prefix("#X"))
                {
                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                } else if let Some(dec) = entity.strip_prefix('#') {
                    dec.parse::<u32>().ok().and_then(char::from_u32)
                } else {
                    None
                }
            }
        };
        match decoded {
            Some(c) if c != '\0' => {
                out.push(c);
                rest = &after[semi + 1..];
            }
            _ => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn unwrap_xml_text(raw: &str) -> String {
    let t = raw.trim();
    if let Some(inner) = t
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
    {
        inner.to_string()
    } else {
        decode_xml_entities(t)
    }
}

fn extract_xml_tag<'a>(block: &'a str, tag: &str) -> Option<&'a str> {
    let mut search_from = 0;
    while let Some(rel) = block[search_from..].find('<') {
        let lt = search_from + rel;
        let candidate = &block[lt..];
        if candidate.starts_with(&format!("</{tag}")) || candidate.starts_with("<![") {
            search_from = lt + 2;
            continue;
        }
        if let Some(after_lt) = candidate.strip_prefix('<') {
            if let Some(after_name) = after_lt.strip_prefix(tag) {
                let next_ch = after_name.chars().next();
                if next_ch == Some('>') || next_ch.map(|c| c.is_ascii_whitespace()).unwrap_or(false)
                {
                    let gt_rel = after_name.find('>')?;
                    let gt = lt + 1 + tag.len() + gt_rel;
                    if block[..gt].trim_end().ends_with('/') {
                        return Some("");
                    }
                    let close = format!("</{tag}>");
                    let end_rel = block[gt + 1..].find(&close)?;
                    return Some(&block[gt + 1..gt + 1 + end_rel]);
                }
            }
        }
        search_from = lt + 1;
    }
    None
}

// Simple arena-indexed HTML tree so untrusted tag nesting never touches &mut self borrows.
struct HNode {
    tag: String,
    href: Option<String>,
    children: Vec<usize>,
}

const HTML_VOID_TAGS: &[&str] = &[
    "br", "hr", "img", "meta", "link", "input", "wbr", "area", "base", "col", "embed", "source",
    "track", "param",
];
const HTML_DROP_SUBTREE_TAGS: &[&str] = &[
    "script", "style", "iframe", "object", "embed", "svg", "math", "noscript", "template", "form",
    "button", "input", "textarea", "select", "audio", "video", "canvas",
];

fn find_html_tag_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote: u8 = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'>' {
            return Some(i);
        }
    }
    None
}

fn extract_href(attr_text: &str) -> Option<String> {
    let bytes = attr_text.as_bytes();
    let lower = attr_text.to_ascii_lowercase();
    let mut pos = 0;
    while pos < bytes.len() {
        // Find next attribute name boundary.
        while pos < bytes.len() && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b'/') {
            pos += 1;
        }
        let name_start = pos;
        while pos < bytes.len()
            && (bytes[pos].is_ascii_alphanumeric() || matches!(bytes[pos], b'-' | b':'))
        {
            pos += 1;
        }
        if pos == name_start {
            pos += 1;
            continue;
        }
        let name = &lower[name_start..pos];
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos < bytes.len() && bytes[pos] == b'=' {
            pos += 1;
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos >= bytes.len() {
                break;
            }
            let value = if bytes[pos] == b'"' || bytes[pos] == b'\'' {
                let q = bytes[pos];
                pos += 1;
                let start = pos;
                while pos < bytes.len() && bytes[pos] != q {
                    pos += 1;
                }
                let v = &attr_text[start..pos.min(bytes.len())];
                pos = (pos + 1).min(bytes.len());
                v.to_string()
            } else {
                let start = pos;
                while pos < bytes.len() && !bytes[pos].is_ascii_whitespace() && bytes[pos] != b'>' {
                    pos += 1;
                }
                attr_text[start..pos].to_string()
            };
            if name == "href" {
                return Some(decode_xml_entities(&value));
            }
        } else if name == "href" {
            return Some(String::new());
        }
    }
    None
}

fn parse_html_arena(html: &str) -> (Vec<HNode>, usize) {
    let mut nodes = vec![HNode {
        tag: "#root".to_string(),
        href: None,
        children: Vec::new(),
    }];
    let mut stack: Vec<usize> = vec![0];
    let mut pos = 0;
    let bytes = html.as_bytes();

    while pos < bytes.len() {
        let rest = &html[pos..];
        let Some(lt_rel) = rest.find('<') else {
            let text = decode_xml_entities(rest);
            if !text.trim().is_empty() {
                let idx = nodes.len();
                nodes.push(HNode {
                    tag: "#text".to_string(),
                    href: Some(text),
                    children: Vec::new(),
                });
                nodes[*stack.last().unwrap_or(&0)].children.push(idx);
            }
            break;
        };
        let lt = pos + lt_rel;
        if lt > pos {
            let raw_text = &html[pos..lt];
            if !raw_text.trim().is_empty() {
                let text = decode_xml_entities(raw_text);
                let idx = nodes.len();
                nodes.push(HNode {
                    tag: "#text".to_string(),
                    href: Some(text),
                    children: Vec::new(),
                });
                nodes[*stack.last().unwrap_or(&0)].children.push(idx);
            }
        }
        let after_lt = &html[lt + 1..];
        if after_lt.starts_with("!--") {
            if let Some(end) = after_lt.find("-->") {
                pos = lt + 1 + end + 3;
                continue;
            }
            break;
        }
        if after_lt.starts_with('!') || after_lt.starts_with('?') {
            if let Some(end) = after_lt.find('>') {
                pos = lt + 1 + end + 1;
                continue;
            }
            break;
        }
        let is_close = after_lt.starts_with('/');
        let name_slice = if is_close { &after_lt[1..] } else { after_lt };
        let name_len = name_slice
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b':')
            .count();
        if name_len == 0 {
            // Lone '<' is ordinary text.
            let idx = nodes.len();
            nodes.push(HNode {
                tag: "#text".to_string(),
                href: Some("<".to_string()),
                children: Vec::new(),
            });
            nodes[*stack.last().unwrap_or(&0)].children.push(idx);
            pos = lt + 1;
            continue;
        }
        let tag = name_slice[..name_len].to_ascii_lowercase();
        let Some(gt_rel) = find_html_tag_end(&html[lt + 1..]) else {
            break;
        };
        let tag_end = lt + 1 + gt_rel;
        let inner = &html[lt + 1..tag_end];
        pos = tag_end + 1;

        if is_close {
            let mut found = None;
            for i in (1..stack.len()).rev() {
                if nodes[stack[i]].tag == tag {
                    found = Some(i);
                    break;
                }
            }
            if let Some(i) = found {
                stack.truncate(i);
            }
            continue;
        }

        let self_closing =
            inner.trim_end().ends_with('/') || HTML_VOID_TAGS.contains(&tag.as_str());
        let href = if tag == "a" {
            extract_href(inner)
        } else {
            None
        };
        let parent_idx = *stack.last().unwrap_or(&0);
        let idx = nodes.len();
        nodes.push(HNode {
            tag: tag.clone(),
            href,
            children: Vec::new(),
        });
        nodes[parent_idx].children.push(idx);
        if !self_closing && stack.len() < 64 {
            stack.push(idx);
        }
    }
    (nodes, 0)
}

fn escape_md_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | '*' | '_' | '`') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_table_rows(nodes: &[HNode], idx: usize, out: &mut Vec<usize>) {
    for &c in &nodes[idx].children {
        let tag = nodes[c].tag.as_str();
        if tag == "tr" {
            out.push(c);
        } else if matches!(tag, "thead" | "tbody" | "tfoot") {
            find_table_rows(nodes, c, out);
        }
    }
}

fn render_inline_md(nodes: &[HNode], idx: usize, depth: usize) -> String {
    if depth > 128 {
        return String::new();
    }
    let node = &nodes[idx];
    if node.tag == "#text" {
        return escape_md_text(node.href.as_deref().unwrap_or(""));
    }
    if HTML_DROP_SUBTREE_TAGS.contains(&node.tag.as_str()) {
        return String::new();
    }
    match node.tag.as_str() {
        "br" => return " ".to_string(),
        "strong" | "b" => {
            let inner = collapse_ws(
                &node
                    .children
                    .iter()
                    .map(|&c| render_inline_md(nodes, c, depth + 1))
                    .collect::<Vec<_>>()
                    .join(""),
            );
            return if inner.is_empty() {
                inner
            } else {
                format!("**{inner}**")
            };
        }
        "em" | "i" => {
            let inner = collapse_ws(
                &node
                    .children
                    .iter()
                    .map(|&c| render_inline_md(nodes, c, depth + 1))
                    .collect::<Vec<_>>()
                    .join(""),
            );
            return if inner.is_empty() {
                inner
            } else {
                format!("*{inner}*")
            };
        }
        "code" => {
            let raw: String = node
                .children
                .iter()
                .filter(|&&c| nodes[c].tag == "#text")
                .map(|&c| nodes[c].href.as_deref().unwrap_or(""))
                .collect();
            let raw_clean = raw.replace(['\r', '\n'], " ");
            return if raw_clean.contains('`') {
                format!("`` {raw_clean} ``")
            } else {
                format!("`{raw_clean}`")
            };
        }
        "a" => {
            let inner = collapse_ws(
                &node
                    .children
                    .iter()
                    .map(|&c| render_inline_md(nodes, c, depth + 1))
                    .collect::<Vec<_>>()
                    .join(""),
            );
            let href = node.href.as_deref().unwrap_or("");
            // Only https links without spaces/quotes survive; anything else degrades to text.
            if !inner.is_empty()
                && href.starts_with("https://")
                && !href
                    .chars()
                    .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`'))
            {
                return format!("[{inner}]({href})");
            }
            return inner;
        }
        _ => {}
    }
    let mut out = String::new();
    for &c in &node.children {
        out.push_str(&render_inline_md(nodes, c, depth + 1));
    }
    out
}

fn render_block_children_md(nodes: &[HNode], idx: usize, depth: usize) -> String {
    if depth > 128 {
        return String::new();
    }
    const BLOCK_TAGS: &[&str] = &[
        "p",
        "div",
        "section",
        "article",
        "ul",
        "ol",
        "table",
        "pre",
        "blockquote",
        "hr",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
    ];
    let mut parts: Vec<String> = Vec::new();
    let mut inline_buf: Vec<String> = Vec::new();
    let flush_inline = |buf: &mut Vec<String>, parts: &mut Vec<String>| {
        let joined = collapse_ws(&buf.join(""));
        if !joined.is_empty() {
            parts.push(joined);
        }
        buf.clear();
    };
    for &c in &nodes[idx].children {
        let tag = nodes[c].tag.as_str();
        if tag == "#text" {
            let t = nodes[c].href.as_deref().unwrap_or("");
            if !t.trim().is_empty() {
                inline_buf.push(render_inline_md(nodes, c, depth + 1));
            }
        } else if BLOCK_TAGS.contains(&tag) || HTML_DROP_SUBTREE_TAGS.contains(&tag) {
            flush_inline(&mut inline_buf, &mut parts);
            let b = render_block_md(nodes, c, depth + 1);
            if !b.is_empty() {
                parts.push(b);
            }
        } else {
            inline_buf.push(render_inline_md(nodes, c, depth + 1));
        }
    }
    flush_inline(&mut inline_buf, &mut parts);
    parts.join("\n\n")
}

fn render_block_md(nodes: &[HNode], idx: usize, depth: usize) -> String {
    if depth > 128 {
        return String::new();
    }
    let node = &nodes[idx];
    if HTML_DROP_SUBTREE_TAGS.contains(&node.tag.as_str()) {
        return String::new();
    }
    match node.tag.as_str() {
        "h1" | "h2" | "h3" => {
            let t = collapse_ws(&render_inline_md_children(nodes, idx, depth + 1));
            if t.is_empty() {
                String::new()
            } else {
                format!("### {t}")
            }
        }
        "h4" | "h5" | "h6" => {
            let t = collapse_ws(&render_inline_md_children(nodes, idx, depth + 1));
            if t.is_empty() {
                String::new()
            } else {
                format!("#### {t}")
            }
        }
        "hr" => "---".to_string(),
        "pre" => {
            let raw: String = collect_text(nodes, idx)
                .replace("\r\n", "\n")
                .trim_matches('\n')
                .to_string();
            if raw.is_empty() {
                String::new()
            } else {
                format!("```\n{raw}\n```")
            }
        }
        "blockquote" => {
            let body = render_block_children_md(nodes, idx, depth + 1);
            body.lines()
                .map(|l| format!("> {l}"))
                .collect::<Vec<_>>()
                .join("\n")
        }
        "ul" | "ol" => {
            let ordered = node.tag == "ol";
            let mut lines = Vec::new();
            let mut num = 0usize;
            for &c in &node.children {
                if nodes[c].tag != "li" {
                    continue;
                }
                num += 1;
                let body = render_block_children_md(nodes, c, depth + 1)
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                let prefix = if ordered {
                    format!("{num}. ")
                } else {
                    "- ".to_string()
                };
                lines.push(format!("{prefix}{body}"));
            }
            lines.join("\n")
        }
        "table" => {
            let mut rows_idx = Vec::new();
            find_table_rows(nodes, idx, &mut rows_idx);
            let mut row_cells: Vec<Vec<String>> = Vec::new();
            for r in rows_idx {
                let mut cells = Vec::new();
                for &c in &nodes[r].children {
                    if nodes[c].tag == "th" || nodes[c].tag == "td" {
                        let text = render_inline_md_children(nodes, c, depth + 1)
                            .replace('|', "\\|")
                            .replace(['\r', '\n'], " ")
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ");
                        cells.push(text);
                    }
                }
                if !cells.is_empty() {
                    row_cells.push(cells);
                }
            }
            if row_cells.is_empty() {
                return String::new();
            }
            let cols = row_cells[0].len();
            let mut lines = vec![format!("| {} |", row_cells[0].join(" | "))];
            lines.push(format!("| {} |", vec!["---"; cols].join(" | ")));
            for r in row_cells.iter().skip(1) {
                let mut padded = r.clone();
                while padded.len() < cols {
                    padded.push(String::new());
                }
                lines.push(format!("| {} |", padded[..cols].join(" | ")));
            }
            lines.join("\n")
        }
        "p" => collapse_ws(&render_inline_md_children(nodes, idx, depth + 1)),
        _ => render_block_children_md(nodes, idx, depth + 1),
    }
}

fn render_inline_md_children(nodes: &[HNode], idx: usize, depth: usize) -> String {
    let mut out = String::new();
    for &c in &nodes[idx].children {
        out.push_str(&render_inline_md(nodes, c, depth + 1));
    }
    out
}

fn collect_text(nodes: &[HNode], idx: usize) -> String {
    let node = &nodes[idx];
    if node.tag == "#text" {
        return node.href.clone().unwrap_or_default();
    }
    let mut out = String::new();
    for &c in &node.children {
        out.push_str(&collect_text(nodes, c));
    }
    out
}

pub fn atom_html_to_markdown(html: &str) -> String {
    let (nodes, root) = parse_html_arena(html);
    render_block_children_md(&nodes, root, 0).trim().to_string()
}

pub fn parse_atom_releases(xml: &str) -> Result<Vec<ReleaseNoteDto>, FetchError> {
    if xml.to_ascii_lowercase().contains("<!doctype")
        || xml.to_ascii_lowercase().contains("<!entity")
    {
        return Err(FetchError::new(
            FetchFailureKind::InvalidResponse,
            "Atom 响应包含不允许的 DTD 声明",
        ));
    }
    if !xml.contains("<feed") {
        return Err(FetchError::new(
            FetchFailureKind::InvalidResponse,
            "Atom 响应缺少 <feed> 根元素",
        ));
    }
    let mut items: Vec<ReleaseNoteDto> = Vec::new();
    let mut rest = xml;
    let mut scanned = 0;
    while let Some(start) = rest.find("<entry>") {
        let after = &rest[start + "<entry>".len()..];
        let Some(end) = after.find("</entry>") else {
            break;
        };
        let block = &after[..end];
        rest = &after[end + "</entry>".len()..];
        scanned += 1;
        if scanned > 200 {
            break;
        }
        let id = extract_xml_tag(block, "id")
            .map(unwrap_xml_text)
            .unwrap_or_default();
        let tag = id.rsplit('/').next().unwrap_or("").trim().to_string();
        let title = extract_xml_tag(block, "title").map(unwrap_xml_text);
        let updated = extract_xml_tag(block, "updated")
            .map(unwrap_xml_text)
            .unwrap_or_default();
        let html_content = extract_xml_tag(block, "content")
            .map(unwrap_xml_text)
            .unwrap_or_default();
        let body_md = atom_html_to_markdown(&html_content);
        let prerelease = normalize_version_key(&tag)
            .map(|v| !v.pre.is_empty())
            .unwrap_or(true);
        if let Some(note) = build_note_from_parts(&tag, title, body_md, prerelease, updated) {
            items.push(note);
        }
    }
    Ok(parse_semver_releases_ordered(items))
}

fn describe_fetch_error(err: &FetchError) -> String {
    match err.kind {
        FetchFailureKind::OfflineOrDns => "当前网络不可用或无法解析 GitHub 域名".to_string(),
        FetchFailureKind::Timeout => "连接 GitHub 超时".to_string(),
        FetchFailureKind::Tls => {
            "HTTPS 安全证书校验未通过（请检查系统时间或网络代理设置）".to_string()
        }
        FetchFailureKind::RateLimited => "GitHub 匿名请求触发频率限制".to_string(),
        FetchFailureKind::HttpStatus => match err.status_code {
            Some(404) => "未找到线上更新日志（HTTP 404）".to_string(),
            Some(s) => format!("GitHub 服务器返回 HTTP {s}"),
            None => format!("GitHub 服务器响应异常（{}）", err.detail),
        },
        FetchFailureKind::BodyTooLarge => "线上返回的数据超过 4 MiB 安全上限".to_string(),
        FetchFailureKind::InvalidResponse => "线上返回的数据格式无法识别".to_string(),
        FetchFailureKind::UnsupportedPlatform => "当前平台暂未开放在线同步".to_string(),
        FetchFailureKind::Transport => {
            if err.detail.is_empty() {
                "网络请求失败".to_string()
            } else {
                format!("网络请求失败（{}）", err.detail)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// ChangelogService: local snapshot, cache persistence, online sync state machine
// ---------------------------------------------------------------------------

pub struct ChangelogService {
    cache_dir: PathBuf,
    current_version: String,
    current_semver: Option<Version>,
    bundled_markdown: &'static str,
    bundled_once: OnceLock<Vec<ReleaseNoteDto>>,
    sync_lock: Mutex<()>,
    cache_lock: Mutex<()>,
}

impl ChangelogService {
    pub fn new(
        cache_dir: PathBuf,
        current_version: impl Into<String>,
        bundled_markdown: &'static str,
    ) -> Self {
        let current_version = current_version.into();
        let current_semver = normalize_version_key(&current_version);
        Self {
            cache_dir,
            current_version,
            current_semver,
            bundled_markdown,
            bundled_once: OnceLock::new(),
            sync_lock: Mutex::new(()),
            cache_lock: Mutex::new(()),
        }
    }

    fn cache_file_path(&self) -> PathBuf {
        self.cache_dir.join(CACHE_FILE_NAME)
    }

    fn bundled_entries(&self) -> Vec<ReleaseNoteDto> {
        self.bundled_once
            .get_or_init(|| {
                parse_bundled_markdown(
                    self.bundled_markdown,
                    &self.current_version,
                    self.current_semver.as_ref(),
                )
            })
            .clone()
    }

    pub fn current_version_str(&self) -> &str {
        &self.current_version
    }

    fn read_cache_inner(&self) -> (Option<(i64, Vec<ReleaseNoteDto>)>, bool, bool) {
        let path = self.cache_file_path();
        let exists = path.is_file();
        let Ok(meta) = fs::metadata(&path) else {
            return (None, exists, false);
        };
        if meta.len() == 0 || meta.len() > MAX_CACHE_FILE_BYTES {
            return (None, exists, exists);
        }
        let Ok(bytes) = fs::read(&path) else {
            return (None, exists, true);
        };
        let Ok(dto) = serde_json::from_slice::<CacheFileDto>(&bytes) else {
            return (None, exists, true);
        };
        if dto.schema_version != CACHE_SCHEMA_VERSION {
            return (None, exists, true);
        }
        // Sanitize cached entries (defends against tampered local cache files).
        let clean_items: Vec<ReleaseNoteDto> = dto
            .releases
            .into_iter()
            .filter_map(|r| {
                build_note_from_parts(
                    &r.tag,
                    if r.name.is_empty() {
                        None
                    } else {
                        Some(r.name)
                    },
                    r.body_markdown,
                    r.prerelease,
                    r.published_at,
                )
            })
            .collect();
        let ordered = parse_semver_releases_ordered(clean_items);
        if ordered.is_empty() {
            return (None, exists, true);
        }
        let annotated =
            annotate_releases(ordered, &self.current_version, self.current_semver.as_ref());
        (Some((dto.fetched_at_unix_ms, annotated)), true, false)
    }

    fn write_cache(
        &self,
        releases: &[ReleaseNoteDto],
        channel: &str,
        now_ms: i64,
    ) -> Result<(), String> {
        let _guard = lock_unpoisoned(&self.cache_lock);
        fs::create_dir_all(&self.cache_dir).map_err(|e| format!("创建缓存目录失败：{e}"))?;
        let dto = CacheFileDto {
            schema_version: CACHE_SCHEMA_VERSION,
            fetched_at_unix_ms: now_ms,
            channel: channel.to_string(),
            releases: releases.to_vec(),
        };
        let bytes = serde_json::to_vec(&dto).map_err(|e| format!("缓存序列化失败：{e}"))?;
        let tmp_path = self.cache_dir.join(CACHE_TMP_FILE_NAME);
        let target_path = self.cache_file_path();

        let write_and_sync = || -> Result<(), std::io::Error> {
            use std::io::Write;
            let mut f = fs::File::create(&tmp_path)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            Ok(())
        };
        if let Err(e) = write_and_sync() {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("写入临时缓存失败：{e}"));
        }
        // Rust std on Windows uses MoveFileExW(MOVEFILE_REPLACE_EXISTING), which replaces atomically.
        if let Err(e) = fs::rename(&tmp_path, &target_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("替换缓存文件失败：{e}"));
        }
        Ok(())
    }

    fn base_snapshot(
        &self,
        source: ChangelogSource,
        channel: String,
        fetched_at: Option<i64>,
        has_cache: bool,
        releases: Vec<ReleaseNoteDto>,
    ) -> ChangelogSnapshotDto {
        let bundled = self.bundled_entries();
        let latest_version = releases.first().map(|r| r.version.clone());
        let update_available = releases.iter().any(|r| r.is_newer);
        ChangelogSnapshotDto {
            api_version: CHANGELOG_API_VERSION.to_string(),
            current_version: self.current_version.clone(),
            source,
            channel,
            fetched_at_unix_ms: fetched_at,
            bundled_latest_version: bundled.first().map(|r| r.version.clone()),
            bundled_has_current: bundled.iter().any(|r| r.is_current),
            has_cache,
            releases,
            update_available,
            latest_version,
            notice: None,
            notice_kind: NoticeKind::Info,
        }
    }

    fn build_local_snapshot_inner(&self) -> ChangelogSnapshotDto {
        let bundled = self.bundled_entries();
        let (cache, has_cache_file, corrupted) = self.read_cache_inner();

        let mut chosen = if let Some((ts, cache_items)) = cache {
            let cache_ver = cache_items
                .first()
                .and_then(|r| normalize_version_key(&r.version));
            let bundled_ver = bundled
                .first()
                .and_then(|r| normalize_version_key(&r.version));
            let use_cache = match (cache_ver, bundled_ver) {
                (Some(cv), Some(bv)) => cv >= bv,
                (Some(_), None) => true,
                (None, _) => false,
            };
            if use_cache {
                self.base_snapshot(
                    ChangelogSource::Cache,
                    "cache".to_string(),
                    Some(ts),
                    has_cache_file,
                    cache_items,
                )
            } else {
                let mut snap = self.base_snapshot(
                    ChangelogSource::Bundled,
                    "bundled".to_string(),
                    None,
                    has_cache_file,
                    bundled,
                );
                snap.notice = Some(
                    "随包内置日志收录至当前版本的说明，已优先于较旧的本地缓存显示。".to_string(),
                );
                snap.notice_kind = NoticeKind::Info;
                snap
            }
        } else {
            self.base_snapshot(
                ChangelogSource::Bundled,
                "bundled".to_string(),
                None,
                has_cache_file,
                bundled,
            )
        };

        if chosen.notice.is_none() {
            if corrupted {
                chosen.notice = Some("检测到本地缓存文件异常，已自动忽略并改用随包内置日志（可点「清除本地缓存」清理）。".to_string());
                chosen.notice_kind = NoticeKind::Warn;
            } else if chosen.releases.is_empty() {
                chosen.notice = Some(
                    "本地暂无内置或缓存的更新日志，可点击「联网同步」获取线上版本说明。"
                        .to_string(),
                );
                chosen.notice_kind = NoticeKind::Info;
            }
        }
        chosen
    }

    /// Pure local read: bundled + on-disk cache only, never performs network I/O.
    pub fn local_snapshot(&self) -> ChangelogSnapshotDto {
        let _guard = lock_unpoisoned(&self.cache_lock);
        self.build_local_snapshot_inner()
    }

    pub fn clear_cache(&self) -> ChangelogSnapshotDto {
        let _sync_guard = lock_unpoisoned(&self.sync_lock);
        {
            let _guard = lock_unpoisoned(&self.cache_lock);
            let path = self.cache_file_path();
            if path.exists() {
                let _ = fs::remove_file(&path);
            }
            let tmp = self.cache_dir.join(CACHE_TMP_FILE_NAME);
            if tmp.exists() {
                let _ = fs::remove_file(&tmp);
            }
        }
        let mut snap = self.local_snapshot();
        if snap.source == ChangelogSource::Bundled && snap.notice.is_none() {
            snap.notice = Some("本地缓存已清除，当前显示随包内置更新日志。".to_string());
            snap.notice_kind = NoticeKind::Info;
        }
        snap
    }

    fn try_fetch_atom_with_retry(
        &self,
        fetcher: &dyn ChangelogFetcher,
    ) -> Result<(Vec<ReleaseNoteDto>, Option<String>), FetchError> {
        match self.try_fetch_endpoint(fetcher, FetchKind::AtomFeed) {
            Err(e)
                if matches!(
                    e.kind,
                    FetchFailureKind::Timeout | FetchFailureKind::OfflineOrDns
                ) =>
            {
                // Public Atom endpoint occasionally drops idle/edge connections on shared egress;
                // one short backoff retry is cheap and avoids false offline fallback.
                std::thread::sleep(std::time::Duration::from_millis(250));
                self.try_fetch_endpoint(fetcher, FetchKind::AtomFeed)
            }
            other => other,
        }
    }

    fn try_fetch_endpoint(
        &self,
        fetcher: &dyn ChangelogFetcher,
        kind: FetchKind,
    ) -> Result<(Vec<ReleaseNoteDto>, Option<String>), FetchError> {
        let resp = fetcher.fetch(FetchRequest { kind })?;
        if resp.status_code == 200 {
            let parsed = match kind {
                FetchKind::GithubApi => parse_github_api_json(&resp.body),
                FetchKind::AtomFeed => parse_atom_releases(&resp.body),
            }?;
            let annotated =
                annotate_releases(parsed, &self.current_version, self.current_semver.as_ref());
            return Ok((annotated, None));
        }
        let kind_err = match resp.status_code {
            403 | 429 => FetchFailureKind::RateLimited,
            _ => FetchFailureKind::HttpStatus,
        };
        Err(FetchError::with_status(
            kind_err,
            resp.status_code,
            format!("HTTP {}", resp.status_code),
        ))
    }

    /// Explicit user-triggered online sync. Never returns an error on network
    /// failure: falls back to existing local content and fills `notice` honestly.
    pub fn sync_online(&self, fetcher: &dyn ChangelogFetcher) -> ChangelogSnapshotDto {
        let Ok(_sync_guard) = self.sync_lock.try_lock() else {
            let mut snap = self.local_snapshot();
            snap.notice = Some("上一次联网同步仍在进行中，请稍候再试。".to_string());
            snap.notice_kind = NoticeKind::Info;
            return snap;
        };

        enum OnlineOutcome {
            Success {
                items: Vec<ReleaseNoteDto>,
                channel: String,
                note: Option<String>,
            },
            Failed {
                reason: String,
            },
        }

        let now_ms = unix_ms_now();
        let outcome = match self.try_fetch_endpoint(fetcher, FetchKind::GithubApi) {
            Ok((items, _)) => OnlineOutcome::Success {
                items,
                channel: fetcher
                    .last_channel_label()
                    .unwrap_or_else(|| "api".to_string()),
                note: None,
            },
            Err(api_err) => {
                let api_reason = describe_fetch_error(&api_err);
                match self.try_fetch_atom_with_retry(fetcher) {
                    Ok((items, _)) => {
                        let channel = fetcher
                            .last_channel_label()
                            .unwrap_or_else(|| "atom".to_string());
                        let note = if channel.ends_with("-mirror") {
                            if api_err.kind == FetchFailureKind::RateLimited {
                                Some("GitHub API 暂不可用（含限流保护），已通过国内加速镜像的公开网页源（Atom）获取。".to_string())
                            } else {
                                Some(
                                    "GitHub 官方接口直连不畅，已通过国内加速镜像获取最新发布说明。"
                                        .to_string(),
                                )
                            }
                        } else if api_err.kind == FetchFailureKind::RateLimited {
                            Some("GitHub API 当前触发匿名限流，已自动切换公开网页源（Atom）获取最新发布说明。".to_string())
                        } else {
                            Some(format!("GitHub API 暂不可用（{api_reason}），已自动切换公开网页源（Atom）获取。"))
                        };
                        OnlineOutcome::Success {
                            items,
                            channel,
                            note,
                        }
                    }
                    Err(atom_err) => {
                        let atom_reason = describe_fetch_error(&atom_err);
                        OnlineOutcome::Failed {
                            reason: format!("{api_reason}；备用网页源亦不可用（{atom_reason}）"),
                        }
                    }
                }
            }
        };

        match outcome {
            OnlineOutcome::Success {
                items,
                channel,
                note,
            } => {
                let cache_err = self.write_cache(&items, &channel, now_ms).err();
                let mut snap = self.base_snapshot(
                    ChangelogSource::Github,
                    channel,
                    Some(now_ms),
                    cache_err.is_none(),
                    items,
                );
                if let Some(e) = cache_err {
                    snap.has_cache = self.cache_file_exists();
                    snap.notice = Some(format!(
                        "已获取线上最新日志，但本地缓存写入失败（{e}），断网重开可能仍显示旧内容。"
                    ));
                    snap.notice_kind = NoticeKind::Warn;
                } else if snap.releases.is_empty() {
                    snap.notice = Some("GitHub 上目前没有已发布的非草稿版本记录。".to_string());
                    snap.notice_kind = NoticeKind::Info;
                } else {
                    snap.notice = note;
                    snap.notice_kind = NoticeKind::Info;
                }
                snap
            }
            OnlineOutcome::Failed { reason } => {
                // Both channels failed: fall back to untouched local cache or bundled snapshot.
                let mut snap = {
                    let _guard = lock_unpoisoned(&self.cache_lock);
                    self.build_local_snapshot_inner()
                };
                let fallback_desc = match snap.source {
                    ChangelogSource::Cache => "已回退到上次同步的本地缓存（非实时数据）",
                    _ => "已回退到随包内置更新日志（离线完整可用）",
                };
                snap.notice = Some(format!("联网同步未成功：{reason}。{fallback_desc}。"));
                snap.notice_kind = NoticeKind::Warn;
                snap
            }
        }
    }

    pub fn cache_file_exists(&self) -> bool {
        self.cache_file_path().is_file()
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }
}

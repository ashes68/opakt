use opakt_bridge::changelog::{
    atom_html_to_markdown, decode_xml_entities, parse_atom_releases, parse_github_api_json,
    validate_external_https_url, ChangelogFetcher, ChangelogService, ChangelogSource, FetchError,
    FetchFailureKind, FetchKind, FetchRequest, FetchResponse, NoticeKind,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const REAL_BUNDLED: &str = include_str!("../../../CHANGELOG.md");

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
            "opakt-changelog-{label}-{}-{}-{stamp}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> PathBuf {
        self.path.clone()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

struct MapFetcher {
    routes: HashMap<FetchKind, Result<FetchResponse, FetchError>>,
    calls: AtomicUsize,
}

impl MapFetcher {
    fn new(routes: Vec<(FetchKind, Result<FetchResponse, FetchError>)>) -> Self {
        Self {
            routes: routes.into_iter().collect(),
            calls: AtomicUsize::new(0),
        }
    }
}

impl ChangelogFetcher for MapFetcher {
    fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, FetchError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match self.routes.get(&request.kind) {
            Some(Ok(r)) => Ok(r.clone()),
            Some(Err(e)) => Err(e.clone()),
            None => Err(FetchError::new(FetchFailureKind::OfflineOrDns, "no route")),
        }
    }
}

fn ok_resp(status: u32, body: &str) -> Result<FetchResponse, FetchError> {
    Ok(FetchResponse {
        status_code: status,
        body: body.to_string(),
    })
}

fn offline_err() -> Result<FetchResponse, FetchError> {
    Err(FetchError::new(
        FetchFailureKind::OfflineOrDns,
        "dns failed",
    ))
}

fn make_service(dir: &TempDir, current: &str) -> ChangelogService {
    ChangelogService::new(dir.path().join("cache"), current, REAL_BUNDLED)
}

// ---------------------------------------------------------------------------
// Bundled parsing & ordering
// ---------------------------------------------------------------------------

#[test]
fn real_repo_changelog_embeds_cleanly() {
    let tmp = TempDir::new("real-bundled");
    let svc = make_service(&tmp, "0.1.0-preview.3");
    let snap = svc.local_snapshot();
    assert_eq!(snap.api_version, "changelog-v1");
    assert_eq!(snap.source, ChangelogSource::Bundled);
    assert_eq!(snap.current_version, "0.1.0-preview.3");
    assert_eq!(snap.releases.len(), 3);
    assert_eq!(snap.releases[0].version, "0.1.0-preview.3");
    assert_eq!(snap.releases[1].version, "0.1.0-preview.2");
    assert_eq!(snap.releases[2].version, "0.1.0-preview.1");
    assert!(snap.releases[0].is_current);
    assert!(!snap.releases[1].is_current);
    assert!(snap.releases[0].prerelease);
    assert!(!snap.update_available);
    assert!(snap.releases[0].body_markdown.contains("多格式读取与提取"));
    assert!(snap.releases[0].body_markdown.contains("### 新功能与改进"));
    assert!(snap.releases[1].body_markdown.contains("SHA256 校验值"));
    assert!(snap.releases[1].body_markdown.contains("| 文件 | SHA256 |"));
    assert!(!snap.releases[0].body_markdown.contains("- prerelease:"));
    assert_eq!(
        snap.bundled_latest_version.as_deref(),
        Some("0.1.0-preview.3")
    );
    assert!(snap.bundled_has_current);
    assert_eq!(snap.fetched_at_unix_ms, None);
}

#[test]
fn bundled_parser_handles_unreleased_malformed_multibyte_and_meta_zone() {
    let md = "# 头\n\n## [Unreleased]\n\n- 未发布内容不应展示\n\n\
        ## [0.2.0] · 日本語日期测试不崩溃\n\n- tag: `v0.2.0`\n- prerelease: `false`\n\n正式版正文\n- tag: 正文里的普通列表不被当元数据\n\n\
        ## [0.1.0-preview.3] - 2026-12-20\n\n预发布内容\n\n\
        ## [not-a-version] - 2026-01-01\n\n坏版本应跳过但后续小节正常\n\n\
        ## [v0.1.0-preview.2]\n\n旧预览版内容\n";
    // Pass via leak to satisfy &'static str for this isolated test process.
    let static_md: &'static str = Box::leak(md.to_string().into_boxed_str());
    let tmp = TempDir::new("bundled-edge");
    let svc = ChangelogService::new(tmp.path().join("c"), "0.1.0-preview.3", static_md);
    let snap = svc.local_snapshot();
    let versions: Vec<&str> = snap.releases.iter().map(|r| r.version.as_str()).collect();
    assert_eq!(
        versions,
        vec!["0.2.0", "0.1.0-preview.3", "0.1.0-preview.2"]
    );
    assert!(!snap.releases[0].prerelease);
    assert!(
        snap.releases[1].prerelease,
        "无元数据时按 semver 推断 preview 为预发布"
    );
    assert!(snap.releases[2].prerelease);
    assert!(snap.releases[0]
        .body_markdown
        .contains("- tag: 正文里的普通列表不被当元数据"));
    assert!(!snap.releases[0].body_markdown.contains("未发布内容"));
    assert!(snap.update_available);
    assert!(snap.releases[0].is_newer);
}

#[test]
fn bundled_marks_newer_when_app_is_older_than_bundled_notes() {
    let tmp = TempDir::new("bundled-older");
    let svc = make_service(&tmp, "0.1.0-preview.2");
    let snap = svc.local_snapshot();
    assert_eq!(snap.releases.len(), 3);
    assert_eq!(snap.releases[0].version, "0.1.0-preview.3");
    assert!(snap.releases[0].is_newer);
    assert!(!snap.releases[0].is_current);
    assert!(snap.update_available);
}

// ---------------------------------------------------------------------------
// GitHub REST JSON parsing & safety
// ---------------------------------------------------------------------------

#[test]
fn github_json_filters_draft_and_sanitizes_urls_and_html_url() {
    let json = r#"[
        {"tag_name":"v0.2.0","name":"草稿","draft":true,"prerelease":false,"body":"不该出现"},
        {"tag_name":"v0.1.0","name":"正式版 0.1.0","draft":false,"prerelease":false,"published_at":"2027-01-01T08:00:00Z","html_url":"https://evil.example.com/phish","body":"正式版说明"},
        {"tag_name":"v0.1.0-preview.10","name":null,"draft":false,"prerelease":true,"published_at":"2026-12-26T08:00:00Z","body":"第十预览"},
        {"tag_name":"v0.1.0-preview.2","draft":false,"prerelease":true,"body":"第二预览"},
        {"tag_name":"nightly","draft":false,"prerelease":true,"body":"非 semver"},
        {"tag_name":"v0.3.0?x=1","draft":false,"prerelease":true,"body":"恶意 tag 字符"}
    ]"#;
    let list = parse_github_api_json(json).expect("parse ok");
    let tags: Vec<&str> = list.iter().map(|r| r.tag.as_str()).collect();
    assert_eq!(
        tags,
        vec!["v0.1.0", "v0.1.0-preview.10", "v0.1.0-preview.2"]
    );
    assert_eq!(list[0].name, "正式版 0.1.0");
    assert_eq!(list[1].name, "v0.1.0-preview.10");
    assert!(!list[0].prerelease);
    assert!(list[1].prerelease);
    for r in &list {
        assert!(r
            .html_url
            .starts_with("https://github.com/ashes68/opakt/releases/tag/"));
        assert!(!r.html_url.contains("evil.example.com"));
    }
    assert_eq!(list[0].published_date, "2027-01-01");
}

#[test]
fn github_json_invalid_and_huge_unicode_body_are_safe() {
    assert!(parse_github_api_json("not json").is_err());
    assert!(parse_github_api_json("{\"message\":\"rate limit\"}").is_err());

    let huge = "汉".repeat(200_000);
    let json = serde_json::json!([{
        "tag_name": "v1.0.0",
        "draft": false,
        "prerelease": false,
        "body": huge
    }])
    .to_string();
    let list = parse_github_api_json(&json).expect("valid json");
    assert_eq!(list.len(), 1);
    assert!(list[0].body_markdown.len() < 270_000);
    assert!(list[0].body_markdown.contains("已截断显示"));
}

// ---------------------------------------------------------------------------
// Atom XML + HTML -> restricted Markdown
// ---------------------------------------------------------------------------

#[test]
fn atom_and_html_conversion_preserves_structure_and_drops_dangerous_markup() {
    let inner_html = concat!(
        "<h2>Opakt v0.1.0 正式版</h2>",
        "<p>支持 <strong>新功能</strong> 与 <code>Vec&lt;u8&gt;</code> &amp; 更多。</p>",
        "<ul><li>第一项</li><li><strong>第二项</strong>：说明</li></ul>",
        "<table><thead><tr><th>文件</th><th>哈希</th></tr></thead><tbody><tr><td><code>a.exe</code></td><td>ABC|DEF</td></tr></tbody></table>",
        "<ol><li>步骤一</li><li>步骤二</li></ol>",
        "<a href=\"https://github.com/ashes68/opakt/issues\">Issues</a>",
        "<a href=\"javascript:alert(1)\">恶意链接</a>",
        "<script>alert('xss')</script><style>body{display:none}</style>",
        "<svg onload=\"alert(1)\"><text>svgtext</text></svg>"
    );
    let encoded: String = inner_html
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><feed><entry><id>tag:github.com,2008:Repository/1/v0.1.0</id><updated>2027-01-01T00:00:00Z</updated><title>Opakt v0.1.0</title><content type=\"html\">{encoded}</content></entry></feed>"
    );
    let list = parse_atom_releases(&xml).expect("atom parse ok");
    assert_eq!(list.len(), 1);
    let md = &list[0].body_markdown;
    assert!(
        !list[0].prerelease,
        "0.1.0 正式版 semver pre 为空应标正式版"
    );
    assert!(md.contains("**新功能**"));
    assert!(md.contains("`Vec<u8>`"));
    assert!(md.contains("- **第二项**：说明"));
    assert!(md.contains("| 文件 | 哈希 |"));
    assert!(md.contains("| `a.exe` | ABC\\|DEF |"));
    assert!(md.contains("1. 步骤一") && md.contains("2. 步骤二"));
    assert!(md.contains("[Issues](https://github.com/ashes68/opakt/issues)"));
    assert!(
        !md.contains("javascript:"),
        "javascript 链接必须降级为纯文本"
    );
    assert!(md.contains("恶意链接"), "链接文字仍保留为可读文本");
    assert!(!md.contains("alert("), "script/style 内容不得进入输出");
    assert!(!md.contains("svgtext"), "svg 子树内容不得进入输出");
    assert!(list[0]
        .html_url
        .starts_with("https://github.com/ashes68/opakt/releases/tag/"));
}

#[test]
fn atom_rejects_doctype_and_handles_malformed_html_without_panic() {
    assert!(parse_atom_releases("<!DOCTYPE feed><feed></feed>").is_err());
    assert!(parse_atom_releases("<html>not atom</html>").is_err());
    let xml = "<feed><entry><id>tag:x/v1.2.3</id></entry></feed>";
    // Tag without semver? v1.2.3 IS semver, content missing -> empty body allowed.
    let list = parse_atom_releases(xml).expect("entry parsed");
    assert_eq!(list.len(), 1);

    let deep = format!("{}{}", "<div>".repeat(200), "x".repeat(500));
    let out = atom_html_to_markdown(&deep);
    // Excessive nesting is depth-capped for stack safety without panicking.
    assert!(out.len() <= 512);
    let normal = atom_html_to_markdown("<div><section><p>内层正文</p></section></div>");
    assert!(normal.contains("内层正文"));

    let malformed = "<ul><li>未闭合<b>加粗<i>斜体</ul></li><p>结尾<br/>换行 &unknownentity; &#xZZ; &#0; < 比较符号";
    let out2 = atom_html_to_markdown(malformed);
    assert!(out2.contains("未闭合"));
    assert!(out2.contains("结尾"));

    assert_eq!(
        decode_xml_entities("&lt;&amp;&gt;&quot;&#39;&#x41;&#66;"),
        "<&>\"'AB"
    );
}

// ---------------------------------------------------------------------------
// Strict external https URL validator
// ---------------------------------------------------------------------------

#[test]
fn external_url_validator_accepts_public_https_and_rejects_dangerous_forms() {
    for good in [
        "https://github.com/ashes68/opakt/releases",
        "https://github.com/ashes68/opakt/releases/tag/v0.1.0-preview.2",
        "https://developer.microsoft.com/zh-cn/microsoft-edge/webview2/",
        "https://github.com/ashes68/opakt/issues?a=1&b=2#top",
    ] {
        assert!(
            validate_external_https_url(good).is_ok(),
            "should accept {good}"
        );
    }
    for bad in [
        "",
        " http://github.com",
        "http://github.com/ashes68/opakt",
        "javascript:alert(1)",
        "file:///C:/Windows/System32/cmd.exe",
        "data:text/html,hi",
        "mailto:a@b.com",
        "HTTPS://github.com",
        "https://user:pass@github.com/",
        "https://user@github.com/",
        "https://github.com:8443/",
        "https://localhost/releases",
        "https://localhost./releases",
        "https://127.0.0.1/releases",
        "https://192.168.1.1/",
        "https://[::1]/",
        "https://github.com/a b",
        "https://github.com/\n",
        "https://github.com/\"onload",
        "https://github.com/'onclick",
        "https://github.com/<script>",
        "https://github.com/`calc`",
        "https://github.com/a|b",
        "https://github.com/../evil",
        "https://singlelabel/path",
        "https://com.cn:443/",
        "https://-bad.com/",
        "https://bad-.com/",
    ] {
        assert!(
            validate_external_https_url(bad).is_err(),
            "should reject {bad:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Sync state machine, cache persistence, corruption, fallback
// ---------------------------------------------------------------------------

fn api_json_two_releases(latest_tag: &str) -> String {
    serde_json::json!([
        {
            "tag_name": latest_tag,
            "name": format!("Opakt {latest_tag}"),
            "draft": false,
            "prerelease": true,
            "published_at": "2026-12-26T10:00:00Z",
            "body": "## 最新线上说明\n\n- 在线新内容"
        },
        {
            "tag_name": "v0.1.0-preview.2",
            "name": "Opakt v0.1.0-preview.2",
            "draft": false,
            "prerelease": true,
            "published_at": "2026-12-25T16:33:01Z",
            "body": "## preview.2 说明"
        }
    ])
    .to_string()
}

#[test]
fn fresh_offline_falls_back_to_bundled_without_creating_cache() {
    let tmp = TempDir::new("offline-bundled");
    let svc = make_service(&tmp, "0.1.0-preview.2");
    let fetcher = MapFetcher::new(vec![
        (FetchKind::GithubApi, offline_err()),
        (FetchKind::AtomFeed, offline_err()),
    ]);
    let snap = svc.sync_online(&fetcher);
    assert_eq!(snap.source, ChangelogSource::Bundled);
    assert_eq!(snap.channel, "bundled");
    assert_eq!(snap.notice_kind, NoticeKind::Warn);
    let notice = snap.notice.unwrap_or_default();
    assert!(notice.contains("联网同步未成功") && notice.contains("随包内置更新日志"));
    assert!(!snap.has_cache);
    assert!(!svc.cache_file_exists());
}

#[test]
fn online_success_writes_atomic_cache_and_persists_across_service_instances() {
    let tmp = TempDir::new("online-cache");
    let svc = make_service(&tmp, "0.1.0-preview.2");
    let fetcher = MapFetcher::new(vec![(
        FetchKind::GithubApi,
        ok_resp(200, &api_json_two_releases("v0.1.0-preview.3")),
    )]);
    let snap = svc.sync_online(&fetcher);
    assert_eq!(snap.source, ChangelogSource::Github);
    assert_eq!(snap.channel, "api");
    assert_eq!(snap.latest_version.as_deref(), Some("0.1.0-preview.3"));
    assert!(
        snap.update_available,
        "preview.3 相对当前 preview.2 应为新版本"
    );
    assert!(snap.has_cache);
    assert!(svc.cache_file_exists());
    assert!(!tmp
        .path()
        .join("cache/changelog-cache-v1.json.tmp")
        .exists());

    // Simulate app restart: a fresh service instance reads the cache offline.
    let restarted = make_service(&tmp, "0.1.0-preview.2");
    let local = restarted.local_snapshot();
    assert_eq!(local.source, ChangelogSource::Cache);
    assert_eq!(local.channel, "cache");
    assert_eq!(local.latest_version.as_deref(), Some("0.1.0-preview.3"));
    assert!(local.fetched_at_unix_ms.is_some());

    // Later offline sync attempt must preserve the good cache and report fallback honestly.
    let offline_fetcher = MapFetcher::new(vec![
        (FetchKind::GithubApi, offline_err()),
        (FetchKind::AtomFeed, offline_err()),
    ]);
    let failed = restarted.sync_online(&offline_fetcher);
    assert_eq!(failed.source, ChangelogSource::Cache);
    assert_eq!(failed.latest_version.as_deref(), Some("0.1.0-preview.3"));
    assert_eq!(failed.notice_kind, NoticeKind::Warn);
    assert_eq!(failed.fetched_at_unix_ms, local.fetched_at_unix_ms);
}

const REAL_ATOM_FIXTURE: &str = include_str!("../../../tests/fixtures/releases.atom.xml");

#[test]
fn real_atom_fixture_parses_into_two_preview_releases_with_tables() {
    let list = parse_atom_releases(REAL_ATOM_FIXTURE).expect("real atom parses");
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].version, "0.1.0-preview.2");
    assert_eq!(list[1].version, "0.1.0-preview.1");
    assert!(list.iter().all(|r| r.prerelease));
    assert!(list[0]
        .body_markdown
        .contains("| `Opakt_0.1.0-preview.2_x64-setup.exe` |"));
    assert!(list[0].body_markdown.contains("**新建压缩包**"));
    assert!(list[1].body_markdown.contains(
        "[微软官方下载页](https://developer.microsoft.com/zh-cn/microsoft-edge/webview2/)"
    ));
}

#[test]
fn api_403_rate_limit_automatically_falls_back_to_atom_online() {
    let tmp = TempDir::new("rate-limit-atom");
    let svc = make_service(&tmp, "0.1.0-preview.2");
    let fetcher = MapFetcher::new(vec![
        (
            FetchKind::GithubApi,
            ok_resp(403, r#"{"message":"API rate limit exceeded"}"#),
        ),
        (FetchKind::AtomFeed, ok_resp(200, REAL_ATOM_FIXTURE)),
    ]);
    let snap = svc.sync_online(&fetcher);
    assert_eq!(
        snap.source,
        ChangelogSource::Github,
        "Atom 拉取成功必须标在线而非缓存"
    );
    assert_eq!(snap.channel, "atom");
    assert_eq!(snap.releases.len(), 2);
    assert_eq!(snap.notice_kind, NoticeKind::Info);
    assert!(snap.notice.as_deref().unwrap_or("").contains("限流"));
    assert!(svc.cache_file_exists(), "Atom 成功也应写入离线缓存");

    // Offline after that: local read keeps the Atom-sourced cache on disk, but bundled
    // notes (preview.3) are newer than the fixture (preview.2), so Bundled wins locally.
    let offline_local = svc.local_snapshot();
    assert_eq!(offline_local.source, ChangelogSource::Bundled);
    assert!(offline_local.has_cache);
}

#[test]
fn corrupt_oversized_or_wrong_schema_cache_degrades_to_bundled_and_can_be_cleared() {
    for (label, content, schema_override) in [
        ("garbage", b"\x00\xffnot json{{".to_vec(), false),
        (
            "wrong-schema",
            serde_json::to_vec(&serde_json::json!({
                "schemaVersion": 99, "fetchedAtUnixMs": 1, "channel": "api", "releases": []
            }))
            .unwrap(),
            false,
        ),
    ] {
        let tmp = TempDir::new(label);
        std::fs::create_dir_all(tmp.path().join("cache")).unwrap();
        std::fs::write(tmp.path().join("cache/changelog-cache-v1.json"), &content).unwrap();
        let svc = make_service(&tmp, "0.1.0-preview.3");
        let snap = svc.local_snapshot();
        assert_eq!(
            snap.source,
            ChangelogSource::Bundled,
            "{label} must fall back to bundled"
        );
        assert_eq!(snap.releases.len(), 3);
        assert!(
            snap.has_cache,
            "file still exists so clear-cache stays available"
        );
        let cleared = svc.clear_cache();
        assert_eq!(cleared.source, ChangelogSource::Bundled);
        assert!(!cleared.has_cache);
        assert!(!svc.cache_file_exists());
        let _ = schema_override;
    }

    // Oversized file (> 4 MiB) must be rejected by metadata length before reading.
    let tmp = TempDir::new("oversize-cache");
    std::fs::create_dir_all(tmp.path().join("cache")).unwrap();
    let big = vec![b'a'; 4 * 1024 * 1024 + 128];
    std::fs::write(tmp.path().join("cache/changelog-cache-v1.json"), &big).unwrap();
    let svc = make_service(&tmp, "0.1.0-preview.2");
    let snap = svc.local_snapshot();
    assert_eq!(snap.source, ChangelogSource::Bundled);
    assert!(svc.cache_file_exists());
    svc.clear_cache();
    assert!(!svc.cache_file_exists());
}

#[test]
fn local_priority_prefers_newer_between_cache_and_bundled() {
    // Case 1: user is on an older app (current 0.1.0-preview.2), cached notes include preview.4
    // while bundled CHANGELOG.md is from preview.3 -> cache is newer, show Cache.
    let tmp1 = TempDir::new("cache-newer");
    let svc1 = make_service(&tmp1, "0.1.0-preview.2");
    let f1 = MapFetcher::new(vec![(
        FetchKind::GithubApi,
        ok_resp(200, &api_json_two_releases("v0.1.0-preview.4")),
    )]);
    svc1.sync_online(&f1);
    let s1 = svc1.local_snapshot();
    assert_eq!(s1.source, ChangelogSource::Cache);
    assert_eq!(s1.latest_version.as_deref(), Some("0.1.0-preview.4"));

    // Case 2: app upgraded to a newer version whose bundled CHANGELOG is newer than an old cache
    // (simulate by seeding a cache containing only an older version).
    let tmp2 = TempDir::new("bundled-newer");
    std::fs::create_dir_all(tmp2.path().join("cache")).unwrap();
    let old_cache = serde_json::json!({
        "schemaVersion": 1,
        "fetchedAtUnixMs": 1_700_000_000_000i64,
        "channel": "api",
        "releases": [{
            "version": "0.1.0-preview.1",
            "tag": "v0.1.0-preview.1",
            "name": "old",
            "publishedAt": "",
            "publishedDate": "2026-12-01",
            "prerelease": true,
            "htmlUrl": "https://github.com/ashes68/opakt/releases/tag/v0.1.0-preview.1",
            "bodyMarkdown": "旧缓存内容",
            "isCurrent": false,
            "isNewer": false
        }]
    });
    std::fs::write(
        tmp2.path().join("cache/changelog-cache-v1.json"),
        serde_json::to_vec(&old_cache).unwrap(),
    )
    .unwrap();
    let svc2 = make_service(&tmp2, "0.1.0-preview.2");
    let s2 = svc2.local_snapshot();
    assert_eq!(
        s2.source,
        ChangelogSource::Bundled,
        "内置快照更新时应优先于旧缓存"
    );
    assert_eq!(s2.latest_version.as_deref(), Some("0.1.0-preview.3"));
    assert!(s2.has_cache, "旧缓存文件仍在磁盘上，提供清除按钮");
    assert!(s2.notice.is_some());
}

#[test]
fn cache_write_failure_still_delivers_online_content_without_lying_about_cache() {
    let tmp = TempDir::new("cache-ro");
    // Occupy cache_dir path with a regular FILE so create_dir_all on it must fail.
    std::fs::write(tmp.path().join("cache"), b"i am a file not a directory").unwrap();
    let svc = ChangelogService::new(tmp.path().join("cache"), "0.1.0-preview.2", REAL_BUNDLED);
    let fetcher = MapFetcher::new(vec![(
        FetchKind::GithubApi,
        ok_resp(200, &api_json_two_releases("v0.1.0-preview.3")),
    )]);
    let snap = svc.sync_online(&fetcher);
    assert_eq!(snap.source, ChangelogSource::Github);
    assert_eq!(
        snap.releases.len(),
        2,
        "在线内容照常展示，不受缓存写失败影响"
    );
    assert!(!snap.has_cache);
    assert_eq!(snap.notice_kind, NoticeKind::Warn);
    assert!(snap
        .notice
        .as_deref()
        .unwrap_or("")
        .contains("缓存写入失败"));
}

#[test]
fn clear_cache_removes_cache_and_restores_bundled_view() {
    let tmp = TempDir::new("clear-cache");
    let svc = make_service(&tmp, "0.1.0-preview.3");
    let f = MapFetcher::new(vec![(
        FetchKind::GithubApi,
        ok_resp(200, &api_json_two_releases("v0.1.0-preview.3")),
    )]);
    svc.sync_online(&f);
    assert!(svc.cache_file_exists());
    let after = svc.clear_cache();
    assert_eq!(after.source, ChangelogSource::Bundled);
    assert!(!after.has_cache);
    assert_eq!(after.latest_version.as_deref(), Some("0.1.0-preview.3"));
    assert!(!svc.cache_file_exists());
}

#[test]
fn concurrent_sync_is_coalesced_and_does_not_hammer_github() {
    struct SlowFetcher {
        started: Arc<(Mutex<bool>, Condvar)>,
        release: Arc<(Mutex<bool>, Condvar)>,
        calls: Arc<AtomicUsize>,
    }
    impl ChangelogFetcher for SlowFetcher {
        fn fetch(&self, _req: FetchRequest) -> Result<FetchResponse, FetchError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let (m, cv) = &*self.started;
            *m.lock().unwrap() = true;
            cv.notify_all();

            let (rm, rcv) = &*self.release;
            let mut guard = rm.lock().unwrap();
            let start = std::time::Instant::now();
            while !*guard && start.elapsed() < Duration::from_secs(5) {
                let (g, _) = rcv.wait_timeout(guard, Duration::from_millis(100)).unwrap();
                guard = g;
            }
            Ok(FetchResponse {
                status_code: 200,
                body: api_json_two_releases("v0.1.0-preview.3"),
            })
        }
    }

    let tmp = TempDir::new("concurrency");
    let svc = Arc::new(make_service(&tmp, "0.1.0-preview.2"));
    let started = Arc::new((Mutex::new(false), Condvar::new()));
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    let fetcher1 = Arc::new(SlowFetcher {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        calls: Arc::clone(&calls),
    });

    let svc1 = Arc::clone(&svc);
    let h = std::thread::spawn(move || svc1.sync_online(fetcher1.as_ref()));

    // Wait until thread 1 is inside fetch.
    {
        let (m, cv) = &*started;
        let mut g = m.lock().unwrap();
        while !*g {
            g = cv.wait_timeout(g, Duration::from_millis(100)).unwrap().0;
        }
    }
    // Second sync while first is in flight must return promptly without a second fetch.
    let second = svc.sync_online(&SlowFetcher {
        started: Arc::new((Mutex::new(false), Condvar::new())),
        release: Arc::new((Mutex::new(true), Condvar::new())),
        calls: Arc::clone(&calls),
    });
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "并发同步不应重复请求 GitHub"
    );
    assert_eq!(second.source, ChangelogSource::Bundled);
    assert!(second
        .notice
        .as_deref()
        .unwrap_or("")
        .contains("仍在进行中"));

    // Release thread 1.
    {
        let (rm, rcv) = &*release;
        *rm.lock().unwrap() = true;
        rcv.notify_all();
    }
    let first = h.join().expect("join ok");
    assert_eq!(first.source, ChangelogSource::Github);
}

#[test]
fn atom_200_empty_list_returns_online_empty_with_notice_and_does_not_crash() {
    let tmp = TempDir::new("atom-empty");
    let svc = make_service(&tmp, "0.1.0-preview.2");
    let f = MapFetcher::new(vec![
        (FetchKind::GithubApi, ok_resp(403, "{}")),
        (
            FetchKind::AtomFeed,
            ok_resp(200, "<feed xmlns=\"http://www.w3.org/2005/Atom\"></feed>"),
        ),
    ]);
    let snap = svc.sync_online(&f);
    assert_eq!(snap.source, ChangelogSource::Github);
    assert_eq!(snap.channel, "atom");
    assert!(snap.releases.is_empty());
    assert_eq!(snap.notice_kind, NoticeKind::Info);
    assert!(snap.notice.is_some());
}

#[test]
fn api_non_200_non_403_also_falls_back_to_atom_and_api_html_error_falls_back_to_atom() {
    for bad_api in [
        ok_resp(502, "Bad Gateway"),
        ok_resp(200, "<html><body>captive portal login</body></html>"),
    ] {
        let tmp = TempDir::new("api-fail-atom-ok");
        let svc = make_service(&tmp, "0.1.0-preview.2");
        let f = MapFetcher::new(vec![
            (FetchKind::GithubApi, bad_api),
            (FetchKind::AtomFeed, ok_resp(200, REAL_ATOM_FIXTURE)),
        ]);
        let snap = svc.sync_online(&f);
        assert_eq!(snap.source, ChangelogSource::Github);
        assert_eq!(snap.channel, "atom");
        assert_eq!(snap.releases.len(), 2);
    }
}

struct FlakyAtomOnceFetcher {
    atom_attempts: std::sync::atomic::AtomicUsize,
}
impl ChangelogFetcher for FlakyAtomOnceFetcher {
    fn fetch(&self, req: FetchRequest) -> Result<FetchResponse, FetchError> {
        match req.kind {
            FetchKind::GithubApi => Err(FetchError::with_status(
                FetchFailureKind::RateLimited,
                403,
                "HTTP 403",
            )),
            FetchKind::AtomFeed => {
                let n = self.atom_attempts.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Err(FetchError::new(FetchFailureKind::Timeout, "首次连接超时"))
                } else {
                    Ok(FetchResponse {
                        status_code: 200,
                        body: REAL_ATOM_FIXTURE.to_string(),
                    })
                }
            }
        }
    }
}

#[test]
fn atom_timeout_transient_error_retries_once_and_succeeds() {
    let tmp = TempDir::new("atom-retry-once");
    let svc = make_service(&tmp, "0.1.0-preview.2");
    let fetcher = FlakyAtomOnceFetcher {
        atom_attempts: std::sync::atomic::AtomicUsize::new(0),
    };
    let snap = svc.sync_online(&fetcher);
    assert_eq!(fetcher.atom_attempts.load(Ordering::SeqCst), 2);
    assert_eq!(snap.source, ChangelogSource::Github);
    assert_eq!(snap.channel, "atom");
    assert_eq!(snap.releases.len(), 2);
}

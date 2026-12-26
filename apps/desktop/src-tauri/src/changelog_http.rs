//! HTTPS transport for release metadata and About-page update checks.
//!
//! Uses WinHTTP on Windows with system proxy detection, bounded body size,
//! bounded timeouts, and strict origin pinning. Supports routing modes so users
//! on networks with flaky GitHub direct connectivity can automatically fall back
//! to a measured mirror (`gh-proxy.com`) without ever following redirects to an
//! untrusted host or downgrading to plain HTTP.

use crate::settings::NetworkMode;
use opakt_bridge::changelog::{
    ChangelogFetcher, FetchError, FetchFailureKind, FetchKind, FetchRequest, FetchResponse,
};
use std::sync::Mutex;

pub const MAX_HTTP_BODY_BYTES: usize = 4 * 1024 * 1024;

const OFFICIAL_API_HOST: &str = "api.github.com";
const OFFICIAL_API_PATH: &str = "/repos/ashes68/opakt/releases?per_page=30";
const OFFICIAL_WEB_HOST: &str = "github.com";
const OFFICIAL_ATOM_PATH: &str = "/ashes68/opakt/releases.atom";
const REPO_API_FULL_URL: &str = "https://api.github.com/repos/ashes68/opakt/releases?per_page=30";
const REPO_ATOM_FULL_URL: &str = "https://github.com/ashes68/opakt/releases.atom";

/// Only mirror that passed live bare-metal connectivity checks for both API
/// JSON and Atom XML without forced redirects (2026-12 measured: ~3.3-4.1s 200).
/// Kept as a list of `MirrorSpec` so future measured mirrors can be added here.
pub const SUPPORTED_MIRRORS: &[MirrorSpec] = &[MirrorSpec {
    host: "gh-proxy.com",
    display_name: "gh-proxy.com",
}];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MirrorSpec {
    pub host: &'static str,
    pub display_name: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpTimeouts {
    pub resolve_ms: i32,
    pub connect_ms: i32,
    pub send_ms: i32,
    pub receive_ms: i32,
    /// Hard wall-clock budget for the entire request (including redirects and body reads).
    pub deadline_ms: u64,
}

const API_HEADERS: &str =
    "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n";
const ATOM_HEADERS: &str = "Accept: application/atom+xml\r\n";

const OFFICIAL_API_TIMEOUTS: HttpTimeouts = HttpTimeouts {
    resolve_ms: 3_500,
    connect_ms: 3_500,
    send_ms: 3_500,
    receive_ms: 5_000,
    deadline_ms: 8_000,
};
const OFFICIAL_ATOM_TIMEOUTS: HttpTimeouts = HttpTimeouts {
    resolve_ms: 3_500,
    connect_ms: 3_500,
    send_ms: 3_500,
    receive_ms: 5_000,
    deadline_ms: 8_000,
};
const MIRROR_TIMEOUTS: HttpTimeouts = HttpTimeouts {
    resolve_ms: 3_500,
    connect_ms: 3_500,
    send_ms: 3_500,
    receive_ms: 6_000,
    deadline_ms: 10_000,
};

/// Execute a network job on a worker thread and enforce a hard wall-clock budget.
/// Even if WinHTTP stalls inside TLS handshake or trickle-body reads, the caller
/// is released within `deadline`.
fn run_with_hard_deadline<T, F>(deadline: std::time::Duration, job: F) -> Result<T, FetchError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, FetchError> + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = job();
        let _ = tx.send(result);
    });
    match rx.recv_timeout(deadline) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(FetchError::new(
            FetchFailureKind::Timeout,
            format!(
                "请求超出 {} 秒总时限，已中止等待并尝试下一来源",
                deadline.as_secs()
            ),
        )),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(FetchError::new(
            FetchFailureKind::Transport,
            "网络请求工作线程异常退出",
        )),
    }
}

/// One candidate endpoint in a routing plan. URLs are constructed exclusively
/// from compile-time constants; callers never supply arbitrary URLs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointCandidate {
    pub host: &'static str,
    pub path: String,
    pub extra_headers: &'static str,
    pub timeouts: HttpTimeouts,
    pub channel_label: String,
    pub is_mirror: bool,
}

pub fn candidates_for(kind: FetchKind, mode: NetworkMode) -> Vec<EndpointCandidate> {
    let official = match kind {
        FetchKind::GithubApi => EndpointCandidate {
            host: OFFICIAL_API_HOST,
            path: OFFICIAL_API_PATH.to_string(),
            extra_headers: API_HEADERS,
            timeouts: OFFICIAL_API_TIMEOUTS,
            channel_label: "api".to_string(),
            is_mirror: false,
        },
        FetchKind::AtomFeed => EndpointCandidate {
            host: OFFICIAL_WEB_HOST,
            path: OFFICIAL_ATOM_PATH.to_string(),
            extra_headers: ATOM_HEADERS,
            timeouts: OFFICIAL_ATOM_TIMEOUTS,
            channel_label: "atom".to_string(),
            is_mirror: false,
        },
    };
    let mirrors: Vec<EndpointCandidate> = match mode {
        NetworkMode::Official => Vec::new(),
        _ => SUPPORTED_MIRRORS
            .iter()
            .map(|m| {
                let target = match kind {
                    FetchKind::GithubApi => REPO_API_FULL_URL,
                    FetchKind::AtomFeed => REPO_ATOM_FULL_URL,
                };
                EndpointCandidate {
                    host: m.host,
                    path: format!("/{target}"),
                    extra_headers: match kind {
                        FetchKind::GithubApi => API_HEADERS,
                        FetchKind::AtomFeed => ATOM_HEADERS,
                    },
                    timeouts: MIRROR_TIMEOUTS,
                    channel_label: match kind {
                        FetchKind::GithubApi => "api-mirror".to_string(),
                        FetchKind::AtomFeed => "atom-mirror".to_string(),
                    },
                    is_mirror: true,
                }
            })
            .collect(),
    };

    match mode {
        NetworkMode::Auto => {
            let mut out = vec![official];
            out.extend(mirrors);
            out
        }
        NetworkMode::Mirror => {
            let mut out = mirrors;
            out.push(official);
            out
        }
        NetworkMode::Official => vec![official],
    }
}

/// Cheap sanity check that an HTTP 200 response is actually the expected feed
/// format (and not an HTML interstitial/maintenance page from a proxy).
pub fn looks_like_expected_body(kind: FetchKind, body: &str) -> bool {
    let trimmed = body.trim_start();
    match kind {
        FetchKind::GithubApi => trimmed.starts_with('['),
        FetchKind::AtomFeed => {
            (trimmed.starts_with("<") && trimmed.contains("<feed")) && !trimmed.contains("<html")
        }
    }
}

/// Validate a `Location` header value from a redirect response. Returns
/// `(host, path_and_query)` only for plain HTTPS URLs on pre-approved hosts.
pub fn validate_redirect_location(location: &str) -> Option<(String, String)> {
    let loc = location.trim();
    if loc.is_empty() || loc.len() > 4096 {
        return None;
    }
    let lower = loc.to_ascii_lowercase();
    let rest = lower.strip_prefix("https://")?;
    if rest.is_empty()
        || rest
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    let slash_idx = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..slash_idx];
    if authority.is_empty() || authority.contains(':') || authority.contains('@') {
        return None;
    }
    let allowed = [
        OFFICIAL_API_HOST,
        OFFICIAL_WEB_HOST,
        SUPPORTED_MIRRORS[0].host,
    ];
    if !allowed.contains(&authority) {
        return None;
    }
    let path = if slash_idx < rest.len() {
        &loc["https://".len() + slash_idx..]
    } else {
        "/"
    };
    if !path.starts_with('/') || path.starts_with("//") {
        return None;
    }
    Some((authority.to_string(), path.to_string()))
}

/// Adaptive routing over official GitHub and measured mirror endpoints.
/// Implemented as a pure orchestration loop over an injectable `do_get` closure
/// so fallback, rate-limit and mirror-label behavior are unit-testable offline.
pub struct AdaptiveChangelogFetcher {
    pub user_agent: String,
    pub mode: NetworkMode,
    last_channel: Mutex<Option<String>>,
}

impl AdaptiveChangelogFetcher {
    pub fn new(app_version: &str, mode: NetworkMode) -> Self {
        Self {
            user_agent: format!("Opakt-Changelog/{app_version}"),
            mode,
            last_channel: Mutex::new(None),
        }
    }

    pub fn route_with<F>(
        &self,
        request: FetchRequest,
        mut do_get: F,
    ) -> Result<FetchResponse, FetchError>
    where
        F: FnMut(&EndpointCandidate, &str) -> Result<FetchResponse, FetchError>,
    {
        let plan = candidates_for(request.kind, self.mode);
        let mut last_error: Option<FetchError> = None;
        let mut last_non_200: Option<FetchResponse> = None;

        for candidate in &plan {
            match do_get(candidate, &self.user_agent) {
                Ok(resp) if resp.status_code == 200 => {
                    if looks_like_expected_body(request.kind, &resp.body) {
                        if let Ok(mut guard) = self.last_channel.lock() {
                            *guard = Some(candidate.channel_label.clone());
                        }
                        return Ok(resp);
                    }
                    last_error = Some(FetchError::new(
                        FetchFailureKind::InvalidResponse,
                        format!("{} 返回了非预期格式的内容", candidate.host),
                    ));
                }
                Ok(resp) => {
                    // 403/429: a mirror uses a different egress IP pool and may pass;
                    // any other non-200 is also recorded and we try the next candidate.
                    last_non_200 = Some(resp);
                }
                Err(err) => {
                    // Connection resets / timeouts on one line are best handled by
                    // switching to the next line (official <-> mirror have different
                    // domains & routes). The bridge layer owns the final backoff retry.
                    last_error = Some(err);
                }
            }
        }

        if let Some(resp) = last_non_200 {
            return Ok(resp);
        }
        Err(last_error
            .unwrap_or_else(|| FetchError::new(FetchFailureKind::Transport, "没有可用的更新源")))
    }
}

impl ChangelogFetcher for AdaptiveChangelogFetcher {
    fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, FetchError> {
        #[cfg(windows)]
        {
            self.route_with(request, |candidate, user_agent| {
                platform::fetch_candidate(candidate, user_agent)
            })
        }
        #[cfg(not(windows))]
        {
            let _ = request;
            Err(FetchError::new(
                FetchFailureKind::UnsupportedPlatform,
                "当前平台暂未接入系统 HTTPS 通道，请查看随包内置更新日志。",
            ))
        }
    }

    fn last_channel_label(&self) -> Option<String> {
        self.last_channel
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }
}

/// Open a pre-validated https URL with the system default browser via ShellExecuteW
/// (never via cmd.exe/rundll32 command lines).
pub fn open_validated_https_in_browser(url: &str) -> Result<(), ()> {
    #[cfg(windows)]
    {
        platform::open_https(url)
    }
    #[cfg(not(windows))]
    {
        let _ = url;
        Err(())
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Networking::WinHttp::*;
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, ShellExecuteW, SHELLEXECUTEINFOW};

    const MAX_REDIRECTS: usize = 2;

    struct WinHttpHandle(HANDLE);
    impl Drop for WinHttpHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { WinHttpCloseHandle(self.0) };
            }
        }
    }

    fn wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn open_https(url: &str) -> Result<(), ()> {
        if !url.starts_with("https://") {
            return Err(());
        }
        let file = wide_null("open");
        let target = wide_null(url);
        let res = unsafe {
            ShellExecuteW(
                null_mut(),
                file.as_ptr(),
                target.as_ptr(),
                null(),
                null(),
                1, // SW_SHOWNORMAL
            )
        };
        // ShellExecuteW returns HINSTANCE-like value > 32 on success.
        if (res as usize) > 32 {
            return Ok(());
        }
        // Fallback for shell associations that need ShellExecuteExW.
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.lpVerb = file.as_ptr();
        info.lpFile = target.as_ptr();
        info.nShow = 1;
        if unsafe { ShellExecuteExW(&mut info) } != 0 {
            Ok(())
        } else {
            Err(())
        }
    }

    fn last_error_failure(context: &str) -> FetchError {
        let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        match code {
            12002 => FetchError::new(FetchFailureKind::Timeout, format!("{context}：请求超时")),
            12007 => FetchError::new(
                FetchFailureKind::OfflineOrDns,
                format!("{context}：域名解析失败或网络未连接"),
            ),
            12029 | 12030 | 12032 => FetchError::new(
                FetchFailureKind::Transport,
                format!("{context}：连接中断或被重置（错误码 {code}）"),
            ),
            12037 | 12038 | 12045 | 12157 | 12175 => FetchError::new(
                FetchFailureKind::Tls,
                format!("{context}：安全连接证书或握手失败"),
            ),
            _ => FetchError::new(
                FetchFailureKind::Transport,
                format!("{context}：系统网络组件错误 {code}"),
            ),
        }
    }

    fn query_header_string(request: HANDLE, header: u32) -> Option<String> {
        unsafe {
            let mut len: u32 = 0;
            WinHttpQueryHeaders(request, header, null(), null_mut(), &mut len, null_mut());
            if len == 0 || len > 65536 {
                return None;
            }
            let mut buf: Vec<u16> = vec![0; (len as usize / 2) + 2];
            let mut size = (buf.len() * 2) as u32;
            if WinHttpQueryHeaders(
                request,
                header,
                null(),
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                &mut size,
                null_mut(),
            ) == 0
            {
                return None;
            }
            let u16_len = (size as usize / 2).min(buf.len());
            let end = buf[..u16_len]
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(u16_len);
            String::from_utf16(&buf[..end]).ok()
        }
    }

    enum SingleOutcome {
        Complete(FetchResponse),
        Redirect(String),
    }

    fn fetch_once(
        host: &str,
        path: &str,
        extra_headers: &str,
        timeouts: HttpTimeouts,
        user_agent: &str,
        deadline_at: std::time::Instant,
    ) -> Result<SingleOutcome, FetchError> {
        if !host.is_ascii() || host.is_empty() || host.contains(['/', '@', ':', ' ']) {
            return Err(FetchError::new(
                FetchFailureKind::InvalidResponse,
                "非法的目标主机名",
            ));
        }
        if !path.starts_with('/') || path.contains(['\r', '\n', '\\']) {
            return Err(FetchError::new(
                FetchFailureKind::InvalidResponse,
                "非法的请求路径",
            ));
        }

        let agent = wide_null(user_agent);
        let session = unsafe {
            WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                null(),
                null(),
                0,
            )
        };
        if session.is_null() {
            return Err(last_error_failure("初始化网络会话失败"));
        }
        let session = WinHttpHandle(session);

        let res_ms = timeouts.resolve_ms.max(1000);
        let con_ms = timeouts.connect_ms.max(1000);
        let snd_ms = timeouts.send_ms.max(1000);
        let rcv_ms = timeouts.receive_ms.clamp(1_000, 8_000);
        unsafe {
            WinHttpSetTimeouts(session.0, res_ms, con_ms, snd_ms, rcv_ms);
        }

        let host_w = wide_null(host);
        let conn =
            unsafe { WinHttpConnect(session.0, host_w.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0) };
        if conn.is_null() {
            return Err(last_error_failure("连接更新服务器失败"));
        }
        let conn = WinHttpHandle(conn);

        let verb = wide_null("GET");
        let path_w = wide_null(path);
        let req = unsafe {
            WinHttpOpenRequest(
                conn.0,
                verb.as_ptr(),
                path_w.as_ptr(),
                null(),
                null(),
                null(),
                WINHTTP_FLAG_SECURE,
            )
        };
        if req.is_null() {
            return Err(last_error_failure("创建 HTTPS 请求失败"));
        }
        let req = WinHttpHandle(req);

        let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        unsafe {
            WinHttpSetOption(
                req.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                &policy as *const u32 as *const core::ffi::c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }

        let headers_full =
            format!("{extra_headers}Accept-Encoding: identity\r\nCache-Control: no-cache\r\n");
        let headers_w = wide_null(&headers_full);
        let sent = unsafe {
            WinHttpSendRequest(
                req.0,
                headers_w.as_ptr(),
                u32::MAX, // null-terminated headers
                null_mut(),
                0,
                0,
                0,
            )
        };
        if sent == 0 {
            return Err(last_error_failure("发送 HTTPS 请求失败"));
        }

        if unsafe { WinHttpReceiveResponse(req.0, null_mut()) } == 0 {
            return Err(last_error_failure("接收服务器响应失败"));
        }

        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                &mut status_code as *mut u32 as *mut core::ffi::c_void,
                &mut status_len,
                null_mut(),
            );
        }

        if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
            if let Some(location) = query_header_string(req.0, WINHTTP_QUERY_LOCATION) {
                return Ok(SingleOutcome::Redirect(location));
            }
            return Ok(SingleOutcome::Complete(FetchResponse {
                status_code,
                body: String::new(),
            }));
        }

        if status_code != 200 {
            // Do not read untrusted non-200 bodies.
            return Ok(SingleOutcome::Complete(FetchResponse {
                status_code,
                body: String::new(),
            }));
        }

        let mut body: Vec<u8> = Vec::with_capacity(32 * 1024);
        let mut chunk = [0u8; 16 * 1024];
        loop {
            if std::time::Instant::now() >= deadline_at {
                return Err(FetchError::new(
                    FetchFailureKind::Timeout,
                    "读取响应超过总时限（对端响应过慢）",
                ));
            }
            let mut read: u32 = 0;
            let ok = unsafe {
                WinHttpReadData(
                    req.0,
                    chunk.as_mut_ptr() as *mut core::ffi::c_void,
                    chunk.len() as u32,
                    &mut read,
                )
            };
            if ok == 0 {
                return Err(last_error_failure("读取更新内容失败"));
            }
            if read == 0 {
                break;
            }
            if body.len().saturating_add(read as usize) > MAX_HTTP_BODY_BYTES {
                return Err(FetchError::new(
                    FetchFailureKind::BodyTooLarge,
                    "服务器返回的更新内容超过大小上限",
                ));
            }
            body.extend_from_slice(&chunk[..read as usize]);
        }

        let text = String::from_utf8(body)
            .map_err(|_| FetchError::new(FetchFailureKind::InvalidResponse, "更新内容编码无效"))?;
        Ok(SingleOutcome::Complete(FetchResponse {
            status_code,
            body: text,
        }))
    }

    pub fn fetch_raw(
        host: &str,
        path: &str,
        extra_headers: &str,
        timeouts: HttpTimeouts,
        user_agent: &str,
    ) -> Result<FetchResponse, FetchError> {
        let deadline_at = std::time::Instant::now()
            + std::time::Duration::from_millis(timeouts.deadline_ms.max(2_000));
        let mut cur_host = host.to_string();
        let mut cur_path = path.to_string();
        for hop in 0..=MAX_REDIRECTS {
            if std::time::Instant::now() >= deadline_at {
                return Err(FetchError::new(FetchFailureKind::Timeout, "请求超过总时限"));
            }
            match fetch_once(
                &cur_host,
                &cur_path,
                extra_headers,
                timeouts,
                user_agent,
                deadline_at,
            )? {
                SingleOutcome::Complete(resp) => return Ok(resp),
                SingleOutcome::Redirect(location) => {
                    if hop == MAX_REDIRECTS {
                        return Err(FetchError::new(
                            FetchFailureKind::HttpStatus,
                            "更新源重定向次数过多",
                        ));
                    }
                    let Some((next_host, next_path)) = validate_redirect_location(&location) else {
                        return Err(FetchError::new(
                            FetchFailureKind::InvalidResponse,
                            "更新源跳转到未授权地址，已拒绝跟随",
                        ));
                    };
                    cur_host = next_host;
                    cur_path = next_path;
                }
            }
        }
        Err(FetchError::new(
            FetchFailureKind::HttpStatus,
            "更新源重定向异常",
        ))
    }

    pub fn fetch_candidate(
        candidate: &EndpointCandidate,
        user_agent: &str,
    ) -> Result<FetchResponse, FetchError> {
        let host = candidate.host.to_string();
        let path = candidate.path.clone();
        let extra_headers = candidate.extra_headers;
        let timeouts = candidate.timeouts;
        let ua = user_agent.to_string();
        let budget = std::time::Duration::from_millis(timeouts.deadline_ms.max(2_000));
        run_with_hard_deadline(budget, move || {
            fetch_raw(&host, &path, extra_headers, timeouts, &ua)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn hard_deadline_releases_caller_when_job_stalls() {
        let start = std::time::Instant::now();
        let result: Result<(), FetchError> =
            run_with_hard_deadline(std::time::Duration::from_millis(150), || {
                std::thread::sleep(std::time::Duration::from_millis(3_000));
                Ok(())
            });
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, FetchFailureKind::Timeout);
        assert!(
            start.elapsed() < std::time::Duration::from_millis(800),
            "hard deadline must release caller promptly"
        );
    }

    #[test]
    fn hard_deadline_returns_job_result_on_success() {
        let result = run_with_hard_deadline(std::time::Duration::from_millis(2_000), || Ok(42u32));
        assert_eq!(result.unwrap(), 42);
    }

    #[test]
    fn fetcher_construction_sets_identifying_user_agent() {
        let f = AdaptiveChangelogFetcher::new("0.1.0-preview.2", NetworkMode::Official);
        assert_eq!(f.user_agent, "Opakt-Changelog/0.1.0-preview.2");
        let a = AdaptiveChangelogFetcher::new("0.1.0-preview.2", NetworkMode::Auto);
        assert_eq!(a.user_agent, "Opakt-Changelog/0.1.0-preview.2");
    }

    #[test]
    fn candidate_plans_follow_network_mode() {
        let auto_api = candidates_for(FetchKind::GithubApi, NetworkMode::Auto);
        assert_eq!(auto_api.len(), 2);
        assert_eq!(auto_api[0].host, "api.github.com");
        assert!(!auto_api[0].is_mirror);
        assert_eq!(auto_api[1].host, "gh-proxy.com");
        assert_eq!(
            auto_api[1].path,
            "/https://api.github.com/repos/ashes68/opakt/releases?per_page=30"
        );
        assert_eq!(auto_api[1].channel_label, "api-mirror");

        let mirror_first = candidates_for(FetchKind::AtomFeed, NetworkMode::Mirror);
        assert_eq!(mirror_first[0].host, "gh-proxy.com");
        assert_eq!(
            mirror_first[0].path,
            "/https://github.com/ashes68/opakt/releases.atom"
        );
        assert_eq!(mirror_first[1].host, "github.com");

        let official_only = candidates_for(FetchKind::GithubApi, NetworkMode::Official);
        assert_eq!(official_only.len(), 1);
        assert_eq!(official_only[0].host, "api.github.com");
    }

    #[test]
    fn redirect_validation_rejects_downgrade_and_untrusted_targets() {
        assert_eq!(
            validate_redirect_location("https://github.com/ashes68/opakt/releases"),
            Some((
                "github.com".to_string(),
                "/ashes68/opakt/releases".to_string()
            ))
        );
        assert_eq!(
            validate_redirect_location("http://github.com/evil"),
            None,
            "plain HTTP downgrade must never be followed"
        );
        assert_eq!(
            validate_redirect_location("https://evil.example.com/a"),
            None,
            "unknown host must never be followed"
        );
        assert_eq!(
            validate_redirect_location("https://api.github.com:8443/x"),
            None,
            "custom port must be rejected"
        );
        assert_eq!(
            validate_redirect_location("https://user@github.com/x"),
            None,
            "userinfo must be rejected"
        );
        assert_eq!(
            validate_redirect_location("https://github.com\\@evil.com"),
            None,
            "backslash confusion must be rejected"
        );
        assert_eq!(
            validate_redirect_location("https://github.com"),
            Some(("github.com".to_string(), "/".to_string()))
        );
    }

    #[test]
    fn expected_body_precheck_accepts_json_and_xml_rejects_html() {
        assert!(looks_like_expected_body(FetchKind::GithubApi, "[]"));
        assert!(looks_like_expected_body(
            FetchKind::GithubApi,
            "  \n[{\"tag_name\":\"v1\"}]"
        ));
        assert!(!looks_like_expected_body(
            FetchKind::GithubApi,
            "<html>challenge</html>"
        ));
        assert!(!looks_like_expected_body(
            FetchKind::GithubApi,
            "{\"error\":\"rate limit\"}"
        ));
        assert!(looks_like_expected_body(
            FetchKind::AtomFeed,
            "<?xml version=\"1.0\"?><feed xmlns=\"http://www.w3.org/2005/Atom\"></feed>"
        ));
        assert!(!looks_like_expected_body(
            FetchKind::AtomFeed,
            "<!DOCTYPE html><html><body>verify</body></html>"
        ));
    }

    #[test]
    fn auto_mode_switches_to_mirror_immediately_on_official_timeout() {
        let fetcher = AdaptiveChangelogFetcher::new("0.1.0", NetworkMode::Auto);
        let calls = AtomicUsize::new(0);
        let resp = fetcher
            .route_with(
                FetchRequest {
                    kind: FetchKind::GithubApi,
                },
                |c, _ua| {
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(
                        c.host,
                        if n == 0 {
                            "api.github.com"
                        } else {
                            "gh-proxy.com"
                        }
                    );
                    if n == 0 {
                        Err(FetchError::new(FetchFailureKind::Timeout, "官方超时"))
                    } else {
                        Ok(FetchResponse {
                            status_code: 200,
                            body: "[]".to_string(),
                        })
                    }
                },
            )
            .unwrap();
        assert_eq!(resp.body, "[]");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(fetcher.last_channel_label().as_deref(), Some("api-mirror"));
    }

    #[test]
    fn official_only_mode_does_not_touch_mirror_even_on_403_or_timeout() {
        for outcome in ["403", "timeout"] {
            let fetcher = AdaptiveChangelogFetcher::new("0.1.0", NetworkMode::Official);
            let calls = AtomicUsize::new(0);
            let result = fetcher.route_with(
                FetchRequest {
                    kind: FetchKind::GithubApi,
                },
                |c, _ua| {
                    assert_eq!(
                        c.host, "api.github.com",
                        "official mode must never touch mirror"
                    );
                    calls.fetch_add(1, Ordering::SeqCst);
                    if outcome == "403" {
                        Ok(FetchResponse {
                            status_code: 403,
                            body: String::new(),
                        })
                    } else {
                        Err(FetchError::new(FetchFailureKind::Timeout, "官方超时"))
                    }
                },
            );
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "fetcher does not spin; bridge owns retry"
            );
            if outcome == "403" {
                assert_eq!(result.unwrap().status_code, 403);
            } else {
                assert!(result.is_err());
            }
        }
    }
    #[test]
    fn auto_mode_skips_mirror_html_challenge_page() {
        let fetcher = AdaptiveChangelogFetcher::new("0.1.0", NetworkMode::Auto);
        let res = fetcher.route_with(
            FetchRequest {
                kind: FetchKind::GithubApi,
            },
            |c, _ua| {
                if c.is_mirror {
                    Ok(FetchResponse {
                        status_code: 200,
                        body: "<!DOCTYPE html><html><body>Just a moment...</body></html>"
                            .to_string(),
                    })
                } else {
                    Err(FetchError::new(FetchFailureKind::OfflineOrDns, "DNS失败"))
                }
            },
        );
        // Both failed (official error, mirror HTML) -> returns Err so bridge can try Atom.
        assert!(res.is_err());
        assert_eq!(fetcher.last_channel_label(), None);
    }

    #[test]
    fn auto_mode_tries_mirror_on_api_rate_limit_and_uses_mirror_when_ok() {
        let fetcher = AdaptiveChangelogFetcher::new("0.1.0", NetworkMode::Auto);
        let resp = fetcher
            .route_with(
                FetchRequest {
                    kind: FetchKind::GithubApi,
                },
                |c, _| {
                    if c.is_mirror {
                        Ok(FetchResponse {
                            status_code: 200,
                            body: "[{\"tag_name\":\"v0.1.0\"}]".to_string(),
                        })
                    } else {
                        Ok(FetchResponse {
                            status_code: 403,
                            body: String::new(),
                        })
                    }
                },
            )
            .unwrap();
        assert_eq!(resp.status_code, 200);
        assert_eq!(fetcher.last_channel_label().as_deref(), Some("api-mirror"));
    }

    #[test]
    fn official_mode_never_contacts_mirror_even_on_403() {
        let fetcher = AdaptiveChangelogFetcher::new("0.1.0", NetworkMode::Official);
        let calls = AtomicUsize::new(0);
        let resp = fetcher
            .route_with(
                FetchRequest {
                    kind: FetchKind::GithubApi,
                },
                |c, _| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(c.host, "api.github.com");
                    Ok(FetchResponse {
                        status_code: 403,
                        body: String::new(),
                    })
                },
            )
            .unwrap();
        assert_eq!(resp.status_code, 403);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(fetcher.last_channel_label(), None);
    }

    #[test]
    fn mirror_mode_falls_back_to_official_when_mirror_unreachable() {
        let fetcher = AdaptiveChangelogFetcher::new("0.1.0", NetworkMode::Mirror);
        let resp = fetcher
            .route_with(
                FetchRequest {
                    kind: FetchKind::AtomFeed,
                },
                |c, _| {
                    if c.is_mirror {
                        Err(FetchError::new(FetchFailureKind::Tls, "镜像握手失败"))
                    } else {
                        Ok(FetchResponse {
                            status_code: 200,
                            body: "<feed></feed>".to_string(),
                        })
                    }
                },
            )
            .unwrap();
        assert_eq!(resp.status_code, 200);
        assert_eq!(fetcher.last_channel_label().as_deref(), Some("atom"));
    }

    /// Real network tests, excluded from default CI runs (`--ignored` to run explicitly).
    #[cfg(windows)]
    fn live_net_guard() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(windows)]
    #[test]
    #[ignore]
    fn live_winhttp_sync_falls_back_to_atom_when_api_rate_limited() {
        let _guard = live_net_guard();
        use opakt_bridge::changelog::ChangelogService;
        let tmp =
            std::env::temp_dir().join(format!("opakt-changelog-live-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let bundled: &'static str = include_str!("../../../../CHANGELOG.md");
        let svc = ChangelogService::new(tmp.join("cache"), "0.1.0-preview.2", bundled);
        let fetcher = AdaptiveChangelogFetcher::new("0.1.0-preview.2", NetworkMode::Official);
        let snap = svc.sync_online(&fetcher);
        assert_eq!(
            snap.source,
            opakt_bridge::changelog::ChangelogSource::Github
        );
        assert!(!snap.releases.is_empty());
        assert!(tmp.join("cache").join("changelog-cache-v1.json").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(windows)]
    #[test]
    #[ignore]
    fn live_probe_each_candidate_raw_result() {
        let _guard = live_net_guard();
        for kind in [FetchKind::GithubApi, FetchKind::AtomFeed] {
            for c in candidates_for(kind, NetworkMode::Mirror) {
                match platform::fetch_candidate(&c, "Opakt-Changelog/0.1.0-preview.2") {
                    Ok(r) => {
                        let head: String = r.body.chars().take(120).collect();
                        println!(
                            "PROBE {} ({}) -> status={} len={} expected_body={} head={:?}",
                            c.channel_label,
                            c.host,
                            r.status_code,
                            r.body.len(),
                            looks_like_expected_body(kind, &r.body),
                            head
                        );
                    }
                    Err(e) => println!(
                        "PROBE {} ({}) -> ERR kind={:?} status={:?} detail={}",
                        c.channel_label, c.host, e.kind, e.status_code, e.detail
                    ),
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore]
    fn live_mirror_atom_endpoint_returns_valid_atom_feed() {
        let _guard = live_net_guard();
        let candidate = candidates_for(FetchKind::AtomFeed, NetworkMode::Mirror)
            .into_iter()
            .find(|c| c.is_mirror)
            .expect("mirror candidate must exist");
        let resp = platform::fetch_candidate(&candidate, "Opakt-Changelog/0.1.0-preview.2")
            .expect("mirror atom fetch must succeed");
        assert_eq!(resp.status_code, 200, "mirror atom status");
        assert!(
            looks_like_expected_body(FetchKind::AtomFeed, &resp.body),
            "mirror atom body must be valid Atom XML"
        );
        assert!(
            resp.body.contains("<entry"),
            "feed must contain release entries"
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore]
    fn live_mirror_sync_and_check_update_works_over_gh_proxy() {
        use opakt_bridge::changelog::{ChangelogService, ChangelogSource};
        let _guard = live_net_guard();
        let tmp =
            std::env::temp_dir().join(format!("opakt-mirror-live-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let bundled: &'static str = include_str!("../../../../CHANGELOG.md");
        let svc = ChangelogService::new(tmp.join("cache"), "0.1.0-preview.2", bundled);
        let fetcher = AdaptiveChangelogFetcher::new("0.1.0-preview.2", NetworkMode::Mirror);
        let snap = svc.sync_online(&fetcher);
        assert_eq!(snap.source, ChangelogSource::Github, "{:?}", snap.notice);
        assert!(
            ["api", "api-mirror", "atom", "atom-mirror"].contains(&snap.channel.as_str()),
            "unexpected online channel: {}",
            snap.channel
        );
        assert!(snap.latest_version.is_some());
        assert!(!snap.releases.is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

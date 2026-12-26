//! Command-line `.pakt` opening and second-instance forwarding on Windows.
//!
//! Flow:
//! - Startup parses `.pakt` arguments and stores one pending path for the
//!   frontend to consume once as a backend-registered opaque `SelectionDto`.
//! - On Windows we also hold a per-user named mutex. A second process forwards
//!   the `.pakt` path via bounded `WM_COPYDATA` to the first instance's Tauri
//!   window (same executable path only) and exits, so double-clicking archives
//!   reuses the existing window instead of spawning duplicate WebView processes.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const COPYDATA_OPEN_PAKT_TAG: usize = 0x4F50_414B; // "OPAK"
const MAX_COPYDATA_BYTES: u32 = 32 * 1024;

pub fn is_pakt_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("pakt"))
        .unwrap_or(false)
        && path.is_file()
}

/// Extract the first `.pakt` file path from OS command-line arguments.
/// Skips argv[0] (executable) and flag-like arguments (`-...` / `--...`).
pub fn find_pakt_arg<I>(args: I) -> Option<PathBuf>
where
    I: IntoIterator<Item = OsString>,
{
    for arg in args.into_iter().skip(1) {
        let text = arg.to_string_lossy();
        if text.starts_with('-') || text.trim().is_empty() {
            continue;
        }
        let p = PathBuf::from(&arg);
        if is_pakt_file(&p) {
            return Some(p);
        }
    }
    None
}

pub fn encode_open_path_payload(path: &Path) -> Option<Vec<u8>> {
    if !path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("pakt"))?
    {
        return None;
    }
    let s = path.to_str()?;
    if s.is_empty() || s.contains('\0') {
        return None;
    }
    let mut bytes: Vec<u8> = Vec::with_capacity(s.len() * 2 + 2);
    for u in s.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    if bytes.len() > MAX_COPYDATA_BYTES as usize {
        return None;
    }
    Some(bytes)
}

pub fn decode_open_path_payload(bytes: &[u8]) -> Option<PathBuf> {
    if bytes.len() < 2
        || bytes.len() > MAX_COPYDATA_BYTES as usize
        || !bytes.len().is_multiple_of(2)
    {
        return None;
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let mut end = units.len();
    while end > 0 && units[end - 1] == 0 {
        end -= 1;
    }
    let trimmed = &units[..end];
    if trimmed.is_empty() || trimmed.contains(&0) {
        return None;
    }
    let text = String::from_utf16(trimmed).ok()?;
    let path = PathBuf::from(text);
    if !path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("pakt"))?
    {
        return None;
    }
    Some(path)
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ptr::null;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::time::Duration;
    use windows_sys::core::PWSTR;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM,
    };
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        SendMessageTimeoutW, ShowWindow, SMTO_ABORTIFHUNG, SW_RESTORE, WM_COPYDATA,
    };

    const MUTEX_NAME: &str = r"Local\io.github.ashes68.opakt.SingleInstance.v1";
    static MUTEX_KEEPALIVE: AtomicIsize = AtomicIsize::new(0);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn normalize_fs_path(raw: &str) -> String {
        let p = raw.trim().trim_matches('\0');
        let stripped = p.strip_prefix(r"\\?\").unwrap_or(p);
        stripped.replace('/', "\\").to_ascii_lowercase()
    }

    fn process_image_path(pid: u32) -> Option<String> {
        if pid == 0 {
            return None;
        }
        unsafe {
            let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if proc.is_null() {
                return None;
            }
            let mut buf: Vec<u16> = vec![0; 1024];
            let mut len: u32 = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(proc, 0, buf.as_mut_ptr() as PWSTR, &mut len);
            CloseHandle(proc);
            if ok == 0 || len == 0 {
                return None;
            }
            String::from_utf16(buf.get(..len as usize)?).ok()
        }
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        // SAFETY: lparam points to a valid Vec<HWND> supplied to EnumWindows.
        unsafe {
            let out = &mut *(lparam as *mut Vec<HWND>);
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let mut class_buf = [0u16; 64];
            let n = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
            if n <= 0 {
                return 1;
            }
            let class = String::from_utf16_lossy(&class_buf[..n as usize]);
            if class != "Tauri Window" {
                return 1;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == 0 || pid == GetCurrentProcessId() {
                return 1;
            }
            out.push(hwnd);
            1
        }
    }

    pub fn find_first_instance_window() -> Option<HWND> {
        let mut list: Vec<HWND> = Vec::new();
        unsafe {
            EnumWindows(Some(enum_proc), &mut list as *mut Vec<HWND> as LPARAM);
        }
        let expected_exe = std::env::current_exe()
            .ok()
            .map(|p| normalize_fs_path(&p.to_string_lossy()))?;
        list.into_iter().find(|&hwnd| unsafe {
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            process_image_path(pid)
                .map(|p| normalize_fs_path(&p) == expected_exe)
                .unwrap_or(false)
        })
    }

    /// Returns `true` when another instance already runs and this process should exit.
    pub fn acquire_or_forward_second_instance(pending_path: Option<&Path>) -> bool {
        let name = wide(MUTEX_NAME);
        unsafe {
            SetLastError(0);
            let h = CreateMutexW(null(), 0, name.as_ptr());
            if h.is_null() {
                return false;
            }
            let err = GetLastError();
            if err != ERROR_ALREADY_EXISTS {
                // First instance: keep handle alive for entire process lifetime.
                MUTEX_KEEPALIVE.store(h as isize, Ordering::SeqCst);
                return false;
            }
            // Another instance holds the mutex; close our extra handle.
            CloseHandle(h);
        }

        // Poll briefly in case the first instance is still creating its window.
        for attempt in 0..25 {
            if let Some(hwnd) = find_first_instance_window() {
                let mut forwarded_ok = true;
                if let Some(path) = pending_path.filter(|p| p.is_file()) {
                    if let Some(payload) = encode_open_path_payload(path) {
                        let mut bytes = payload.clone();
                        let cds = COPYDATASTRUCT {
                            dwData: COPYDATA_OPEN_PAKT_TAG,
                            cbData: bytes.len() as u32,
                            lpData: bytes.as_mut_ptr() as *mut std::ffi::c_void,
                        };
                        let mut result: usize = 0;
                        let rc = unsafe {
                            SendMessageTimeoutW(
                                hwnd,
                                WM_COPYDATA,
                                hwnd as usize,
                                &cds as *const COPYDATASTRUCT as isize,
                                SMTO_ABORTIFHUNG,
                                3000,
                                &mut result,
                            )
                        };
                        forwarded_ok = rc != 0;
                    }
                }
                // Bring first instance forward only if minimized (never unmaximize).
                unsafe {
                    if IsIconic(hwnd) != 0 {
                        ShowWindow(hwnd, SW_RESTORE);
                    }
                }
                if forwarded_ok {
                    return true;
                }
            }
            std::thread::sleep(Duration::from_millis(if attempt < 5 { 60 } else { 100 }));
        }
        false
    }

    /// Called from the main window subclass proc. Copies and validates payload
    /// inside the message handler (pointer lifetime valid only during call).
    pub fn path_from_wm_copydata(lparam: isize) -> Option<PathBuf> {
        if lparam == 0 {
            return None;
        }
        unsafe {
            let cds = &*(lparam as *const COPYDATASTRUCT);
            if cds.dwData != COPYDATA_OPEN_PAKT_TAG || cds.lpData.is_null() {
                return None;
            }
            if cds.cbData < 2 || cds.cbData > MAX_COPYDATA_BYTES || !cds.cbData.is_multiple_of(2) {
                return None;
            }
            let raw = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
            let path = decode_open_path_payload(raw)?;
            is_pakt_file(&path).then_some(path)
        }
    }

    pub fn focus_hwnd_if_needed(hwnd: HWND) {
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
        }
    }
}

#[cfg(windows)]
pub use win::{acquire_or_forward_second_instance, focus_hwnd_if_needed, path_from_wm_copydata};

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_pakt(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("opakt-open-{tag}-{nanos}.pakt"))
    }

    #[test]
    fn finds_pakt_arg_skipping_flags_and_missing_files() {
        let existing = temp_pakt("arg");
        std::fs::write(&existing, b"test").unwrap();

        let args = vec![
            OsString::from("opakt.exe"),
            OsString::from("--remote-debugging-port=9229"),
            OsString::from("C:\\nonexistent\\missing.pakt"),
            existing.clone().into_os_string(),
            OsString::from("second.pakt"),
        ];
        let found = find_pakt_arg(args).unwrap();
        assert_eq!(found, existing);

        assert!(find_pakt_arg(vec![OsString::from("opakt.exe")]).is_none());
        assert!(
            find_pakt_arg(vec![OsString::from("opakt.exe"), OsString::from("--pick"),]).is_none()
        );

        let _ = std::fs::remove_file(&existing);
    }

    #[test]
    fn payload_roundtrip_supports_unicode_and_case() {
        let p = PathBuf::from("C:\\用户\\测试归档.PAKT");
        let encoded = encode_open_path_payload(&p).unwrap();
        let decoded = decode_open_path_payload(&encoded).unwrap();
        assert_eq!(decoded, p);
    }

    #[test]
    fn payload_rejects_non_pakt_and_malformed_bytes() {
        assert!(encode_open_path_payload(Path::new("C:\\evil.bat")).is_none());
        assert!(decode_open_path_payload(&[]).is_none());
        assert!(decode_open_path_payload(&[0]).is_none(), "odd byte count");
        assert!(decode_open_path_payload(&vec![0u8; MAX_COPYDATA_BYTES as usize + 2]).is_none());

        let mut evil = Vec::new();
        for u in "C:\\test.bat\0\0".encode_utf16() {
            evil.extend_from_slice(&u.to_le_bytes());
        }
        assert!(decode_open_path_payload(&evil).is_none());

        // Lone surrogate 0xD800 is invalid UTF-16.
        let bad_utf16 = [0x00u8, 0xD8];
        assert!(decode_open_path_payload(&bad_utf16).is_none());
    }
}

//! Custom window chrome: frameless window controls and rounded corners.
//!
//! Window controls invoke custom Rust commands (no frontend capability ACL widening).
//! On Windows:
//! - `tauri.conf.json` sets `decorations: false` so tao handles `WM_NCCALCSIZE` by
//!   removing the non-client caption area (client area covers the window) and clamps
//!   maximized client bounds to `rcWork` (never covers taskbar / auto-hide bar), and
//!   tao already handles four-edge resize hit-testing. Keeping `WS_CAPTION` style in
//!   tao's approach also preserves native DWM drop shadow and window animations.
//! - Maximize / restore use synchronous `ShowWindow(SW_MAXIMIZE / SW_RESTORE)` +
//!   `IsZoomed` because tao 0.38's async `set_maximized` rewrites `GWL_STYLE` with
//!   `SWP_FRAMECHANGED` right after `SW_MAXIMIZE` and leaves the outer rect unrestored
//!   on undecorated windows, and the async post makes `is_maximized()` return stale state.
//!   Tao's own `WM_SIZE` handler syncs its internal MAXIMIZED flag from real OS state.
//! - Rounded corners use native DWM `DWMWA_WINDOW_CORNER_PREFERENCE` when the OS
//!   supports it (Windows 11), detected by checking the DWM call's HRESULT.
//! - On Windows 10 (where DWM corner preference is unsupported), corners are
//!   clipped with a Win32 `SetWindowRgn` round-rect region. No transparent WebView2
//!   compositing is required (avoids WebView2 alpha/black-screen pitfalls), and
//!   maximized windows clear the region to fill the work area with square corners.

use tauri::WebviewWindow;

const CLOSE_ERROR: &str = "WINDOW_CHROME_FAILED";

fn map_err<E: std::fmt::Display>(err: E) -> String {
    format!("{CLOSE_ERROR}: {err}")
}

#[tauri::command]
pub fn opakt_window_minimize(window: WebviewWindow) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        imp::minimize(&window)
    }
    #[cfg(not(target_os = "windows"))]
    {
        window.minimize().map_err(map_err)
    }
}

#[tauri::command]
pub fn opakt_window_toggle_maximize(window: WebviewWindow) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    {
        imp::toggle_maximize(&window)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let maximized = window.is_maximized().map_err(map_err)?;
        if maximized {
            window.unmaximize().map_err(map_err)?;
        } else {
            window.maximize().map_err(map_err)?;
        }
        window.is_maximized().map_err(map_err)
    }
}

#[tauri::command]
pub fn opakt_window_is_maximized(window: WebviewWindow) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    {
        imp::is_maximized(&window)
    }
    #[cfg(not(target_os = "windows"))]
    {
        window.is_maximized().map_err(map_err)
    }
}

#[tauri::command]
pub fn opakt_window_close(window: WebviewWindow) -> Result<(), String> {
    window.close().map_err(map_err)
}

#[tauri::command]
pub fn opakt_window_start_dragging(window: WebviewWindow) -> Result<(), String> {
    window.start_dragging().map_err(map_err)
}

#[cfg(target_os = "windows")]
mod imp {
    use super::*;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    use std::sync::{LazyLock, Mutex, OnceLock};
    use tauri::{AppHandle, Emitter, Manager};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        CreateRectRgn, CreateRoundRectRgn, DeleteObject, GetRgnBox, GetWindowRgn, SetWindowRgn,
    };
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, DefWindowProcW, GetWindowRect, IsZoomed, PostMessageW, SetWindowLongPtrW,
        ShowWindow, GWLP_WNDPROC, NCCALCSIZE_PARAMS, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, WM_APP,
        WM_COPYDATA, WM_DPICHANGED, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCDESTROY, WM_SIZE,
        WM_STYLECHANGED, WM_WINDOWPOSCHANGED,
    };

    const SIZE_MINIMIZED: WPARAM = 1;
    /// Coalesced deferred shape reconciliation message, posted to the tail of the main
    /// thread's message queue after all size/style/position transitions have settled.
    const WM_OPAKT_SYNC_SHAPE: u32 = WM_APP + 0x52;

    type RawWndProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;
    type WndProcTable = HashMap<usize, RawWndProc>;

    // Corner radius in logical (96 DPI) pixels: compact, understated rounding.
    const LOGICAL_CORNER_RADIUS: i32 = 8;

    static OLD_WNDPROCS: LazyLock<Mutex<WndProcTable>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    static APPLYING_REGION: AtomicBool = AtomicBool::new(false);
    static SHAPE_SYNC_PENDING: AtomicBool = AtomicBool::new(false);
    // 0 = not probed yet, 1 = DWM corner preference supported (Win11+), 2 = GDI region (Win10).
    static CORNER_BACKEND: AtomicU8 = AtomicU8::new(0);
    static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();

    fn handle_external_open(hwnd: HWND, path: std::path::PathBuf) {
        crate::file_open::focus_hwnd_if_needed(hwnd);
        let Some(app) = APP_HANDLE.get() else {
            return;
        };
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
        let service = {
            let state = app.state::<crate::AppState>();
            state.service_arc()
        };
        if let Ok(selection) = service.register_selection(path) {
            let _ = app.emit("opakt-open-file", selection);
        }
    }

    pub fn setup_window_chrome(window: &WebviewWindow) -> Result<(), String> {
        let _ = APP_HANDLE.set(window.app_handle().clone());
        let hwnd = window.hwnd().map_err(map_err)?.0 as HWND;
        if hwnd.is_null() {
            return Err("WINDOW_CHROME_FAILED: null hwnd".to_string());
        }
        unsafe {
            let prev_raw =
                SetWindowLongPtrW(hwnd, GWLP_WNDPROC, chrome_wnd_proc as *const () as isize);
            if prev_raw == 0 {
                return Err("WINDOW_CHROME_FAILED: SetWindowLongPtrW failed".to_string());
            }
            let prev: RawWndProc = std::mem::transmute(prev_raw);
            if let Some(map) = OLD_WNDPROCS.lock().ok().as_deref_mut() {
                map.insert(hwnd as usize, prev);
            }
            apply_shape(hwnd, is_maximized_hwnd(hwnd));
        }
        Ok(())
    }

    unsafe extern "system" fn chrome_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_NCDESTROY {
            // Restore original window procedure before chaining to it, and drop caches.
            SHAPE_SYNC_PENDING.store(false, Ordering::Relaxed);
            let prev = OLD_WNDPROCS
                .lock()
                .ok()
                .and_then(|mut map| map.remove(&(hwnd as usize)));
            if let Ok(mut map) = OLD_WNDPROCS.lock() {
                map.remove(&(hwnd as usize));
            }
            return match prev {
                Some(p) => {
                    unsafe {
                        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, p as *const () as isize);
                    }
                    unsafe { CallWindowProcW(Some(p), hwnd, msg, wparam, lparam) }
                }
                None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            };
        }

        let prev = OLD_WNDPROCS
            .lock()
            .ok()
            .and_then(|map| map.get(&(hwnd as usize)).copied());

        // Handle our deferred shape sync BEFORE chaining (and never chain this custom msg
        // to tao if unhandled). Running after CallWindowProcW's turn — from a posted message
        // — avoids nested SetWindowRgn calls during tao's own WM_SIZE/WM_NCCALCSIZE handling.
        if msg == WM_OPAKT_SYNC_SHAPE {
            SHAPE_SYNC_PENDING.store(false, Ordering::Relaxed);
            apply_shape(hwnd, is_maximized_hwnd(hwnd));
            return 0;
        }

        // Second instance forwards a validated `.pakt` path via WM_COPYDATA.
        if msg == WM_COPYDATA {
            if let Some(path) = crate::file_open::path_from_wm_copydata(lparam) {
                handle_external_open(hwnd, path);
            }
            return 1;
        }

        let ret = match prev {
            Some(p) => unsafe { CallWindowProcW(Some(p), hwnd, msg, wparam, lparam) },
            None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        };

        // Align non-maximized client rect with the exact window rect: tao's borderless
        // WM_NCCALCSIZE otherwise subtracts 8px invisible frame insets on left/right/bottom
        // (MARKER_UNDECORATED_SHADOW) while WM_NCHITTEST and our rounded SetWindowRgn use
        // GetWindowRect, which would slice the rounded corners through a grey NC band.
        // Returning 0 makes the client area equal rgrc[0]; maximize keeps tao's rcWork.
        if msg == WM_NCCALCSIZE && wparam != 0 && lparam != 0 && !is_maximized_hwnd(hwnd) {
            let mut wr = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if unsafe { GetWindowRect(hwnd, &mut wr) } != 0 {
                unsafe {
                    let params = &mut *(lparam as *mut NCCALCSIZE_PARAMS);
                    params.rgrc[0] = wr;
                }
                return 0;
            }
        }

        match msg {
            WM_SIZE => {
                if wparam != SIZE_MINIMIZED {
                    schedule_shape_sync(hwnd);
                }
            }
            WM_STYLECHANGED | WM_WINDOWPOSCHANGED | WM_DPICHANGED | WM_NCACTIVATE => {
                schedule_shape_sync(hwnd);
            }
            _ => {}
        }

        ret
    }

    /// Run a window-geometry mutation on the window's owning (main) thread and wait for it.
    ///
    /// Calling `ShowWindow` from a Tauri IPC worker thread posts an asynchronous cross-thread
    /// request, so reading window geometry immediately afterwards races the transition. tao's
    /// `window.maximize()` is also avoided because its `set_window_flags` diff resets frame bounds
    /// on borderless windows. Same-thread `ShowWindow` runs maximize/restore synchronously.
    fn on_main_thread<T, F>(window: &WebviewWindow, f: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        window
            .run_on_main_thread(move || {
                let _ = tx.send(f());
            })
            .map_err(map_err)?;
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| format!("WINDOW_CHROME_FAILED: main-thread sync failed: {e}"))
    }

    pub fn minimize(window: &WebviewWindow) -> Result<(), String> {
        let hwnd = window.hwnd().map_err(map_err)?.0 as usize;
        on_main_thread(window, move || unsafe {
            ShowWindow(hwnd as HWND, SW_MINIMIZE);
        })
    }

    pub fn toggle_maximize(window: &WebviewWindow) -> Result<bool, String> {
        let hwnd = window.hwnd().map_err(map_err)?.0 as usize;
        on_main_thread(window, move || unsafe {
            let hwnd = hwnd as HWND;
            if IsZoomed(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            } else {
                ShowWindow(hwnd, SW_MAXIMIZE);
            }
            let maximized = IsZoomed(hwnd) != 0;
            apply_shape(hwnd, maximized);
            schedule_shape_sync(hwnd);
            maximized
        })
    }

    pub fn is_maximized(window: &WebviewWindow) -> Result<bool, String> {
        // Also reconcile window corner clipping on the owning thread. The frontend calls
        // this after every maximize/restore button click and window resize.
        let hwnd = window.hwnd().map_err(map_err)?.0 as usize;
        on_main_thread(window, move || unsafe {
            let hwnd = hwnd as HWND;
            let maximized = IsZoomed(hwnd) != 0;
            apply_shape(hwnd, maximized);
            schedule_shape_sync(hwnd);
            maximized
        })
    }

    fn schedule_shape_sync(hwnd: HWND) {
        if !SHAPE_SYNC_PENDING.swap(true, Ordering::Relaxed) {
            unsafe {
                if PostMessageW(hwnd, WM_OPAKT_SYNC_SHAPE, 0, 0) == 0 {
                    SHAPE_SYNC_PENDING.store(false, Ordering::Relaxed);
                }
            }
        }
    }

    fn is_maximized_hwnd(hwnd: HWND) -> bool {
        unsafe { IsZoomed(hwnd) != 0 }
    }

    fn apply_shape(hwnd: HWND, maximized: bool) {
        if APPLYING_REGION.load(Ordering::Relaxed) {
            return;
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return;
        }
        let w = (rect.right - rect.left).max(1);
        let h = (rect.bottom - rect.top).max(1);

        let mut backend = CORNER_BACKEND.load(Ordering::Relaxed);
        if backend == 0 {
            backend = if probe_dwm_corner_support(hwnd) { 1 } else { 2 };
            CORNER_BACKEND.store(backend, Ordering::Relaxed);
        }

        if backend == 1 {
            // Windows 11 native DWM rounding (DWM handles square corners on maximize too,
            // but we set DONOTROUND explicitly to be deterministic).
            let pref: i32 = if maximized {
                DWMWCP_DONOTROUND
            } else {
                DWMWCP_ROUND
            };
            unsafe {
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                    &pref as *const i32 as *const c_void,
                    std::mem::size_of::<i32>() as u32,
                );
            }
            return;
        }

        // Windows 10: SetWindowRgn clipping. Verify the ACTUAL current window region rather
        // than trusting cached intent, because tao's `SetWindowPos(SWP_FRAMECHANGED)` on
        // maximize/restore resets the window region to NULL after WM_SIZE handling.
        unsafe {
            const COMPLEXREGION: i32 = 3; // rounded rect -> complex region
            let mut probe_box = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            let probe = CreateRectRgn(0, 0, 1, 1);
            if probe.is_null() {
                return;
            }
            let rgn_type = GetWindowRgn(hwnd, probe);
            let current_ok = if maximized {
                // 0 (ERROR from GetWindowRgn) = window currently has no clipping region.
                rgn_type == 0
            } else if rgn_type != COMPLEXREGION {
                false
            } else {
                let box_type = GetRgnBox(probe, &mut probe_box);
                box_type != 0
                    && (probe_box.right - probe_box.left) == w
                    && (probe_box.bottom - probe_box.top) == h
            };
            DeleteObject(probe);

            if current_ok {
                return;
            }

            APPLYING_REGION.store(true, Ordering::Relaxed);
            if maximized {
                // NULL region clears clipping -> full square work-area rectangle.
                let _ = SetWindowRgn(hwnd, std::ptr::null_mut(), 1);
            } else {
                let dpi = GetDpiForWindow(hwnd);
                let scale_dpi = if dpi == 0 { 96 } else { dpi } as i64;
                let radius = (((LOGICAL_CORNER_RADIUS as i64 * scale_dpi) + 48) / 96).max(2) as i32;
                let diameter = radius * 2;
                // CreateRoundRectRgn right/bottom bounds are exclusive -> w + 1, h + 1.
                let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, diameter, diameter);
                if !rgn.is_null() {
                    // On success, ownership of rgn transfers to the OS (do NOT DeleteObject).
                    if SetWindowRgn(hwnd, rgn, 1) == 0 {
                        DeleteObject(rgn);
                    }
                }
            }
            APPLYING_REGION.store(false, Ordering::Relaxed);
        }
    }

    fn probe_dwm_corner_support(hwnd: HWND) -> bool {
        let pref: i32 = DWMWCP_ROUND;
        let hr = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                &pref as *const i32 as *const c_void,
                std::mem::size_of::<i32>() as u32,
            )
        };
        hr >= 0
    }
}

/// Install the native rounded-corner frame handler on the main window at startup.
pub fn setup_main_window(window: &WebviewWindow) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        imp::setup_window_chrome(window).map_err(map_err)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
        Ok(())
    }
}

use opakt_bridge::changelog::{
    validate_external_https_url, ChangelogService, ChangelogSnapshotDto,
};
use opakt_bridge::{
    parse_create_spec, BridgeError, CapabilitiesDto, CreateArchiveDto, DestinationDto,
    EntryPageDto, ExtractAnyDto, ExtractArchiveDto, ExtractFailureDto, OpaktService,
    OpenArchiveDto, OpenSessionDto, OperationEventDto, PackArchiveDto, PackOptionsDto,
    PackOutputDto, PackSourceDto, ProbeArchiveDto, SelectionDto, VerifyAnyDto, VerifyArchiveDto,
    OPERATION_EVENT_NAME,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;

mod changelog_http;
mod file_assoc;
mod file_open;
mod settings;
mod window_chrome;

/// Independent state holder for release notes (kept separate from `AppState` so archive state stays untouched).
pub struct ChangelogState(pub Arc<ChangelogService>);

/// Persisted desktop settings (network routing mode).
pub struct SettingsState(pub Arc<settings::SettingsStore>);

/// Startup command-line `.pakt` path awaiting one-shot consumption by frontend.
pub struct PendingOpenState(Mutex<Option<PathBuf>>);

const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(120);

#[derive(Clone, Default)]
pub struct AppState {
    service: Arc<OpaktService>,
}

impl AppState {
    pub(crate) fn service_arc(&self) -> Arc<OpaktService> {
        self.service.clone()
    }
}

struct ThrottleState {
    phase: Option<String>,
    last_emit: Instant,
    emitted_any: bool,
}

struct ProgressEmitter {
    app: AppHandle,
    throttle: Mutex<ThrottleState>,
}

impl ProgressEmitter {
    fn new(app: AppHandle) -> Self {
        Self {
            app,
            throttle: Mutex::new(ThrottleState {
                phase: None,
                last_emit: Instant::now(),
                emitted_any: false,
            }),
        }
    }

    fn emit(&self, event: OperationEventDto) {
        let should_emit = match self.throttle.lock() {
            Ok(mut state) => {
                let is_started = event.phase.is_none();
                let phase_changed = state.phase != event.phase;
                let complete = event
                    .total_bricks
                    .is_some_and(|total| total > 0 && event.completed_bricks >= total)
                    || event
                        .total_bytes
                        .is_some_and(|total| total > 0 && event.processed_bytes >= total);
                let due = state.last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL;
                let emit = !state.emitted_any || is_started || phase_changed || complete || due;
                if emit {
                    state.phase = event.phase.clone();
                    state.last_emit = Instant::now();
                    state.emitted_any = true;
                }
                emit
            }
            Err(_) => true,
        };
        if should_emit {
            let _ = self.app.emit(OPERATION_EVENT_NAME, event);
        }
    }
}

fn progress_observer(app: AppHandle) -> impl Fn(OperationEventDto) + Send + Sync + 'static {
    let emitter = ProgressEmitter::new(app);
    move |event| emitter.emit(event)
}

async fn run_service<T, F>(service: Arc<OpaktService>, call: F) -> Result<T, BridgeError>
where
    T: Send + 'static,
    F: FnOnce(&OpaktService) -> Result<T, BridgeError> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(move || call(&service))
        .await
        .map_err(|_| BridgeError::internal())?
}

#[tauri::command]
async fn opakt_capabilities(state: State<'_, AppState>) -> Result<CapabilitiesDto, BridgeError> {
    Ok(state.service.capabilities())
}

#[tauri::command]
async fn opakt_pick_archive(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<SelectionDto>, BridgeError> {
    let dialog_app = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        dialog_app
            .dialog()
            .file()
            .add_filter(
                "支持的压缩包",
                &[
                    "pakt", "zip", "7z", "tar", "gz", "xz", "zst", "bz2", "tgz", "txz", "tzst",
                    "tbz2", "tbz",
                ],
            )
            .add_filter("PAKT 归档", &["pakt"])
            .add_filter("ZIP 归档", &["zip"])
            .add_filter("7z 归档", &["7z"])
            .add_filter(
                "TAR 归档",
                &[
                    "tar", "gz", "xz", "zst", "bz2", "tgz", "txz", "tzst", "tbz2", "tbz",
                ],
            )
            .blocking_pick_file()
    })
    .await
    .map_err(|_| BridgeError::internal())?;

    let Some(file_path) = picked else {
        return Ok(None);
    };
    let path = file_path
        .into_path()
        .map_err(|_| BridgeError::invalid_selection())?;
    let service = state.service.clone();
    let selection = run_service(service, move |service| service.register_selection(path)).await?;
    Ok(Some(selection))
}

#[tauri::command]
async fn opakt_pick_destination(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<DestinationDto>, BridgeError> {
    #[cfg(desktop)]
    {
        let dialog_app = app.clone();
        let picked = tauri::async_runtime::spawn_blocking(move || {
            dialog_app.dialog().file().blocking_pick_folder()
        })
        .await
        .map_err(|_| BridgeError::internal())?;

        let Some(folder_path) = picked else {
            return Ok(None);
        };
        let path = folder_path
            .into_path()
            .map_err(|_| BridgeError::invalid_destination())?;
        let service = state.service.clone();
        let destination =
            run_service(service, move |service| service.register_destination(path)).await?;
        Ok(Some(destination))
    }
    #[cfg(mobile)]
    {
        // tauri-plugin-dialog 2.9 的 blocking_pick_folder / pick_folder 均为 #[cfg(desktop)]，
        // 移动端选目录需 SAF 目录树授权或 iOS 文档协调器；未接入前明确报错，不伪装成用户取消。
        let _ = (app, state);
        Err(BridgeError {
            code: "INVALID_DESTINATION".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "当前平台尚未接入目录树授权选择器（SAF / 文档提供器），请先在桌面端执行提取。"
                .to_string(),
            conflict_rel_paths: Vec::new(),
        })
    }
}

#[tauri::command]
async fn opakt_probe_archive(
    selection_id: String,
    state: State<'_, AppState>,
) -> Result<ProbeArchiveDto, BridgeError> {
    let service = state.service.clone();
    run_service(service, move |service| service.probe_archive(&selection_id)).await
}

#[tauri::command]
async fn opakt_open_archive(
    selection_id: String,
    password: Option<String>,
    state: State<'_, AppState>,
) -> Result<OpenArchiveDto, BridgeError> {
    let service = state.service.clone();
    run_service(service, move |service| {
        service.open_archive(&selection_id, password)
    })
    .await
}

#[tauri::command]
async fn opakt_verify_archive(
    selection_id: String,
    password: Option<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<VerifyArchiveDto, BridgeError> {
    let observer = progress_observer(app);
    let service = state.service.clone();
    run_service(service, move |service| {
        service.verify_archive_controlled(&selection_id, password, observer)
    })
    .await
}

#[tauri::command]
async fn opakt_extract_archive(
    selection_id: String,
    password: Option<String>,
    destination_id: String,
    members: Vec<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ExtractArchiveDto, ExtractFailureDto> {
    let observer = progress_observer(app);
    let service = state.service.clone();
    tauri::async_runtime::spawn_blocking(move || {
        service.extract_archive_controlled(
            &selection_id,
            password,
            &destination_id,
            members,
            observer,
        )
    })
    .await
    .map_err(|_| ExtractFailureDto::empty(BridgeError::internal()))?
}

#[tauri::command]
fn opakt_cancel_operation(
    operation_id: String,
    state: State<'_, AppState>,
) -> Result<bool, BridgeError> {
    state.service.cancel_operation(&operation_id)
}

// ---------------------------------------------------------------------------
// P0-D 多格式统一命令（ZIP / TAR 家族 / 7z / Pakt）
// ---------------------------------------------------------------------------

#[tauri::command]
async fn opakt_open_archive_session(
    selection_id: String,
    password: Option<String>,
    state: State<'_, AppState>,
) -> Result<OpenSessionDto, BridgeError> {
    let service = state.service.clone();
    run_service(service, move |service| {
        service.open_archive_session(&selection_id, password)
    })
    .await
}

#[tauri::command]
async fn opakt_list_entries_page(
    session_id: String,
    offset: usize,
    limit: usize,
    search_query: Option<String>,
    state: State<'_, AppState>,
) -> Result<EntryPageDto, BridgeError> {
    let service = state.service.clone();
    run_service(service, move |service| {
        service.list_entries_page(&session_id, offset, limit, search_query)
    })
    .await
}

#[tauri::command]
async fn opakt_close_archive_session(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<bool, BridgeError> {
    let service = state.service.clone();
    run_service(service, move |service| {
        service.close_archive_session(&session_id)
    })
    .await
}

#[tauri::command]
async fn opakt_verify_archive_any(
    selection_id: String,
    password: Option<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<VerifyAnyDto, BridgeError> {
    let observer = progress_observer(app);
    let service = state.service.clone();
    run_service(service, move |service| {
        service.verify_archive_any_controlled(&selection_id, password, observer)
    })
    .await
}

#[tauri::command]
async fn opakt_extract_archive_any(
    selection_id: String,
    password: Option<String>,
    destination_id: String,
    members: Vec<String>,
    conflict: Option<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ExtractAnyDto, ExtractFailureDto> {
    let observer = progress_observer(app);
    let service = state.service.clone();
    let conflict = conflict.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        service.extract_archive_any_controlled(
            &selection_id,
            password,
            &destination_id,
            members,
            &conflict,
            observer,
        )
    })
    .await
    .map_err(|_| ExtractFailureDto::empty(BridgeError::internal()))?
}

#[tauri::command]
async fn opakt_create_archive(
    source_ids: Vec<String>,
    output_id: String,
    spec: serde_json::Value,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<CreateArchiveDto, BridgeError> {
    let parsed = parse_create_spec(&spec)?;
    let observer = progress_observer(app);
    let service = state.service.clone();
    run_service(service, move |service| {
        service.create_archive_controlled(&source_ids, &output_id, &parsed, observer)
    })
    .await
}
#[tauri::command]
async fn opakt_pick_pack_files(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<PackSourceDto>, BridgeError> {
    #[cfg(desktop)]
    {
        let dialog_app = app.clone();
        let picked = tauri::async_runtime::spawn_blocking(move || {
            dialog_app.dialog().file().blocking_pick_files()
        })
        .await
        .map_err(|_| BridgeError::internal())?;
        let Some(files) = picked else {
            return Ok(Vec::new());
        };
        let mut paths = Vec::with_capacity(files.len());
        for f in files {
            paths.push(
                f.into_path()
                    .map_err(|_| BridgeError::invalid_pack_source())?,
            );
        }
        let service = state.service.clone();
        run_service(service, move |service| {
            let mut out = Vec::with_capacity(paths.len());
            for path in paths {
                out.push(service.register_pack_source(path)?);
            }
            Ok(out)
        })
        .await
    }
    #[cfg(mobile)]
    {
        let _ = (app, state);
        Err(BridgeError {
            code: "INVALID_SELECTION".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "当前平台尚未接入打包文件选择，请先在桌面端使用新建压缩包。".to_string(),
            conflict_rel_paths: Vec::new(),
        })
    }
}

#[tauri::command]
async fn opakt_pick_pack_folder(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<PackSourceDto>, BridgeError> {
    #[cfg(desktop)]
    {
        let dialog_app = app.clone();
        let picked = tauri::async_runtime::spawn_blocking(move || {
            dialog_app.dialog().file().blocking_pick_folder()
        })
        .await
        .map_err(|_| BridgeError::internal())?;
        let Some(folder) = picked else {
            return Ok(None);
        };
        let path = folder
            .into_path()
            .map_err(|_| BridgeError::invalid_pack_source())?;
        let service = state.service.clone();
        let source =
            run_service(service, move |service| service.register_pack_source(path)).await?;
        Ok(Some(source))
    }
    #[cfg(mobile)]
    {
        let _ = (app, state);
        Err(BridgeError {
            code: "INVALID_DESTINATION".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "当前平台尚未接入打包目录选择，请先在桌面端使用新建压缩包。".to_string(),
            conflict_rel_paths: Vec::new(),
        })
    }
}

#[tauri::command]
async fn opakt_pick_pack_output(
    app: AppHandle,
    default_name: Option<String>,
    target_format: Option<String>,
    state: State<'_, AppState>,
) -> Result<Option<PackOutputDto>, BridgeError> {
    #[cfg(desktop)]
    {
        let format_id = target_format
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "pakt".to_string());
        let (filter_label, extensions, default_ext): (&str, Vec<&str>, &str) =
            match format_id.as_str() {
                "pakt" => ("PAKT 归档", vec!["pakt"], ".pakt"),
                "zip" => ("ZIP 归档", vec!["zip"], ".zip"),
                "7z" => ("7z 归档", vec!["7z"], ".7z"),
                "tar" => ("TAR 归档", vec!["tar"], ".tar"),
                "tar.gz" => ("TAR.GZ 归档", vec!["tar.gz", "tgz", "gz"], ".tar.gz"),
                "tar.xz" => ("TAR.XZ 归档", vec!["tar.xz", "txz", "xz"], ".tar.xz"),
                "tar.zst" => ("TAR.ZST 归档", vec!["tar.zst", "tzst", "zst"], ".tar.zst"),
                "tar.bz2" => (
                    "TAR.BZ2 归档",
                    vec!["tar.bz2", "tbz2", "tbz", "bz2"],
                    ".tar.bz2",
                ),
                _ => return Err(BridgeError::invalid_pack_request("不支持的压缩格式。")),
            };
        let dialog_app = app.clone();
        let fallback_name = format!("archive{default_ext}");
        let name = default_name
            .filter(|s| !s.is_empty() && !s.contains(['/', '\\']))
            .unwrap_or(fallback_name)
            .clone();
        let filter_label_owned = filter_label.to_string();
        let ext_owned: Vec<String> = extensions.iter().map(|s| s.to_string()).collect();
        let picked = tauri::async_runtime::spawn_blocking(move || {
            let ext_refs: Vec<&str> = ext_owned.iter().map(String::as_str).collect();
            dialog_app
                .dialog()
                .file()
                .add_filter(&filter_label_owned, &ext_refs)
                .set_file_name(name)
                .blocking_save_file()
        })
        .await
        .map_err(|_| BridgeError::internal())?;
        let Some(file) = picked else {
            return Ok(None);
        };
        let path = file
            .into_path()
            .map_err(|_| BridgeError::invalid_pack_output())?;
        let service = state.service.clone();
        let output = run_service(service, move |service| {
            service.register_pack_output_for(path, &format_id)
        })
        .await?;
        Ok(Some(output))
    }
    #[cfg(mobile)]
    {
        let _ = (app, default_name, target_format, state);
        Err(BridgeError {
            code: "INVALID_OUTPUT".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "当前平台尚未接入压缩包保存位置选择，请先在桌面端使用新建压缩包。".to_string(),
            conflict_rel_paths: Vec::new(),
        })
    }
}
#[tauri::command]
async fn opakt_pack_archive(
    source_ids: Vec<String>,
    output_id: String,
    encrypt: bool,
    password: Option<String>,
    options: PackOptionsDto,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<PackArchiveDto, BridgeError> {
    let observer = progress_observer(app);
    let service = state.service.clone();
    run_service(service, move |service| {
        service.pack_archive_controlled(
            &source_ids,
            &output_id,
            encrypt,
            password,
            &options,
            observer,
        )
    })
    .await
}

#[cfg(desktop)]
fn surface_background_color(is_dark: bool) -> tauri::window::Color {
    if is_dark {
        tauri::window::Color(19, 21, 20, 255)
    } else {
        tauri::window::Color(235, 232, 225, 255)
    }
}

/// Synchronize native window decoration theme and background color with the UI theme preference.
#[tauri::command]
fn opakt_set_theme(preference: String, window: tauri::WebviewWindow) -> Result<(), BridgeError> {
    if !matches!(preference.as_str(), "system" | "light" | "dark") {
        return Err(BridgeError::invalid_request());
    }

    #[cfg(desktop)]
    {
        let theme = match preference.as_str() {
            "light" => Some(tauri::Theme::Light),
            "dark" => Some(tauri::Theme::Dark),
            _ => None,
        };
        window
            .set_theme(theme)
            .map_err(|_| BridgeError::internal())?;
        let is_dark = match theme {
            Some(t) => t == tauri::Theme::Dark,
            None => matches!(window.theme(), Ok(tauri::Theme::Dark)),
        };
        let _ = window.set_background_color(Some(surface_background_color(is_dark)));
    }

    #[cfg(mobile)]
    {
        let _ = window;
    }

    Ok(())
}

fn external_open_error(message: &str) -> BridgeError {
    BridgeError {
        code: "OPEN_EXTERNAL_FAILED".to_string(),
        pakt_code: None,
        pakt_name: None,
        message: message.to_string(),
        conflict_rel_paths: Vec::new(),
    }
}

/// Current app version as reported by `tauri.conf.json` (single source of truth).
#[tauri::command]
fn opakt_app_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

/// Read release notes strictly locally (bundled CHANGELOG.md + local cache). Never touches network.
#[tauri::command]
fn opakt_changelog_local(state: State<'_, ChangelogState>) -> ChangelogSnapshotDto {
    state.0.local_snapshot()
}

/// User-triggered online sync from GitHub Releases (honors network mode, mirror & Atom fallbacks).
#[tauri::command]
async fn opakt_changelog_sync(
    app: AppHandle,
    state: State<'_, ChangelogState>,
    settings_state: State<'_, SettingsState>,
) -> Result<ChangelogSnapshotDto, BridgeError> {
    let service = state.0.clone();
    let mode = settings_state.0.network_mode();
    let fetcher = changelog_http::AdaptiveChangelogFetcher::new(
        &app.package_info().version.to_string(),
        mode,
    );
    tauri::async_runtime::spawn_blocking(move || Ok(service.sync_online(&fetcher)))
        .await
        .map_err(|_| BridgeError::internal())?
}

/// Current desktop settings (local only, never touches network).
#[tauri::command]
fn opakt_get_settings(settings_state: State<'_, SettingsState>) -> settings::AppSettings {
    settings_state.0.snapshot()
}

/// Update and persist the GitHub network routing mode used by both update checks
/// and the changelog modal sync.
#[tauri::command]
fn opakt_save_network_mode(
    mode: String,
    settings_state: State<'_, SettingsState>,
) -> Result<settings::AppSettings, BridgeError> {
    let parsed = settings::NetworkMode::parse(&mode).ok_or_else(BridgeError::invalid_request)?;
    settings_state
        .0
        .set_network_mode(parsed)
        .map_err(|_| BridgeError::io_error())
}

#[tauri::command]
fn opakt_file_assoc_overview() -> file_assoc::FileAssocOverviewDto {
    file_assoc::query_overview()
}

#[tauri::command]
async fn opakt_file_assoc_set_default(
    ext: String,
) -> Result<file_assoc::FileAssocActionDto, BridgeError> {
    tauri::async_runtime::spawn_blocking(move || file_assoc::set_default(&ext))
        .await
        .map_err(|_| BridgeError::internal())?
}

#[tauri::command]
async fn opakt_file_assoc_remove_default(
    ext: String,
) -> Result<file_assoc::FileAssocActionDto, BridgeError> {
    tauri::async_runtime::spawn_blocking(move || file_assoc::remove_default(&ext))
        .await
        .map_err(|_| BridgeError::internal())?
}

#[tauri::command]
async fn opakt_file_assoc_set_open_with(
    ext: String,
    enabled: bool,
) -> Result<file_assoc::FileAssocActionDto, BridgeError> {
    tauri::async_runtime::spawn_blocking(move || file_assoc::set_open_with(&ext, enabled))
        .await
        .map_err(|_| BridgeError::internal())?
}

/// Open native Windows "Open with" dialog so Windows itself writes UserChoice.
#[tauri::command]
async fn opakt_file_assoc_open_user_choice(
    app: AppHandle,
    ext: String,
    window: tauri::WebviewWindow,
) -> Result<file_assoc::FileAssocActionDto, BridgeError> {
    let app_data = app
        .path()
        .app_data_dir()
        .map_err(|_| BridgeError::io_error())?;
    let owner_hwnd = window.hwnd().map(|h| h.0 as isize).unwrap_or(0);
    // Run the modal shell dialog on the main UI thread and await reply without blocking it.
    let (tx, rx) = std::sync::mpsc::channel();
    let ext_for_main = ext.clone();
    app.run_on_main_thread(move || {
        let res =
            file_assoc::open_system_openwith_dialog(&ext_for_main, &app_data, None, owner_hwnd);
        let _ = tx.send(res);
    })
    .map_err(|_| BridgeError::internal())?;
    tauri::async_runtime::spawn_blocking(move || {
        rx.recv()
            .map_err(|_| BridgeError::internal())
            .and_then(|r| r)
    })
    .await
    .map_err(|_| BridgeError::internal())?
}

#[tauri::command]
fn opakt_open_system_default_apps() -> Result<(), BridgeError> {
    file_assoc::open_system_default_apps_settings().map_err(|_| {
        external_open_error("无法打开系统设置页，请手动进入 Windows 设置 → 应用 → 默认应用。")
    })
}

/// Consume startup command-line `.pakt` once, returning an opaque backend selection.
#[tauri::command]
fn opakt_take_startup_selection(
    state: State<'_, AppState>,
    pending: State<'_, PendingOpenState>,
) -> Result<Option<SelectionDto>, BridgeError> {
    let path = pending
        .0
        .lock()
        .map_err(|_| BridgeError::internal())?
        .take();
    match path {
        Some(p) => state.service_arc().register_selection(p).map(Some),
        None => Ok(None),
    }
}

/// Remove local cached release notes; falls back to the bundled snapshot immediately.
#[tauri::command]
fn opakt_changelog_clear_cache(
    state: State<'_, ChangelogState>,
) -> Result<ChangelogSnapshotDto, BridgeError> {
    Ok(state.0.clear_cache())
}

/// Open an external https:// link in the system browser after strict validation.
#[tauri::command]
fn opakt_open_external_https(url: String) -> Result<(), BridgeError> {
    let validated = validate_external_https_url(&url)?;
    changelog_http::open_validated_https_in_browser(&validated)
        .map_err(|_| external_open_error("无法打开系统默认浏览器，请手动访问 GitHub 发布页。"))
}

fn release_page_url(base: &str, tag: Option<String>) -> Result<String, BridgeError> {
    match tag {
        None => Ok(base.to_string()),
        Some(t) => {
            let t = t.trim();
            if t.is_empty()
                || t.len() > 80
                || t == "."
                || t == ".."
                || !t
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
            {
                return Err(BridgeError::invalid_request());
            }
            Ok(format!("{base}/tag/{t}"))
        }
    }
}

/// Open the project's GitHub Releases page (or a specific validated release tag).
#[tauri::command]
fn opakt_open_release_page(tag: Option<String>) -> Result<(), BridgeError> {
    let url = release_page_url("https://github.com/ashes68/opakt/releases", tag)?;
    let validated = validate_external_https_url(&url)?;
    changelog_http::open_validated_https_in_browser(&validated)
        .map_err(|_| external_open_error("无法打开系统默认浏览器，请手动访问 GitHub 发布页。"))
}

/// Fallback for users whose browser/network cannot reach github.com directly:
/// open the official releases page through the fixed measured mirror prefix.
/// Never accepts a base URL from frontend — mirror host is hardcoded.
#[tauri::command]
fn opakt_open_release_mirror_page(tag: Option<String>) -> Result<(), BridgeError> {
    let url = release_page_url(
        "https://gh-proxy.com/https://github.com/ashes68/opakt/releases",
        tag,
    )?;
    changelog_http::open_validated_https_in_browser(&url)
        .map_err(|_| external_open_error("无法打开系统默认浏览器，请手动访问加速发布页。"))
}

fn build_changelog_service(app_data_dir: PathBuf, version: String) -> ChangelogService {
    let bundled: &'static str = include_str!("../../../../CHANGELOG.md");
    ChangelogService::new(app_data_dir.join("changelog"), version, bundled)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() -> tauri::Result<()> {
    // Handle double-click / command-line `.pakt` opening.
    // If another instance of this exact binary is already running, forward the
    // file path to it and exit without spinning up a duplicate WebView2.
    let startup_pakt = file_open::find_pakt_arg(std::env::args_os());
    #[cfg(target_os = "windows")]
    if file_open::acquire_or_forward_second_instance(startup_pakt.as_deref()) {
        return Ok(());
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .manage(PendingOpenState(Mutex::new(startup_pakt)))
        .setup(|app| {
            let version = app.package_info().version.to_string();
            let app_data = app.path().app_data_dir()?;
            app.manage(ChangelogState(Arc::new(build_changelog_service(
                app_data.clone(),
                version,
            ))));
            app.manage(SettingsState(Arc::new(settings::SettingsStore::load(
                &app_data,
            ))));
            #[cfg(desktop)]
            if let Some(window) = app.get_webview_window("main") {
                let is_dark = matches!(window.theme(), Ok(tauri::Theme::Dark));
                let _ = window.set_background_color(Some(surface_background_color(is_dark)));
                let _ = window.set_decorations(false);
                if let Err(err) = window_chrome::setup_main_window(&window) {
                    eprintln!("[window-chrome] setup failed: {err}");
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            opakt_capabilities,
            opakt_pick_archive,
            opakt_pick_destination,
            opakt_probe_archive,
            opakt_open_archive,
            opakt_verify_archive,
            opakt_extract_archive,
            opakt_cancel_operation,
            opakt_open_archive_session,
            opakt_list_entries_page,
            opakt_close_archive_session,
            opakt_verify_archive_any,
            opakt_extract_archive_any,
            opakt_create_archive,
            opakt_set_theme,
            opakt_pick_pack_files,
            opakt_pick_pack_folder,
            opakt_pick_pack_output,
            opakt_pack_archive,
            opakt_app_version,
            opakt_changelog_local,
            opakt_changelog_sync,
            opakt_changelog_clear_cache,
            opakt_open_external_https,
            opakt_open_release_page,
            opakt_open_release_mirror_page,
            opakt_get_settings,
            opakt_save_network_mode,
            opakt_file_assoc_overview,
            opakt_file_assoc_set_default,
            opakt_file_assoc_remove_default,
            opakt_file_assoc_set_open_with,
            opakt_file_assoc_open_user_choice,
            opakt_open_system_default_apps,
            opakt_take_startup_selection,
            window_chrome::opakt_window_minimize,
            window_chrome::opakt_window_toggle_maximize,
            window_chrome::opakt_window_is_maximized,
            window_chrome::opakt_window_close,
            window_chrome::opakt_window_start_dragging
        ])
        .run(tauri::generate_context!())
}

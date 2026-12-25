use opakt_bridge::{
    BridgeError, CapabilitiesDto, DestinationDto, ExtractArchiveDto, ExtractFailureDto,
    OpaktService, OpenArchiveDto, OperationEventDto, PackArchiveDto, PackOptionsDto, PackOutputDto,
    PackSourceDto, ProbeArchiveDto, SelectionDto, VerifyArchiveDto, OPERATION_EVENT_NAME,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;

const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(120);

#[derive(Clone, Default)]
pub struct AppState {
    service: Arc<OpaktService>,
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
            .add_filter("PAKT 归档", &["pakt"])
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
        })
    }
}

#[tauri::command]
async fn opakt_pick_pack_output(
    app: AppHandle,
    default_name: Option<String>,
    state: State<'_, AppState>,
) -> Result<Option<PackOutputDto>, BridgeError> {
    #[cfg(desktop)]
    {
        let dialog_app = app.clone();
        let name = default_name
            .filter(|s| !s.is_empty() && !s.contains(['/', '\\']))
            .unwrap_or_else(|| "archive.pakt".to_string());
        let picked = tauri::async_runtime::spawn_blocking(move || {
            dialog_app
                .dialog()
                .file()
                .add_filter("PAKT 归档", &["pakt"])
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
        let output =
            run_service(service, move |service| service.register_pack_output(path)).await?;
        Ok(Some(output))
    }
    #[cfg(mobile)]
    {
        let _ = (app, default_name, state);
        Err(BridgeError {
            code: "INVALID_OUTPUT".to_string(),
            pakt_code: None,
            pakt_name: None,
            message: "当前平台尚未接入压缩包保存位置选择，请先在桌面端使用新建压缩包。".to_string(),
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() -> tauri::Result<()> {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .setup(|app| {
            #[cfg(desktop)]
            if let Some(window) = app.get_webview_window("main") {
                let is_dark = matches!(window.theme(), Ok(tauri::Theme::Dark));
                let _ = window.set_background_color(Some(surface_background_color(is_dark)));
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
            opakt_set_theme,
            opakt_pick_pack_files,
            opakt_pick_pack_folder,
            opakt_pick_pack_output,
            opakt_pack_archive
        ])
        .run(tauri::generate_context!())
}

mod app_info;
mod architecture;
mod auth;
mod engine;
mod storage;

use auth::{AuthManager, AuthStatus};
use engine::catalog::{ImportProgressEvent, ModelCatalog, ReleaseCheck, UpgradeOutcome};
use engine::inference::{
    ChatStreamRequest, GeneratedMedia, ImageGenRequest, InferenceManager, StreamEvent,
};
use engine::nibux::{NibuxAvailability, NibuxManager, NibuxRunRequest, NibuxStreamEvent};
use engine::serve::{ServeManager, ServeStartConfig, ServeStatus};
use engine::EngineAvailability;
use std::sync::Arc;
use storage::{
    ConversationRecord, ConversationSummary, ProjectMemory, ProjectRecord, StudioSettings,
};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt;

fn configured_engine_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    let dir = app.path().app_data_dir().ok()?;
    let settings = storage::load_settings(&dir);
    let trimmed = settings.engine_executable_path.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(trimmed))
    }
}

#[tauri::command]
async fn engine_discovery(app: AppHandle) -> EngineAvailability {
    let configured = configured_engine_path(&app);
    tauri::async_runtime::spawn_blocking(move || engine::discover(configured))
        .await
        .unwrap_or_else(|_| EngineAvailability::Unavailable {
            reason: "The engine status check did not complete.".into(),
            diagnostics: None,
        })
}

#[tauri::command]
async fn serve_status(port: u16, manager: State<'_, ServeManager>) -> Result<ServeStatus, String> {
    Ok(manager.status(port).await)
}

#[tauri::command]
async fn serve_start(
    config: ServeStartConfig,
    app: AppHandle,
    manager: State<'_, ServeManager>,
) -> Result<ServeStatus, String> {
    let configured = configured_engine_path(&app);
    Ok(manager.start(config, configured).await)
}

#[tauri::command]
fn serve_stop(port: u16, manager: State<'_, ServeManager>) -> ServeStatus {
    manager.stop(port)
}

#[tauri::command]
async fn catalog_fetch(app: AppHandle) -> ModelCatalog {
    let configured = configured_engine_path(&app);
    engine::catalog::fetch_catalog(configured).await
}

#[tauri::command]
async fn catalog_import_model(
    slug: String,
    accept_license: bool,
    app: AppHandle,
    on_event: Channel<ImportProgressEvent>,
) -> Result<(), String> {
    let configured = configured_engine_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        engine::catalog::import_model_blocking(
            &slug,
            accept_license,
            configured.as_deref(),
            &on_event,
        )
    })
    .await
    .map_err(|e| format!("Import task join error: {e}"))?
}

#[tauri::command]
async fn engine_check_release(current_version: Option<String>) -> ReleaseCheck {
    engine::catalog::check_latest_release(current_version).await
}

#[tauri::command]
async fn engine_upgrade(app: AppHandle) -> UpgradeOutcome {
    let configured = configured_engine_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        engine::catalog::upgrade_engine_blocking(configured.as_deref())
    })
    .await
    .unwrap_or_else(|e| UpgradeOutcome {
        success: false,
        message: "Upgrade task failed to complete.".into(),
        diagnostics: Some(e.to_string()),
    })
}

#[tauri::command]
async fn inference_chat_stream(
    request: ChatStreamRequest,
    on_event: Channel<StreamEvent>,
    manager: State<'_, InferenceManager>,
) -> Result<(), String> {
    manager.chat_stream(request, on_event).await
}

#[tauri::command]
fn inference_cancel(manager: State<'_, InferenceManager>) -> bool {
    manager.cancel()
}

#[tauri::command]
async fn inference_generate_image(
    request: ImageGenRequest,
    app: AppHandle,
) -> Result<GeneratedMedia, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?
        .join("outputs");
    engine::inference::generate_image(request, &dir).await
}

#[tauri::command]
fn settings_load(app: AppHandle) -> Result<StudioSettings, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    Ok(storage::load_settings(&dir))
}

#[tauri::command]
fn settings_save(settings: StudioSettings, app: AppHandle) -> Result<(), String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    storage::save_settings(&dir, &settings)
}

#[tauri::command]
fn history_list(app: AppHandle) -> Result<Vec<ConversationSummary>, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    storage::list_conversations(&dir)
}

#[tauri::command]
fn history_load(id: String, app: AppHandle) -> Result<ConversationRecord, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    storage::load_conversation(&dir, &id)
}

#[tauri::command]
fn history_save(record: ConversationRecord, app: AppHandle) -> Result<(), String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    storage::save_conversation(&dir, &record)
}

#[tauri::command]
fn history_delete(id: String, app: AppHandle) -> Result<(), String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    storage::delete_conversation(&dir, &id)
}

#[tauri::command]
fn projects_list(app: AppHandle) -> Result<Vec<ProjectRecord>, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    storage::list_projects(&dir)
}

#[tauri::command]
fn projects_save(project: ProjectRecord, app: AppHandle) -> Result<Vec<ProjectRecord>, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    storage::save_project(&dir, project)
}

#[tauri::command]
fn projects_read_memory(project_id: String, app: AppHandle) -> Result<ProjectMemory, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    storage::read_project_memory(&dir, &project_id)
}

#[tauri::command]
fn projects_write_instructions(
    project_id: String,
    markdown: String,
    app: AppHandle,
) -> Result<(), String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    storage::write_project_instructions(&dir, &project_id, &markdown)
}

#[tauri::command]
fn nibux_status() -> NibuxAvailability {
    NibuxManager::availability()
}

#[tauri::command]
async fn nibux_run(
    request: NibuxRunRequest,
    on_event: Channel<NibuxStreamEvent>,
    manager: State<'_, Arc<NibuxManager>>,
) -> Result<(), String> {
    let mgr = Arc::clone(manager.inner());
    tauri::async_runtime::spawn_blocking(move || mgr.run_task(request, on_event))
        .await
        .map_err(|e| format!("nibux task join error: {e}"))?
}

#[tauri::command]
fn nibux_stop(task_id: String, manager: State<'_, Arc<NibuxManager>>) -> bool {
    manager.stop_task(&task_id)
}

#[tauri::command]
async fn auth_status(
    app: AppHandle,
    manager: State<'_, AuthManager>,
) -> Result<AuthStatus, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    Ok(manager.status(&dir).await)
}

#[tauri::command]
async fn auth_sign_in(
    mode: String,
    app: AppHandle,
    manager: State<'_, AuthManager>,
) -> Result<AuthStatus, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    let opener_app = app.clone();
    manager
        .sign_in(&dir, &mode, move |url| {
            opener_app
                .opener()
                .open_url(url, None::<&str>)
                .map_err(|e| format!("Could not open system browser: {e}"))
        })
        .await
}

#[tauri::command]
fn auth_cancel_sign_in(manager: State<'_, AuthManager>) -> bool {
    manager.cancel_sign_in()
}

#[tauri::command]
async fn auth_sign_out(
    app: AppHandle,
    manager: State<'_, AuthManager>,
) -> Result<AuthStatus, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    Ok(manager.sign_out(&dir).await)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();

    #[cfg(feature = "e2e")]
    let builder = builder
        .plugin(tauri_plugin_wdio_webdriver::init())
        .plugin(tauri_plugin_wdio::init());

    builder
        .manage(AuthManager::new())
        .manage(ServeManager::new())
        .manage(InferenceManager::new())
        .manage(Arc::new(NibuxManager::new()))
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            app_info::get_app_info,
            auth_status,
            auth_sign_in,
            auth_cancel_sign_in,
            auth_sign_out,
            engine_discovery,
            serve_status,
            serve_start,
            serve_stop,
            catalog_fetch,
            catalog_import_model,
            engine_check_release,
            engine_upgrade,
            inference_chat_stream,
            inference_cancel,
            inference_generate_image,
            settings_load,
            settings_save,
            history_list,
            history_load,
            history_save,
            history_delete,
            projects_list,
            projects_save,
            projects_read_memory,
            projects_write_instructions,
            nibux_status,
            nibux_run,
            nibux_stop
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event {
                app_handle.state::<ServeManager>().stop_owned_sync();
                app_handle.state::<Arc<NibuxManager>>().stop_all();
            }
        });
}

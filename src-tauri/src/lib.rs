mod app_info;
mod architecture;
mod auth;
mod engine;
mod storage;
mod updater;

use auth::{AuthManager, AuthStatus};
use engine::catalog::{
    ImportManager, ImportProgressEvent, ModelCatalog, ReleaseCheck, UpgradeOutcome,
};
use engine::daemon::{DaemonManager, DaemonStatus, MutationFailure};
use engine::inference::{
    ChatStreamRequest, InferenceManager, MediaReply, MediaRequest, StreamEvent,
};
use engine::installer::InstallOutcome;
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

fn resolve_configured_engine_path(
    app_data_dir: &std::path::Path,
    settings: &StudioSettings,
) -> Option<std::path::PathBuf> {
    let trimmed = settings.engine_executable_path.trim();
    if !trimmed.is_empty() {
        return Some(std::path::PathBuf::from(trimmed));
    }
    let managed = engine::installer::managed_engine_executable(
        engine::interpreters::Platform::current(),
        &app_data_dir.join(engine::installer::MANAGED_ENV_DIR),
    );
    engine::process::is_executable_file(&managed).then_some(managed)
}

fn configured_engine_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    let dir = app.path().app_data_dir().ok()?;
    let settings = storage::load_settings(&dir);
    resolve_configured_engine_path(&dir, &settings)
}

fn current_settings(app: &AppHandle) -> StudioSettings {
    app.path()
        .app_data_dir()
        .map(|dir| storage::load_settings(&dir))
        .unwrap_or_default()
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

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ServeFlagsOutcome {
    flags: Vec<String>,
    weight_quant_modes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[tauri::command]
async fn engine_serve_flags(app: AppHandle) -> ServeFlagsOutcome {
    let configured = configured_engine_path(&app);
    match tauri::async_runtime::spawn_blocking(move || {
        let Some(exe) = engine::process::locate_executable(
            engine::discovery::EXECUTABLE_NAME,
            configured.as_deref(),
        ) else {
            return ServeFlagsOutcome {
                flags: Vec::new(),
                weight_quant_modes: Vec::new(),
                error: Some("The neurobrix executable was not found.".into()),
            };
        };
        match engine::serve::probe_serve_help_capabilities(&exe) {
            Ok(caps) => {
                let mut flags: Vec<String> = caps.flags.into_iter().collect();
                flags.sort();
                ServeFlagsOutcome {
                    flags,
                    weight_quant_modes: caps.weight_quant_modes,
                    error: None,
                }
            }
            Err(err) => ServeFlagsOutcome {
                flags: Vec::new(),
                weight_quant_modes: Vec::new(),
                error: Some(err),
            },
        }
    })
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => ServeFlagsOutcome {
            flags: Vec::new(),
            weight_quant_modes: Vec::new(),
            error: Some(format!("Serve capability probe did not complete: {err}")),
        },
    }
}

#[tauri::command]
async fn serve_status(
    port: u16,
    app: AppHandle,
    manager: State<'_, ServeManager>,
) -> Result<ServeStatus, String> {
    Ok(manager.status(port, &current_settings(&app)).await)
}

#[tauri::command]
async fn serve_start(
    config: ServeStartConfig,
    app: AppHandle,
    manager: State<'_, ServeManager>,
    inference: State<'_, InferenceManager>,
    activity: State<'_, updater::Activity>,
) -> Result<ServeStatus, String> {
    signed_in(&app)?;
    // A daemon started while the update installs would outlive the engine
    // stop and be orphaned by the restart, so the start waits for it.
    let _starting = activity.begin(updater::ActivityKind::ModelStart)?;
    let configured = configured_engine_path(&app);
    if let Ok(dir) = app.path().app_data_dir() {
        manager.keep_log_in(dir);
    }
    // Switching models stops the owned daemon: a generation it is serving
    // ends now as cancelled, never as a dropped connection.
    cancel_on_owned(&manager, &inference);
    Ok(manager.start(config, configured).await)
}

#[tauri::command]
async fn serve_stop(
    port: u16,
    manager: State<'_, ServeManager>,
    inference: State<'_, InferenceManager>,
) -> Result<ServeStatus, String> {
    cancel_on_owned(&manager, &inference);
    Ok(manager.stop(port).await)
}

/// Ends the generation in flight when the daemon about to stop is Studio's
/// own; an external daemon is never stopped, so its work is left alone.
fn cancel_on_owned(manager: &ServeManager, inference: &InferenceManager) {
    if manager.active_owned_model().is_some() {
        inference.cancel();
    }
}

#[tauri::command]
async fn catalog_fetch(app: AppHandle) -> ModelCatalog {
    let configured = configured_engine_path(&app);
    engine::catalog::fetch_catalog(configured).await
}

#[tauri::command]
async fn inspect_model_quant_cache(
    model_slug: String,
    app: AppHandle,
) -> Result<engine::quant_cache::ModelQuantCacheStatus, String> {
    let configured = configured_engine_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        engine::quant_cache::inspect_model_quant_cache(configured.as_deref(), &model_slug)
    })
    .await
    .map_err(|e| format!("Quantization cache inspection did not complete: {e}"))?
}

#[tauri::command]
async fn purge_model_quant_cache(
    model_slug: String,
    mode: Option<String>,
    app: AppHandle,
    serve_manager: State<'_, ServeManager>,
) -> Result<engine::quant_cache::PurgeQuantCacheResult, String> {
    if let Some(active) = serve_manager.active_owned_model() {
        engine::quant_cache::ensure_not_actively_served(&model_slug, Some(&active))?;
    }
    let app_data_dir = app.path().app_data_dir().map_err(|e| {
        format!(
            "Refusing to purge quantization cache: could not resolve application data directory to check active serve port ({e})."
        )
    })?;
    let settings = storage::load_settings(&app_data_dir);
    match serve_manager.status(settings.serve_port, &settings).await {
        ServeStatus::RunningOwned { model, .. } | ServeStatus::Loading { model, .. } => {
            engine::quant_cache::ensure_not_actively_served(&model_slug, Some(&model))?;
        }
        ServeStatus::RunningExternal { models, .. } => {
            for served in &models {
                engine::quant_cache::ensure_not_actively_served(&model_slug, Some(served))?;
            }
        }
        ServeStatus::Stopped { .. } | ServeStatus::Failed { .. } => {}
    }

    let configured = configured_engine_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        engine::quant_cache::purge_model_quant_cache(
            configured.as_deref(),
            &model_slug,
            mode.as_deref(),
        )
    })
    .await
    .map_err(|e| format!("Quantization cache purge did not complete: {e}"))?
}

/// Preview the engine's execution plan before downloading (`neurobrix.plan/1`).
/// The `Result` wrapper satisfies Tauri's requirement for async commands with borrowed state;
/// the error arm is never constructed (all unavailable states are returned in `ModelPlanOutcome`).
#[tauri::command]
async fn preview_model_plan(
    model_slug: String,
    force_hub: Option<bool>,
    app: AppHandle,
    serve_manager: State<'_, ServeManager>,
) -> Result<engine::plan::ModelPlanOutcome, String> {
    let configured = configured_engine_path(&app);
    let settings = current_settings(&app);
    Ok(engine::plan::preview_model_plan(
        &model_slug,
        force_hub.unwrap_or(false),
        configured.as_deref(),
        &settings,
        serve_manager.inner(),
    )
    .await)
}

/// Settings > Storage: the engine's `keep_archive` setting.
#[tauri::command]
async fn keep_archive_get(app: AppHandle) -> Result<engine::archive_setting::KeepArchive, String> {
    let configured = configured_engine_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        engine::archive_setting::run_with_engine(configured.as_deref(), None)
    })
    .await
    .map_err(|e| format!("Storage task join error: {e}"))?
}

/// Settings > Storage: write the engine's `keep_archive` setting.
#[tauri::command]
async fn keep_archive_set(
    value: bool,
    app: AppHandle,
) -> Result<engine::archive_setting::KeepArchive, String> {
    let configured = configured_engine_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        engine::archive_setting::run_with_engine(configured.as_deref(), Some(value))
    })
    .await
    .map_err(|e| format!("Storage task join error: {e}"))?
}

/// Settings > Storage: what `part` holds (the engine's dry run; nothing is deleted).
#[tauri::command]
async fn storage_report(
    part: engine::cleanup::Part,
    app: AppHandle,
) -> Result<engine::cleanup::CleanReport, String> {
    let configured = configured_engine_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        engine::cleanup::run_with_engine(configured.as_deref(), part, true)
    })
    .await
    .map_err(|e| format!("Storage task join error: {e}"))?
}

/// Settings > Storage: clear `part` (the person confirmed in the dialog).
#[tauri::command]
async fn storage_clear(
    part: engine::cleanup::Part,
    app: AppHandle,
) -> Result<engine::cleanup::CleanReport, String> {
    let configured = configured_engine_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        engine::cleanup::run_with_engine(configured.as_deref(), part, false)
    })
    .await
    .map_err(|e| format!("Storage task join error: {e}"))?
}

#[tauri::command]
async fn catalog_import_model(
    slug: String,
    force: Option<bool>,
    app: AppHandle,
    on_event: Channel<ImportProgressEvent>,
    manager: State<'_, Arc<ImportManager>>,
    activity: State<'_, updater::Activity>,
) -> Result<(), String> {
    let _importing = activity.begin(updater::ActivityKind::Import)?;
    let session_key = signed_in(&app)?;
    let configured = configured_engine_path(&app);
    let mgr = Arc::clone(manager.inner());
    tauri::async_runtime::spawn_blocking(move || {
        mgr.import_model_blocking(
            &slug,
            force.unwrap_or(false),
            configured.as_deref(),
            &session_key,
            &on_event,
        )
    })
    .await
    .map_err(|e| format!("Import task join error: {e}"))?
}

/// Stop the running download of `slug` (Cancel in the download dialog). False when none runs.
#[tauri::command]
async fn catalog_cancel_import(
    slug: String,
    manager: State<'_, Arc<ImportManager>>,
) -> Result<bool, String> {
    engine::catalog::cancel_import(Arc::clone(manager.inner()), slug).await
}

/// The background half of the update: ask the signed feed and download a newer
/// Studio, verified, into memory. Nothing is installed here.
#[tauri::command]
async fn studio_check_and_download_update(app: AppHandle) -> updater::UpdateCheckOutcome {
    updater::check_and_download(&app).await
}

/// "Restart & Install": refused while Studio is busy, the engine stopped first.
#[tauri::command]
async fn studio_install_downloaded_update(app: AppHandle) -> Result<String, String> {
    updater::install_and_restart(&app).await
}

#[tauri::command]
async fn engine_check_release(current_version: Option<String>) -> ReleaseCheck {
    engine::catalog::check_latest_release(current_version).await
}

/// Record an [`engine::installer::Executed`] outcome into `settings` unless the
/// plan was intentionally skipped (e.g. an editable source install left untouched).
/// Returns `true` when `settings` was updated and should be persisted.
fn apply_engine_install_outcome(
    settings: &mut StudioSettings,
    executed: &engine::installer::Executed,
    finished_at: u64,
) -> bool {
    if executed.skipped {
        return false;
    }
    let path = executed
        .new_engine_path
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    settings.record_engine_install(
        executed.outcome.success,
        &executed.outcome.message,
        path.as_deref(),
        executed.setup_completed,
        finished_at,
    );
    true
}

#[tauri::command]
async fn engine_upgrade(
    app: AppHandle,
    branch: Option<String>,
    on_step: Channel<engine::installer::Step>,
) -> UpgradeOutcome {
    // Only the engine's two branches are passed on to its setup; anything else is refused
    // before anything is installed.
    let branch = match engine::installer::EngineBranch::parse(branch.as_deref()) {
        Ok(branch) => branch,
        Err(message) => {
            return UpgradeOutcome {
                success: false,
                message,
                diagnostics: None,
                full_log: None,
            }
        }
    };
    let activity = app.state::<updater::Activity>();
    let _installing = match activity.begin(updater::ActivityKind::EngineInstall) {
        Ok(guard) => guard,
        Err(message) => {
            return UpgradeOutcome {
                success: false,
                message,
                diagnostics: None,
                full_log: None,
            }
        }
    };
    let configured = configured_engine_path(&app);
    let Ok(data_dir) = app.path().app_data_dir() else {
        return UpgradeOutcome {
            success: false,
            message: "Studio could not find its data folder.".into(),
            diagnostics: None,
            full_log: None,
        };
    };
    let executed = {
        let data_dir = data_dir.clone();
        tauri::async_runtime::spawn_blocking(move || {
            engine::catalog::install_or_upgrade_engine_blocking(
                configured.as_deref(),
                &data_dir,
                branch,
                &|step| {
                    // the install notice shows the step; a closed channel (window gone) changes nothing
                    let _ = on_step.send(step);
                },
            )
        })
        .await
    };
    match executed {
        Ok(executed) => {
            let mut settings = storage::load_settings(&data_dir);
            if apply_engine_install_outcome(&mut settings, &executed, unix_now()) {
                if let Err(err) = storage::save_settings(&data_dir, &settings) {
                    return UpgradeOutcome {
                        success: false,
                        message:
                            "The engine was installed, but Studio could not save its settings."
                                .into(),
                        diagnostics: Some(err),
                        full_log: None,
                    };
                }
            }
            executed.outcome
        }
        Err(e) => {
            const MESSAGE: &str = "Upgrade task failed to complete.";
            let mut settings = storage::load_settings(&data_dir);
            settings.record_engine_install(false, MESSAGE, None, false, unix_now());
            // the task's own failure is returned below; a settings write failure is said too
            let saved = storage::save_settings(&data_dir, &settings).err();
            UpgradeOutcome {
                success: false,
                message: MESSAGE.into(),
                diagnostics: Some(match saved {
                    Some(err) => format!("{e} (and the outcome could not be saved: {err})"),
                    None => e.to_string(),
                }),
                full_log: None,
            }
        }
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The owner's rule: downloading, serving and running a model need a stored
/// NeuroBrix session (a cached one counts offline). Gives the session key.
fn signed_in(app: &AppHandle) -> Result<String, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    auth::require_signed_in(&dir)
}

/// Where the files the engine makes are saved.
fn outputs_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join("outputs"))
        .map_err(|e| format!("Could not resolve app data dir: {e}"))
}

#[tauri::command]
async fn inference_chat_stream(
    request: ChatStreamRequest,
    app: AppHandle,
    on_event: Channel<StreamEvent>,
    manager: State<'_, InferenceManager>,
    serve_manager: State<'_, ServeManager>,
    activity: State<'_, updater::Activity>,
) -> Result<(), String> {
    let _generating = activity.begin(updater::ActivityKind::Generation)?;
    signed_in(&app)?;
    let access = serve_manager.access(&current_settings(&app))?;
    let dir = outputs_dir(&app)?;
    manager.chat_stream(request, &access, &dir, on_event).await
}

#[tauri::command]
fn inference_cancel(manager: State<'_, InferenceManager>) -> bool {
    manager.cancel()
}

#[tauri::command]
async fn inference_generate_media(
    request: MediaRequest,
    app: AppHandle,
    manager: State<'_, InferenceManager>,
    serve_manager: State<'_, ServeManager>,
    activity: State<'_, updater::Activity>,
) -> Result<MediaReply, String> {
    let _generating = activity.begin(updater::ActivityKind::Generation)?;
    signed_in(&app)?;
    let access = serve_manager.access(&current_settings(&app))?;
    let dir = outputs_dir(&app)?;
    manager.generate_media(request, &access, &dir).await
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
    let trimmed_engine = settings.engine_executable_path.trim();
    if !trimmed_engine.is_empty()
        && !engine::process::is_valid_engine_executable_path(std::path::Path::new(trimmed_engine))
    {
        return Err(
            "Configured engine path must point to a neurobrix executable (neurobrix, neurobrix.exe, neurobrix.cmd, or neurobrix.bat)."
                .into(),
        );
    }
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

/// uv's tool folder (`uv tool dir --bin`), where NBX Code's `nibux` is installed; `None` when uv
/// is not on this machine (then `nibux` is looked for on PATH only).
fn nbx_code_tool_bin(app: &AppHandle) -> Option<std::path::PathBuf> {
    let data_dir = app.path().app_data_dir().ok()?;
    let uv = engine::uv_provision::installed_uv(
        engine::interpreters::Platform::current(),
        &engine::interpreters::SystemMachine,
        &|name| which::which(name).ok(),
        &data_dir,
    )?;
    engine::installer::nbx_code_tool_bin(&engine::process::SystemProcessRunner, &uv).ok()
}

#[tauri::command]
async fn nibux_status(app: AppHandle) -> NibuxAvailability {
    tauri::async_runtime::spawn_blocking(move || {
        NibuxManager::availability(nbx_code_tool_bin(&app).as_deref())
    })
    .await
    .unwrap_or(NibuxAvailability {
        available: false,
        executable_path: None,
    })
}

/// Install NBX Code as its own uv tool (or bring it to its latest), the Code panel's
/// "Install NBX Code" action. The engine's environment is never touched.
#[tauri::command]
async fn nibux_install(app: AppHandle) -> InstallOutcome {
    let activity = app.state::<updater::Activity>();
    let _installing = match activity.begin(updater::ActivityKind::EngineInstall) {
        Ok(guard) => guard,
        Err(message) => {
            return InstallOutcome {
                success: false,
                message,
                diagnostics: None,
                full_log: None,
            }
        }
    };
    let Ok(data_dir) = app.path().app_data_dir() else {
        return InstallOutcome {
            success: false,
            message: "Studio could not find its data folder.".into(),
            diagnostics: None,
            full_log: None,
        };
    };
    tauri::async_runtime::spawn_blocking(move || {
        engine::installer::install_nbx_code(
            &engine::process::SystemProcessRunner,
            &|name| which::which(name).ok(),
            &engine::installer::Host {
                machine: &engine::interpreters::SystemMachine,
                platform: engine::interpreters::Platform::current(),
                download: &engine::uv_provision::HttpDownload,
                // not part of the first run: its outcome is shown in the Code panel
                journal: &|_| {},
                branch: None,
            },
            &data_dir,
            &|p| p.is_file(),
        )
    })
    .await
    .unwrap_or_else(|e| InstallOutcome {
        success: false,
        message: "The NBX Code install task failed to complete.".into(),
        diagnostics: Some(e.to_string()),
        full_log: None,
    })
}

#[tauri::command]
async fn nibux_run(
    request: NibuxRunRequest,
    app: AppHandle,
    on_event: Channel<NibuxStreamEvent>,
    manager: State<'_, Arc<NibuxManager>>,
    serve_manager: State<'_, ServeManager>,
    activity: State<'_, updater::Activity>,
) -> Result<(), String> {
    let _coding = activity.begin(updater::ActivityKind::CodeTask)?;
    signed_in(&app)?;
    let access = serve_manager.access(&current_settings(&app))?;
    let accept_slow_default = current_settings(&app).accept_slow_default;
    let mgr = Arc::clone(manager.inner());
    tauri::async_runtime::spawn_blocking(move || {
        let tool_bin = nbx_code_tool_bin(&app);
        mgr.run_task(
            request,
            &access,
            on_event,
            tool_bin.as_deref(),
            accept_slow_default,
        )
    })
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

/// Read-only: what answers on Studio's engine instance. A read never
/// starts or stops anything - mutations happen only on explicit user
/// action. The `Result` wrapper satisfies Tauri's requirement for async
/// commands with borrowed state; the error arm is never constructed.
#[tauri::command]
async fn daemon_status(
    manager: tauri::State<'_, DaemonManager>,
) -> Result<DaemonStatus, MutationFailure> {
    Ok(manager.read_status().await)
}

/// Start an owned daemon for an explicit model id, through the public CLI
/// only. Rejections are structured failures, never swallowed.
#[tauri::command]
async fn start_owned_daemon(
    app: AppHandle,
    manager: tauri::State<'_, DaemonManager>,
    activity: tauri::State<'_, updater::Activity>,
    model_id: String,
) -> Result<DaemonStatus, MutationFailure> {
    signed_in(&app).map_err(|message| MutationFailure::SignedOut { message })?;
    let _starting = activity
        .begin(updater::ActivityKind::ModelStart)
        .map_err(|message| MutationFailure::NotReady { message })?;
    manager.start(model_id).await
}

/// Stop the daemon this session owns - never one it does not. A stop is
/// confirmed by process exit and instance-file cleanup; a timeout falls back
/// to forced termination so no owned child is ever stranded.
#[tauri::command]
async fn stop_owned_daemon(
    manager: tauri::State<'_, DaemonManager>,
    inference: tauri::State<'_, InferenceManager>,
) -> Result<DaemonStatus, MutationFailure> {
    if manager.owns_stoppable_child() {
        inference.cancel();
    }
    manager.stop().await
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
        .manage(Arc::new(ImportManager::new()))
        .manage(Arc::new(NibuxManager::new()))
        .manage(updater::Activity::default())
        .manage(updater::PendingUpdate::<tauri_plugin_updater::Update>::default())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            // The Studio-named instance lives under the application cache
            // directory - Tauri's path API, never a hand-built location.
            let cache_dir = app.path().app_cache_dir()?;
            app.manage(DaemonManager::new(&cache_dir));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_info::get_app_info,
            auth_status,
            auth_sign_in,
            auth_cancel_sign_in,
            auth_sign_out,
            engine_discovery,
            engine_serve_flags,
            daemon_status,
            start_owned_daemon,
            stop_owned_daemon,
            serve_status,
            serve_start,
            serve_stop,
            catalog_fetch,
            inspect_model_quant_cache,
            purge_model_quant_cache,
            preview_model_plan,
            storage_report,
            storage_clear,
            keep_archive_get,
            keep_archive_set,
            catalog_import_model,
            catalog_cancel_import,
            engine_check_release,
            studio_check_and_download_update,
            studio_install_downloaded_update,
            engine_upgrade,
            inference_chat_stream,
            inference_cancel,
            inference_generate_media,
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
            nibux_install,
            nibux_run,
            nibux_stop
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            if matches!(
                event,
                tauri::RunEvent::Exit | tauri::RunEvent::ExitRequested { .. }
            ) {
                app_handle.state::<ServeManager>().stop_owned_sync();
                app_handle.state::<DaemonManager>().stop_owned_sync();
                app_handle.state::<Arc<ImportManager>>().stop_all();
                app_handle.state::<Arc<NibuxManager>>().stop_all();
                engine::process::RUNNING_CHILDREN.stop_all();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The packages of the three systems carry the app's own metadata: a `.desktop` file without a
    /// space and with a category, a license and descriptions for `.deb`/`.rpm`, the macOS release the
    /// Metal wheels need, and the publisher's name as written.
    #[test]
    fn the_packages_carry_their_metadata_on_every_system() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json");
        let binary = conf["mainBinaryName"].as_str().expect("mainBinaryName");
        assert!(!binary.contains(' '), "{binary}");
        let bundle = &conf["bundle"];
        assert_eq!(bundle["publisher"], "NeuroBrix");
        assert_eq!(bundle["license"], "LicenseRef-NeuroBrix-Studio-1.0");
        assert!(!bundle["category"].as_str().unwrap_or("").is_empty());
        assert!(!bundle["shortDescription"].as_str().unwrap_or("").is_empty());
        assert!(!bundle["longDescription"].as_str().unwrap_or("").is_empty());
        assert_eq!(bundle["macOS"]["minimumSystemVersion"], "14.0");
        let license = bundle["licenseFile"].as_str().expect("licenseFile");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(license);
        assert!(path.is_file(), "{}", path.display());
    }

    #[test]
    fn resolve_configured_engine_path_prefers_managed_env_when_setting_empty_and_respects_override()
    {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("nbx-studio-cfg-path-{nanos}"));
        let _ = std::fs::remove_dir_all(&dir);
        let managed = engine::installer::managed_engine_executable(
            engine::interpreters::Platform::current(),
            &dir.join(engine::installer::MANAGED_ENV_DIR),
        );
        std::fs::create_dir_all(managed.parent().expect("parent")).expect("create env dir");
        std::fs::write(&managed, "#!/bin/sh\nexit 0\n").expect("write managed bin");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&managed, std::fs::Permissions::from_mode(0o755))
                .expect("chmod 755");
        }

        let empty_settings = StudioSettings::default();
        assert_eq!(
            resolve_configured_engine_path(&dir, &empty_settings),
            Some(managed)
        );

        let override_settings = StudioSettings {
            engine_executable_path: "/custom/path/neurobrix".into(),
            ..StudioSettings::default()
        };
        assert_eq!(
            resolve_configured_engine_path(&dir, &override_settings),
            Some(std::path::PathBuf::from("/custom/path/neurobrix"))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_engine_install_outcome_preserves_bookkeeping_when_skipped_and_records_otherwise() {
        let mut settings = StudioSettings {
            engine_executable_path: "/dev/venv/bin/neurobrix".into(),
            ..StudioSettings::default()
        };
        settings.record_engine_install(true, "initial setup", None, true, 1_700_000_000);
        let original_path = settings.engine_executable_path.clone();
        let original_setup = settings.engine_setup_completed_at;
        let original_outcome = settings.engine_install_outcome.clone();

        let skipped = engine::installer::Executed {
            outcome: UpgradeOutcome {
                success: true,
                message: "The engine is an editable source install and was left untouched.".into(),
                diagnostics: None,
                full_log: None,
            },
            new_engine_path: None,
            setup_completed: false,
            skipped: true,
        };
        assert!(!apply_engine_install_outcome(
            &mut settings,
            &skipped,
            1_700_000_100
        ));
        assert_eq!(settings.engine_executable_path, original_path);
        assert_eq!(settings.engine_setup_completed_at, original_setup);
        assert_eq!(settings.engine_install_outcome, original_outcome);

        let recorded = engine::installer::Executed {
            outcome: UpgradeOutcome {
                success: true,
                message: "updated".into(),
                diagnostics: None,
                full_log: None,
            },
            new_engine_path: Some(std::path::PathBuf::from("/data/engine-env/bin/neurobrix")),
            setup_completed: true,
            skipped: false,
        };
        assert!(apply_engine_install_outcome(
            &mut settings,
            &recorded,
            1_700_000_200
        ));
        assert_eq!(
            settings.engine_executable_path,
            "/data/engine-env/bin/neurobrix"
        );
        assert_eq!(settings.engine_setup_completed_at, Some(1_700_000_200));
        assert_eq!(
            settings
                .engine_install_outcome
                .as_ref()
                .map(|o| (o.message.as_str(), o.finished_at)),
            Some(("updated", 1_700_000_200))
        );
    }

    /// The body of one command in this file, CRLF checkouts read the same.
    fn command_body(name: &str) -> String {
        let source = include_str!("lib.rs").replace("\r\n", "\n");
        let start = source
            .find(&format!("async fn {name}("))
            .unwrap_or_else(|| panic!("{name} is a command"));
        let end = source[start..].find("\n}\n").expect("body end") + start;
        source[start..end].to_owned()
    }

    #[test]
    fn stopping_or_switching_an_owned_daemon_cancels_its_generation() {
        for name in ["serve_stop", "serve_start"] {
            let body = command_body(name);
            let cancel = body.find("cancel_on_owned(").expect(name);
            let stop = body
                .find("manager.stop(")
                .or_else(|| body.find("manager.start("))
                .expect(name);
            assert!(cancel < stop, "{name} cancels before the daemon goes");
        }
        let helper = command_body("stop_owned_daemon");
        let cancel = helper
            .find("inference.cancel()")
            .expect("stop_owned_daemon");
        assert!(cancel < helper.find("manager.stop()").expect("stop"));
        assert!(helper.contains("manager.owns_stoppable_child()"));
    }

    #[test]
    fn every_command_that_runs_a_model_needs_a_session() {
        for name in ["serve_start", "start_owned_daemon", "inference_chat_stream"] {
            assert!(
                command_body(name).contains("signed_in(&app)"),
                "{name} checks the session"
            );
        }
    }
}

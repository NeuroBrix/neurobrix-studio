//! Cross-platform local persistence under Tauri's `appDataDir`.
//!
//! Stores:
//! - Application settings & engine flag defaults (`settings.json`)
//! - Conversation / generation history (`conversations/*.json`)
//! - Projects & shared file-based memory (`projects.json`, `<root>/nibux.md`,
//!   `<root>/.nibux/memory/*.md`) - natively compatible with `nibux` (NBX Code).

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const CURRENT_SETTINGS_SCHEMA_VERSION: u32 = 1;
const LEGACY_DEFAULT_MAX_TOKENS: u32 = 2048;

fn default_theme() -> String {
    "system".into()
}

fn default_serve_host() -> String {
    "127.0.0.1".into()
}

fn default_gpu_selection_mode() -> String {
    "all".into()
}

fn default_verbosity() -> String {
    "normal".into()
}

fn default_none_mode() -> String {
    "none".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioSettings {
    /// Settings schema version used for one-time migrations on load.
    #[serde(default, rename = "schemaVersion")]
    pub schema_version: u32,
    /// UI language: "en", "fr", "ar", "es"
    pub locale: String,
    /// UI color theme: "system", "light", or "dark"
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Optional explicit path to the `neurobrix` executable (empty = auto-detect)
    #[serde(default)]
    pub engine_executable_path: String,
    /// When the engine's own `neurobrix setup` last finished after a Studio install or update (unix seconds);
    /// none when it has not run or failed.
    #[serde(default)]
    pub engine_setup_completed_at: Option<u64>,
    /// How Studio's last engine install or update ended (done or failed, its message, when);
    /// none before the first one.
    #[serde(default)]
    pub engine_install_outcome: Option<EngineInstallOutcome>,
    /// Bind host for `neurobrix serve --http` (`--http-host`)
    #[serde(default = "default_serve_host")]
    pub serve_host: String,
    /// Loopback port for `neurobrix serve --http` (`--http-port`)
    pub serve_port: u16,
    /// Execution engine mode: "auto", "triton", "triton_sequential", "compiled" (or legacy "pytorch"), "sequential"
    pub backend: String,
    /// Prism hardware profile ID (`--hardware <id>`); empty = engine auto-generated default
    #[serde(default)]
    pub hardware_profile: String,
    /// GPU visibility mode: "all" (default), "selected" (e.g. single GPU), or "cpu_only"
    #[serde(default = "default_gpu_selection_mode")]
    pub gpu_selection_mode: String,
    /// Specific GPU indices when `gpu_selection_mode == "selected"` (sets CUDA/HIP/ROCR_VISIBLE_DEVICES)
    #[serde(default)]
    pub selected_gpu_indices: Vec<u32>,
    /// Idle VRAM auto-unload TTL in seconds (`--keep-alive`): None = default, 0 = unload after request, -1 = stay resident
    #[serde(default)]
    pub keep_alive: Option<f64>,
    /// Cap serving KV cache context window in tokens (`--max-context`)
    #[serde(default)]
    pub max_context: Option<u32>,
    /// Server idle timeout in seconds (`--timeout`, default 1800)
    #[serde(default)]
    pub serve_timeout: Option<u32>,
    /// Optional path to API key file for HTTP bearer auth (`--api-key-file`)
    #[serde(default)]
    pub api_key_file: String,
    /// Default text sampling / generation flags mapped to `/v1/chat/completions`
    pub temperature: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    pub top_p: f32,
    #[serde(default)]
    pub top_k: Option<u32>,
    #[serde(default)]
    pub repetition_penalty: Option<f32>,
    #[serde(default)]
    pub seed: Option<i64>,
    /// Default image / media generation flags mapped to `/v1/images/generations`
    pub image_steps: u32,
    pub image_size: String,
    #[serde(default)]
    pub image_guidance_scale: Option<f32>,
    /// Diagnostics verbosity: "normal", "verbose" (-v), or "debug" (-vv)
    #[serde(default = "default_verbosity")]
    pub verbosity: String,
    /// Engine 0.8 serving & runtime flags
    #[serde(default)]
    pub certified_only: bool,
    #[serde(default)]
    pub accept_slow_default: bool,
    /// Suppress engine daily update check (`NEUROBRIX_NO_UPDATE_CHECK=1`)
    #[serde(default)]
    pub disable_update_check: bool,
    /// Automatically check the latest engine version on PyPI on startup
    pub auto_check_updates: bool,
    /// Extra CLI flags passed to `neurobrix serve`
    pub extra_serve_flags: String,
    /// Runtime 2D linear weight quantization mode: "none", "int8", or "int4"
    #[serde(default = "default_none_mode")]
    pub weight_quant: String,
    /// Remove original precision weights from disk cache after quantization (`--drop-original-weights`).
    #[serde(default)]
    pub drop_original_weights: bool,
    /// KV cache quantization mode: "none", "int8", "fp8", "int4_asymmetric"
    #[serde(default = "default_none_mode")]
    pub kv_quant: String,
    /// Disk-backed tensor streaming chunk buffer budget in MB (`--ssd-stream-budget-mb`)
    #[serde(default)]
    pub ssd_stream_budget_mb: Option<u32>,
    /// Chunk size in tokens for chunked prefill (`--chunked-prefill-tokens`)
    #[serde(default)]
    pub chunked_prefill_tokens: Option<u32>,
    /// Lossless speculative decoding mode: "none" or "ngram" (`--speculative`)
    #[serde(default = "default_none_mode")]
    pub speculative: String,
}

impl Default for StudioSettings {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SETTINGS_SCHEMA_VERSION,
            locale: "en".into(),
            theme: default_theme(),
            engine_executable_path: String::new(),
            engine_setup_completed_at: None,
            engine_install_outcome: None,
            serve_host: default_serve_host(),
            serve_port: 8765,
            backend: "auto".into(),
            hardware_profile: String::new(),
            gpu_selection_mode: default_gpu_selection_mode(),
            selected_gpu_indices: vec![],
            keep_alive: None,
            max_context: None,
            serve_timeout: None,
            api_key_file: String::new(),
            temperature: 0.7,
            max_tokens: None,
            top_p: 0.95,
            top_k: None,
            repetition_penalty: None,
            seed: None,
            image_steps: 20,
            image_size: "1024x1024".into(),
            image_guidance_scale: None,
            verbosity: default_verbosity(),
            certified_only: false,
            accept_slow_default: false,
            disable_update_check: false,
            auto_check_updates: true,
            extra_serve_flags: String::new(),
            weight_quant: default_none_mode(),
            drop_original_weights: false,
            kv_quant: default_none_mode(),
            ssd_stream_budget_mb: None,
            chunked_prefill_tokens: None,
            speculative: default_none_mode(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_data_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_mime: Option<String>,
    /// On an answer: its media is the answer said aloud, shown beside its text.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spoken_reply: bool,
    /// On a user message: the pictures, sounds and videos sent with its text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::engine::inference::Attachment>,
    pub created_at: u64,
    /// On the first message the engine kept when it compacted the history: its summary of
    /// everything before, which Studio resends in place of those messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction: Option<crate::engine::inference::Compaction>,
    /// On an answer: the engine's informational note on its reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_note: Option<String>,
    /// On an answer: why it ended, as the engine said (`length`: cut at its bound or the context end).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationRecord {
    pub id: String,
    pub title: String,
    pub model_slug: String,
    pub family: String,
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub updated_at: u64,
    pub messages: Vec<StoredMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSummary {
    pub id: String,
    pub title: String,
    pub model_slug: String,
    pub family: String,
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub updated_at: u64,
    pub message_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRecord {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub created_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMemory {
    pub project_id: String,
    pub root_path: String,
    pub instructions_markdown: String,
    pub memory_files: Vec<MemoryFileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryFileEntry {
    pub name: String,
    pub content: String,
}

fn sanitize_id(id: &str) -> Result<String, String> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("Invalid identifier.".into());
    }
    Ok(trimmed.to_owned())
}

pub fn migrate_settings(settings: &mut StudioSettings) -> bool {
    if settings.schema_version < 1 {
        if settings.max_tokens == Some(LEGACY_DEFAULT_MAX_TOKENS) {
            settings.max_tokens = None;
        }
        settings.schema_version = CURRENT_SETTINGS_SCHEMA_VERSION;
        return true;
    }
    false
}

pub fn load_settings(app_data_dir: &Path) -> StudioSettings {
    let path = app_data_dir.join("settings.json");
    match fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<StudioSettings>(&text) {
            Ok(mut settings) => {
                migrate_settings(&mut settings);
                settings
            }
            Err(_) => StudioSettings::default(),
        },
        Err(_) => StudioSettings::default(),
    }
}

pub fn save_settings(app_data_dir: &Path, settings: &StudioSettings) -> Result<(), String> {
    fs::create_dir_all(app_data_dir).map_err(|e| format!("Could not create data dir: {e}"))?;
    let path = app_data_dir.join("settings.json");
    let mut to_save = settings.clone();
    to_save.schema_version = CURRENT_SETTINGS_SCHEMA_VERSION;
    let json = serde_json::to_string_pretty(&to_save).map_err(|e| e.to_string())?;
    fs::write(&path, json).map_err(|e| format!("Could not write settings: {e}"))
}

fn conversations_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("conversations")
}

pub fn list_conversations(app_data_dir: &Path) -> Result<Vec<ConversationSummary>, String> {
    let dir = conversations_dir(app_data_dir);
    if !dir.exists() {
        return Ok(vec![]);
    }
    let mut summaries = Vec::new();
    let entries = fs::read_dir(&dir).map_err(|e| format!("Could not read conversations: {e}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(text) = fs::read_to_string(&path) {
            if let Ok(rec) = serde_json::from_str::<ConversationRecord>(&text) {
                summaries.push(ConversationSummary {
                    id: rec.id,
                    title: rec.title,
                    model_slug: rec.model_slug,
                    family: rec.family,
                    mode: rec.mode,
                    project_id: rec.project_id,
                    updated_at: rec.updated_at,
                    message_count: rec.messages.len(),
                });
            }
        }
    }
    summaries.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
    Ok(summaries)
}

pub fn load_conversation(app_data_dir: &Path, id: &str) -> Result<ConversationRecord, String> {
    let safe_id = sanitize_id(id)?;
    let path = conversations_dir(app_data_dir).join(format!("{safe_id}.json"));
    let text = fs::read_to_string(&path).map_err(|e| format!("Conversation not found: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("Corrupt conversation file: {e}"))
}

pub fn save_conversation(app_data_dir: &Path, record: &ConversationRecord) -> Result<(), String> {
    let safe_id = sanitize_id(&record.id)?;
    let dir = conversations_dir(app_data_dir);
    fs::create_dir_all(&dir).map_err(|e| format!("Could not create conversations dir: {e}"))?;
    let path = dir.join(format!("{safe_id}.json"));
    let json = serde_json::to_string_pretty(record).map_err(|e| e.to_string())?;
    fs::write(&path, json).map_err(|e| format!("Could not save conversation: {e}"))
}

pub fn delete_conversation(app_data_dir: &Path, id: &str) -> Result<(), String> {
    let safe_id = sanitize_id(id)?;
    let path = conversations_dir(app_data_dir).join(format!("{safe_id}.json"));
    if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("Could not delete conversation: {e}"))?;
    }
    Ok(())
}

pub fn list_projects(app_data_dir: &Path) -> Result<Vec<ProjectRecord>, String> {
    let path = app_data_dir.join("projects.json");
    if !path.exists() {
        return Ok(vec![]);
    }
    let text =
        fs::read_to_string(&path).map_err(|e| format!("Could not read projects.json: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("Corrupt projects.json: {e}"))
}

pub fn save_project(
    app_data_dir: &Path,
    project: ProjectRecord,
) -> Result<Vec<ProjectRecord>, String> {
    let safe_id = sanitize_id(&project.id)?;
    if project.name.trim().is_empty() {
        return Err("Project name must not be empty.".into());
    }
    let mut projects = list_projects(app_data_dir)?;
    let root = if project.root_path.trim().is_empty() {
        app_data_dir.join("projects").join(&safe_id)
    } else {
        PathBuf::from(project.root_path.trim())
    };
    fs::create_dir_all(root.join(".nibux").join("memory"))
        .map_err(|e| format!("Could not initialize project memory directory: {e}"))?;
    let instructions_path = root.join("nibux.md");
    if !instructions_path.exists() {
        let initial = format!(
            "# {}\n\nProject instructions and shared memory for NeuroBrix Studio and nibux.\n",
            project.name.trim()
        );
        fs::write(&instructions_path, initial)
            .map_err(|e| format!("Could not create nibux.md: {e}"))?;
    }

    let record = ProjectRecord {
        id: safe_id.clone(),
        name: project.name.trim().to_owned(),
        root_path: root.to_string_lossy().into_owned(),
        created_at: project.created_at,
    };
    if let Some(existing) = projects.iter_mut().find(|p| p.id == safe_id) {
        *existing = record;
    } else {
        projects.push(record);
    }

    fs::create_dir_all(app_data_dir).map_err(|e| format!("Could not create data dir: {e}"))?;
    let json = serde_json::to_string_pretty(&projects).map_err(|e| e.to_string())?;
    fs::write(app_data_dir.join("projects.json"), json)
        .map_err(|e| format!("Could not write projects.json: {e}"))?;
    Ok(projects)
}

pub fn read_project_memory(app_data_dir: &Path, project_id: &str) -> Result<ProjectMemory, String> {
    let projects = list_projects(app_data_dir)?;
    let project = projects
        .into_iter()
        .find(|p| p.id == project_id)
        .ok_or_else(|| "Project not found.".to_owned())?;
    let root = PathBuf::from(&project.root_path);
    let instructions_markdown = fs::read_to_string(root.join("nibux.md")).unwrap_or_default();

    let mut memory_files = Vec::new();
    let mem_dir = root.join(".nibux").join("memory");
    if let Ok(entries) = fs::read_dir(&mem_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("md") {
                if let (Some(name), Ok(content)) = (
                    path.file_name().and_then(|n| n.to_str()),
                    fs::read_to_string(&path),
                ) {
                    memory_files.push(MemoryFileEntry {
                        name: name.to_owned(),
                        content,
                    });
                }
            }
        }
    }
    memory_files.sort_by(|a, b| a.name.cmp(&b.name));

    Ok(ProjectMemory {
        project_id: project.id,
        root_path: project.root_path,
        instructions_markdown,
        memory_files,
    })
}

pub fn write_project_instructions(
    app_data_dir: &Path,
    project_id: &str,
    markdown: &str,
) -> Result<(), String> {
    let projects = list_projects(app_data_dir)?;
    let project = projects
        .into_iter()
        .find(|p| p.id == project_id)
        .ok_or_else(|| "Project not found.".to_owned())?;
    let root = PathBuf::from(&project.root_path);
    fs::create_dir_all(&root).map_err(|e| format!("Could not create project dir: {e}"))?;
    fs::write(root.join("nibux.md"), markdown).map_err(|e| format!("Could not save nibux.md: {e}"))
}

/// The end of an engine install or update, as Studio stored it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineInstallOutcome {
    /// "done" or "failed"
    pub state: String,
    pub message: String,
    /// unix seconds
    pub finished_at: u64,
}

impl StudioSettings {
    /// Records how an engine install or update ended: the outcome always; the engine path when
    /// one was made; the setup time only when its setup finished.
    pub fn record_engine_install(
        &mut self,
        success: bool,
        message: &str,
        engine_path: Option<&str>,
        setup_completed: bool,
        now: u64,
    ) {
        if let Some(path) = engine_path {
            self.engine_executable_path = path.to_string();
        }
        self.engine_setup_completed_at = setup_completed.then_some(now);
        self.engine_install_outcome = Some(EngineInstallOutcome {
            state: if success { "done" } else { "failed" }.into(),
            message: message.to_string(),
            finished_at: now,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!("nbx_studio_{label}_{nanos}"))
    }

    #[test]
    fn a_failed_engine_install_is_recorded_with_its_message_and_end_time() {
        let mut settings = StudioSettings::default();
        settings.record_engine_install(false, "No Python can run the engine.", None, false, 42);
        assert_eq!(settings.engine_executable_path, "");
        assert_eq!(settings.engine_setup_completed_at, None);
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(
            json["engineInstallOutcome"],
            serde_json::json!({"state": "failed", "message": "No Python can run the engine.", "finishedAt": 42})
        );
    }

    #[test]
    fn a_finished_engine_install_is_recorded_with_its_path_and_setup_time() {
        let mut settings = StudioSettings::default();
        settings.record_engine_install(true, "Installed.", Some("/env/bin/neurobrix"), true, 7);
        assert_eq!(settings.engine_executable_path, "/env/bin/neurobrix");
        assert_eq!(settings.engine_setup_completed_at, Some(7));
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(json["engineInstallOutcome"]["state"], "done");
        assert_eq!(json["engineInstallOutcome"]["finishedAt"], 7);
    }

    #[test]
    fn settings_and_conversations_round_trip() {
        let dir = unique_temp_dir("conv");
        let _ = fs::remove_dir_all(&dir);

        let mut settings = load_settings(&dir);
        assert_eq!(settings.schema_version, CURRENT_SETTINGS_SCHEMA_VERSION);
        assert_eq!(settings.locale, "en");
        assert_eq!(settings.max_tokens, None);
        let serialized_default =
            serde_json::to_value(&settings).expect("serialize default settings");
        assert!(
            !serialized_default
                .as_object()
                .expect("object")
                .contains_key("maxTokens"),
            "default settings must omit maxTokens"
        );
        assert_eq!(
            serialized_default.get("schemaVersion"),
            Some(&serde_json::json!(CURRENT_SETTINGS_SCHEMA_VERSION))
        );
        settings.locale = "fr".into();
        settings.serve_port = 8899;
        save_settings(&dir, &settings).expect("save settings");
        let reloaded = load_settings(&dir);
        assert_eq!(reloaded.locale, "fr");
        assert_eq!(reloaded.serve_port, 8899);

        let conv = ConversationRecord {
            id: "conv_1".into(),
            title: "Hello".into(),
            model_slug: "Qwen/Qwen2.5-Coder-7B".into(),
            family: "CODE".into(),
            mode: "chat".into(),
            project_id: None,
            updated_at: 12345,
            messages: vec![StoredMessage {
                id: "m1".into(),
                role: "user".into(),
                content: "Hi".into(),
                reasoning: None,
                media_data_url: None,
                media_path: None,
                media_mime: None,
                spoken_reply: true,
                attachments: Vec::new(),
                created_at: 12345,
                compaction: Some(crate::engine::inference::Compaction {
                    compacted_messages: 4,
                    summary: "We spoke of Paris.".into(),
                    header: "[Compacted:]".into(),
                    replaces: 1,
                    messages: vec![crate::engine::inference::HeadMessage {
                        role: "user".into(),
                        content: "[Compacted:]\nWe spoke of Paris.\n\nHi".into(),
                    }],
                }),
                engine_note: Some("max_tokens 9000 is past the context".into()),
                finish_reason: Some("length".into()),
            }],
        };
        save_conversation(&dir, &conv).expect("save conv");
        let list = list_conversations(&dir).expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "conv_1");
        let reloaded = load_conversation(&dir, "conv_1").expect("load conv");
        assert_eq!(
            reloaded.messages[0].compaction, conv.messages[0].compaction,
            "a conversation keeps where the engine compacted it"
        );
        assert!(reloaded.messages[0].spoken_reply);
        assert_eq!(
            reloaded.messages[0].engine_note,
            conv.messages[0].engine_note
        );
        assert_eq!(
            reloaded.messages[0].finish_reason.as_deref(),
            Some("length")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_projects_json_returns_error_and_blocks_overwrite() {
        let dir = unique_temp_dir("corrupt_proj");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(dir.join("projects.json"), "{not valid json").expect("write corrupt");

        assert!(list_projects(&dir).is_err());
        assert!(save_project(
            &dir,
            ProjectRecord {
                id: "p1".into(),
                name: "Test".into(),
                root_path: String::new(),
                created_at: 1,
            }
        )
        .is_err());
        assert_eq!(
            fs::read_to_string(dir.join("projects.json")).expect("still intact"),
            "{not valid json"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_memory_creates_nibux_md() {
        let dir = unique_temp_dir("proj");
        let _ = fs::remove_dir_all(&dir);

        let projects = save_project(
            &dir,
            ProjectRecord {
                id: "proj_alpha".into(),
                name: "Alpha".into(),
                root_path: String::new(),
                created_at: 100,
            },
        )
        .expect("save project");
        assert_eq!(projects.len(), 1);

        let mem = read_project_memory(&dir, "proj_alpha").expect("read mem");
        assert!(mem.instructions_markdown.contains("Alpha"));

        write_project_instructions(&dir, "proj_alpha", "# Custom\nRule 1").expect("write");
        let mem2 = read_project_memory(&dir, "proj_alpha").expect("read mem 2");
        assert_eq!(mem2.instructions_markdown, "# Custom\nRule 1");

        let _ = fs::remove_dir_all(&dir);
    }

    fn legacy_settings_json(max_tokens: u32, schema_version: Option<u32>) -> String {
        let mut obj = serde_json::json!({
            "locale": "en",
            "servePort": 8765,
            "backend": "auto",
            "temperature": 0.7,
            "maxTokens": max_tokens,
            "topP": 0.95,
            "imageSteps": 20,
            "imageSize": "1024x1024",
            "autoCheckUpdates": true,
            "extraServeFlags": ""
        });
        if let Some(version) = schema_version {
            obj["schemaVersion"] = serde_json::json!(version);
        }
        serde_json::to_string_pretty(&obj).expect("serialize test settings")
    }

    #[test]
    fn legacy_settings_without_schema_version_clears_hardcoded_2048_max_tokens() {
        let dir = unique_temp_dir("legacy_2048");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(dir.join("settings.json"), legacy_settings_json(2048, None))
            .expect("write legacy settings");

        let loaded = load_settings(&dir);
        assert_eq!(loaded.schema_version, CURRENT_SETTINGS_SCHEMA_VERSION);
        assert_eq!(loaded.max_tokens, None);
        assert_eq!(loaded.weight_quant, "none");
        assert_eq!(loaded.kv_quant, "none");
        assert_eq!(loaded.ssd_stream_budget_mb, None);
        assert_eq!(loaded.chunked_prefill_tokens, None);
        assert_eq!(loaded.speculative, "none");

        let req = crate::engine::inference::ChatStreamRequest {
            fields: Default::default(),
            base_url: "http://127.0.0.1:8765/v1".into(),
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            messages: vec![crate::engine::inference::ChatMessagePayload {
                role: "user".into(),
                content: "Hello".into(),
                attachments: Vec::new(),
            }],
            temperature: Some(loaded.temperature),
            max_tokens: loaded.max_tokens,
            top_p: Some(loaded.top_p),
            top_k: loaded.top_k,
            repetition_penalty: loaded.repetition_penalty,
            seed: loaded.seed,
            enable_thinking: None,
            accept_slow: false,
        };
        let body = crate::engine::inference::build_chat_completion_body(&req).expect("wire body");
        let wire = serde_json::to_value(&body).expect("serialize wire body");
        assert!(
            !wire.as_object().expect("object").contains_key("max_tokens"),
            "migrated legacy settings must omit max_tokens on the wire, got: {wire}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrated_settings_with_schema_version_1_preserves_explicit_2048_max_tokens() {
        let dir = unique_temp_dir("v1_2048");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(
            dir.join("settings.json"),
            legacy_settings_json(2048, Some(1)),
        )
        .expect("write v1 settings");

        let loaded = load_settings(&dir);
        assert_eq!(loaded.schema_version, 1);
        assert_eq!(loaded.max_tokens, Some(2048));

        let req = crate::engine::inference::ChatStreamRequest {
            fields: Default::default(),
            base_url: "http://127.0.0.1:8765/v1".into(),
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            messages: vec![crate::engine::inference::ChatMessagePayload {
                role: "user".into(),
                content: "Hello".into(),
                attachments: Vec::new(),
            }],
            temperature: Some(loaded.temperature),
            max_tokens: loaded.max_tokens,
            top_p: Some(loaded.top_p),
            top_k: loaded.top_k,
            repetition_penalty: loaded.repetition_penalty,
            seed: loaded.seed,
            enable_thinking: None,
            accept_slow: false,
        };
        let body = crate::engine::inference::build_chat_completion_body(&req).expect("wire body");
        let wire = serde_json::to_value(&body).expect("serialize wire body");
        assert_eq!(wire.get("max_tokens"), Some(&serde_json::json!(2048)));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_settings_without_schema_version_preserves_non_default_max_tokens() {
        let dir = unique_temp_dir("legacy_512");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(dir.join("settings.json"), legacy_settings_json(512, None))
            .expect("write legacy custom settings");

        let loaded = load_settings(&dir);
        assert_eq!(loaded.schema_version, CURRENT_SETTINGS_SCHEMA_VERSION);
        assert_eq!(loaded.max_tokens, Some(512));

        let _ = fs::remove_dir_all(&dir);
    }
}

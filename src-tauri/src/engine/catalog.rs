//! Model Hub catalogue, local cache inventory, `neurobrix import` runner, and engine update checker.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::process::{Child, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use tauri::ipc::Channel;

use super::container_range::{self, ContainerFit};
use super::discovery::EXECUTABLE_NAME;
use super::installer;
use super::process::{hidden_command, locate_executable, ProcessRunner, SystemProcessRunner};
use super::terminal::{stream_terminal_chunks, TerminalLogBuffer};
use super::version::{self, VersionError};

pub const HUB_MODELS_URL: &str = "https://neurobrix.org/api/models";
/// The engine's package index entry: its latest published version.
pub const PYPI_ENGINE_URL: &str = "https://pypi.org/pypi/neurobrix/json";
pub const HUB_REGISTRY_URL: &str = "https://neurobrix.org";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogModel {
    pub slug: String,
    pub name: String,
    pub org: String,
    pub category: String,
    pub family: String,
    pub description: String,
    pub license: String,
    pub file_size_bytes: Option<u64>,
    pub installed: bool,
    pub conversational: bool,
    /// Domain/task specialties declared by the container manifest or Hub catalogue
    /// (e.g. `["medical"]`, `["general", "text-to-image"]`). Unknown slugs are kept
    /// verbatim; `family` remains the sole driver of runtime/UI controls.
    #[serde(default)]
    pub specialties: Vec<String>,
    /// The installed container is outside the versions the engine runs: Studio offers the
    /// update that fixes it (the model's or the engine's) instead of serving it.
    #[serde(default)]
    pub container_fit: Option<ContainerFit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FamilyGroup {
    pub id: String,
    pub models: Vec<CatalogModel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalog {
    pub families: Vec<FamilyGroup>,
    pub total_models: usize,
    pub hub_reachable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ImportProgressEvent {
    Started {
        slug: String,
    },
    Log {
        line: String,
        replace: bool,
        stream: &'static str,
    },
    Completed {
        slug: String,
    },
    Failed {
        slug: String,
        reason: String,
    },
    /// The person stopped the download; what was downloaded is kept for the next attempt.
    Cancelled {
        slug: String,
    },
}

/// How an import ended, from its exit status and whether the person asked to stop it.
#[derive(Debug, PartialEq, Eq)]
enum ImportEnding {
    Completed,
    Cancelled,
    Failed,
}

/// A stop asked for after the import already finished does not undo it: the model is installed, so it
/// is reported as completed, never as "Download stopped".
fn import_ending(succeeded: bool, cancelled: bool) -> ImportEnding {
    if succeeded {
        ImportEnding::Completed
    } else if cancelled {
        ImportEnding::Cancelled
    } else {
        ImportEnding::Failed
    }
}

/// What a cancelled import returns: a stop the person asked for, not a failure.
pub const IMPORT_CANCELLED: &str = "Download stopped.";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCheck {
    pub current_version: Option<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_ahead: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What an install or upgrade did, as the Settings page shows it.
pub type UpgradeOutcome = installer::InstallOutcome;

#[derive(Deserialize)]
struct HubModelRaw {
    slug: String,
    name: String,
    #[serde(default)]
    org: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    license: String,
    #[serde(rename = "fileSize")]
    file_size: Option<serde_json::Value>,
    #[serde(default)]
    metadata: Option<HubModelMetadata>,
    #[serde(default, deserialize_with = "deserialize_specialties")]
    specialties: Vec<String>,
}

#[derive(Deserialize)]
struct HubModelMetadata {
    family: Option<String>,
}

/// The container version recorded in an installed model's manifest: `nbx_container_version`,
/// else the legacy `nbx_version`. None when the manifest cannot be read.
pub fn local_container_version(cache_dir: &std::path::Path, entry: &str) -> Option<String> {
    let text = std::fs::read_to_string(cache_dir.join(entry).join("manifest.json")).ok()?;
    let manifest: serde_json::Value = serde_json::from_str(&text).ok()?;
    ["nbx_container_version", "nbx_version"]
        .iter()
        .find_map(|key| manifest.get(*key).and_then(serde_json::Value::as_str))
        .map(str::to_owned)
}

/// Normalize a list of specialty strings: trim whitespace, drop blanks, deduplicate
/// while preserving order. Unknown values are kept verbatim.
fn normalize_specialties(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in values {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

/// Parse a JSON value as a tolerant list of specialty strings: `null`, absent, or
/// non-array values yield an empty list; non-string elements are skipped; valid strings
/// are trimmed and deduplicated preserving order. Shared by both Hub API and local
/// `manifest.json` readers.
fn parse_specialties_value(value: Option<&serde_json::Value>) -> Vec<String> {
    let Some(items) = value.and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    normalize_specialties(
        items
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_owned),
    )
}

fn deserialize_specialties<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(parse_specialties_value(value.as_ref()))
}

/// Root `"specialties"` list recorded in an installed model's `manifest.json`.
/// Returns an empty list when the manifest is absent, unreadable, or carries no valid list.
pub fn local_manifest_specialties(cache_dir: &std::path::Path, entry: &str) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(cache_dir.join(entry).join("manifest.json")) else {
        return Vec::new();
    };
    let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    parse_specialties_value(manifest.get("specialties"))
}

/// `neurobrix list --json`: each installed model's name and its cache entry (folder).
pub fn parse_local_entries(stdout: &str) -> HashMap<String, String> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(stdout) else {
        return HashMap::new();
    };
    val.get("models")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let name = item.get("name")?.as_str()?;
            let entry = item.get("entry")?.as_str()?;
            Some((name.to_owned(), entry.to_owned()))
        })
        .collect()
}

/// `neurobrix list --json`: each installed model's category, which is the family its container
/// declares. The engine writes `?` when the container declares none: that model has no entry.
pub fn parse_local_families(stdout: &str) -> HashMap<String, String> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(stdout) else {
        return HashMap::new();
    };
    val.get("models")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let name = item.get("name")?.as_str()?;
            let family = item.get("family")?.as_str()?.trim();
            (!family.is_empty() && family != "?")
                .then(|| (name.to_owned(), family.to_ascii_uppercase()))
        })
        .collect()
}

pub fn is_conversational_category(category: &str) -> bool {
    matches!(
        category.to_ascii_uppercase().as_str(),
        "LLM" | "CODE" | "VLM" | "MULTIMODAL" | "AUDIO_LLM"
    )
}

fn parse_size(value: Option<&serde_json::Value>) -> Option<u64> {
    match value {
        Some(serde_json::Value::Number(n)) => n.as_u64(),
        Some(serde_json::Value::String(s)) => s.parse::<u64>().ok(),
        _ => None,
    }
}

/// What is installed (`neurobrix list --json`): the names, and for each one outside the
/// container versions the engine runs (`info --json`), the update that fixes it. Each
/// container version is read from the model's manifest in the engine's cache.
#[derive(Default)]
pub struct LocalModels {
    pub slugs: HashSet<String>,
    pub fits: HashMap<String, ContainerFit>,
    pub specialties: HashMap<String, Vec<String>>,
    /// Installed model id -> category, from the engine (see [`parse_local_families`]).
    pub categories: HashMap<String, String>,
}

/// The group of an installed container whose own family the engine could not read.
const UNREAD_FAMILY: &str = "LOCAL";

impl LocalModels {
    /// The catalogue entry of an installed model the Hub does not list, in the category the
    /// engine reads from its container.
    fn entry(&self, slug: &str, description: &str) -> CatalogModel {
        let category = self
            .categories
            .get(slug)
            .map_or(UNREAD_FAMILY, String::as_str);
        CatalogModel {
            slug: slug.to_owned(),
            name: slug.rsplit('/').next().unwrap_or(slug).to_owned(),
            org: slug.split_once('/').map_or("local", |(o, _)| o).to_owned(),
            category: category.to_owned(),
            family: category.to_ascii_lowercase(),
            description: description.to_owned(),
            license: String::new(),
            file_size_bytes: None,
            installed: true,
            conversational: category == UNREAD_FAMILY || is_conversational_category(category),
            specialties: self.specialties_of(slug).unwrap_or_default(),
            container_fit: self.fit_of(slug),
        }
    }

    /// The fit of an installed model, looked up by the exact id the engine reported.
    fn fit_of(&self, id: &str) -> Option<ContainerFit> {
        self.fits.get(id).cloned()
    }

    /// The manifest specialties of an installed model, looked up by exact engine id.
    fn specialties_of(&self, id: &str) -> Option<Vec<String>> {
        self.specialties.get(id).filter(|s| !s.is_empty()).cloned()
    }
}

pub fn read_local(configured_path: Option<&std::path::Path>) -> LocalModels {
    let Some(executable) = locate_executable(EXECUTABLE_NAME, configured_path) else {
        return LocalModels::default();
    };
    let runner = SystemProcessRunner;
    let json = |args: &[&str]| {
        runner
            .run(&executable, args, &[], Duration::from_secs(15))
            .ok()
            .filter(|outcome| outcome.exit_code == Some(0))
            .map(|outcome| outcome.stdout)
    };
    let Some(list) = json(&["list", "--json"]) else {
        return LocalModels::default();
    };
    let Some(record) =
        json(&["info", "--json"]).and_then(|info| super::info::parse_info(&info).ok())
    else {
        return LocalModels {
            slugs: parse_local_list_json(&list),
            categories: parse_local_families(&list),
            ..LocalModels::default()
        };
    };
    let range = container_range::parse_range(record.supported_container_versions.as_ref());
    let mut fits = HashMap::new();
    let mut specialties = HashMap::new();
    if let Some(cache) = record.cache {
        for (name, entry) in parse_local_entries(&list) {
            let local = local_container_version(&cache, &entry);
            if let Some(fit) = container_range::fit(local.as_deref(), &range) {
                fits.insert(name.clone(), fit);
            }
            let specs = local_manifest_specialties(&cache, &entry);
            if !specs.is_empty() {
                specialties.insert(name, specs);
            }
        }
    }
    LocalModels {
        slugs: parse_local_list_json(&list),
        categories: parse_local_families(&list),
        fits,
        specialties,
    }
}

pub fn parse_local_list_json(stdout: &str) -> HashSet<String> {
    let mut slugs = HashSet::new();
    let Ok(val) = serde_json::from_str::<serde_json::Value>(stdout) else {
        return slugs;
    };
    let entries = val
        .as_array()
        .or_else(|| val.get("models").and_then(serde_json::Value::as_array));
    if let Some(items) = entries {
        for item in items {
            if let Some(name) = item
                .get("slug")
                .or_else(|| item.get("name"))
                .or_else(|| item.get("id"))
                .and_then(serde_json::Value::as_str)
            {
                slugs.insert(name.to_owned());
            }
        }
    }
    slugs
}

/// Fetch the NeuroBrix Hub catalogue and merge it with locally cached models, grouped by family.
pub async fn fetch_catalog(configured_path: Option<std::path::PathBuf>) -> ModelCatalog {
    let local = tokio::task::spawn_blocking(move || read_local(configured_path.as_deref()))
        .await
        .unwrap_or_default();

    let client = match reqwest::Client::builder()
        .user_agent("neurobrix-studio/0.1")
        .timeout(Duration::from_secs(15))
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            return offline_catalog(&local, format!("HTTP client error: {err}"));
        }
    };

    let raw_models: Vec<HubModelRaw> = match client.get(HUB_MODELS_URL).send().await {
        Ok(resp) if resp.status().is_success() => match resp.json::<serde_json::Value>().await {
            Ok(val) => {
                let arr = if val.is_array() {
                    Some(val)
                } else {
                    val.get("models").or_else(|| val.get("data")).cloned()
                };
                match arr.and_then(|a| serde_json::from_value::<Vec<HubModelRaw>>(a).ok()) {
                    Some(list) => list,
                    None => {
                        return offline_catalog(
                            &local,
                            "Unexpected Hub catalogue JSON format.".into(),
                        );
                    }
                }
            }
            Err(err) => {
                return offline_catalog(&local, format!("Failed to decode Hub response: {err}"));
            }
        },
        Ok(resp) => {
            return offline_catalog(&local, format!("Hub returned HTTP {}.", resp.status()));
        }
        Err(err) => {
            return offline_catalog(&local, format!("Unable to reach NeuroBrix Hub: {err}"));
        }
    };

    merge_catalog(raw_models, &local)
}

/// Merge the Hub catalogue with locally installed engine models (`neurobrix list --json`).
///
/// A Hub entry is marked installed ONLY when the engine reports its exact Hub slug; a local
/// cache directory without `name.json` (whose engine id is the bare folder name) keeps its
/// exact local id so `neurobrix serve --model <id>` finds it, in the category of its container.
/// A Hub entry nobody gives a category is left out and named in the warning, unless it is installed.
fn merge_catalog(raw_models: Vec<HubModelRaw>, local: &LocalModels) -> ModelCatalog {
    let local_slugs = &local.slugs;
    let mut grouped: BTreeMap<String, Vec<CatalogModel>> = BTreeMap::new();
    let mut seen_slugs = HashSet::new();
    let mut without_category = Vec::new();

    for raw in raw_models {
        let installed = local_slugs.contains(&raw.slug);
        let hub_family = raw.metadata.and_then(|m| m.family);
        let given = |value: &str| Some(value.trim().to_ascii_uppercase()).filter(|c| !c.is_empty());
        let Some(category) = given(&raw.category)
            .or_else(|| local.categories.get(&raw.slug).cloned())
            .or_else(|| hub_family.as_deref().and_then(given))
        else {
            // An installed one is not lost: it is listed below, as every local id the Hub did not place.
            if !installed {
                without_category.push(raw.slug);
            }
            continue;
        };
        seen_slugs.insert(raw.slug.clone());
        let conversational = is_conversational_category(&category);
        let family = hub_family.unwrap_or_else(|| category.to_ascii_lowercase());
        let container_fit = installed.then(|| local.fit_of(&raw.slug)).flatten();
        let hub_specs = normalize_specialties(raw.specialties);
        let specialties = if !hub_specs.is_empty() {
            hub_specs
        } else if installed {
            local.specialties_of(&raw.slug).unwrap_or_default()
        } else {
            Vec::new()
        };

        let model = CatalogModel {
            slug: raw.slug,
            name: raw.name,
            org: raw.org,
            conversational,
            specialties,
            category: category.clone(),
            family,
            description: raw.description,
            license: raw.license,
            file_size_bytes: parse_size(raw.file_size.as_ref()),
            installed,
            container_fit,
        };
        grouped.entry(category).or_default().push(model);
    }

    // Include every local-only engine id not matched by exact Hub slug (e.g. a local cache
    // directory without `name.json`), keeping the engine's exact local id as `slug`.
    for slug in local_slugs {
        if !seen_slugs.contains(slug) {
            let model = local.entry(slug, "Locally cached container.");
            grouped
                .entry(model.category.clone())
                .or_default()
                .push(model);
        }
    }

    let warning = (!without_category.is_empty()).then(|| {
        without_category.sort();
        format!(
            "The Hub gives no category for: {}.",
            without_category.join(", ")
        )
    });
    group_by_category(grouped, true, warning)
}

fn group_by_category(
    grouped: BTreeMap<String, Vec<CatalogModel>>,
    hub_reachable: bool,
    warning: Option<String>,
) -> ModelCatalog {
    let mut total_models = 0usize;
    let families = grouped
        .into_iter()
        .map(|(id, mut models)| {
            models.sort_by(|a, b| b.installed.cmp(&a.installed).then(a.name.cmp(&b.name)));
            total_models += models.len();
            FamilyGroup { id, models }
        })
        .collect();

    ModelCatalog {
        families,
        total_models,
        hub_reachable,
        warning,
    }
}

fn offline_catalog(local: &LocalModels, warning: String) -> ModelCatalog {
    let mut grouped: BTreeMap<String, Vec<CatalogModel>> = BTreeMap::new();
    for slug in &local.slugs {
        let model = local.entry(slug, "Locally cached container (Hub unreachable).");
        grouped
            .entry(model.category.clone())
            .or_default()
            .push(model);
    }
    group_by_category(grouped, false, Some(warning))
}

#[derive(Default)]
struct ImportState {
    shutting_down: bool,
    next_id: u64,
    running: HashMap<u64, Child>,
    /// The model each running import downloads, so the person can stop it by name.
    slugs: HashMap<u64, String>,
    /// Imports the person stopped: their exit is a cancellation, not a failure.
    cancelled: std::collections::HashSet<u64>,
    /// Imports started but whose child is not held yet, by model, with whether Cancel was
    /// pressed meanwhile: that cancel is applied the moment the child is held.
    starting: HashMap<String, bool>,
}

/// Tracks active `neurobrix import` subprocesses so application exit terminates
/// and reaps every Studio-owned import child.
#[derive(Default)]
pub struct ImportManager {
    state: Mutex<ImportState>,
}

impl ImportManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stop the running import of `slug` (the person pressed Cancel): its process tree is
    /// terminated and the import is marked cancelled. The engine keeps what it downloaded
    /// (`<name>.nbx.part`), so the next download of the model resumes from there.
    /// An import still starting (no child held yet) keeps the cancel and is stopped as soon as
    /// its child is held. Returns false when no import of `slug` is starting or running.
    pub fn cancel(&self, slug: &str) -> bool {
        let mut guard = self.state.lock().expect("import manager lock");
        if let Some(asked) = guard.starting.get_mut(slug) {
            *asked = true;
            return true;
        }
        let Some(id) = guard
            .slugs
            .iter()
            .find_map(|(id, s)| (s == slug).then_some(*id))
        else {
            return false;
        };
        guard.cancelled.insert(id);
        match guard.running.get_mut(&id) {
            Some(child) => {
                kill_import_tree(child);
                true
            }
            None => false,
        }
    }

    /// An import of `slug` is starting: a Cancel from now on is kept until its child is held.
    fn begin(&self, slug: &str) {
        let mut guard = self.state.lock().expect("import manager lock");
        guard.starting.insert(slug.to_owned(), false);
    }

    /// The start of `slug` failed before its child was held: its pending cancel goes with it.
    fn abandon(&self, slug: &str) {
        let mut guard = self.state.lock().expect("import manager lock");
        guard.starting.remove(slug);
    }

    /// Hold a started import under its model name; refused (the child handed back) once the
    /// application is shutting down.
    /// A Cancel pressed while it was starting stops it here, at once.
    fn track(&self, slug: &str, mut child: Child) -> Result<u64, Child> {
        let mut guard = self.state.lock().expect("import manager lock");
        let asked = guard.starting.remove(slug).unwrap_or(false);
        if guard.shutting_down {
            return Err(child);
        }
        let id = guard.next_id;
        guard.next_id += 1;
        if asked {
            kill_import_tree(&mut child);
            guard.cancelled.insert(id);
        }
        guard.running.insert(id, child);
        guard.slugs.insert(id, slug.to_owned());
        Ok(id)
    }

    /// Release an import once its output has ended: the child to reap (None when shutdown
    /// already reaped it) and whether the person cancelled it.
    fn take(&self, id: u64) -> (Option<Child>, bool) {
        let mut guard = self.state.lock().expect("import manager lock");
        guard.slugs.remove(&id);
        (guard.running.remove(&id), guard.cancelled.remove(&id))
    }

    pub fn stop_all(&self) {
        let children: Vec<Child> = {
            let mut guard = self.state.lock().expect("import manager lock");
            guard.shutting_down = true;
            guard.running.drain().map(|(_, child)| child).collect()
        };
        for mut child in children {
            kill_import_tree(&mut child);
            let _ = child.wait();
        }
    }

    /// Download and import a model from the NeuroBrix Hub using `neurobrix import`.
    /// Studio asks no licence question of its own and passes no licence flag: the
    /// supported engine (0.8.3 and later) needs no acceptance, so the download proceeds
    /// once the person starts it.
    pub fn import_model_blocking(
        &self,
        slug: &str,
        force: bool,
        configured_path: Option<&std::path::Path>,
        session_key: &str,
        on_event: &Channel<ImportProgressEvent>,
    ) -> Result<(), String> {
        let trimmed = slug.trim();
        if trimmed.is_empty()
            || trimmed
                .chars()
                .any(|c| c.is_whitespace() || "|;&$><`".contains(c))
        {
            return Err("Invalid model identifier.".into());
        }

        let Some(executable) = locate_executable(EXECUTABLE_NAME, configured_path) else {
            return Err(
                "The neurobrix executable was not found in PATH or Settings. Set its path in Settings (or install neurobrix) and try again.".into(),
            );
        };

        {
            let guard = self.state.lock().expect("import manager lock");
            if guard.shutting_down {
                return Err("Application is shutting down.".into());
            }
        }

        self.begin(trimmed);
        let _ = on_event.send(ImportProgressEvent::Started {
            slug: trimmed.to_owned(),
        });

        let mut cmd = hidden_command(&executable);
        cmd.args(import_args(trimmed, force))
            .envs(import_env(session_key))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                self.abandon(trimmed);
                return Err(format!("Failed to start import: {e}"));
            }
        };

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let import_id = match self.track(trimmed, child) {
            Ok(id) => id,
            Err(mut child) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Application is shutting down.".into());
            }
        };

        let out_ch = on_event.clone();
        let out_handle = std::thread::spawn(move || {
            let mut out_buf = TerminalLogBuffer::with_max_lines(1);
            if let Some(pipe) = stdout_pipe {
                stream_terminal_chunks(pipe, |chunk| {
                    for update in out_buf.push_chunk_events(&chunk) {
                        let _ = out_ch.send(ImportProgressEvent::Log {
                            line: update.text,
                            replace: update.replace,
                            stream: "stdout",
                        });
                    }
                });
            }
        });

        let err_ch = on_event.clone();
        let err_handle = std::thread::spawn(move || {
            let mut err_buf = TerminalLogBuffer::with_max_lines(10);
            if let Some(pipe) = stderr_pipe {
                stream_terminal_chunks(pipe, |chunk| {
                    for update in err_buf.push_chunk_events(&chunk) {
                        let _ = err_ch.send(ImportProgressEvent::Log {
                            line: update.text,
                            replace: update.replace,
                            stream: "stderr",
                        });
                    }
                });
            }
            err_buf.lines().to_vec()
        });

        let _ = out_handle.join();
        let stderr_tail = err_handle.join().unwrap_or_default();

        let (child_opt, cancelled) = self.take(import_id);

        let Some(mut child) = child_opt else {
            let reason = "Model import was cancelled during application shutdown.".to_owned();
            let _ = on_event.send(ImportProgressEvent::Failed {
                slug: trimmed.to_owned(),
                reason: reason.clone(),
            });
            return Err(reason);
        };

        let status = child
            .wait()
            .map_err(|e| format!("Failed waiting for import: {e}"))?;

        match import_ending(status.success(), cancelled) {
            ImportEnding::Completed => {
                if let Err(reason) =
                    confirm_installed(trimmed, list_installed(&executable).as_deref())
                {
                    let _ = on_event.send(ImportProgressEvent::Failed {
                        slug: trimmed.to_owned(),
                        reason: reason.clone(),
                    });
                    return Err(reason);
                }
                let _ = on_event.send(ImportProgressEvent::Completed {
                    slug: trimmed.to_owned(),
                });
                Ok(())
            }
            ImportEnding::Cancelled => {
                let _ = on_event.send(ImportProgressEvent::Cancelled {
                    slug: trimmed.to_owned(),
                });
                Err(IMPORT_CANCELLED.to_owned())
            }
            ImportEnding::Failed => {
                let detail = if stderr_tail.is_empty() {
                    String::new()
                } else {
                    format!(" - {}", stderr_tail.join(" | "))
                };
                let reason = format!(
                    "Model import failed (exit code: {}){detail}",
                    status
                        .code()
                        .map_or_else(|| "signal".into(), |c| c.to_string())
                );
                let _ = on_event.send(ImportProgressEvent::Failed {
                    slug: trimmed.to_owned(),
                    reason: reason.clone(),
                });
                Err(reason)
            }
        }
    }
}

/// [`ImportManager::cancel`] off the calling thread: on Windows it waits for `taskkill`, and a
/// command that waits must never hold the window's main thread.
pub async fn cancel_import(
    manager: std::sync::Arc<ImportManager>,
    slug: String,
) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || manager.cancel(slug.trim()))
        .await
        .map_err(|e| format!("Cancel task join error: {e}"))
}

/// Terminate an import and everything it started. On Windows the `neurobrix.exe` launcher
/// runs Python as its own child, so the tree is ended with `taskkill /T`; elsewhere the
/// console script is the Python process itself. The child is reaped by its owner.
fn kill_import_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let _ = hidden_command("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

/// The `neurobrix import` arguments for `slug`; `force` replaces an installed container
/// (the engine swaps the new one in only once it is extracted).
fn import_args(slug: &str, force: bool) -> Vec<&str> {
    let mut args = vec!["import", "--registry", HUB_REGISTRY_URL];
    if force {
        args.push("--force");
    }
    args.push(slug);
    args
}

/// The environment of `neurobrix import`: the NeuroBrix session key and the
/// client header. They travel in the environment, never as arguments, so no
/// process listing and no log shows the key.
fn import_env(session_key: &str) -> [(&'static str, String); 2] {
    [
        ("NEUROBRIX_TOKEN", session_key.to_owned()),
        ("NEUROBRIX_CLIENT", crate::auth::client_header()),
    ]
}

/// `neurobrix list --json` as the engine prints it, None when it cannot be read.
fn list_installed(executable: &std::path::Path) -> Option<String> {
    SystemProcessRunner
        .run(
            executable,
            &["list", "--json"],
            &[],
            Duration::from_secs(30),
        )
        .ok()
        .filter(|outcome| outcome.exit_code == Some(0))
        .map(|outcome| outcome.stdout)
}

/// An import that exited 0 is finished only when its model is in the engine's
/// local cache; otherwise the reason says what is missing.
fn confirm_installed(slug: &str, list_stdout: Option<&str>) -> Result<(), String> {
    let Some(stdout) = list_stdout else {
        return Err(format!(
            "The download ended but the installed models could not be read to confirm {slug} is in the local cache."
        ));
    };
    if parse_local_list_json(stdout).contains(slug) {
        Ok(())
    } else {
        Err(format!(
            "The download ended but {slug} is not in the local cache. Try the download again."
        ))
    }
}

impl Drop for ImportManager {
    fn drop(&mut self) {
        self.stop_all();
    }
}

/// Compare the locally installed engine version against the latest version on PyPI.
pub async fn check_latest_release(current_version: Option<String>) -> ReleaseCheck {
    let client = match reqwest::Client::builder()
        .user_agent("neurobrix-studio/0.1")
        .timeout(Duration::from_secs(10))
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            return ReleaseCheck {
                current_version,
                latest_version: None,
                update_available: false,
                installed_ahead: None,
                error: Some(err.to_string()),
            };
        }
    };

    let latest = match client.get(PYPI_ENGINE_URL).send().await {
        Ok(resp) if resp.status().is_success() => match resp.json::<serde_json::Value>().await {
            Ok(val) => val
                .get("info")
                .and_then(|info| info.get("version"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            Err(err) => {
                return ReleaseCheck {
                    current_version,
                    latest_version: None,
                    update_available: false,
                    installed_ahead: None,
                    error: Some(format!("Invalid release payload: {err}")),
                };
            }
        },
        Ok(resp) => {
            return ReleaseCheck {
                current_version,
                latest_version: None,
                update_available: false,
                installed_ahead: None,
                error: Some(format!("Release API returned HTTP {}.", resp.status())),
            };
        }
        Err(err) => {
            return ReleaseCheck {
                current_version,
                latest_version: None,
                update_available: false,
                installed_ahead: None,
                error: Some(format!("Could not reach release API: {err}")),
            };
        }
    };

    let (update_available, installed_ahead, error) =
        compare_release(current_version.as_deref(), latest.as_deref());
    ReleaseCheck {
        current_version,
        latest_version: latest,
        update_available,
        installed_ahead,
        error,
    }
}

/// Whether `latest` (PyPI's) is newer than the installed engine, both read as
/// PEP 440 versions. A version that cannot be read is said, never taken as
/// "no update".
fn compare_release(
    installed: Option<&str>,
    latest: Option<&str>,
) -> (bool, Option<bool>, Option<String>) {
    match (installed, latest) {
        (_, None) => (
            false,
            None,
            Some("The release API gave no engine version.".to_owned()),
        ),
        (None, Some(_)) => (true, None, None),
        (Some(installed), Some(latest)) => match version::is_newer(latest, installed) {
            Ok(true) => (true, None, None),
            Ok(false) => {
                let ahead = version::is_newer(installed, latest).ok();
                (false, ahead, None)
            }
            Err(VersionError::Malformed) => (
                false,
                None,
                Some(format!(
                    "Cannot compare engine versions: installed {installed:?}, latest {latest:?} \
                     (not PEP 440 versions)."
                )),
            ),
        },
    }
}

/// Where Studio's latest published release is read.
pub const STUDIO_RELEASE_URL: &str =
    "https://api.github.com/repos/NeuroBrix/neurobrix-studio/releases/latest";

/// Where a person downloads Studio by hand.
pub const STUDIO_DOWNLOAD_URL: &str = "https://neurobrix.org/studio";

/// Whether a newer Studio is published, as the update notice reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioReleaseCheck {
    pub update_available: bool,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub download_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Read the tag of Studio's latest release (`v0.1.6` or `0.1.6`) against the
/// running version. A tag that cannot be read is said, never taken as "no update".
pub fn compare_studio_release(current: &str, tag: Option<&str>) -> StudioReleaseCheck {
    let latest = tag.map(|t| t.trim().trim_start_matches(['v', 'V']).to_owned());
    let (update_available, error) = match latest.as_deref() {
        None => (
            false,
            Some("The release API gave no Studio version.".to_owned()),
        ),
        Some(latest) => match version::is_newer(latest, current) {
            Ok(newer) => (newer, None),
            Err(VersionError::Malformed) => (
                false,
                Some(format!(
                    "Cannot compare Studio versions: running {current:?}, latest {latest:?}."
                )),
            ),
        },
    };
    StudioReleaseCheck {
        update_available,
        current_version: current.to_owned(),
        latest_version: latest,
        download_url: STUDIO_DOWNLOAD_URL.to_owned(),
        error,
    }
}

/// Ask GitHub for Studio's latest release, with a short timeout so the check
/// never holds the window. A failure is an answer with its reason.
pub async fn check_studio_release() -> StudioReleaseCheck {
    let current = env!("CARGO_PKG_VERSION");
    let failed = |reason: String| StudioReleaseCheck {
        update_available: false,
        current_version: current.to_owned(),
        latest_version: None,
        download_url: STUDIO_DOWNLOAD_URL.to_owned(),
        error: Some(reason),
    };
    let client = match reqwest::Client::builder()
        .user_agent(crate::auth::client_header())
        .timeout(Duration::from_secs(10))
        .build()
    {
        Ok(c) => c,
        Err(err) => return failed(err.to_string()),
    };
    match client
        .get(STUDIO_RELEASE_URL)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => match resp.json::<serde_json::Value>().await {
            Ok(val) => compare_studio_release(
                current,
                val.get("tag_name").and_then(serde_json::Value::as_str),
            ),
            Err(err) => failed(format!("Invalid release payload: {err}")),
        },
        Ok(resp) => failed(format!("Release API returned HTTP {}.", resp.status())),
        Err(err) => failed(format!("Could not reach release API: {err}")),
    }
}

/// Install the latest engine when none is found, or upgrade the installed
/// one, through the standard Python package tools, then run the engine's own
/// `neurobrix setup -y` (see `installer`). `on_step` is told when setup starts.
pub fn install_or_upgrade_engine_blocking(
    configured_path: Option<&std::path::Path>,
    data_dir: &std::path::Path,
    branch: Option<installer::EngineBranch>,
    on_step: &dyn Fn(installer::Step),
) -> installer::Executed {
    let located = locate_executable(EXECUTABLE_NAME, configured_path)
        .map(|path| std::fs::canonicalize(&path).unwrap_or(path));
    let plan = installer::plan(
        located.as_deref(),
        data_dir,
        installer::local_engine_unsupported(),
        &|path| path.is_file(),
    );
    let journal = super::journal::Journal::in_dir(data_dir);
    let write = |line: &str| {
        if let Err(err) = journal.write(line) {
            // the journal is a witness: its failure is said, and the install goes on
            eprintln!("Studio could not write its first-run journal: {err}");
        }
    };
    write("engine install starts");
    installer::execute_then_setup(
        plan,
        located.as_deref(),
        &SystemProcessRunner,
        &|name| which::which(name).ok(),
        on_step,
        &installer::Host {
            machine: &super::interpreters::SystemMachine,
            platform: super::interpreters::Platform::current(),
            download: &super::uv_provision::HttpDownload,
            journal: &write,
            branch,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_studio_tag_is_an_update_with_the_web_link() {
        let check = compare_studio_release("0.1.5", Some("v0.1.6"));
        assert!(check.update_available);
        assert_eq!(check.latest_version.as_deref(), Some("0.1.6"));
        assert_eq!(check.current_version, "0.1.5");
        assert_eq!(check.download_url, "https://neurobrix.org/studio");
        assert!(check.error.is_none());
    }

    #[test]
    fn the_same_or_an_older_studio_tag_is_no_update() {
        assert!(!compare_studio_release("0.1.6", Some("0.1.6")).update_available);
        assert!(!compare_studio_release("0.1.6", Some("v0.1.5")).update_available);
    }

    #[test]
    fn an_unreadable_studio_tag_is_said_not_hidden() {
        let none = compare_studio_release("0.1.6", None);
        assert!(!none.update_available && none.error.is_some());
        let bad = compare_studio_release("0.1.6", Some("nightly"));
        assert!(!bad.update_available && bad.error.is_some());
    }

    mod container_version {
        use super::super::*;
        use std::path::PathBuf;

        fn cache_with(entry: &str, manifest: &str) -> PathBuf {
            let dir = std::env::temp_dir().join(format!(
                "studio-container-version-{}-{entry}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join(entry)).unwrap();
            std::fs::write(dir.join(entry).join("manifest.json"), manifest).unwrap();
            dir
        }

        #[test]
        fn the_manifest_names_the_container_version_new_key_first() {
            let cache = cache_with(
                "legacy",
                r#"{"nbx_version": "0.1", "neurotax_version": "5.0"}"#,
            );
            assert_eq!(
                local_container_version(&cache, "legacy").as_deref(),
                Some("0.1")
            );
            let cache = cache_with(
                "current",
                r#"{"nbx_version": "0.1", "nbx_container_version": "0.2"}"#,
            );
            assert_eq!(
                local_container_version(&cache, "current").as_deref(),
                Some("0.2")
            );
            assert_eq!(local_container_version(&cache, "absent"), None);
        }

        #[test]
        fn the_engine_list_gives_each_model_its_cache_entry() {
            let entries = parse_local_entries(
                r#"{"schema":"neurobrix.list/2","engine":"0.7.10","models":[{"name":"TinyLlama/TinyLlama-1.1B-Chat-v1.0","entry":"TinyLlama-1.1B-Chat-v1.0"},{"name":"x/no-entry"}]}"#,
            );
            assert_eq!(
                entries
                    .get("TinyLlama/TinyLlama-1.1B-Chat-v1.0")
                    .map(String::as_str),
                Some("TinyLlama-1.1B-Chat-v1.0")
            );
            assert_eq!(entries.len(), 1);
        }
    }
    #[cfg(unix)]
    use std::process::Command;

    /// Live check against PyPI, run by the Windows ARM64 end-to-end workflow
    /// (`cargo test -- --ignored live_release_check`). The installed engine
    /// version comes from that run; nothing in the app reads this variable.
    #[tokio::test]
    #[ignore = "network: run by the end-to-end workflow"]
    async fn live_release_check_compares_the_installed_engine_with_pypi() {
        let installed = std::env::var("NBX_E2E_ENGINE_VERSION").ok();
        let check = check_latest_release(installed.clone()).await;
        println!(
            "release check: installed={:?} latest={:?} update_available={} error={:?}",
            check.current_version, check.latest_version, check.update_available, check.error
        );
        assert!(
            check.error.is_none(),
            "release check failed: {:?}",
            check.error
        );
        let latest = check.latest_version.expect("PyPI reports a latest version");
        if let Some(installed) = installed {
            // The same PEP 440 comparison the app makes (0.7.11rc1, .post1).
            let newer =
                version::is_newer(&latest, &installed).expect("both versions are PEP 440 versions");
            assert_eq!(check.update_available, newer);
        }
    }

    #[test]
    fn a_release_candidate_or_post_release_on_pypi_is_an_update() {
        assert_eq!(
            compare_release(Some("0.7.10"), Some("0.7.11rc1")),
            (true, None, None)
        );
        assert_eq!(
            compare_release(Some("0.7.11rc1"), Some("0.7.11")),
            (true, None, None)
        );
        assert_eq!(
            compare_release(Some("0.7.11"), Some("0.7.11.post1")),
            (true, None, None)
        );
        assert_eq!(
            compare_release(Some("0.7.11.dev2"), Some("0.7.11")),
            (true, None, None)
        );
    }

    #[test]
    fn the_same_or_an_older_version_on_pypi_is_no_update() {
        assert_eq!(
            compare_release(Some("0.7.10"), Some("0.7.10")),
            (false, Some(false), None)
        );
        assert_eq!(
            compare_release(Some("0.7.10+local"), Some("0.7.10")),
            (false, Some(true), None)
        );
        assert_eq!(
            compare_release(Some("0.7.11rc1"), Some("0.7.10")),
            (false, Some(true), None)
        );
        assert_eq!(
            compare_release(Some("0.7.11"), Some("0.7.10")),
            (false, Some(true), None)
        );
    }

    #[test]
    fn no_installed_engine_makes_the_latest_an_update() {
        assert_eq!(compare_release(None, Some("0.7.10")), (true, None, None));
    }

    #[test]
    fn a_version_that_cannot_be_read_is_said_not_taken_as_no_update() {
        let (update, ahead, error) = compare_release(Some("0.7.10"), Some("latest"));
        assert!(!update);
        assert_eq!(ahead, None);
        assert!(error.expect("an error is reported").contains("\"latest\""));
        let (update, ahead, error) = compare_release(Some("0.7.10"), None);
        assert!(!update);
        assert_eq!(ahead, None);
        assert!(error.is_some());
    }

    #[test]
    fn parses_local_list_schema_array_and_object() {
        let array_json =
            r#"[{"slug":"TinyLlama/TinyLlama-1.1B-Chat-v1.0"},{"name":"Qwen/Qwen2.5-Coder-7B"}]"#;
        let set = parse_local_list_json(array_json);
        assert!(set.contains("TinyLlama/TinyLlama-1.1B-Chat-v1.0"));
        assert!(set.contains("Qwen/Qwen2.5-Coder-7B"));

        let obj_json =
            r#"{"schema":2,"models":[{"name":"xinntao/Real-ESRGAN-RealESRGAN_x4plus"}]}"#;
        let set2 = parse_local_list_json(obj_json);
        assert!(set2.contains("xinntao/Real-ESRGAN-RealESRGAN_x4plus"));
    }

    fn hub_granite() -> HubModelRaw {
        HubModelRaw {
            slug: "ibm-granite/granite-3.1-1b-a400m-instruct".into(),
            name: "granite-3.1-1b-a400m-instruct".into(),
            org: "ibm-granite".into(),
            category: "LLM".into(),
            description: "Granite MoE".into(),
            license: "Apache-2.0".into(),
            file_size: None,
            metadata: None,
            specialties: Vec::new(),
        }
    }

    #[test]
    fn local_cache_entry_without_name_json_keeps_engine_local_id_and_does_not_claim_hub_slug() {
        let mut slugs = HashSet::new();
        slugs.insert("granite-3.1-1b-a400m-instruct".to_owned());
        let local = LocalModels {
            slugs,
            ..LocalModels::default()
        };
        let catalog = merge_catalog(vec![hub_granite()], &local);

        let llm = catalog
            .families
            .iter()
            .find(|f| f.id == "LLM")
            .expect("LLM family");
        let hub_entry = llm
            .models
            .iter()
            .find(|m| m.slug == "ibm-granite/granite-3.1-1b-a400m-instruct")
            .expect("hub entry");
        assert!(
            !hub_entry.installed,
            "Hub slug must not be marked installed when engine only knows the bare local id"
        );

        let local_group = catalog
            .families
            .iter()
            .find(|f| f.id == "LOCAL")
            .expect("LOCAL family");
        assert_eq!(local_group.models.len(), 1);
        let local_entry = &local_group.models[0];
        assert_eq!(local_entry.slug, "granite-3.1-1b-a400m-instruct");
        assert_eq!(local_entry.org, "local");
        assert!(local_entry.installed);

        let installed_slugs: Vec<&str> = catalog
            .families
            .iter()
            .flat_map(|f| f.models.iter())
            .filter(|m| m.installed)
            .map(|m| m.slug.as_str())
            .collect();
        assert_eq!(installed_slugs, vec!["granite-3.1-1b-a400m-instruct"]);
    }

    #[test]
    fn hub_installed_entry_with_name_json_matches_hub_slug_without_local_duplicate() {
        let mut slugs = HashSet::new();
        slugs.insert("ibm-granite/granite-3.1-1b-a400m-instruct".to_owned());
        let local = LocalModels {
            slugs,
            ..LocalModels::default()
        };
        let catalog = merge_catalog(vec![hub_granite()], &local);

        let llm = catalog
            .families
            .iter()
            .find(|f| f.id == "LLM")
            .expect("LLM family");
        assert!(llm.models[0].installed);
        assert!(
            catalog.families.iter().all(|f| f.id != "LOCAL"),
            "exact Hub slug install must not duplicate into LOCAL"
        );
    }

    #[test]
    fn an_installed_model_the_hub_lists_without_a_category_stays_in_the_list_once() {
        let slug = "org/no-category";
        let local = LocalModels {
            slugs: HashSet::from([slug.to_owned()]),
            ..LocalModels::default()
        };
        let raw: Vec<HubModelRaw> = serde_json::from_value(serde_json::json!([
            {"slug": slug, "name": "no-category", "org": "org", "category": ""}
        ]))
        .expect("hub row");
        let catalog = merge_catalog(raw, &local);
        let listed: Vec<(&str, &str, bool)> = catalog
            .families
            .iter()
            .flat_map(|f| {
                f.models
                    .iter()
                    .map(|m| (f.id.as_str(), m.slug.as_str(), m.installed))
            })
            .collect();
        assert_eq!(listed, [("LOCAL", slug, true)]);
        assert_eq!(catalog.warning, None);
    }

    #[test]
    fn an_installed_model_the_hub_does_not_list_takes_the_family_the_engine_reads() {
        let mut slugs = HashSet::new();
        slugs.insert("Sana_1600M_1024px_MultiLing".to_owned());
        slugs.insert("my-custom-local-llm".to_owned());
        let local = LocalModels {
            slugs,
            categories: parse_local_families(
                r#"{"models":[
                    {"name":"Sana_1600M_1024px_MultiLing","family":"image"},
                    {"name":"my-custom-local-llm","family":"?"}
                ]}"#,
            ),
            ..LocalModels::default()
        };

        for catalog in [
            merge_catalog(vec![hub_granite()], &local),
            offline_catalog(&local, "offline".into()),
        ] {
            let sana = model_of(&catalog, "Sana_1600M_1024px_MultiLing");
            assert_eq!(sana.category, "IMAGE");
            assert!(sana.installed && !sana.conversational);
            // A family the engine cannot read is said unread, never guessed.
            let custom = model_of(&catalog, "my-custom-local-llm");
            assert_eq!(custom.category, UNREAD_FAMILY);
            assert!(custom.conversational);
        }
    }

    fn model_of<'a>(catalog: &'a ModelCatalog, slug: &str) -> &'a CatalogModel {
        catalog
            .families
            .iter()
            .flat_map(|f| f.models.iter())
            .find(|m| m.slug == slug)
            .expect("model in the catalogue")
    }

    #[test]
    fn a_hub_entry_without_a_category_takes_the_engine_family_or_is_named_in_the_warning() {
        let uncategorised = |slug: &str| HubModelRaw {
            slug: slug.into(),
            category: String::new(),
            ..hub_granite()
        };
        let local = LocalModels {
            slugs: HashSet::from(["org/known".to_owned()]),
            categories: HashMap::from([("org/known".to_owned(), "STT".to_owned())]),
            ..LocalModels::default()
        };
        let catalog = merge_catalog(
            vec![uncategorised("org/known"), uncategorised("org/unknown")],
            &local,
        );
        assert_eq!(model_of(&catalog, "org/known").category, "STT");
        assert!(catalog.families.iter().all(|f| f.id == "STT"));
        assert!(catalog.warning.expect("warning").contains("org/unknown"));
    }

    #[test]
    fn local_manifest_specialties_reads_root_array_and_keeps_unknown_values() {
        let dir = std::env::temp_dir().join(format!(
            "studio-manifest-specialties-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("medgemma")).unwrap();
        std::fs::write(
            dir.join("medgemma").join("manifest.json"),
            r#"{"nbx_container_version":"0.2","specialties":["medical"," custom-domain ","medical","",42]}"#,
        )
        .unwrap();
        assert_eq!(
            local_manifest_specialties(&dir, "medgemma"),
            vec!["medical".to_owned(), "custom-domain".to_owned()]
        );

        std::fs::create_dir_all(dir.join("plain")).unwrap();
        std::fs::write(
            dir.join("plain").join("manifest.json"),
            r#"{"nbx_container_version":"0.2"}"#,
        )
        .unwrap();
        assert!(local_manifest_specialties(&dir, "plain").is_empty());
        assert!(local_manifest_specialties(&dir, "missing").is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_catalog_propagates_hub_and_local_specialties_without_altering_family() {
        let hub_med = HubModelRaw {
            slug: "google/medgemma-2-E4B-it".into(),
            name: "medgemma-2-E4B-it".into(),
            org: "google".into(),
            category: "MULTIMODAL".into(),
            description: "Medical VLM".into(),
            license: "apache-2.0".into(),
            file_size: None,
            metadata: Some(HubModelMetadata {
                family: Some("multimodal".into()),
            }),
            specialties: vec!["medical".into(), "quantum-sim".into()],
        };
        let hub_prover = HubModelRaw {
            slug: "deepseek-ai/DeepSeek-Prover-V2-7B".into(),
            name: "DeepSeek-Prover-V2-7B".into(),
            org: "deepseek-ai".into(),
            category: "LLM".into(),
            description: "Formal math".into(),
            license: "MIT".into(),
            file_size: None,
            metadata: Some(HubModelMetadata {
                family: Some("llm".into()),
            }),
            specialties: Vec::new(),
        };
        let mut slugs = HashSet::new();
        slugs.insert("deepseek-ai/DeepSeek-Prover-V2-7B".to_owned());
        slugs.insert("chatterbox".to_owned());
        let mut specialties = HashMap::new();
        specialties.insert(
            "deepseek-ai/DeepSeek-Prover-V2-7B".to_owned(),
            vec!["formal-math".to_owned()],
        );
        specialties.insert("chatterbox".to_owned(), vec!["voice-cloning".to_owned()]);
        let local = LocalModels {
            slugs,
            specialties,
            categories: HashMap::from([("chatterbox".to_owned(), "TTS".to_owned())]),
            ..LocalModels::default()
        };

        let catalog = merge_catalog(vec![hub_med, hub_prover], &local);

        let mm = catalog
            .families
            .iter()
            .find(|f| f.id == "MULTIMODAL")
            .expect("MULTIMODAL family");
        assert_eq!(mm.models[0].family, "multimodal");
        assert_eq!(mm.models[0].specialties, vec!["medical", "quantum-sim"]);

        let llm = catalog
            .families
            .iter()
            .find(|f| f.id == "LLM")
            .expect("LLM family");
        assert_eq!(llm.models[0].family, "llm");
        assert_eq!(llm.models[0].specialties, vec!["formal-math"]);

        let local_group = catalog
            .families
            .iter()
            .find(|f| f.id == "TTS")
            .expect("TTS family");
        assert_eq!(local_group.models[0].slug, "chatterbox");
        assert_eq!(local_group.models[0].specialties, vec!["voice-cloning"]);

        let offline = offline_catalog(&local, "offline".into());
        let offline_chatter = offline
            .families
            .iter()
            .flat_map(|f| f.models.iter())
            .find(|m| m.slug == "chatterbox")
            .expect("offline chatterbox");
        assert_eq!(offline_chatter.specialties, vec!["voice-cloning"]);
    }

    #[test]
    fn hub_models_array_tolerates_null_and_mixed_specialties_rows() {
        let payload = serde_json::json!([
            {
                "slug": "org/null-row",
                "name": "null-row",
                "org": "org",
                "category": "LLM",
                "specialties": null
            },
            {
                "slug": "org/mixed-row",
                "name": "mixed-row",
                "org": "org",
                "category": "MULTIMODAL",
                "specialties": ["medical", 42, null, " custom-tag ", "medical", {"bad": 1}]
            },
            {
                "slug": "org/scalar-row",
                "name": "scalar-row",
                "org": "org",
                "category": "LLM",
                "specialties": "not-an-array"
            },
            {
                "slug": "org/good-row",
                "name": "good-row",
                "org": "org",
                "category": "LLM",
                "specialties": ["formal-math"]
            }
        ]);
        let parsed: Vec<HubModelRaw> = serde_json::from_value(payload)
            .expect("malformed row specialties must not fail hub catalogue");
        assert_eq!(parsed.len(), 4);
        assert!(parsed[0].specialties.is_empty());
        assert_eq!(parsed[1].specialties, vec!["medical", "custom-tag"]);
        assert!(parsed[2].specialties.is_empty());
        assert_eq!(parsed[3].specialties, vec!["formal-math"]);

        let catalog = merge_catalog(parsed, &LocalModels::default());
        assert!(catalog.hub_reachable);
        assert_eq!(catalog.total_models, 4);
        let all_models: Vec<&CatalogModel> = catalog
            .families
            .iter()
            .flat_map(|f| f.models.iter())
            .collect();
        let good = all_models
            .iter()
            .find(|m| m.slug == "org/good-row")
            .expect("good row");
        assert_eq!(good.specialties, vec!["formal-math"]);
        let mixed = all_models
            .iter()
            .find(|m| m.slug == "org/mixed-row")
            .expect("mixed row");
        assert_eq!(mixed.specialties, vec!["medical", "custom-tag"]);
    }

    #[test]
    fn classifies_conversational_categories() {
        assert!(is_conversational_category("LLM"));
        assert!(is_conversational_category("CODE"));
        assert!(is_conversational_category("VLM"));
        assert!(!is_conversational_category("IMAGE"));
        assert!(!is_conversational_category("VIDEO"));
        assert!(!is_conversational_category("UPSCALER"));
    }

    #[test]
    fn the_session_key_and_client_header_travel_in_the_environment_only() {
        let env = import_env("fake-session-key");
        assert_eq!(env[0], ("NEUROBRIX_TOKEN", "fake-session-key".to_owned()));
        assert_eq!(
            env[1],
            (
                "NEUROBRIX_CLIENT",
                format!("neurobrix-studio/{}", env!("CARGO_PKG_VERSION"))
            )
        );
        for force in [false, true] {
            let args = import_args("org/model", force);
            assert!(args.iter().all(|a| !a.contains("fake-session-key")));
            assert!(args
                .iter()
                .all(|a| !a.to_ascii_lowercase().contains("neurobrix_")));
        }
        let mut cmd = hidden_command("neurobrix");
        cmd.args(import_args("org/model", false))
            .envs(import_env("fake-session-key"));
        assert!(cmd.get_args().all(|a| a != "fake-session-key"));
        assert!(cmd
            .get_envs()
            .any(|(k, v)| k == "NEUROBRIX_TOKEN"
                && v == Some(std::ffi::OsStr::new("fake-session-key"))));
    }

    #[test]
    fn an_import_asks_no_licence_question_and_always_accepts_it_for_the_engine() {
        // Studio never refuses a download over a licence of its own: the first
        // refusal an import can meet is the engine executable, and the engine is
        // always told the licence is accepted.
        let dir = std::env::temp_dir().join(format!("nbx-import-licence-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let not_the_engine = dir.join("not-the-engine");
        let manager = ImportManager::new();
        let channel = Channel::new(|_| Ok(()));
        let err = manager
            .import_model_blocking(
                "org/model",
                false,
                Some(not_the_engine.as_path()),
                "fake-session-key",
                &channel,
            )
            .unwrap_err();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!err.to_ascii_lowercase().contains("licen"), "{err}");
        assert!(err.contains("neurobrix executable was not found"), "{err}");
        for force in [false, true] {
            assert!(!import_args("org/model", force)
                .iter()
                .any(|arg| arg.contains("licen")));
        }
    }

    #[test]
    fn a_finished_import_is_completed_only_when_the_model_is_in_the_cache() {
        let list = r#"[{"slug":"org/model"},{"name":"other"}]"#;
        assert_eq!(confirm_installed("org/model", Some(list)), Ok(()));
        let missing = confirm_installed("org/absent", Some(list)).unwrap_err();
        assert!(missing.contains("org/absent") && missing.contains("not in the local cache"));
        let unread = confirm_installed("org/model", None).unwrap_err();
        assert!(unread.contains("could not be read"));
    }

    #[test]
    fn a_stop_asked_after_the_import_finished_reports_it_installed() {
        assert_eq!(import_ending(true, true), ImportEnding::Completed);
        assert_eq!(import_ending(true, false), ImportEnding::Completed);
        assert_eq!(import_ending(false, true), ImportEnding::Cancelled);
        assert_eq!(import_ending(false, false), ImportEnding::Failed);
    }

    /// A Cancel pressed while the import is starting (before its child is held) is kept and
    /// applied the moment the child is held: the import is stopped and reported cancelled.
    #[cfg(unix)]
    #[test]
    fn a_cancel_pressed_while_the_import_starts_stops_it_once_it_is_held() {
        let manager = ImportManager::new();
        manager.begin("Tongyi-MAI/Z-Image-Turbo");
        assert!(
            manager.cancel("Tongyi-MAI/Z-Image-Turbo"),
            "a starting import takes the cancel"
        );
        let child = Command::new("sh")
            .args(["-c", "sleep 60"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep");
        let id = manager
            .track("Tongyi-MAI/Z-Image-Turbo", child)
            .expect("tracked");
        let (child, cancelled) = manager.take(id);
        assert!(cancelled, "the kept cancel marks the import cancelled");
        let status = child.expect("held").wait().expect("reaped");
        assert!(!status.success(), "the kept cancel stopped the child");
        assert!(!manager.cancel("Tongyi-MAI/Z-Image-Turbo"), "nothing left");
    }

    #[test]
    fn a_start_that_fails_leaves_no_cancel_behind_for_the_next_download() {
        let manager = ImportManager::new();
        manager.begin("Org/Model");
        manager.abandon("Org/Model");
        assert!(
            !manager.cancel("Org/Model"),
            "no import of that model is starting"
        );
    }

    #[test]
    fn the_cancel_command_runs_off_the_calling_thread_and_keeps_its_answer() {
        let manager = std::sync::Arc::new(ImportManager::new());
        assert_eq!(
            tauri::async_runtime::block_on(cancel_import(manager.clone(), "Org/Model".into())),
            Ok(false)
        );
        manager.begin("Org/Model");
        assert_eq!(
            tauri::async_runtime::block_on(cancel_import(manager, " Org/Model ".into())),
            Ok(true)
        );
    }

    #[cfg(unix)]
    #[test]
    fn cancel_stops_the_named_import_and_marks_it_cancelled() {
        let manager = ImportManager::new();
        let child = Command::new("sh")
            .args(["-c", "sleep 60"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep");
        let pid = child.id();
        let id = manager
            .track("Tongyi-MAI/Z-Image-Turbo", child)
            .expect("tracked");
        assert!(
            !manager.cancel("Other/Model"),
            "no import of that model is running"
        );
        assert!(manager.cancel("Tongyi-MAI/Z-Image-Turbo"));
        let (child, cancelled) = manager.take(id);
        assert!(cancelled, "a stopped import is reported as cancelled");
        let status = child
            .expect("still tracked until reaped")
            .wait()
            .expect("reaped");
        assert!(!status.success());
        let alive = Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(!alive, "the cancelled import (PID {pid}) is still running");
        assert!(
            !manager.cancel("Tongyi-MAI/Z-Image-Turbo"),
            "nothing left to cancel"
        );
    }

    #[test]
    fn import_arguments_replace_an_installed_container_only_when_asked() {
        assert_eq!(
            import_args("TinyLlama/TinyLlama-1.1B-Chat-v1.0", false),
            vec![
                "import",
                "--registry",
                HUB_REGISTRY_URL,
                "TinyLlama/TinyLlama-1.1B-Chat-v1.0"
            ]
        );
        assert_eq!(
            import_args("TinyLlama/TinyLlama-1.1B-Chat-v1.0", true),
            vec![
                "import",
                "--registry",
                HUB_REGISTRY_URL,
                "--force",
                "TinyLlama/TinyLlama-1.1B-Chat-v1.0"
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn import_manager_stop_all_kills_and_reaps_tracked_children() {
        let manager = ImportManager::new();
        let child = Command::new("sh")
            .args(["-c", "sleep 60"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep");
        let pid = child.id();
        {
            let mut guard = manager.state.lock().expect("import lock");
            guard.running.insert(1, child);
        }
        manager.stop_all();
        {
            let guard = manager.state.lock().expect("import lock");
            assert!(guard.shutting_down);
            assert!(guard.running.is_empty());
        }
        let alive = Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(!alive, "import child (PID {pid}) outlived stop_all");
    }
}

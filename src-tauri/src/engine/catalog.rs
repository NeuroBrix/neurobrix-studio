//! Model Hub catalogue, local cache inventory, `neurobrix import` runner, and engine update checker.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::process::{Child, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use tauri::ipc::Channel;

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
    pub installed_count: usize,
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
}

#[derive(Deserialize)]
struct HubModelMetadata {
    family: Option<String>,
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

/// Query `neurobrix list --json` to discover locally cached `.nbx` containers.
pub fn list_local_slugs(configured_path: Option<&std::path::Path>) -> HashSet<String> {
    let Some(executable) = locate_executable(EXECUTABLE_NAME, configured_path) else {
        return HashSet::new();
    };
    let runner = SystemProcessRunner;
    let Ok(outcome) = runner.run(
        &executable,
        &["list", "--json"],
        &[],
        Duration::from_secs(15),
    ) else {
        return HashSet::new();
    };
    if outcome.exit_code != Some(0) {
        return HashSet::new();
    }
    parse_local_list_json(&outcome.stdout)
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
    let local_slugs =
        tokio::task::spawn_blocking(move || list_local_slugs(configured_path.as_deref()))
            .await
            .unwrap_or_default();

    let client = match reqwest::Client::builder()
        .user_agent("neurobrix-studio/0.1")
        .timeout(Duration::from_secs(15))
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            return offline_catalog(local_slugs, format!("HTTP client error: {err}"));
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
                            local_slugs,
                            "Unexpected Hub catalogue JSON format.".into(),
                        );
                    }
                }
            }
            Err(err) => {
                return offline_catalog(
                    local_slugs,
                    format!("Failed to decode Hub response: {err}"),
                );
            }
        },
        Ok(resp) => {
            return offline_catalog(local_slugs, format!("Hub returned HTTP {}.", resp.status()));
        }
        Err(err) => {
            return offline_catalog(local_slugs, format!("Unable to reach NeuroBrix Hub: {err}"));
        }
    };

    let mut grouped: BTreeMap<String, Vec<CatalogModel>> = BTreeMap::new();
    let mut seen_slugs = HashSet::new();

    for raw in raw_models {
        let installed = local_slugs.contains(&raw.slug) || local_slugs.contains(&raw.name);
        let category = if raw.category.trim().is_empty() {
            "OTHER".to_owned()
        } else {
            raw.category.to_ascii_uppercase()
        };
        let family = raw
            .metadata
            .and_then(|m| m.family)
            .unwrap_or_else(|| category.to_ascii_lowercase());
        seen_slugs.insert(raw.slug.clone());

        let model = CatalogModel {
            slug: raw.slug,
            name: raw.name,
            org: raw.org,
            conversational: is_conversational_category(&category),
            category: category.clone(),
            family,
            description: raw.description,
            license: raw.license,
            file_size_bytes: parse_size(raw.file_size.as_ref()),
            installed,
        };
        grouped.entry(category).or_default().push(model);
    }

    // Also include any local-only models not present in the Hub list.
    for slug in &local_slugs {
        if !seen_slugs.contains(slug) {
            grouped
                .entry("LOCAL".to_owned())
                .or_default()
                .push(CatalogModel {
                    slug: slug.clone(),
                    name: slug.rsplit('/').next().unwrap_or(slug).to_owned(),
                    org: slug.split('/').next().unwrap_or("local").to_owned(),
                    category: "LOCAL".to_owned(),
                    family: "local".to_owned(),
                    description: "Locally cached container.".into(),
                    license: String::new(),
                    file_size_bytes: None,
                    installed: true,
                    conversational: true,
                });
        }
    }

    let mut total_models = 0usize;
    let mut installed_count = 0usize;
    let families = grouped
        .into_iter()
        .map(|(id, mut models)| {
            models.sort_by(|a, b| b.installed.cmp(&a.installed).then(a.name.cmp(&b.name)));
            total_models += models.len();
            installed_count += models.iter().filter(|m| m.installed).count();
            FamilyGroup { id, models }
        })
        .collect();

    ModelCatalog {
        families,
        total_models,
        installed_count,
        hub_reachable: true,
        warning: None,
    }
}

fn offline_catalog(local_slugs: HashSet<String>, warning: String) -> ModelCatalog {
    let mut models: Vec<CatalogModel> = local_slugs
        .into_iter()
        .map(|slug| CatalogModel {
            name: slug.rsplit('/').next().unwrap_or(&slug).to_owned(),
            org: slug.split('/').next().unwrap_or("local").to_owned(),
            slug,
            category: "LOCAL".to_owned(),
            family: "local".to_owned(),
            description: "Locally cached container (Hub unreachable).".into(),
            license: String::new(),
            file_size_bytes: None,
            installed: true,
            conversational: true,
        })
        .collect();
    models.sort_by(|a, b| a.name.cmp(&b.name));
    let count = models.len();
    let families = if models.is_empty() {
        vec![]
    } else {
        vec![FamilyGroup {
            id: "LOCAL".to_owned(),
            models,
        }]
    };
    ModelCatalog {
        families,
        total_models: count,
        installed_count: count,
        hub_reachable: false,
        warning: Some(warning),
    }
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
    /// Must only be invoked after explicit user confirmation in the UI.
    pub fn import_model_blocking(
        &self,
        slug: &str,
        accept_license: bool,
        configured_path: Option<&std::path::Path>,
        on_event: &Channel<ImportProgressEvent>,
    ) -> Result<(), String> {
        if !accept_license {
            return Err(
                "Explicit licence confirmation is required before downloading from the Hub.".into(),
            );
        }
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
        cmd.args([
            "import",
            "--registry",
            HUB_REGISTRY_URL,
            "--accept-license",
            trimmed,
        ])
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
                    format!(" — {}", stderr_tail.join(" | "))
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
                    error: Some(format!("Invalid release payload: {err}")),
                };
            }
        },
        Ok(resp) => {
            return ReleaseCheck {
                current_version,
                latest_version: None,
                update_available: false,
                error: Some(format!("Release API returned HTTP {}.", resp.status())),
            };
        }
        Err(err) => {
            return ReleaseCheck {
                current_version,
                latest_version: None,
                update_available: false,
                error: Some(format!("Could not reach release API: {err}")),
            };
        }
    };

    let (update_available, error) = compare_release(current_version.as_deref(), latest.as_deref());
    ReleaseCheck {
        current_version,
        latest_version: latest,
        update_available,
        error,
    }
}

/// Whether `latest` (PyPI's) is newer than the installed engine, both read as
/// PEP 440 versions. A version that cannot be read is said, never taken as
/// "no update".
fn compare_release(installed: Option<&str>, latest: Option<&str>) -> (bool, Option<String>) {
    match (installed, latest) {
        (_, None) => (
            false,
            Some("The release API gave no engine version.".to_owned()),
        ),
        (None, Some(_)) => (true, None),
        (Some(installed), Some(latest)) => match version::is_newer(latest, installed) {
            Ok(newer) => (newer, None),
            Err(VersionError::Malformed) => (
                false,
                Some(format!(
                    "Cannot compare engine versions: installed {installed:?}, latest {latest:?} \
                     (not PEP 440 versions)."
                )),
            ),
        },
    }
}

/// Install the latest engine when none is found, or upgrade the installed
/// one, through the standard Python package tools, then run the engine's own
/// `neurobrix setup -y` (see `installer`). `on_step` is told when setup starts.
pub fn install_or_upgrade_engine_blocking(
    configured_path: Option<&std::path::Path>,
    data_dir: &std::path::Path,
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
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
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
            (true, None)
        );
        assert_eq!(
            compare_release(Some("0.7.11rc1"), Some("0.7.11")),
            (true, None)
        );
        assert_eq!(
            compare_release(Some("0.7.11"), Some("0.7.11.post1")),
            (true, None)
        );
        assert_eq!(
            compare_release(Some("0.7.11.dev2"), Some("0.7.11")),
            (true, None)
        );
    }

    #[test]
    fn the_same_or_an_older_version_on_pypi_is_no_update() {
        assert_eq!(
            compare_release(Some("0.7.10"), Some("0.7.10")),
            (false, None)
        );
        assert_eq!(
            compare_release(Some("0.7.10+local"), Some("0.7.10")),
            (false, None)
        );
        assert_eq!(
            compare_release(Some("0.7.11rc1"), Some("0.7.10")),
            (false, None)
        );
    }

    #[test]
    fn no_installed_engine_makes_the_latest_an_update() {
        assert_eq!(compare_release(None, Some("0.7.10")), (true, None));
    }

    #[test]
    fn a_version_that_cannot_be_read_is_said_not_taken_as_no_update() {
        let (update, error) = compare_release(Some("0.7.10"), Some("latest"));
        assert!(!update);
        assert!(error.expect("an error is reported").contains("\"latest\""));
        let (update, error) = compare_release(Some("0.7.10"), None);
        assert!(!update);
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

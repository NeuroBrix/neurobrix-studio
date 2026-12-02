//! Lightweight lifecycle manager for `neurobrix serve --http`.
//!
//! Studio owns at most one foreground `neurobrix serve --http` child process.
//! If an external daemon is already listening on the configured loopback port,
//! Studio reports it as `External` and never terminates it.

use serde::{Deserialize, Serialize};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::discovery::EXECUTABLE_NAME;
use super::process::locate_executable;

pub const DEFAULT_SERVE_HOST: &str = "127.0.0.1";
pub const DEFAULT_SERVE_PORT: u16 = 8765;
const READINESS_TIMEOUT: Duration = Duration::from_secs(90);
const POLL_INTERVAL: Duration = Duration::from_millis(300);
const MAX_STDERR_BYTES: usize = 8192;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ServeStartConfig {
    pub model: String,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Execution mode: "auto" (engine default), "triton", "triton_sequential", "compiled" (or "pytorch"), "sequential".
    #[serde(default)]
    pub backend: Option<String>,
    /// Prism hardware profile ID (`--hardware <id>`). None/empty = auto-generated default.
    #[serde(default)]
    pub hardware_profile: Option<String>,
    /// GPU visibility mode: "all" (default), "selected" (e.g. single GPU), or "cpu_only".
    #[serde(default)]
    pub gpu_selection_mode: Option<String>,
    /// Physical GPU indices when `gpu_selection_mode == "selected"`.
    #[serde(default)]
    pub selected_gpu_indices: Vec<u32>,
    /// Idle VRAM auto-unload TTL in seconds (`--keep-alive`).
    #[serde(default)]
    pub keep_alive: Option<f64>,
    /// Cap serving KV cache context window in tokens (`--max-context`).
    #[serde(default)]
    pub max_context: Option<u32>,
    /// Server idle timeout in seconds (`--timeout`).
    #[serde(default)]
    pub timeout: Option<u32>,
    /// Optional API key file path (`--api-key-file`).
    #[serde(default)]
    pub api_key_file: Option<String>,
    /// Diagnostics verbosity: "normal", "verbose" (-v), or "debug" (-vv).
    #[serde(default)]
    pub verbosity: Option<String>,
    /// Suppress daily update check (`NEUROBRIX_NO_UPDATE_CHECK=1`).
    #[serde(default)]
    pub disable_update_check: bool,
    /// Optional extra CLI flags validated as plain tokens (never passed through a shell).
    #[serde(default)]
    pub extra_args: Vec<String>,
}

fn default_port() -> u16 {
    DEFAULT_SERVE_PORT
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "state",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ServeStatus {
    Stopped {
        port: u16,
    },
    RunningOwned {
        model: String,
        base_url: String,
        port: u16,
    },
    RunningExternal {
        models: Vec<String>,
        base_url: String,
        port: u16,
    },
    Failed {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostics: Option<String>,
    },
}

struct OwnedDaemon {
    child: Child,
    model: String,
    port: u16,
}

#[derive(Default)]
pub struct ServeManager {
    owned: Mutex<Option<OwnedDaemon>>,
}

impl ServeManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build the portable argument array for `neurobrix serve --http`.
    pub fn build_args(config: &ServeStartConfig) -> Result<Vec<String>, String> {
        let model = config.model.trim();
        if model.is_empty() {
            return Err("Model identifier must not be empty.".into());
        }
        if model.starts_with('-') {
            return Err(format!(
                "Rejected unsafe model identifier starting with '-': '{model}'."
            ));
        }
        if config.port == 0 {
            return Err("Serve port must be non-zero.".into());
        }

        let host = config
            .host
            .as_deref()
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .unwrap_or(DEFAULT_SERVE_HOST);
        if host
            .chars()
            .any(|c| c.is_whitespace() || "|;&$><`".contains(c))
        {
            return Err(format!("Rejected unsafe serve host: '{host}'."));
        }

        let mut args = vec![
            "serve".to_owned(),
            "--model".to_owned(),
            config.model.trim().to_owned(),
            "--foreground".to_owned(),
            "--http".to_owned(),
            "--http-host".to_owned(),
            host.to_owned(),
            "--http-port".to_owned(),
            config.port.to_string(),
        ];

        if let Some(hw) = config
            .hardware_profile
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if hw
                .chars()
                .any(|c| c.is_whitespace() || "|;&$><`".contains(c))
            {
                return Err(format!("Rejected unsafe hardware profile ID: '{hw}'."));
            }
            args.push("--hardware".to_owned());
            args.push(hw.to_owned());
        }

        if let Some(backend) = config.backend.as_deref().map(str::trim) {
            match backend {
                "" | "auto" => {}
                "triton" => args.push("--triton".to_owned()),
                "triton_sequential" | "triton-sequential" => {
                    args.push("--triton-sequential".to_owned())
                }
                "pytorch" | "compiled" => args.push("--compiled".to_owned()),
                "sequential" => args.push("--sequential".to_owned()),
                other => {
                    return Err(format!(
                        "Unsupported execution mode '{other}'. Expected 'auto', 'triton', 'triton_sequential', 'compiled', or 'sequential'."
                    ));
                }
            }
        }

        if let Some(keep_alive) = config.keep_alive {
            if !keep_alive.is_finite() {
                return Err("Keep-alive value must be a finite number.".into());
            }
            args.push("--keep-alive".to_owned());
            args.push(keep_alive.to_string());
        }

        if let Some(max_ctx) = config.max_context {
            if max_ctx == 0 {
                return Err("Max context must be greater than zero.".into());
            }
            args.push("--max-context".to_owned());
            args.push(max_ctx.to_string());
        }

        if let Some(timeout) = config.timeout {
            if timeout == 0 {
                return Err("Serve timeout must be greater than zero.".into());
            }
            args.push("--timeout".to_owned());
            args.push(timeout.to_string());
        }

        if let Some(key_file) = config
            .api_key_file
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            args.push("--api-key-file".to_owned());
            args.push(key_file.to_owned());
        }

        if let Some(verbosity) = config.verbosity.as_deref().map(str::trim) {
            match verbosity {
                "" | "normal" => {}
                "verbose" => args.push("-v".to_owned()),
                "debug" => args.push("-vv".to_owned()),
                other => {
                    return Err(format!(
                        "Unsupported verbosity '{other}'. Expected 'normal', 'verbose', or 'debug'."
                    ));
                }
            }
        }

        for token in &config.extra_args {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed
                .chars()
                .any(|c| c.is_whitespace() || "|;&$><`".contains(c))
            {
                return Err(format!("Rejected unsafe flag token: '{trimmed}'."));
            }
            let flag_name = trimmed.split('=').next().unwrap_or(trimmed);
            if matches!(flag_name, "--model" | "-m" | "--http-host" | "--http-port")
                || (trimmed.starts_with("-m") && !trimmed.starts_with("--"))
            {
                return Err(format!(
                    "Extra arguments cannot override lifecycle-managed option '{flag_name}'."
                ));
            }
            args.push(trimmed.to_owned());
        }

        Ok(args)
    }

    /// Build process environment overrides (e.g. GPU visibility for single-GPU / CPU-only Prism placement).
    pub fn build_env(config: &ServeStartConfig) -> Result<Vec<(String, String)>, String> {
        let mut envs = Vec::new();
        let mode = config
            .gpu_selection_mode
            .as_deref()
            .map(str::trim)
            .unwrap_or("all");

        match mode {
            "" | "all" => {}
            "cpu_only" => {
                envs.push(("CUDA_VISIBLE_DEVICES".to_owned(), String::new()));
                envs.push(("HIP_VISIBLE_DEVICES".to_owned(), String::new()));
                envs.push(("ROCR_VISIBLE_DEVICES".to_owned(), String::new()));
            }
            "selected" => {
                if config.selected_gpu_indices.is_empty() {
                    return Err(
                        "GPU selection mode is 'selected', but no GPU indices were chosen.".into(),
                    );
                }
                let joined = config
                    .selected_gpu_indices
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(",");
                envs.push(("CUDA_VISIBLE_DEVICES".to_owned(), joined.clone()));
                envs.push(("HIP_VISIBLE_DEVICES".to_owned(), joined.clone()));
                envs.push(("ROCR_VISIBLE_DEVICES".to_owned(), joined));
            }
            other => {
                return Err(format!(
                    "Unsupported GPU selection mode '{other}'. Expected 'all', 'selected', or 'cpu_only'."
                ));
            }
        }

        if config.disable_update_check {
            envs.push(("NEUROBRIX_NO_UPDATE_CHECK".to_owned(), "1".to_owned()));
        }

        Ok(envs)
    }

    pub fn base_url_for_host(host: Option<&str>, port: u16) -> String {
        let client_host = match host.map(str::trim).filter(|h| !h.is_empty()) {
            None | Some("0.0.0.0") | Some("::") | Some("[::]") => DEFAULT_SERVE_HOST,
            Some(other) => other,
        };
        if client_host.contains(':')
            && !(client_host.starts_with('[') && client_host.ends_with(']'))
        {
            format!("http://[{client_host}]:{port}/v1")
        } else {
            format!("http://{client_host}:{port}/v1")
        }
    }

    pub fn base_url(port: u16) -> String {
        Self::base_url_for_host(None, port)
    }

    /// Query current status: checks owned child health first, then probes loopback `/v1/models`.
    pub async fn status(&self, port: u16) -> ServeStatus {
        let owned_info = {
            let mut guard = self.owned.lock().expect("serve manager lock");
            if let Some(daemon) = guard.as_mut() {
                match daemon.child.try_wait() {
                    Ok(Some(exit)) => {
                        let code = exit.code();
                        *guard = None;
                        return ServeStatus::Failed {
                            reason: format!(
                                "The engine daemon exited unexpectedly (exit code: {}).",
                                code.map_or_else(|| "signal".into(), |c| c.to_string())
                            ),
                            diagnostics: None,
                        };
                    }
                    Ok(None) => Some((daemon.model.clone(), daemon.port)),
                    Err(err) => {
                        return ServeStatus::Failed {
                            reason: "Unable to inspect the owned daemon process.".into(),
                            diagnostics: Some(err.to_string()),
                        };
                    }
                }
            } else {
                None
            }
        };

        let probe_port = owned_info.as_ref().map_or(port, |(_, p)| *p);
        let base_url = Self::base_url(probe_port);

        match probe_models(&base_url).await {
            Ok(models) => {
                if let Some((model, owned_port)) = owned_info {
                    ServeStatus::RunningOwned {
                        model,
                        base_url: Self::base_url(owned_port),
                        port: owned_port,
                    }
                } else {
                    ServeStatus::RunningExternal {
                        models,
                        base_url,
                        port: probe_port,
                    }
                }
            }
            Err(_) => {
                if owned_info.is_some() {
                    ServeStatus::Failed {
                        reason:
                            "The owned daemon is running but not responding on its HTTP endpoint."
                                .into(),
                        diagnostics: None,
                    }
                } else {
                    ServeStatus::Stopped { port: probe_port }
                }
            }
        }
    }

    /// Start (or switch) a Studio-owned `neurobrix serve --http` process and wait for readiness.
    pub async fn start(
        &self,
        config: ServeStartConfig,
        configured_path: Option<std::path::PathBuf>,
    ) -> ServeStatus {
        let args = match Self::build_args(&config) {
            Ok(args) => args,
            Err(reason) => {
                return ServeStatus::Failed {
                    reason,
                    diagnostics: None,
                };
            }
        };
        let envs = match Self::build_env(&config) {
            Ok(envs) => envs,
            Err(reason) => {
                return ServeStatus::Failed {
                    reason,
                    diagnostics: None,
                };
            }
        };

        // Stop any previously owned daemon before starting the new model.
        self.stop_owned_sync();

        let base_url = Self::base_url_for_host(config.host.as_deref(), config.port);

        // If an external daemon is already listening on this port, do not collide or kill it.
        if let Ok(models) = probe_models(&base_url).await {
            return ServeStatus::RunningExternal {
                models,
                base_url,
                port: config.port,
            };
        }

        let Some(executable) = locate_executable(EXECUTABLE_NAME, configured_path.as_deref())
        else {
            return ServeStatus::Failed {
                reason: "The neurobrix executable was not found in PATH or Settings. Set its path in Settings or install neurobrix.".into(),
                diagnostics: None,
            };
        };

        let mut cmd = Command::new(&executable);
        cmd.args(&args)
            .envs(envs)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                return ServeStatus::Failed {
                    reason: "Failed to spawn neurobrix serve --http.".into(),
                    diagnostics: Some(err.to_string()),
                };
            }
        };

        let stderr_buf = Arc::new(Mutex::new(String::new()));
        if let Some(mut pipe) = child.stderr.take() {
            let sink = Arc::clone(&stderr_buf);
            thread::spawn(move || {
                let mut chunk = [0u8; 2048];
                loop {
                    match pipe.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let text = String::from_utf8_lossy(&chunk[..n]);
                            if let Ok(mut buf) = sink.lock() {
                                if buf.len() < MAX_STDERR_BYTES {
                                    buf.push_str(&text);
                                }
                            }
                        }
                    }
                }
            });
        }

        {
            let mut guard = self.owned.lock().expect("serve manager lock");
            *guard = Some(OwnedDaemon {
                child,
                model: config.model.clone(),
                port: config.port,
            });
        }

        let deadline = Instant::now() + READINESS_TIMEOUT;
        while Instant::now() < deadline {
            // Check whether the child died while loading weights.
            let exited: Option<Option<i32>> = {
                let mut guard = self.owned.lock().expect("serve manager lock");
                if let Some(daemon) = guard.as_mut() {
                    if let Ok(Some(status)) = daemon.child.try_wait() {
                        let code = status.code();
                        *guard = None;
                        Some(code)
                    } else {
                        None
                    }
                } else {
                    return ServeStatus::Stopped { port: config.port };
                }
            };

            if let Some(code) = exited {
                // Give the stderr reader thread a brief moment to flush final lines.
                tokio::time::sleep(Duration::from_millis(80)).await;
                let diag = stderr_buf
                    .lock()
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
                return ServeStatus::Failed {
                    reason: format!(
                        "neurobrix serve exited before becoming ready (exit code: {}).",
                        code.map_or_else(|| "signal".into(), |c| c.to_string())
                    ),
                    diagnostics: diag,
                };
            }

            if probe_models(&base_url).await.is_ok() {
                return ServeStatus::RunningOwned {
                    model: config.model,
                    base_url,
                    port: config.port,
                };
            }

            tokio::time::sleep(POLL_INTERVAL).await;
        }

        self.stop_owned_sync();
        let diag = stderr_buf
            .lock()
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        ServeStatus::Failed {
            reason: format!(
                "Timed out waiting {}s for neurobrix serve --http to become ready.",
                READINESS_TIMEOUT.as_secs()
            ),
            diagnostics: diag,
        }
    }

    /// Stop only a Studio-owned daemon. External daemons are never terminated.
    pub fn stop(&self, port: u16) -> ServeStatus {
        self.stop_owned_sync();
        ServeStatus::Stopped { port }
    }

    pub fn stop_owned_sync(&self) {
        let mut guard = self.owned.lock().expect("serve manager lock");
        if let Some(mut daemon) = guard.take() {
            let _ = daemon.child.kill();
            let _ = daemon.child.wait();
        }
    }
}

impl Drop for ServeManager {
    fn drop(&mut self) {
        self.stop_owned_sync();
    }
}

#[derive(Deserialize)]
struct ModelsResponse {
    data: Vec<ModelIdEntry>,
}

#[derive(Deserialize)]
struct ModelIdEntry {
    id: String,
}

async fn probe_models(base_url: &str) -> Result<Vec<String>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(format!("{base_url}/models"))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let parsed: ModelsResponse = resp.json().await.map_err(|e| e.to_string())?;
    Ok(parsed.data.into_iter().map(|m| m.id).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_default_http_serve_args() {
        let cfg = ServeStartConfig {
            model: "Qwen/Qwen2.5-Coder-7B".into(),
            port: 8765,
            backend: Some("triton".into()),
            ..Default::default()
        };
        let args = ServeManager::build_args(&cfg).expect("valid config");
        assert_eq!(
            args,
            vec![
                "serve",
                "--model",
                "Qwen/Qwen2.5-Coder-7B",
                "--foreground",
                "--http",
                "--http-host",
                "127.0.0.1",
                "--http-port",
                "8765",
                "--triton",
            ]
        );
    }

    #[test]
    fn rejects_empty_model_and_shell_metacharacters() {
        let empty = ServeStartConfig {
            model: "   ".into(),
            port: 8765,
            ..Default::default()
        };
        assert!(ServeManager::build_args(&empty).is_err());

        let unsafe_flag = ServeStartConfig {
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            port: 8765,
            extra_args: vec!["--foo;rm".into()],
            ..Default::default()
        };
        assert!(ServeManager::build_args(&unsafe_flag).is_err());

        let leading_dash_model = ServeStartConfig {
            model: "--http-host=0.0.0.0".into(),
            port: 8765,
            ..Default::default()
        };
        assert!(ServeManager::build_args(&leading_dash_model).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn stop_owned_sync_kills_and_reaps_owned_child_on_exit() {
        let manager = ServeManager::new();
        let child = Command::new("sh")
            .args(["-c", "sleep 60"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep child");
        let pid = child.id();
        {
            let mut guard = manager.owned.lock().expect("serve manager lock");
            *guard = Some(OwnedDaemon {
                child,
                model: "test-model".into(),
                port: 8765,
            });
        }
        manager.stop_owned_sync();
        assert!(manager.owned.lock().expect("serve manager lock").is_none());
        // Confirm the child process is no longer alive (kill -0 fails).
        let alive = Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(
            !alive,
            "owned serve child (PID {pid}) outlived stop_owned_sync"
        );
    }

    #[test]
    fn supports_hardware_profile_all_engine_modes_and_serve_tuning_flags() {
        let cfg = ServeStartConfig {
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            host: Some("0.0.0.0".into()),
            port: 9000,
            backend: Some("compiled".into()),
            hardware_profile: Some("v100-16g".into()),
            keep_alive: Some(-1.0),
            max_context: Some(4096),
            timeout: Some(3600),
            api_key_file: Some("/etc/nbx.key".into()),
            verbosity: Some("debug".into()),
            extra_args: vec!["--extra".into()],
            ..Default::default()
        };
        let args = ServeManager::build_args(&cfg).expect("valid config");
        assert!(args.contains(&"--http-host".to_owned()));
        assert!(args.contains(&"0.0.0.0".to_owned()));
        assert!(args.contains(&"--hardware".to_owned()));
        assert!(args.contains(&"v100-16g".to_owned()));
        assert!(args.contains(&"--compiled".to_owned()));
        assert!(args.contains(&"--keep-alive".to_owned()));
        assert!(args.contains(&"-1".to_owned()));
        assert!(args.contains(&"--max-context".to_owned()));
        assert!(args.contains(&"4096".to_owned()));
        assert!(args.contains(&"--timeout".to_owned()));
        assert!(args.contains(&"3600".to_owned()));
        assert!(args.contains(&"--api-key-file".to_owned()));
        assert!(args.contains(&"/etc/nbx.key".to_owned()));
        assert!(args.contains(&"-vv".to_owned()));
        assert!(args.contains(&"--extra".to_owned()));
        assert_eq!(
            ServeManager::base_url_for_host(cfg.host.as_deref(), cfg.port),
            "http://127.0.0.1:9000/v1"
        );
    }

    #[test]
    fn builds_gpu_visibility_env_for_single_gpu_and_cpu_only() {
        let single_gpu = ServeStartConfig {
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            port: 8765,
            gpu_selection_mode: Some("selected".into()),
            selected_gpu_indices: vec![0],
            disable_update_check: true,
            ..Default::default()
        };
        let envs = ServeManager::build_env(&single_gpu).expect("valid env");
        assert!(envs.contains(&("CUDA_VISIBLE_DEVICES".to_owned(), "0".to_owned())));
        assert!(envs.contains(&("HIP_VISIBLE_DEVICES".to_owned(), "0".to_owned())));
        assert!(envs.contains(&("ROCR_VISIBLE_DEVICES".to_owned(), "0".to_owned())));
        assert!(envs.contains(&("NEUROBRIX_NO_UPDATE_CHECK".to_owned(), "1".to_owned())));

        let cpu_only = ServeStartConfig {
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            port: 8765,
            gpu_selection_mode: Some("cpu_only".into()),
            ..Default::default()
        };
        let cpu_envs = ServeManager::build_env(&cpu_only).expect("valid cpu env");
        assert!(cpu_envs.contains(&("CUDA_VISIBLE_DEVICES".to_owned(), String::new())));

        let empty_selection = ServeStartConfig {
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            port: 8765,
            gpu_selection_mode: Some("selected".into()),
            selected_gpu_indices: vec![],
            ..Default::default()
        };
        assert!(ServeManager::build_env(&empty_selection).is_err());
    }

    #[test]
    fn serve_status_serializes_base_url_as_camel_case() {
        let owned = ServeStatus::RunningOwned {
            model: "Z-Image-Turbo".into(),
            base_url: "http://127.0.0.1:8765/v1".into(),
            port: 8765,
        };
        let v = serde_json::to_value(&owned).expect("serialize RunningOwned");
        assert_eq!(v["state"], "running_owned");
        assert_eq!(v["baseUrl"], "http://127.0.0.1:8765/v1");
        assert!(v.get("base_url").is_none());

        let external = ServeStatus::RunningExternal {
            models: vec!["Z-Image-Turbo".into()],
            base_url: "http://127.0.0.1:8765/v1".into(),
            port: 8765,
        };
        let v2 = serde_json::to_value(&external).expect("serialize RunningExternal");
        assert_eq!(v2["state"], "running_external");
        assert_eq!(v2["baseUrl"], "http://127.0.0.1:8765/v1");
        assert!(v2.get("base_url").is_none());
    }

    #[test]
    fn rejects_extra_args_overriding_managed_model_or_endpoint() {
        for forbidden in [
            "--model",
            "--model=other/model",
            "-m",
            "-mother",
            "--http-host",
            "--http-host=0.0.0.0",
            "--http-port",
            "--http-port=9999",
        ] {
            let cfg = ServeStartConfig {
                model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
                port: 8765,
                extra_args: vec![forbidden.into()],
                ..Default::default()
            };
            assert!(
                ServeManager::build_args(&cfg).is_err(),
                "expected '{forbidden}' to be rejected"
            );
        }

        let allowed = ServeStartConfig {
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            port: 8765,
            extra_args: vec!["--extra".into(), "--max-batch=4".into()],
            ..Default::default()
        };
        let args = ServeManager::build_args(&allowed).expect("unrelated extra flags allowed");
        assert!(args.contains(&"--extra".to_owned()));
        assert!(args.contains(&"--max-batch=4".to_owned()));
    }

    #[test]
    fn brackets_ipv6_hosts_in_base_url() {
        assert_eq!(
            ServeManager::base_url_for_host(Some("::1"), 8765),
            "http://[::1]:8765/v1"
        );
        assert_eq!(
            ServeManager::base_url_for_host(Some("[::1]"), 8765),
            "http://[::1]:8765/v1"
        );
        assert_eq!(
            ServeManager::base_url_for_host(Some("::"), 8765),
            "http://127.0.0.1:8765/v1"
        );
        assert_eq!(
            ServeManager::base_url_for_host(Some("127.0.0.1"), 8765),
            "http://127.0.0.1:8765/v1"
        );
        assert_eq!(
            ServeManager::base_url_for_host(Some("localhost"), 8765),
            "http://localhost:8765/v1"
        );
    }
}

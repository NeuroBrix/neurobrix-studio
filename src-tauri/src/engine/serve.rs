//! Lightweight lifecycle manager for `neurobrix serve --http`.
//!
//! Studio owns at most one foreground `neurobrix serve --http` child process.
//! If an external daemon is already listening on the configured loopback port,
//! Studio reports it as `External` and never terminates it.

use serde::{Deserialize, Serialize};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::discovery::EXECUTABLE_NAME;
use super::process::locate_executable;

pub const DEFAULT_SERVE_HOST: &str = "127.0.0.1";
pub const DEFAULT_SERVE_PORT: u16 = 8765;
const READINESS_TIMEOUT: Duration = Duration::from_secs(90);
const POLL_INTERVAL: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServeStartConfig {
    pub model: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Optional backend flag: "triton" (default, zero-Torch) or "pytorch".
    pub backend: Option<String>,
    /// Optional device override (e.g., "cuda:0", "mps", "cpu").
    pub device: Option<String>,
    /// Optional extra CLI flags validated as plain tokens (never passed through a shell).
    #[serde(default)]
    pub extra_args: Vec<String>,
}

fn default_port() -> u16 {
    DEFAULT_SERVE_PORT
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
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
        if config.model.trim().is_empty() {
            return Err("Model identifier must not be empty.".into());
        }
        if config.port == 0 {
            return Err("Serve port must be non-zero.".into());
        }

        let mut args = vec![
            "serve".to_owned(),
            "--model".to_owned(),
            config.model.trim().to_owned(),
            "--foreground".to_owned(),
            "--http".to_owned(),
            "--http-host".to_owned(),
            DEFAULT_SERVE_HOST.to_owned(),
            "--http-port".to_owned(),
            config.port.to_string(),
        ];

        if let Some(backend) = config.backend.as_deref().map(str::trim) {
            match backend {
                "" | "triton" => args.push("--triton".to_owned()),
                "pytorch" | "compiled" => args.push("--compiled".to_owned()),
                other => {
                    return Err(format!(
                        "Unsupported backend '{other}'. Expected 'triton' or 'pytorch'."
                    ));
                }
            }
        }

        if let Some(device) = config.device.as_deref().map(str::trim) {
            if !device.is_empty() {
                args.push("--device".to_owned());
                args.push(device.to_owned());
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
            args.push(trimmed.to_owned());
        }

        Ok(args)
    }

    pub fn base_url(port: u16) -> String {
        format!("http://{DEFAULT_SERVE_HOST}:{port}/v1")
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

        // Stop any previously owned daemon before starting the new model.
        self.stop_owned_sync();

        let base_url = Self::base_url(config.port);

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
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                return ServeStatus::Failed {
                    reason: "Failed to spawn neurobrix serve --http.".into(),
                    diagnostics: Some(err.to_string()),
                };
            }
        };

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
            {
                let mut guard = self.owned.lock().expect("serve manager lock");
                if let Some(daemon) = guard.as_mut() {
                    if let Ok(Some(status)) = daemon.child.try_wait() {
                        let code = status.code();
                        *guard = None;
                        return ServeStatus::Failed {
                            reason: format!(
                                "neurobrix serve exited before becoming ready (exit code: {}).",
                                code.map_or_else(|| "signal".into(), |c| c.to_string())
                            ),
                            diagnostics: None,
                        };
                    }
                } else {
                    return ServeStatus::Stopped { port: config.port };
                }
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
        ServeStatus::Failed {
            reason: format!(
                "Timed out waiting {}s for neurobrix serve --http to become ready.",
                READINESS_TIMEOUT.as_secs()
            ),
            diagnostics: None,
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
            device: None,
            extra_args: vec![],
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
            backend: None,
            device: None,
            extra_args: vec![],
        };
        assert!(ServeManager::build_args(&empty).is_err());

        let unsafe_flag = ServeStartConfig {
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            port: 8765,
            backend: None,
            device: None,
            extra_args: vec!["--foo;rm".into()],
        };
        assert!(ServeManager::build_args(&unsafe_flag).is_err());
    }

    #[test]
    fn supports_pytorch_backend_and_device_override() {
        let cfg = ServeStartConfig {
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            port: 9000,
            backend: Some("pytorch".into()),
            device: Some("cuda:0".into()),
            extra_args: vec!["--max-tokens".into(), "512".into()],
        };
        let args = ServeManager::build_args(&cfg).expect("valid config");
        assert!(args.contains(&"--compiled".to_owned()));
        assert!(args.contains(&"--device".to_owned()));
        assert!(args.contains(&"cuda:0".to_owned()));
        assert!(args.contains(&"--max-tokens".to_owned()));
    }
}

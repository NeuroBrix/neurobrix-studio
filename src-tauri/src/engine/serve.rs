//! Lightweight lifecycle manager for `neurobrix serve --http`.
//!
//! Studio owns at most one foreground `neurobrix serve --http` child process.
//! If an external daemon is already listening on the configured loopback port,
//! Studio reports it as `External` and never terminates it.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use super::discovery::EXECUTABLE_NAME;
use super::process::{hidden_command, locate_executable};
use super::terminal::normalize_terminal_output;

pub const DEFAULT_SERVE_HOST: &str = "127.0.0.1";
pub const DEFAULT_SERVE_PORT: u16 = 8765;
const READINESS_TIMEOUT: Duration = Duration::from_secs(90);
const POLL_INTERVAL: Duration = Duration::from_millis(300);
const MAX_STDERR_BYTES: usize = 8192;

const ALLOWED_EXTRA_VALUE_FLAGS: &[&str] = &["--max-context", "--timeout", "--keep-alive"];
const ALLOWED_EXTRA_BOOL_FLAGS: &[&str] = &["--verbose", "-v"];

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    unbracketed
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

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
    /// Require certified autotuned kernels (`NBX_AUTOTUNE_CERTIFIED_ONLY=1`).
    #[serde(default)]
    pub certified_only: bool,
    /// Pass `--accept-slow` so Prism slow plans proceed without prompting.
    #[serde(default)]
    pub accept_slow: bool,
    /// Suppress daily update check (`NEUROBRIX_NO_UPDATE_CHECK=1`).
    #[serde(default)]
    pub disable_update_check: bool,
    /// Optional extra CLI flags validated as plain tokens (never passed through a shell).
    #[serde(default)]
    pub extra_args: Vec<String>,
    /// Runtime 2D linear weight quantization mode: "none", "int8", or "int4".
    #[serde(default)]
    pub weight_quant: Option<String>,
    /// Remove original precision weights from disk cache after quantization (`--drop-original-weights`).
    #[serde(default)]
    pub drop_original_weights: bool,
    /// KV cache quantization mode: "none", "int8", "fp8", "int4_asymmetric".
    #[serde(default)]
    pub kv_quant: Option<String>,
    /// Disk-backed tensor streaming chunk buffer budget in MB (`--ssd-stream-budget-mb`).
    #[serde(default)]
    pub ssd_stream_budget_mb: Option<u32>,
    /// Chunk size in tokens for chunked prefill (`--chunked-prefill-tokens`).
    #[serde(default)]
    pub chunked_prefill_tokens: Option<u32>,
    /// Lossless speculative decoding mode: "none" or "ngram" (`--speculative`).
    #[serde(default)]
    pub speculative: Option<String>,
}

fn default_port() -> u16 {
    DEFAULT_SERVE_PORT
}

/// Parsed `[RuntimeQuant]` summary reported by `neurobrix serve` in stderr logs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeQuantSummary {
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantized_tensors: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_hits: Option<u32>,
    pub saved_mb: f64,
    pub quant_time_s: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_s: Option<f64>,
}

/// Container-driven capabilities returned by `GET /v1/capabilities`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub inputs: CapabilityInputs,
    #[serde(default)]
    pub controls: CapabilityControls,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityInputs {
    #[serde(default)]
    pub text: bool,
    #[serde(default)]
    pub image: bool,
    #[serde(default)]
    pub video: bool,
    #[serde(default)]
    pub audio: bool,
    #[serde(default, alias = "reference_audio")]
    pub reference_audio: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityControls {
    #[serde(default, alias = "negative_prompt")]
    pub negative_prompt: bool,
    #[serde(default)]
    pub thinking: ThinkingCapability,
    #[serde(default)]
    pub voices: VoicesCapability,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingCapability {
    #[serde(default)]
    pub supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct VoicesCapability {
    #[serde(default)]
    pub supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default)]
    pub items: Vec<String>,
    #[serde(default)]
    pub cloning: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runtime_quant: Option<RuntimeQuantSummary>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capabilities: Option<ModelCapabilities>,
    },
    RunningExternal {
        models: Vec<String>,
        base_url: String,
        port: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capabilities: Option<ModelCapabilities>,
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
    stderr_buf: Option<Arc<Mutex<String>>>,
}

#[derive(Default)]
struct ServeState {
    shutting_down: bool,
    owned: Option<OwnedDaemon>,
}

const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_secs(5);
const SHUTDOWN_GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_secs(3);

/// Ask an owned `neurobrix serve` process to exit cleanly (SIGTERM on Unix so
/// its cleanup handler removes `daemon.sock` and `daemon.pid`), escalating to
/// `SIGKILL` only if it does not exit within `grace`.
fn terminate_gracefully(child: &mut Child, grace: Duration) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    #[cfg(unix)]
    {
        let pid = child.id().to_string();
        let _ = hidden_command("kill")
            .args(["-TERM", &pid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let deadline = std::time::Instant::now() + grace;
        while std::time::Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(_) => break,
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = grace;
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub struct ServeManager {
    state: Mutex<ServeState>,
    start_lock: tokio::sync::Mutex<()>,
}

impl Default for ServeManager {
    fn default() -> Self {
        Self {
            state: Mutex::new(ServeState::default()),
            start_lock: tokio::sync::Mutex::new(()),
        }
    }
}

pub(crate) fn validate_hardware_profile(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(hw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if hw
        .chars()
        .any(|c| c.is_whitespace() || "|;&$><`".contains(c))
    {
        return Err(format!("Rejected unsafe hardware profile ID: '{hw}'."));
    }
    Ok(Some(hw.to_owned()))
}

pub(crate) fn backend_cli_flag(raw: Option<&str>) -> Result<Option<&'static str>, String> {
    let Some(backend) = raw.map(str::trim) else {
        return Ok(None);
    };
    match backend {
        "" | "auto" => Ok(None),
        "triton" => Ok(Some("--triton")),
        "triton_sequential" | "triton-sequential" => Ok(Some("--triton-sequential")),
        "pytorch" | "compiled" => Ok(Some("--compiled")),
        "sequential" => Ok(Some("--sequential")),
        other => Err(format!(
            "Unsupported execution mode '{other}'. Expected 'auto', 'triton', 'triton_sequential', 'compiled', or 'sequential'."
        )),
    }
}

/// Parse and sum `[RuntimeQuant]` log lines emitted by `neurobrix serve` across components.
pub(crate) fn parse_runtime_quant_from_log(log: &str) -> Option<RuntimeQuantSummary> {
    let mut mode: Option<String> = None;
    let mut quantized_tensors: u32 = 0;
    let mut has_quantized_tensors = false;
    let mut cache_hits: u32 = 0;
    let mut has_cache_hits = false;
    let mut saved_mb: f64 = 0.0;
    let mut quant_time_s: f64 = 0.0;
    let mut load_s: Option<f64> = None;
    let mut matched = false;

    for line in log.lines().filter(|l| l.contains("[RuntimeQuant]")) {
        let mut line_mode: Option<String> = None;
        let mut line_saved: Option<f64> = None;
        let mut line_quant_time: Option<f64> = None;

        for token in line.split_whitespace() {
            let Some((key, raw_val)) = token.split_once('=') else {
                continue;
            };
            let val = raw_val.trim_end_matches(',');
            match key {
                "mode" => line_mode = Some(val.to_owned()),
                "quantized_tensors" => {
                    if let Ok(n) = val.parse::<u32>() {
                        quantized_tensors = quantized_tensors.saturating_add(n);
                        has_quantized_tensors = true;
                    }
                }
                "cache_hits" => {
                    if let Ok(n) = val.parse::<u32>() {
                        cache_hits = cache_hits.saturating_add(n);
                        has_cache_hits = true;
                    }
                }
                "saved_mb" => line_saved = val.parse::<f64>().ok(),
                "quant_time_s" => line_quant_time = val.parse::<f64>().ok(),
                "load_s" => {
                    if let Ok(t) = val.parse::<f64>() {
                        load_s = Some(load_s.unwrap_or(0.0) + t);
                    }
                }
                _ => {}
            }
        }

        if let (Some(m), Some(s), Some(qt)) = (line_mode, line_saved, line_quant_time) {
            matched = true;
            mode = Some(m);
            saved_mb += s;
            quant_time_s += qt;
        }
    }

    if !matched {
        return None;
    }

    Some(RuntimeQuantSummary {
        mode: mode?,
        quantized_tensors: has_quantized_tensors.then_some(quantized_tensors),
        cache_hits: has_cache_hits.then_some(cache_hits),
        saved_mb,
        quant_time_s,
        load_s,
    })
}

#[derive(Debug, Clone, Default)]
pub struct ServeHelpCapabilities {
    pub flags: HashSet<String>,
    pub weight_quant_modes: Vec<String>,
}

type ServeHelpCache = Mutex<HashMap<(PathBuf, Option<SystemTime>), ServeHelpCapabilities>>;
static SERVE_HELP_CACHE: OnceLock<ServeHelpCache> = OnceLock::new();
const SERVE_HELP_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

pub fn is_triton_backend(backend: Option<&str>) -> bool {
    matches!(backend.map(str::trim), Some("triton" | "triton-sequential"))
}

/// Parse `--flag` tokens and accepted `--quantize-weights` choices from `neurobrix serve --help`.
pub fn parse_serve_help_capabilities(text: &str) -> ServeHelpCapabilities {
    let mut flags = HashSet::new();
    for token in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')) {
        if token.starts_with("--") && token.len() > 2 {
            flags.insert(token.to_owned());
        }
    }

    let mut quant_section = String::new();
    let mut in_quant_section = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("--quantize-weights") {
            in_quant_section = true;
            quant_section.push_str(line);
            quant_section.push(' ');
            continue;
        }
        if in_quant_section {
            if trimmed.starts_with('-') || trimmed.is_empty() {
                break;
            }
            quant_section.push_str(line);
            quant_section.push(' ');
        }
    }

    let mut weight_quant_modes = Vec::new();
    if flags.contains("--quantize-weights") {
        let words: HashSet<String> = quant_section
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|w| !w.is_empty())
            .map(|w| w.to_ascii_lowercase())
            .collect();
        for mode in ["none", "int8", "int4", "int4_hadamard"] {
            if words.contains(mode) {
                weight_quant_modes.push(mode.to_owned());
            }
        }
    }

    ServeHelpCapabilities {
        flags,
        weight_quant_modes,
    }
}

/// Probe `neurobrix serve --help` with a bounded timeout and collect supported flags and
/// `--quantize-weights` choices, cached by executable path and modification time.
pub fn probe_serve_help_capabilities(executable: &Path) -> Result<ServeHelpCapabilities, String> {
    let mtime = std::fs::metadata(executable)
        .and_then(|m| m.modified())
        .ok();
    let cache_key = (executable.to_path_buf(), mtime);
    let cache = SERVE_HELP_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(cached) = guard.get(&cache_key) {
            return Ok(cached.clone());
        }
    }

    let mut child = hidden_command(executable)
        .args(["serve", "--help"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| {
            format!(
                "Failed to run `{} serve --help`: {err}",
                executable.display()
            )
        })?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let deadline = Instant::now() + SERVE_HELP_PROBE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(format!(
                        "Timed out probing `{} serve --help` after {}s.",
                        executable.display(),
                        SERVE_HELP_PROBE_TIMEOUT.as_secs()
                    ));
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err(format!(
                    "Failed waiting for `{} serve --help`: {err}",
                    executable.display()
                ));
            }
        }
    };

    let stdout_text = out_handle.join().unwrap_or_default();
    let stderr_text = err_handle.join().unwrap_or_default();
    if !status.success() {
        return Err(format!(
            "`{} serve --help` exited with {}: {}",
            executable.display(),
            status,
            stderr_text.trim()
        ));
    }
    let text = format!("{stdout_text}\n{stderr_text}");
    let caps = parse_serve_help_capabilities(&text);
    if let Ok(mut guard) = cache.lock() {
        guard.insert(cache_key, caps.clone());
    }
    Ok(caps)
}

/// Probe `neurobrix serve --help` and return the supported long CLI flags (`--flag`).
#[allow(dead_code)]
pub fn probe_serve_help_flags(executable: &Path) -> Result<HashSet<String>, String> {
    probe_serve_help_capabilities(executable).map(|caps| caps.flags)
}

pub(crate) fn build_gpu_visibility_env(
    gpu_selection_mode: Option<&str>,
    selected_gpu_indices: &[u32],
    disable_update_check: bool,
) -> Result<Vec<(String, String)>, String> {
    let mut envs = Vec::new();
    let mode = gpu_selection_mode.map(str::trim).unwrap_or("all");

    match mode {
        "" | "all" => {}
        "cpu_only" => {
            envs.push(("CUDA_VISIBLE_DEVICES".to_owned(), String::new()));
            envs.push(("HIP_VISIBLE_DEVICES".to_owned(), String::new()));
            envs.push(("ROCR_VISIBLE_DEVICES".to_owned(), String::new()));
        }
        "selected" => {
            if selected_gpu_indices.is_empty() {
                return Err(
                    "GPU selection mode is 'selected', but no GPU indices were chosen.".into(),
                );
            }
            let joined = selected_gpu_indices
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

    if disable_update_check {
        envs.push(("NEUROBRIX_NO_UPDATE_CHECK".to_owned(), "1".to_owned()));
    }

    Ok(envs)
}

impl ServeManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build the portable argument array for `neurobrix serve --http` (all flags enabled; for unit tests).
    #[cfg(test)]
    pub fn build_args(config: &ServeStartConfig) -> Result<Vec<String>, String> {
        let all_flags: HashSet<String> = [
            "--quantize-weights",
            "--drop-original-weights",
            "--kv-quant",
            "--ssd-stream-budget-mb",
            "--chunked-prefill-tokens",
            "--speculative",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        Self::build_args_with_supported(config, Some(&all_flags))
    }

    /// Build `neurobrix serve --http` arguments, omitting optional optimization flags
    /// not advertised by `supported_flags` (so older engine releases never exit on unknown args).
    pub fn build_args_with_supported(
        config: &ServeStartConfig,
        supported_flags: Option<&HashSet<String>>,
    ) -> Result<Vec<String>, String> {
        let caps = supported_flags.map(|flags| {
            let weight_quant_modes = if flags.contains("--quantize-weights") {
                vec!["none".to_owned(), "int8".to_owned(), "int4".to_owned()]
            } else {
                Vec::new()
            };
            ServeHelpCapabilities {
                flags: flags.clone(),
                weight_quant_modes,
            }
        });
        Self::build_args_with_capabilities(config, caps.as_ref())
    }

    /// Build `neurobrix serve --http` arguments with full capability and per-backend gating.
    pub fn build_args_with_capabilities(
        config: &ServeStartConfig,
        caps: Option<&ServeHelpCapabilities>,
    ) -> Result<Vec<String>, String> {
        let supported_flags = caps.map(|c| &c.flags);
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

        let has_api_key = config
            .api_key_file
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        if !is_loopback_host(host) && !has_api_key {
            return Err(format!(
                "Refusing to bind serve to non-loopback host '{host}' without an API key file."
            ));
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

        if let Some(hw) = validate_hardware_profile(config.hardware_profile.as_deref())? {
            args.push("--hardware".to_owned());
            args.push(hw);
        }

        if let Some(flag) = backend_cli_flag(config.backend.as_deref())? {
            args.push(flag.to_owned());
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

        if config.accept_slow {
            args.push("--accept-slow".to_owned());
        }

        let supports = |flag: &str| supported_flags.is_some_and(|set| set.contains(flag));

        if let Some(mode) = config.weight_quant.as_deref().map(str::trim) {
            match mode {
                "" | "none" => {}
                "int8" | "int4" => {
                    let mode_allowed_by_engine =
                        caps.is_some_and(|c| c.weight_quant_modes.iter().any(|m| m == mode));
                    let mode_allowed_by_backend =
                        mode != "int4" || is_triton_backend(config.backend.as_deref());
                    if supports("--quantize-weights")
                        && mode_allowed_by_engine
                        && mode_allowed_by_backend
                    {
                        args.push("--quantize-weights".to_owned());
                        args.push(mode.to_owned());
                        if config.drop_original_weights && supports("--drop-original-weights") {
                            args.push("--drop-original-weights".to_owned());
                        }
                    }
                }
                other => {
                    return Err(format!(
                        "Unsupported weight quantization '{other}'. Expected 'none', 'int8', or 'int4'."
                    ));
                }
            }
        }

        if let Some(mode) = config.kv_quant.as_deref().map(str::trim) {
            match mode {
                "" | "none" => {}
                "int8" | "fp8" | "int4_asymmetric" => {
                    if supports("--kv-quant") {
                        args.push("--kv-quant".to_owned());
                        args.push(mode.to_owned());
                    }
                }
                other => {
                    return Err(format!(
                        "Unsupported KV cache quantization '{other}'. Expected 'none', 'int8', 'fp8', or 'int4_asymmetric'."
                    ));
                }
            }
        }

        if let Some(budget) = config.ssd_stream_budget_mb {
            if budget > 0 && supports("--ssd-stream-budget-mb") {
                args.push("--ssd-stream-budget-mb".to_owned());
                args.push(budget.to_string());
            }
        }

        if let Some(tokens) = config.chunked_prefill_tokens {
            if tokens > 0 && supports("--chunked-prefill-tokens") {
                args.push("--chunked-prefill-tokens".to_owned());
                args.push(tokens.to_string());
            }
        }

        if let Some(mode) = config.speculative.as_deref().map(str::trim) {
            match mode {
                "" | "none" => {}
                "ngram" => {
                    if supports("--speculative") {
                        args.push("--speculative".to_owned());
                        args.push(mode.to_owned());
                    }
                }
                other => {
                    return Err(format!(
                        "Unsupported speculative decoding mode '{other}'. Expected 'none' or 'ngram'."
                    ));
                }
            }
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

        let mut expect_value = false;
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
            if expect_value {
                let looks_like_flag = trimmed.starts_with("--")
                    || (trimmed.starts_with('-')
                        && !trimmed[1..]
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_digit()));
                if looks_like_flag {
                    return Err(format!(
                        "Expected a value for the preceding extra argument, got flag '{trimmed}'."
                    ));
                }
                args.push(trimmed.to_owned());
                expect_value = false;
                continue;
            }

            if let Some((flag_name, value)) = trimmed.split_once('=') {
                if !ALLOWED_EXTRA_VALUE_FLAGS.contains(&flag_name) {
                    return Err(format!(
                        "Extra argument '{flag_name}' is not in the allowed tuning flag list."
                    ));
                }
                if value.is_empty() {
                    return Err(format!(
                        "Extra argument '{flag_name}' requires a non-empty value."
                    ));
                }
                args.push(trimmed.to_owned());
            } else if ALLOWED_EXTRA_BOOL_FLAGS.contains(&trimmed) {
                args.push(trimmed.to_owned());
            } else if ALLOWED_EXTRA_VALUE_FLAGS.contains(&trimmed) {
                args.push(trimmed.to_owned());
                expect_value = true;
            } else {
                return Err(format!(
                    "Extra argument '{trimmed}' is not in the allowed tuning flag list."
                ));
            }
        }
        if expect_value {
            return Err("Extra argument flag is missing its value.".into());
        }

        Ok(args)
    }

    /// Build process environment overrides (e.g. GPU visibility for single-GPU / CPU-only Prism placement).
    pub fn build_env(config: &ServeStartConfig) -> Result<Vec<(String, String)>, String> {
        let mut env = build_gpu_visibility_env(
            config.gpu_selection_mode.as_deref(),
            &config.selected_gpu_indices,
            config.disable_update_check,
        )?;
        if config.certified_only {
            env.push(("NBX_AUTOTUNE_CERTIFIED_ONLY".to_owned(), "1".to_owned()));
        }
        Ok(env)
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

    /// Return the model slug currently served by the Studio-owned `neurobrix serve` process,
    /// if an owned process is still alive.
    pub fn active_owned_model(&self) -> Option<String> {
        let mut guard = self.state.lock().expect("serve manager lock");
        let daemon = guard.owned.as_mut()?;
        match daemon.child.try_wait() {
            Ok(None) => Some(daemon.model.clone()),
            Ok(Some(_)) => {
                guard.owned = None;
                None
            }
            Err(_) => Some(daemon.model.clone()),
        }
    }

    /// Query current status: checks owned child health first, then probes loopback `/v1/models`.
    pub async fn status(&self, port: u16) -> ServeStatus {
        let owned_info = {
            let mut guard = self.state.lock().expect("serve manager lock");
            if let Some(daemon) = guard.owned.as_mut() {
                match daemon.child.try_wait() {
                    Ok(Some(exit)) => {
                        let code = exit.code();
                        guard.owned = None;
                        return ServeStatus::Failed {
                            reason: format!(
                                "The engine daemon exited unexpectedly (exit code: {}).",
                                code.map_or_else(|| "signal".into(), |c| c.to_string())
                            ),
                            diagnostics: None,
                        };
                    }
                    Ok(None) => {
                        let runtime_quant = daemon
                            .stderr_buf
                            .as_ref()
                            .and_then(|buf| buf.lock().ok())
                            .and_then(|s| parse_runtime_quant_from_log(&s));
                        Some((daemon.model.clone(), daemon.port, runtime_quant))
                    }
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

        let probe_port = owned_info.as_ref().map_or(port, |(_, p, _)| *p);
        let base_url = Self::base_url(probe_port);

        match probe_models(&base_url).await {
            Ok(models) => {
                let capabilities = probe_capabilities(&base_url).await;
                if let Some((model, owned_port, runtime_quant)) = owned_info {
                    ServeStatus::RunningOwned {
                        model,
                        base_url: Self::base_url(owned_port),
                        port: owned_port,
                        runtime_quant,
                        capabilities,
                    }
                } else {
                    ServeStatus::RunningExternal {
                        models,
                        base_url,
                        port: probe_port,
                        capabilities,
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

    fn kill_owned_only(&self) {
        let daemon = {
            let mut guard = self.state.lock().expect("serve manager lock");
            guard.owned.take()
        };
        if let Some(mut daemon) = daemon {
            terminate_gracefully(&mut daemon.child, GRACEFUL_STOP_TIMEOUT);
        }
    }

    #[cfg(all(test, unix))]
    fn register_owned_child(&self, child: Child, model: String, port: u16) -> Result<(), String> {
        self.register_owned_child_with_logs(child, model, port, None)
    }

    fn register_owned_child_with_logs(
        &self,
        mut child: Child,
        model: String,
        port: u16,
        stderr_buf: Option<Arc<Mutex<String>>>,
    ) -> Result<(), String> {
        let previous = {
            let mut guard = self.state.lock().expect("serve manager lock");
            if guard.shutting_down {
                drop(guard);
                terminate_gracefully(&mut child, GRACEFUL_STOP_TIMEOUT);
                return Err("Studio is shutting down.".into());
            }
            guard.owned.replace(OwnedDaemon {
                child,
                model,
                port,
                stderr_buf,
            })
        };
        if let Some(mut prev) = previous {
            terminate_gracefully(&mut prev.child, GRACEFUL_STOP_TIMEOUT);
        }
        Ok(())
    }

    /// Start (or switch) a Studio-owned `neurobrix serve --http` process and wait for readiness.
    pub async fn start(
        &self,
        config: ServeStartConfig,
        configured_path: Option<std::path::PathBuf>,
    ) -> ServeStatus {
        let _start_guard = self.start_lock.lock().await;

        if self.state.lock().expect("serve manager lock").shutting_down {
            return ServeStatus::Failed {
                reason: "Studio is shutting down.".into(),
                diagnostics: None,
            };
        }

        if let Err(reason) = Self::build_args_with_supported(&config, None) {
            return ServeStatus::Failed {
                reason,
                diagnostics: None,
            };
        }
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
        self.kill_owned_only();

        let base_url = Self::base_url_for_host(config.host.as_deref(), config.port);

        // If an external daemon is already listening on this port, do not collide or kill it.
        if let Ok(models) = probe_models(&base_url).await {
            let capabilities = probe_capabilities(&base_url).await;
            return ServeStatus::RunningExternal {
                models,
                base_url,
                port: config.port,
                capabilities,
            };
        }

        if self.state.lock().expect("serve manager lock").shutting_down {
            return ServeStatus::Failed {
                reason: "Studio is shutting down.".into(),
                diagnostics: None,
            };
        }

        let Some(executable) = locate_executable(EXECUTABLE_NAME, configured_path.as_deref())
        else {
            return ServeStatus::Failed {
                reason: "The neurobrix executable was not found in PATH or Settings. Set its path in Settings or install neurobrix.".into(),
                diagnostics: None,
            };
        };

        let exe_for_probe = executable.clone();
        let capabilities = match tokio::task::spawn_blocking(move || {
            probe_serve_help_capabilities(&exe_for_probe)
        })
        .await
        {
            Ok(Ok(caps)) => Some(caps),
            Ok(Err(err)) => {
                eprintln!("[serve] {err}");
                None
            }
            Err(err) => {
                eprintln!("[serve] help probe task panicked: {err}");
                None
            }
        };
        let args = match Self::build_args_with_capabilities(&config, capabilities.as_ref()) {
            Ok(args) => args,
            Err(reason) => {
                return ServeStatus::Failed {
                    reason,
                    diagnostics: None,
                };
            }
        };

        let mut cmd = hidden_command(&executable);
        cmd.args(&args)
            .envs(envs)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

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
        if let Some(mut pipe) = child.stdout.take() {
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

        if let Err(reason) = self.register_owned_child_with_logs(
            child,
            config.model.clone(),
            config.port,
            Some(Arc::clone(&stderr_buf)),
        ) {
            return ServeStatus::Failed {
                reason,
                diagnostics: None,
            };
        }

        let deadline = Instant::now() + READINESS_TIMEOUT;
        while Instant::now() < deadline {
            // Check whether the child died while loading weights or Studio is shutting down.
            let exited: Option<Option<i32>> = {
                let mut guard = self.state.lock().expect("serve manager lock");
                if guard.shutting_down {
                    return ServeStatus::Failed {
                        reason: "Studio is shutting down.".into(),
                        diagnostics: None,
                    };
                }
                if let Some(daemon) = guard.owned.as_mut() {
                    if let Ok(Some(status)) = daemon.child.try_wait() {
                        let code = status.code();
                        guard.owned = None;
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
                    .map(|s| normalize_terminal_output(&s).trim().to_owned())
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
                let runtime_quant = stderr_buf
                    .lock()
                    .ok()
                    .and_then(|s| parse_runtime_quant_from_log(&s));
                let capabilities = probe_capabilities(&base_url).await;
                return ServeStatus::RunningOwned {
                    model: config.model,
                    base_url,
                    port: config.port,
                    runtime_quant,
                    capabilities,
                };
            }

            tokio::time::sleep(POLL_INTERVAL).await;
        }

        self.kill_owned_only();
        let diag = stderr_buf
            .lock()
            .ok()
            .map(|s| normalize_terminal_output(&s).trim().to_owned())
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
    pub async fn stop(&self, port: u16) -> ServeStatus {
        let daemon = {
            let mut guard = self.state.lock().expect("serve manager lock");
            guard.owned.take()
        };
        if let Some(mut daemon) = daemon {
            let _ = tokio::task::spawn_blocking(move || {
                terminate_gracefully(&mut daemon.child, GRACEFUL_STOP_TIMEOUT);
            })
            .await;
        }
        ServeStatus::Stopped { port }
    }

    /// Permanently mark shutdown and gracefully terminate any Studio-owned daemon.
    pub fn stop_owned_sync(&self) {
        let daemon = {
            let mut guard = self.state.lock().expect("serve manager lock");
            guard.shutting_down = true;
            guard.owned.take()
        };
        if let Some(mut daemon) = daemon {
            terminate_gracefully(&mut daemon.child, SHUTDOWN_GRACEFUL_STOP_TIMEOUT);
        }
    }
}

impl Drop for ServeManager {
    fn drop(&mut self) {
        self.stop_owned_sync();
    }
}

#[derive(Deserialize)]
struct CapabilitiesEnvelope {
    capabilities: ModelCapabilities,
}

async fn probe_capabilities(base_url: &str) -> Option<ModelCapabilities> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .ok()?;
    let resp = client
        .get(format!("{base_url}/capabilities"))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let parsed: CapabilitiesEnvelope = resp.json().await.ok()?;
    Some(parsed.capabilities)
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
    #[cfg(unix)]
    use std::process::Command;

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
        manager
            .register_owned_child(child, "test-model".into(), 8765)
            .expect("register child");
        manager.stop_owned_sync();
        {
            let guard = manager.state.lock().expect("serve manager lock");
            assert!(guard.shutting_down);
            assert!(guard.owned.is_none());
        }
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

    #[cfg(unix)]
    #[tokio::test]
    async fn register_owned_child_reaps_when_shutting_down_and_replaces_previous() {
        let manager = ServeManager::new();
        let child1 = Command::new("sh")
            .args(["-c", "sleep 60"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn child1");
        let pid1 = child1.id();
        manager
            .register_owned_child(child1, "model-1".into(), 8765)
            .expect("register child1");

        let child2 = Command::new("sh")
            .args(["-c", "sleep 60"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn child2");
        let pid2 = child2.id();
        manager
            .register_owned_child(child2, "model-2".into(), 8765)
            .expect("register child2");

        // child1 must be killed and reaped when replaced.
        let alive1 = Command::new("kill")
            .args(["-0", &pid1.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(!alive1, "previous child (PID {pid1}) was not reaped");

        // Regular stop kills child2 without marking shutting_down.
        assert_eq!(
            manager.stop(8765).await,
            ServeStatus::Stopped { port: 8765 }
        );
        let alive2 = Command::new("kill")
            .args(["-0", &pid2.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(!alive2, "stopped child (PID {pid2}) outlived stop()");
        assert!(!manager.state.lock().expect("lock").shutting_down);

        // Shutdown marks shutting_down = true; any newly spawned child is reaped immediately.
        manager.stop_owned_sync();
        let late_child = Command::new("sh")
            .args(["-c", "sleep 60"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn late child");
        let late_pid = late_child.id();
        let err = manager
            .register_owned_child(late_child, "late-model".into(), 8765)
            .expect_err("must reject child after shutdown");
        assert!(err.contains("shutting down"));
        let late_alive = Command::new("kill")
            .args(["-0", &late_pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(
            !late_alive,
            "late child (PID {late_pid}) was left orphaned after shutdown"
        );
    }

    #[tokio::test]
    async fn start_aborts_cleanly_after_stop_owned_sync() {
        let manager = ServeManager::new();
        manager.stop_owned_sync();
        let cfg = ServeStartConfig {
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            port: 8765,
            ..Default::default()
        };
        match manager.start(cfg, None).await {
            ServeStatus::Failed { reason, .. } => {
                assert!(
                    reason.contains("shutting down"),
                    "unexpected failure reason: {reason}"
                );
            }
            other => panic!("expected Failed on shutdown, got {other:?}"),
        }
    }

    #[test]
    fn refuses_non_loopback_host_without_api_key_and_accepts_with_api_key() {
        for host in ["0.0.0.0", "::", "192.168.1.25", "example.com"] {
            let without_key = ServeStartConfig {
                model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
                host: Some(host.into()),
                port: 8765,
                api_key_file: None,
                ..Default::default()
            };
            assert!(
                ServeManager::build_args(&without_key).is_err(),
                "expected non-loopback host '{host}' without API key to be refused"
            );

            let with_key = ServeStartConfig {
                model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
                host: Some(host.into()),
                port: 8765,
                api_key_file: Some("/etc/nbx.key".into()),
                ..Default::default()
            };
            assert!(
                ServeManager::build_args(&with_key).is_ok(),
                "expected non-loopback host '{host}' with API key to be accepted"
            );
        }

        for loopback in ["127.0.0.1", "::1", "[::1]", "localhost"] {
            let cfg = ServeStartConfig {
                model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
                host: Some(loopback.into()),
                port: 8765,
                api_key_file: None,
                ..Default::default()
            };
            assert!(
                ServeManager::build_args(&cfg).is_ok(),
                "expected loopback host '{loopback}' without API key to be accepted"
            );
        }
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
            extra_args: vec!["--verbose".into(), "--max-context=8192".into()],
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
        assert!(args.contains(&"--verbose".to_owned()));
        assert!(args.contains(&"--max-context=8192".to_owned()));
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
            runtime_quant: None,
            capabilities: None,
        };
        let v = serde_json::to_value(&owned).expect("serialize RunningOwned");
        assert_eq!(v["state"], "running_owned");
        assert_eq!(v["baseUrl"], "http://127.0.0.1:8765/v1");
        assert!(v.get("base_url").is_none());

        let external = ServeStatus::RunningExternal {
            models: vec!["Z-Image-Turbo".into()],
            base_url: "http://127.0.0.1:8765/v1".into(),
            port: 8765,
            capabilities: None,
        };
        let v2 = serde_json::to_value(&external).expect("serialize RunningExternal");
        assert_eq!(v2["state"], "running_external");
        assert_eq!(v2["baseUrl"], "http://127.0.0.1:8765/v1");
        assert!(v2.get("base_url").is_none());
    }

    #[test]
    fn capabilities_envelope_deserializes_engine_v1_capabilities_payload() {
        let raw = r#"{
            "object": "neurobrix.capabilities",
            "model": "Qwen3-VL-30B-A3B-Thinking",
            "family": "vlm",
            "capabilities": {
                "family": "vlm",
                "inputs": {
                    "text": true,
                    "image": true,
                    "video": false,
                    "audio": false,
                    "reference_audio": false
                },
                "controls": {
                    "negative_prompt": false,
                    "thinking": { "supported": true, "default": true },
                    "voices": { "supported": false, "default": null, "items": [], "cloning": false }
                }
            }
        }"#;
        let parsed: CapabilitiesEnvelope =
            serde_json::from_str(raw).expect("parse v1/capabilities envelope");
        assert_eq!(parsed.capabilities.family, "vlm");
        assert!(parsed.capabilities.inputs.image);
        assert!(!parsed.capabilities.controls.negative_prompt);
        assert!(parsed.capabilities.controls.thinking.supported);
        assert_eq!(parsed.capabilities.controls.thinking.default, Some(true));
    }

    #[test]
    fn supports_engine_08_serve_flags_and_certified_only_env() {
        const ENGINE_08_SERVE_FLAGS: &[&str] = &[
            "--model",
            "--hardware",
            "--timeout",
            "--keep-alive",
            "--max-context",
            "--accept-slow",
            "--foreground",
            "--http",
            "--http-host",
            "--http-port",
            "--api-key-file",
            "--compiled",
            "--sequential",
            "--triton",
            "--triton-sequential",
            "-v",
            "-vv",
        ];
        let cfg = ServeStartConfig {
            model: "Qwen/Qwen3-8B".into(),
            port: 8765,
            backend: Some("triton".into()),
            hardware_profile: Some("v100-16g".into()),
            keep_alive: Some(-1.0),
            max_context: Some(4096),
            timeout: Some(1800),
            verbosity: Some("verbose".into()),
            certified_only: true,
            accept_slow: true,
            ..Default::default()
        };
        let args = ServeManager::build_args(&cfg).expect("valid engine 0.8 flags");
        assert!(args.contains(&"--accept-slow".to_owned()));
        for flag in args
            .iter()
            .filter(|a| a.starts_with('-') && !a[1..].chars().all(|c| c.is_ascii_digit()))
        {
            assert!(
                ENGINE_08_SERVE_FLAGS.contains(&flag.as_str()),
                "unexpected flag not accepted by neurobrix 0.8 serve: {flag}"
            );
        }

        let env = ServeManager::build_env(&cfg).expect("env");
        assert!(env.contains(&("NBX_AUTOTUNE_CERTIFIED_ONLY".into(), "1".into())));
    }

    #[test]
    fn rejects_extra_args_not_in_tuning_allow_list() {
        for forbidden in [
            "--model",
            "--model=other/model",
            "--mod=evil",
            "-m",
            "-mother",
            "--http-host",
            "--http-host=0.0.0.0",
            "--http-ho=0.0.0.0",
            "--http-port",
            "--http-port=9999",
            "--extra",
            "--unknown=1",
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
            extra_args: vec![
                "--max-context=8192".into(),
                "--timeout=600".into(),
                "--keep-alive".into(),
                "-1".into(),
                "--verbose".into(),
                "-v".into(),
            ],
            ..Default::default()
        };
        let args = ServeManager::build_args(&allowed).expect("allow-listed tuning flags accepted");
        assert!(args.contains(&"--max-context=8192".to_owned()));
        assert!(args.contains(&"--timeout=600".to_owned()));
        assert!(args.contains(&"--keep-alive".to_owned()));
        assert!(args.contains(&"-1".to_owned()));

        for unsupported in [
            "--gpu-memory-utilization=0.85",
            "--dtype=bf16",
            "--kv-cache-dtype=fp8",
            "--batch-size=4",
        ] {
            let bad = ServeStartConfig {
                model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
                port: 8765,
                extra_args: vec![unsupported.into()],
                ..Default::default()
            };
            assert!(
                ServeManager::build_args(&bad).is_err(),
                "expected unsupported serve flag {unsupported} to be rejected"
            );
        }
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

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_sends_sigterm_so_daemon_cleans_instance_files() {
        let tmp =
            std::env::temp_dir().join(format!("nbx_studio_graceful_stop_{}", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let child = Command::new("sh")
            .arg("-c")
            .arg(r#"f="$1"; trap 'rm -f "$f"; exit 0' TERM; touch "$f"; while true; do sleep 0.05; done"#)
            .arg("_")
            .arg(&tmp)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sh trap test child");

        let manager = ServeManager::new();
        manager
            .register_owned_child(child, "test-model".into(), 18765)
            .expect("register owned child");

        // Wait until the child has created the sentinel file (simulating daemon.sock/daemon.pid).
        let wait_deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !tmp.exists() && std::time::Instant::now() < wait_deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(tmp.exists(), "sentinel file must exist before stop");

        let status = manager.stop(18765).await;
        assert!(matches!(status, ServeStatus::Stopped { port: 18765 }));
        assert!(
            !tmp.exists(),
            "graceful SIGTERM stop must let the daemon remove its instance files"
        );
    }

    #[cfg(unix)]
    #[test]
    fn stop_owned_sync_sends_sigterm_so_daemon_cleans_instance_files() {
        let tmp = std::env::temp_dir().join(format!(
            "nbx_studio_sync_graceful_stop_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        let child = Command::new("sh")
            .arg("-c")
            .arg(r#"f="$1"; trap 'rm -f "$f"; exit 0' TERM; touch "$f"; while true; do sleep 0.05; done"#)
            .arg("_")
            .arg(&tmp)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sh trap test child");
        let pid = child.id();

        let manager = ServeManager::new();
        manager
            .register_owned_child(child, "test-model".into(), 18766)
            .expect("register owned child");

        // Wait until the child has created the sentinel file (simulating daemon.sock/daemon.pid).
        let wait_deadline = Instant::now() + Duration::from_secs(2);
        while !tmp.exists() && Instant::now() < wait_deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            tmp.exists(),
            "sentinel file must exist before stop_owned_sync"
        );

        manager.stop_owned_sync();
        assert!(
            !tmp.exists(),
            "stop_owned_sync must send SIGTERM so the daemon removes its instance files"
        );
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
    fn builds_quantization_and_optimization_flags_with_capability_gating() {
        let cfg = ServeStartConfig {
            model: "Qwen/Qwen3-8B".into(),
            port: 8765,
            weight_quant: Some("int8".into()),
            kv_quant: Some("int4_asymmetric".into()),
            ssd_stream_budget_mb: Some(1024),
            chunked_prefill_tokens: Some(512),
            speculative: Some("ngram".into()),
            ..Default::default()
        };
        let args = ServeManager::build_args(&cfg).expect("valid optimization flags");
        assert!(args.windows(2).any(|w| w == ["--quantize-weights", "int8"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--kv-quant", "int4_asymmetric"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--ssd-stream-budget-mb", "1024"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--chunked-prefill-tokens", "512"]));
        assert!(args.windows(2).any(|w| w == ["--speculative", "ngram"]));

        // When installed engine only advertises base serve flags (e.g. v0.8.1), optional flags are omitted.
        let v081_flags: HashSet<String> = ["--model", "--http", "--http-host", "--http-port"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let gated_args = ServeManager::build_args_with_supported(&cfg, Some(&v081_flags))
            .expect("gated v0.8.1 args");
        for omitted in [
            "--quantize-weights",
            "--kv-quant",
            "--ssd-stream-budget-mb",
            "--chunked-prefill-tokens",
            "--speculative",
        ] {
            assert!(
                !gated_args.contains(&omitted.to_owned()),
                "should omit {omitted}"
            );
        }

        // Verify int4 + --drop-original-weights capability gating on Triton and that none omits drop flag.
        let int4_cfg = ServeStartConfig {
            model: "Qwen/Qwen3-8B".into(),
            port: 8765,
            backend: Some("triton".into()),
            weight_quant: Some("int4".into()),
            drop_original_weights: true,
            ..Default::default()
        };
        let int4_args = ServeManager::build_args(&int4_cfg).expect("int4 args");
        assert!(int4_args
            .windows(2)
            .any(|w| w == ["--quantize-weights", "int4"]));
        assert!(int4_args.contains(&"--drop-original-weights".to_owned()));

        let none_cfg = ServeStartConfig {
            model: "Qwen/Qwen3-8B".into(),
            port: 8765,
            weight_quant: Some("none".into()),
            drop_original_weights: true,
            ..Default::default()
        };
        let none_args = ServeManager::build_args(&none_cfg).expect("none args");
        assert!(!none_args.contains(&"--drop-original-weights".to_owned()));

        // Also verify failed/unread help probe (None) omits all optional flags (ZERO FALLBACK).
        let unread_args =
            ServeManager::build_args_with_supported(&cfg, None).expect("unread help probe args");
        for omitted in [
            "--quantize-weights",
            "--kv-quant",
            "--ssd-stream-budget-mb",
            "--chunked-prefill-tokens",
            "--speculative",
        ] {
            assert!(
                !unread_args.contains(&omitted.to_owned()),
                "unread probe must omit {omitted}"
            );
        }

        // Default "none" / 0 budgets omit flags.
        let default_cfg = ServeStartConfig {
            model: "Qwen/Qwen3-8B".into(),
            port: 8765,
            weight_quant: Some("none".into()),
            kv_quant: Some("none".into()),
            ssd_stream_budget_mb: Some(0),
            chunked_prefill_tokens: Some(0),
            speculative: Some("none".into()),
            ..Default::default()
        };
        let default_args =
            ServeManager::build_args(&default_cfg).expect("default optimization flags");
        for omitted in [
            "--quantize-weights",
            "--kv-quant",
            "--ssd-stream-budget-mb",
            "--chunked-prefill-tokens",
            "--speculative",
        ] {
            assert!(
                !default_args.contains(&omitted.to_owned()),
                "should omit {omitted}"
            );
        }

        // Invalid or unsupported modes fail closed.
        for bad_wq in ["fp16", "int4_hadamard", "int2"] {
            let err = ServeManager::build_args(&ServeStartConfig {
                model: "Qwen/Qwen3-8B".into(),
                port: 8765,
                weight_quant: Some(bad_wq.into()),
                ..Default::default()
            })
            .expect_err("invalid weight_quant must be rejected");
            assert!(
                err.contains("Unsupported weight quantization"),
                "unexpected error for {bad_wq}: {err}"
            );
        }
        let kv_err = ServeManager::build_args(&ServeStartConfig {
            model: "Qwen/Qwen3-8B".into(),
            port: 8765,
            kv_quant: Some("fp4".into()),
            ..Default::default()
        })
        .expect_err("invalid kv_quant must be rejected");
        assert!(
            kv_err.contains("Unsupported KV cache quantization"),
            "{kv_err}"
        );
        let spec_err = ServeManager::build_args(&ServeStartConfig {
            model: "Qwen/Qwen3-8B".into(),
            port: 8765,
            speculative: Some("eagle3".into()),
            ..Default::default()
        })
        .expect_err("invalid speculative must be rejected");
        assert!(
            spec_err.contains("Unsupported speculative decoding mode"),
            "{spec_err}"
        );
    }

    #[test]
    fn parses_and_sums_runtime_quant_summary_from_verbatim_daemon_logs() {
        let log = "\
INFO neurobrix: loading model...\n\
INFO neurobrix: [RuntimeQuant] active: mode=int8 quantized_tensors=154 cache_hits=154 saved_mb=922.5 quant_time_s=0.000 load_s=3.002\n\
INFO neurobrix: [RuntimeQuant] active: mode=int8 quantized_tensors=12 cache_hits=12 saved_mb=62.4 quant_time_s=0.125 load_s=0.400\n\
INFO neurobrix: ready\n";
        let summary = parse_runtime_quant_from_log(log).expect("parsed RuntimeQuant");
        assert_eq!(summary.mode, "int8");
        assert_eq!(summary.quantized_tensors, Some(166));
        assert_eq!(summary.cache_hits, Some(166));
        assert!((summary.saved_mb - 984.9).abs() < 1e-6);
        assert!((summary.quant_time_s - 0.125).abs() < 1e-6);
        assert!((summary.load_s.unwrap_or_default() - 3.402).abs() < 1e-6);
        assert!(parse_runtime_quant_from_log("INFO neurobrix: no quant log\n").is_none());
    }

    #[test]
    fn gates_int4_by_serve_help_capabilities_and_active_backend() {
        let main_help = "\
  --quantize-weights QUANTIZE_WEIGHTS
                        Runtime 2D linear weight quantization: none or int8 (default: none)
  --drop-original-weights
                        Drop extracted unquantized weight shards after NBXQ1 cache write
";
        let main_caps = parse_serve_help_capabilities(main_help);
        assert_eq!(main_caps.weight_quant_modes, vec!["none", "int8"]);

        let int4_triton_cfg = ServeStartConfig {
            model: "Qwen/Qwen3-8B".into(),
            port: 8765,
            backend: Some("triton".into()),
            weight_quant: Some("int4".into()),
            drop_original_weights: true,
            ..Default::default()
        };
        let main_args =
            ServeManager::build_args_with_capabilities(&int4_triton_cfg, Some(&main_caps))
                .expect("omits unsupported int4");
        assert!(!main_args.contains(&"--quantize-weights".to_owned()));
        assert!(!main_args.contains(&"--drop-original-weights".to_owned()));

        let triton_int4_help = "\
  --quantize-weights QUANTIZE_WEIGHTS
                        Runtime 2D linear weight quantization: none, int8, int4, int4_hadamard
  --drop-original-weights
                        Drop extracted unquantized weight shards
";
        let triton_caps = parse_serve_help_capabilities(triton_int4_help);
        assert_eq!(
            triton_caps.weight_quant_modes,
            vec!["none", "int8", "int4", "int4_hadamard"]
        );

        let triton_args =
            ServeManager::build_args_with_capabilities(&int4_triton_cfg, Some(&triton_caps))
                .expect("allows int4 on triton");
        assert!(triton_args
            .windows(2)
            .any(|w| w == ["--quantize-weights", "int4"]));

        let pytorch_cfg = ServeStartConfig {
            backend: Some("compiled".into()),
            ..int4_triton_cfg.clone()
        };
        let pytorch_args =
            ServeManager::build_args_with_capabilities(&pytorch_cfg, Some(&triton_caps))
                .expect("omits int4 on pytorch backend");
        assert!(!pytorch_args.contains(&"--quantize-weights".to_owned()));
        assert!(!pytorch_args.contains(&"--drop-original-weights".to_owned()));

        // `auto` (None or "auto") must also gate out int4 because engine serve without a backend
        // flag applies PyTorch rules and refuses int4.
        for auto_backend in [None, Some("auto".to_owned())] {
            let auto_cfg = ServeStartConfig {
                backend: auto_backend,
                ..int4_triton_cfg.clone()
            };
            let auto_args =
                ServeManager::build_args_with_capabilities(&auto_cfg, Some(&triton_caps))
                    .expect("omits int4 on auto backend");
            assert!(!auto_args.contains(&"--quantize-weights".to_owned()));
            assert!(!auto_args.contains(&"--drop-original-weights".to_owned()));
        }

        // `triton-sequential` allows int4 when the engine reports int4 support.
        let triton_seq_cfg = ServeStartConfig {
            backend: Some("triton-sequential".into()),
            ..int4_triton_cfg
        };
        let triton_seq_args =
            ServeManager::build_args_with_capabilities(&triton_seq_cfg, Some(&triton_caps))
                .expect("allows int4 on triton-sequential");
        assert!(triton_seq_args
            .windows(2)
            .any(|w| w == ["--quantize-weights", "int4"]));

        // No hardcoded [none, int8] fallback when --quantize-weights has no parseable choices.
        let opaque_help =
            "  --quantize-weights MODE\n                        Weight quantization mode\n";
        let opaque_caps = parse_serve_help_capabilities(opaque_help);
        assert!(opaque_caps.flags.contains("--quantize-weights"));
        assert!(opaque_caps.weight_quant_modes.is_empty());

        let opaque_int8_cfg = ServeStartConfig {
            model: "Qwen/Qwen3-8B".into(),
            port: 8765,
            backend: Some("triton".into()),
            weight_quant: Some("int8".into()),
            ..Default::default()
        };
        let opaque_args =
            ServeManager::build_args_with_capabilities(&opaque_int8_cfg, Some(&opaque_caps))
                .expect("omits int8 when choices are unknown");
        assert!(!opaque_args.contains(&"--quantize-weights".to_owned()));
    }
}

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

use super::access::EngineAccess;
use super::backend::Backend;
use super::discovery::EXECUTABLE_NAME;
use super::journal::Journal;
use super::process::{hidden_command, locate_executable};
use super::terminal::normalize_terminal_output;
use crate::storage::StudioSettings;

pub const DEFAULT_SERVE_HOST: &str = "127.0.0.1";
pub const DEFAULT_SERVE_PORT: u16 = 8765;
const POLL_INTERVAL: Duration = Duration::from_millis(300);
/// How much of the end of the engine's log Studio keeps in memory.
const LOG_TAIL_BYTES: usize = 65536;

const ALLOWED_EXTRA_VALUE_FLAGS: &[&str] = &[
    "--max-context",
    "--timeout",
    "--keep-alive",
    "--rope-factor",
    "--hicache-l2-mb",
    "--hicache-l3-dir",
    "--max-concurrent",
];
const ALLOWED_EXTRA_BOOL_FLAGS: &[&str] = &["--verbose", "-v", "--no-compact"];

pub(crate) fn is_loopback_host(host: &str) -> bool {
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
    /// Runtime 2D linear weight quantization mode: "none", "int8", "int4", or "int4_hadamard".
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
    pub modes: CapabilityModes,
    #[serde(default)]
    pub inputs: CapabilityInputs,
    #[serde(default)]
    pub controls: CapabilityControls,
    /// The model's own value of each option its container states, under the engine's names.
    #[serde(default)]
    pub defaults: serde_json::Map<String, serde_json::Value>,
    /// The request options the container declares (`request_options` on the wire), kept
    /// whole so the web view reads every option the model takes.
    /// An absent map is left out of what the page reads: its schema takes a missing key,
    /// never a null.
    #[serde(
        default,
        alias = "request_options",
        skip_serializing_if = "Option::is_none"
    )]
    pub request_options: Option<serde_json::Map<String, serde_json::Value>>,
    /// The serve options the container declares (`serve_options` on the wire).
    #[serde(
        default,
        alias = "serve_options",
        skip_serializing_if = "Option::is_none"
    )]
    pub serve_options: Option<serde_json::Map<String, serde_json::Value>>,
    /// The `tool_choice` values the model accepts, as `GET /v1/models` states them.
    #[serde(
        default,
        alias = "tool_choice",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_choice: Option<Vec<String>>,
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
    /// The inputs a request cannot do without (`image` for a video model that only starts from one).
    #[serde(default)]
    pub required: Vec<String>,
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
    #[serde(default)]
    pub strength: StrengthCapability,
    #[serde(default)]
    pub speech: SpeechCapability,
    #[serde(default)]
    pub stt: SttCapability,
    #[serde(default)]
    pub resolution: ResolutionCapability,
    #[serde(default)]
    pub video: VideoCapability,
}

/// What a model makes its picture or video from: `t2v`, `i2v`, `v2v`, `img2img`, `inpainting`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityModes {
    #[serde(default)]
    pub supported: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct StrengthCapability {
    #[serde(default)]
    pub supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<f64>,
}

/// What a request may say of its speech; each list is empty for a model that has no such choice.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SpeechCapability {
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default, alias = "speech_models")]
    pub speech_models: Vec<String>,
    #[serde(default, alias = "text_readings")]
    pub text_readings: Vec<String>,
    #[serde(default)]
    pub taggers: Vec<String>,
    #[serde(default, alias = "word_timestamps")]
    pub word_timestamps: Vec<String>,
    #[serde(
        default,
        alias = "max_phonemes",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_phonemes: Option<u32>,
    #[serde(default)]
    pub stream: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SttCapability {
    #[serde(default)]
    pub supported: bool,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default, alias = "supports_auto_language")]
    pub supports_auto_language: bool,
    #[serde(default)]
    pub tasks: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ResolutionCapability {
    #[serde(default)]
    pub supported: bool,
    #[serde(
        default,
        alias = "default_width",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_width: Option<u32>,
    #[serde(
        default,
        alias = "default_height",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_height: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct VideoCapability {
    #[serde(default)]
    pub supported: bool,
    #[serde(
        default,
        alias = "default_num_frames",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_num_frames: Option<u32>,
    #[serde(
        default,
        alias = "default_fps",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_fps: Option<u32>,
}

/// One voice of a model, as the engine lists it: its name, and what the container says of it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct VoiceItem {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gender: Option<String>,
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
    pub items: Vec<VoiceItem>,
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
    /// The Studio-owned engine is alive and has not answered yet: it is loading the model.
    Loading {
        model: String,
        port: u16,
        /// The last line the engine wrote, so the wait can be read.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_log_line: Option<String>,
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
    /// Whether the engine has answered once. Before that, silence means loading.
    ready: bool,
    access: EngineAccess,
    log: SharedLog,
}

/// The end of the engine's log. The start is dropped as it grows, except the
/// `[RuntimeQuant]` lines, which Studio reads long after they were written.
/// Every line of it is also kept in Studio's first-run journal when
/// `journal_dir` is set, so nothing the engine said is lost with the tail.
#[derive(Default)]
struct ServeLog {
    quant_lines: String,
    tail: String,
    journal_dir: Option<PathBuf>,
    pending_line: String,
}

type SharedLog = Arc<Mutex<ServeLog>>;

impl ServeLog {
    fn journaled(journal_dir: Option<PathBuf>) -> Self {
        Self {
            journal_dir,
            ..Self::default()
        }
    }

    /// Write each finished line to the first-run journal.
    fn journal(&mut self, text: &str) {
        let Some(dir) = self.journal_dir.as_deref() else {
            return;
        };
        self.pending_line.push_str(text);
        let Some(end) = self.pending_line.rfind('\n') else {
            return;
        };
        let finished: String = self.pending_line.drain(..=end).collect();
        let journal = Journal::in_dir(dir);
        for line in normalize_terminal_output(&finished).lines() {
            let line = line.trim_end();
            if !line.is_empty() {
                if let Err(err) = journal.write(&format!("serve: {line}")) {
                    eprintln!("Studio could not write its first-run journal: {err}");
                    self.journal_dir = None;
                    return;
                }
            }
        }
    }

    fn push(&mut self, text: &str) {
        self.journal(text);
        self.tail.push_str(text);
        if self.tail.len() <= LOG_TAIL_BYTES {
            return;
        }
        let mut cut = self.tail.len() - LOG_TAIL_BYTES;
        while !self.tail.is_char_boundary(cut) {
            cut += 1;
        }
        // Drop whole lines when there is a line end to cut at.
        if let Some(end) = self.tail[cut..].find(['\n', '\r']) {
            cut += end + 1;
        }
        for line in self.tail[..cut].lines() {
            if line.contains("[RuntimeQuant]") {
                self.quant_lines.push_str(line);
                self.quant_lines.push('\n');
            }
        }
        self.tail.drain(..cut);
    }

    fn runtime_quant(&self) -> Option<RuntimeQuantSummary> {
        parse_runtime_quant_from_log(&format!("{}{}", self.quant_lines, self.tail))
    }

    fn diagnostics(&self) -> Option<String> {
        Some(normalize_terminal_output(&self.tail).trim().to_owned()).filter(|s| !s.is_empty())
    }

    fn last_line(&self) -> Option<String> {
        self.diagnostics()?
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_owned)
    }
}

fn read_log<T>(log: &SharedLog, read: impl FnOnce(&ServeLog) -> Option<T>) -> Option<T> {
    log.lock().ok().and_then(|log| read(&log))
}

/// Copy one of the engine's output pipes into its log until the pipe closes.
fn collect_output(mut pipe: impl Read + Send + 'static, log: &SharedLog) {
    let log = Arc::clone(log);
    thread::spawn(move || {
        let mut chunk = [0u8; 2048];
        while let Ok(n) = pipe.read(&mut chunk) {
            if n == 0 {
                break;
            }
            if let Ok(mut log) = log.lock() {
                log.push(&String::from_utf8_lossy(&chunk[..n]));
            }
        }
    });
}

fn exit_code_text(code: Option<i32>) -> String {
    code.map_or_else(|| "signal".into(), |c| c.to_string())
}

#[derive(Default)]
struct ServeState {
    shutting_down: bool,
    /// How many times a stop was asked: a start sees one that came before its process existed.
    stop_requests: u64,
    owned: Option<OwnedDaemon>,
}

/// A Stop during a generation leaves the engine time to end its requests and clean up.
const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_secs(12);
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
    /// Where the engine's whole log is kept (Studio's first-run journal).
    journal_dir: Mutex<Option<PathBuf>>,
}

impl Default for ServeManager {
    fn default() -> Self {
        Self {
            state: Mutex::new(ServeState::default()),
            start_lock: tokio::sync::Mutex::new(()),
            journal_dir: Mutex::new(None),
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
                vec![
                    "none".to_owned(),
                    "int8".to_owned(),
                    "int4".to_owned(),
                    "int4_hadamard".to_owned(),
                ]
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

    /// Build `neurobrix serve --http` arguments with engine capability gating.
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

        let backend = Backend::parse(config.backend.as_deref())?;
        if let Some(flag) = backend.cli_flag() {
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
                "int8" | "int4" | "int4_hadamard" => {
                    let mode_allowed_by_engine =
                        caps.is_some_and(|c| c.weight_quant_modes.iter().any(|m| m == mode));
                    if supports("--quantize-weights") && mode_allowed_by_engine {
                        args.push("--quantize-weights".to_owned());
                        args.push(mode.to_owned());
                        if config.drop_original_weights && supports("--drop-original-weights") {
                            args.push("--drop-original-weights".to_owned());
                        }
                    }
                }
                other => {
                    return Err(format!(
                        "Unsupported weight quantization '{other}'. Expected 'none', 'int8', 'int4', or 'int4_hadamard'."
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

    /// Where Studio reaches the engine it talks to: the host the engine listens on, this
    /// machine for a wildcard bind.
    fn probe_url(access: &EngineAccess, port: u16) -> String {
        Self::base_url_for_host(Some(access.host()), port)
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

    /// How to call the engine Studio talks to: the owned process with the key it was started
    /// with, else whatever Settings say now.
    pub fn access(&self, settings: &StudioSettings) -> Result<EngineAccess, String> {
        let owned = self
            .state
            .lock()
            .expect("serve manager lock")
            .owned
            .as_ref()
            .map(|daemon| daemon.access.clone());
        owned.map_or_else(|| EngineAccess::from_settings(settings), Ok)
    }

    /// Query current status: checks owned child health first, then probes loopback `/v1/models`.
    pub async fn status(&self, port: u16, settings: &StudioSettings) -> ServeStatus {
        let owned_info = {
            let mut guard = self.state.lock().expect("serve manager lock");
            if let Some(daemon) = guard.owned.as_mut() {
                match daemon.child.try_wait() {
                    Ok(Some(exit)) => {
                        let reason = if daemon.ready {
                            format!(
                                "The engine daemon exited unexpectedly (exit code: {}).",
                                exit_code_text(exit.code())
                            )
                        } else {
                            exited_while_loading(exit.code())
                        };
                        let diagnostics = read_log(&daemon.log, ServeLog::diagnostics);
                        guard.owned = None;
                        return ServeStatus::Failed {
                            reason,
                            diagnostics,
                        };
                    }
                    Ok(None) => Some((
                        daemon.child.id(),
                        daemon.model.clone(),
                        daemon.port,
                        daemon.ready,
                        Arc::clone(&daemon.log),
                    )),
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
        let access = match self.access(settings) {
            Ok(access) => access,
            Err(reason) => {
                return ServeStatus::Failed {
                    reason,
                    diagnostics: None,
                }
            }
        };

        let probe_port = owned_info.as_ref().map_or(port, |(_, _, p, _, _)| *p);
        // The engine listens on the configured host only: a LAN address is probed where it
        // listens, a wildcard (`0.0.0.0`, `::`) on this machine. The key travels with it.
        let base_url = Self::probe_url(&access, probe_port);

        match (probe_models(&base_url, &access).await, owned_info) {
            (Ok(entries), Some((pid, model, port, _, log))) => {
                self.mark_ready(pid);
                let capabilities = with_models_tool_choice(
                    probe_capabilities(&base_url, &access).await,
                    &entries,
                    Some(&model),
                );
                ServeStatus::RunningOwned {
                    model,
                    port,
                    runtime_quant: read_log(&log, ServeLog::runtime_quant),
                    capabilities,
                    base_url,
                }
            }
            (Ok(entries), None) => ServeStatus::RunningExternal {
                models: model_ids(&entries),
                capabilities: with_models_tool_choice(
                    probe_capabilities(&base_url, &access).await,
                    &entries,
                    None,
                ),
                base_url,
                port: probe_port,
            },
            (Err(ProbeError::KeyRefused), _) => key_refused(probe_port, &access),
            (Err(ProbeError::NoAnswer), Some((_, model, port, false, log))) => {
                ServeStatus::Loading {
                    model,
                    port,
                    last_log_line: read_log(&log, ServeLog::last_line),
                }
            }
            (Err(ProbeError::NoAnswer), Some((_, _, _, true, log))) => ServeStatus::Failed {
                reason: "The owned daemon is running but not responding on its HTTP endpoint."
                    .into(),
                diagnostics: read_log(&log, ServeLog::diagnostics),
            },
            (Err(ProbeError::NoAnswer), None) => ServeStatus::Stopped { port: probe_port },
        }
    }

    /// Record that the owned process `pid` has answered. A process started since is left alone.
    fn mark_ready(&self, pid: u32) {
        let mut guard = self.state.lock().expect("serve manager lock");
        if let Some(daemon) = guard.owned.as_mut().filter(|d| d.child.id() == pid) {
            daemon.ready = true;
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
        self.register_owned_child_with_logs(
            child,
            model,
            port,
            EngineAccess::default(),
            SharedLog::default(),
        )
    }

    fn register_owned_child_with_logs(
        &self,
        mut child: Child,
        model: String,
        port: u16,
        access: EngineAccess,
        log: SharedLog,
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
                ready: false,
                access,
                log,
            })
        };
        if let Some(mut prev) = previous {
            terminate_gracefully(&mut prev.child, GRACEFUL_STOP_TIMEOUT);
        }
        Ok(())
    }

    /// Start (or switch) a Studio-owned `neurobrix serve --http` process and wait for readiness.
    /// Keep every line the engine prints in the first-run journal of `dir`.
    pub fn keep_log_in(&self, dir: PathBuf) {
        if let Ok(mut journal_dir) = self.journal_dir.lock() {
            *journal_dir = Some(dir);
        }
    }

    pub async fn start(
        &self,
        config: ServeStartConfig,
        configured_path: Option<std::path::PathBuf>,
    ) -> ServeStatus {
        let _start_guard = self.start_lock.lock().await;

        let stops_before = {
            let guard = self.state.lock().expect("serve manager lock");
            if guard.shutting_down {
                return ServeStatus::Failed {
                    reason: "Studio is shutting down.".into(),
                    diagnostics: None,
                };
            }
            guard.stop_requests
        };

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

        let access = match EngineAccess::from_start_config(&config) {
            Ok(access) => access,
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
        match probe_models(&base_url, &access).await {
            Ok(entries) => {
                let capabilities = with_models_tool_choice(
                    probe_capabilities(&base_url, &access).await,
                    &entries,
                    None,
                );
                return ServeStatus::RunningExternal {
                    models: model_ids(&entries),
                    base_url,
                    port: config.port,
                    capabilities,
                };
            }
            Err(ProbeError::KeyRefused) => return key_refused(config.port, &access),
            Err(ProbeError::NoAnswer) => {}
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
        let (capabilities, probe_failure) = match tokio::task::spawn_blocking(move || {
            probe_serve_help_capabilities(&exe_for_probe)
        })
        .await
        {
            Ok(Ok(caps)) => (Some(caps), None),
            Ok(Err(err)) => {
                eprintln!("[serve] {err}");
                (None, Some(err))
            }
            Err(err) => {
                eprintln!("[serve] help probe task panicked: {err}");
                (
                    None,
                    Some(format!("The serve options probe panicked: {err}")),
                )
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
        if let Some(reason) = dropped_quant_choice(&config, &args) {
            return ServeStatus::Failed {
                reason,
                diagnostics: probe_failure,
            };
        }

        if self.state.lock().expect("serve manager lock").stop_requests != stops_before {
            return ServeStatus::Stopped { port: config.port };
        }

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

        let journal_dir = self.journal_dir.lock().ok().and_then(|dir| dir.clone());
        let log: SharedLog = Arc::new(Mutex::new(ServeLog::journaled(journal_dir)));
        if let Some(pipe) = child.stdout.take() {
            collect_output(pipe, &log);
        }
        if let Some(pipe) = child.stderr.take() {
            collect_output(pipe, &log);
        }
        let pid = child.id();

        if let Err(reason) = self.register_owned_child_with_logs(
            child,
            config.model.clone(),
            config.port,
            access.clone(),
            Arc::clone(&log),
        ) {
            return ServeStatus::Failed {
                reason,
                diagnostics: None,
            };
        }

        // A large model takes as long as its disk and its cards need. The wait ends when the
        // engine answers, when it dies, or when the user stops it, never on a clock.
        loop {
            let exited: Option<Option<i32>> = {
                let mut guard = self.state.lock().expect("serve manager lock");
                if guard.shutting_down {
                    return ServeStatus::Failed {
                        reason: "Studio is shutting down.".into(),
                        diagnostics: None,
                    };
                }
                let Some(daemon) = guard.owned.as_mut() else {
                    drop(guard);
                    return self.gone_while_loading(config.port, stops_before, &log);
                };
                if let Ok(Some(status)) = daemon.child.try_wait() {
                    let code = status.code();
                    guard.owned = None;
                    Some(code)
                } else {
                    None
                }
            };

            if let Some(code) = exited {
                // Give the output reader threads a brief moment to flush final lines.
                tokio::time::sleep(Duration::from_millis(80)).await;
                return ServeStatus::Failed {
                    reason: exited_while_loading(code),
                    diagnostics: read_log(&log, ServeLog::diagnostics),
                };
            }

            match probe_models(&base_url, &access).await {
                Ok(entries) => {
                    self.mark_ready(pid);
                    let capabilities = with_models_tool_choice(
                        probe_capabilities(&base_url, &access).await,
                        &entries,
                        Some(&config.model),
                    );
                    return ServeStatus::RunningOwned {
                        model: config.model,
                        base_url,
                        port: config.port,
                        runtime_quant: read_log(&log, ServeLog::runtime_quant),
                        capabilities,
                    };
                }
                Err(ProbeError::KeyRefused) => {
                    self.kill_owned_only();
                    return key_refused(config.port, &access);
                }
                Err(ProbeError::NoAnswer) => {}
            }

            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    /// The process a start was waiting for is no longer owned: the user stopped it, or a
    /// status check saw it dead first.
    fn gone_while_loading(&self, port: u16, stops_before: u64, log: &SharedLog) -> ServeStatus {
        let stopped = self.state.lock().expect("serve manager lock").stop_requests != stops_before;
        if stopped {
            ServeStatus::Stopped { port }
        } else {
            ServeStatus::Failed {
                reason: "neurobrix serve exited before becoming ready.".into(),
                diagnostics: read_log(log, ServeLog::diagnostics),
            }
        }
    }

    /// Stop only a Studio-owned daemon. External daemons are never terminated.
    pub async fn stop(&self, port: u16) -> ServeStatus {
        let daemon = {
            let mut guard = self.state.lock().expect("serve manager lock");
            guard.stop_requests += 1;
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

/// A quantization the user chose that the built command does not carry: the engine's serve
/// options could not be read or do not offer it. Studio never starts without a choice it
/// was given; the refusal names the choice so it can be changed in Settings.
fn dropped_quant_choice(config: &ServeStartConfig, args: &[String]) -> Option<String> {
    let chosen = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|mode| !mode.is_empty() && *mode != "none")
            .map(str::to_owned)
    };
    let carried = |flag: &str| args.iter().any(|arg| arg == flag);
    let missing = [
        (
            "weight quantization",
            "--quantize-weights",
            chosen(&config.weight_quant),
        ),
        (
            "KV cache quantization",
            "--kv-quant",
            chosen(&config.kv_quant),
        ),
    ]
    .into_iter()
    .find_map(|(what, flag, mode)| mode.filter(|_| !carried(flag)).map(|mode| (what, mode)))?;
    let (what, mode) = missing;
    Some(format!(
        "The {what} '{mode}' was chosen, but the installed engine does not list it in \
         `neurobrix serve --help` (or its options could not be read). Update the engine, \
         or choose 'none' in Settings."
    ))
}

async fn probe_capabilities(base_url: &str, access: &EngineAccess) -> Option<ModelCapabilities> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .ok()?;
    let resp = access
        .get(&client, &format!("{base_url}/capabilities"))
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

#[derive(Debug, Clone, Deserialize, PartialEq)]
struct ModelIdEntry {
    id: String,
    /// The `tool_choice` values the engine states for this model, when it states them.
    #[serde(default)]
    tool_choice: Option<Vec<String>>,
}

fn model_ids(entries: &[ModelIdEntry]) -> Vec<String> {
    entries.iter().map(|m| m.id.clone()).collect()
}

/// Carries the `tool_choice` that `GET /v1/models` states for the served model into its
/// capabilities, unless `GET /v1/capabilities` already stated it. The served model is the
/// entry named `model`; with no name Studio does not guess, even from a single entry.
fn with_models_tool_choice(
    capabilities: Option<ModelCapabilities>,
    entries: &[ModelIdEntry],
    model: Option<&str>,
) -> Option<ModelCapabilities> {
    let mut capabilities = capabilities?;
    if capabilities.tool_choice.is_none() {
        let entry = model.and_then(|name| entries.iter().find(|m| m.id == name));
        capabilities.tool_choice = entry.and_then(|m| m.tool_choice.clone());
    }
    Some(capabilities)
}

#[derive(Debug, PartialEq, Eq)]
enum ProbeError {
    /// Nothing that speaks the engine's protocol answers there.
    NoAnswer,
    /// An engine answers and wants a key Studio does not have.
    KeyRefused,
}

fn exited_while_loading(code: Option<i32>) -> String {
    format!(
        "neurobrix serve exited before becoming ready (exit code: {}).",
        exit_code_text(code)
    )
}

fn key_refused(port: u16, access: &EngineAccess) -> ServeStatus {
    let reason = if access.has_key() {
        format!("The engine on port {port} refuses the key in the API key file set in Settings.")
    } else {
        format!("The engine on port {port} asks for a key. Set its API key file in Settings.")
    };
    ServeStatus::Failed {
        reason,
        diagnostics: None,
    }
}

async fn probe_models(
    base_url: &str,
    access: &EngineAccess,
) -> Result<Vec<ModelIdEntry>, ProbeError> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .map_err(|_| ProbeError::NoAnswer)?;
    let resp = access
        .get(&client, &format!("{base_url}/models"))
        .send()
        .await
        .map_err(|_| ProbeError::NoAnswer)?;
    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(ProbeError::KeyRefused);
    }
    if !resp.status().is_success() {
        return Err(ProbeError::NoAnswer);
    }
    let parsed: ModelsResponse = resp.json().await.map_err(|_| ProbeError::NoAnswer)?;
    Ok(parsed.data)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::super::testing::silent_port;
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
    fn capabilities_of_a_model_with_voices_are_read_whole() {
        let raw = r#"{
            "capabilities": {
                "family": "tts",
                "modes": { "supported": [], "default": null },
                "inputs": { "text": true, "image": false, "video": false, "audio": false,
                            "reference_audio": true, "required": ["text"] },
                "controls": {
                    "negative_prompt": false,
                    "strength": { "supported": false, "default": null },
                    "voices": { "supported": true, "default": "af_heart", "cloning": true, "items": [
                        { "id": "af_heart", "language": "en-us", "espeak": "en-us", "gender": "female" },
                        { "id": "plain" }
                    ] },
                    "speech": { "options": ["speed", "tagger"], "languages": ["en-us"], "speech_models": ["v3"],
                                "text_readings": ["capitals_kept"], "taggers": ["default"],
                                "word_timestamps": ["en-us"], "max_phonemes": 510, "stream": true },
                    "stt": { "supported": false, "languages": [], "supports_auto_language": false, "tasks": [] },
                    "resolution": { "supported": false, "default_width": null, "default_height": null },
                    "video": { "supported": false, "default_num_frames": null, "default_fps": null }
                },
                "defaults": { "voice": "af_heart", "max_tokens": 200 }
            }
        }"#;
        let caps = serde_json::from_str::<CapabilitiesEnvelope>(raw)
            .expect("parse the capabilities of a model with voices")
            .capabilities;
        let voices = &caps.controls.voices;
        assert_eq!(voices.items[0].id, "af_heart");
        assert_eq!(voices.items[0].gender.as_deref(), Some("female"));
        assert_eq!(voices.items[1].id, "plain");
        assert_eq!(voices.items[1].language, None);
        assert_eq!(caps.inputs.required, ["text"]);
        assert_eq!(caps.controls.speech.speech_models, ["v3"]);
        assert_eq!(caps.controls.speech.text_readings, ["capitals_kept"]);
        assert_eq!(caps.controls.speech.word_timestamps, ["en-us"]);
        assert_eq!(caps.controls.speech.max_phonemes, Some(510));
        assert_eq!(caps.defaults["max_tokens"], 200);
    }

    #[test]
    fn capabilities_of_video_and_transcription_models_are_read_whole() {
        let raw = r#"{ "capabilities": {
            "family": "video",
            "modes": { "supported": ["i2v"], "default": "i2v" },
            "inputs": { "text": true, "image": true, "required": ["text", "image"] },
            "controls": {
                "strength": { "supported": true, "default": 0.8 },
                "stt": { "supported": true, "languages": ["en", "fr"], "supports_auto_language": true,
                         "tasks": ["transcribe", "translate"] },
                "resolution": { "supported": true, "default_width": 832, "default_height": 480 },
                "video": { "supported": true, "default_num_frames": 81, "default_fps": 16 }
            }
        } }"#;
        let caps = serde_json::from_str::<CapabilitiesEnvelope>(raw)
            .expect("parse the capabilities of a video model")
            .capabilities;
        assert_eq!(caps.modes.supported, ["i2v"]);
        assert_eq!(caps.inputs.required, ["text", "image"]);
        assert_eq!(caps.controls.strength.default, Some(0.8));
        assert!(caps.controls.stt.supports_auto_language);
        assert_eq!(caps.controls.stt.tasks, ["transcribe", "translate"]);
        assert_eq!(caps.controls.resolution.default_width, Some(832));
        assert_eq!(caps.controls.video.default_num_frames, Some(81));
        // what the page reads is camelCase
        let sent = serde_json::to_value(&caps).expect("serialize");
        assert_eq!(sent["controls"]["video"]["defaultNumFrames"], 81);
        assert_eq!(sent["controls"]["stt"]["supportsAutoLanguage"], true);
    }

    #[test]
    fn request_and_serve_options_and_tool_choice_reach_the_web_view() {
        let raw = r#"{ "capabilities": {
            "family": "llm",
            "request_options": { "temperature": { "type": "float", "default": 0.7 },
                                 "reasoning_effort": { "type": "enum", "items": ["low", "high"] } },
            "serve_options": { "kv_cache_quant": { "type": "enum", "items": ["none", "int8"] } }
        } }"#;
        let caps = serde_json::from_str::<CapabilitiesEnvelope>(raw)
            .expect("parse the options of a text model")
            .capabilities;
        let request = caps.request_options.as_ref().expect("request options");
        assert_eq!(request["temperature"]["default"], 0.7);
        assert_eq!(request["reasoning_effort"]["items"][1], "high");
        let serve = caps.serve_options.as_ref().expect("serve options");
        assert_eq!(serve["kv_cache_quant"]["items"][1], "int8");
        assert_eq!(caps.tool_choice, None);

        let models: ModelsResponse = serde_json::from_str(
            r#"{ "data": [ { "id": "other" },
                           { "id": "coder", "tool_choice": ["auto", "none", "required"] } ] }"#,
        )
        .expect("parse v1/models");
        assert_eq!(model_ids(&models.data), ["other", "coder"]);
        let caps = with_models_tool_choice(Some(caps), &models.data, Some("coder"))
            .expect("capabilities kept");
        assert_eq!(
            caps.tool_choice.as_deref(),
            Some(&["auto".to_string(), "none".into(), "required".into()][..])
        );
        // what the page reads is camelCase
        let sent = serde_json::to_value(&caps).expect("serialize");
        assert_eq!(sent["requestOptions"]["temperature"]["default"], 0.7);
        assert_eq!(sent["serveOptions"]["kv_cache_quant"]["items"][0], "none");
        assert_eq!(sent["toolChoice"][2], "required");

        // a model that declares none of them sends no key at all, never a null
        let bare = serde_json::from_str::<CapabilitiesEnvelope>(
            r#"{ "capabilities": { "family": "llm" } }"#,
        )
        .expect("parse a bare model")
        .capabilities;
        let sent = serde_json::to_value(&bare).expect("serialize");
        for key in ["requestOptions", "serveOptions", "toolChoice"] {
            assert!(sent.get(key).is_none(), "{key} left out when absent");
        }
    }

    #[test]
    fn tool_choice_from_the_models_list_never_overrides_the_capabilities() {
        let stated = ModelCapabilities {
            tool_choice: Some(vec!["auto".into()]),
            ..Default::default()
        };
        let entries = vec![ModelIdEntry {
            id: "m".into(),
            tool_choice: Some(vec!["none".into()]),
        }];
        let kept = with_models_tool_choice(Some(stated), &entries, None).expect("kept");
        assert_eq!(kept.tool_choice.as_deref(), Some(&["auto".to_string()][..]));
        // No name: Studio does not guess which model is served, even from one entry.
        let alone = with_models_tool_choice(Some(ModelCapabilities::default()), &entries, None)
            .expect("kept");
        assert_eq!(alone.tool_choice, None);
        let named =
            with_models_tool_choice(Some(ModelCapabilities::default()), &entries, Some("m"))
                .expect("kept");
        assert_eq!(
            named.tool_choice.as_deref(),
            Some(&["none".to_string()][..])
        );
        let two = vec![
            entries[0].clone(),
            ModelIdEntry {
                id: "n".into(),
                tool_choice: None,
            },
        ];
        let unknown =
            with_models_tool_choice(Some(ModelCapabilities::default()), &two, None).expect("kept");
        assert_eq!(unknown.tool_choice, None);
        assert_eq!(with_models_tool_choice(None, &entries, None), None);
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
    fn accepts_the_engine_serve_tuning_flags() {
        let cfg = ServeStartConfig {
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            port: 8765,
            extra_args: vec![
                "--rope-factor=4.0".into(),
                "--hicache-l2-mb".into(),
                "2048".into(),
                "--hicache-l3-dir=/var/cache/kv".into(),
                "--max-concurrent".into(),
                "1".into(),
                "--no-compact".into(),
            ],
            ..Default::default()
        };
        let args = ServeManager::build_args(&cfg).expect("engine serve flags accepted");
        for expected in [
            "--rope-factor=4.0",
            "--hicache-l2-mb",
            "2048",
            "--hicache-l3-dir=/var/cache/kv",
            "--max-concurrent",
            "--no-compact",
        ] {
            assert!(
                args.contains(&expected.to_owned()),
                "missing {expected}: {args:?}"
            );
        }
        let missing_value = ServeStartConfig {
            extra_args: vec!["--rope-factor".into()],
            ..cfg
        };
        assert!(ServeManager::build_args(&missing_value).is_err());
    }

    #[test]
    fn a_quantization_the_command_cannot_carry_refuses_the_start() {
        let cfg = ServeStartConfig {
            model: "Qwen/Qwen3-8B".into(),
            port: 8765,
            weight_quant: Some("int8".into()),
            ..Default::default()
        };
        // Help probe failed: no capabilities, the choice would be dropped.
        let args = ServeManager::build_args_with_capabilities(&cfg, None).expect("args");
        assert!(!args.contains(&"--quantize-weights".to_owned()));
        let reason = dropped_quant_choice(&cfg, &args).expect("dropped choice is named");
        assert!(reason.contains("weight quantization 'int8'"), "{reason}");

        let kv = ServeStartConfig {
            weight_quant: None,
            kv_quant: Some("fp8".into()),
            ..cfg.clone()
        };
        let args = ServeManager::build_args_with_capabilities(&kv, None).expect("args");
        let reason = dropped_quant_choice(&kv, &args).expect("dropped kv choice is named");
        assert!(reason.contains("KV cache quantization 'fp8'"), "{reason}");

        let caps = parse_serve_help_capabilities(
            "  --quantize-weights {none,int8,int4,int4_hadamard}\n  --kv-quant MODE\n",
        );
        let args = ServeManager::build_args_with_capabilities(&cfg, Some(&caps)).expect("args");
        assert!(args.windows(2).any(|w| w == ["--quantize-weights", "int8"]));
        assert_eq!(dropped_quant_choice(&cfg, &args), None);

        let none = ServeStartConfig {
            weight_quant: Some("none".into()),
            kv_quant: Some(" ".into()),
            ..cfg
        };
        let args = ServeManager::build_args_with_capabilities(&none, None).expect("args");
        assert_eq!(dropped_quant_choice(&none, &args), None);
    }

    #[test]
    fn status_probes_the_engine_where_it_listens_with_its_key() {
        let path =
            std::env::temp_dir().join(format!("nbx-studio-serve-lan-{}.key", std::process::id()));
        std::fs::write(&path, "test-lan-key\n").expect("key file");
        let lan = EngineAccess::read(path.to_str(), Some("192.0.2.10")).expect("access");
        let wildcard = EngineAccess::read(path.to_str(), Some("0.0.0.0")).expect("access");
        let _ = std::fs::remove_file(&path);

        let url = ServeManager::probe_url(&lan, 8765);
        assert_eq!(url, "http://192.0.2.10:8765/v1");
        let sent = lan
            .get(&reqwest::Client::new(), &format!("{url}/models"))
            .build()
            .expect("request");
        assert_eq!(
            sent.headers()
                .get(reqwest::header::AUTHORIZATION)
                .map(|v| v.to_str().expect("ascii").to_owned()),
            Some("Bearer test-lan-key".to_owned())
        );

        assert_eq!(
            ServeManager::probe_url(&wildcard, 8765),
            "http://127.0.0.1:8765/v1"
        );
        assert_eq!(
            ServeManager::probe_url(&EngineAccess::default(), 8765),
            "http://127.0.0.1:8765/v1"
        );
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
        for bad_wq in ["fp16", "int2"] {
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
    fn gates_weight_quant_by_serve_help_capabilities_across_all_backends() {
        let main_help = "\
  --quantize-weights QUANTIZE_WEIGHTS
                        Runtime 2D linear weight quantization: none or int8 (default: none)
  --drop-original-weights
                        Drop extracted unquantized weight shards after NBXQ1 cache write
";
        let main_caps = parse_serve_help_capabilities(main_help);
        assert_eq!(main_caps.weight_quant_modes, vec!["none", "int8"]);

        for unsupported_mode in ["int4", "int4_hadamard"] {
            let cfg = ServeStartConfig {
                model: "Qwen/Qwen3-8B".into(),
                port: 8765,
                backend: Some("triton".into()),
                weight_quant: Some(unsupported_mode.into()),
                drop_original_weights: true,
                ..Default::default()
            };
            let main_args = ServeManager::build_args_with_capabilities(&cfg, Some(&main_caps))
                .expect("omits unsupported mode");
            assert!(!main_args.contains(&"--quantize-weights".to_owned()));
            assert!(!main_args.contains(&"--drop-original-weights".to_owned()));
        }

        let full_help = "\
  --quantize-weights QUANTIZE_WEIGHTS
                        Runtime 2D linear weight quantization: none, int8, int4, int4_hadamard
  --drop-original-weights
                        Drop extracted unquantized weight shards
";
        let full_caps = parse_serve_help_capabilities(full_help);
        assert_eq!(
            full_caps.weight_quant_modes,
            vec!["none", "int8", "int4", "int4_hadamard"]
        );

        // All backends (`None`/`auto`, `compiled`, `triton`, `triton-sequential`) pass
        // `int4` and `int4_hadamard` (and `--drop-original-weights` when enabled)
        // whenever advertised by `neurobrix serve --help`.
        for backend in [
            None,
            Some("auto".to_owned()),
            Some("compiled".to_owned()),
            Some("triton".to_owned()),
            Some("triton-sequential".to_owned()),
        ] {
            for mode in ["int4", "int4_hadamard"] {
                let cfg_drop = ServeStartConfig {
                    model: "Qwen/Qwen3-8B".into(),
                    port: 8765,
                    backend: backend.clone(),
                    weight_quant: Some(mode.into()),
                    drop_original_weights: true,
                    ..Default::default()
                };
                let args_drop =
                    ServeManager::build_args_with_capabilities(&cfg_drop, Some(&full_caps))
                        .expect("allows mode across all backends");
                assert!(
                    args_drop
                        .windows(2)
                        .any(|w| w == ["--quantize-weights", mode]),
                    "expected --quantize-weights {mode} for backend={backend:?}, got {args_drop:?}"
                );
                assert!(
                    args_drop.contains(&"--drop-original-weights".to_owned()),
                    "expected --drop-original-weights for backend={backend:?} mode={mode}"
                );

                let cfg_keep = ServeStartConfig {
                    drop_original_weights: false,
                    ..cfg_drop
                };
                let args_keep =
                    ServeManager::build_args_with_capabilities(&cfg_keep, Some(&full_caps))
                        .expect("allows mode without drop flag");
                assert!(args_keep
                    .windows(2)
                    .any(|w| w == ["--quantize-weights", mode]));
                assert!(!args_keep.contains(&"--drop-original-weights".to_owned()));
            }
        }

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

    #[test]
    fn log_keeps_its_end_and_the_quantization_lines() {
        let mut log = ServeLog::default();
        log.push("[RuntimeQuant] mode=int8 saved_mb=10.0 quant_time_s=1.0\n");
        let before = log.runtime_quant();
        for i in 0..5000 {
            log.push(&format!("loading \u{e9} shard {i}\n"));
        }
        log.push("RuntimeError: out of memory\n");
        assert!(log.tail.len() <= LOG_TAIL_BYTES);
        let diagnostics = log.diagnostics().expect("log end");
        assert!(diagnostics.ends_with("RuntimeError: out of memory"));
        assert!(diagnostics.starts_with("loading"));
        assert_eq!(log.runtime_quant(), before);
        assert_eq!(
            log.last_line().as_deref(),
            Some("RuntimeError: out of memory")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_leaves_the_engine_time_to_finish_its_clean_exit() {
        let mut child = Command::new("sh")
            .args([
                "-c",
                "trap 'sleep 6; exit 0' TERM; while true; do sleep 0.1; done",
            ])
            .spawn()
            .expect("spawn sh");
        std::thread::sleep(Duration::from_millis(300));
        terminate_gracefully(&mut child, GRACEFUL_STOP_TIMEOUT);
        let status = child.wait().expect("reaped");
        assert_eq!(
            status.code(),
            Some(0),
            "the engine was killed before its clean exit"
        );
    }

    #[test]
    fn every_engine_line_is_kept_in_the_first_run_journal() {
        let dir = std::env::temp_dir().join(format!(
            "nbx_studio_serve_journal_{}",
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let mut log = ServeLog::journaled(Some(dir.clone()));
        for i in 0..5000 {
            log.push(&format!("loading shard {i}\n"));
        }
        log.push("RuntimeError: out ");
        log.push("of memory\n");
        log.push("half a line");
        assert!(log.tail.len() <= LOG_TAIL_BYTES);
        let kept = std::fs::read_to_string(dir.join(super::super::journal::FILE_NAME))
            .expect("journal written");
        let lines: Vec<&str> = kept.lines().collect();
        assert_eq!(lines.len(), 5001);
        assert!(lines[0].ends_with(" serve: loading shard 0"));
        assert!(lines[5000].ends_with(" serve: RuntimeError: out of memory"));
        assert_eq!(log.pending_line, "half a line");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Answer every request on a free port with `respond(request text)`.
    async fn engine_double(
        respond: impl Fn(&str) -> (&'static str, &'static str) + Send + 'static,
    ) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("address").port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let (status, body) = respond(&String::from_utf8_lossy(&buf[..n]));
                let _ = socket
                    .write_all(
                        format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            }
        });
        port
    }

    #[tokio::test]
    async fn status_sends_the_configured_key_and_names_a_refusal() {
        let port = engine_double(|request| {
            if request
                .to_ascii_lowercase()
                .contains("authorization: bearer test-key-3")
            {
                ("200 OK", r#"{"data":[{"id":"org/model"}]}"#)
            } else {
                ("401 Unauthorized", "{}")
            }
        })
        .await;
        let manager = ServeManager::new();
        let refused = manager.status(port, &StudioSettings::default()).await;
        assert!(
            matches!(&refused, ServeStatus::Failed { reason, .. } if reason.contains("API key file")),
            "{refused:?}"
        );

        let path =
            std::env::temp_dir().join(format!("nbx-studio-status-{}.key", std::process::id()));
        std::fs::write(&path, "test-key-3\n").expect("write key");
        let settings = StudioSettings {
            api_key_file: path.to_string_lossy().into_owned(),
            ..StudioSettings::default()
        };
        let running = manager.status(port, &settings).await;
        let _ = std::fs::remove_file(&path);
        assert!(
            matches!(&running, ServeStatus::RunningExternal { models, .. } if models == &["org/model"]),
            "{running:?}"
        );
    }

    #[cfg(unix)]
    fn shell_child(script: &str) -> (Child, SharedLog) {
        let mut child = Command::new("sh")
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn child");
        let log = SharedLog::default();
        collect_output(child.stderr.take().expect("stderr"), &log);
        (child, log)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_silent_live_engine_is_loading_and_a_dead_one_gives_the_end_of_its_log() {
        let settings = StudioSettings::default();
        let manager = ServeManager::new();
        let port = silent_port();
        let (child, log) = shell_child("echo 'loading weights' >&2; exec sleep 60");
        manager
            .register_owned_child_with_logs(
                child,
                "org/model".into(),
                port,
                EngineAccess::default(),
                log,
            )
            .expect("register child");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            manager.status(port, &settings).await,
            ServeStatus::Loading {
                model: "org/model".into(),
                port,
                last_log_line: Some("loading weights".into()),
            }
        );

        let (child, log) = shell_child("echo 'no such container' >&2; exit 3");
        manager
            .register_owned_child_with_logs(
                child,
                "org/model".into(),
                port,
                EngineAccess::default(),
                log,
            )
            .expect("register child");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            manager.status(port, &settings).await,
            ServeStatus::Failed {
                reason: "neurobrix serve exited before becoming ready (exit code: 3).".into(),
                diagnostics: Some("no such container".into()),
            }
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn start_waits_for_a_loading_engine_until_it_is_stopped() {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(format!("nbx-studio-slow-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("engine folder");
        let exe = folder.join(EXECUTABLE_NAME);
        std::fs::write(
            &exe,
            "#!/bin/sh\ncase \"$*\" in *--help*) exit 0;; esac\nexec sleep 60\n",
        )
        .expect("write engine double");
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let port = silent_port();
        let manager = Arc::new(ServeManager::new());
        let starting = {
            let (manager, exe) = (Arc::clone(&manager), exe.clone());
            tokio::spawn(async move {
                let config = ServeStartConfig {
                    model: "org/model".into(),
                    port,
                    ..Default::default()
                };
                manager.start(config, Some(exe)).await
            })
        };
        // The end of the start, or this clock, stops the wait: a busy machine is slow to spawn.
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut seen = manager.status(port, &StudioSettings::default()).await;
        while !matches!(seen, ServeStatus::Loading { .. })
            && !starting.is_finished()
            && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
            seen = manager.status(port, &StudioSettings::default()).await;
        }
        if starting.is_finished() {
            panic!("the start ended early: {:?}", starting.await);
        }
        assert!(matches!(seen, ServeStatus::Loading { .. }), "{seen:?}");
        manager.stop(port).await;
        let ended = starting.await.expect("start task");
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(ended, ServeStatus::Stopped { port });
    }
}

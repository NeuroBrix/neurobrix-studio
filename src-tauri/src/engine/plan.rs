//! Pre-download execution plan & memory estimation (`neurobrix.plan/1`).
//!
//! Queries the running serving HTTP API (`GET /v1/plan?target=<slug>`) when
//! available, or falls back to the installed `neurobrix plan <slug> --json`
//! CLI subprocess (`CREATE_NO_WINDOW`, bounded timeout). When both channels
//! fail, both are reported by name, and a download is never refused or blocked.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

use crate::storage::StudioSettings;

use super::access::EngineAccess;
use super::backend::Backend;
use super::discovery::EXECUTABLE_NAME;
use super::process::{
    locate_executable, ProcessFailure, ProcessOutcome, ProcessRunner, SystemProcessRunner,
};
use super::serve::{
    build_gpu_visibility_env, validate_hardware_profile, ServeManager, ServeStatus,
};
use super::terminal::normalize_terminal_output;

pub const PLAN_SCHEMA: &str = "neurobrix.plan/1";
pub const PLAN_TIMEOUT: Duration = Duration::from_secs(30);
pub const HTTP_PLAN_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StrategyTier {
    AllGpu,
    PartialOffload,
    SlowConsent,
    Cpu,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedGpu {
    pub index: u32,
    pub name: String,
    #[serde(default)]
    pub brand: String,
    #[serde(default)]
    pub architecture: String,
    #[serde(default, alias = "unified_memory")]
    pub unified_memory: Option<bool>,
    #[serde(alias = "total_mb")]
    pub total_mb: f64,
    #[serde(default, alias = "free_mb")]
    pub free_mb: Option<f64>,
    #[serde(default, alias = "memory_bytes")]
    pub memory_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPlanPreview {
    pub schema: String,
    pub model: String,
    #[serde(default)]
    pub family: Option<String>,
    #[serde(default)]
    pub gpus: Vec<PlannedGpu>,
    #[serde(default, alias = "card_memory_mb")]
    pub card_memory_mb: Option<f64>,
    #[serde(default, alias = "card_free_mb")]
    pub card_free_mb: Option<f64>,
    #[serde(default, alias = "download_size_bytes")]
    pub download_size_bytes: Option<u64>,
    #[serde(default, alias = "download_size_mb")]
    pub download_size_mb: Option<f64>,
    #[serde(default, alias = "total_weights_bytes")]
    pub total_weights_bytes: Option<u64>,
    #[serde(default, alias = "total_weights_mb")]
    pub total_weights_mb: Option<f64>,
    #[serde(default, alias = "memory_need_bytes")]
    pub memory_need_bytes: Option<u64>,
    #[serde(default, alias = "memory_need_mb")]
    pub memory_need_mb: Option<f64>,
    pub strategy: String,
    #[serde(alias = "strategy_label")]
    pub strategy_label: String,
    #[serde(alias = "strategy_tier")]
    pub strategy_tier: StrategyTier,
    #[serde(alias = "needs_consent")]
    pub needs_consent: bool,
    #[serde(default, alias = "estimate_s")]
    pub estimate_s: Option<f64>,
    #[serde(default, alias = "estimate_display")]
    pub estimate_display: Option<String>,
    #[serde(default)]
    pub why: Option<String>,
    #[serde(default)]
    pub dtype: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "code",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum DaemonChannelIssue {
    NotRunning,
    Failed {
        detail: String,
    },
    NonLoopbackSkipped,
    UnsupportedRoute,
    Unreachable {
        detail: String,
    },
    HttpError {
        status: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    UnsupportedPayload {
        detail: String,
    },
    ClientSetupFailed {
        detail: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "code",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum CliChannelIssue {
    EngineNotInstalled,
    PlanCommandUnsupported,
    InvalidSettings { detail: String },
    SpawnFailed { detail: String },
    TimedOut,
    ExitedWithoutPlan { exit_code: String },
    Failed { detail: String },
    UnsupportedPayload { detail: String },
    TaskFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "code",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum PlanUnavailableReason {
    InvalidSlug {
        slug: String,
    },
    DaemonDefinitive {
        issue: DaemonChannelIssue,
    },
    BothChannelsFailed {
        daemon: DaemonChannelIssue,
        cli: CliChannelIssue,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ModelPlanOutcome {
    Available {
        plan: Box<ModelPlanPreview>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        daemon_note: Option<DaemonChannelIssue>,
    },
    Unavailable {
        reason: PlanUnavailableReason,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum PlanParseError {
    InvalidJson(String),
    UnsupportedSchema(String),
}

impl std::fmt::Display for PlanParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlanParseError::InvalidJson(err) => write!(f, "Invalid plan JSON: {err}"),
            PlanParseError::UnsupportedSchema(schema) => {
                write!(f, "Unsupported plan schema '{schema}'.")
            }
        }
    }
}

fn is_valid_slug_part(part: &str) -> bool {
    if part.is_empty() || part.len() > 128 || part.contains("..") {
        return false;
    }
    let mut chars = part.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Validate a strict `<org>/<name>` Hub slug matching the engine's `validate_hub_slug`.
pub fn validate_slug(slug: &str) -> Result<&str, String> {
    if slug.is_empty() || slug != slug.trim() {
        return Err("Rejected unsafe model identifier: expected <org>/<name>.".into());
    }
    if slug.contains("://")
        || slug.contains('?')
        || slug.contains('#')
        || slug.contains('\\')
        || slug.contains('\0')
        || slug.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(format!("Rejected unsafe model identifier: '{slug}'."));
    }
    let mut parts = slug.split('/');
    let (Some(org), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(format!("Rejected unsafe model identifier: '{slug}'."));
    };
    if !is_valid_slug_part(org) || !is_valid_slug_part(name) {
        return Err(format!("Rejected unsafe model identifier: '{slug}'."));
    }
    Ok(slug)
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        return ip.is_loopback();
    }
    false
}

fn loopback_base_url_for_host(host: Option<&str>, port: u16) -> Option<String> {
    let trimmed = host.map(str::trim).unwrap_or("");
    if trimmed.is_empty() || matches!(trimmed, "0.0.0.0" | "::" | "[::]") {
        return Some(ServeManager::base_url(port));
    }
    if is_loopback_host(trimmed) {
        return Some(ServeManager::base_url_for_host(Some(trimmed), port));
    }
    None
}

pub fn build_http_plan_url(base_url: &str, slug: &str) -> Result<reqwest::Url, String> {
    let slug = validate_slug(slug)?;
    let trimmed_base = base_url.trim().trim_end_matches('/');
    let mut url = reqwest::Url::parse(&format!("{trimmed_base}/plan"))
        .map_err(|e| format!("Invalid serving HTTP base URL '{base_url}': {e}"))?;
    let host_ok = url.host_str().is_some_and(is_loopback_host);
    if !matches!(url.scheme(), "http" | "https") || !host_ok {
        return Err(format!(
            "Refused non-loopback serving HTTP URL '{base_url}'."
        ));
    }
    url.query_pairs_mut().append_pair("target", slug);
    Ok(url)
}

pub fn plan_args(
    slug: &str,
    hardware_profile: Option<&str>,
    backend: Option<&str>,
    _force_hub: bool,
) -> Result<Vec<String>, String> {
    let slug = validate_slug(slug)?;
    let mut args = vec![
        "plan".to_owned(),
        slug.to_owned(),
        "--json".to_owned(),
        "--hub".to_owned(),
    ];
    if let Some(hw) = validate_hardware_profile(hardware_profile)? {
        args.push("--hardware".to_owned());
        args.push(hw);
    }
    if let Some(flag) = Backend::parse(backend)?.cli_flag() {
        args.push(flag.to_owned());
    }
    Ok(args)
}

pub fn parse_plan(stdout: &str) -> Result<ModelPlanPreview, PlanParseError> {
    let record: ModelPlanPreview = serde_json::from_str(stdout.trim())
        .map_err(|e| PlanParseError::InvalidJson(e.to_string()))?;
    if record.schema != PLAN_SCHEMA {
        return Err(PlanParseError::UnsupportedSchema(record.schema));
    }
    Ok(record)
}

#[derive(Debug, PartialEq)]
pub enum CliPlanAttempt {
    Available(Box<ModelPlanPreview>),
    Failed(CliChannelIssue),
}

fn classify_cli_failure(outcome: &ProcessOutcome) -> CliChannelIssue {
    let normalized = normalize_terminal_output(&outcome.stderr);
    if let Some(last_line) = normalized
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
    {
        if normalized.contains("unrecognized arguments") || normalized.contains("invalid choice") {
            return CliChannelIssue::PlanCommandUnsupported;
        }
        return CliChannelIssue::Failed {
            detail: super::excerpt(last_line),
        };
    }
    let exit_code = outcome
        .exit_code
        .map_or_else(|| "signal".to_owned(), |c| c.to_string());
    CliChannelIssue::ExitedWithoutPlan { exit_code }
}

pub fn run_cli_plan(
    runner: &dyn ProcessRunner,
    engine: &Path,
    slug: &str,
    hardware_profile: Option<&str>,
    backend: Option<&str>,
    envs: &[(String, String)],
    force_hub: bool,
) -> CliPlanAttempt {
    let args = match plan_args(slug, hardware_profile, backend, force_hub) {
        Ok(args) => args,
        Err(detail) => return CliPlanAttempt::Failed(CliChannelIssue::InvalidSettings { detail }),
    };
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    match runner.run(engine, &arg_refs, envs, PLAN_TIMEOUT) {
        Ok(outcome) if outcome.exit_code == Some(0) => match parse_plan(&outcome.stdout) {
            Ok(plan) => CliPlanAttempt::Available(Box::new(plan)),
            Err(err) => CliPlanAttempt::Failed(CliChannelIssue::UnsupportedPayload {
                detail: err.to_string(),
            }),
        },
        Ok(outcome) => CliPlanAttempt::Failed(classify_cli_failure(&outcome)),
        Err(ProcessFailure::Spawn(err)) => CliPlanAttempt::Failed(CliChannelIssue::SpawnFailed {
            detail: err.to_string(),
        }),
        Err(ProcessFailure::Timeout { .. }) => CliPlanAttempt::Failed(CliChannelIssue::TimedOut),
    }
}

#[derive(Deserialize)]
struct ApiErrorEnvelope {
    error: ApiErrorBody,
}

#[derive(Deserialize)]
struct ApiErrorBody {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    code: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum HttpPlanAttempt {
    Definitive(ModelPlanOutcome),
    FallbackToCli {
        issue: DaemonChannelIssue,
        answered: bool,
    },
}

/// Query the running daemon's `GET /v1/plan?target=<slug>` endpoint on loopback only.
///
/// Returns [`HttpPlanAttempt::Definitive`] when the HTTP server gave an
/// authoritative answer (valid plan, missing Hub `plan-inputs`, or Hub
/// unreachable), and [`HttpPlanAttempt::FallbackToCli`] with the structured
/// daemon issue so the caller can try `neurobrix plan` and surface both
/// channels cleanly.
pub async fn fetch_http_plan(base_url: &str, slug: &str, access: &EngineAccess) -> HttpPlanAttempt {
    let url = match build_http_plan_url(base_url, slug) {
        Ok(u) => u,
        Err(_) => {
            if validate_slug(slug).is_err() {
                return HttpPlanAttempt::Definitive(ModelPlanOutcome::Unavailable {
                    reason: PlanUnavailableReason::InvalidSlug {
                        slug: slug.trim().to_owned(),
                    },
                });
            }
            return HttpPlanAttempt::FallbackToCli {
                issue: DaemonChannelIssue::NonLoopbackSkipped,
                answered: false,
            };
        }
    };
    let client = match reqwest::Client::builder()
        .timeout(HTTP_PLAN_TIMEOUT)
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            return HttpPlanAttempt::FallbackToCli {
                issue: DaemonChannelIssue::ClientSetupFailed {
                    detail: err.to_string(),
                },
                answered: false,
            };
        }
    };
    let resp = match access.get(&client, url.as_ref()).send().await {
        Ok(resp) => resp,
        Err(err) => {
            return HttpPlanAttempt::FallbackToCli {
                issue: DaemonChannelIssue::Unreachable {
                    detail: err.to_string(),
                },
                answered: false,
            };
        }
    };
    let status = resp.status();
    let body = match resp.text().await {
        Ok(body) => body,
        Err(err) => {
            return HttpPlanAttempt::FallbackToCli {
                issue: DaemonChannelIssue::UnsupportedPayload {
                    detail: err.to_string(),
                },
                answered: true,
            };
        }
    };
    if status.is_success() {
        return match parse_plan(&body) {
            Ok(plan) => HttpPlanAttempt::Definitive(ModelPlanOutcome::Available {
                plan: Box::new(plan),
                daemon_note: None,
            }),
            Err(err) => HttpPlanAttempt::FallbackToCli {
                issue: DaemonChannelIssue::UnsupportedPayload {
                    detail: err.to_string(),
                },
                answered: true,
            },
        };
    }
    if let Ok(err_env) = serde_json::from_str::<ApiErrorEnvelope>(&body) {
        let code = err_env.error.code.as_deref();
        let msg = err_env
            .error
            .message
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if code == Some("unknown_route") {
            return HttpPlanAttempt::FallbackToCli {
                issue: DaemonChannelIssue::UnsupportedRoute,
                answered: true,
            };
        }
        if status == reqwest::StatusCode::NOT_FOUND
            || status == reqwest::StatusCode::BAD_GATEWAY
            || code == Some("hub_unavailable")
        {
            return HttpPlanAttempt::Definitive(ModelPlanOutcome::Unavailable {
                reason: PlanUnavailableReason::DaemonDefinitive {
                    issue: DaemonChannelIssue::HttpError {
                        status: status.as_u16(),
                        detail: msg,
                    },
                },
            });
        }
        return HttpPlanAttempt::FallbackToCli {
            issue: DaemonChannelIssue::HttpError {
                status: status.as_u16(),
                detail: msg,
            },
            answered: true,
        };
    }
    HttpPlanAttempt::FallbackToCli {
        issue: DaemonChannelIssue::HttpError {
            status: status.as_u16(),
            detail: None,
        },
        answered: true,
    }
}

fn combine_channel_results(
    daemon_issue: DaemonChannelIssue,
    surface_note_on_success: bool,
    cli_attempt: CliPlanAttempt,
) -> ModelPlanOutcome {
    match cli_attempt {
        CliPlanAttempt::Available(plan) => ModelPlanOutcome::Available {
            plan,
            daemon_note: surface_note_on_success.then_some(daemon_issue),
        },
        CliPlanAttempt::Failed(cli) => ModelPlanOutcome::Unavailable {
            reason: PlanUnavailableReason::BothChannelsFailed {
                daemon: daemon_issue,
                cli,
            },
        },
    }
}

/// Preview the engine's execution plan for `slug` without downloading weights.
///
/// Prefers the running serving HTTP API (`/v1/plan`, loopback only) when
/// available, otherwise runs `neurobrix plan <slug> --json --hub`. Always
/// names the daemon channel state alongside CLI results (both when CLI fails
/// and when CLI succeeds after a daemon error), and never refuses a download.
pub async fn preview_model_plan(
    slug: &str,
    force_hub: bool,
    configured_path: Option<&Path>,
    settings: &StudioSettings,
    serve_manager: &ServeManager,
) -> ModelPlanOutcome {
    if validate_slug(slug).is_err() {
        return ModelPlanOutcome::Unavailable {
            reason: PlanUnavailableReason::InvalidSlug {
                slug: slug.trim().to_owned(),
            },
        };
    }

    let (candidate_base_url, mut daemon_issue, mut surface_note_on_success) =
        match serve_manager.status(settings.serve_port, settings).await {
            ServeStatus::RunningOwned { base_url, .. }
            | ServeStatus::RunningExternal { base_url, .. } => (Some(base_url), None, true),
            ServeStatus::Loading { .. } => (None, Some(DaemonChannelIssue::NotRunning), false),
            ServeStatus::Stopped { .. } => {
                if !settings.api_key_file.trim().is_empty() {
                    if let Some(loopback_url) =
                        loopback_base_url_for_host(Some(&settings.serve_host), settings.serve_port)
                    {
                        (Some(loopback_url), None, false)
                    } else {
                        (None, Some(DaemonChannelIssue::NonLoopbackSkipped), false)
                    }
                } else {
                    (None, Some(DaemonChannelIssue::NotRunning), false)
                }
            }
            ServeStatus::Failed { reason, .. } => (
                None,
                Some(DaemonChannelIssue::Failed { detail: reason }),
                true,
            ),
        };

    if let Some(base_url) = candidate_base_url {
        let attempt = match serve_manager.access(settings) {
            Ok(access) => fetch_http_plan(&base_url, slug, &access).await,
            Err(detail) => HttpPlanAttempt::FallbackToCli {
                issue: DaemonChannelIssue::Failed { detail },
                answered: true,
            },
        };
        match attempt {
            HttpPlanAttempt::Definitive(outcome) => return outcome,
            HttpPlanAttempt::FallbackToCli { issue, answered } => {
                if answered {
                    surface_note_on_success = true;
                }
                daemon_issue = Some(issue);
            }
        }
    }

    let daemon_issue = daemon_issue.unwrap_or(DaemonChannelIssue::NotRunning);

    let Some(engine) = locate_executable(EXECUTABLE_NAME, configured_path) else {
        return combine_channel_results(
            daemon_issue,
            surface_note_on_success,
            CliPlanAttempt::Failed(CliChannelIssue::EngineNotInstalled),
        );
    };
    let envs = match build_gpu_visibility_env(
        Some(&settings.gpu_selection_mode),
        &settings.selected_gpu_indices,
        settings.disable_update_check,
    ) {
        Ok(envs) => envs,
        Err(detail) => {
            return combine_channel_results(
                daemon_issue,
                surface_note_on_success,
                CliPlanAttempt::Failed(CliChannelIssue::InvalidSettings { detail }),
            )
        }
    };
    let slug_owned = slug.to_owned();
    let hw_owned = settings.hardware_profile.clone();
    let backend_owned = settings.backend.clone();

    let cli_attempt = tokio::task::spawn_blocking(move || {
        run_cli_plan(
            &SystemProcessRunner,
            &engine,
            &slug_owned,
            Some(&hw_owned),
            Some(&backend_owned),
            &envs,
            force_hub,
        )
    })
    .await
    .unwrap_or(CliPlanAttempt::Failed(CliChannelIssue::TaskFailed));

    combine_channel_results(daemon_issue, surface_note_on_success, cli_attempt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[derive(Debug)]
    struct RecordedCall {
        program: PathBuf,
        args: Vec<String>,
        _env: Vec<(String, String)>,
    }

    struct FakeRunner {
        recorded: Mutex<Vec<RecordedCall>>,
        reply: Result<ProcessOutcome, ProcessFailure>,
    }

    impl FakeRunner {
        fn ok(exit_code: i32, stdout: &str, stderr: &str) -> Self {
            Self {
                recorded: Mutex::new(Vec::new()),
                reply: Ok(ProcessOutcome {
                    exit_code: Some(exit_code),
                    stdout: stdout.into(),
                    stderr: stderr.into(),
                }),
            }
        }

        fn fail(failure: ProcessFailure) -> Self {
            Self {
                recorded: Mutex::new(Vec::new()),
                reply: Err(failure),
            }
        }
    }

    impl ProcessRunner for FakeRunner {
        fn run(
            &self,
            program: &Path,
            args: &[&str],
            env: &[(String, String)],
            _timeout: Duration,
        ) -> Result<ProcessOutcome, ProcessFailure> {
            self.recorded.lock().expect("lock").push(RecordedCall {
                program: program.to_path_buf(),
                args: args.iter().map(|s| (*s).to_owned()).collect(),
                _env: env.to_vec(),
            });
            self.reply.clone()
        }
    }

    const ALL_GPU_JSON: &str = r#"{
        "schema": "neurobrix.plan/1",
        "engine": "0.7.12",
        "model": "ibm-granite/granite-3.1-1b-a400m-instruct",
        "family": "granite",
        "source": "hub",
        "hardware_id": "v100-32g",
        "mode": "triton",
        "gpus": [
            {
                "index": 0,
                "name": "Tesla V100-SXM2-32GB",
                "brand": "nvidia",
                "architecture": "volta",
                "unified_memory": false,
                "total_mb": 32768.0,
                "free_mb": 31200.0,
                "memory_bytes": 34359738368
            }
        ],
        "card_memory_mb": 32768.0,
        "card_free_mb": 31200.0,
        "download_size_bytes": 2147483648,
        "download_size_mb": 2048.0,
        "total_weights_bytes": 2147483648,
        "total_weights_mb": 2048.0,
        "memory_need_bytes": 2684354560,
        "memory_need_mb": 2560.0,
        "strategy": "single_gpu",
        "strategy_label": "Single GPU",
        "strategy_tier": "all_gpu",
        "needs_consent": false,
        "estimate_s": null,
        "estimate_display": null,
        "why": "Fits within a single GPU",
        "dtype": "bfloat16"
    }"#;

    const PARTIAL_OFFLOAD_JSON: &str = r#"{
        "schema": "neurobrix.plan/1",
        "engine": "0.7.12",
        "model": "Qwen/Qwen3-30B-A3B",
        "family": "qwen3_moe",
        "gpus": [
            {
                "index": 0,
                "name": "NVIDIA GeForce RTX 4090",
                "brand": "nvidia",
                "architecture": "ada",
                "unified_memory": false,
                "total_mb": 24576.0,
                "free_mb": 22000.0,
                "memory_bytes": 25769803776
            }
        ],
        "card_memory_mb": 24576.0,
        "card_free_mb": 22000.0,
        "download_size_bytes": 16106127360,
        "download_size_mb": 15360.0,
        "total_weights_bytes": 16106127360,
        "total_weights_mb": 15360.0,
        "memory_need_bytes": 30064771072,
        "memory_need_mb": 28672.0,
        "strategy": "expert_store",
        "strategy_label": "GPU + CPU expert store",
        "strategy_tier": "partial_offload",
        "needs_consent": false,
        "estimate_s": null,
        "estimate_display": null,
        "why": "Active layers on GPU, routed experts cached in host RAM",
        "dtype": "bfloat16"
    }"#;

    const SLOW_CONSENT_JSON: &str = r#"{
        "schema": "neurobrix.plan/1",
        "engine": "0.7.12",
        "model": "zai-org/GLM-4.5",
        "family": "glm4_moe",
        "gpus": [],
        "card_memory_mb": null,
        "card_free_mb": null,
        "download_size_bytes": 68719476736,
        "download_size_mb": 65536.0,
        "total_weights_bytes": 68719476736,
        "total_weights_mb": 65536.0,
        "memory_need_bytes": 75161927680,
        "memory_need_mb": 71680.0,
        "strategy": "layer_streaming",
        "strategy_label": "Host streaming",
        "strategy_tier": "slow_consent",
        "needs_consent": true,
        "estimate_s": 5400.0,
        "estimate_display": "~1h 30m",
        "why": "Streams layers from host memory",
        "dtype": "bfloat16"
    }"#;

    #[test]
    fn deserializes_all_gpu_partial_offload_and_slow_consent_records() {
        let all_gpu = parse_plan(ALL_GPU_JSON).expect("all_gpu parses");
        assert_eq!(all_gpu.strategy_tier, StrategyTier::AllGpu);
        assert!(!all_gpu.needs_consent);
        assert_eq!(all_gpu.card_memory_mb, Some(32768.0));
        assert_eq!(all_gpu.memory_need_mb, Some(2560.0));
        assert_eq!(all_gpu.download_size_mb, Some(2048.0));
        assert_eq!(all_gpu.gpus.len(), 1);
        assert_eq!(all_gpu.gpus[0].name, "Tesla V100-SXM2-32GB");

        let partial = parse_plan(PARTIAL_OFFLOAD_JSON).expect("partial_offload parses");
        assert_eq!(partial.strategy_tier, StrategyTier::PartialOffload);
        assert_eq!(partial.strategy, "expert_store");
        assert!(!partial.needs_consent);

        let slow = parse_plan(SLOW_CONSENT_JSON).expect("slow_consent parses");
        assert_eq!(slow.strategy_tier, StrategyTier::SlowConsent);
        assert!(slow.needs_consent);
        assert_eq!(slow.estimate_display.as_deref(), Some("~1h 30m"));
        assert_eq!(slow.card_memory_mb, None);
    }

    #[test]
    fn refuses_unknown_plan_schema() {
        let bad = ALL_GPU_JSON.replace("neurobrix.plan/1", "neurobrix.plan/99");
        assert_eq!(
            parse_plan(&bad).expect_err("unknown schema"),
            PlanParseError::UnsupportedSchema("neurobrix.plan/99".into())
        );
    }

    #[test]
    fn encodes_target_slug_safely_in_http_plan_url() {
        let url = build_http_plan_url("http://127.0.0.1:8765/v1", "org/model_v1.0-rc")
            .expect("valid url");
        assert_eq!(
            url.as_str(),
            "http://127.0.0.1:8765/v1/plan?target=org%2Fmodel_v1.0-rc"
        );
        assert!(build_http_plan_url("http://127.0.0.1:8765/v1", "--bad").is_err());
        assert!(build_http_plan_url("http://127.0.0.1:8765/v1", "   ").is_err());
        assert!(build_http_plan_url("http://127.0.0.1:8765/v1", "https://evil.test/a/b").is_err());
        assert!(build_http_plan_url("http://127.0.0.1:8765/v1", "~/x.json").is_err());
        assert!(build_http_plan_url("http://127.0.0.1:8765/v1", "singleword").is_err());
        assert!(build_http_plan_url("http://127.0.0.1:8765/v1", "org/a/b").is_err());
        assert!(build_http_plan_url("http://127.0.0.1:8765/v1", "org/..").is_err());
        assert!(build_http_plan_url("http://192.168.1.50:8765/v1", "org/model").is_err());
        assert!(build_http_plan_url("http://example.com:8765/v1", "org/model").is_err());
    }

    #[test]
    fn builds_safe_cli_plan_args_and_handles_cli_fallback_and_unavailable_non_fatally() {
        let args =
            plan_args("Qwen/Qwen3-8B", Some("v100-32g"), Some("triton"), true).expect("valid args");
        assert_eq!(
            args,
            vec![
                "plan",
                "Qwen/Qwen3-8B",
                "--json",
                "--hub",
                "--hardware",
                "v100-32g",
                "--triton",
            ]
        );

        let runner = FakeRunner::ok(0, ALL_GPU_JSON, "");
        let ok_outcome = run_cli_plan(
            &runner,
            Path::new("/usr/bin/neurobrix"),
            "ibm-granite/granite-3.1-1b-a400m-instruct",
            None,
            None,
            &[],
            false,
        );
        assert!(matches!(ok_outcome, CliPlanAttempt::Available(_)));
        let calls = runner.recorded.lock().expect("lock");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program, PathBuf::from("/usr/bin/neurobrix"));
        assert_eq!(
            calls[0].args,
            vec![
                "plan",
                "ibm-granite/granite-3.1-1b-a400m-instruct",
                "--json",
                "--hub",
            ]
        );

        let older_engine = FakeRunner::ok(2, "", "error: invalid choice: 'plan'");
        let unsupported = run_cli_plan(
            &older_engine,
            Path::new("/usr/bin/neurobrix"),
            "ibm-granite/granite-3.1-1b-a400m-instruct",
            None,
            None,
            &[],
            false,
        );
        assert_eq!(
            unsupported,
            CliPlanAttempt::Failed(CliChannelIssue::PlanCommandUnsupported)
        );

        let timed_out = FakeRunner::fail(ProcessFailure::Timeout {
            stderr: String::new(),
        });
        assert_eq!(
            run_cli_plan(
                &timed_out,
                Path::new("/usr/bin/neurobrix"),
                "ibm-granite/granite-3.1-1b-a400m-instruct",
                None,
                None,
                &[],
                false,
            ),
            CliPlanAttempt::Failed(CliChannelIssue::TimedOut)
        );
    }

    #[tokio::test]
    async fn queries_http_plan_with_optional_bearer_auth_and_reports_both_channels_when_both_fail()
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            for idx in 0..2 {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.expect("read");
                let req = String::from_utf8_lossy(&buf[..n]);
                if idx == 0 {
                    assert!(req.contains("GET /v1/plan?target=Qwen%2FQwen3-8B"));
                    assert!(req.contains("authorization: Bearer secret-key"));
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        ALL_GPU_JSON.len(),
                        ALL_GPU_JSON
                    );
                    stream.write_all(resp.as_bytes()).await.expect("write");
                } else {
                    let body = r#"{"error":{"message":"no route","code":"unknown_route"}}"#;
                    let resp = format!(
                        "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    stream.write_all(resp.as_bytes()).await.expect("write");
                }
            }
        });

        let base_url = format!("http://{addr}/v1");
        let key_path =
            std::env::temp_dir().join(format!("nbx-studio-plan-http-{}.key", std::process::id()));
        std::fs::write(&key_path, "secret-key").expect("write key");
        let access = EngineAccess::read(key_path.to_str(), None).expect("read key");
        let _ = std::fs::remove_file(&key_path);
        let ok = fetch_http_plan(&base_url, "Qwen/Qwen3-8B", &access).await;
        assert!(matches!(
            ok,
            HttpPlanAttempt::Definitive(ModelPlanOutcome::Available {
                daemon_note: None,
                ..
            })
        ));

        let fallback = fetch_http_plan(&base_url, "Qwen/Qwen3-8B", &EngineAccess::default()).await;
        let HttpPlanAttempt::FallbackToCli { issue, answered } = fallback else {
            panic!("expected FallbackToCli, got {fallback:?}");
        };
        assert_eq!(issue, DaemonChannelIssue::UnsupportedRoute);
        assert!(answered);

        let both_failed = combine_channel_results(
            issue.clone(),
            answered,
            CliPlanAttempt::Failed(CliChannelIssue::Failed {
                detail: "Hub unreachable".into(),
            }),
        );
        assert_eq!(
            both_failed,
            ModelPlanOutcome::Unavailable {
                reason: PlanUnavailableReason::BothChannelsFailed {
                    daemon: DaemonChannelIssue::UnsupportedRoute,
                    cli: CliChannelIssue::Failed {
                        detail: "Hub unreachable".into(),
                    },
                },
            }
        );

        let cli_ok_after_http_error = combine_channel_results(
            DaemonChannelIssue::HttpError {
                status: 500,
                detail: Some("daemon error".into()),
            },
            true,
            CliPlanAttempt::Available(Box::new(parse_plan(ALL_GPU_JSON).expect("plan"))),
        );
        match cli_ok_after_http_error {
            ModelPlanOutcome::Available { daemon_note, .. } => {
                assert_eq!(
                    daemon_note,
                    Some(DaemonChannelIssue::HttpError {
                        status: 500,
                        detail: Some("daemon error".into()),
                    })
                );
            }
            other => panic!("expected Available with daemon_note, got {other:?}"),
        }

        let stopped_and_cli_failed = combine_channel_results(
            DaemonChannelIssue::NotRunning,
            false,
            CliPlanAttempt::Failed(CliChannelIssue::EngineNotInstalled),
        );
        assert_eq!(
            stopped_and_cli_failed,
            ModelPlanOutcome::Unavailable {
                reason: PlanUnavailableReason::BothChannelsFailed {
                    daemon: DaemonChannelIssue::NotRunning,
                    cli: CliChannelIssue::EngineNotInstalled,
                },
            }
        );

        server.await.expect("server");
    }

    #[tokio::test]
    async fn preview_model_plan_never_sends_bearer_token_to_non_loopback_host_when_stopped() {
        let dir = std::env::temp_dir().join(format!("nbx-studio-plan-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let key_path = dir.join("api.key");
        std::fs::write(&key_path, "super-secret-token").expect("write key");

        let settings = StudioSettings {
            serve_host: "192.0.2.10".into(),
            serve_port: 65500,
            api_key_file: key_path.to_string_lossy().into_owned(),
            ..StudioSettings::default()
        };

        let outcome = preview_model_plan(
            "Qwen/Qwen3-8B",
            true,
            Some(Path::new("/nonexistent/invalid-engine-bin")),
            &settings,
            &ServeManager::new(),
        )
        .await;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            outcome,
            ModelPlanOutcome::Unavailable {
                reason: PlanUnavailableReason::BothChannelsFailed {
                    daemon: DaemonChannelIssue::NonLoopbackSkipped,
                    cli: CliChannelIssue::EngineNotInstalled,
                },
            }
        );
    }

    #[test]
    fn cli_failure_surfaces_final_stderr_line_even_after_long_startup_warnings() {
        let warnings = "WARNING: slow startup probe\n".repeat(25);
        assert!(warnings.len() > 450);
        let stderr = format!("{warnings}RuntimeError: model manifest missing\n");
        let runner = FakeRunner::ok(1, "", &stderr);

        let outcome = run_cli_plan(
            &runner,
            Path::new("/usr/bin/neurobrix"),
            "Qwen/Qwen3-8B",
            None,
            None,
            &[],
            false,
        );
        assert_eq!(
            outcome,
            CliPlanAttempt::Failed(CliChannelIssue::Failed {
                detail: "RuntimeError: model manifest missing".into(),
            })
        );

        let long_usage = format!(
            "usage: neurobrix {}\nneurobrix: error: invalid choice: 'plan'\n",
            "cmd ".repeat(140)
        );
        assert!(long_usage.len() > 450);
        let older = FakeRunner::ok(2, "", &long_usage);
        assert_eq!(
            run_cli_plan(
                &older,
                Path::new("/usr/bin/neurobrix"),
                "Qwen/Qwen3-8B",
                None,
                None,
                &[],
                false,
            ),
            CliPlanAttempt::Failed(CliChannelIssue::PlanCommandUnsupported)
        );

        let huge_error = format!("{warnings}{}", "x".repeat(500));
        let huge_runner = FakeRunner::ok(1, "", &huge_error);
        match run_cli_plan(
            &huge_runner,
            Path::new("/usr/bin/neurobrix"),
            "Qwen/Qwen3-8B",
            None,
            None,
            &[],
            false,
        ) {
            CliPlanAttempt::Failed(CliChannelIssue::Failed { detail }) => {
                assert!(
                    detail.ends_with('…'),
                    "expected bounded excerpt, got: {detail}"
                );
                assert_eq!(detail.chars().count(), crate::engine::DIAGNOSTIC_LIMIT + 1);
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }
}

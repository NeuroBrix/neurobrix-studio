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

use super::discovery::EXECUTABLE_NAME;
use super::non_empty_excerpt;
use super::process::{
    locate_executable, ProcessFailure, ProcessOutcome, ProcessRunner, SystemProcessRunner,
};
use super::serve::{
    backend_cli_flag, build_gpu_visibility_env, validate_hardware_profile, ServeManager,
    ServeStatus,
};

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ModelPlanOutcome {
    Available { plan: Box<ModelPlanPreview> },
    Unavailable { reason: String },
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

pub fn validate_slug(slug: &str) -> Result<&str, String> {
    let trimmed = slug.trim();
    if trimmed.is_empty() {
        return Err("Model identifier must not be empty.".into());
    }
    if trimmed.starts_with('-') || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!("Rejected unsafe model identifier: '{trimmed}'."));
    }
    Ok(trimmed)
}

pub fn build_http_plan_url(base_url: &str, slug: &str) -> Result<reqwest::Url, String> {
    let slug = validate_slug(slug)?;
    let trimmed_base = base_url.trim().trim_end_matches('/');
    let mut url = reqwest::Url::parse(&format!("{trimmed_base}/plan"))
        .map_err(|e| format!("Invalid serving HTTP base URL '{base_url}': {e}"))?;
    url.query_pairs_mut().append_pair("target", slug);
    Ok(url)
}

pub fn plan_args(
    slug: &str,
    hardware_profile: Option<&str>,
    backend: Option<&str>,
    force_hub: bool,
) -> Result<Vec<String>, String> {
    let slug = validate_slug(slug)?;
    let mut args = vec!["plan".to_owned(), slug.to_owned(), "--json".to_owned()];
    if force_hub {
        args.push("--hub".to_owned());
    }
    if let Some(hw) = validate_hardware_profile(hardware_profile)? {
        args.push("--hardware".to_owned());
        args.push(hw);
    }
    if let Some(flag) = backend_cli_flag(backend)? {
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

fn unavailable(reason: impl Into<String>) -> ModelPlanOutcome {
    ModelPlanOutcome::Unavailable {
        reason: reason.into(),
    }
}

fn classify_cli_failure(outcome: &ProcessOutcome) -> ModelPlanOutcome {
    if let Some(excerpt) = non_empty_excerpt(&outcome.stderr) {
        if excerpt.contains("unrecognized arguments") || excerpt.contains("invalid choice") {
            return unavailable(
                "CLI `neurobrix plan` is not supported by this engine version; update the engine to preview placement.",
            );
        }
        let last_line = excerpt
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or(&excerpt)
            .trim();
        return unavailable(format!("CLI `neurobrix plan` failed: {last_line}"));
    }
    let code = outcome
        .exit_code
        .map_or_else(|| "signal".to_owned(), |c| c.to_string());
    unavailable(format!(
        "CLI `neurobrix plan` exited with {code} and produced no plan."
    ))
}

pub fn run_cli_plan(
    runner: &dyn ProcessRunner,
    engine: &Path,
    slug: &str,
    hardware_profile: Option<&str>,
    backend: Option<&str>,
    envs: &[(String, String)],
    force_hub: bool,
) -> ModelPlanOutcome {
    let args = match plan_args(slug, hardware_profile, backend, force_hub) {
        Ok(args) => args,
        Err(err) => return unavailable(err),
    };
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    match runner.run(engine, &arg_refs, envs, PLAN_TIMEOUT) {
        Ok(outcome) if outcome.exit_code == Some(0) => match parse_plan(&outcome.stdout) {
            Ok(plan) => ModelPlanOutcome::Available {
                plan: Box::new(plan),
            },
            Err(err) => unavailable(format!(
                "CLI `neurobrix plan` returned an unsupported plan payload ({err})."
            )),
        },
        Ok(outcome) => classify_cli_failure(&outcome),
        Err(ProcessFailure::Spawn(err)) => {
            unavailable(format!("CLI `neurobrix plan` could not start: {err}"))
        }
        Err(ProcessFailure::Timeout { .. }) => unavailable("CLI `neurobrix plan` timed out."),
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
    FallbackToCli { http_error: String },
}

fn read_api_key(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    std::fs::read_to_string(trimmed)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Query the running daemon's `GET /v1/plan?target=<slug>` endpoint.
///
/// Returns [`HttpPlanAttempt::Definitive`] when the HTTP server gave an
/// authoritative answer (valid plan, missing Hub `plan-inputs`, or Hub
/// unreachable), and [`HttpPlanAttempt::FallbackToCli`] with the named HTTP
/// reason so the caller can try `neurobrix plan` and report both channels by
/// name if both fail.
pub async fn fetch_http_plan(base_url: &str, slug: &str, api_key: Option<&str>) -> HttpPlanAttempt {
    let url = match build_http_plan_url(base_url, slug) {
        Ok(u) => u,
        Err(err) => return HttpPlanAttempt::Definitive(unavailable(err)),
    };
    let client = match reqwest::Client::builder()
        .timeout(HTTP_PLAN_TIMEOUT)
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            return HttpPlanAttempt::FallbackToCli {
                http_error: format!("Daemon `/v1/plan` client setup failed: {err}"),
            };
        }
    };
    let mut req = client.get(url);
    if let Some(key) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.bearer_auth(key);
    }
    let resp = match req.send().await {
        Ok(resp) => resp,
        Err(err) => {
            return HttpPlanAttempt::FallbackToCli {
                http_error: format!("Daemon `/v1/plan` could not be reached: {err}"),
            };
        }
    };
    let status = resp.status();
    let body = match resp.text().await {
        Ok(body) => body,
        Err(err) => {
            return HttpPlanAttempt::FallbackToCli {
                http_error: format!("Daemon `/v1/plan` returned an unreadable body: {err}"),
            };
        }
    };
    if status.is_success() {
        return match parse_plan(&body) {
            Ok(plan) => HttpPlanAttempt::Definitive(ModelPlanOutcome::Available {
                plan: Box::new(plan),
            }),
            Err(err) => HttpPlanAttempt::FallbackToCli {
                http_error: format!("Daemon `/v1/plan` returned an unsupported payload ({err})"),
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
            .filter(|s| !s.is_empty());
        if code == Some("unknown_route") {
            return HttpPlanAttempt::FallbackToCli {
                http_error: "Daemon `/v1/plan` is not supported by the running daemon".into(),
            };
        }
        if status == reqwest::StatusCode::NOT_FOUND
            || status == reqwest::StatusCode::BAD_GATEWAY
            || code == Some("hub_unavailable")
        {
            let detail = msg.unwrap_or("pre-download plan inputs are not available for this model");
            return HttpPlanAttempt::Definitive(unavailable(format!(
                "Daemon `/v1/plan` failed (HTTP {}): {detail}",
                status.as_u16()
            )));
        }
        if let Some(detail) = msg {
            return HttpPlanAttempt::FallbackToCli {
                http_error: format!(
                    "Daemon `/v1/plan` failed (HTTP {}): {detail}",
                    status.as_u16()
                ),
            };
        }
    }
    HttpPlanAttempt::FallbackToCli {
        http_error: format!("Daemon `/v1/plan` failed (HTTP {})", status.as_u16()),
    }
}

fn combine_channel_failures(
    http_error: Option<&str>,
    cli_outcome: ModelPlanOutcome,
) -> ModelPlanOutcome {
    match (http_error, cli_outcome) {
        (_, ok @ ModelPlanOutcome::Available { .. }) => ok,
        (Some(http_err), ModelPlanOutcome::Unavailable { reason: cli_err }) => {
            unavailable(format!("{http_err}; {cli_err}"))
        }
        (None, other) => other,
    }
}

/// Preview the engine's execution plan for `slug` without downloading weights.
///
/// Prefers the running serving HTTP API (`/v1/plan`) when available, otherwise
/// runs `neurobrix plan <slug> --json`. When both fail, reports both channels by
/// name and never refuses or blocks a download.
pub async fn preview_model_plan(
    slug: &str,
    force_hub: bool,
    configured_path: Option<&Path>,
    settings: &StudioSettings,
    serve_manager: &ServeManager,
) -> ModelPlanOutcome {
    if let Err(err) = validate_slug(slug) {
        return unavailable(err);
    }

    let api_key = read_api_key(&settings.api_key_file);
    let candidate_base_url = match serve_manager.status(settings.serve_port).await {
        ServeStatus::RunningOwned { base_url, .. }
        | ServeStatus::RunningExternal { base_url, .. } => Some(base_url),
        ServeStatus::Stopped { .. } | ServeStatus::Failed { .. } => api_key.as_ref().map(|_| {
            ServeManager::base_url_for_host(Some(&settings.serve_host), settings.serve_port)
        }),
    };

    let mut http_error: Option<String> = None;
    if let Some(base_url) = candidate_base_url {
        match fetch_http_plan(&base_url, slug, api_key.as_deref()).await {
            HttpPlanAttempt::Definitive(outcome) => return outcome,
            HttpPlanAttempt::FallbackToCli { http_error: err } => {
                http_error = Some(err);
            }
        }
    }

    let Some(engine) = locate_executable(EXECUTABLE_NAME, configured_path) else {
        return combine_channel_failures(
            http_error.as_deref(),
            unavailable(
                "CLI `neurobrix plan` cannot run because the NeuroBrix engine is not installed.",
            ),
        );
    };
    let envs = match build_gpu_visibility_env(
        Some(&settings.gpu_selection_mode),
        &settings.selected_gpu_indices,
        settings.disable_update_check,
    ) {
        Ok(envs) => envs,
        Err(err) => return combine_channel_failures(http_error.as_deref(), unavailable(err)),
    };
    let slug_owned = slug.to_owned();
    let hw_owned = settings.hardware_profile.clone();
    let backend_owned = settings.backend.clone();

    let cli_outcome = tokio::task::spawn_blocking(move || {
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
    .unwrap_or_else(|_| unavailable("CLI `neurobrix plan` did not complete."));

    combine_channel_failures(http_error.as_deref(), cli_outcome)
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
        let url = build_http_plan_url("http://127.0.0.1:8765/v1", "org/model+v1&test=1")
            .expect("valid url");
        assert_eq!(
            url.as_str(),
            "http://127.0.0.1:8765/v1/plan?target=org%2Fmodel%2Bv1%26test%3D1"
        );
        assert!(build_http_plan_url("http://127.0.0.1:8765/v1", "--bad").is_err());
        assert!(build_http_plan_url("http://127.0.0.1:8765/v1", "   ").is_err());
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
        assert!(matches!(ok_outcome, ModelPlanOutcome::Available { .. }));
        let calls = runner.recorded.lock().expect("lock");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program, PathBuf::from("/usr/bin/neurobrix"));
        assert_eq!(
            calls[0].args,
            vec![
                "plan",
                "ibm-granite/granite-3.1-1b-a400m-instruct",
                "--json"
            ]
        );

        let older_engine = FakeRunner::ok(2, "", "error: invalid choice: 'plan'");
        let unavailable = run_cli_plan(
            &older_engine,
            Path::new("/usr/bin/neurobrix"),
            "ibm-granite/granite-3.1-1b-a400m-instruct",
            None,
            None,
            &[],
            false,
        );
        match unavailable {
            ModelPlanOutcome::Unavailable { reason } => {
                assert!(!reason.to_lowercase().contains("will not run"));
                assert!(reason.contains("neurobrix plan"));
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }

        let timed_out = FakeRunner::fail(ProcessFailure::Timeout {
            stderr: String::new(),
        });
        assert!(matches!(
            run_cli_plan(
                &timed_out,
                Path::new("/usr/bin/neurobrix"),
                "ibm-granite/granite-3.1-1b-a400m-instruct",
                None,
                None,
                &[],
                false,
            ),
            ModelPlanOutcome::Unavailable { .. }
        ));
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
        let ok = fetch_http_plan(&base_url, "Qwen/Qwen3-8B", Some("secret-key")).await;
        assert!(matches!(
            ok,
            HttpPlanAttempt::Definitive(ModelPlanOutcome::Available { .. })
        ));

        let fallback = fetch_http_plan(&base_url, "Qwen/Qwen3-8B", None).await;
        let HttpPlanAttempt::FallbackToCli { http_error } = fallback else {
            panic!("expected FallbackToCli, got {fallback:?}");
        };
        assert!(http_error.contains("/v1/plan"), "{http_error}");

        let both_failed = combine_channel_failures(
            Some(&http_error),
            unavailable("CLI `neurobrix plan` failed: Hub unreachable"),
        );
        match both_failed {
            ModelPlanOutcome::Unavailable { reason } => {
                assert!(reason.contains("/v1/plan"), "{reason}");
                assert!(reason.contains("neurobrix plan"), "{reason}");
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }

        server.await.expect("server");
    }
}

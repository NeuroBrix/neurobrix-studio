pub mod archive_setting;
pub mod catalog;
pub mod cleanup;
pub mod client;
pub mod container_range;
pub mod daemon;
pub mod discovery;
pub mod endpoint;
pub mod inference;
pub mod info;
pub mod installer;
pub mod interpreters;
pub mod journal;
pub mod lifecycle;
pub mod managed_env;
pub mod nibux;
pub mod plan;
pub mod process;
pub mod serve;
pub mod terminal;
#[cfg(test)]
pub(crate) mod testing;
pub mod transport;
pub mod uv_provision;
pub mod version;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DetectedGpu {
    pub index: u32,
    pub name: String,
    #[serde(default)]
    pub memory_bytes: u64,
    #[serde(default)]
    pub brand: String,
    #[serde(default)]
    pub architecture: String,
    #[serde(default)]
    pub unified_memory: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct EngineBranches {
    #[serde(default)]
    pub torch: Option<String>,
    #[serde(default)]
    pub triton: Option<String>,
    #[serde(default)]
    pub validated_torch: Option<String>,
}

/// Read-only discovery result; every state is rendered explicitly, never a crash or silent fallback.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum EngineAvailability {
    Absent,
    /// Only what the discovery contract reported; nothing invented.
    Compatible {
        engine_version: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        protocol_version: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        capabilities: Option<Vec<String>>,
        #[serde(default)]
        hardware_profiles: Vec<String>,
        #[serde(default)]
        gpus: Vec<DetectedGpu>,
        #[serde(skip_serializing_if = "Option::is_none")]
        branches: Option<EngineBranches>,
    },
    Incompatible {
        engine_version: String,
        supported_range: String,
    },
    /// Engine present but cannot answer: non-zero exit, timeout, spawn failure, or no discovery support.
    Unavailable {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostics: Option<String>,
    },
    /// This build of Studio cannot run the local engine on this machine.
    Unsupported {
        reason: String,
    },
    /// Engine answered, but the payload failed validation.
    ContractFailure {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostics: Option<String>,
    },
}

/// Fixed probe, argument array only — never a shell string. Shipped
/// contract: `neurobrix info --json` (schema `neurobrix.info/2`). The
/// daemon work runs the SAME probe with the Studio-named instance in the
/// environment, to read the endpoint it must dial.
pub const DISCOVERY_ARGS: &[&str] = &["info", "--json"];
/// Bounded so a wedged engine cannot hang the await. Since 0.6.x the
/// probe imports no framework at all — it reads the engine's own
/// hardware detection and the package metadata, so it answers in the
/// time of the OS probes; the budget covers a cold interpreter start on
/// a slow machine.
pub const DISCOVERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Diagnostics excerpts are bounded: the last thing the engine said,
/// never an unbounded dump.
pub(crate) const DIAGNOSTIC_LIMIT: usize = 400;

/// Bound a diagnostic to `DIAGNOSTIC_LIMIT` characters, collapsing terminal `\r`
/// progress redraws first so carriage-return frames never crowd out the message.
pub(crate) fn excerpt(text: &str) -> String {
    let normalized = terminal::normalize_terminal_output(text);
    if normalized.chars().count() <= DIAGNOSTIC_LIMIT {
        return normalized;
    }
    let cut: String = normalized.chars().take(DIAGNOSTIC_LIMIT).collect();
    format!("{cut}…")
}

/// `None` when there is nothing worth excerpting.
pub(crate) fn non_empty_excerpt(text: &str) -> Option<String> {
    let normalized = terminal::normalize_terminal_output(text);
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(excerpt(trimmed))
    }
}

/// Real wiring for the Tauri command; tests call `discovery::discover` with fakes.
pub fn discover(configured_path: Option<std::path::PathBuf>) -> EngineAvailability {
    if installer::local_engine_unsupported() {
        return EngineAvailability::Unsupported {
            reason: installer::UNSUPPORTED_MESSAGE.into(),
        };
    }
    let locator = process::ConfiguredEngineLocator { configured_path };
    let runner = process::SystemProcessRunner;
    discovery::discover(&locator, &runner)
}

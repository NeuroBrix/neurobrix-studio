//! Settings > Storage: whether the engine keeps a model's `.nbx` archive after installing it.
//!
//! One responsibility: read and write the engine's persistent setting `keep_archive`
//! through `neurobrix config get|set keep_archive --json`, and read its one record here.
//! An engine without `config` is refused by name; its value is never guessed.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

use super::cleanup::refusal;
use super::process::{ProcessFailure, ProcessOutcome, ProcessRunner};

/// What an engine without the setting is told.
pub const ENGINE_TOO_OLD: &str =
    "This engine cannot keep or delete archives on its own; update the engine.";

const KEY: &str = "keep_archive";
const TIMEOUT: Duration = Duration::from_secs(30);

/// The engine's `keep_archive` record.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct KeepArchive {
    pub key: String,
    pub value: bool,
    pub default: bool,
}

/// `config get keep_archive --json`, or `config set keep_archive <value> --json`.
pub fn args(set: Option<bool>) -> Vec<&'static str> {
    match set {
        None => vec!["config", "get", KEY, "--json"],
        Some(true) => vec!["config", "set", KEY, "true", "--json"],
        Some(false) => vec!["config", "set", KEY, "false", "--json"],
    }
}

/// Read the engine's answer.
pub fn read(outcome: &ProcessOutcome) -> Result<KeepArchive, String> {
    if outcome.exit_code != Some(0) {
        return Err(refusal(outcome, ENGINE_TOO_OLD));
    }
    let record = serde_json::from_str::<KeepArchive>(outcome.stdout.trim())
        .map_err(|_| ENGINE_TOO_OLD.to_owned())?;
    if record.key != KEY {
        return Err(format!(
            "The engine answered for '{}' when Studio asked for '{KEY}'.",
            record.key
        ));
    }
    Ok(record)
}

/// Read (`set` = None) or write the setting with the engine program `engine`.
pub fn run(
    runner: &dyn ProcessRunner,
    engine: &Path,
    set: Option<bool>,
) -> Result<KeepArchive, String> {
    match runner.run(engine, &args(set), &[], TIMEOUT) {
        Ok(outcome) => read(&outcome),
        Err(ProcessFailure::Spawn(e)) => Err(format!("Studio could not start the engine: {e}")),
        Err(ProcessFailure::Timeout { .. }) => Err("The engine did not answer in time.".to_owned()),
    }
}

/// [`run`] with the engine Studio uses (`configured`, else the one on PATH).
pub fn run_with_engine(
    configured: Option<&Path>,
    set: Option<bool>,
) -> Result<KeepArchive, String> {
    let engine = super::process::locate_executable(super::discovery::EXECUTABLE_NAME, configured)
        .ok_or_else(|| "The NeuroBrix engine is not installed.".to_owned())?;
    run(&super::process::SystemProcessRunner, &engine, set)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(code: i32, stdout: &str, stderr: &str) -> ProcessOutcome {
        ProcessOutcome {
            exit_code: Some(code),
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    #[test]
    fn get_and_set_name_the_one_key_and_ask_for_json() {
        assert_eq!(args(None), ["config", "get", "keep_archive", "--json"]);
        assert_eq!(
            args(Some(true)),
            ["config", "set", "keep_archive", "true", "--json"]
        );
        assert_eq!(
            args(Some(false)),
            ["config", "set", "keep_archive", "false", "--json"]
        );
    }

    #[test]
    fn the_record_is_read_with_its_default() {
        let r = read(&outcome(
            0,
            r#"{"key":"keep_archive","value":true,"default":false}"#,
            "",
        ))
        .expect("read");
        assert!(r.value);
        assert!(!r.default);
    }

    /// The record as engine PR #77 writes it: its schema and version keys beside the contract's.
    #[test]
    fn the_engines_own_record_is_read_with_its_schema_and_version_keys() {
        let got = read(&outcome(
            0,
            r#"{"schema":"neurobrix.config/1","engine":"0.7.11","key":"keep_archive","value":false,"default":false}"#,
            "",
        ))
        .expect("read");
        assert!(!got.value);
        assert!(!got.default);
    }

    #[test]
    fn a_record_for_another_key_is_refused() {
        let err = read(&outcome(
            0,
            r#"{"key":"other","value":true,"default":false}"#,
            "",
        ))
        .expect_err("wrong key");
        assert!(err.contains("keep_archive"), "{err}");
    }

    #[test]
    fn the_engines_refusal_is_shown_as_it_says_it() {
        let err = read(&outcome(
            1,
            r#"{"error":"The settings file is read-only."}"#,
            "",
        ))
        .expect_err("refused");
        assert_eq!(err, "The settings file is read-only.");
    }

    #[test]
    fn an_engine_without_config_is_refused_by_name() {
        let err = read(&outcome(
            2,
            "",
            "neurobrix: error: argument command: invalid choice: 'config'",
        ))
        .expect_err("too old");
        assert_eq!(err, ENGINE_TOO_OLD);
        let err = read(&outcome(0, "keep_archive = true", "")).expect_err("not json");
        assert_eq!(err, ENGINE_TOO_OLD);
    }
}

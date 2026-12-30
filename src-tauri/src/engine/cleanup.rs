//! The engine's storage, as Settings > Storage shows and clears it.
//!
//! One responsibility: run `neurobrix clean --store|--cache --json` (a dry run to
//! read the sizes, `-y` to clear) and read its one JSON record. Every key of that
//! record is read here and nowhere else. An engine whose `clean` has no `--json`
//! is refused by name, never guessed at.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

use super::process::{ProcessFailure, ProcessOutcome, ProcessRunner};

/// What an engine too old to report its storage is told.
pub const ENGINE_TOO_OLD: &str = "This engine cannot report its storage; update the engine.";

/// Clearing a large cache removes many files: generous, but bounded.
const CLEAN_TIMEOUT: Duration = Duration::from_secs(600);

/// Which part of the engine's storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Part {
    /// The downloaded `.nbx` archives, unfinished and broken downloads included.
    Store,
    /// The installed (extracted) models.
    Cache,
}

/// The store as the engine reports it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct StoreReport {
    pub dir: String,
    pub archives: u64,
    pub partials: u64,
    pub unverified: u64,
    pub bytes: u64,
}

/// The cache as the engine reports it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct CacheReport {
    pub dir: String,
    pub models: u64,
    /// Folders in the cache that are not an installed model (an interrupted install).
    pub leftovers: u64,
    pub bytes: u64,
}

/// Something `clean` left in place on purpose, and why (a download still running, a model in use).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Kept {
    pub path: String,
    pub why: String,
}

/// Something `clean` tried to remove and could not, with the system's error.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct NotRemoved {
    pub path: String,
    pub error: String,
}

/// One `neurobrix clean --json` record.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct CleanReport {
    pub dry_run: bool,
    pub store: Option<StoreReport>,
    pub cache: Option<CacheReport>,
    pub freed_bytes: u64,
    pub kept: Vec<Kept>,
    pub failed: Vec<NotRemoved>,
    /// Set when anything failed; the counts above still state what was done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The engine's arguments: a dry run reads, `-y` clears.
pub fn args(part: Part, dry_run: bool) -> Vec<&'static str> {
    let which = match part {
        Part::Store => "--store",
        Part::Cache => "--cache",
    };
    let mode = if dry_run { "--dry-run" } else { "-y" };
    vec!["clean", which, mode, "--json"]
}

#[derive(Deserialize)]
struct Refusal {
    error: String,
}

/// Read the engine's answer. A non-zero exit that still carries the whole record is a clear that
/// failed on some items: it is returned, with its `error`, so what was done is shown. Any other
/// non-zero exit is a refusal (nothing was deleted).
pub fn read(outcome: &ProcessOutcome) -> Result<CleanReport, String> {
    let stdout = outcome.stdout.trim();
    if outcome.exit_code == Some(0) {
        return serde_json::from_str::<CleanReport>(stdout).map_err(|_| ENGINE_TOO_OLD.to_owned());
    }
    match serde_json::from_str::<CleanReport>(stdout) {
        Ok(partial) if partial.error.is_some() => Ok(partial),
        _ => Err(refusal(outcome, ENGINE_TOO_OLD)),
    }
}

/// What a non-zero engine exit says: its JSON `error`, else the end of its stderr.
/// An engine that did not understand the request (unknown flags or command) gets `too_old`.
pub(crate) fn refusal(outcome: &ProcessOutcome, too_old: &str) -> String {
    if let Ok(refusal) = serde_json::from_str::<Refusal>(outcome.stdout.trim()) {
        return refusal.error;
    }
    let stderr = outcome.stderr.trim();
    if stderr.is_empty()
        || stderr.contains("unrecognized arguments")
        || stderr.contains("invalid choice")
    {
        return too_old.to_owned();
    }
    let tail: Vec<&str> = stderr.lines().rev().take(5).collect();
    tail.into_iter().rev().collect::<Vec<_>>().join("\n")
}

/// The engine's words when it refuses a clean because work is in flight (a serve daemon answers, an
/// import holds a lock). It says them on a dry run too, where nothing was asked to be deleted.
const CLEAN_REFUSED: &str = "clean refused";

/// Read a dry run's answer. A refusal because work is in flight is not an error on a reading: the
/// person asked for nothing to be deleted, so the reading is empty and inactive, and Settings states
/// the blocking reason it knows (serving, downloading) beside the Clear button.
pub fn read_preview(outcome: &ProcessOutcome) -> Result<CleanReport, String> {
    match read(outcome) {
        Err(reason) if reason.contains(CLEAN_REFUSED) => Ok(CleanReport {
            dry_run: true,
            store: None,
            cache: None,
            freed_bytes: 0,
            kept: Vec::new(),
            failed: Vec::new(),
            error: None,
        }),
        other => other,
    }
}

/// Run `neurobrix clean` for `part` with the engine program `engine`.
pub fn run(
    runner: &dyn ProcessRunner,
    engine: &Path,
    part: Part,
    dry_run: bool,
) -> Result<CleanReport, String> {
    let args = args(part, dry_run);
    match runner.run(engine, &args, &[], CLEAN_TIMEOUT) {
        Ok(outcome) if dry_run => read_preview(&outcome),
        Ok(outcome) => read(&outcome),
        Err(ProcessFailure::Spawn(e)) => Err(format!("Studio could not start the engine: {e}")),
        Err(ProcessFailure::Timeout { .. }) => {
            Err("The engine did not finish clearing in time.".to_owned())
        }
    }
}

/// [`run`] with the engine Studio uses (`configured`, else the one on PATH), off the async runtime.
pub fn run_with_engine(
    configured: Option<&Path>,
    part: Part,
    dry_run: bool,
) -> Result<CleanReport, String> {
    let engine = super::process::locate_executable(super::discovery::EXECUTABLE_NAME, configured)
        .ok_or_else(|| "The NeuroBrix engine is not installed.".to_owned())?;
    run(&super::process::SystemProcessRunner, &engine, part, dry_run)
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
    fn a_dry_run_reads_and_a_clear_asks_no_question() {
        assert_eq!(
            args(Part::Store, true),
            ["clean", "--store", "--dry-run", "--json"]
        );
        assert_eq!(
            args(Part::Cache, false),
            ["clean", "--cache", "-y", "--json"]
        );
    }

    #[test]
    fn the_store_record_is_read_with_its_unfinished_and_broken_downloads() {
        let json = r#"{"dry_run": true, "store": {"dir": "/h/.neurobrix/store", "archives": 2, "partials": 1, "unverified": 1, "bytes": 31000000000}, "cache": null, "freed_bytes": 0, "kept": [], "failed": []}"#;
        let report = read(&outcome(0, json, "Store: 4 file(s)")).expect("read");
        assert!(report.dry_run);
        assert_eq!(
            report.store,
            Some(StoreReport {
                dir: "/h/.neurobrix/store".into(),
                archives: 2,
                partials: 1,
                unverified: 1,
                bytes: 31_000_000_000,
            })
        );
        assert_eq!(report.cache, None);
    }

    #[test]
    fn a_clear_reports_what_it_freed() {
        let json = r#"{"dry_run": false, "store": null, "cache": {"dir": "/h/.neurobrix/cache", "models": 3, "leftovers": 0, "bytes": 9000}, "freed_bytes": 9000, "kept": [], "failed": []}"#;
        let report = read(&outcome(0, json, "")).expect("read");
        assert_eq!(report.freed_bytes, 9000);
        assert_eq!(report.cache.map(|c| c.models), Some(3));
    }

    /// The records as the engine writes them (neurobrix.clean/1): its schema and version keys
    /// beside the contract's, on a reading and on a refusal.
    #[test]
    fn the_engines_own_records_are_read_with_their_schema_and_version_keys() {
        let json = r#"{"schema": "neurobrix.clean/1", "engine": "0.7.11", "dry_run": true, "store": {"dir": "/h/.neurobrix/store", "archives": 1, "partials": 1, "unverified": 0, "bytes": 913309696}, "cache": null, "freed_bytes": 0, "kept": [], "failed": []}"#;
        let report = read(&outcome(0, json, "")).expect("read");
        assert_eq!(
            report.store.map(|s| (s.archives, s.partials, s.bytes)),
            Some((1, 1, 913309696))
        );
        let refused = r#"{"schema": "neurobrix.clean/1", "engine": "0.7.11", "error": "An import is downloading into the store: wait for it or stop it."}"#;
        let err = read(&outcome(1, refused, "")).expect_err("refused");
        assert_eq!(
            err,
            "An import is downloading into the store: wait for it or stop it."
        );
    }

    /// A clear that removed some things and failed on others exits 1 with the whole record:
    /// what it freed, what it kept and why, what it could not remove. All of it is shown.
    #[test]
    fn a_clear_that_failed_on_some_items_still_reports_what_it_did_kept_and_failed() {
        let json = r#"{"schema": "neurobrix.clean/1", "engine": "0.7.11", "dry_run": false, "store": {"dir": "/h/.neurobrix/store", "archives": 1, "partials": 0, "unverified": 0, "bytes": 5000}, "cache": null, "freed_bytes": 5000, "kept": [{"path": "/h/.neurobrix/store/b.nbx.part", "why": "an import is downloading it"}], "failed": [{"path": "/h/.neurobrix/store/c.nbx", "error": "Permission denied"}], "error": "clean could not remove 1 item(s): /h/.neurobrix/store/c.nbx: Permission denied"}"#;
        let report = read(&outcome(1, json, "")).expect("a partial clear is a report");
        assert_eq!(report.freed_bytes, 5000);
        assert_eq!(
            report.kept,
            vec![Kept {
                path: "/h/.neurobrix/store/b.nbx.part".into(),
                why: "an import is downloading it".into()
            }]
        );
        assert_eq!(
            report.failed,
            vec![NotRemoved {
                path: "/h/.neurobrix/store/c.nbx".into(),
                error: "Permission denied".into()
            }]
        );
        assert!(report
            .error
            .is_some_and(|e| e.contains("could not remove 1 item")));
    }

    #[test]
    fn the_engines_refusal_is_shown_as_it_says_it() {
        let err = read(&outcome(
            1,
            r#"{"error": "A model is loading from the cache."}"#,
            "",
        ))
        .expect_err("refused");
        assert_eq!(err, "A model is loading from the cache.");
    }

    /// The engine refuses even a dry run while its serve daemon answers: opening Settings must not
    /// show that as an error, and a real clear must still show it.
    #[test]
    fn a_reading_refused_because_work_is_in_flight_is_empty_and_a_clear_stays_refused() {
        let refused = outcome(
            1,
            r#"{"error": "ERROR: clean refused, nothing was deleted:    neurobrix serve is running (port 8765)"}"#,
            "",
        );
        let reading = read_preview(&refused).expect("an empty reading");
        assert!(reading.dry_run);
        assert_eq!(reading.store, None);
        assert_eq!(reading.cache, None);
        assert_eq!(reading.freed_bytes, 0);
        assert!(reading.kept.is_empty() && reading.failed.is_empty());
        assert_eq!(reading.error, None);

        let err = read(&refused).expect_err("a clear is refused");
        assert!(err.contains("neurobrix serve is running"), "{err}");

        // any other refusal of a reading is still shown
        let other = outcome(1, r#"{"error": "A model is loading from the cache."}"#, "");
        assert_eq!(
            read_preview(&other).expect_err("refused"),
            "A model is loading from the cache."
        );
        // and a reading the engine gave is passed through
        let ok = outcome(
            0,
            r#"{"dry_run": true, "store": null, "cache": null, "freed_bytes": 0, "kept": [], "failed": []}"#,
            "",
        );
        assert!(read_preview(&ok).expect("read").dry_run);
    }

    /// Answers every command with one fixed outcome.
    struct Answers(ProcessOutcome);

    impl ProcessRunner for Answers {
        fn run(
            &self,
            _program: &Path,
            _args: &[&str],
            _env: &[(String, String)],
            _timeout: std::time::Duration,
        ) -> Result<ProcessOutcome, ProcessFailure> {
            Ok(self.0.clone())
        }
    }

    /// Through `run`: only the reading turns "clean refused" into an empty
    /// report; the real clear the person asked for stays an error.
    #[test]
    fn through_run_a_refused_clear_is_an_error_and_a_refused_reading_is_empty() {
        let refused = Answers(outcome(
            1,
            r#"{"error": "ERROR: clean refused, nothing was deleted:    neurobrix serve is running (port 8765)"}"#,
            "",
        ));
        let engine = Path::new("neurobrix");
        let err = run(&refused, engine, Part::Cache, false).expect_err("a clear is refused");
        assert!(err.contains("neurobrix serve is running"), "{err}");
        let reading = run(&refused, engine, Part::Cache, true).expect("an empty reading");
        assert!(reading.dry_run && reading.error.is_none());
    }

    #[test]
    fn a_refusal_in_another_shape_shows_the_end_of_what_the_engine_said() {
        let err = read(&outcome(
            1,
            "",
            "Checking the store\nERROR: the store is held by another import.",
        ))
        .expect_err("refused");
        assert!(
            err.ends_with("ERROR: the store is held by another import."),
            "{err}"
        );
    }

    #[test]
    fn an_engine_whose_clean_has_no_json_is_refused_by_name() {
        // today's engine: argparse refuses the unknown flags
        let err = read(&outcome(
            2,
            "",
            "neurobrix: error: unrecognized arguments: --dry-run --json",
        ))
        .expect_err("too old");
        assert_eq!(err, ENGINE_TOO_OLD);
        // an engine that ignored --json and printed human lines with exit 0
        let err = read(&outcome(0, "  Store: 1 file(s), 2 GB", "")).expect_err("not json");
        assert_eq!(err, ENGINE_TOO_OLD);
    }

    #[test]
    fn clean_report_omits_null_error_and_serializes_present_error() {
        let without_error = CleanReport {
            dry_run: true,
            store: None,
            cache: None,
            freed_bytes: 0,
            kept: vec![],
            failed: vec![],
            error: None,
        };
        let value = serde_json::to_value(&without_error).expect("serialize CleanReport");
        let obj = value.as_object().expect("CleanReport JSON object");
        assert!(
            !obj.contains_key("error"),
            "None error must be omitted instead of serialized as null: {value}"
        );

        let with_error = CleanReport {
            error: Some("Permission denied".into()),
            ..without_error
        };
        let value_err =
            serde_json::to_value(&with_error).expect("serialize CleanReport with error");
        assert_eq!(
            value_err.get("error").and_then(|v| v.as_str()),
            Some("Permission denied")
        );
    }
}

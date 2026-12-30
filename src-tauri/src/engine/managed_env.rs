//! Studio's engine environment: built from the newest Python the engine can
//! run on, installed by Studio through uv when the machine has none.
//!
//! Contract
//! - Input: the environment folder, the interpreters [`interpreters::discover`]
//!   found, and the tools (process runner, machine view, uv provisioning).
//! - Each interpreter, newest first, is tried as a whole: create the
//!   environment, install the engine (pip enforces its `requires-python`),
//!   ask the engine's own plan (`neurobrix setup --plan-only --json`), run the
//!   engine's setup. The first that passes every step is kept. Once an engine
//!   has installed, its `requires-python` is read from its metadata and
//!   interpreters outside it are refused without a new environment.
//! - The plan's refusal says what it is about (`refusal_scope`): `"python"`
//!   (this Python; `covered_python` lists the `major.minor` versions that would
//!   do) moves on to the next interpreter, skipping the uncovered ones without
//!   building anything; `"machine"`, or no scope, STOPS at once with the
//!   engine's own reason and remedy: no other Python can change the machine.
//!   A failed setup is about THIS Python (a wheel its version has not, a
//!   download for it): the next interpreter is tried; when none passes, the
//!   notice gives each one's reason and the last setup's whole log.
//! - When no installed interpreter passes and every refusal was about the
//!   Python: the CPython versions uv can install, newest first, only those the
//!   engine covers (or not yet refused, when it named no list), each installed
//!   into Studio's data folder and tried the same way.
//! - Output: [`Executed`] with the engine path and `setup_completed`; its
//!   message says which Python is used, whether Studio installed it, and which
//!   were not used; on failure, every interpreter found and why it was refused.
//! - Studio writes no Python version anywhere: the engine decides.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::installer::{
    fail, fail_with_log, managed_engine_executable, managed_python, run_setup, run_step, Executed,
    InstallOutcome, Step, PIP_UPGRADE_ARGS,
};
use super::interpreters::{self, Interpreter, Machine, Platform, Source};
use super::process::ProcessRunner;
use super::version::{try_in_range, EngineVersion};
use super::{excerpt, uv_provision};

const PROBE_TIMEOUT: Duration = Duration::from_secs(60);
const REQUIRES_PYTHON_PROBE: &str =
    "import importlib.metadata as m; print(m.metadata('neurobrix').get('Requires-Python') or '')";

/// What building the environment needs from the outside.
pub struct Tools<'a> {
    pub platform: Platform,
    pub machine: &'a dyn Machine,
    pub runner: &'a dyn ProcessRunner,
    pub find_tool: &'a dyn Fn(&str) -> Option<PathBuf>,
    /// Studio's own HTTP client (fetching uv needs no program of the machine).
    pub download: &'a dyn uv_provision::Download,
    pub data_dir: &'a Path,
    pub on_step: &'a dyn Fn(Step),
    /// One line per step of every try (and the end), for Studio's first-run journal.
    pub journal: &'a dyn Fn(&str),
    /// The compute branch the engine's setup installs (`--branch`), when one was chosen.
    pub branch: Option<super::installer::EngineBranch>,
}

/// One interpreter that was not used, and why.
struct Refusal {
    label: String,
    reason: String,
}

/// Where a try stopped.
enum Stop {
    /// This interpreter could not be used (environment, install): try the next.
    Before(String),
    /// The engine's plan refused this Python (`refusal_scope: "python"`), with
    /// the versions it covers when it named them.
    Python {
        reason: String,
        covered: Option<Vec<(u32, u32)>>,
    },
    /// The engine's plan refused the MACHINE (scope `"machine"` or none): no
    /// other Python can help.
    Machine { reason: String },
    /// The engine's setup failed with this Python: the next one is tried.
    Setup {
        reason: String,
        /// the failed setup's whole output, for the notice's expandable log
        full_log: Option<String>,
    },
}

/// What one try leads to.
enum Next {
    Used(Executed),
    TryAnother,
    Halt(Executed),
}

/// What the tries so far tell about the next interpreter.
#[derive(Default)]
struct Known {
    requires: Option<String>,
    covered: Option<Vec<(u32, u32)>>,
    /// Exact releases the engine's plan refused (`3.11.0rc1`): never a whole minor,
    /// so the released patch of a refused pre-release is still tried.
    refused_releases: Vec<String>,
    /// The last failed setup's whole output, shown when no Python passes.
    setup_log: Option<String>,
}

impl Known {
    /// Why `version` need not be tried, when the engine already said so.
    fn skip(&self, version: (u32, u32, u32), release: &str) -> Option<String> {
        let text = format!("{}.{}.{}", version.0, version.1, version.2);
        if outside_requires(&text, self.requires.as_deref()) {
            return Some(format!(
                "the engine needs Python {} (its requires-python)",
                self.requires.as_deref().unwrap_or_default()
            ));
        }
        if let Some(covered) = &self.covered {
            if !covered.contains(&(version.0, version.1)) {
                return Some(format!(
                    "the engine's setup plan covers Python {} only",
                    covered_text(covered)
                ));
            }
        }
        self.refused_releases
            .iter()
            .any(|r| r == release)
            .then(|| format!("the engine's setup plan refused Python {release}"))
    }
}

fn covered_text(covered: &[(u32, u32)]) -> String {
    if covered.is_empty() {
        return "(none)".into();
    }
    covered
        .iter()
        .map(|(a, b)| format!("{a}.{b}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Build the environment (see the module contract); the journal gets every
/// step and ends with the outcome.
pub fn build(env_dir: &Path, tools: &Tools) -> Executed {
    let started = Instant::now();
    let executed = build_tries(env_dir, tools);
    let outcome = if executed.outcome.success {
        "ok"
    } else {
        "failed"
    };
    journal(
        tools,
        "end",
        &format!("outcome={outcome}"),
        started.elapsed(),
        Some(&executed.outcome.message),
    );
    executed
}

/// One journal line: who, what, how it ended, how long it took, and why.
fn journal(tools: &Tools, who: &str, what: &str, took: Duration, reason: Option<&str>) {
    let reason = reason
        .map(|r| r.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|r| !r.is_empty())
        .map(|r| format!(" reason={}", r.chars().take(400).collect::<String>()))
        .unwrap_or_default();
    (tools.journal)(&format!("{who} {what} took={}s{reason}", took.as_secs()));
}

fn build_tries(env_dir: &Path, tools: &Tools) -> Executed {
    let found = interpreters::discover(tools.platform, tools.machine, tools.runner, env_dir);
    let mut refusals: Vec<Refusal> = found
        .unusable
        .iter()
        .map(|(path, reason)| Refusal {
            label: path.display().to_string(),
            reason: reason.clone(),
        })
        .collect();
    let mut known = Known::default();

    for interpreter in &found.usable {
        match attempt(env_dir, interpreter, tools, &mut known, &mut refusals) {
            Next::Used(executed) => return finish(executed, interpreter, &refusals),
            Next::Halt(executed) => return executed,
            Next::TryAnother => {}
        }
    }

    (tools.on_step)(Step::Python);
    let at = Instant::now();
    let uv = match uv_provision::locate_or_fetch(
        tools.platform,
        tools.machine,
        tools.download,
        tools.find_tool,
        tools.data_dir,
    ) {
        Ok(uv) => {
            journal(tools, "uv", "step=locate outcome=ok", at.elapsed(), None);
            uv
        }
        Err(reason) => {
            journal(
                tools,
                "uv",
                "step=locate outcome=failed",
                at.elapsed(),
                Some(&reason),
            );
            refusals.push(Refusal {
                label: "uv (to install a Python)".into(),
                reason,
            });
            return none_fits(&found.usable, &refusals, known.setup_log.clone());
        }
    };
    let at = Instant::now();
    let versions = match uv_provision::downloadable_versions(tools.runner, &uv, tools.data_dir) {
        Ok(versions) => {
            journal(
                tools,
                "uv",
                "step=list outcome=ok",
                at.elapsed(),
                Some(&versions.join(" ")),
            );
            versions
        }
        Err(reason) => {
            journal(
                tools,
                "uv",
                "step=list outcome=failed",
                at.elapsed(),
                Some(&reason),
            );
            refusals.push(Refusal {
                label: "uv (to install a Python)".into(),
                reason,
            });
            return none_fits(&found.usable, &refusals, known.setup_log.clone());
        }
    };
    for version in versions {
        let Some(parts) = interpreters::parse_version(&version) else {
            continue;
        };
        if interpreters::is_pre_release(&version) {
            continue;
        }
        if known.skip(parts, &version).is_some() {
            continue;
        }
        let at = Instant::now();
        let who = format!("Python {version} (uv)");
        let path = match uv_provision::install(tools.runner, &uv, tools.data_dir, &version) {
            Ok(path) => {
                journal(tools, &who, "step=install outcome=ok", at.elapsed(), None);
                path
            }
            Err(reason) => {
                journal(
                    tools,
                    &who,
                    "step=install outcome=failed",
                    at.elapsed(),
                    Some(&reason),
                );
                refusals.push(Refusal {
                    label: format!("Python {version} (uv)"),
                    reason,
                });
                continue;
            }
        };
        let interpreter = Interpreter {
            path,
            version: parts,
            release: version.clone(),
            source: Source::Provisioned,
        };
        match attempt(env_dir, &interpreter, tools, &mut known, &mut refusals) {
            Next::Used(executed) => return finish(executed, &interpreter, &refusals),
            Next::Halt(executed) => return executed,
            Next::TryAnother => {}
        }
    }
    none_fits(&found.usable, &refusals, known.setup_log.clone())
}

/// Try one interpreter (skipped at once when the engine already ruled its
/// version out); record why it was not used.
fn attempt(
    env_dir: &Path,
    interpreter: &Interpreter,
    tools: &Tools,
    known: &mut Known,
    refusals: &mut Vec<Refusal>,
) -> Next {
    let refuse = |refusals: &mut Vec<Refusal>, reason: String| {
        refusals.push(Refusal {
            label: label(interpreter),
            reason,
        })
    };
    if let Some(reason) = known.skip(interpreter.version, &interpreter.release) {
        journal(
            tools,
            &label(interpreter),
            "step=skip outcome=refused",
            Duration::ZERO,
            Some(&reason),
        );
        refuse(refusals, reason);
        return Next::TryAnother;
    }
    match try_interpreter(env_dir, interpreter, tools, &mut known.requires) {
        Ok(executed) => Next::Used(executed),
        Err(Stop::Before(reason)) => {
            refuse(refusals, reason);
            Next::TryAnother
        }
        Err(Stop::Python { reason, covered }) => {
            known.refused_releases.push(interpreter.release.clone());
            if covered.is_some() {
                known.covered = covered;
            }
            refuse(refusals, reason);
            Next::TryAnother
        }
        Err(Stop::Setup { reason, full_log }) => {
            // A failed setup belongs to this interpreter, not to its release: a
            // healthy Studio-managed interpreter of the same version is still tried.
            known.setup_log = full_log;
            refuse(refusals, reason);
            Next::TryAnother
        }
        Err(Stop::Machine { reason }) => {
            refuse(refusals, reason.clone());
            Next::Halt(machine_refused(&reason, refusals))
        }
    }
}

fn try_interpreter(
    env_dir: &Path,
    interpreter: &Interpreter,
    tools: &Tools,
    requires: &mut Option<String>,
) -> Result<Executed, Stop> {
    let runner = tools.runner;
    let who = label(interpreter);
    let step = |what: &str, ok: bool, at: Instant, reason: Option<&str>| {
        let outcome = if ok { "ok" } else { "failed" };
        journal(
            tools,
            &who,
            &format!("step={what} outcome={outcome}"),
            at.elapsed(),
            reason,
        );
    };
    let env_arg = env_dir.to_string_lossy().into_owned();
    let at = Instant::now();
    let created = run_step(
        runner,
        &interpreter.path,
        &["-m", "venv", "--clear", &env_arg],
        "",
        "Could not create the engine environment with it.",
    );
    step(
        "environment",
        created.success,
        at,
        (!created.success)
            .then(|| outcome_text(&created))
            .as_deref(),
    );
    if !created.success {
        return Err(Stop::Before(outcome_text(&created)));
    }
    let python = managed_python(tools.platform, env_dir);
    let at = Instant::now();
    let installed = run_step(
        runner,
        &python,
        PIP_UPGRADE_ARGS,
        "NeuroBrix engine installed (latest version).",
        "pip could not install the engine with it.",
    );
    step(
        "engine",
        installed.success,
        at,
        (!installed.success)
            .then(|| outcome_text(&installed))
            .as_deref(),
    );
    if !installed.success {
        return Err(Stop::Before(outcome_text(&installed)));
    }
    let executable = managed_engine_executable(tools.platform, env_dir);
    if !tools.machine.is_file(&executable) {
        // pip succeeded but put the engine elsewhere (PIP_TARGET, PIP_PREFIX,
        // PIP_USER or a pip.conf that redirects installs).
        return Err(Stop::Before(
            "pip reported success, but the engine program is not in Studio's engine environment. \
             A pip setting (PIP_TARGET, PIP_PREFIX, PIP_USER or pip.conf) redirected the install."
                .into(),
        ));
    }
    if requires.is_none() {
        *requires = read_requires_python(runner, &python);
    }
    let at = Instant::now();
    let refused = plan_refusal(runner, &executable);
    match &refused {
        None => step("plan", true, at, None),
        Some(r) => journal(
            tools,
            &who,
            "step=plan outcome=refused",
            at.elapsed(),
            Some(&r.text),
        ),
    }
    if let Some(refusal) = refused {
        let reason = format!("the engine's setup plan refuses it: {}", refusal.text);
        return Err(match refusal.scope {
            Scope::Python { covered } => Stop::Python { reason, covered },
            Scope::Machine => Stop::Machine { reason },
        });
    }
    (tools.on_step)(Step::Setup);
    let at = Instant::now();
    let setup = run_setup(runner, &executable, tools.branch);
    step(
        "setup",
        setup.success,
        at,
        (!setup.success).then(|| outcome_text(&setup)).as_deref(),
    );
    if !setup.success {
        return Err(Stop::Setup {
            reason: outcome_text(&setup),
            full_log: setup.full_log.clone(),
        });
    }
    Ok(Executed {
        outcome: InstallOutcome {
            success: true,
            message: format!("{} {}", installed.message, setup.message),
            diagnostics: None,
            full_log: None,
        },
        new_engine_path: Some(executable),
        setup_completed: true,
        skipped: false,
    })
}

/// True when `version` is known to be outside the engine's `requires-python`.
fn outside_requires(version: &str, requires: Option<&str>) -> bool {
    let (Some(spec), Ok(version)) = (requires, version.parse::<EngineVersion>()) else {
        return false;
    };
    try_in_range(&version, spec) == Some(false)
}

fn read_requires_python(runner: &dyn ProcessRunner, python: &Path) -> Option<String> {
    let out = runner
        .run(python, &["-c", REQUIRES_PYTHON_PROBE], &[], PROBE_TIMEOUT)
        .ok()?;
    let spec = out.stdout.trim();
    (out.exit_code == Some(0) && !spec.is_empty()).then(|| spec.to_string())
}

/// What an engine plan's refusal is about (`refusal_scope`).
#[derive(Debug, PartialEq)]
enum Scope {
    /// This Python; `covered_python` (`["3.12", "3.13"]`) when the plan names it.
    Python { covered: Option<Vec<(u32, u32)>> },
    /// The machine: `"machine"`, or no scope at all (an engine that does not
    /// say is never taken to mean "another Python would do").
    Machine,
}

#[derive(Debug, PartialEq)]
struct PlanRefusal {
    text: String,
    scope: Scope,
}

/// The engine plan's `refusal_reason` (with its `remedy`) and its scope, when
/// it refuses. A plan that cannot be read refuses nothing: the setup then
/// speaks for itself.
fn plan_refusal(runner: &dyn ProcessRunner, engine: &Path) -> Option<PlanRefusal> {
    let out = runner
        .run(
            engine,
            &["setup", "--plan-only", "--json"],
            &[],
            PROBE_TIMEOUT,
        )
        .ok()?;
    parse_plan_refusal(out.stdout.trim())
}

fn parse_plan_refusal(json: &str) -> Option<PlanRefusal> {
    let plan: serde_json::Value = serde_json::from_str(json).ok()?;
    let reason = plan.get("refusal_reason")?.as_str()?.trim();
    if reason.is_empty() {
        return None;
    }
    let remedy = plan
        .get("remedy")
        .and_then(|r| r.as_str())
        .map(str::trim)
        .filter(|r| !r.is_empty());
    let text = match remedy {
        Some(remedy) => format!("{reason} ({remedy})"),
        None => reason.to_string(),
    };
    let scope = match plan.get("refusal_scope").and_then(|s| s.as_str()) {
        Some("python") => Scope::Python {
            covered: plan
                .get("covered_python")
                .and_then(|c| c.as_array())
                .map(|list| {
                    list.iter()
                        .filter_map(|v| v.as_str())
                        .filter_map(parse_minor)
                        .collect()
                }),
        },
        _ => Scope::Machine,
    };
    Some(PlanRefusal { text, scope })
}

/// `"3.13"` -> (3, 13).
fn parse_minor(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.trim().split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

fn label(interpreter: &Interpreter) -> String {
    format!(
        "Python {} ({})",
        interpreter.version_text(),
        interpreter.path.display()
    )
}

/// A refusal in one line: the outcome's message and the last lines of its log
/// (where a tool says why it stopped).
fn outcome_text(outcome: &InstallOutcome) -> String {
    let Some(log) = &outcome.diagnostics else {
        return outcome.message.clone();
    };
    let lines: Vec<&str> = log
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let last = lines[lines.len().saturating_sub(2)..].join(" | ");
    format!("{} {}", outcome.message, excerpt(&last))
}

fn refusal_lines(refusals: &[Refusal]) -> String {
    refusals
        .iter()
        .map(|r| format!("- {}: {}", r.label, r.reason))
        .collect::<Vec<_>>()
        .join("\n")
}

fn finish(mut executed: Executed, used: &Interpreter, refusals: &[Refusal]) -> Executed {
    let mut message = format!("{} It runs on {}.", executed.outcome.message, label(used));
    if used.source == Source::Provisioned {
        message.push_str(" Studio installed this Python itself (with uv), because no Python on this machine could run the engine.");
    }
    if !refusals.is_empty() {
        let names: Vec<&str> = refusals.iter().map(|r| r.label.as_str()).collect();
        message.push_str(&format!(" Not used: {}.", names.join("; ")));
        executed.outcome.diagnostics = Some(refusal_lines(refusals));
    }
    executed.outcome.message = message;
    executed
}

/// The engine refused the machine itself: Studio stops and shows the
/// engine's own words; trying other Pythons would change nothing.
fn machine_refused(reason: &str, refusals: &[Refusal]) -> Executed {
    Executed {
        outcome: fail(
            &format!("The NeuroBrix engine cannot run on this machine as it is: {reason}"),
            Some(refusal_lines(refusals)).filter(|l| !l.is_empty()),
        ),
        new_engine_path: None,
        setup_completed: false,
        skipped: false,
    }
}

/// No interpreter passed: each one's reason, and the last failed setup's whole log when one ran.
fn none_fits(usable: &[Interpreter], refusals: &[Refusal], setup_log: Option<String>) -> Executed {
    let message = if usable.is_empty() && refusals.iter().all(|r| r.label.starts_with("uv")) {
        "No Python was found on this machine (Studio looked on the PATH, the login shell's PATH and the usual \
         install folders), and Studio could not install one."
            .to_string()
    } else {
        "No Python on this machine can run the NeuroBrix engine, and Studio could not install one that can. \
         Each one found and why it was not used is listed in the details."
            .to_string()
    };
    Executed {
        outcome: fail_with_log(
            &message,
            Some(refusal_lines(refusals)).filter(|l| !l.is_empty()),
            setup_log,
        ),
        new_engine_path: None,
        setup_completed: false,
        skipped: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::interpreters::tests::FakeMachine;
    use crate::engine::process::{ProcessFailure, ProcessOutcome};
    use std::sync::Mutex;

    type Predicate = Box<dyn Fn(&str, &[String]) -> bool + Send + Sync>;
    /// A predicate on (program, args) and the exit code, stdout and stderr it answers.
    type Rule = (Predicate, i32, String, String);

    /// A machine-wide script: each call is matched by a predicate on (program, args).
    struct Script {
        rules: Vec<Rule>,
        calls: Mutex<Vec<String>>,
    }

    impl Script {
        fn new() -> Self {
            Self {
                rules: Vec::new(),
                calls: Mutex::new(Vec::new()),
            }
        }
        fn on(
            mut self,
            when: impl Fn(&str, &[String]) -> bool + Send + Sync + 'static,
            code: i32,
            out: &str,
            err: &str,
        ) -> Self {
            self.rules
                .push((Box::new(when), code, out.into(), err.into()));
            self
        }
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl ProcessRunner for Script {
        fn run(
            &self,
            program: &Path,
            args: &[&str],
            _env: &[(String, String)],
            _t: Duration,
        ) -> Result<ProcessOutcome, ProcessFailure> {
            let p = program.to_string_lossy().into_owned();
            let a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            self.calls
                .lock()
                .unwrap()
                .push(format!("{p} {}", a.join(" ")));
            for (when, code, out, err) in &self.rules {
                if when(&p, &a) {
                    return Ok(ProcessOutcome {
                        exit_code: Some(*code),
                        stdout: out.clone(),
                        stderr: err.clone(),
                    });
                }
            }
            Err(ProcessFailure::Spawn(format!("no rule for {p}")))
        }
    }

    const ENV: &str = "/data/engine-env";
    const ENV_PY: &str = "/data/engine-env/bin/python";
    const ENGINE: &str = "/data/engine-env/bin/neurobrix";
    const PY315: &str = "/Library/Frameworks/Python.framework/Versions/3.15/bin/python3";

    fn version_rule(path: &'static str, v: &'static str) -> Rule {
        (
            Box::new(move |p, a| {
                p == path && a.first().is_some_and(|x| x == "-c") && a[1].contains("python_version")
            }),
            0,
            format!("{v}\n"),
            String::new(),
        )
    }

    /// The plan of an engine whose Apple GPU wheels cover Python 3.10-3.13 only.
    const PLAN_UNCOVERED: &str = r#"{"refusal_reason": "The Apple GPU wheels of nbxtensor cover Python 3.10, 3.11, 3.12, 3.13; this Python is 3.15 (cp315).", "remedy": "Create the engine's environment with a covered Python (3.10, 3.11, 3.12, 3.13), then run neurobrix setup again.", "refusal_scope": "python", "covered_python": ["3.10", "3.11", "3.12", "3.13"]}"#;

    /// An engine whose plan refuses Python 3.15 (scope python, the covered
    /// versions named) and accepts the others.
    fn engine_script(current_minor: &'static Mutex<u32>) -> Script {
        let mut s = Script::new()
            .on(|p, a| a.len() > 2 && a[0] == "-m" && a[1] == "venv" && p.contains("python"), 0, "", "")
            .on(|p, a| p == ENV_PY && a.contains(&"install".to_string()), 0, "", "")
            .on(|p, a| p == ENV_PY && a[1].contains("Requires-Python"), 0, ">=3.10\n", "")
            .on(
                move |p, a| p == ENGINE && a.contains(&"--plan-only".to_string()) && *current_minor.lock().unwrap() == 15,
                0,
                PLAN_UNCOVERED,
                "",
            )
            .on(|p, a| p == ENGINE && a.contains(&"--plan-only".to_string()), 0, r#"{"refusal_reason": null}"#, "")
            .on(
                move |p, a| p == ENGINE && a == ["setup", "-y"] && *current_minor.lock().unwrap() == 15,
                1,
                "install-metal: nbxtensor 0.1.17 carries no Metal wheels for Python 3.15 (cp315); covered: cp310, cp311, cp312, cp313.",
                "",
            )
            .on(|p, a| p == ENGINE && a == ["setup", "-y"], 0, "Setup complete and verified.", "");
        s.rules.insert(0, version_rule(PY315, "3.15.2"));
        s
    }

    fn tools<'a>(
        machine: &'a FakeMachine,
        runner: &'a dyn ProcessRunner,
        steps: &'a Mutex<Vec<Step>>,
        find: &'a dyn Fn(&str) -> Option<PathBuf>,
    ) -> Tools<'a> {
        Tools {
            platform: Platform::MacOs,
            machine,
            runner,
            find_tool: find,
            download: &crate::engine::uv_provision::tests::NoDownload,
            data_dir: Path::new("/data"),
            on_step: Box::leak(Box::new(move |s| steps.lock().unwrap().push(s))),
            journal: &|_| {},
            branch: None,
        }
    }

    #[test]
    fn owner_mac_only_python_315_gets_a_python_from_uv_and_says_so() {
        // the owner's machine: python.org 3.15 only (Apple's stub without the tools); uv absent then fetched
        static MINOR: Mutex<u32> = Mutex::new(0);
        let mut script = engine_script(&MINOR);
        // every venv records which interpreter built the environment (what the setup then sees)
        script.rules.insert(
            0,
            (
                Box::new(|p, a| {
                    if a.len() > 1 && a[0] == "-m" && a[1] == "venv" {
                        *MINOR.lock().unwrap() = if p.contains("3.15") {
                            15
                        } else if p.contains("3.14") {
                            14
                        } else {
                            13
                        };
                    }
                    false
                }),
                0,
                String::new(),
                String::new(),
            ),
        );
        script = script
            .on(
                |p, a| p == "/data/uv/uv" && a[..2] == ["python", "list"],
                0,
                r#"[{"version":"3.15.2","implementation":"cpython","variant":"default"},
                    {"version":"3.14.3","implementation":"cpython","variant":"default"},
                    {"version":"3.13.11","implementation":"cpython","variant":"default"}]"#,
                "",
            )
            .on(
                |p, a| p == "/data/uv/uv" && a[..2] == ["python", "install"],
                0,
                "",
                "",
            )
            .on(
                |p, a| {
                    p == "/data/uv/uv"
                        && a[..2] == ["python", "find"]
                        && a.contains(&"3.14.3".to_string())
                },
                0,
                "/data/python/cpython-3.14.3/bin/python3.14\n",
                "",
            )
            .on(
                |p, a| {
                    p == "/data/uv/uv"
                        && a[..2] == ["python", "find"]
                        && a.contains(&"3.13.11".to_string())
                },
                0,
                "/data/python/cpython-3.13.11/bin/python3.13\n",
                "",
            );
        let machine = FakeMachine::with_files(&[PY315, "/usr/bin/python3", ENGINE, "/data/uv/uv"])
            .var("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        let steps = Mutex::new(Vec::new());
        let none = |_: &str| None;
        let executed = build(Path::new(ENV), &tools(&machine, &script, &steps, &none));
        assert!(executed.outcome.success, "{}", executed.outcome.message);
        assert!(executed.setup_completed);
        assert_eq!(executed.new_engine_path, Some(PathBuf::from(ENGINE)));
        let msg = &executed.outcome.message;
        assert!(msg.contains("Python 3.13.11"), "{msg}");
        assert!(msg.contains("Studio installed this Python itself"), "{msg}");
        assert!(msg.contains("Not used: Python 3.15.2"), "{msg}");
        let calls = script.calls();
        // uv's own 3.15.2 is not tried: the engine already refused that very release
        assert!(
            !calls
                .iter()
                .any(|c| c.contains("python install --no-bin 3.15.2")),
            "{calls:#?}"
        );
        // nor uv's 3.14: the plan named the versions it covers (3.10-3.13)
        assert!(
            !calls
                .iter()
                .any(|c| c.contains("python install --no-bin 3.14.3")),
            "{calls:#?}"
        );
        assert!(calls
            .iter()
            .any(|c| c.contains("python install --no-bin 3.13.11")));
        // Apple's stub never ran (no Command Line Tools)
        assert!(
            !calls.iter().any(|c| c.starts_with("/usr/bin/python3")),
            "{calls:#?}"
        );
        assert_eq!(*steps.lock().unwrap(), vec![Step::Python, Step::Setup]);
        assert!(executed.outcome.diagnostics.unwrap().contains("cp315"));
    }

    #[test]
    fn a_refused_pre_release_does_not_rule_out_the_released_patch_of_its_minor() {
        // Ubuntu 22.04: its only python3.11 is 3.11.0rc1; the engine refuses a pre-release
        // (scope python, 3.11 still covered) and uv offers the released 3.11.14
        const RC: &str = "/usr/bin/python3.11";
        const UV_311: &str = "/data/python/cpython-3.11.14/bin/python3.11";
        static BUILT_WITH_RC: Mutex<bool> = Mutex::new(false);
        let plan_rc = r#"{"refusal_reason": "Python 3.11.0rc1 is a pre-release.", "remedy": "Use a released Python.", "refusal_scope": "python", "covered_python": ["3.10", "3.11", "3.12", "3.13"]}"#;
        let script = Script::new()
            // what a real 3.11.0rc1 answers to each version probe
            .on(
                |p, a| p == RC && a.len() > 1 && a[1].contains("version_info"),
                0,
                "3.11.0\n",
                "",
            )
            .on(
                |p, a| p == RC && a.len() > 1 && a[1].contains("python_version"),
                0,
                "3.11.0rc1\n",
                "",
            )
            .on(
                |p, a| {
                    if a.len() > 1 && a[0] == "-m" && a[1] == "venv" {
                        *BUILT_WITH_RC.lock().unwrap() = p == RC;
                        return true;
                    }
                    false
                },
                0,
                "",
                "",
            )
            .on(
                |p, a| p == ENV_PY && a.contains(&"install".to_string()),
                0,
                "",
                "",
            )
            .on(
                |p, a| p == ENV_PY && a[1].contains("Requires-Python"),
                0,
                ">=3.10\n",
                "",
            )
            .on(
                |p, a| {
                    p == ENGINE
                        && a.contains(&"--plan-only".to_string())
                        && *BUILT_WITH_RC.lock().unwrap()
                },
                0,
                plan_rc,
                "",
            )
            .on(
                |p, a| p == ENGINE && a.contains(&"--plan-only".to_string()),
                0,
                r#"{"refusal_reason": null}"#,
                "",
            )
            .on(
                |p, a| p == ENGINE && a == ["setup", "-y"],
                0,
                "Setup complete and verified.",
                "",
            )
            .on(
                |p, a| p == "/data/uv/uv" && a[..2] == ["python", "list"],
                0,
                r#"[{"version":"3.11.14","implementation":"cpython","variant":"default"}]"#,
                "",
            )
            .on(
                |p, a| p == "/data/uv/uv" && a[..2] == ["python", "install"],
                0,
                "",
                "",
            )
            .on(
                |p, a| {
                    p == "/data/uv/uv"
                        && a[..2] == ["python", "find"]
                        && a.contains(&"3.11.14".to_string())
                },
                0,
                "/data/python/cpython-3.11.14/bin/python3.11\n",
                "",
            );
        let machine =
            FakeMachine::with_files(&[RC, UV_311, ENGINE, "/data/uv/uv"]).var("PATH", "/usr/bin");
        let steps = Mutex::new(Vec::new());
        let none = |_: &str| None;
        let executed = build(Path::new(ENV), &tools(&machine, &script, &steps, &none));
        let msg = &executed.outcome.message;
        assert!(executed.outcome.success, "{msg}");
        assert!(msg.contains("Python 3.11.14"), "{msg}");
        // the pre-release is set aside at discovery: no environment is ever built with it
        assert!(msg.contains("Not used: /usr/bin/python3.11"), "{msg}");
        assert!(
            !script
                .calls()
                .iter()
                .any(|c| c.starts_with(RC) && c.contains("-m venv")),
            "{:#?}",
            script.calls()
        );
        assert!(script
            .calls()
            .iter()
            .any(|c| c.contains("python install --no-bin 3.11.14")));
    }

    #[test]
    fn the_newest_installed_python_the_engine_accepts_is_used_without_uv() {
        static MINOR: Mutex<u32> = Mutex::new(0);
        let mut script = engine_script(&MINOR);
        script
            .rules
            .insert(0, version_rule("/opt/homebrew/bin/python3.13", "3.13.9"));
        script.rules.insert(
            0,
            (
                Box::new(|p, a| {
                    if a.len() > 1 && a[0] == "-m" && a[1] == "venv" {
                        *MINOR.lock().unwrap() = if p.contains("3.15") { 15 } else { 13 };
                    }
                    false
                }),
                0,
                String::new(),
                String::new(),
            ),
        );
        let machine = FakeMachine::with_files(&[PY315, "/opt/homebrew/bin/python3.13", ENGINE])
            .var("PATH", "/usr/bin");
        let steps = Mutex::new(Vec::new());
        let none = |_: &str| None;
        let executed = build(Path::new(ENV), &tools(&machine, &script, &steps, &none));
        assert!(executed.outcome.success, "{}", executed.outcome.message);
        assert!(executed
            .outcome
            .message
            .contains("Python 3.13.9 (/opt/homebrew/bin/python3.13)"));
        assert!(!executed
            .outcome
            .message
            .contains("installed this Python itself"));
        assert!(
            !script.calls().iter().any(|c| c.contains("uv")),
            "uv is not needed"
        );
        assert!(!steps.lock().unwrap().contains(&Step::Python));
    }

    #[test]
    fn a_plan_refusal_without_scope_stops_at_once_with_the_engines_words() {
        let script = Script::new()
            .on(|p, a| p == PY315 && a[0] == "-c", 0, "3.15.2\n", "")
            .on(|_, a| a.len() > 1 && a[0] == "-m" && a[1] == "venv", 0, "", "")
            .on(|p, a| p == ENV_PY && a.contains(&"install".to_string()), 0, "", "")
            .on(|p, a| p == ENV_PY && a[1].contains("Requires-Python"), 0, ">=3.10\n", "")
            .on(|p, a| p == ENGINE && a.contains(&"--plan-only".to_string()), 0,
                r#"{"refusal_reason": "no Metal build for Python 3.15", "remedy": "use Python 3.10-3.13"}"#, "");
        let machine = FakeMachine::with_files(&[PY315, ENGINE]).var("PATH", "/usr/bin");
        let steps = Mutex::new(Vec::new());
        let none = |_: &str| None;
        let executed = build(Path::new(ENV), &tools(&machine, &script, &steps, &none));
        assert!(!executed.outcome.success);
        assert!(
            !script.calls().iter().any(|c| c.ends_with("setup -y")),
            "setup is not run on a refused plan"
        );
        assert!(
            executed
                .outcome
                .message
                .contains("no Metal build for Python 3.15 (use Python 3.10-3.13)"),
            "{}",
            executed.outcome.message
        );
        assert!(
            !steps.lock().unwrap().contains(&Step::Python),
            "an engine that does not say the refusal is about the Python gets no other Python"
        );
    }

    /// qa B1 (1599): a refusal about the MACHINE (an NVIDIA driver too old, a GPU
    /// the validated build does not cover) stops at the first interpreter: no
    /// other installed Python is tried, no uv, no Python installed.
    #[test]
    fn a_machine_refusal_stops_at_once_without_trying_other_pythons_or_uv() {
        let script = Script::new()
            .on(|p, a| p == PY315 && a[0] == "-c", 0, "3.15.2\n", "")
            .on(|p, a| p == "/opt/homebrew/bin/python3.13" && a[0] == "-c", 0, "3.13.9\n", "")
            .on(|_, a| a.len() > 1 && a[0] == "-m" && a[1] == "venv", 0, "", "")
            .on(|p, a| p == ENV_PY && a.contains(&"install".to_string()), 0, "", "")
            .on(|p, a| p == ENV_PY && a[1].contains("Requires-Python"), 0, ">=3.10\n", "")
            .on(|p, a| p == ENGINE && a.contains(&"--plan-only".to_string()), 0,
                r#"{"refusal_reason": "The NVIDIA driver 470 is older than the validated build needs (535).", "remedy": "Update the NVIDIA driver.", "refusal_scope": "machine", "covered_python": []}"#, "");
        let machine = FakeMachine::with_files(&[PY315, "/opt/homebrew/bin/python3.13", ENGINE])
            .var("PATH", "/usr/bin");
        let steps = Mutex::new(Vec::new());
        let none = |_: &str| None;
        let executed = build(Path::new(ENV), &tools(&machine, &script, &steps, &none));
        assert!(!executed.outcome.success);
        let msg = &executed.outcome.message;
        assert!(
            msg.starts_with("The NeuroBrix engine cannot run on this machine"),
            "{msg}"
        );
        assert!(
            msg.contains("NVIDIA driver 470") && msg.contains("Update the NVIDIA driver."),
            "{msg}"
        );
        let calls = script.calls();
        assert!(
            !calls
                .iter()
                .any(|c| c.starts_with("/opt/homebrew/bin/python3.13 -m venv")),
            "{calls:#?}"
        );
        assert!(!steps.lock().unwrap().contains(&Step::Python), "no uv");
    }

    /// An engine whose plan accepts every Python and whose setup fails with `failing` on the interpreters `fails_on`
    /// names (their environment is the one the last `venv` built).
    fn setup_script(fails_on: &'static [&'static str], failing: &'static str) -> Script {
        // each test keeps its own record of which interpreter built the environment (tests run in parallel)
        let built_with = std::sync::Arc::new(Mutex::new(String::new()));
        let at_venv = built_with.clone();
        Script::new()
            .on(|p, a| p == PY315 && a[0] == "-c", 0, "3.15.2\n", "")
            .on(
                |p, a| p == "/opt/homebrew/bin/python3.13" && a[0] == "-c",
                0,
                "3.13.9\n",
                "",
            )
            .on(
                move |p, a| {
                    if a.len() > 1 && a[0] == "-m" && a[1] == "venv" {
                        *at_venv.lock().unwrap() = p.to_string();
                        return true;
                    }
                    false
                },
                0,
                "",
                "",
            )
            .on(
                |p, a| p == ENV_PY && a.contains(&"install".to_string()),
                0,
                "",
                "",
            )
            .on(
                |p, a| p == ENV_PY && a[1].contains("Requires-Python"),
                0,
                ">=3.10\n",
                "",
            )
            .on(
                |p, a| p == ENGINE && a.contains(&"--plan-only".to_string()),
                0,
                r#"{"refusal_reason": null}"#,
                "",
            )
            .on(
                move |p, a| {
                    p == ENGINE
                        && a == ["setup", "-y"]
                        && fails_on.contains(&built_with.lock().unwrap().as_str())
                },
                1,
                failing,
                "",
            )
            .on(
                |p, a| p == ENGINE && a == ["setup", "-y"],
                0,
                "Setup complete and verified.",
                "",
            )
    }

    /// A setup that fails on one Python (a Metal wheel not published for 3.15: HTTP 404) leaves the next one to try.
    #[test]
    fn a_failed_setup_on_one_python_tries_the_next_one() {
        let script = setup_script(
            &[PY315],
            "ERROR: HTTP error 404 while getting triton-3.8.0-cp315-cp315-macosx_14_0_arm64.whl",
        );
        let machine = FakeMachine::with_files(&[PY315, "/opt/homebrew/bin/python3.13", ENGINE])
            .var("PATH", "/usr/bin");
        let steps = Mutex::new(Vec::new());
        let none = |_: &str| None;
        let executed = build(Path::new(ENV), &tools(&machine, &script, &steps, &none));
        let msg = &executed.outcome.message;
        assert!(executed.outcome.success, "{msg}");
        assert!(executed.setup_completed);
        assert!(msg.contains("Python 3.13.9"), "{msg}");
        assert!(msg.contains("Not used: Python 3.15.2"), "{msg}");
        let details = executed.outcome.diagnostics.clone().unwrap_or_default();
        assert!(
            details.contains("HTTP error 404"),
            "the reason the 3.15 setup failed is in the details: {details}"
        );
    }

    /// A setup that fails on every Python: each is tried, then Studio stops with the reason of each and the whole
    /// log of the last setup.
    #[test]
    fn a_python_refusal_on_every_python_ends_named_without_running_any_setup() {
        // an engine whose plan refuses each Python (scope python) and names no covered list
        let refusing = r#"{"refusal_reason": "No compute build for this Python on this machine.", "refusal_scope": "python"}"#;
        let script = Script::new()
            .on(|p, a| p == PY315 && a[0] == "-c", 0, "3.15.2\n", "")
            .on(
                |p, a| p == "/opt/homebrew/bin/python3.13" && a[0] == "-c",
                0,
                "3.13.9\n",
                "",
            )
            .on(
                |_, a| a.len() > 1 && a[0] == "-m" && a[1] == "venv",
                0,
                "",
                "",
            )
            .on(
                |p, a| p == ENV_PY && a.contains(&"install".to_string()),
                0,
                "",
                "",
            )
            .on(
                |p, a| p == ENV_PY && a[1].contains("Requires-Python"),
                0,
                ">=3.10\n",
                "",
            )
            .on(
                move |p, a| p == ENGINE && a.contains(&"--plan-only".to_string()),
                1,
                refusing,
                "",
            );
        let machine = FakeMachine::with_files(&[PY315, "/opt/homebrew/bin/python3.13", ENGINE])
            .var("PATH", "/usr/bin");
        let steps = Mutex::new(Vec::new());
        let none = |_: &str| None;
        let executed = build(Path::new(ENV), &tools(&machine, &script, &steps, &none));
        assert!(!executed.outcome.success);
        assert!(!executed.outcome.message.is_empty());
        let details = executed.outcome.diagnostics.clone().unwrap_or_default();
        assert!(
            details.contains("Python 3.15.2") && details.contains("Python 3.13.9"),
            "{details}"
        );
        assert_eq!(
            details.matches("No compute build for this Python").count(),
            2,
            "{details}"
        );
        assert!(
            !script.calls().iter().any(|c| c.ends_with("setup -y")),
            "no setup runs once the plan refused: {:#?}",
            script.calls()
        );
    }

    #[test]
    fn every_step_of_every_try_is_journaled_with_its_outcome_and_duration() {
        let script = setup_script(&[PY315, "/opt/homebrew/bin/python3.13"], "the disk is full");
        let machine = FakeMachine::with_files(&[PY315, "/opt/homebrew/bin/python3.13", ENGINE])
            .var("PATH", "/usr/bin");
        let steps = Mutex::new(Vec::new());
        let lines = Mutex::new(Vec::<String>::new());
        let journal = |line: &str| lines.lock().unwrap().push(line.to_string());
        let none = |_: &str| None;
        let mut with = tools(&machine, &script, &steps, &none);
        with.journal = &journal;
        let executed = build(Path::new(ENV), &with);
        assert!(!executed.outcome.success);
        let lines = lines.into_inner().unwrap();
        let text = lines.join("\n");
        for python in ["Python 3.15.2", "Python 3.13.9"] {
            for step in [
                "step=environment outcome=ok",
                "step=engine outcome=ok",
                "step=plan outcome=ok",
            ] {
                assert!(
                    lines.iter().any(|l| l.contains(python) && l.contains(step)),
                    "{python} {step}:\n{text}"
                );
            }
            assert!(
                lines.iter().any(|l| l.contains(python)
                    && l.contains("step=setup outcome=failed")
                    && l.contains("the disk is full")),
                "{python} setup:\n{text}"
            );
        }
        assert!(lines.iter().all(|l| l.contains(" took=")), "{text}");
        assert!(
            lines
                .last()
                .is_some_and(|l| l.contains("outcome=failed") && l.contains("end")),
            "the journal ends with the outcome:\n{text}"
        );
    }

    #[test]
    fn a_setup_that_fails_on_every_python_stops_with_each_reason_and_its_log() {
        let script = setup_script(&[PY315, "/opt/homebrew/bin/python3.13"], "the disk is full");
        let machine = FakeMachine::with_files(&[PY315, "/opt/homebrew/bin/python3.13", ENGINE])
            .var("PATH", "/usr/bin");
        let steps = Mutex::new(Vec::new());
        let none = |_: &str| None;
        let executed = build(Path::new(ENV), &tools(&machine, &script, &steps, &none));
        assert!(!executed.outcome.success);
        let details = executed.outcome.diagnostics.clone().unwrap_or_default();
        assert!(
            details.contains("Python 3.15.2") && details.contains("Python 3.13.9"),
            "{details}"
        );
        assert_eq!(details.matches("the disk is full").count(), 2, "{details}");
        assert!(
            executed
                .outcome
                .full_log
                .as_deref()
                .is_some_and(|l| l.contains("the disk is full")),
            "the notice keeps the whole setup log: {:?}",
            executed.outcome.full_log
        );
        assert!(script
            .calls()
            .iter()
            .any(|c| c.starts_with("/opt/homebrew/bin/python3.13 -m venv")));
    }

    #[test]
    fn plan_refusals_are_read_with_their_scope() {
        assert_eq!(parse_plan_refusal(r#"{"refusal_reason": null}"#), None);
        assert_eq!(parse_plan_refusal("not json"), None);
        let python = parse_plan_refusal(PLAN_UNCOVERED).unwrap();
        assert_eq!(
            python.scope,
            Scope::Python {
                covered: Some(vec![(3, 10), (3, 11), (3, 12), (3, 13)])
            }
        );
        assert!(python.text.contains("(Create the engine's environment"));
        let unnamed =
            parse_plan_refusal(r#"{"refusal_reason": "x", "refusal_scope": "python"}"#).unwrap();
        assert_eq!(unnamed.scope, Scope::Python { covered: None });
        for json in [
            r#"{"refusal_reason": "x", "refusal_scope": "machine"}"#,
            r#"{"refusal_reason": "x"}"#,
            r#"{"refusal_reason": "x", "refusal_scope": "something new"}"#,
        ] {
            assert_eq!(
                parse_plan_refusal(json).unwrap().scope,
                Scope::Machine,
                "{json}"
            );
        }
    }

    #[test]
    fn an_installed_python_outside_the_covered_list_is_skipped_without_an_environment() {
        let known = Known {
            covered: Some(vec![(3, 12), (3, 13)]),
            ..Default::default()
        };
        assert!(known.skip((3, 13, 9), "3.13.9").is_none());
        assert!(known
            .skip((3, 14, 1), "3.14.1")
            .unwrap()
            .contains("covers Python 3.12, 3.13 only"));
    }

    #[test]
    fn requires_python_read_from_the_engine_skips_older_interpreters_without_an_environment() {
        static MINOR: Mutex<u32> = Mutex::new(0);
        let mut script = engine_script(&MINOR);
        script
            .rules
            .insert(0, version_rule("/usr/local/bin/python3.9", "3.9.18"));
        script.rules.insert(
            0,
            (
                Box::new(|p, a| {
                    if a.len() > 1 && a[0] == "-m" && a[1] == "venv" {
                        *MINOR.lock().unwrap() = if p.contains("3.15") { 15 } else { 9 };
                    }
                    false
                }),
                0,
                String::new(),
                String::new(),
            ),
        );
        let machine = FakeMachine::with_files(&[PY315, "/usr/local/bin/python3.9", ENGINE])
            .var("PATH", "/usr/bin");
        let steps = Mutex::new(Vec::new());
        let none = |_: &str| None;
        let executed = build(Path::new(ENV), &tools(&machine, &script, &steps, &none));
        assert!(!executed.outcome.success);
        assert!(
            !script
                .calls()
                .iter()
                .any(|c| c.starts_with("/usr/local/bin/python3.9 -m venv")),
            "{:#?}",
            script.calls()
        );
        let details = executed.outcome.diagnostics.unwrap();
        assert!(
            details.contains(
                "Python 3.9.18 (/usr/local/bin/python3.9): the engine needs Python >=3.10"
            ),
            "{details}"
        );
    }

    #[test]
    fn nothing_found_and_no_uv_is_said_plainly() {
        let script = Script::new();
        let machine = FakeMachine::default().var("PATH", "/usr/bin");
        let steps = Mutex::new(Vec::new());
        let none = |_: &str| None;
        let executed = build(Path::new(ENV), &tools(&machine, &script, &steps, &none));
        assert!(!executed.outcome.success);
        assert!(
            executed.outcome.message.starts_with("No Python was found"),
            "{}",
            executed.outcome.message
        );
        let details = executed.outcome.diagnostics.unwrap();
        assert!(details.contains("uv (to install a Python)"), "{details}");
    }

    #[test]
    fn requires_python_ranges() {
        assert!(outside_requires("3.9.6", Some(">=3.10")));
        assert!(!outside_requires("3.15.2", Some(">=3.10")));
        assert!(
            !outside_requires("3.9.6", Some("~=3.10")),
            "an unread clause refuses nothing"
        );
        assert!(!outside_requires("3.9.6", None));
    }

    #[test]
    fn a_failed_setup_does_not_rule_out_a_healthy_managed_python_of_the_same_release() {
        // the machine's 3.12.3 builds its environment but its setup fails (a distro build
        // missing a module); uv offers the same release 3.12.3, which must still be tried
        const SYS: &str = "/usr/bin/python3.12";
        const UV_312: &str = "/data/python/cpython-3.12.3/bin/python3.12";
        static BUILT_WITH_SYS: Mutex<bool> = Mutex::new(false);
        let script = Script::new()
            .on(
                |p, a| p == SYS && a.len() > 1 && a[1].contains("python_version"),
                0,
                "3.12.3\n",
                "",
            )
            .on(
                |p, a| {
                    if a.len() > 1 && a[0] == "-m" && a[1] == "venv" {
                        *BUILT_WITH_SYS.lock().unwrap() = p == SYS;
                        return true;
                    }
                    false
                },
                0,
                "",
                "",
            )
            .on(
                |p, a| p == ENV_PY && a.contains(&"install".to_string()),
                0,
                "",
                "",
            )
            .on(
                |p, a| p == ENV_PY && a[1].contains("Requires-Python"),
                0,
                ">=3.10\n",
                "",
            )
            .on(
                |p, a| p == ENGINE && a.contains(&"--plan-only".to_string()),
                0,
                r#"{"refusal_reason": null}"#,
                "",
            )
            .on(
                |p, a| p == ENGINE && a == ["setup", "-y"] && *BUILT_WITH_SYS.lock().unwrap(),
                1,
                "ModuleNotFoundError: No module named '_ctypes'",
                "",
            )
            .on(
                |p, a| p == ENGINE && a == ["setup", "-y"],
                0,
                "Setup complete and verified.",
                "",
            )
            .on(
                |p, a| p == "/data/uv/uv" && a[..2] == ["python", "list"],
                0,
                r#"[{"version":"3.12.3","implementation":"cpython","variant":"default"}]"#,
                "",
            )
            .on(
                |p, a| p == "/data/uv/uv" && a[..2] == ["python", "install"],
                0,
                "",
                "",
            )
            .on(
                |p, a| {
                    p == "/data/uv/uv"
                        && a[..2] == ["python", "find"]
                        && a.contains(&"3.12.3".to_string())
                },
                0,
                "/data/python/cpython-3.12.3/bin/python3.12\n",
                "",
            );
        let machine =
            FakeMachine::with_files(&[SYS, UV_312, ENGINE, "/data/uv/uv"]).var("PATH", "/usr/bin");
        let steps = Mutex::new(Vec::new());
        let none = |_: &str| None;
        let executed = build(Path::new(ENV), &tools(&machine, &script, &steps, &none));
        let msg = &executed.outcome.message;
        assert!(executed.outcome.success, "{msg}");
        assert!(msg.contains(UV_312), "{msg}");
        assert!(script
            .calls()
            .iter()
            .any(|c| c.contains("python install --no-bin 3.12.3")));
    }
}

#[cfg(test)]
mod live {
    use super::*;
    use crate::engine::interpreters::SystemMachine;
    use crate::engine::process::SystemProcessRunner;
    use std::sync::Mutex;

    /// The real machine, with only the interpreters whose path contains one of
    /// `keep` (and no uv of its own): the scene of a user who has only those.
    struct OnlyThese {
        keep: Vec<String>,
        home: String,
    }

    impl Machine for OnlyThese {
        fn var(&self, name: &str) -> Option<String> {
            match name {
                "PATH" => Some("/usr/bin:/bin:/usr/sbin:/sbin".into()),
                "HOME" => Some(self.home.clone()),
                "SHELL" | "PYENV_ROOT" | "UV_PYTHON_INSTALL_DIR" | "XDG_DATA_HOME" => None,
                other => SystemMachine.var(other),
            }
        }
        fn read_dir(&self, dir: &Path) -> Vec<PathBuf> {
            SystemMachine.read_dir(dir)
        }
        fn is_file(&self, path: &Path) -> bool {
            let text = path.to_string_lossy();
            let interpreter = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("python") || n == "uv");
            if interpreter && !text.contains("/engine-env/") && !text.contains("/data-live/") {
                return self.keep.iter().any(|k| text.contains(k.as_str()))
                    && SystemMachine.is_file(path);
            }
            SystemMachine.is_file(path)
        }
        fn canonical(&self, path: &Path) -> PathBuf {
            SystemMachine.canonical(path)
        }
    }

    /// The owner's case for real (macOS, network, minutes): only Python 3.15
    /// installed, no uv. Run with
    /// `NBX_LIVE_DATA_DIR=<empty folder> NBX_LIVE_KEEP=<path part of the 3.15 interpreter>
    /// cargo test --locked -- --ignored live_only_an_uncovered_python`.
    #[test]
    #[ignore = "live: downloads uv, a Python and the engine"]
    fn live_only_an_uncovered_python_gets_a_covered_one_from_uv() {
        let data = PathBuf::from(std::env::var("NBX_LIVE_DATA_DIR").expect("NBX_LIVE_DATA_DIR"));
        let keep = std::env::var("NBX_LIVE_KEEP").expect("NBX_LIVE_KEEP");
        let machine = OnlyThese {
            keep: vec![keep],
            home: data.join("home").to_string_lossy().into_owned(),
        };
        let steps = Mutex::new(Vec::new());
        let on_step = |s: Step| steps.lock().unwrap().push(s);
        let find_tool = |_: &str| None;
        let executed = build(
            &data.join("engine-env"),
            &Tools {
                platform: Platform::current(),
                machine: &machine,
                runner: &SystemProcessRunner,
                find_tool: &find_tool,
                download: &crate::engine::uv_provision::HttpDownload,
                data_dir: &data,
                on_step: &on_step,
                journal: &|line| println!("journal: {line}"),
                branch: None,
            },
        );
        println!("success: {}", executed.outcome.success);
        println!("message: {}", executed.outcome.message);
        println!(
            "details:\n{}",
            executed.outcome.diagnostics.clone().unwrap_or_default()
        );
        println!("steps: {:?}", steps.lock().unwrap());
        assert!(executed.outcome.success && executed.setup_completed);
    }
}

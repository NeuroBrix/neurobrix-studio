//! Studio's engine environment: built from the newest Python the engine can
//! run on, installed by Studio through uv when the machine has none.
//!
//! Contract
//! - Input: the environment folder, the interpreters [`interpreters::discover`]
//!   found, and the tools (process runner, machine view, uv provisioning).
//! - Each interpreter, newest first, is tried as a whole: create the
//!   environment, install the engine (pip enforces its `requires-python`),
//!   ask the engine's own plan (`neurobrix setup --plan-only --json`: a
//!   `refusal_reason` refuses it), run the engine's setup. The first that passes
//!   every step is kept. Once an engine has installed, its `requires-python` is
//!   read from its metadata and interpreters outside it are refused without a
//!   new environment.
//! - When none passes: the CPython versions uv can install, newest first,
//!   except a minor version the engine's plan or setup already refused, each
//!   installed into Studio's data folder and tried the same way.
//! - Output: [`Executed`] with the engine path and `setup_completed`; its
//!   message says which Python is used, whether Studio installed it, and which
//!   were not used; on failure, every interpreter found and why it was refused.
//! - Studio writes no Python version anywhere: the engine decides.
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::installer::{
    fail, managed_engine_executable, managed_python, run_setup, run_step, Executed, InstallOutcome,
    Step, PIP_UPGRADE_ARGS,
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
    pub data_dir: &'a Path,
    pub on_step: &'a dyn Fn(Step),
}

/// One interpreter that was not used, and why.
struct Refusal {
    label: String,
    reason: String,
}

/// Where a try stopped: an interpreter the engine's plan or setup refused
/// marks its minor version as refused for the uv versions too.
enum Stop {
    Before(String),
    BySetup(String),
}

/// Build the environment (see the module contract).
pub fn build(env_dir: &Path, tools: &Tools) -> Executed {
    let found = interpreters::discover(tools.platform, tools.machine, tools.runner, env_dir);
    let mut refusals: Vec<Refusal> = found
        .unusable
        .iter()
        .map(|(path, reason)| Refusal {
            label: path.display().to_string(),
            reason: reason.clone(),
        })
        .collect();
    let mut requires: Option<String> = None;
    let mut refused_minors: Vec<(u32, u32)> = Vec::new();

    for interpreter in &found.usable {
        if let Some(executed) = attempt(
            env_dir,
            interpreter,
            tools,
            &mut requires,
            &mut refused_minors,
            &mut refusals,
        ) {
            return finish(executed, interpreter, &refusals);
        }
    }

    (tools.on_step)(Step::Python);
    let uv = match uv_provision::locate_or_fetch(
        tools.platform,
        tools.machine,
        tools.runner,
        tools.find_tool,
        tools.data_dir,
    ) {
        Ok(uv) => uv,
        Err(reason) => {
            refusals.push(Refusal {
                label: "uv (to install a Python)".into(),
                reason,
            });
            return none_fits(&found.usable, &refusals);
        }
    };
    let versions = match uv_provision::downloadable_versions(tools.runner, &uv, tools.data_dir) {
        Ok(versions) => versions,
        Err(reason) => {
            refusals.push(Refusal {
                label: "uv (to install a Python)".into(),
                reason,
            });
            return none_fits(&found.usable, &refusals);
        }
    };
    for version in versions {
        let Some(parts) = parse_version(&version) else {
            continue;
        };
        if refused_minors.contains(&(parts.0, parts.1)) {
            continue;
        }
        if outside_requires(&version, requires.as_deref()) {
            continue;
        }
        let path = match uv_provision::install(tools.runner, &uv, tools.data_dir, &version) {
            Ok(path) => path,
            Err(reason) => {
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
            source: Source::Provisioned,
        };
        if let Some(executed) = attempt(
            env_dir,
            &interpreter,
            tools,
            &mut requires,
            &mut refused_minors,
            &mut refusals,
        ) {
            return finish(executed, &interpreter, &refusals);
        }
    }
    none_fits(&found.usable, &refusals)
}

/// Try one interpreter; on refusal, record why and return `None`.
fn attempt(
    env_dir: &Path,
    interpreter: &Interpreter,
    tools: &Tools,
    requires: &mut Option<String>,
    refused_minors: &mut Vec<(u32, u32)>,
    refusals: &mut Vec<Refusal>,
) -> Option<Executed> {
    match try_interpreter(env_dir, interpreter, tools, requires) {
        Ok(executed) => Some(executed),
        Err(stop) => {
            let reason = match stop {
                Stop::Before(reason) => reason,
                Stop::BySetup(reason) => {
                    refused_minors.push((interpreter.version.0, interpreter.version.1));
                    reason
                }
            };
            refusals.push(Refusal {
                label: label(interpreter),
                reason,
            });
            None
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
    if outside_requires(&interpreter.version_text(), requires.as_deref()) {
        return Err(Stop::Before(format!(
            "the engine needs Python {} (its requires-python)",
            requires.as_deref().unwrap_or_default()
        )));
    }
    let env_arg = env_dir.to_string_lossy().into_owned();
    let created = run_step(
        runner,
        &interpreter.path,
        &["-m", "venv", "--clear", &env_arg],
        "",
        "Could not create the engine environment with it.",
    );
    if !created.success {
        return Err(Stop::Before(outcome_text(&created)));
    }
    let python = managed_python(env_dir);
    let installed = run_step(
        runner,
        &python,
        PIP_UPGRADE_ARGS,
        "NeuroBrix engine installed (latest version).",
        "pip could not install the engine with it.",
    );
    if !installed.success {
        return Err(Stop::Before(outcome_text(&installed)));
    }
    let executable = managed_engine_executable(env_dir);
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
    if let Some(refusal) = plan_refusal(runner, &executable) {
        return Err(Stop::BySetup(format!(
            "the engine's setup plan refuses it: {refusal}"
        )));
    }
    (tools.on_step)(Step::Setup);
    let setup = run_setup(runner, &executable);
    if !setup.success {
        return Err(Stop::BySetup(outcome_text(&setup)));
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

/// The engine plan's `refusal_reason` (with its `remedy`), when it gives one.
/// A plan that cannot be read refuses nothing: the setup then speaks for itself.
fn plan_refusal(runner: &dyn ProcessRunner, engine: &Path) -> Option<String> {
    let out = runner
        .run(
            engine,
            &["setup", "--plan-only", "--json"],
            &[],
            PROBE_TIMEOUT,
        )
        .ok()?;
    let plan: serde_json::Value = serde_json::from_str(out.stdout.trim()).ok()?;
    let reason = plan.get("refusal_reason")?.as_str()?.trim();
    if reason.is_empty() {
        return None;
    }
    let remedy = plan
        .get("remedy")
        .and_then(|r| r.as_str())
        .map(str::trim)
        .filter(|r| !r.is_empty());
    Some(match remedy {
        Some(remedy) => format!("{reason} ({remedy})"),
        None => reason.to_string(),
    })
}

fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = text.split('.');
    Some((
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ))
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

fn none_fits(usable: &[Interpreter], refusals: &[Refusal]) -> Executed {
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
        outcome: fail(
            &message,
            Some(refusal_lines(refusals)).filter(|l| !l.is_empty()),
        ),
        new_engine_path: None,
        setup_completed: false,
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
                p == path && a.first().is_some_and(|x| x == "-c") && a[1].contains("version_info")
            }),
            0,
            format!("{v}\n"),
            String::new(),
        )
    }

    /// An engine whose setup refuses Python 3.15 (no Metal wheels for it) and accepts the others.
    fn engine_script(current_minor: &'static Mutex<u32>) -> Script {
        let mut s = Script::new()
            .on(|p, a| a.len() > 2 && a[0] == "-m" && a[1] == "venv" && p.contains("python"), 0, "", "")
            .on(|p, a| p == ENV_PY && a.contains(&"install".to_string()), 0, "", "")
            .on(|p, a| p == ENV_PY && a[1].contains("Requires-Python"), 0, ">=3.10\n", "")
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
            data_dir: Path::new("/data"),
            on_step: Box::leak(Box::new(move |s| steps.lock().unwrap().push(s))),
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
        // 3.14 is refused by the engine too in this scene (as 3.15), 3.13 passes
        script.rules.insert(
            1,
            (
                Box::new(|p, a| {
                    p == ENGINE && a == ["setup", "-y"] && *MINOR.lock().unwrap() == 14
                }),
                1,
                "carries no Metal wheels for Python 3.14 (cp314)".into(),
                String::new(),
            ),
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
        // uv's own 3.15 is not tried: the engine already refused that minor version
        assert!(
            !calls
                .iter()
                .any(|c| c.contains("python install --no-bin 3.15.2")),
            "{calls:#?}"
        );
        assert!(calls
            .iter()
            .any(|c| c.contains("python install --no-bin 3.14.3")));
        // Apple's stub never ran (no Command Line Tools)
        assert!(
            !calls.iter().any(|c| c.starts_with("/usr/bin/python3")),
            "{calls:#?}"
        );
        assert_eq!(
            *steps.lock().unwrap(),
            vec![Step::Setup, Step::Python, Step::Setup, Step::Setup]
        );
        assert!(executed.outcome.diagnostics.unwrap().contains("cp315"));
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
    fn the_engine_plan_refusal_is_used_before_running_setup() {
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
        let details = executed.outcome.diagnostics.unwrap();
        assert!(
            details.contains("no Metal build for Python 3.15 (use Python 3.10-3.13)"),
            "{details}"
        );
        assert!(
            details.contains("uv"),
            "uv's refusal is listed too: {details}"
        );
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
        assert!(executed.outcome.diagnostics.unwrap().contains("curl"));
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
        let find_tool = |name: &str| match name {
            "curl" | "tar" => which::which(name).ok(),
            _ => None,
        };
        let executed = build(
            &data.join("engine-env"),
            &Tools {
                platform: Platform::current(),
                machine: &machine,
                runner: &SystemProcessRunner,
                find_tool: &find_tool,
                data_dir: &data,
                on_step: &on_step,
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

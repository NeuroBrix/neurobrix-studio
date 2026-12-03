//! Engine installer: installs the latest `neurobrix` when none is found and
//! upgrades an installed one, through the standard Python package tools only.
//!
//! Contract
//! - Input: the located engine executable (if any) and Studio's data directory.
//! - Output: an [`InstallOutcome`] (what happened, in words) and, after a fresh
//!   install, the engine path Studio must remember.
//! - Refusals, by name: no supported platform, no Python 3.10+ to create the
//!   engine environment, a package tool that failed or timed out.
//!
//! - After every successful install or update, whatever the tool, the engine's
//!   own `neurobrix setup -y` runs ([`execute_then_setup`]): it installs the
//!   per-platform compute build the engine resolves for this machine (PyTorch,
//!   Triton Metal, …). Studio holds no copy of that logic and names no platform.
//!
//! Decision ([`plan`]) is pure and apart from execution ([`execute`]). Every
//! command inherits the parent environment, so the standard pip variables
//! (`PIP_FIND_LINKS`, `PIP_PRE`, `PIP_INDEX_URL`, …) apply as they would in a
//! terminal; Studio adds no knob of its own.
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::process::{ProcessFailure, ProcessOutcome, ProcessRunner};
use super::{excerpt, non_empty_excerpt};

/// The package Studio installs and keeps current.
pub const ENGINE_PACKAGE: &str = "neurobrix";
/// Studio's own engine environment, under the app data directory.
pub const MANAGED_ENV_DIR: &str = "engine-env";
/// Lowest Python the engine supports (its `requires-python`).
const MIN_PYTHON: (u32, u32) = (3, 10);
/// A full engine install downloads several packages on a slow link.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(1800);
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// `neurobrix setup` downloads and verifies a compute build (a PyTorch wheel can
/// be gigabytes on a slow link).
const SETUP_TIMEOUT: Duration = Duration::from_secs(3600);
/// The engine's setup, non-interactive (its documented `-y` / `--yes`).
pub const SETUP_ARGS: &[&str] = &["setup", "-y"];

/// `pip install` arguments that bring the engine and its dependencies to
/// the newest versions the configured index allows.
const PIP_UPGRADE_ARGS: &[&str] = &[
    "-m",
    "pip",
    "install",
    "--upgrade",
    "--upgrade-strategy",
    "eager",
    "--disable-pip-version-check",
    "--quiet",
    ENGINE_PACKAGE,
];

/// The same upgrade through `uv pip` (after `pip install --python <env>`).
const UV_UPGRADE_ARGS: &[&str] = &["--upgrade", ENGINE_PACKAGE];

/// How the engine will be installed or upgraded.
#[derive(Debug, PartialEq, Eq)]
pub enum InstallPlan {
    /// The engine lives in a Python environment with pip: upgrade it there.
    PipUpgrade { python: PathBuf },
    /// The engine was installed as a uv tool: `uv tool upgrade`, which
    /// upgrades every package of the tool environment.
    UvToolUpgrade,
    /// The engine was installed with pipx: `pipx upgrade` with pip's eager
    /// strategy, so the engine's libraries reach their latest too.
    PipxUpgrade,
    /// No engine: create Studio's environment and install into it.
    ManagedInstall { env_dir: PathBuf },
    /// This build of Studio cannot run the local engine on this machine.
    Unsupported,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallOutcome {
    pub success: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<String>,
}

/// Result of [`execute`]: the outcome and, after a managed install, the
/// engine executable Studio must store as its configured path.
pub struct Executed {
    pub outcome: InstallOutcome,
    pub new_engine_path: Option<PathBuf>,
    /// True once the engine's `neurobrix setup` finished with exit code 0.
    pub setup_completed: bool,
}

/// The step [`execute_then_setup`] is in, told to the caller as it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Step {
    /// `neurobrix setup -y` is running.
    Setup,
}

/// True when this build cannot run the local engine on this machine.
pub fn local_engine_unsupported() -> bool {
    cfg!(all(target_os = "macos", target_arch = "x86_64"))
}

pub const UNSUPPORTED_MESSAGE: &str = "This application does not run on this machine.";

/// Decide the plan. `engine` is the located executable, already resolved
/// through symlinks by the caller; `exists` probes the file system.
pub fn plan(
    engine: Option<&Path>,
    data_dir: &Path,
    unsupported: bool,
    exists: &dyn Fn(&Path) -> bool,
) -> InstallPlan {
    if unsupported {
        return InstallPlan::Unsupported;
    }
    let Some(engine) = engine else {
        return InstallPlan::ManagedInstall {
            env_dir: data_dir.join(MANAGED_ENV_DIR),
        };
    };
    let Some(bin_dir) = engine.parent() else {
        return InstallPlan::ManagedInstall {
            env_dir: data_dir.join(MANAGED_ENV_DIR),
        };
    };
    let components: Vec<String> = engine
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    let has_pair = |a: &str, b: &str| components.windows(2).any(|w| w[0] == a && w[1] == b);
    if has_pair("uv", "tools") {
        return InstallPlan::UvToolUpgrade;
    }
    if components.iter().any(|c| c == "pipx") && components.iter().any(|c| c == "venvs") {
        return InstallPlan::PipxUpgrade;
    }
    if let Some(python) = env_python(bin_dir, exists) {
        return InstallPlan::PipUpgrade { python };
    }
    // An engine outside any environment Studio can identify: Studio installs
    // its own copy rather than touching a system interpreter.
    InstallPlan::ManagedInstall {
        env_dir: data_dir.join(MANAGED_ENV_DIR),
    }
}

/// The interpreter of the environment whose scripts directory is `bin_dir`.
fn env_python(bin_dir: &Path, exists: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let candidates: &[&str] = if cfg!(windows) {
        &["python.exe"]
    } else {
        &["python3", "python"]
    };
    candidates
        .iter()
        .map(|name| bin_dir.join(name))
        .find(|path| exists(path))
}

/// Paths inside Studio's managed environment.
pub fn managed_engine_executable(env_dir: &Path) -> PathBuf {
    if cfg!(windows) {
        env_dir.join("Scripts").join("neurobrix.exe")
    } else {
        env_dir.join("bin").join("neurobrix")
    }
}

fn managed_python(env_dir: &Path) -> PathBuf {
    if cfg!(windows) {
        env_dir.join("Scripts").join("python.exe")
    } else {
        env_dir.join("bin").join("python")
    }
}

/// Carry out `plan`. `find_tool` resolves a program on PATH (`which`).
pub fn execute(
    plan: InstallPlan,
    runner: &dyn ProcessRunner,
    find_tool: &dyn Fn(&str) -> Option<PathBuf>,
) -> Executed {
    match plan {
        InstallPlan::Unsupported => done(fail(UNSUPPORTED_MESSAGE, None)),
        InstallPlan::PipUpgrade { python } => done(upgrade_in_env(runner, find_tool, &python)),
        InstallPlan::UvToolUpgrade => match find_tool("uv") {
            Some(uv) => done(run_step(
                runner,
                &uv,
                &["tool", "upgrade", ENGINE_PACKAGE],
                "NeuroBrix engine updated to the latest version (uv tool).",
                "uv could not update the engine.",
            )),
            None => done(fail(
                "The engine was installed with uv, but uv is not on PATH.",
                None,
            )),
        },
        InstallPlan::PipxUpgrade => match find_tool("pipx") {
            Some(pipx) => done(run_step(
                runner,
                &pipx,
                &[
                    "upgrade",
                    "--pip-args=--upgrade-strategy eager",
                    ENGINE_PACKAGE,
                ],
                "NeuroBrix engine updated to the latest version (pipx).",
                "pipx could not update the engine.",
            )),
            None => done(fail(
                "The engine was installed with pipx, but pipx is not on PATH.",
                None,
            )),
        },
        InstallPlan::ManagedInstall { env_dir } => managed_install(runner, find_tool, &env_dir),
    }
}

/// Upgrade the engine inside the environment of `python`: with that
/// environment's pip when it has one, otherwise with `uv pip` aimed at the
/// same interpreter (environments created by uv carry no pip).
fn upgrade_in_env(
    runner: &dyn ProcessRunner,
    find_tool: &dyn Fn(&str) -> Option<PathBuf>,
    python: &Path,
) -> InstallOutcome {
    if pip_is_usable(runner, python) {
        return run_step(
            runner,
            python,
            PIP_UPGRADE_ARGS,
            "NeuroBrix engine updated to the latest version.",
            "pip could not update the engine.",
        );
    }
    let Some(uv) = find_tool("uv") else {
        return fail(
            "The engine's environment has no pip and uv is not on PATH, so Studio cannot update it.",
            None,
        );
    };
    let python_arg = python.to_string_lossy().into_owned();
    let mut args: Vec<&str> = vec!["pip", "install", "--python", &python_arg];
    args.extend_from_slice(UV_UPGRADE_ARGS);
    run_step(
        runner,
        &uv,
        &args,
        "NeuroBrix engine updated to the latest version (uv pip).",
        "uv could not update the engine.",
    )
}

fn pip_is_usable(runner: &dyn ProcessRunner, python: &Path) -> bool {
    matches!(
        runner.run(
            python,
            &["-m", "pip", "--version", "--disable-pip-version-check"],
            &[],
            PROBE_TIMEOUT,
        ),
        Ok(ProcessOutcome {
            exit_code: Some(0),
            ..
        })
    )
}

fn managed_install(
    runner: &dyn ProcessRunner,
    find_tool: &dyn Fn(&str) -> Option<PathBuf>,
    env_dir: &Path,
) -> Executed {
    let python = managed_python(env_dir);
    // An environment whose pip bootstrap failed keeps its interpreter: it is
    // recreated, not reused. A complete environment is kept as it is.
    let complete = python.is_file() && pip_is_usable(runner, &python);
    if !complete {
        let Some(base) = find_base_python(runner, find_tool) else {
            return done(fail(
                &format!(
                    "Python {}.{} or newer is needed to install the NeuroBrix engine. \
                     Install Python, then try again.",
                    MIN_PYTHON.0, MIN_PYTHON.1
                ),
                None,
            ));
        };
        let env_arg = env_dir.to_string_lossy().into_owned();
        let created = run_step(
            runner,
            &base,
            &["-m", "venv", "--clear", &env_arg],
            "",
            "Could not create the engine environment.",
        );
        if !created.success {
            return done(created);
        }
    }
    let installed = run_step(
        runner,
        &python,
        PIP_UPGRADE_ARGS,
        "NeuroBrix engine installed (latest version).",
        "pip could not install the engine.",
    );
    if !installed.success {
        return done(installed);
    }
    let executable = managed_engine_executable(env_dir);
    if !executable.is_file() {
        // pip succeeded but put the engine elsewhere (PIP_TARGET, PIP_PREFIX,
        // PIP_USER or a pip.conf that redirects installs).
        return done(fail(
            "pip reported success, but the engine program is not in Studio's engine environment. \
             A pip setting (PIP_TARGET, PIP_PREFIX, PIP_USER or pip.conf) redirected the install.",
            None,
        ));
    }
    Executed {
        outcome: installed,
        new_engine_path: Some(executable),
        setup_completed: false,
    }
}

/// The first `python3` / `python` / `py -3` on PATH that is new enough.
fn find_base_python(
    runner: &dyn ProcessRunner,
    find_tool: &dyn Fn(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["python", "python3"]
    } else {
        &["python3", "python"]
    };
    names
        .iter()
        .filter_map(|name| find_tool(name))
        .find(|path| python_is_new_enough(runner, path))
}

fn python_is_new_enough(runner: &dyn ProcessRunner, python: &Path) -> bool {
    let probe = "import sys; print('%d.%d' % sys.version_info[:2])";
    match runner.run(python, &["-c", probe], &[], PROBE_TIMEOUT) {
        Ok(ProcessOutcome {
            exit_code: Some(0),
            stdout,
            ..
        }) => parse_major_minor(stdout.trim()).is_some_and(|v| v >= MIN_PYTHON),
        _ => false,
    }
}

fn parse_major_minor(text: &str) -> Option<(u32, u32)> {
    let (major, minor) = text.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

fn run_step(
    runner: &dyn ProcessRunner,
    program: &Path,
    args: &[&str],
    success_message: &str,
    failure_message: &str,
) -> InstallOutcome {
    match runner.run(program, args, &[], INSTALL_TIMEOUT) {
        Ok(out) if out.exit_code == Some(0) => InstallOutcome {
            success: true,
            message: success_message.into(),
            diagnostics: None,
        },
        Ok(out) => fail(failure_message, non_empty_excerpt(&out.stderr)),
        Err(ProcessFailure::Timeout { stderr }) => fail(
            &format!(
                "{failure_message} It did not finish within {} minutes.",
                INSTALL_TIMEOUT.as_secs() / 60
            ),
            non_empty_excerpt(&stderr),
        ),
        Err(ProcessFailure::Spawn(err)) => fail(failure_message, Some(excerpt(&err))),
    }
}

fn fail(message: &str, diagnostics: Option<String>) -> InstallOutcome {
    InstallOutcome {
        success: false,
        message: message.into(),
        diagnostics,
    }
}

fn done(outcome: InstallOutcome) -> Executed {
    Executed {
        outcome,
        new_engine_path: None,
        setup_completed: false,
    }
}

/// [`execute`], then — when the install or update succeeded — the engine's own
/// `neurobrix setup -y`, run with the engine program Studio will use: the one a
/// managed install just created, else `engine` (the located program the plan was
/// made from). `on_step` is told before setup starts (the install notice shows
/// it). A setup that exits non-zero, times out or cannot start is a failure,
/// with its output as the diagnostics; the engine path of a managed install is
/// still returned so Studio keeps it.
pub fn execute_then_setup(
    plan: InstallPlan,
    engine: Option<&Path>,
    runner: &dyn ProcessRunner,
    find_tool: &dyn Fn(&str) -> Option<PathBuf>,
    on_step: &dyn Fn(Step),
) -> Executed {
    let mut executed = execute(plan, runner, find_tool);
    if !executed.outcome.success {
        return executed;
    }
    let Some(program) = executed
        .new_engine_path
        .clone()
        .or_else(|| engine.map(Path::to_path_buf))
    else {
        executed.outcome = fail(
            "The engine was installed, but Studio does not know where its program is, so its setup \
             (neurobrix setup) could not run.",
            None,
        );
        return executed;
    };
    on_step(Step::Setup);
    let setup = run_setup(runner, &program);
    if setup.success {
        executed.setup_completed = true;
        executed.outcome.message = format!("{} {}", executed.outcome.message, setup.message);
    } else {
        executed.outcome = setup;
    }
    executed
}

fn run_setup(runner: &dyn ProcessRunner, program: &Path) -> InstallOutcome {
    const FAILED: &str = "The engine was installed, but its setup (neurobrix setup) failed.";
    match runner.run(program, SETUP_ARGS, &[], SETUP_TIMEOUT) {
        Ok(out) if out.exit_code == Some(0) => InstallOutcome {
            success: true,
            message: "Its setup finished (neurobrix setup).".into(),
            diagnostics: None,
        },
        Ok(out) => fail(
            FAILED,
            non_empty_excerpt(&format!("{}{}", out.stdout, out.stderr)),
        ),
        Err(ProcessFailure::Timeout { stderr }) => fail(
            &format!(
                "{FAILED} It did not finish within {} minutes.",
                SETUP_TIMEOUT.as_secs() / 60
            ),
            non_empty_excerpt(&stderr),
        ),
        Err(ProcessFailure::Spawn(err)) => fail(FAILED, Some(excerpt(&err))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn data() -> PathBuf {
        PathBuf::from("/data/studio")
    }

    #[test]
    fn unsupported_platform_wins() {
        let plan = plan(None, &data(), true, &|_| true);
        assert_eq!(plan, InstallPlan::Unsupported);
    }

    #[test]
    fn absent_engine_gets_a_managed_install() {
        let plan = plan(None, &data(), false, &|_| false);
        assert_eq!(
            plan,
            InstallPlan::ManagedInstall {
                env_dir: data().join(MANAGED_ENV_DIR)
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn engine_in_a_virtualenv_is_upgraded_with_its_own_pip() {
        let engine = Path::new("/home/u/venv/bin/neurobrix");
        let plan = plan(Some(engine), &data(), false, &|p| {
            p == Path::new("/home/u/venv/bin/python3")
        });
        assert_eq!(
            plan,
            InstallPlan::PipUpgrade {
                python: PathBuf::from("/home/u/venv/bin/python3")
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn uv_tool_and_pipx_installs_use_their_own_tool() {
        let uv = Path::new("/home/u/.local/share/uv/tools/neurobrix/bin/neurobrix");
        assert_eq!(
            plan(Some(uv), &data(), false, &|_| true),
            InstallPlan::UvToolUpgrade
        );
        let pipx = Path::new("/home/u/.local/pipx/venvs/neurobrix/bin/neurobrix");
        assert_eq!(
            plan(Some(pipx), &data(), false, &|_| true),
            InstallPlan::PipxUpgrade
        );
    }

    #[cfg(unix)]
    #[test]
    fn engine_outside_any_environment_gets_a_managed_install() {
        let engine = Path::new("/usr/local/bin/neurobrix");
        assert_eq!(
            plan(Some(engine), &data(), false, &|_| false),
            InstallPlan::ManagedInstall {
                env_dir: data().join(MANAGED_ENV_DIR)
            }
        );
    }

    struct Recorder {
        calls: Mutex<Vec<(PathBuf, Vec<String>)>>,
        exit: i32,
    }

    impl ProcessRunner for Recorder {
        fn run(
            &self,
            program: &Path,
            args: &[&str],
            _env: &[(String, String)],
            _timeout: Duration,
        ) -> Result<ProcessOutcome, ProcessFailure> {
            self.calls.lock().unwrap().push((
                program.to_path_buf(),
                args.iter().map(|a| (*a).to_owned()).collect(),
            ));
            Ok(ProcessOutcome {
                exit_code: Some(self.exit),
                stdout: String::new(),
                stderr: "boom".into(),
            })
        }
    }

    #[test]
    fn pip_upgrade_runs_eager_upgrade_of_the_engine_package() {
        let runner = Recorder {
            calls: Mutex::new(Vec::new()),
            exit: 0,
        };
        let python = PathBuf::from("/venv/bin/python3");
        let result = execute(
            InstallPlan::PipUpgrade {
                python: python.clone(),
            },
            &runner,
            &|_| None,
        );
        assert!(result.outcome.success);
        let calls = runner.calls.lock().unwrap();
        // pip is probed first, then used.
        assert_eq!(calls.len(), 2);
        assert!(calls[0].1.join(" ").starts_with("-m pip --version"));
        assert_eq!(calls[1].0, python);
        let args = calls[1].1.join(" ");
        assert!(args.contains("pip install --upgrade --upgrade-strategy eager"));
        assert!(args.ends_with(ENGINE_PACKAGE));
    }

    #[test]
    fn an_environment_without_pip_is_updated_with_uv_pip_on_its_interpreter() {
        let runner = Recorder {
            calls: Mutex::new(Vec::new()),
            exit: 1,
        };
        let result = execute(
            InstallPlan::PipUpgrade {
                python: PathBuf::from("/venv/bin/python3"),
            },
            &runner,
            &|name| (name == "uv").then(|| PathBuf::from("/bin/uv")),
        );
        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].0, PathBuf::from("/bin/uv"));
        assert_eq!(
            calls[1].1.join(" "),
            format!("pip install --python /venv/bin/python3 --upgrade {ENGINE_PACKAGE}")
        );
        // The recorder fails every call: the uv failure is reported verbatim.
        assert!(!result.outcome.success);
        assert_eq!(result.outcome.diagnostics.as_deref(), Some("boom"));
        assert!(result.new_engine_path.is_none());
    }

    #[test]
    fn pipx_and_uv_tool_upgrades_bring_the_libraries_up_too() {
        let runner = Recorder {
            calls: Mutex::new(Vec::new()),
            exit: 0,
        };
        let tools = |name: &str| Some(PathBuf::from(format!("/bin/{name}")));
        execute(InstallPlan::PipxUpgrade, &runner, &tools);
        execute(InstallPlan::UvToolUpgrade, &runner, &tools);
        let calls = runner.calls.lock().unwrap();
        assert_eq!(
            calls[0].1.join(" "),
            format!("upgrade --pip-args=--upgrade-strategy eager {ENGINE_PACKAGE}")
        );
        assert_eq!(
            calls[1].1.join(" "),
            format!("tool upgrade {ENGINE_PACKAGE}")
        );
    }

    #[test]
    fn an_environment_without_pip_or_uv_is_refused_by_name() {
        let runner = Recorder {
            calls: Mutex::new(Vec::new()),
            exit: 1,
        };
        let result = execute(
            InstallPlan::PipUpgrade {
                python: PathBuf::from("/venv/bin/python3"),
            },
            &runner,
            &|_| None,
        );
        assert!(!result.outcome.success);
        assert!(result
            .outcome
            .message
            .contains("no pip and uv is not on PATH"));
    }

    #[test]
    fn unsupported_plan_reports_the_neutral_message() {
        let runner = Recorder {
            calls: Mutex::new(Vec::new()),
            exit: 0,
        };
        let result = execute(InstallPlan::Unsupported, &runner, &|_| None);
        assert!(!result.outcome.success);
        assert_eq!(result.outcome.message, UNSUPPORTED_MESSAGE);
        assert!(runner.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn missing_python_is_refused_by_name() {
        let runner = Recorder {
            calls: Mutex::new(Vec::new()),
            exit: 0,
        };
        let result = execute(
            InstallPlan::ManagedInstall {
                env_dir: PathBuf::from("/nonexistent/engine-env"),
            },
            &runner,
            &|_| None,
        );
        assert!(!result.outcome.success);
        assert!(result.outcome.message.contains("Python 3.10"));
    }

    fn scratch_env(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nbx-installer-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let python = managed_python(&dir);
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, b"").unwrap();
        dir
    }

    #[test]
    fn a_redirected_install_is_not_reported_as_success() {
        let env_dir = scratch_env("redirect");
        let runner = Recorder {
            calls: Mutex::new(Vec::new()),
            exit: 0,
        };
        let result = execute(
            InstallPlan::ManagedInstall {
                env_dir: env_dir.clone(),
            },
            &runner,
            &|_| None,
        );
        assert!(!result.outcome.success);
        assert!(result.outcome.message.contains("redirected"));
        assert!(result.new_engine_path.is_none());
        let _ = std::fs::remove_dir_all(env_dir);
    }

    #[test]
    fn an_environment_without_pip_is_recreated_not_reused() {
        let env_dir = scratch_env("incomplete");
        let runner = Recorder {
            calls: Mutex::new(Vec::new()),
            exit: 1,
        };
        let result = execute(
            InstallPlan::ManagedInstall {
                env_dir: env_dir.clone(),
            },
            &runner,
            &|_| None,
        );
        // pip is probed in the existing environment, found unusable, and the
        // installer goes looking for a base Python to recreate it.
        assert!(!result.outcome.success);
        assert!(result.outcome.message.contains("Python 3.10"));
        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].1.join(" ").starts_with("-m pip --version"));
        let _ = std::fs::remove_dir_all(env_dir);
    }

    #[test]
    fn parses_python_versions() {
        assert_eq!(parse_major_minor("3.12"), Some((3, 12)));
        assert_eq!(parse_major_minor("garbage"), None);
    }

    /// Answers each call by its arguments: `setup_exit` for the engine's setup, 0 for everything else; records calls.
    struct SetupRunner {
        calls: Mutex<Vec<(PathBuf, Vec<String>)>>,
        setup_exit: i32,
        install_exit: i32,
    }

    impl ProcessRunner for SetupRunner {
        fn run(
            &self,
            program: &Path,
            args: &[&str],
            _env: &[(String, String)],
            _timeout: Duration,
        ) -> Result<ProcessOutcome, ProcessFailure> {
            self.calls.lock().unwrap().push((
                program.to_path_buf(),
                args.iter().map(|a| (*a).to_owned()).collect(),
            ));
            let is_setup = args == SETUP_ARGS;
            Ok(ProcessOutcome {
                exit_code: Some(if is_setup {
                    self.setup_exit
                } else {
                    self.install_exit
                }),
                stdout: if is_setup {
                    "Plan: triton -> install\n".into()
                } else {
                    String::new()
                },
                stderr: if is_setup {
                    "setup exploded".into()
                } else {
                    String::new()
                },
            })
        }
    }

    fn setup_runner(install_exit: i32, setup_exit: i32) -> SetupRunner {
        SetupRunner {
            calls: Mutex::new(Vec::new()),
            setup_exit,
            install_exit,
        }
    }

    #[test]
    fn an_update_runs_the_engines_setup_with_the_located_engine_after_pip() {
        let runner = setup_runner(0, 0);
        let engine = PathBuf::from("/venv/bin/neurobrix");
        let seen: Mutex<Vec<Step>> = Mutex::new(Vec::new());
        let result = execute_then_setup(
            InstallPlan::PipUpgrade {
                python: PathBuf::from("/venv/bin/python3"),
            },
            Some(&engine),
            &runner,
            &|_| None,
            &|s| seen.lock().unwrap().push(s),
        );
        assert!(result.outcome.success, "{}", result.outcome.message);
        assert!(result.setup_completed);
        assert!(result.outcome.message.contains("neurobrix setup"));
        let calls = runner.calls.lock().unwrap();
        let last = calls.last().unwrap();
        assert_eq!(last.0, engine);
        assert_eq!(last.1, vec!["setup".to_owned(), "-y".to_owned()]);
        assert!(calls[..calls.len() - 1]
            .iter()
            .all(|(_, a)| a != &vec!["setup".to_owned(), "-y".to_owned()]));
        assert_eq!(*seen.lock().unwrap(), vec![Step::Setup]);
    }

    #[test]
    fn a_uv_tool_or_pipx_update_runs_the_setup_too() {
        for plan in [InstallPlan::UvToolUpgrade, InstallPlan::PipxUpgrade] {
            let runner = setup_runner(0, 0);
            let engine = PathBuf::from("/tools/bin/neurobrix");
            let result = execute_then_setup(
                plan,
                Some(&engine),
                &runner,
                &|name| Some(PathBuf::from(format!("/usr/bin/{name}"))),
                &|_| {},
            );
            assert!(
                result.outcome.success && result.setup_completed,
                "{}",
                result.outcome.message
            );
            assert_eq!(runner.calls.lock().unwrap().last().unwrap().0, engine);
        }
    }

    #[test]
    fn a_failed_setup_is_a_failure_with_its_output_and_records_nothing() {
        let runner = setup_runner(0, 3);
        let engine = PathBuf::from("/venv/bin/neurobrix");
        let result = execute_then_setup(
            InstallPlan::PipUpgrade {
                python: PathBuf::from("/venv/bin/python3"),
            },
            Some(&engine),
            &runner,
            &|_| None,
            &|_| {},
        );
        assert!(!result.outcome.success);
        assert!(!result.setup_completed);
        assert!(
            result
                .outcome
                .message
                .contains("its setup (neurobrix setup) failed"),
            "{}",
            result.outcome.message
        );
        let diagnostics = result.outcome.diagnostics.unwrap_or_default();
        assert!(
            diagnostics.contains("setup exploded") && diagnostics.contains("Plan: triton"),
            "{diagnostics}"
        );
    }

    #[test]
    fn a_failed_install_never_runs_the_setup() {
        let runner = setup_runner(1, 0);
        let engine = PathBuf::from("/venv/bin/neurobrix");
        let seen: Mutex<Vec<Step>> = Mutex::new(Vec::new());
        let result = execute_then_setup(
            InstallPlan::PipUpgrade {
                python: PathBuf::from("/venv/bin/python3"),
            },
            Some(&engine),
            &runner,
            &|_| None,
            &|s| seen.lock().unwrap().push(s),
        );
        assert!(!result.outcome.success && !result.setup_completed);
        assert!(runner
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|(_, a)| a != &vec!["setup".to_owned(), "-y".to_owned()]));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn an_unsupported_machine_runs_no_setup() {
        let runner = setup_runner(0, 0);
        let result =
            execute_then_setup(InstallPlan::Unsupported, None, &runner, &|_| None, &|_| {});
        assert!(!result.outcome.success && !result.setup_completed);
        assert!(runner.calls.lock().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_managed_install_runs_the_setup_of_the_engine_it_just_created() {
        let dir = std::env::temp_dir().join(format!("studio-setup-test-{}", std::process::id()));
        let env_dir = dir.join(MANAGED_ENV_DIR);
        std::fs::create_dir_all(env_dir.join("bin")).unwrap();
        std::fs::write(env_dir.join("bin").join("python"), "").unwrap(); // a complete environment, kept
        std::fs::write(env_dir.join("bin").join("neurobrix"), "").unwrap(); // what pip leaves there
        let runner = setup_runner(0, 0);
        let result = execute_then_setup(
            InstallPlan::ManagedInstall {
                env_dir: env_dir.clone(),
            },
            None,
            &runner,
            &|_| None,
            &|_| {},
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            result.outcome.success && result.setup_completed,
            "{}",
            result.outcome.message
        );
        assert_eq!(
            result.new_engine_path.as_deref(),
            Some(managed_engine_executable(&env_dir).as_path())
        );
        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls.last().unwrap().0, managed_engine_executable(&env_dir));
        assert_eq!(
            calls.last().unwrap().1,
            vec!["setup".to_owned(), "-y".to_owned()]
        );
    }
}

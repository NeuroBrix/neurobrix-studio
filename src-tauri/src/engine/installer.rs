//! Engine installer: installs the latest `neurobrix` when none is found and
//! upgrades an installed one, through the standard Python package tools only.
//!
//! Contract
//! - Input: the located engine executable (if any) and Studio's data directory.
//! - Output: an [`InstallOutcome`] (what happened, in words) and, after a fresh
//!   install, the engine path Studio must remember.
//! - Refusals, by name: no supported platform, no Python the engine can run on
//!   (each one found and why: see [`super::managed_env`], which also installs
//!   one through uv when the machine has none), a package tool that failed or
//!   timed out.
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

use super::interpreters::{Machine, Platform};
use super::managed_env;
use super::nibux;
use super::process::{ProcessFailure, ProcessOutcome, ProcessRunner};
use super::terminal::normalize_terminal_output;
use super::uv_provision::{self, Download};
use super::DIAGNOSTIC_LIMIT;

/// The package Studio installs and keeps current.
pub const ENGINE_PACKAGE: &str = "neurobrix";
/// Studio's own engine environment, under the app data directory.
pub const MANAGED_ENV_DIR: &str = "engine-env";
/// A full engine install downloads several packages on a slow link.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(1800);
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// `neurobrix setup` downloads and verifies a compute build (a PyTorch wheel can
/// be gigabytes on a slow link).
const SETUP_TIMEOUT: Duration = Duration::from_secs(3600);
/// The engine's setup, non-interactive (its documented `-y` / `--yes`).
pub const SETUP_ARGS: &[&str] = &["setup", "-y"];

/// The compute branch `neurobrix setup --branch` installs: the engine's two branches and
/// nothing else. No branch chosen leaves the choice to the engine's own setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineBranch {
    Pytorch,
    Triton,
}

impl EngineBranch {
    /// Reads the branch the web view asked for; any other value is refused by name.
    pub fn parse(asked: Option<&str>) -> Result<Option<Self>, String> {
        match asked.map(str::trim) {
            None | Some("") => Ok(None),
            Some("pytorch") => Ok(Some(Self::Pytorch)),
            Some("triton") => Ok(Some(Self::Triton)),
            Some(other) => Err(format!(
                "The engine has no branch named \"{other}\". Choose pytorch or triton."
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pytorch => "pytorch",
            Self::Triton => "triton",
        }
    }
}

/// The arguments of `neurobrix setup -y`, with `--branch <b>` when a branch was chosen.
pub fn setup_args(branch: Option<EngineBranch>) -> Vec<&'static str> {
    let mut args = SETUP_ARGS.to_vec();
    if let Some(branch) = branch {
        args.extend(["--branch", branch.as_str()]);
    }
    args
}

/// `pip install` arguments that bring the engine and its dependencies to
/// the newest versions the configured index allows.
pub(crate) const PIP_UPGRADE_ARGS: &[&str] = &[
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
    /// The engine lives inside Studio's own managed environment with pip:
    /// upgrade it there. Foreign virtualenvs are never upgraded in place.
    PipUpgrade { python: PathBuf },
    /// The engine was installed as a uv tool: `uv tool upgrade`, which
    /// upgrades every package of the tool environment.
    UvToolUpgrade,
    /// The engine was installed with pipx: `pipx upgrade` with pip's eager
    /// strategy, so the engine's libraries reach their latest too.
    PipxUpgrade,
    /// No engine, or an engine in an external environment Studio does not own:
    /// create or update Studio's own environment and use that instead.
    ManagedInstall { env_dir: PathBuf },
    /// The located engine is an editable / source install (PEP 610
    /// `direct_url.json` with `dir_info.editable == true`, a `neurobrix` `.pth`
    /// path hook, or `neurobrix.egg-link`): never touch or overwrite it.
    EditableUntouched { engine: PathBuf },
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_log: Option<String>,
}

/// Result of [`execute`]: the outcome and, after a managed install, the
/// engine executable Studio must store as its configured path.
pub struct Executed {
    pub outcome: InstallOutcome,
    pub new_engine_path: Option<PathBuf>,
    /// True once the engine's `neurobrix setup` finished with exit code 0.
    pub setup_completed: bool,
    /// True when the plan intentionally made no changes (e.g. an editable
    /// source install left untouched), so callers must preserve existing
    /// setup bookkeeping instead of overwriting it.
    pub skipped: bool,
}

/// The step [`execute_then_setup`] is in, told to the caller as it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Step {
    /// No Python of the machine can run the engine: Studio is installing one (uv).
    Python,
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
    let managed_dir = data_dir.join(MANAGED_ENV_DIR);
    let managed_or_editable = || {
        if env_has_editable_engine(&managed_dir) {
            InstallPlan::EditableUntouched {
                engine: managed_engine_executable(Platform::current(), &managed_dir),
            }
        } else {
            InstallPlan::ManagedInstall {
                env_dir: managed_dir.clone(),
            }
        }
    };
    let Some(engine) = engine else {
        return managed_or_editable();
    };
    if is_editable_install(engine) {
        return InstallPlan::EditableUntouched {
            engine: engine.to_path_buf(),
        };
    }
    let Some(bin_dir) = engine.parent() else {
        return managed_or_editable();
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
    // Only upgrade in place inside Studio's own managed environment (`data_dir/engine-env`).
    // Any external / unmanaged user virtualenv on PATH is never mutated in place: Studio
    // installs its own copy in `data_dir/engine-env` and switches to it.
    if is_inside_managed_env(engine, &managed_dir) {
        if let Some(python) = env_python(bin_dir, exists) {
            return InstallPlan::PipUpgrade { python };
        }
    }
    managed_or_editable()
}

/// True when `engine` lives inside Studio's own managed environment (`managed_dir`).
/// Checks both lexical prefix and canonical paths (when resolvable) so platform symlinks
/// (such as `/var` -> `/private/var`) never misclassify Studio's own environment.
pub(crate) fn is_inside_managed_env(engine: &Path, managed_dir: &Path) -> bool {
    if engine.starts_with(managed_dir) {
        return true;
    }
    match (
        std::fs::canonicalize(engine),
        std::fs::canonicalize(managed_dir),
    ) {
        (Ok(canon_engine), Ok(canon_managed)) => canon_engine.starts_with(canon_managed),
        _ => false,
    }
}

/// True when `engine` belongs to an editable / source install of `neurobrix`:
/// - PEP 610 `neurobrix-*.dist-info/direct_url.json` with `dir_info.editable == true`
/// - an exact `neurobrix` editable `.pth` hook (`_editable_impl_neurobrix.pth`,
///   `__editable__.neurobrix-*.pth`, `neurobrix.pth`)
/// - a legacy `neurobrix.egg-link`
pub fn is_editable_install(engine: &Path) -> bool {
    let Some(bin_dir) = engine.parent() else {
        return false;
    };
    let Some(env_root) = bin_dir.parent() else {
        return false;
    };
    env_has_editable_engine(env_root)
}

/// True when the Python environment rooted at `env_root` contains an editable /
/// source install of `neurobrix`.
pub(crate) fn env_has_editable_engine(env_root: &Path) -> bool {
    candidate_site_packages(env_root)
        .iter()
        .any(|site_packages| site_packages_has_editable_engine(site_packages))
}

/// True only for `.pth` editable hooks whose package name matches `ENGINE_PACKAGE`
/// on an exact package-name boundary (never unrelated packages such as
/// `neurobrix_tools` or `neurobrix_plugins`).
fn is_engine_editable_pth(lowercase_name: &str) -> bool {
    let Some(stem) = lowercase_name.strip_suffix(".pth") else {
        return false;
    };
    if stem == ENGINE_PACKAGE
        || stem == format!("_editable_impl_{ENGINE_PACKAGE}")
        || stem == format!("editable_{ENGINE_PACKAGE}")
        || stem == format!("_{ENGINE_PACKAGE}_editable")
    {
        return true;
    }
    if let Some(rest) = stem.strip_prefix("__editable__.") {
        if rest == ENGINE_PACKAGE || rest.starts_with(&format!("{ENGINE_PACKAGE}-")) {
            return true;
        }
    }
    false
}

fn candidate_site_packages(env_root: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    // Windows virtualenv layout
    let win_sp = env_root.join("Lib").join("site-packages");
    if win_sp.is_dir() {
        dirs.push(win_sp);
    }
    // Unix virtualenv layouts (`lib/python3.x/site-packages`, `lib64/python3.x/site-packages`)
    for lib in ["lib", "lib64"] {
        let lib_dir = env_root.join(lib);
        if let Ok(entries) = std::fs::read_dir(&lib_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if name.starts_with("python") {
                    let sp = entry.path().join("site-packages");
                    if sp.is_dir() {
                        dirs.push(sp);
                    }
                }
            }
        }
    }
    // Flat layout fallback
    let flat_sp = env_root.join("site-packages");
    if flat_sp.is_dir() {
        dirs.push(flat_sp);
    }
    dirs
}

fn site_packages_has_editable_engine(site_packages: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(site_packages) else {
        return false;
    };
    let dist_prefix = format!("{ENGINE_PACKAGE}-");
    let egg_link = format!("{ENGINE_PACKAGE}.egg-link");
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let path = entry.path();
        if name.starts_with(&dist_prefix) && name.ends_with(".dist-info") && path.is_dir() {
            let direct_url = path.join("direct_url.json");
            if let Ok(raw) = std::fs::read_to_string(&direct_url) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                    if val
                        .get("dir_info")
                        .and_then(|d| d.get("editable"))
                        .and_then(|e| e.as_bool())
                        == Some(true)
                    {
                        return true;
                    }
                }
            }
        }
        if is_engine_editable_pth(&name) && path.is_file() {
            return true;
        }
        if name == egg_link && path.is_file() {
            return true;
        }
    }
    false
}

/// The interpreter of the environment whose scripts directory is `bin_dir`.
fn env_python(bin_dir: &Path, exists: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let platform = Platform::current();
    let stems: &[&str] = if platform == Platform::Windows {
        &["python"]
    } else {
        &["python3", "python"]
    };
    stems
        .iter()
        .map(|stem| platform.join(bin_dir, &[&platform.program(stem)]))
        .find(|path| exists(path))
}

/// Paths inside Studio's managed environment, in `platform`'s layout.
pub fn managed_engine_executable(platform: Platform, env_dir: &Path) -> PathBuf {
    platform.env_program(env_dir, "neurobrix")
}

pub(crate) fn managed_python(platform: Platform, env_dir: &Path) -> PathBuf {
    platform.env_program(env_dir, "python")
}

/// Carry out `plan`. `find_tool` resolves a program on PATH (`which`).
pub fn execute(
    plan: InstallPlan,
    runner: &dyn ProcessRunner,
    find_tool: &dyn Fn(&str) -> Option<PathBuf>,
) -> Executed {
    match plan {
        InstallPlan::EditableUntouched { .. } => Executed {
            outcome: InstallOutcome {
                success: true,
                message: "The engine is an editable source install and was left untouched.".into(),
                diagnostics: None,
                full_log: None,
            },
            new_engine_path: None,
            setup_completed: false,
            skipped: true,
        },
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
        InstallPlan::ManagedInstall { env_dir } => upgrade_managed_env(runner, &env_dir, Platform::current()).unwrap_or_else(|| {
            done(fail(
                "Studio's engine environment is missing or incomplete; it is built with the engine's setup.",
                None,
            ))
        }),
    }
}

/// The folder where uv puts the programs of the tools it installs (`uv tool dir --bin`), as uv
/// itself reports it: where NBX Code's `nibux` lands.
pub fn nbx_code_tool_bin(runner: &dyn ProcessRunner, uv: &Path) -> Result<PathBuf, String> {
    let out = runner
        .run(uv, &["tool", "dir", "--bin"], &[], PROBE_TIMEOUT)
        .map_err(|e| match e {
            ProcessFailure::Spawn(why) => format!("Studio could not start uv: {why}"),
            ProcessFailure::Timeout { .. } => {
                "uv did not say where its tools go in time.".to_owned()
            }
        })?;
    let dir = out.stdout.trim();
    if out.exit_code != Some(0) || dir.is_empty() {
        return Err(format!(
            "uv could not say where its tools go.{}",
            non_empty_tail_excerpt(&out.stderr)
                .map(|e| format!(" {e}"))
                .unwrap_or_default()
        ));
    }
    Ok(PathBuf::from(dir))
}

/// Install NBX Code as its own uv tool (`uv tool install nbx-code`, its own isolated environment on
/// a Python uv provides), or bring it to its latest (`uv tool upgrade nbx-code`) when it is already
/// there. The engine's environment is never touched, so the engine never moves.
pub fn install_nbx_code(
    runner: &dyn ProcessRunner,
    find_tool: &dyn Fn(&str) -> Option<PathBuf>,
    host: &Host,
    data_dir: &Path,
    exists: &dyn Fn(&Path) -> bool,
) -> InstallOutcome {
    let uv = match uv_provision::locate_or_fetch(
        host.platform,
        host.machine,
        host.download,
        find_tool,
        data_dir,
    ) {
        Ok(uv) => uv,
        Err(why) => {
            return fail(
                &format!("Studio could not get uv to install NBX Code: {why}"),
                None,
            )
        }
    };
    let bin = match nbx_code_tool_bin(runner, &uv) {
        Ok(bin) => bin,
        Err(why) => return fail(&why, None),
    };
    let nibux = host.platform.join(&bin, &[&host.platform.program("nibux")]);
    let args: &[&str] = if exists(&nibux) {
        &["tool", "upgrade", nibux::NBX_CODE_PACKAGE]
    } else {
        // the Python uv provides in Studio's folder, never one found on the machine
        &[
            "tool",
            "install",
            "--python-preference",
            "only-managed",
            nibux::NBX_CODE_PACKAGE,
        ]
    };
    let installed = run_step_in(
        runner,
        &uv,
        args,
        &uv_provision::uv_env(data_dir),
        "NBX Code installed (latest version).",
        "uv could not install NBX Code.",
    );
    if installed.success && !exists(&nibux) {
        return fail(
            &format!(
                "NBX Code was installed, but its nibux program is not in uv's tool folder ({}).",
                bin.display()
            ),
            None,
        );
    }
    installed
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

pub(crate) fn pip_is_usable(runner: &dyn ProcessRunner, python: &Path) -> bool {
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

/// Bring the engine up to date inside Studio's environment when that
/// environment is complete (an interpreter with a usable pip); `None` when it
/// must be built (missing, or its pip bootstrap failed: it is recreated, not
/// reused).
fn upgrade_managed_env(
    runner: &dyn ProcessRunner,
    env_dir: &Path,
    platform: Platform,
) -> Option<Executed> {
    let python = managed_python(platform, env_dir);
    if !(python.is_file() && pip_is_usable(runner, &python)) {
        return None;
    }
    let installed = run_step(
        runner,
        &python,
        PIP_UPGRADE_ARGS,
        "NeuroBrix engine installed (latest version).",
        "pip could not install the engine.",
    );
    if !installed.success {
        return Some(done(installed));
    }
    let executable = managed_engine_executable(platform, env_dir);
    if !executable.is_file() {
        // pip succeeded but put the engine elsewhere (PIP_TARGET, PIP_PREFIX,
        // PIP_USER or a pip.conf that redirects installs).
        return Some(done(fail(
            "pip reported success, but the engine program is not in Studio's engine environment. \
             A pip setting (PIP_TARGET, PIP_PREFIX, PIP_USER or pip.conf) redirected the install.",
            None,
        )));
    }
    Some(Executed {
        outcome: installed,
        new_engine_path: Some(executable),
        setup_completed: false,
        skipped: false,
    })
}

/// Bound a failure diagnostic to its last `DIAGNOSTIC_LIMIT` characters
/// (preserving UTF-8 character boundaries), since installer/setup errors
/// appear at the end of the output, never at the head.
fn tail_excerpt(text: &str) -> String {
    let trimmed = text.trim();
    let total = trimmed.chars().count();
    if total <= DIAGNOSTIC_LIMIT {
        return trimmed.to_owned();
    }
    let tail: String = trimmed.chars().skip(total - DIAGNOSTIC_LIMIT).collect();
    format!("…{tail}")
}

fn non_empty_tail_excerpt(text: &str) -> Option<String> {
    let normalized = normalize_terminal_output(text);
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(tail_excerpt(trimmed))
    }
}

fn non_empty_trimmed(text: &str) -> Option<String> {
    let normalized = normalize_terminal_output(text);
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Build the full combined log (`stdout` and `stderr`) for expansion in the UI.
fn combine_output(stdout: &str, stderr: &str) -> Option<String> {
    match (non_empty_trimmed(stdout), non_empty_trimmed(stderr)) {
        (Some(out), Some(err)) => Some(format!("{out}\n\n--- stderr ---\n{err}")),
        (None, Some(err)) => Some(err),
        (Some(out), None) => Some(out),
        (None, None) => None,
    }
}

/// Format a failed subprocess's output into `(concise_diagnostics, full_log)`:
/// - `concise_diagnostics` prioritizes non-empty `stderr` (tail), falling back
///   to the tail of `stdout` when `stderr` is empty.
/// - `full_log` preserves both `stdout` and `stderr` in full.
fn failure_diagnostics(stdout: &str, stderr: &str) -> (Option<String>, Option<String>) {
    let diagnostics = non_empty_tail_excerpt(stderr).or_else(|| non_empty_tail_excerpt(stdout));
    let full_log = combine_output(stdout, stderr);
    (diagnostics, full_log)
}

pub(crate) fn run_step(
    runner: &dyn ProcessRunner,
    program: &Path,
    args: &[&str],
    success_message: &str,
    failure_message: &str,
) -> InstallOutcome {
    run_step_in(runner, program, args, &[], success_message, failure_message)
}

/// [`run_step`] with `env` added to the program's environment.
pub(crate) fn run_step_in(
    runner: &dyn ProcessRunner,
    program: &Path,
    args: &[&str],
    env: &[(String, String)],
    success_message: &str,
    failure_message: &str,
) -> InstallOutcome {
    match runner.run(program, args, env, INSTALL_TIMEOUT) {
        Ok(out) if out.exit_code == Some(0) => InstallOutcome {
            success: true,
            message: success_message.into(),
            diagnostics: None,
            full_log: None,
        },
        Ok(out) => {
            let (diagnostics, full_log) = failure_diagnostics(&out.stdout, &out.stderr);
            fail_with_log(failure_message, diagnostics, full_log)
        }
        Err(ProcessFailure::Timeout { stderr }) => fail_with_log(
            &format!(
                "{failure_message} It did not finish within {} minutes.",
                INSTALL_TIMEOUT.as_secs() / 60
            ),
            non_empty_tail_excerpt(&stderr),
            non_empty_trimmed(&stderr),
        ),
        Err(ProcessFailure::Spawn(err)) => fail_with_log(
            failure_message,
            non_empty_tail_excerpt(&err),
            non_empty_trimmed(&err),
        ),
    }
}

pub(crate) fn fail(message: &str, diagnostics: Option<String>) -> InstallOutcome {
    fail_with_log(message, diagnostics, None)
}

pub(crate) fn fail_with_log(
    message: &str,
    diagnostics: Option<String>,
    full_log: Option<String>,
) -> InstallOutcome {
    InstallOutcome {
        success: false,
        message: message.into(),
        diagnostics,
        full_log,
    }
}

fn done(outcome: InstallOutcome) -> Executed {
    Executed {
        outcome,
        new_engine_path: None,
        setup_completed: false,
        skipped: false,
    }
}

/// The machine Studio runs on, as the managed environment needs it: its
/// files and variables, its platform's layout, and Studio's HTTP client.
#[derive(Clone, Copy)]
pub struct Host<'a> {
    pub machine: &'a dyn Machine,
    pub platform: Platform,
    pub download: &'a dyn Download,
    /// Studio's first-run journal: one line per step, written as it happens.
    pub journal: &'a dyn Fn(&str),
    /// The compute branch the engine's setup installs (`--branch`), when one was chosen.
    pub branch: Option<EngineBranch>,
}

/// [`execute`], then - when the install or update succeeded - the engine's own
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
    host: &Host,
) -> Executed {
    let Host {
        machine,
        platform,
        download,
        journal,
        branch,
    } = *host;
    if matches!(plan, InstallPlan::EditableUntouched { .. }) {
        return execute(plan, runner, find_tool);
    }
    if let InstallPlan::ManagedInstall { env_dir } = &plan {
        // a complete environment is updated and set up in place; one that is
        // missing, incomplete or whose setup fails is (re)built from the newest
        // Python the engine accepts
        if let Some(updated) = upgrade_managed_env(runner, env_dir, platform) {
            if !updated.outcome.success {
                return updated;
            }
            on_step(Step::Setup);
            let setup = run_setup(
                runner,
                updated.new_engine_path.as_deref().unwrap_or(env_dir),
                branch,
            );
            if setup.success {
                return Executed {
                    outcome: InstallOutcome {
                        success: true,
                        message: format!("{} {}", updated.outcome.message, setup.message),
                        diagnostics: None,
                        full_log: None,
                    },
                    new_engine_path: updated.new_engine_path,
                    setup_completed: true,
                    skipped: false,
                };
            }
        }
        let data_dir = env_dir.parent().unwrap_or(env_dir);
        return managed_env::build(
            env_dir,
            &managed_env::Tools {
                platform,
                machine,
                runner,
                find_tool,
                download,
                data_dir,
                on_step,
                journal,
                branch,
            },
        );
    }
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
    let setup = run_setup(runner, &program, branch);
    if setup.success {
        executed.setup_completed = true;
        executed.outcome.message = format!("{} {}", executed.outcome.message, setup.message);
    } else {
        executed.outcome = setup;
    }
    executed
}

pub(crate) fn run_setup(
    runner: &dyn ProcessRunner,
    program: &Path,
    branch: Option<EngineBranch>,
) -> InstallOutcome {
    const FAILED: &str = "The engine was installed, but its setup (neurobrix setup) failed.";
    match runner.run(program, &setup_args(branch), &[], SETUP_TIMEOUT) {
        Ok(out) if out.exit_code == Some(0) => InstallOutcome {
            success: true,
            message: "Its setup finished (neurobrix setup).".into(),
            diagnostics: None,
            full_log: None,
        },
        Ok(out) => {
            let (diagnostics, full_log) = failure_diagnostics(&out.stdout, &out.stderr);
            fail_with_log(FAILED, diagnostics, full_log)
        }
        Err(ProcessFailure::Timeout { stderr }) => fail_with_log(
            &format!(
                "{FAILED} It did not finish within {} minutes.",
                SETUP_TIMEOUT.as_secs() / 60
            ),
            non_empty_tail_excerpt(&stderr),
            non_empty_trimmed(&stderr),
        ),
        Err(ProcessFailure::Spawn(err)) => fail_with_log(
            FAILED,
            non_empty_tail_excerpt(&err),
            non_empty_trimmed(&err),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::interpreters::tests::FakeMachine;
    use crate::engine::uv_provision::tests::NoDownload;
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
    fn engine_in_managed_env_is_upgraded_with_its_own_pip() {
        let managed = data().join(MANAGED_ENV_DIR);
        let engine = managed.join("bin").join("neurobrix");
        let python = managed.join("bin").join("python3");
        let plan = plan(Some(&engine), &data(), false, &|p| p == python);
        assert_eq!(plan, InstallPlan::PipUpgrade { python });
    }

    #[cfg(unix)]
    #[test]
    fn foreign_virtualenv_is_never_upgraded_in_place() {
        let engine = Path::new("/home/u/venv/bin/neurobrix");
        let plan = plan(Some(engine), &data(), false, &|p| {
            p == Path::new("/home/u/venv/bin/python3")
        });
        assert_eq!(
            plan,
            InstallPlan::ManagedInstall {
                env_dir: data().join(MANAGED_ENV_DIR)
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

    /// One recorded call: the program, its arguments, its added environment.
    type ToolCall = (PathBuf, Vec<String>, Vec<(String, String)>);

    /// A runner that records each call with its environment and answers `uv tool dir --bin`.
    struct ToolRunner {
        calls: Mutex<Vec<ToolCall>>,
        exit: i32,
    }

    impl ProcessRunner for ToolRunner {
        fn run(
            &self,
            program: &Path,
            args: &[&str],
            env: &[(String, String)],
            _timeout: Duration,
        ) -> Result<ProcessOutcome, ProcessFailure> {
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            let bin = args == ["tool", "dir", "--bin"];
            self.calls
                .lock()
                .unwrap()
                .push((program.to_path_buf(), args, env.to_vec()));
            Ok(ProcessOutcome {
                exit_code: Some(if bin { 0 } else { self.exit }),
                stdout: if bin {
                    "/home/u/.local/bin\n".into()
                } else {
                    String::new()
                },
                stderr: String::new(),
            })
        }
    }

    fn tool_host() -> Host<'static> {
        Host {
            machine: &crate::engine::interpreters::SystemMachine,
            platform: crate::engine::interpreters::Platform::MacOs,
            download: &NoDownload,
            journal: &|_| {},
            branch: None,
        }
    }

    const NIBUX_IN_TOOL_BIN: &str = "/home/u/.local/bin/nibux";

    #[test]
    fn uv_reports_where_its_tools_programs_go() {
        let runner = ToolRunner {
            calls: Mutex::new(Vec::new()),
            exit: 0,
        };
        assert_eq!(
            nbx_code_tool_bin(&runner, Path::new("/opt/uv/uv")),
            Ok(PathBuf::from("/home/u/.local/bin"))
        );
    }

    #[test]
    fn nbx_code_is_installed_as_its_own_uv_tool_never_in_the_engine_environment() {
        let runner = ToolRunner {
            calls: Mutex::new(Vec::new()),
            exit: 0,
        };
        // nibux is absent before the install and present after it
        let looked = std::cell::Cell::new(0);
        let exists = |p: &Path| {
            looked.set(looked.get() + 1);
            p == Path::new(NIBUX_IN_TOOL_BIN) && looked.get() > 1
        };
        let outcome = install_nbx_code(
            &runner,
            &|name| (name == "uv").then(|| PathBuf::from("/opt/uv/uv")),
            &tool_host(),
            Path::new("/data"),
            &exists,
        );
        assert!(outcome.success, "{outcome:?}");
        let calls = runner.calls.lock().unwrap();
        let lines: Vec<String> = calls.iter().map(|c| c.1.join(" ")).collect();
        assert_eq!(
            lines,
            [
                "tool dir --bin".to_owned(),
                format!(
                    "tool install --python-preference only-managed {}",
                    crate::engine::nibux::NBX_CODE_PACKAGE
                ),
            ]
        );
        assert!(calls.iter().all(|c| c.0 == Path::new("/opt/uv/uv")));
        assert!(
            calls[1]
                .2
                .iter()
                .any(|(k, v)| k == "UV_PYTHON_INSTALL_DIR" && v.starts_with("/data")),
            "the Python is the one uv provides in Studio's folder: {:?}",
            calls[1].2
        );
        assert!(
            calls
                .iter()
                .all(|c| !c.1.iter().any(|a| a.contains("engine-env") || a == "pip")),
            "the engine's environment is never touched: {lines:?}"
        );
    }

    #[test]
    fn an_installed_nbx_code_is_brought_to_its_latest_with_uv_tool_upgrade() {
        let runner = ToolRunner {
            calls: Mutex::new(Vec::new()),
            exit: 0,
        };
        let outcome = install_nbx_code(
            &runner,
            &|name| (name == "uv").then(|| PathBuf::from("/opt/uv/uv")),
            &tool_host(),
            Path::new("/data"),
            &|p: &Path| p == Path::new(NIBUX_IN_TOOL_BIN),
        );
        assert!(outcome.success, "{outcome:?}");
        let calls = runner.calls.lock().unwrap();
        assert_eq!(
            calls.last().map(|c| c.1.join(" ")),
            Some(format!(
                "tool upgrade {}",
                crate::engine::nibux::NBX_CODE_PACKAGE
            ))
        );
    }

    #[test]
    fn an_install_that_leaves_no_nibux_in_the_tool_folder_is_a_failure() {
        let runner = ToolRunner {
            calls: Mutex::new(Vec::new()),
            exit: 0,
        };
        let outcome = install_nbx_code(
            &runner,
            &|name| (name == "uv").then(|| PathBuf::from("/opt/uv/uv")),
            &tool_host(),
            Path::new("/data"),
            &|_| false,
        );
        assert!(!outcome.success);
        assert!(outcome.message.contains("nibux"), "{}", outcome.message);
        assert!(
            outcome.message.contains("/home/u/.local/bin"),
            "{}",
            outcome.message
        );
    }

    #[test]
    fn a_failed_uv_tool_install_is_named_with_uvs_output() {
        let runner = ToolRunner {
            calls: Mutex::new(Vec::new()),
            exit: 1,
        };
        let outcome = install_nbx_code(
            &runner,
            &|name| (name == "uv").then(|| PathBuf::from("/opt/uv/uv")),
            &tool_host(),
            Path::new("/data"),
            &|_| false,
        );
        assert!(!outcome.success);
        assert!(outcome.message.contains("NBX Code"), "{}", outcome.message);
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
        let result = execute_then_setup(
            InstallPlan::ManagedInstall {
                env_dir: PathBuf::from("/nonexistent/engine-env"),
            },
            None,
            &runner,
            &|_| None,
            &|_| {},
            &Host {
                machine: &FakeMachine::default(),
                platform: Platform::Linux,
                download: &NoDownload,
                journal: &|_| {},
                branch: None,
            },
        );
        assert!(!result.outcome.success);
        assert!(
            result.outcome.message.starts_with("No Python was found"),
            "{}",
            result.outcome.message
        );
    }

    /// A real scratch environment in `platform`'s layout: the layout of the
    /// code path under test (`execute` reads the host's; `execute_then_setup`
    /// the one it is given).
    fn scratch_env(tag: &str, platform: Platform) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nbx-installer-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let python = managed_python(platform, &dir);
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, b"").unwrap();
        dir
    }

    #[test]
    fn a_redirected_install_is_not_reported_as_success() {
        let env_dir = scratch_env("redirect", Platform::current());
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
        let env_dir = scratch_env("incomplete", Platform::Linux);
        let runner = Recorder {
            calls: Mutex::new(Vec::new()),
            exit: 1,
        };
        let result = execute_then_setup(
            InstallPlan::ManagedInstall {
                env_dir: env_dir.clone(),
            },
            None,
            &runner,
            &|_| None,
            &|_| {},
            &Host {
                machine: &FakeMachine::default(),
                platform: Platform::Linux,
                download: &NoDownload,
                journal: &|_| {},
                branch: None,
            },
        );
        // pip is probed in the existing environment, found unusable, and the
        // installer goes looking for a Python to rebuild it from.
        assert!(!result.outcome.success);
        assert!(
            result.outcome.message.starts_with("No Python was found"),
            "{}",
            result.outcome.message
        );
        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].1.join(" ").starts_with("-m pip --version"));
        let _ = std::fs::remove_dir_all(env_dir);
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
            let is_setup = args.starts_with(SETUP_ARGS);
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
            &Host {
                machine: &FakeMachine::default(),
                platform: Platform::Linux,
                download: &NoDownload,
                journal: &|_| {},
                branch: None,
            },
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
    fn only_the_engines_two_branches_are_accepted() {
        assert_eq!(EngineBranch::parse(None), Ok(None));
        assert_eq!(EngineBranch::parse(Some("")), Ok(None));
        assert_eq!(
            EngineBranch::parse(Some("pytorch")),
            Ok(Some(EngineBranch::Pytorch))
        );
        assert_eq!(
            EngineBranch::parse(Some("triton")),
            Ok(Some(EngineBranch::Triton))
        );
        for refused in ["cuda", "Triton", "pytorch --index-url x", "--branch"] {
            let err = EngineBranch::parse(Some(refused)).expect_err(refused);
            assert!(err.contains("pytorch or triton"), "{err}");
        }
        assert_eq!(setup_args(None), SETUP_ARGS);
        assert_eq!(
            setup_args(Some(EngineBranch::Triton)),
            ["setup", "-y", "--branch", "triton"]
        );
    }

    #[test]
    fn a_chosen_branch_reaches_the_engines_setup() {
        let runner = setup_runner(0, 0);
        let engine = PathBuf::from("/venv/bin/neurobrix");
        let result = execute_then_setup(
            InstallPlan::PipUpgrade {
                python: PathBuf::from("/venv/bin/python3"),
            },
            Some(&engine),
            &runner,
            &|_| None,
            &|_| {},
            &Host {
                machine: &FakeMachine::default(),
                platform: Platform::Linux,
                download: &NoDownload,
                journal: &|_| {},
                branch: Some(EngineBranch::Pytorch),
            },
        );
        assert!(result.outcome.success, "{}", result.outcome.message);
        let calls = runner.calls.lock().unwrap();
        assert_eq!(
            calls.last().unwrap().1,
            ["setup", "-y", "--branch", "pytorch"]
        );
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
                &Host {
                    machine: &FakeMachine::default(),
                    platform: Platform::Linux,
                    download: &NoDownload,
                    journal: &|_| {},
                    branch: None,
                },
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
            &Host {
                machine: &FakeMachine::default(),
                platform: Platform::Linux,
                download: &NoDownload,
                journal: &|_| {},
                branch: None,
            },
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
            diagnostics.contains("setup exploded"),
            "expected concise diagnostics to surface stderr: {diagnostics}"
        );
        let full_log = result.outcome.full_log.unwrap_or_default();
        assert!(
            full_log.contains("setup exploded") && full_log.contains("Plan: triton"),
            "expected full_log to preserve both stdout and stderr: {full_log}"
        );
    }

    struct CustomOutputRunner {
        stdout: String,
        stderr: String,
        exit_code: i32,
    }

    impl ProcessRunner for CustomOutputRunner {
        fn run(
            &self,
            _program: &Path,
            args: &[&str],
            _env: &[(String, String)],
            _timeout: Duration,
        ) -> Result<ProcessOutcome, ProcessFailure> {
            let is_setup = args == SETUP_ARGS;
            if is_setup {
                Ok(ProcessOutcome {
                    exit_code: Some(self.exit_code),
                    stdout: self.stdout.clone(),
                    stderr: self.stderr.clone(),
                })
            } else {
                Ok(ProcessOutcome {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }
        }
    }

    #[test]
    fn failed_setup_surfaces_stderr_over_long_stdout_and_preserves_full_log() {
        let mut long_stdout = String::from("Looking in indexes: https://pypi.org/simple\n");
        while long_stdout.len() < 2200 {
            long_stdout.push_str(
                "Requirement already satisfied: torch==2.14.0 in c:\\env\\lib\\site-packages\n",
            );
        }
        let stderr = "OSError: [WinError 126] The specified module could not be found. \
                      Microsoft Visual C++ Redistributable is not installed (vc_redist.x64.exe).";
        let runner = CustomOutputRunner {
            stdout: long_stdout,
            stderr: stderr.into(),
            exit_code: 1,
        };
        let engine = PathBuf::from("/venv/bin/neurobrix");
        let result = execute_then_setup(
            InstallPlan::PipUpgrade {
                python: PathBuf::from("/venv/bin/python3"),
            },
            Some(&engine),
            &runner,
            &|_| None,
            &|_| {},
            &Host {
                machine: &FakeMachine::default(),
                platform: Platform::Linux,
                download: &NoDownload,
                journal: &|_| {},
                branch: None,
            },
        );
        assert!(!result.outcome.success);
        let diagnostics = result.outcome.diagnostics.expect("diagnostics present");
        assert!(
            diagnostics.contains("WinError 126") && diagnostics.contains("vc_redist.x64.exe"),
            "concise diagnostics must surface the stderr error: {diagnostics}"
        );
        assert!(
            !diagnostics.contains("Looking in indexes"),
            "concise diagnostics must not show the head of stdout: {diagnostics}"
        );
        let full_log = result.outcome.full_log.expect("full_log present");
        assert!(
            full_log.contains("Looking in indexes") && full_log.contains("vc_redist.x64.exe"),
            "full_log must preserve both stdout and stderr"
        );
    }

    #[test]
    fn failed_setup_takes_tail_of_long_stdout_when_stderr_is_empty_with_utf8() {
        let mut long_stdout = String::from("Looking in indexes: https://pypi.org/simple\n");
        while long_stdout.chars().count() < 2100 {
            long_stdout
                .push_str("Installation en cours - dépendances vérifiées (日本語 / العربية)\n");
        }
        let tail_error = "FATAL: échec final - vc_redist.x64.exe manquant";
        long_stdout.push_str(tail_error);
        let runner = CustomOutputRunner {
            stdout: long_stdout,
            stderr: String::new(),
            exit_code: 1,
        };
        let engine = PathBuf::from("/venv/bin/neurobrix");
        let result = execute_then_setup(
            InstallPlan::PipUpgrade {
                python: PathBuf::from("/venv/bin/python3"),
            },
            Some(&engine),
            &runner,
            &|_| None,
            &|_| {},
            &Host {
                machine: &FakeMachine::default(),
                platform: Platform::Linux,
                download: &NoDownload,
                journal: &|_| {},
                branch: None,
            },
        );
        assert!(!result.outcome.success);
        let diagnostics = result.outcome.diagnostics.expect("diagnostics present");
        assert!(
            diagnostics.starts_with('…'),
            "truncated tail must start with ellipsis: {diagnostics}"
        );
        assert!(
            diagnostics.ends_with(tail_error),
            "concise diagnostics must end with the real failure line: {diagnostics}"
        );
        assert!(
            !diagnostics.contains("Looking in indexes"),
            "concise diagnostics must not contain the head of stdout: {diagnostics}"
        );
        assert_eq!(diagnostics.chars().count(), DIAGNOSTIC_LIMIT + 1);
        let full_log = result.outcome.full_log.expect("full_log present");
        assert!(full_log.contains("Looking in indexes") && full_log.contains(tail_error));
    }

    #[test]
    fn failed_install_step_falls_back_to_stdout_tail_when_stderr_is_empty() {
        struct PipStdoutOnlyRunner;
        impl ProcessRunner for PipStdoutOnlyRunner {
            fn run(
                &self,
                _program: &Path,
                args: &[&str],
                _env: &[(String, String)],
                _timeout: Duration,
            ) -> Result<ProcessOutcome, ProcessFailure> {
                if args.contains(&"--version") {
                    return Ok(ProcessOutcome {
                        exit_code: Some(0),
                        stdout: "pip 25.0".into(),
                        stderr: String::new(),
                    });
                }
                let mut out = String::from("Looking in indexes: https://pypi.org/simple\n");
                while out.len() < 1500 {
                    out.push_str("Collecting dependency-package\n");
                }
                out.push_str("ERROR: Could not find a version that satisfies neurobrix");
                Ok(ProcessOutcome {
                    exit_code: Some(1),
                    stdout: out,
                    stderr: String::new(),
                })
            }
        }
        let result = execute(
            InstallPlan::PipUpgrade {
                python: PathBuf::from("/venv/bin/python3"),
            },
            &PipStdoutOnlyRunner,
            &|_| None,
        );
        assert!(!result.outcome.success);
        let diagnostics = result.outcome.diagnostics.expect("diagnostics present");
        assert!(diagnostics.contains("Could not find a version that satisfies neurobrix"));
        assert!(!diagnostics.contains("Looking in indexes"));
        let full_log = result.outcome.full_log.expect("full_log present");
        assert!(full_log.contains("Looking in indexes"));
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
            &Host {
                machine: &FakeMachine::default(),
                platform: Platform::Linux,
                download: &NoDownload,
                journal: &|_| {},
                branch: None,
            },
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
        let result = execute_then_setup(
            InstallPlan::Unsupported,
            None,
            &runner,
            &|_| None,
            &|_| {},
            &Host {
                machine: &FakeMachine::default(),
                platform: Platform::Linux,
                download: &NoDownload,
                journal: &|_| {},
                branch: None,
            },
        );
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
            &Host {
                machine: &FakeMachine::default(),
                platform: Platform::Linux,
                download: &NoDownload,
                journal: &|_| {},
                branch: None,
            },
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            result.outcome.success && result.setup_completed,
            "{}",
            result.outcome.message
        );
        assert_eq!(
            result.new_engine_path.as_deref(),
            Some(managed_engine_executable(Platform::Linux, &env_dir).as_path())
        );
        let calls = runner.calls.lock().unwrap();
        assert_eq!(
            calls.last().unwrap().0,
            managed_engine_executable(Platform::Linux, &env_dir)
        );
        assert_eq!(
            calls.last().unwrap().1,
            vec!["setup".to_owned(), "-y".to_owned()]
        );
    }

    #[test]
    fn failure_diagnostics_collapses_carriage_return_progress_bars() {
        let stdout = "Step 1\r\n0%| | 0/10\r50%|█████| 5/10\r100%|██████████| 10/10\r\n";
        let stderr = "Downloading wheel 10%\rDownloading wheel 90%\rERROR: checksum mismatch\r\n";
        let (diagnostics, full_log) = failure_diagnostics(stdout, stderr);
        assert_eq!(diagnostics.as_deref(), Some("ERROR: checksum mismatch"));
        assert_eq!(
            full_log.as_deref(),
            Some("Step 1\n100%|██████████| 10/10\n\n--- stderr ---\nERROR: checksum mismatch")
        );
    }

    #[cfg(unix)]
    fn snapshot_tree(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        fn walk(base: &Path, dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            let mut entries: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap())
                .collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let p = entry.path();
                if p.is_dir() {
                    walk(base, &p, out);
                } else {
                    let rel = p.strip_prefix(base).unwrap().to_path_buf();
                    out.push((rel, std::fs::read(&p).unwrap()));
                }
            }
        }
        walk(root, root, &mut out);
        out
    }

    #[cfg(unix)]
    #[test]
    fn editable_install_via_direct_url_json_is_left_untouched_byte_identical() {
        let root =
            std::env::temp_dir().join(format!("studio-editable-direct-url-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let venv = root.join("dev_venv");
        let bin = venv.join("bin");
        let sp = venv.join("lib").join("python3.11").join("site-packages");
        let dist = sp.join("neurobrix-0.7.11.dist-info");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&dist).unwrap();
        let engine = bin.join("neurobrix");
        let python = bin.join("python3");
        std::fs::write(&engine, "#!/bin/sh\n").unwrap();
        std::fs::write(&python, "").unwrap();
        std::fs::write(dist.join("METADATA"), "Name: neurobrix\nVersion: 0.7.11\n").unwrap();
        std::fs::write(
            dist.join("direct_url.json"),
            r#"{"dir_info": {"editable": true}, "url": "file:///src/neurobrix"}"#,
        )
        .unwrap();

        let before = snapshot_tree(&sp);
        let chosen = plan(Some(&engine), &root.join("studio-data"), false, &|p| {
            p.is_file()
        });
        assert_eq!(
            chosen,
            InstallPlan::EditableUntouched {
                engine: engine.clone()
            }
        );

        let runner = Recorder {
            calls: Mutex::new(Vec::new()),
            exit: 0,
        };
        let executed = execute_then_setup(
            chosen,
            Some(&engine),
            &runner,
            &|_| None,
            &|_| {},
            &Host {
                machine: &FakeMachine::default(),
                platform: Platform::Linux,
                download: &NoDownload,
                journal: &|_| {},
                branch: None,
            },
        );
        let after = snapshot_tree(&sp);
        let _ = std::fs::remove_dir_all(&root);

        assert!(executed.outcome.success);
        assert!(!executed.setup_completed);
        assert!(executed.new_engine_path.is_none());
        assert!(
            runner.calls.lock().unwrap().is_empty(),
            "editable install must never invoke pip, uv, or neurobrix setup"
        );
        assert_eq!(before, after, "site-packages must remain byte-identical");
    }

    #[cfg(unix)]
    #[test]
    fn editable_install_via_pth_hook_is_left_untouched_byte_identical() {
        let root =
            std::env::temp_dir().join(format!("studio-editable-pth-hook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let venv = root.join("nbx_t214");
        let bin = venv.join("bin");
        let sp = venv.join("lib").join("python3.11").join("site-packages");
        let dist = sp.join("neurobrix-0.7.11.dist-info");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&dist).unwrap();
        let engine = bin.join("neurobrix");
        let python = bin.join("python3");
        std::fs::write(&engine, "#!/bin/sh\n").unwrap();
        std::fs::write(&python, "").unwrap();
        std::fs::write(dist.join("METADATA"), "Name: neurobrix\nVersion: 0.7.11\n").unwrap();
        std::fs::write(
            sp.join("_editable_impl_neurobrix.pth"),
            "/home/mlops/NeuroBrix_System/src\n",
        )
        .unwrap();

        let before = snapshot_tree(&sp);
        let chosen = plan(Some(&engine), &root.join("studio-data"), false, &|p| {
            p.is_file()
        });
        assert_eq!(
            chosen,
            InstallPlan::EditableUntouched {
                engine: engine.clone()
            }
        );

        let runner = Recorder {
            calls: Mutex::new(Vec::new()),
            exit: 0,
        };
        let executed = execute_then_setup(
            chosen,
            Some(&engine),
            &runner,
            &|_| None,
            &|_| {},
            &Host {
                machine: &FakeMachine::default(),
                platform: Platform::Linux,
                download: &NoDownload,
                journal: &|_| {},
                branch: None,
            },
        );
        let after = snapshot_tree(&sp);
        let _ = std::fs::remove_dir_all(&root);

        assert!(executed.outcome.success);
        assert!(runner.calls.lock().unwrap().is_empty());
        assert_eq!(before, after);
    }

    #[cfg(unix)]
    #[test]
    fn non_editable_wheel_in_foreign_venv_uses_managed_install_not_in_place_pip() {
        let root =
            std::env::temp_dir().join(format!("studio-foreign-wheel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let venv = root.join("user_venv");
        let bin = venv.join("bin");
        let sp = venv.join("lib").join("python3.11").join("site-packages");
        let dist = sp.join("neurobrix-0.7.11.dist-info");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&dist).unwrap();
        let engine = bin.join("neurobrix");
        let python = bin.join("python3");
        std::fs::write(&engine, "#!/bin/sh\n").unwrap();
        std::fs::write(&python, "").unwrap();
        std::fs::write(
            dist.join("direct_url.json"),
            r#"{"dir_info": {"editable": false}, "url": "file:///tmp/neurobrix-0.7.11.whl"}"#,
        )
        .unwrap();

        let studio_data = root.join("studio-data");
        let chosen = plan(Some(&engine), &studio_data, false, &|p| p.is_file());
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            chosen,
            InstallPlan::ManagedInstall {
                env_dir: studio_data.join(MANAGED_ENV_DIR)
            }
        );
    }

    #[test]
    fn unrelated_pth_files_do_not_suppress_engine_updates() {
        assert!(is_engine_editable_pth("neurobrix.pth"));
        assert!(is_engine_editable_pth("_editable_impl_neurobrix.pth"));
        assert!(is_engine_editable_pth("__editable__.neurobrix-0.8.1.pth"));
        assert!(is_engine_editable_pth("__editable__.neurobrix.pth"));
        assert!(!is_engine_editable_pth("neurobrix_plugins.pth"));
        assert!(!is_engine_editable_pth(
            "__editable__.neurobrix_tools-1.0.pth"
        ));
        assert!(!is_engine_editable_pth("other_neurobrix.pth"));
    }

    #[cfg(unix)]
    #[test]
    fn unrelated_pth_in_managed_env_site_packages_still_allows_pip_upgrade() {
        let root = std::env::temp_dir().join(format!(
            "studio-unrelated-pth-managed-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let studio_data = root.join("studio-data");
        let managed = studio_data.join(MANAGED_ENV_DIR);
        let bin = managed.join("bin");
        let sp = managed.join("lib").join("python3.11").join("site-packages");
        let dist = sp.join("neurobrix-0.7.11.dist-info");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&dist).unwrap();
        let engine = bin.join("neurobrix");
        let python = bin.join("python3");
        std::fs::write(&engine, "#!/bin/sh\n").unwrap();
        std::fs::write(&python, "").unwrap();
        std::fs::write(dist.join("METADATA"), "Name: neurobrix\nVersion: 0.7.11\n").unwrap();
        std::fs::write(sp.join("neurobrix_plugins.pth"), "/opt/plugins\n").unwrap();
        std::fs::write(
            sp.join("__editable__.neurobrix_tools-1.0.pth"),
            "/opt/tools\n",
        )
        .unwrap();

        assert!(!is_editable_install(&engine));
        let chosen = plan(Some(&engine), &studio_data, false, &|p| p.is_file());
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(chosen, InstallPlan::PipUpgrade { python });
    }

    #[test]
    fn editable_install_via_windows_lib_site_packages_layout_is_detected() {
        let root =
            std::env::temp_dir().join(format!("studio-editable-win-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let venv = root.join("win_venv");
        let scripts = venv.join("Scripts");
        let sp = venv.join("Lib").join("site-packages");
        let dist = sp.join("neurobrix-0.8.1.dist-info");
        std::fs::create_dir_all(&scripts).unwrap();
        std::fs::create_dir_all(&dist).unwrap();
        let engine = scripts.join("neurobrix.exe");
        std::fs::write(&engine, "").unwrap();
        std::fs::write(
            dist.join("direct_url.json"),
            r#"{"dir_info": {"editable": true}, "url": "file:///C:/src/neurobrix"}"#,
        )
        .unwrap();

        assert!(is_editable_install(&engine));
        let chosen = plan(Some(&engine), &root.join("studio-data"), false, &|_| true);
        assert_eq!(chosen, InstallPlan::EditableUntouched { engine });

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn foreign_wheel_fallback_preserves_editable_managed_destination() {
        let root = std::env::temp_dir().join(format!(
            "studio-editable-managed-dest-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let foreign_bin = root.join("foreign_venv").join("bin");
        std::fs::create_dir_all(&foreign_bin).unwrap();
        let foreign_engine = foreign_bin.join("neurobrix");
        std::fs::write(&foreign_engine, "#!/bin/sh\n").unwrap();

        let studio_data = root.join("studio-data");
        let managed_sp = studio_data
            .join(MANAGED_ENV_DIR)
            .join("lib")
            .join("python3.11")
            .join("site-packages");
        std::fs::create_dir_all(&managed_sp).unwrap();
        std::fs::write(
            managed_sp.join("_editable_impl_neurobrix.pth"),
            "/src/neurobrix/src\n",
        )
        .unwrap();

        let chosen = plan(Some(&foreign_engine), &studio_data, false, &|p| p.is_file());
        assert!(matches!(chosen, InstallPlan::EditableUntouched { .. }));
        let runner = Recorder {
            calls: Mutex::new(Vec::new()),
            exit: 0,
        };
        let executed = execute_then_setup(
            chosen,
            Some(&foreign_engine),
            &runner,
            &|_| None,
            &|_| {},
            &Host {
                machine: &FakeMachine::default(),
                platform: Platform::Linux,
                download: &NoDownload,
                journal: &|_| {},
                branch: None,
            },
        );
        let _ = std::fs::remove_dir_all(&root);
        assert!(executed.outcome.success);
        assert!(executed.skipped);
        assert!(runner.calls.lock().unwrap().is_empty());
    }
}

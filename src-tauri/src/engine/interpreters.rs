//! Interpreter discovery: every Python interpreter this machine has, with its
//! version, newest first.
//!
//! Contract
//! - Input: the platform, a [`Machine`] (environment variables and file
//!   system), a process runner, and the folder of Studio's own engine
//!   environment (its interpreter is never a candidate).
//! - Output: [`Found`]: the interpreters that answered their version probe,
//!   newest first (ties keep the order they were found in), and those that did
//!   not, each with its reason.
//! - Where it looks, in order: every hit of each Python name in each PATH
//!   folder; the user's login-shell PATH (macOS / Linux: a GUI app inherits
//!   launchd's or the desktop's short PATH, not the terminal's); the standard
//!   install folders of python.org, Homebrew, pyenv, uv, conda and the Windows
//!   per-user / all-users installs; the Windows `py` launcher's registered
//!   interpreters (`py -0p`).
//! - It writes no version: which interpreter the engine can use is decided by
//!   the engine (its `requires-python` and its own setup), not here.
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::excerpt;
use super::process::{ProcessOutcome, ProcessRunner};

const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// A login shell reads the user's profile files; a slow one is skipped, not waited for.
const LOGIN_SHELL_TIMEOUT: Duration = Duration::from_secs(10);
/// The exact release (`3.11.0rc1`, not `3.11.0`): a pre-release must stay apart from the release.
const VERSION_PROBE: &str = "import platform; print(platform.python_version())";
const PATH_START: &str = "__NBX_PATH_START__";
const PATH_END: &str = "__NBX_PATH_END__";
/// On macOS `/usr/bin/python3` is a stub: without the Command Line Tools it opens
/// their install dialog instead of answering. It is probed only when they are there.
const MACOS_STUB_PYTHONS: &[&str] = &["/usr/bin/python3", "/usr/bin/python"];
const MACOS_CLT_PYTHON: &str = "/Library/Developer/CommandLineTools/usr/bin/python3";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Linux,
    Windows,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::Linux
        }
    }

    /// The separator inside one path (`\\` on Windows). Every path Studio builds
    /// for a platform is joined here, so it follows the TARGET platform, never
    /// the host Studio was compiled on (a Windows test of a macOS layout, or the
    /// reverse, sees the same paths a user's machine would).
    fn dir_separator(self) -> char {
        if self == Platform::Windows {
            '\\'
        } else {
            '/'
        }
    }

    /// `base` followed by `parts`, joined with this platform's separator.
    pub fn join(self, base: &Path, parts: &[&str]) -> PathBuf {
        let mut out = base.to_string_lossy().into_owned();
        for part in parts {
            if !out.is_empty() && !out.ends_with(['/', '\\']) {
                out.push(self.dir_separator());
            }
            out.push_str(part);
        }
        PathBuf::from(out)
    }

    /// A program's file name on this platform (`<stem>.exe` on Windows).
    pub fn program(self, stem: &str) -> String {
        if self == Platform::Windows {
            format!("{stem}.exe")
        } else {
            stem.to_string()
        }
    }

    /// The scripts folder of a virtual environment (`Scripts` on Windows).
    fn env_scripts(self) -> &'static str {
        if self == Platform::Windows {
            "Scripts"
        } else {
            "bin"
        }
    }

    /// A program inside the virtual environment `env_dir`.
    pub fn env_program(self, env_dir: &Path, stem: &str) -> PathBuf {
        self.join(env_dir, &[self.env_scripts(), &self.program(stem)])
    }

    fn path_separator(self) -> char {
        if self == Platform::Windows {
            ';'
        } else {
            ':'
        }
    }
}

/// Environment variables and the file system, as discovery sees them.
pub trait Machine: Send + Sync {
    fn var(&self, name: &str) -> Option<String>;
    /// The entries of `dir` (full paths); empty when it cannot be read.
    fn read_dir(&self, dir: &Path) -> Vec<PathBuf>;
    fn is_file(&self, path: &Path) -> bool;
    /// `path` with its links resolved; `path` itself when that fails.
    fn canonical(&self, path: &Path) -> PathBuf;
}

pub struct SystemMachine;

impl Machine for SystemMachine {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|v| !v.is_empty())
    }
    fn read_dir(&self, dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .map(|entries| entries.filter_map(|e| e.ok().map(|e| e.path())).collect())
            .unwrap_or_default()
    }
    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }
    fn canonical(&self, path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }
}

/// Where an interpreter was found (said in the install notice).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Path,
    LoginShell,
    InstallFolder,
    PyLauncher,
    /// Installed by Studio through uv because no interpreter of the machine fitted.
    Provisioned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interpreter {
    pub path: PathBuf,
    /// Numbers, for ordering and requires-python.
    pub version: (u32, u32, u32),
    /// The exact release as the interpreter states it (`3.11.0rc1`).
    pub release: String,
    pub source: Source,
}

impl Interpreter {
    pub fn version_text(&self) -> String {
        self.release.clone()
    }
}

#[derive(Debug, Default)]
pub struct Found {
    /// Newest first.
    pub usable: Vec<Interpreter>,
    /// Found but did not answer the version probe: path and reason.
    pub unusable: Vec<(PathBuf, String)>,
}

/// Find every interpreter (see the module contract).
pub fn discover(
    platform: Platform,
    machine: &dyn Machine,
    runner: &dyn ProcessRunner,
    own_env: &Path,
) -> Found {
    let own_env = machine.canonical(own_env);
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut found = Found::default();
    for (path, source) in candidates(platform, machine, runner) {
        let real = machine.canonical(&path);
        if real.starts_with(&own_env) || seen.contains(&real) {
            continue;
        }
        seen.push(real);
        match probe_version(runner, &path) {
            Ok((_, release)) if is_pre_release(&release) => found.unusable.push((
                path,
                format!("it is a pre-release ({release}); only a released Python is used"),
            )),
            Ok((version, release)) => found.usable.push(Interpreter {
                path,
                version,
                release,
                source,
            }),
            Err(reason) => found.unusable.push((path, reason)),
        }
    }
    // stable: equal versions keep the order they were found in
    found.usable.sort_by_key(|i| std::cmp::Reverse(i.version));
    found
}

/// Ask an interpreter its version.
pub fn probe_version(
    runner: &dyn ProcessRunner,
    python: &Path,
) -> Result<((u32, u32, u32), String), String> {
    match runner.run(python, &["-c", VERSION_PROBE], &[], PROBE_TIMEOUT) {
        Ok(ProcessOutcome {
            exit_code: Some(0),
            stdout,
            ..
        }) => parse_version(stdout.trim())
            .map(|v| (v, stdout.trim().to_string()))
            .ok_or_else(|| {
                format!(
                    "it answered '{}' instead of a version",
                    excerpt(stdout.trim())
                )
            }),
        Ok(out) => Err(format!(
            "it exited with code {} when asked its version",
            out.exit_code
                .map_or_else(|| "none (signal)".into(), |c| c.to_string())
        )),
        Err(_) => Err("it did not answer when asked its version".into()),
    }
}

/// `3.11.0rc1` -> (3, 11, 0): the micro's leading digits (a pre-release suffix is kept in the release text).
pub(crate) fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let micro_text = parts.next()?;
    let digits = micro_text.len()
        - micro_text
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .len();
    let micro = micro_text[..digits].parse().ok()?;
    Some((major, minor, micro))
}

/// `3.11.0rc1`, `3.13.0b2`, `3.14.0a1`, `3.12.0.dev0`: a release still in test, which the
/// engine refuses; it is set aside before any environment is built with it.
pub(crate) fn is_pre_release(release: &str) -> bool {
    let Some(micro) = release.trim().splitn(3, '.').nth(2) else {
        return false;
    };
    let suffix = micro
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .to_ascii_lowercase();
    ["a", "b", "rc", "c", ".dev", "dev"]
        .iter()
        .any(|tag| suffix.starts_with(tag))
}

/// Every candidate path, in the order of the module contract (duplicates kept).
fn candidates(
    platform: Platform,
    machine: &dyn Machine,
    runner: &dyn ProcessRunner,
) -> Vec<(PathBuf, Source)> {
    let mut out = Vec::new();
    let push_dir = |out: &mut Vec<(PathBuf, Source)>, dir: &Path, source: Source| {
        for path in pythons_in(platform, machine, dir) {
            out.push((path, source));
        }
    };
    for dir in split_path(platform, machine.var("PATH").as_deref()) {
        push_dir(&mut out, &dir, Source::Path);
    }
    if platform != Platform::Windows {
        for dir in split_path(platform, login_shell_path(machine, runner).as_deref()) {
            push_dir(&mut out, &dir, Source::LoginShell);
        }
    }
    for dir in install_folders(platform, machine) {
        push_dir(&mut out, &dir, Source::InstallFolder);
    }
    if platform == Platform::Windows {
        for path in py_launcher_paths(machine, runner) {
            out.push((path, Source::PyLauncher));
        }
    }
    if platform == Platform::MacOs && !machine.is_file(Path::new(MACOS_CLT_PYTHON)) {
        out.retain(|(path, _)| {
            !MACOS_STUB_PYTHONS
                .iter()
                .any(|stub| path == Path::new(stub))
        });
    }
    out
}

fn split_path(platform: Platform, value: Option<&str>) -> Vec<PathBuf> {
    value
        .unwrap_or("")
        .split(platform.path_separator())
        .filter(|part| !part.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// The Python programs of one folder: `python`, `python3`, `python3.N`
/// (`python.exe`, `python3.exe` on Windows), sorted by name.
fn pythons_in(platform: Platform, machine: &dyn Machine, dir: &Path) -> Vec<PathBuf> {
    let mut hits: Vec<PathBuf> = machine
        .read_dir(dir)
        .into_iter()
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| is_python_name(platform, name))
                && machine.is_file(path)
        })
        .collect();
    hits.sort();
    hits
}

fn is_python_name(platform: Platform, name: &str) -> bool {
    let stem = if platform == Platform::Windows {
        match name.to_ascii_lowercase().strip_suffix(".exe") {
            Some(stem) => stem.to_string(),
            None => return false,
        }
    } else {
        name.to_string()
    };
    if stem == "python" || stem == "python3" {
        return true;
    }
    stem.strip_prefix("python3.")
        .is_some_and(|minor| !minor.is_empty() && minor.chars().all(|c| c.is_ascii_digit()))
}

/// The PATH the user's login shell builds (what a terminal would see).
fn login_shell_path(machine: &dyn Machine, runner: &dyn ProcessRunner) -> Option<String> {
    let shell = machine.var("SHELL")?;
    let script = format!("printf '%s%s%s' '{PATH_START}' \"$PATH\" '{PATH_END}'");
    let out = runner
        .run(
            Path::new(&shell),
            &["-ilc", &script],
            &[],
            LOGIN_SHELL_TIMEOUT,
        )
        .ok()?;
    let start = out.stdout.find(PATH_START)? + PATH_START.len();
    let end = out.stdout[start..].find(PATH_END)? + start;
    Some(out.stdout[start..end].to_string())
}

/// The folders where the usual installers put Python, for this platform.
fn install_folders(platform: Platform, machine: &dyn Machine) -> Vec<PathBuf> {
    let var = |name: &str| machine.var(name).map(PathBuf::from);
    let mut dirs: Vec<PathBuf> = Vec::new();
    // every `<base>/<entry starting with prefix>/<tail>`
    let each = |dirs: &mut Vec<PathBuf>, base: Option<PathBuf>, prefix: &str, tail: &[&str]| {
        let Some(base) = base else { return };
        let mut entries: Vec<PathBuf> = machine
            .read_dir(&base)
            .into_iter()
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(prefix))
            })
            .collect();
        entries.sort();
        for entry in entries {
            dirs.push(platform.join(&entry, tail));
        }
    };
    match platform {
        Platform::Windows => {
            let local = var("LOCALAPPDATA");
            each(
                &mut dirs,
                local
                    .as_ref()
                    .map(|l| platform.join(l, &["Programs", "Python"])),
                "Python",
                &[],
            );
            // the Python install manager (`py install`): `%LOCALAPPDATA%\\Python\\pythoncore-3.N-64`
            each(
                &mut dirs,
                local.as_ref().map(|l| platform.join(l, &["Python"])),
                "pythoncore-",
                &[],
            );
            each(&mut dirs, var("ProgramFiles"), "Python", &[]);
            each(
                &mut dirs,
                var("APPDATA").map(|a| platform.join(&a, &["uv", "python"])),
                "",
                &[],
            );
            each(&mut dirs, var("UV_PYTHON_INSTALL_DIR"), "", &[]);
            let home = var("USERPROFILE");
            each(
                &mut dirs,
                home.as_ref()
                    .map(|h| platform.join(h, &[".pyenv", "pyenv-win", "versions"])),
                "",
                &[],
            );
            for conda in ["miniconda3", "anaconda3", "miniforge3"] {
                if let Some(h) = &home {
                    dirs.push(platform.join(h, &[conda]));
                }
            }
        }
        Platform::MacOs | Platform::Linux => {
            let home = var("HOME");
            if platform == Platform::MacOs {
                each(
                    &mut dirs,
                    Some(PathBuf::from(
                        "/Library/Frameworks/Python.framework/Versions",
                    )),
                    "",
                    &["bin"],
                );
                dirs.push(PathBuf::from("/opt/homebrew/bin"));
                each(
                    &mut dirs,
                    Some(PathBuf::from("/opt/homebrew/opt")),
                    "python@",
                    &["bin"],
                );
                dirs.push(PathBuf::from("/usr/local/bin"));
                each(
                    &mut dirs,
                    Some(PathBuf::from("/usr/local/opt")),
                    "python@",
                    &["bin"],
                );
            } else {
                dirs.push(PathBuf::from("/usr/local/bin"));
                dirs.push(PathBuf::from("/home/linuxbrew/.linuxbrew/bin"));
            }
            let pyenv = var("PYENV_ROOT").or_else(|| home.as_ref().map(|h| h.join(".pyenv")));
            each(&mut dirs, pyenv.map(|p| p.join("versions")), "", &["bin"]);
            let uv = var("UV_PYTHON_INSTALL_DIR").or_else(|| {
                var("XDG_DATA_HOME")
                    .or_else(|| home.as_ref().map(|h| h.join(".local").join("share")))
                    .map(|d| d.join("uv").join("python"))
            });
            each(&mut dirs, uv, "", &["bin"]);
            if let Some(h) = &home {
                dirs.push(h.join(".local").join("bin"));
                for conda in ["miniconda3", "anaconda3", "miniforge3"] {
                    dirs.push(h.join(conda).join("bin"));
                }
            }
            if platform == Platform::MacOs {
                dirs.push(PathBuf::from("/Library/Developer/CommandLineTools/usr/bin"));
            }
            dirs.push(PathBuf::from("/usr/bin"));
        }
    }
    dirs
}

/// The interpreters the Windows `py` launcher has registered (`py -0p`).
///
/// The launcher is looked for on PATH, in `%SystemRoot%` (python.org's
/// all-users install), in the per-user launcher folder, and as the Python
/// install manager's app execution alias (`WindowsApps\py.exe`). Such an alias
/// is a reparse point that no file test sees, so every candidate is RUN, in
/// that order, and the first that answers is used.
fn py_launcher_paths(machine: &dyn Machine, runner: &dyn ProcessRunner) -> Vec<PathBuf> {
    let w = Platform::Windows;
    let mut launchers: Vec<PathBuf> = split_path(w, machine.var("PATH").as_deref())
        .into_iter()
        .map(|dir| w.join(&dir, &["py.exe"]))
        .collect();
    if let Some(root) = machine.var("SystemRoot") {
        launchers.push(w.join(Path::new(&root), &["py.exe"]));
    }
    if let Some(local) = machine.var("LOCALAPPDATA") {
        let local = PathBuf::from(local);
        launchers.push(w.join(&local, &["Programs", "Python", "Launcher", "py.exe"]));
        launchers.push(w.join(&local, &["Microsoft", "WindowsApps", "py.exe"]));
    }
    let mut seen = std::collections::BTreeSet::new();
    launchers.retain(|p| seen.insert(p.to_string_lossy().to_ascii_lowercase()));
    for launcher in launchers {
        if let Ok(out) = runner.run(&launcher, &["-0p"], &[], PROBE_TIMEOUT) {
            if out.exit_code == Some(0) {
                return out.stdout.lines().filter_map(py_launcher_line).collect();
            }
        }
    }
    Vec::new()
}

/// The interpreter path of one `py -0p` line (` -V:3.13 *   C:\Program Files\Python313\python.exe`).
fn py_launcher_line(line: &str) -> Option<PathBuf> {
    let bytes = line.as_bytes();
    let start = (0..bytes.len().saturating_sub(2)).find(|&i| {
        bytes[i].is_ascii_alphabetic() && bytes[i + 1] == b':' && bytes[i + 2] == b'\\'
    })?;
    let path = line[start..].trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::engine::process::ProcessFailure;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Mutex;

    /// A path with `\\` read as `/`: the fakes read both separators, as Windows
    /// does, so a test of one platform's layout runs the same on every host.
    pub fn norm(path: &Path) -> PathBuf {
        PathBuf::from(path.to_string_lossy().replace('\\', "/"))
    }

    /// A file system of named files and links, and a variable table.
    #[derive(Default)]
    pub struct FakeMachine {
        pub vars: BTreeMap<String, String>,
        pub files: BTreeSet<PathBuf>,
        pub links: BTreeMap<PathBuf, PathBuf>,
    }

    impl FakeMachine {
        pub fn with_files(files: &[&str]) -> Self {
            Self {
                files: files.iter().map(|f| norm(Path::new(f))).collect(),
                ..Default::default()
            }
        }
        pub fn var(mut self, name: &str, value: &str) -> Self {
            self.vars.insert(name.into(), value.into());
            self
        }
        pub fn link(mut self, from: &str, to: &str) -> Self {
            self.files.insert(norm(Path::new(from)));
            self.links
                .insert(norm(Path::new(from)), norm(Path::new(to)));
            self
        }
    }

    impl Machine for FakeMachine {
        fn var(&self, name: &str) -> Option<String> {
            self.vars.get(name).cloned()
        }
        fn read_dir(&self, dir: &Path) -> Vec<PathBuf> {
            let dir = norm(dir);
            let dir = dir.as_path();
            let mut out: BTreeSet<PathBuf> = BTreeSet::new();
            for file in &self.files {
                let mut cur = file.as_path();
                while let Some(parent) = cur.parent() {
                    if parent == dir {
                        out.insert(cur.to_path_buf());
                        break;
                    }
                    cur = parent;
                }
            }
            out.into_iter().collect()
        }
        fn is_file(&self, path: &Path) -> bool {
            self.files.contains(&norm(path))
        }
        fn canonical(&self, path: &Path) -> PathBuf {
            self.links
                .get(&norm(path))
                .cloned()
                .unwrap_or_else(|| path.to_path_buf())
        }
    }

    /// Answers each program with a fixed outcome; records every call.
    #[derive(Default)]
    pub struct FakeRunner {
        pub answers: BTreeMap<String, (i32, String)>,
        pub calls: Mutex<Vec<(PathBuf, Vec<String>)>>,
    }

    impl FakeRunner {
        pub fn answer(mut self, program: &str, code: i32, stdout: &str) -> Self {
            self.answers.insert(
                norm(Path::new(program)).to_string_lossy().into_owned(),
                (code, stdout.into()),
            );
            self
        }
        pub fn version(self, program: &str, version: &str) -> Self {
            self.answer(program, 0, &format!("{version}\n"))
        }
    }

    impl ProcessRunner for FakeRunner {
        fn run(
            &self,
            program: &Path,
            args: &[&str],
            _env: &[(String, String)],
            _timeout: Duration,
        ) -> Result<ProcessOutcome, ProcessFailure> {
            self.calls.lock().unwrap().push((
                program.to_path_buf(),
                args.iter().map(|a| a.to_string()).collect(),
            ));
            match self
                .answers
                .get(&norm(program).to_string_lossy().into_owned())
            {
                Some((code, stdout)) => Ok(ProcessOutcome {
                    exit_code: Some(*code),
                    stdout: stdout.clone(),
                    stderr: String::new(),
                }),
                None => Err(ProcessFailure::Spawn("not found".into())),
            }
        }
    }

    fn paths(found: &Found) -> Vec<(String, String)> {
        found
            .usable
            .iter()
            .map(|i| (i.path.to_string_lossy().into_owned(), i.version_text()))
            .collect()
    }

    const OWN: &str = "/data/engine-env";

    #[test]
    fn macos_gui_path_still_finds_python_org_and_homebrew_newest_first() {
        // launchd's PATH: only Apple's stub, here with the Command Line Tools present
        let machine = FakeMachine::with_files(&[
            "/usr/bin/python3",
            MACOS_CLT_PYTHON,
            "/Library/Frameworks/Python.framework/Versions/3.15/bin/python3",
            "/Library/Frameworks/Python.framework/Versions/3.15/bin/python3.15",
            "/opt/homebrew/bin/python3.13",
        ])
        .link(
            "/Library/Frameworks/Python.framework/Versions/3.15/bin/python3.15",
            "/Library/Frameworks/Python.framework/Versions/3.15/bin/python3",
        )
        .link("/usr/bin/python3", MACOS_CLT_PYTHON)
        .var("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        let runner = FakeRunner::default()
            .version("/usr/bin/python3", "3.9.6")
            .version(
                "/Library/Frameworks/Python.framework/Versions/3.15/bin/python3",
                "3.15.2",
            )
            .version("/opt/homebrew/bin/python3.13", "3.13.9");
        let found = discover(Platform::MacOs, &machine, &runner, Path::new(OWN));
        assert_eq!(
            paths(&found),
            vec![
                (
                    "/Library/Frameworks/Python.framework/Versions/3.15/bin/python3".into(),
                    "3.15.2".into()
                ),
                ("/opt/homebrew/bin/python3.13".into(), "3.13.9".into()),
                ("/usr/bin/python3".into(), "3.9.6".into()),
            ]
        );
        assert_eq!(found.usable[0].source, Source::InstallFolder);
        assert_eq!(found.usable[2].source, Source::Path);
    }

    #[test]
    fn macos_stub_is_not_run_without_the_command_line_tools() {
        let machine = FakeMachine::with_files(&["/usr/bin/python3"]).var("PATH", "/usr/bin:/bin");
        let runner = FakeRunner::default().version("/usr/bin/python3", "3.9.6");
        let found = discover(Platform::MacOs, &machine, &runner, Path::new(OWN));
        assert!(found.usable.is_empty() && found.unusable.is_empty());
        assert!(
            runner.calls.lock().unwrap().is_empty(),
            "the stub must not be run"
        );
    }

    #[test]
    fn the_login_shell_path_is_read_on_macos_and_linux() {
        let machine = FakeMachine::with_files(&["/home/u/tools/py/bin/python3.14"])
            .var("PATH", "/usr/bin:/bin")
            .var("SHELL", "/bin/zsh")
            .var("HOME", "/home/u");
        let runner = FakeRunner::default()
            .answer(
                "/bin/zsh",
                0,
                "motd noise\n__NBX_PATH_START__/home/u/tools/py/bin:/usr/bin__NBX_PATH_END__",
            )
            .version("/home/u/tools/py/bin/python3.14", "3.14.1");
        for platform in [Platform::MacOs, Platform::Linux] {
            let found = discover(platform, &machine, &runner, Path::new(OWN));
            assert_eq!(found.usable.len(), 1, "{platform:?}");
            assert_eq!(found.usable[0].source, Source::LoginShell);
        }
    }

    #[test]
    fn pyenv_and_uv_pythons_are_found_on_linux() {
        let machine = FakeMachine::with_files(&[
            "/home/u/.pyenv/versions/3.12.4/bin/python3",
            "/home/u/.local/share/uv/python/cpython-3.13.2-linux-x86_64-gnu/bin/python3",
            "/usr/bin/python3",
        ])
        .var("HOME", "/home/u")
        .var("PATH", "/usr/bin");
        let runner = FakeRunner::default()
            .version("/home/u/.pyenv/versions/3.12.4/bin/python3", "3.12.4")
            .version(
                "/home/u/.local/share/uv/python/cpython-3.13.2-linux-x86_64-gnu/bin/python3",
                "3.13.2",
            )
            .version("/usr/bin/python3", "3.10.12");
        let found = discover(Platform::Linux, &machine, &runner, Path::new(OWN));
        let versions: Vec<String> = found.usable.iter().map(Interpreter::version_text).collect();
        assert_eq!(versions, vec!["3.13.2", "3.12.4", "3.10.12"]);
    }

    #[test]
    fn windows_py_launcher_and_per_user_installs_are_found() {
        // folders written with '/' so the fake file system reads them on any host (Windows takes both separators)
        let machine = FakeMachine::with_files(&[
            "C:/Windows/py.exe",
            "C:/Users/u/AppData/Local/Programs/Python/Python313/python.exe",
            "C:/Program Files/Python312/python.exe",
        ])
        .var("PATH", "C:/Windows/System32")
        .var("SystemRoot", "C:/Windows")
        .var("LOCALAPPDATA", "C:/Users/u/AppData/Local")
        .var("ProgramFiles", "C:/Program Files");
        let runner = FakeRunner::default()
            .answer(
                "C:/Windows/py.exe",
                0,
                " -V:3.14 *        C:\\Python314\\python.exe\n",
            )
            .version(r"C:\Python314\python.exe", "3.14.0")
            .version(
                "C:/Users/u/AppData/Local/Programs/Python/Python313/python.exe",
                "3.13.5",
            )
            .version("C:/Program Files/Python312/python.exe", "3.12.10");
        let found = discover(Platform::Windows, &machine, &runner, Path::new(OWN));
        let got: Vec<(String, Source)> = found
            .usable
            .iter()
            .map(|i| (i.version_text(), i.source))
            .collect();
        assert_eq!(
            got,
            vec![
                ("3.14.0".into(), Source::PyLauncher),
                ("3.13.5".into(), Source::InstallFolder),
                ("3.12.10".into(), Source::InstallFolder),
            ]
        );
    }

    #[test]
    fn duplicates_and_studios_own_environment_are_skipped() {
        let machine = FakeMachine::with_files(&["/a/bin/python3", "/data/engine-env/bin/python3"])
            .link("/b/bin/python3", "/a/bin/python3")
            .var("PATH", "/a/bin:/b/bin:/data/engine-env/bin");
        let runner = FakeRunner::default().version("/a/bin/python3", "3.12.1");
        let found = discover(Platform::Linux, &machine, &runner, Path::new(OWN));
        assert_eq!(
            paths(&found),
            vec![("/a/bin/python3".into(), "3.12.1".into())]
        );
    }

    #[test]
    fn an_interpreter_that_does_not_answer_is_named_with_its_reason() {
        let machine = FakeMachine::with_files(&["/a/python3", "/a/python3.11"]).var("PATH", "/a");
        let runner = FakeRunner::default().answer("/a/python3", 9009, "");
        let found = discover(Platform::Linux, &machine, &runner, Path::new(OWN));
        assert!(found.usable.is_empty());
        assert_eq!(found.unusable.len(), 2);
        assert!(found.unusable[0].1.contains("9009"), "{:?}", found.unusable);
        assert!(
            found.unusable[1].1.contains("did not answer"),
            "{:?}",
            found.unusable
        );
    }

    #[test]
    fn python_names() {
        for yes in ["python", "python3", "python3.13", "python3.9"] {
            assert!(is_python_name(Platform::Linux, yes), "{yes}");
        }
        for no in [
            "python3-config",
            "python3.13t-config",
            "pythonw",
            "python2",
            "python3.",
            "python3.x",
        ] {
            assert!(!is_python_name(Platform::Linux, no), "{no}");
        }
        assert!(is_python_name(Platform::Windows, "python.exe"));
        assert!(is_python_name(Platform::Windows, "Python3.EXE"));
        assert!(!is_python_name(Platform::Windows, "python"));
        assert!(!is_python_name(Platform::Windows, "pythonw.exe"));
    }

    /// The REAL launcher on a Windows machine (the CI's windows runners):
    /// when `py` is there, `py -0p` is run and parsed, and every interpreter it
    /// names is found by discovery as a file that answers its version.
    #[cfg(windows)]
    #[test]
    fn the_real_py_launcher_is_run_and_read_on_windows() {
        use crate::engine::process::SystemProcessRunner;
        let Ok(py) = which::which("py") else {
            eprintln!("no py launcher on this Windows machine: nothing to prove");
            return;
        };
        let Ok(listed) = SystemProcessRunner.run(&py, &["-0p"], &[], PROBE_TIMEOUT) else {
            panic!("{} -0p could not run", py.display());
        };
        let paths = py_launcher_paths(&SystemMachine, &SystemProcessRunner);
        assert!(
            !paths.is_empty(),
            "py -0p listed:\n{}\nbut no interpreter path was read from it",
            listed.stdout
        );
        assert!(paths.iter().all(|p| p.is_file()), "{paths:?}");
        let found = discover(
            Platform::Windows,
            &SystemMachine,
            &SystemProcessRunner,
            Path::new("C:/no-engine-env"),
        );
        assert!(
            found.usable.iter().any(|i| i.source == Source::PyLauncher
                || paths
                    .iter()
                    .any(|p| SystemMachine.canonical(p) == SystemMachine.canonical(&i.path))),
            "{paths:?} / {:?}",
            found.usable
        );
    }

    #[test]
    fn py_launcher_lines() {
        assert_eq!(
            py_launcher_line(" -V:3.13 *        C:\\Program Files\\Python313\\python.exe"),
            Some(PathBuf::from(r"C:\Program Files\Python313\python.exe"))
        );
        assert_eq!(
            py_launcher_line("Installed Pythons found by py Launcher for Windows"),
            None
        );
    }

    #[test]
    fn a_pre_release_keeps_its_exact_release_beside_its_numbers() {
        let runner = FakeRunner::default().version("/usr/bin/python3.11", "3.11.0rc1");
        let (numbers, release) = probe_version(&runner, Path::new("/usr/bin/python3.11")).unwrap();
        assert_eq!(numbers, (3, 11, 0));
        assert_eq!(release, "3.11.0rc1");
        assert_eq!(parse_version("3.13.9"), Some((3, 13, 9)));
        assert_eq!(parse_version("3.14"), None);
    }

    #[test]
    fn pre_releases_are_set_aside_with_their_reason() {
        for release in [
            "3.11.0rc1",
            "3.13.0b2",
            "3.14.0a1",
            "3.12.0.dev0",
            "3.12.0RC2",
        ] {
            assert!(is_pre_release(release), "{release}");
        }
        for release in ["3.11.0", "3.13.9", "3.12.1+", "3.14"] {
            assert!(!is_pre_release(release), "{release}");
        }
        let machine = FakeMachine::with_files(&["/usr/bin/python3.11", "/usr/bin/python3.12"])
            .var("PATH", "/usr/bin");
        let runner = FakeRunner::default()
            .version("/usr/bin/python3.11", "3.11.0rc1")
            .version("/usr/bin/python3.12", "3.12.3");
        let found = discover(Platform::Linux, &machine, &runner, Path::new("/nbx/env"));
        assert_eq!(
            found
                .usable
                .iter()
                .map(|i| i.release.as_str())
                .collect::<Vec<_>>(),
            vec!["3.12.3"]
        );
        let (path, reason) = &found.unusable[0];
        assert!(path.ends_with("python3.11"), "{path:?}");
        assert!(reason.contains("pre-release (3.11.0rc1)"), "{reason}");
    }
}

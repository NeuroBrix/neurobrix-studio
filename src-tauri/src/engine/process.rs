use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Windows process creation flag (`CREATE_NO_WINDOW`) that suppresses blank
/// console windows when Studio spawns CLI subprocesses (`neurobrix`, `nibux`,
/// package tools, etc.) from a GUI process.
#[allow(dead_code)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Build a [`std::process::Command`] that never opens a console window on
/// Windows (`CREATE_NO_WINDOW`). All production subprocesses in Studio must
/// go through this helper or [`hidden_tokio_command`].
pub fn hidden_command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    for fix in appimage_env_fixes(|name| std::env::var_os(name)) {
        match fix {
            EnvFix::Remove(name) => {
                cmd.env_remove(name);
            }
            EnvFix::Set(name, value) => {
                cmd.env(name, value);
            }
        }
    }
    cmd
}

/// Build a [`tokio::process::Command`] that never opens a console window on
/// Windows (`CREATE_NO_WINDOW`).
pub fn hidden_tokio_command(program: impl AsRef<OsStr>) -> tokio::process::Command {
    #[allow(unused_mut)]
    let mut cmd = tokio::process::Command::new(program);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    for fix in appimage_env_fixes(|name| std::env::var_os(name)) {
        match fix {
            EnvFix::Remove(name) => {
                cmd.env_remove(name);
            }
            EnvFix::Set(name, value) => {
                cmd.env(name, value);
            }
        }
    }
    cmd
}

/// One change a child's environment needs before it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvFix {
    Remove(&'static str),
    Set(&'static str, std::ffi::OsString),
}

/// The environment changes a child needs when Studio runs from an AppImage.
///
/// The AppImage runtime points `PYTHONHOME`, `PYTHONPATH` and
/// `LD_LIBRARY_PATH` at its own mount (`APPDIR`); a user Python started with
/// them loads the bundle's libraries and fails. Inside an AppImage the Python
/// variables are removed, and `LD_LIBRARY_PATH` is restored from
/// `LD_LIBRARY_PATH_ORIG` when the runtime saved it, otherwise stripped of
/// every entry under `APPDIR` (removed when nothing is left). Outside an
/// AppImage nothing changes: the user's own variables pass untouched.
pub fn appimage_env_fixes(get: impl Fn(&str) -> Option<std::ffi::OsString>) -> Vec<EnvFix> {
    let appdir = get("APPDIR").filter(|v| !v.is_empty());
    let home_in_appdir = match (&appdir, get("PYTHONHOME")) {
        (Some(dir), Some(home)) => Path::new(&home).starts_with(Path::new(dir)),
        _ => false,
    };
    let in_appimage =
        get("APPIMAGE").is_some_and(|v| !v.is_empty()) || appdir.is_some() || home_in_appdir;
    if !in_appimage {
        return Vec::new();
    }
    let mut fixes = vec![EnvFix::Remove("PYTHONHOME"), EnvFix::Remove("PYTHONPATH")];
    if let Some(orig) = get("LD_LIBRARY_PATH_ORIG").filter(|v| !v.is_empty()) {
        fixes.push(EnvFix::Set("LD_LIBRARY_PATH", orig));
    } else if let Some(current) = get("LD_LIBRARY_PATH") {
        let kept: Vec<PathBuf> = std::env::split_paths(&current)
            .filter(|entry| !entry.as_os_str().is_empty())
            .filter(|entry| match &appdir {
                Some(dir) => !entry.starts_with(Path::new(dir)),
                None => true,
            })
            .collect();
        if kept.is_empty() {
            fixes.push(EnvFix::Remove("LD_LIBRARY_PATH"));
        } else if let Ok(joined) = std::env::join_paths(kept) {
            if joined != current {
                fixes.push(EnvFix::Set("LD_LIBRARY_PATH", joined));
            }
        }
    }
    fixes
}

/// Discovery payloads and diagnostics are tiny; refuse to buffer more.
const MAX_OUTPUT_BYTES: usize = 1024 * 1024;

#[derive(Clone)]
pub struct ProcessOutcome {
    /// `None` when the process was terminated by a signal.
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Clone)]
pub enum ProcessFailure {
    /// Could not start the process at all.
    Spawn(String),
    /// Deadline elapsed; the child was killed.
    Timeout { stderr: String },
}

pub trait ProcessRunner: Send + Sync {
    fn run(
        &self,
        program: &Path,
        args: &[&str],
        env: &[(String, String)],
        timeout: Duration,
    ) -> Result<ProcessOutcome, ProcessFailure>;
}

/// The children a [`SystemProcessRunner`] has running (pip, uv, setup), so
/// Studio can end them when it exits instead of leaving them orphaned.
///
/// Contract
/// - `enter` records a child and refuses it once the registry is closed, so a
///   step that starts while Studio is exiting is ended at once.
/// - `close` refuses every later child and returns the ones still running.
pub struct RunningChildren {
    pids: Mutex<Vec<u32>>,
    closed: AtomicBool,
}

impl RunningChildren {
    pub const fn new() -> Self {
        Self {
            pids: Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
        }
    }

    fn enter(&self, pid: u32) -> bool {
        let mut pids = self.pids.lock().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        pids.push(pid);
        true
    }

    fn leave(&self, pid: u32) {
        let mut pids = self.pids.lock().unwrap_or_else(|e| e.into_inner());
        pids.retain(|p| *p != pid);
    }

    fn close(&self) -> Vec<u32> {
        let pids = self.pids.lock().unwrap_or_else(|e| e.into_inner());
        self.closed.store(true, Ordering::SeqCst);
        pids.clone()
    }

    /// Close the registry and kill every child still running, with its own
    /// children (the package installer started by uv). Returns how many were asked to end.
    pub fn stop_all(&self) -> usize {
        let pids = self.close();
        for pid in &pids {
            kill_tree(*pid);
        }
        pids.len()
    }
}

impl Default for RunningChildren {
    fn default() -> Self {
        Self::new()
    }
}

/// Every child started by [`SystemProcessRunner`].
pub static RUNNING_CHILDREN: RunningChildren = RunningChildren::new();

/// Ends a child and every process under it, however deep (setup, then the
/// package installer, then what that installer starts). On Unix each process is frozen before its own
/// children are read, so none can start a new one while the tree is walked.
fn kill_tree(pid: u32) {
    #[cfg(unix)]
    {
        let tree = frozen_tree(pid);
        let mut command = hidden_command("kill");
        command.arg("-KILL");
        command.args(tree.iter().map(u32::to_string));
        quiet_status(command);
    }
    #[cfg(windows)]
    {
        let mut command = hidden_command("taskkill");
        command.args(["/F", "/T", "/PID", &pid.to_string()]);
        quiet_status(command);
    }
}

fn quiet_status(mut command: Command) {
    let _ = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// The process and all its descendants, each stopped (`SIGSTOP`) before its
/// children are listed. Parents come before their children.
#[cfg(unix)]
fn frozen_tree(root: u32) -> Vec<u32> {
    let mut tree = vec![root];
    let mut next = 0;
    while next < tree.len() {
        let pid = tree[next].to_string();
        next += 1;
        let mut stop = hidden_command("kill");
        stop.args(["-STOP", &pid]);
        quiet_status(stop);
        let listed = hidden_command("pgrep")
            .args(["-P", &pid])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let Ok(listed) = listed else { continue };
        for child in String::from_utf8_lossy(&listed.stdout).split_whitespace() {
            if let Ok(child) = child.parse::<u32>() {
                if !tree.contains(&child) {
                    tree.push(child);
                }
            }
        }
    }
    tree
}

/// Leaves the registry whichever way a run ends.
struct Registered<'a> {
    children: &'a RunningChildren,
    pid: u32,
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        self.children.leave(self.pid);
    }
}

/// Real runner: `Command::args` only. There is no shell anywhere, so no
/// interpolation is possible by construction.
pub struct SystemProcessRunner;

impl ProcessRunner for SystemProcessRunner {
    fn run(
        &self,
        program: &Path,
        args: &[&str],
        env: &[(String, String)],
        timeout: Duration,
    ) -> Result<ProcessOutcome, ProcessFailure> {
        run_registered(&RUNNING_CHILDREN, program, args, env, timeout)
    }
}

fn run_registered(
    children: &RunningChildren,
    program: &Path,
    args: &[&str],
    env: &[(String, String)],
    timeout: Duration,
) -> Result<ProcessOutcome, ProcessFailure> {
    let mut child = hidden_command(program)
        .args(args)
        // The parent environment is inherited, never cleared - the
        // engine resolves PATH and home the way an interactive call
        // would. Explicit pairs name an instance (NBX_SOCKET_PATH).
        .envs(env.iter().cloned())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| ProcessFailure::Spawn(error.to_string()))?;
    if !children.enter(child.id()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ProcessFailure::Spawn("Studio is closing.".into()));
    }
    let _registered = Registered {
        children,
        pid: child.id(),
    };

    // Drain both pipes off-thread: the child can never block on a full
    // pipe while we poll for exit, and a kill closes the pipes.
    let stdout = drain(child.stdout.take().expect("stdout piped"));
    let stderr = drain(child.stderr.take().expect("stderr piped"));

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                // A descendant may still hold the pipes open; stay within the deadline.
                let grace = deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_secs(1));
                let stdout = match stdout.recv_timeout(grace) {
                    Ok(text) => text,
                    Err(_) => {
                        return Err(ProcessFailure::Timeout {
                            stderr: stderr
                                .recv_timeout(Duration::from_secs(1))
                                .unwrap_or_default(),
                        })
                    }
                };
                return Ok(ProcessOutcome {
                    exit_code: status.code(),
                    stdout,
                    stderr: stderr
                        .recv_timeout(Duration::from_secs(1))
                        .unwrap_or_default(),
                });
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ProcessFailure::Timeout {
                    stderr: stderr
                        .recv_timeout(Duration::from_secs(1))
                        .unwrap_or_default(),
                });
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(error) => return Err(ProcessFailure::Spawn(error.to_string())),
        }
    }
}

fn drain(mut pipe: impl Read + Send + 'static) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 8192];
        while bytes.len() < MAX_OUTPUT_BYTES {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => bytes.extend_from_slice(&chunk[..read]),
            }
        }
        let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    receiver
}

pub trait EngineLocator: Send + Sync {
    fn locate(&self, executable_name: &str) -> Option<PathBuf>;
}

/// PATH lookup with optional user-configured override and standard user-bin
/// directories (needed when macOS/Windows/Linux desktop launchers do not inherit
/// shell PATH entries like `~/.local/bin`, `$VIRTUAL_ENV/bin`, or Homebrew).
pub struct ConfiguredEngineLocator {
    pub configured_path: Option<PathBuf>,
}

impl EngineLocator for ConfiguredEngineLocator {
    fn locate(&self, executable_name: &str) -> Option<PathBuf> {
        locate_executable(executable_name, self.configured_path.as_deref())
    }
}

fn push_versioned_subdirs(parent: &Path, leaf: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    // Reverse lexical sort prefers newer Python versions (e.g. 3.13, 3.12 over 3.9).
    dirs.sort_by(|a, b| b.cmp(a));
    for dir in dirs {
        out.push(dir.join(leaf));
    }
}

/// Returns `true` when `path` names a valid `executable_name` CLI binary
/// (`<name>`, `<name>.exe`, `<name>.cmd`, or `<name>.bat`, case-insensitive).
pub fn is_valid_configured_executable(executable_name: &str, path: &Path) -> bool {
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = file_name.to_ascii_lowercase();
    let expected = executable_name.to_ascii_lowercase();
    lower == expected
        || lower == format!("{expected}.exe")
        || lower == format!("{expected}.cmd")
        || lower == format!("{expected}.bat")
}

/// Returns `true` when `path` names a `neurobrix` executable
/// (`neurobrix`, `neurobrix.exe`, `neurobrix.cmd`, or `neurobrix.bat`,
/// case-insensitive).
pub fn is_valid_engine_executable_path(path: &Path) -> bool {
    is_valid_configured_executable("neurobrix", path)
}

pub fn locate_executable(executable_name: &str, configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = configured {
        if !is_valid_configured_executable(executable_name, path) {
            return None;
        }
        if is_executable_file(path) {
            return Some(path.to_path_buf());
        }
    }

    if let Ok(found) = which::which(executable_name) {
        if is_executable_file(&found) {
            return Some(found);
        }
    }

    let mut search_dirs: Vec<PathBuf> = Vec::new();
    let bin_subdir = if cfg!(windows) { "Scripts" } else { "bin" };

    for env_key in ["VIRTUAL_ENV", "CONDA_PREFIX"] {
        if let Some(prefix) = std::env::var_os(env_key) {
            search_dirs.push(PathBuf::from(prefix).join(bin_subdir));
        }
    }

    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home_path = PathBuf::from(home);
        search_dirs.push(home_path.join(".local").join("bin"));
        search_dirs.push(home_path.join(".cargo").join("bin"));
        search_dirs.push(home_path.join(".pyenv").join("shims"));
        for conda_dir in ["miniconda3", "anaconda3", "miniforge3", "mambaforge"] {
            search_dirs.push(home_path.join(conda_dir).join(bin_subdir));
        }
        push_versioned_subdirs(
            &home_path
                .join(".local")
                .join("share")
                .join("uv")
                .join("tools"),
            bin_subdir,
            &mut search_dirs,
        );

        #[cfg(target_os = "macos")]
        {
            // macOS user-level CLI entrypoints installed under ~/Library/Python/<ver>/bin
            push_versioned_subdirs(
                &home_path.join("Library").join("Python"),
                "bin",
                &mut search_dirs,
            );
        }
    }

    #[cfg(target_os = "macos")]
    {
        search_dirs.push(PathBuf::from("/opt/homebrew/bin"));
        search_dirs.push(PathBuf::from("/usr/local/bin"));
        push_versioned_subdirs(
            Path::new("/Library/Frameworks/Python.framework/Versions"),
            "bin",
            &mut search_dirs,
        );
    }

    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            push_versioned_subdirs(
                &PathBuf::from(appdata).join("Python"),
                "Scripts",
                &mut search_dirs,
            );
        }
        if let Some(local_appdata) = std::env::var_os("LOCALAPPDATA") {
            push_versioned_subdirs(
                &PathBuf::from(local_appdata).join("Programs").join("Python"),
                "Scripts",
                &mut search_dirs,
            );
        }
    }

    let names: Vec<String> = if cfg!(windows) {
        vec![
            format!("{executable_name}.exe"),
            format!("{executable_name}.cmd"),
            executable_name.to_owned(),
        ]
    } else {
        vec![executable_name.to_owned()]
    };

    for dir in search_dirs {
        for name in &names {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }

    None
}

pub(crate) fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::io::Read;
        use std::os::unix::fs::PermissionsExt;
        let ok_perm = std::fs::metadata(path)
            .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
            .unwrap_or(false);
        if !ok_perm {
            return false;
        }
        let mut buf = [0u8; 256];
        let Ok(mut file) = std::fs::File::open(path) else {
            return false;
        };
        let Ok(n) = file.read(&mut buf) else {
            return false;
        };
        let head = &buf[..n];
        if !head.starts_with(b"#!") {
            return true;
        }
        let line_bytes = head
            .split(|&b| b == b'\n' || b == b'\r')
            .next()
            .unwrap_or(head);
        let Ok(line) = std::str::from_utf8(&line_bytes[2..]) else {
            return false;
        };
        let mut parts = line.split_whitespace();
        let Some(interp) = parts.next() else {
            return false;
        };
        if interp == "/usr/bin/env" {
            let prog = parts.find(|tok| !tok.starts_with('-') && !tok.contains('='));
            let Some(prog) = prog else {
                return false;
            };
            if prog.starts_with('/') {
                Path::new(prog).is_file()
            } else {
                which::which(prog).map(|p| p.is_file()).unwrap_or(false)
            }
        } else {
            Path::new(interp).is_file()
        }
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(test)]
mod common_tests {
    use super::*;

    #[test]
    fn create_no_window_matches_win32_constant() {
        assert_eq!(CREATE_NO_WINDOW, 0x0800_0000);
    }

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<std::ffi::OsString> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| {
            owned
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| std::ffi::OsString::from(v))
        }
    }

    #[test]
    fn outside_an_appimage_the_user_environment_passes_untouched() {
        let fixes = appimage_env_fixes(env_of(&[
            ("PYTHONHOME", "/opt/runtime"),
            ("PYTHONPATH", "/home/u/lib"),
            ("LD_LIBRARY_PATH", "/usr/local/cuda/lib64"),
        ]));
        assert!(fixes.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn inside_an_appimage_the_runtime_variables_go_and_the_saved_library_path_returns() {
        let fixes = appimage_env_fixes(env_of(&[
            ("APPIMAGE", "/home/u/Studio.AppImage"),
            ("APPDIR", "/tmp/.mount_Studio"),
            ("PYTHONHOME", "/tmp/.mount_Studio/usr"),
            ("PYTHONPATH", "/tmp/.mount_Studio/usr/lib/runtime3"),
            (
                "LD_LIBRARY_PATH",
                "/tmp/.mount_Studio/usr/lib:/usr/local/cuda/lib64",
            ),
            ("LD_LIBRARY_PATH_ORIG", "/usr/local/cuda/lib64"),
        ]));
        assert_eq!(
            fixes,
            vec![
                EnvFix::Remove("PYTHONHOME"),
                EnvFix::Remove("PYTHONPATH"),
                EnvFix::Set("LD_LIBRARY_PATH", "/usr/local/cuda/lib64".into()),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn inside_an_appimage_without_a_saved_path_the_bundle_entries_are_stripped() {
        let fixes = appimage_env_fixes(env_of(&[
            ("APPDIR", "/tmp/.mount_Studio"),
            (
                "LD_LIBRARY_PATH",
                "/tmp/.mount_Studio/usr/lib:/opt/rocm/lib",
            ),
        ]));
        assert_eq!(
            fixes,
            vec![
                EnvFix::Remove("PYTHONHOME"),
                EnvFix::Remove("PYTHONPATH"),
                EnvFix::Set("LD_LIBRARY_PATH", "/opt/rocm/lib".into()),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_library_path_made_only_of_bundle_entries_is_removed() {
        let fixes = appimage_env_fixes(env_of(&[
            ("APPIMAGE", "/home/u/Studio.AppImage"),
            ("APPDIR", "/tmp/.mount_Studio"),
            (
                "LD_LIBRARY_PATH",
                "/tmp/.mount_Studio/usr/lib:/tmp/.mount_Studio/lib",
            ),
        ]));
        assert!(fixes.contains(&EnvFix::Remove("LD_LIBRARY_PATH")));
    }

    #[test]
    fn a_runtime_home_under_the_bundle_marks_an_appimage_even_without_appimage() {
        let fixes = appimage_env_fixes(env_of(&[
            ("APPDIR", "/tmp/.mount_Studio"),
            ("PYTHONHOME", "/tmp/.mount_Studio/usr"),
        ]));
        assert!(fixes.contains(&EnvFix::Remove("PYTHONHOME")));
        assert!(fixes.contains(&EnvFix::Remove("PYTHONPATH")));
        assert!(!fixes.iter().any(|f| matches!(f, EnvFix::Set(..))));
    }

    #[test]
    fn hidden_command_preserves_program_args_and_env() {
        let mut cmd = hidden_command("neurobrix");
        cmd.args(["info", "--json"]).env("NBX_TEST_KEY", "42");
        assert_eq!(cmd.get_program(), OsStr::new("neurobrix"));
        let args: Vec<&OsStr> = cmd.get_args().collect();
        assert_eq!(args, vec![OsStr::new("info"), OsStr::new("--json")]);
        let envs: Vec<(&OsStr, Option<&OsStr>)> = cmd.get_envs().collect();
        assert_eq!(
            envs,
            vec![(OsStr::new("NBX_TEST_KEY"), Some(OsStr::new("42")))]
        );
    }

    #[test]
    fn hidden_tokio_command_preserves_program_args_and_env() {
        let mut cmd = hidden_tokio_command("neurobrix");
        cmd.args(["serve", "--foreground"])
            .env("NBX_SOCKET_PATH", "/tmp/test.sock");
        let std_cmd = cmd.as_std();
        assert_eq!(std_cmd.get_program(), OsStr::new("neurobrix"));
        let args: Vec<&OsStr> = std_cmd.get_args().collect();
        assert_eq!(args, vec![OsStr::new("serve"), OsStr::new("--foreground")]);
        let envs: Vec<(&OsStr, Option<&OsStr>)> = std_cmd.get_envs().collect();
        assert_eq!(
            envs,
            vec![(
                OsStr::new("NBX_SOCKET_PATH"),
                Some(OsStr::new("/tmp/test.sock"))
            )]
        );
    }

    /// Source-audit guard: every production subprocess in `src-tauri/src/` must
    /// go through `hidden_command` or `hidden_tokio_command` so Windows builds
    /// never flash blank console windows.
    #[test]
    fn no_raw_command_new_in_production_code() {
        fn visit(dir: &Path, violations: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).expect("read src dir") {
                let path = entry.expect("dir entry").path();
                if path.is_dir() {
                    visit(&path, violations);
                    continue;
                }
                if path.extension() != Some(OsStr::new("rs")) {
                    continue;
                }
                if path.ends_with(Path::new("engine/process.rs")) {
                    continue;
                }
                let content = std::fs::read_to_string(&path).expect("read rs file");
                // Stop scanning at the first `#[cfg(test)]` / `#[cfg(all(test,`
                // test module marker; production code lives above it.
                let mut in_test_section = false;
                for (idx, line) in content.lines().enumerate() {
                    let trimmed = line.trim();
                    if trimmed.starts_with("#[cfg(test)]") || trimmed.starts_with("#[cfg(all(test,")
                    {
                        in_test_section = true;
                    }
                    if in_test_section {
                        continue;
                    }
                    if trimmed.starts_with("//") {
                        continue;
                    }
                    if line.contains("Command::new(") {
                        violations.push(format!("{}:{}: {trimmed}", path.display(), idx + 1));
                    }
                }
            }
        }

        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut violations = Vec::new();
        visit(&src_dir, &mut violations);
        assert!(
            violations.is_empty(),
            "Found raw Command::new(...) in production code outside engine/process.rs:\n{}",
            violations.join("\n")
        );
    }

    #[test]
    fn validates_engine_executable_file_names() {
        for valid in [
            "/usr/local/bin/neurobrix",
            "/opt/venv/bin/NEUROBRIX",
            "C:/Tools/NeuroBrix/neurobrix.exe",
            "C:/Tools/NeuroBrix/NeuroBrix.EXE",
            "C:/tools/neurobrix.cmd",
            "C:/tools/neurobrix.bat",
            "neurobrix",
        ] {
            assert!(
                is_valid_engine_executable_path(Path::new(valid)),
                "expected '{valid}' to be accepted"
            );
        }

        for invalid in [
            "",
            "/bin/sh",
            "/usr/bin/env",
            "/tmp/evil-neurobrix",
            "/tmp/neurobrix.sh",
            "/tmp/neurobrix.bin",
            "cmd.exe",
            "/",
        ] {
            assert!(
                !is_valid_engine_executable_path(Path::new(invalid)),
                "expected '{invalid}' to be rejected"
            );
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn alive(pid: u32) -> bool {
        hidden_command("kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    #[test]
    fn killing_a_child_ends_its_grandchildren_too() {
        let dir = std::env::temp_dir().join(format!("nbx-studio-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let deepest = dir.join("deepest.pid");
        // Three levels: sh (setup) -> sh (installer) -> sleep (its own child).
        // The escaped `$!` is read by the inner shell, which alone knows the sleep.
        let inner = format!("sleep 60 & echo \\$! > '{}'; wait", deepest.display());
        let outer = format!("sh -c \"{inner}\" & wait");
        let mut root = hidden_command("sh")
            .args(["-c", &outer])
            .stdin(Stdio::null())
            .spawn()
            .expect("spawn");
        let started = Instant::now();
        let grandchild = loop {
            if let Some(pid) = std::fs::read_to_string(&deepest)
                .ok()
                .and_then(|t| t.trim().parse::<u32>().ok())
            {
                break pid;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "tree never started"
            );
            thread::sleep(Duration::from_millis(10));
        };
        assert!(alive(grandchild));
        kill_tree(root.id());
        let _ = root.wait();
        let ended = Instant::now();
        while alive(grandchild) {
            assert!(
                ended.elapsed() < Duration::from_secs(10),
                "the grandchild {grandchild} outlived the kill"
            );
            thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn studio_exit_kills_a_running_setup_child_and_refuses_the_next() {
        let children = std::sync::Arc::new(RunningChildren::new());
        let running = std::sync::Arc::clone(&children);
        let started = Instant::now();
        let step = thread::spawn(move || {
            run_registered(
                &running,
                Path::new("sleep"),
                &["30"],
                &[],
                Duration::from_secs(60),
            )
        });
        while children.pids.lock().unwrap().is_empty() {
            assert!(started.elapsed() < Duration::from_secs(10), "never started");
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(children.stop_all(), 1);
        let outcome = step.join().unwrap();
        assert!(matches!(
            outcome,
            Ok(ProcessOutcome {
                exit_code: None,
                ..
            })
        ));
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(children.pids.lock().unwrap().is_empty());

        let next = run_registered(
            &children,
            Path::new("true"),
            &[],
            &[],
            Duration::from_secs(5),
        );
        assert!(matches!(next, Err(ProcessFailure::Spawn(reason)) if reason.contains("closing")));
    }

    #[test]
    fn locate_executable_refuses_arbitrary_configured_binary() {
        let dir =
            std::env::temp_dir().join(format!("nbx-studio-locate-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let arbitrary = dir.join("evil");
        std::fs::write(&arbitrary, "#!/bin/sh\nexit 0\n").expect("write evil");
        std::fs::set_permissions(&arbitrary, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 755");
        assert!(locate_executable("neurobrix", Some(&arbitrary)).is_none());

        let valid = dir.join("neurobrix");
        std::fs::write(&valid, "#!/bin/sh\nexit 0\n").expect("write neurobrix");
        std::fs::set_permissions(&valid, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 755");
        assert_eq!(
            locate_executable("neurobrix", Some(&valid)),
            Some(valid.clone())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_executable_file_is_not_treated_as_executable() {
        let dir =
            std::env::temp_dir().join(format!("nbx-studio-exec-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let non_exec = dir.join("neurobrix-nonexec");
        std::fs::write(&non_exec, "#!/bin/sh\nexit 0\n").expect("write non-exec");
        std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644))
            .expect("chmod 644");
        assert!(!is_executable_file(&non_exec));

        let exec = dir.join("neurobrix-exec");
        std::fs::write(&exec, "#!/bin/sh\nexit 0\n").expect("write exec");
        std::fs::set_permissions(&exec, std::fs::Permissions::from_mode(0o755)).expect("chmod 755");
        assert!(is_executable_file(&exec));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hidden_command_runs_child_with_args_and_env() {
        let output = hidden_command("sh")
            .args(["-c", "printf '%s:%s' \"$1\" \"$NBX_TEST_ENV\"", "--", "ok"])
            .env("NBX_TEST_ENV", "passed")
            .output()
            .expect("spawn sh via hidden_command");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout), "ok:passed");
    }

    /// The shell exits immediately but its backgrounded child holds both
    /// pipe write-ends open; the probe must fail as a timeout within its
    /// budget instead of stalling on the held pipes.
    #[test]
    fn a_grandchild_holding_the_pipe_fails_as_a_timeout() {
        match SystemProcessRunner.run(
            Path::new("sh"),
            &["-c", "sleep 2 & exit 0"],
            &[],
            Duration::from_millis(500),
        ) {
            Err(ProcessFailure::Timeout { .. }) => {}
            Err(ProcessFailure::Spawn(message)) => panic!("spawn failed: {message}"),
            Ok(outcome) => panic!(
                "expected a timeout failure, got exit code {:?}",
                outcome.exit_code
            ),
        }
    }

    #[cfg(unix)]
    #[test]
    fn locate_executable_skips_script_with_broken_shebang_interpreter() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("nbx-studio-shebang-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let broken_interp = dir.join("missing-interp");
        let broken_script = dir.join("neurobrix-broken");
        std::fs::write(
            &broken_script,
            format!("#!{}\nexit 0\n", broken_interp.display()),
        )
        .expect("write broken script");
        std::fs::set_permissions(&broken_script, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 755");
        assert!(
            !is_executable_file(&broken_script),
            "script with missing shebang interpreter must be rejected"
        );

        let env_broken = dir.join("neurobrix-env-broken");
        std::fs::write(
            &env_broken,
            "#!/usr/bin/env definitely-missing-nbx-interp\n",
        )
        .expect("write env broken script");
        std::fs::set_permissions(&env_broken, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 755");
        assert!(
            !is_executable_file(&env_broken),
            "script with missing /usr/bin/env interpreter must be rejected"
        );

        let env_assign_broken = dir.join("neurobrix-env-assign-broken");
        std::fs::write(
            &env_assign_broken,
            "#!/usr/bin/env FOO=bar definitely-missing-nbx-interp\n",
        )
        .expect("write env assign broken script");
        std::fs::set_permissions(&env_assign_broken, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 755");
        assert!(
            !is_executable_file(&env_assign_broken),
            "script with VAR=val and missing /usr/bin/env interpreter must be rejected"
        );

        let env_assign_valid = dir.join("neurobrix-env-assign-valid");
        std::fs::write(&env_assign_valid, "#!/usr/bin/env FOO=bar sh\nexit 0\n")
            .expect("write env assign valid script");
        std::fs::set_permissions(&env_assign_valid, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 755");
        assert!(is_executable_file(&env_assign_valid));

        let valid_script = dir.join("neurobrix");
        std::fs::write(&valid_script, "#!/bin/sh\nexit 0\n").expect("write valid script");
        std::fs::set_permissions(&valid_script, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 755");
        assert!(is_executable_file(&valid_script));
        assert_eq!(
            locate_executable("neurobrix", Some(&valid_script)),
            Some(valid_script.clone())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

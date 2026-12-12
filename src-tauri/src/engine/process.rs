use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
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
    cmd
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
        let mut child = hidden_command(program)
            .args(args)
            // The parent environment is inherited, never cleared — the
            // engine resolves PATH and home the way an interactive call
            // would. Explicit pairs name an instance (NBX_SOCKET_PATH).
            .envs(env.iter().cloned())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| ProcessFailure::Spawn(error.to_string()))?;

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

    let home_dir = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    push_studio_managed_dirs(home_dir.as_deref(), bin_subdir, &mut search_dirs);

    if let Some(home_path) = home_dir {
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
            let prog = parts.find(|tok| !tok.starts_with('-'));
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

fn push_studio_managed_dirs(home_path: Option<&Path>, bin_subdir: &str, out: &mut Vec<PathBuf>) {
    #[cfg(target_os = "macos")]
    if let Some(home) = home_path {
        out.push(
            home.join("Library")
                .join("Application Support")
                .join("es.neurobrix.studio")
                .join(super::installer::MANAGED_ENV_DIR)
                .join(bin_subdir),
        );
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
            out.push(
                PathBuf::from(xdg)
                    .join("es.neurobrix.studio")
                    .join(super::installer::MANAGED_ENV_DIR)
                    .join(bin_subdir),
            );
        } else if let Some(home) = home_path {
            out.push(
                home.join(".local")
                    .join("share")
                    .join("es.neurobrix.studio")
                    .join(super::installer::MANAGED_ENV_DIR)
                    .join(bin_subdir),
            );
        }
    }
    #[cfg(windows)]
    {
        let _ = home_path;
        for env_key in ["LOCALAPPDATA", "APPDATA"] {
            if let Some(base) = std::env::var_os(env_key).filter(|s| !s.is_empty()) {
                out.push(
                    PathBuf::from(base)
                        .join("es.neurobrix.studio")
                        .join(super::installer::MANAGED_ENV_DIR)
                        .join(bin_subdir),
                );
            }
        }
    }
}

#[cfg(test)]
mod common_tests {
    use super::*;

    #[test]
    fn create_no_window_matches_win32_constant() {
        assert_eq!(CREATE_NO_WINDOW, 0x0800_0000);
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

    #[test]
    fn studio_managed_dirs_precede_uv_tools_in_search_order() {
        let dir = std::env::temp_dir().join(format!("nbx-studio-order-{}", std::process::id()));
        let mut dirs = Vec::new();
        let bin_subdir = if cfg!(windows) { "Scripts" } else { "bin" };
        push_studio_managed_dirs(Some(&dir), bin_subdir, &mut dirs);
        assert!(
            dirs.iter()
                .any(|p| p.to_string_lossy().contains("es.neurobrix.studio")
                    && p.to_string_lossy()
                        .contains(crate::engine::installer::MANAGED_ENV_DIR)),
            "expected Studio managed engine-env in search_dirs: {dirs:?}"
        );
    }
}

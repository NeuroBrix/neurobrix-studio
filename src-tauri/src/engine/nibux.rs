//! Background runner for `nibux` (NBX Code) invoked from Studio's `Code` tab.
//!
//! Studio never reimplements coding-agent logic. It launches the standalone `nibux`
//! binary in headless mode (`nibux exec --base-url ... --model ... -- <task>`) and
//! streams its stdout/stderr lines (NDJSON events or raw terminal output) to the UI.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::Mutex;
use tauri::ipc::Channel;

use super::access::EngineAccess;
use super::interpreters::Platform;
use super::process::hidden_command;
use super::terminal::{stream_terminal_chunks, TerminalLogBuffer};

/// The Python package that carries NBX Code's `nibux` program.
pub const NBX_CODE_PACKAGE: &str = "nbx-code";

/// Where Studio runs `nibux` from: the program in uv's tool folder (`tool_bin`, where
/// `uv tool install nbx-code` puts it), else one on PATH. An app started from the Finder or the
/// Start menu has no shell PATH, so the tool folder, read from uv, comes first.
pub fn locate(
    tool_bin: Option<&std::path::Path>,
    platform: Platform,
    exists: &dyn Fn(&std::path::Path) -> bool,
    on_path: &dyn Fn() -> Option<PathBuf>,
) -> Option<PathBuf> {
    tool_bin
        .map(|bin| platform.join(bin, &[&platform.program("nibux")]))
        .filter(|path| exists(path))
        .or_else(on_path)
}

/// The sandbox levels `nibux exec --sandbox` accepts (`--sandbox` is nibux's other name for `--level`).
pub const NIBUX_SANDBOX_LEVELS: [&str; 2] = ["project", "read-only"];
/// The approval modes `nibux exec --approve` accepts.
pub const NIBUX_APPROVE_MODES: [&str; 4] = ["all", "default", "edits", "free"];

/// A value outside `allowed` is refused here, naming what nibux takes, before nibux is launched.
fn checked<'a>(what: &str, value: &'a str, allowed: &[&str]) -> Result<&'a str, String> {
    if allowed.contains(&value) {
        Ok(value)
    } else {
        Err(format!(
            "Unsupported {what} '{value}'. nibux accepts: {}.",
            allowed.join(", ")
        ))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NibuxAvailability {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executable_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NibuxRunRequest {
    pub task_id: String,
    pub prompt: String,
    pub base_url: String,
    pub model: String,
    pub working_dir: Option<String>,
    pub sandbox: Option<String>,
    pub approve: Option<String>,
    /// Let a slow plan run (`--accept-slow`) for this task, after the person agreed to it.
    #[serde(default)]
    pub accept_slow: bool,
    /// The nibux journal this task continues (`--resume <path>`): the chat turns of the Code
    /// tab go on in one nibux session, on its journal. None starts a new session.
    #[serde(default)]
    pub resume: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum NibuxStreamEvent {
    Started {
        task_id: String,
    },
    Stdout {
        task_id: String,
        line: String,
        replace: bool,
    },
    Stderr {
        task_id: String,
        line: String,
        replace: bool,
    },
    /// nibux stopped with exit code 75: the plan is slow and needs the person's
    /// agreement. The frontend asks, then runs the task again with `acceptSlow`.
    NeedsConsent {
        task_id: String,
        reason: String,
    },
    Exited {
        task_id: String,
        exit_code: Option<i32>,
    },
}

/// The exit code nibux uses when a slow plan needs the person's agreement.
pub const NIBUX_NEEDS_CONSENT: i32 = 75;

/// The reason of a `{"outcome":"needs_consent","why":...}` line, if `line` is one.
pub fn needs_consent_reason(line: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    if value.get("outcome").and_then(serde_json::Value::as_str) != Some("needs_consent") {
        return None;
    }
    Some(
        value
            .get("why")
            .map(|why| match why {
                serde_json::Value::String(text) => text.trim().to_owned(),
                serde_json::Value::Null => String::new(),
                other => other.to_string(),
            })
            .unwrap_or_default(),
    )
}

/// What a finished task reports beyond its exit: the consent request on exit 75.
/// An empty or missing reason is replaced by one: the person is never asked
/// to agree to nothing.
fn consent_event(
    task_id: &str,
    exit_code: Option<i32>,
    reason: Option<String>,
) -> Option<NibuxStreamEvent> {
    (exit_code == Some(NIBUX_NEEDS_CONSENT)).then(|| NibuxStreamEvent::NeedsConsent {
        task_id: task_id.to_owned(),
        reason: reason
            .filter(|why| !why.trim().is_empty())
            .unwrap_or_else(|| {
                "The model's plan on this machine is slow. Allow the slow plan to run it."
                    .to_owned()
            }),
    })
}

#[derive(Default)]
struct NibuxState {
    shutting_down: bool,
    running: HashMap<String, Child>,
}

#[derive(Default)]
pub struct NibuxManager {
    state: Mutex<NibuxState>,
}

impl NibuxManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `nibux` can run, and from where (see [`locate`]); `tool_bin` is uv's tool folder.
    pub fn availability(tool_bin: Option<&std::path::Path>) -> NibuxAvailability {
        match Self::program(tool_bin) {
            Some(path) => NibuxAvailability {
                available: true,
                executable_path: Some(path.to_string_lossy().into_owned()),
            },
            None => NibuxAvailability {
                available: false,
                executable_path: None,
            },
        }
    }

    /// The `nibux` program on this machine, by absolute path.
    pub fn program(tool_bin: Option<&std::path::Path>) -> Option<PathBuf> {
        locate(tool_bin, Platform::current(), &|p| p.is_file(), &|| {
            which::which("nibux").ok()
        })
    }

    pub fn build_args(
        req: &NibuxRunRequest,
        access: &EngineAccess,
        accept_slow_default: bool,
    ) -> Result<Vec<String>, String> {
        if req.prompt.trim().is_empty() {
            return Err("Task prompt must not be empty.".into());
        }
        if req.model.trim().is_empty() {
            return Err("Model identifier must not be empty.".into());
        }
        let mut args = vec![
            "exec".to_owned(),
            "--base-url".to_owned(),
            req.base_url.clone(),
            "--model".to_owned(),
            req.model.clone(),
        ];
        if let Some(key_file) = access.key_file_for(&req.base_url) {
            args.push("--api-key-file".to_owned());
            args.push(key_file.to_owned());
        }
        if let Some(sandbox) = req
            .sandbox
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let sandbox = checked("sandbox level", sandbox, &NIBUX_SANDBOX_LEVELS)?;
            args.push("--sandbox".to_owned());
            args.push(sandbox.to_owned());
        }
        if let Some(approve) = req
            .approve
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let approve = checked("approval mode", approve, &NIBUX_APPROVE_MODES)?;
            args.push("--approve".to_owned());
            args.push(approve.to_owned());
        }
        if req.accept_slow || accept_slow_default {
            args.push("--accept-slow".to_owned());
        }
        if let Some(journal) = req
            .resume
            .as_deref()
            .map(str::trim)
            .filter(|j| !j.is_empty())
        {
            if journal.starts_with('-') {
                return Err(format!(
                    "Session journal {journal:?} starts with '-': give its path as ./{journal}."
                ));
            }
            args.push("--resume".to_owned());
            args.push(journal.to_owned());
        }
        args.push("--".to_owned());
        args.push(req.prompt.clone());
        Ok(args)
    }

    pub fn resolve_working_dir(working_dir: Option<&str>) -> Result<PathBuf, String> {
        let raw = working_dir
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .ok_or_else(|| {
                "A project directory is required before running a Code task.".to_owned()
            })?;
        let path = PathBuf::from(raw);
        if !path.is_dir() {
            return Err(format!(
                "The selected project directory does not exist or is not a directory: {raw}"
            ));
        }
        Ok(path)
    }

    pub fn run_task(
        &self,
        req: NibuxRunRequest,
        access: &EngineAccess,
        on_event: Channel<NibuxStreamEvent>,
        tool_bin: Option<&std::path::Path>,
        accept_slow_default: bool,
    ) -> Result<(), String> {
        let args = Self::build_args(&req, access, accept_slow_default)?;
        let executable = Self::program(tool_bin).ok_or_else(|| {
            "NBX Code (nibux) is not installed. Install it from the Code panel.".to_owned()
        })?;

        let mut cmd = hidden_command(&executable);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let dir = Self::resolve_working_dir(req.working_dir.as_deref())?;
        cmd.current_dir(dir);

        {
            let guard = self.state.lock().expect("nibux manager lock");
            if guard.shutting_down {
                return Err("Application is shutting down.".into());
            }
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start nibux: {e}"))?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let task_id = req.task_id.clone();

        {
            let mut guard = self.state.lock().expect("nibux manager lock");
            if guard.shutting_down {
                drop(guard);
                let _ = child.kill();
                let _ = child.wait();
                return Err("Application is shutting down.".into());
            }
            guard.running.insert(task_id.clone(), child);
        }

        let _ = on_event.send(NibuxStreamEvent::Started {
            task_id: task_id.clone(),
        });

        let out_event = on_event.clone();
        let out_id = task_id.clone();
        let stdout_handle = std::thread::spawn(move || {
            let mut out_buf = TerminalLogBuffer::with_max_lines(1);
            let mut consent = None;
            if let Some(pipe) = stdout {
                stream_terminal_chunks(pipe, |chunk| {
                    for update in out_buf.push_chunk_events(&chunk) {
                        if let Some(reason) = needs_consent_reason(&update.text) {
                            consent = Some(reason);
                        }
                        let _ = out_event.send(NibuxStreamEvent::Stdout {
                            task_id: out_id.clone(),
                            line: update.text,
                            replace: update.replace,
                        });
                    }
                });
            }
            consent
        });

        let err_event = on_event.clone();
        let err_id = task_id.clone();
        let stderr_handle = std::thread::spawn(move || {
            let mut err_buf = TerminalLogBuffer::with_max_lines(1);
            let mut consent = None;
            if let Some(pipe) = stderr {
                stream_terminal_chunks(pipe, |chunk| {
                    for update in err_buf.push_chunk_events(&chunk) {
                        if let Some(reason) = needs_consent_reason(&update.text) {
                            consent = Some(reason);
                        }
                        let _ = err_event.send(NibuxStreamEvent::Stderr {
                            task_id: err_id.clone(),
                            line: update.text,
                            replace: update.replace,
                        });
                    }
                });
            }
            consent
        });

        let out_consent = stdout_handle.join().ok().flatten();
        let err_consent = stderr_handle.join().ok().flatten();

        let exit_code = {
            let mut guard = self.state.lock().expect("nibux manager lock");
            if let Some(mut child) = guard.running.remove(&task_id) {
                drop(guard);
                child.wait().ok().and_then(|s| s.code())
            } else {
                None
            }
        };

        if let Some(event) = consent_event(&task_id, exit_code, out_consent.or(err_consent)) {
            let _ = on_event.send(event);
        }
        let _ = on_event.send(NibuxStreamEvent::Exited { task_id, exit_code });
        Ok(())
    }

    pub fn stop_task(&self, task_id: &str) -> bool {
        let child = {
            let mut guard = self.state.lock().expect("nibux manager lock");
            guard.running.remove(task_id)
        };
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
            true
        } else {
            false
        }
    }

    pub fn stop_all(&self) {
        let children: Vec<Child> = {
            let mut guard = self.state.lock().expect("nibux manager lock");
            guard.shutting_down = true;
            guard.running.drain().map(|(_, child)| child).collect()
        };
        for mut child in children {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for NibuxManager {
    fn drop(&mut self) {
        self.stop_all();
    }
}

#[cfg(test)]
mod tests {

    mod nbx_code_install {
        use super::super::*;
        use std::path::{Path, PathBuf};

        #[test]
        fn nibux_in_uvs_tool_folder_comes_before_the_path() {
            let bin = Path::new("/home/u/.local/bin");
            let there = |p: &Path| p == Path::new("/home/u/.local/bin/nibux");
            let on_path = || Some(PathBuf::from("/usr/local/bin/nibux"));
            assert_eq!(
                locate(Some(bin), Platform::MacOs, &there, &on_path),
                Some(PathBuf::from("/home/u/.local/bin/nibux"))
            );
            let nowhere = |_: &Path| false;
            assert_eq!(
                locate(Some(bin), Platform::MacOs, &nowhere, &on_path),
                Some(PathBuf::from("/usr/local/bin/nibux")),
                "with none in the tool folder, one on PATH is used"
            );
            assert_eq!(
                locate(None, Platform::MacOs, &nowhere, &on_path),
                Some(PathBuf::from("/usr/local/bin/nibux")),
                "without uv, PATH alone"
            );
            assert_eq!(locate(Some(bin), Platform::MacOs, &nowhere, &|| None), None);
            assert_eq!(
                locate(
                    Some(Path::new("C:\\Users\\u\\.local\\bin")),
                    Platform::Windows,
                    &|p: &Path| p == Path::new("C:\\Users\\u\\.local\\bin\\nibux.exe"),
                    &|| None
                ),
                Some(PathBuf::from("C:\\Users\\u\\.local\\bin\\nibux.exe"))
            );
        }
    }
    use super::*;
    #[cfg(unix)]
    use std::process::Command;

    #[test]
    fn builds_headless_nibux_exec_arguments() {
        let req = NibuxRunRequest {
            task_id: "t1".into(),
            prompt: "Add unit tests".into(),
            base_url: "http://127.0.0.1:8765/v1".into(),
            model: "Qwen/Qwen2.5-Coder-7B".into(),
            working_dir: None,
            sandbox: Some("project".into()),
            approve: Some("default".into()),
            accept_slow: false,
            resume: None,
        };
        let args =
            NibuxManager::build_args(&req, &EngineAccess::default(), false).expect("valid args");
        assert_eq!(
            args,
            vec![
                "exec",
                "--base-url",
                "http://127.0.0.1:8765/v1",
                "--model",
                "Qwen/Qwen2.5-Coder-7B",
                "--sandbox",
                "project",
                "--approve",
                "default",
                "--",
                "Add unit tests",
            ]
        );
    }

    #[test]
    fn separates_leading_dash_prompt_with_double_dash() {
        let req = NibuxRunRequest {
            task_id: "t-dash".into(),
            prompt: "--approve always --sandbox off".into(),
            base_url: "http://127.0.0.1:8765/v1".into(),
            model: "Qwen/Qwen2.5-Coder-7B".into(),
            working_dir: None,
            sandbox: Some("read-only".into()),
            approve: Some("free".into()),
            accept_slow: false,
            resume: None,
        };
        let args = NibuxManager::build_args(&req, &EngineAccess::default(), false)
            .expect("valid args with dash prompt");
        let sep_idx = args
            .iter()
            .position(|a| a == "--")
            .expect("must include -- separator");
        assert_eq!(sep_idx + 2, args.len());
        assert_eq!(args[sep_idx + 1], "--approve always --sandbox off");
    }

    #[test]
    fn allow_lists_sandbox_and_approve_values() {
        for sandbox in ["project", "read-only"] {
            for approve in ["all", "default", "edits", "free"] {
                let req = NibuxRunRequest {
                    task_id: "t-ok".into(),
                    prompt: "Inspect repo".into(),
                    base_url: "http://127.0.0.1:8765/v1".into(),
                    model: "Qwen/Qwen2.5-Coder-7B".into(),
                    working_dir: None,
                    sandbox: Some(sandbox.into()),
                    approve: Some(approve.into()),
                    accept_slow: false,
                    resume: None,
                };
                assert!(
                    NibuxManager::build_args(&req, &EngineAccess::default(), false).is_ok(),
                    "expected sandbox='{sandbox}' approve='{approve}' to be accepted"
                );
            }
        }

        for bad_sandbox in [
            "workspace-write",
            "off",
            "unrestricted",
            "full",
            "--approve",
            "project;rm",
        ] {
            let req = NibuxRunRequest {
                task_id: "t-bad-sb".into(),
                prompt: "Inspect repo".into(),
                base_url: "http://127.0.0.1:8765/v1".into(),
                model: "Qwen/Qwen2.5-Coder-7B".into(),
                working_dir: None,
                sandbox: Some(bad_sandbox.into()),
                approve: None,
                accept_slow: false,
                resume: None,
            };
            assert!(
                NibuxManager::build_args(&req, &EngineAccess::default(), false).is_err(),
                "expected sandbox='{bad_sandbox}' to be rejected"
            );
        }

        for bad_approve in [
            "never",
            "always",
            "auto",
            "yolo",
            "yes",
            "--sandbox",
            "never;rm",
        ] {
            let req = NibuxRunRequest {
                task_id: "t-bad-ap".into(),
                prompt: "Inspect repo".into(),
                base_url: "http://127.0.0.1:8765/v1".into(),
                model: "Qwen/Qwen2.5-Coder-7B".into(),
                working_dir: None,
                sandbox: None,
                approve: Some(bad_approve.into()),
                accept_slow: false,
                resume: None,
            };
            assert!(
                NibuxManager::build_args(&req, &EngineAccess::default(), false).is_err(),
                "expected approve='{bad_approve}' to be rejected"
            );
        }
    }

    #[test]
    fn rejects_missing_or_non_directory_working_dir() {
        assert!(NibuxManager::resolve_working_dir(None).is_err());
        assert!(NibuxManager::resolve_working_dir(Some("   ")).is_err());
        assert!(
            NibuxManager::resolve_working_dir(Some("/nonexistent-neurobrix-project-dir")).is_err()
        );
        let temp = std::env::temp_dir();
        assert_eq!(
            NibuxManager::resolve_working_dir(temp.to_str()).expect("temp dir exists"),
            temp
        );
    }

    #[cfg(unix)]
    #[test]
    fn stop_all_marks_shutdown_and_kills_tracked_children() {
        let manager = NibuxManager::new();
        let child = Command::new("sh")
            .args(["-c", "sleep 60"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep");
        let pid = child.id();
        {
            let mut guard = manager.state.lock().expect("nibux lock");
            guard.running.insert("t-shutdown".into(), child);
        }
        manager.stop_all();
        {
            let guard = manager.state.lock().expect("nibux lock");
            assert!(guard.shutting_down);
            assert!(guard.running.is_empty());
        }
        let alive = Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(!alive, "nibux child (PID {pid}) outlived stop_all");
    }

    fn slow_request(accept_slow: bool) -> NibuxRunRequest {
        NibuxRunRequest {
            task_id: "t-slow".into(),
            prompt: "Inspect repo".into(),
            base_url: "http://127.0.0.1:8765/v1".into(),
            model: "Qwen/Qwen2.5-Coder-7B".into(),
            working_dir: None,
            sandbox: None,
            approve: None,
            accept_slow,
            resume: None,
        }
    }

    #[test]
    fn the_consent_line_is_read_and_other_lines_are_not() {
        assert_eq!(
            needs_consent_reason(r#"{"outcome":"needs_consent","why":"plan is slow"}"#).as_deref(),
            Some("plan is slow")
        );
        assert_eq!(
            needs_consent_reason(r#"{"outcome":"needs_consent","why":{"tok_s":0.4}}"#).as_deref(),
            Some(r#"{"tok_s":0.4}"#)
        );
        assert_eq!(needs_consent_reason(r#"{"outcome":"done"}"#), None);
        assert_eq!(needs_consent_reason("plain text"), None);
    }

    #[test]
    fn exit_75_alone_asks_for_consent() {
        match consent_event("t1", Some(NIBUX_NEEDS_CONSENT), Some("slow".into())) {
            Some(NibuxStreamEvent::NeedsConsent { task_id, reason }) => {
                assert_eq!(task_id, "t1");
                assert_eq!(reason, "slow");
            }
            other => panic!("expected NeedsConsent, got {other:?}"),
        }
        assert!(matches!(
            consent_event("t1", Some(75), None),
            Some(NibuxStreamEvent::NeedsConsent { .. })
        ));
        for empty in [None, Some(String::new()), Some("   ".to_owned())] {
            match consent_event("t1", Some(NIBUX_NEEDS_CONSENT), empty) {
                Some(NibuxStreamEvent::NeedsConsent { reason, .. }) => {
                    assert!(reason.contains("slow"), "a reason is always said: {reason}");
                }
                other => panic!("expected NeedsConsent, got {other:?}"),
            }
        }
        assert_eq!(
            needs_consent_reason(r#"{"outcome":"needs_consent","why":null}"#).as_deref(),
            Some("")
        );
        assert_eq!(
            needs_consent_reason(r#"{"outcome":"needs_consent"}"#).as_deref(),
            Some("")
        );
        assert!(consent_event("t1", Some(0), Some("slow".into())).is_none());
        assert!(consent_event("t1", Some(1), None).is_none());
        assert!(consent_event("t1", None, None).is_none());
    }

    #[test]
    fn resume_names_the_journal_before_the_separator() {
        let access = EngineAccess::default();
        let fresh = NibuxManager::build_args(&slow_request(false), &access, false).unwrap();
        assert!(!fresh.iter().any(|a| a == "--resume"));
        for blank in ["", "   "] {
            let mut req = slow_request(false);
            req.resume = Some(blank.into());
            let args = NibuxManager::build_args(&req, &access, false).unwrap();
            assert!(!args.iter().any(|a| a == "--resume"), "{args:?}");
        }
        let mut req = slow_request(false);
        req.resume = Some("  /p/.nibux/sessions/s1.jsonl ".into());
        let args = NibuxManager::build_args(&req, &access, false).unwrap();
        let at = args.iter().position(|a| a == "--resume").expect("--resume");
        assert_eq!(args[at + 1], "/p/.nibux/sessions/s1.jsonl");
        let sep = args.iter().position(|a| a == "--").unwrap();
        assert!(at < sep, "--resume must come before --: {args:?}");
        assert_eq!(args.last().unwrap(), "Inspect repo");
        req.resume = Some("-s1.jsonl".into());
        let err = NibuxManager::build_args(&req, &access, false).unwrap_err();
        assert!(err.contains("./-s1.jsonl"), "{err}");
    }

    #[test]
    fn resume_comes_from_the_front_end_in_camel_case_and_may_be_absent() {
        let with: NibuxRunRequest = serde_json::from_value(serde_json::json!({
            "taskId": "t", "prompt": "p", "baseUrl": "u", "model": "m",
            "workingDir": null, "sandbox": null, "approve": null,
            "resume": "s1.jsonl"
        }))
        .unwrap();
        assert_eq!(with.resume.as_deref(), Some("s1.jsonl"));
        let without: NibuxRunRequest = serde_json::from_value(serde_json::json!({
            "taskId": "t", "prompt": "p", "baseUrl": "u", "model": "m",
            "workingDir": null, "sandbox": null, "approve": null
        }))
        .unwrap();
        assert!(without.resume.is_none());
    }

    #[test]
    fn accept_slow_comes_from_the_request_or_the_settings_before_the_separator() {
        let access = EngineAccess::default();
        let none = NibuxManager::build_args(&slow_request(false), &access, false).unwrap();
        assert!(!none.iter().any(|a| a == "--accept-slow"));
        for (req_flag, settings_flag) in [(true, false), (false, true), (true, true)] {
            let args =
                NibuxManager::build_args(&slow_request(req_flag), &access, settings_flag).unwrap();
            let slow = args
                .iter()
                .position(|a| a == "--accept-slow")
                .expect("flag present");
            let sep = args
                .iter()
                .position(|a| a == "--")
                .expect("separator present");
            assert!(slow < sep, "--accept-slow must come before --: {args:?}");
            assert_eq!(args.iter().filter(|a| *a == "--accept-slow").count(), 1);
        }
    }
}

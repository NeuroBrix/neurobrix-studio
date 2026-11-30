//! Background runner for `nibux` (NBX Code) invoked from Studio's `Code` tab.
//!
//! Studio never reimplements coding-agent logic. It launches the standalone `nibux`
//! binary in headless mode (`nibux exec "<task>" --base-url ... --model ...`) and
//! streams its stdout/stderr lines (NDJSON events or raw terminal output) to the UI.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use tauri::ipc::Channel;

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
    },
    Stderr {
        task_id: String,
        line: String,
    },
    Exited {
        task_id: String,
        exit_code: Option<i32>,
    },
}

#[derive(Default)]
pub struct NibuxManager {
    running: Mutex<HashMap<String, Child>>,
}

impl NibuxManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn availability() -> NibuxAvailability {
        match which::which("nibux") {
            Ok(path) => NibuxAvailability {
                available: true,
                executable_path: Some(path.to_string_lossy().into_owned()),
            },
            Err(_) => NibuxAvailability {
                available: false,
                executable_path: None,
            },
        }
    }

    pub fn build_args(req: &NibuxRunRequest) -> Result<Vec<String>, String> {
        if req.prompt.trim().is_empty() {
            return Err("Task prompt must not be empty.".into());
        }
        if req.model.trim().is_empty() {
            return Err("Model identifier must not be empty.".into());
        }
        let mut args = vec![
            "exec".to_owned(),
            req.prompt.clone(),
            "--base-url".to_owned(),
            req.base_url.clone(),
            "--model".to_owned(),
            req.model.clone(),
        ];
        if let Some(sandbox) = req.sandbox.as_deref().filter(|s| !s.trim().is_empty()) {
            args.push("--sandbox".to_owned());
            args.push(sandbox.trim().to_owned());
        }
        if let Some(approve) = req.approve.as_deref().filter(|s| !s.trim().is_empty()) {
            args.push("--approve".to_owned());
            args.push(approve.trim().to_owned());
        }
        Ok(args)
    }

    pub fn run_task(
        &self,
        req: NibuxRunRequest,
        on_event: Channel<NibuxStreamEvent>,
    ) -> Result<(), String> {
        let args = Self::build_args(&req)?;
        let executable = which::which("nibux").map_err(|_| {
            "The nibux binary was not found in PATH. Install NBX Code (nibux) to run background coding agents.".to_owned()
        })?;

        let mut cmd = Command::new(&executable);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if let Some(dir) = req.working_dir.as_deref().filter(|d| !d.trim().is_empty()) {
            let path = PathBuf::from(dir);
            if path.is_dir() {
                cmd.current_dir(path);
            }
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start nibux: {e}"))?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let task_id = req.task_id.clone();

        {
            let mut guard = self.running.lock().expect("nibux manager lock");
            guard.insert(task_id.clone(), child);
        }

        let _ = on_event.send(NibuxStreamEvent::Started {
            task_id: task_id.clone(),
        });

        let out_event = on_event.clone();
        let out_id = task_id.clone();
        let stdout_handle = std::thread::spawn(move || {
            if let Some(pipe) = stdout {
                let reader = BufReader::new(pipe);
                for line in reader.lines().map_while(Result::ok) {
                    let _ = out_event.send(NibuxStreamEvent::Stdout {
                        task_id: out_id.clone(),
                        line,
                    });
                }
            }
        });

        let err_event = on_event.clone();
        let err_id = task_id.clone();
        let stderr_handle = std::thread::spawn(move || {
            if let Some(pipe) = stderr {
                let reader = BufReader::new(pipe);
                for line in reader.lines().map_while(Result::ok) {
                    let _ = err_event.send(NibuxStreamEvent::Stderr {
                        task_id: err_id.clone(),
                        line,
                    });
                }
            }
        });

        let _ = stdout_handle.join();
        let _ = stderr_handle.join();

        let exit_code = {
            let mut guard = self.running.lock().expect("nibux manager lock");
            if let Some(mut child) = guard.remove(&task_id) {
                child.wait().ok().and_then(|s| s.code())
            } else {
                None
            }
        };

        let _ = on_event.send(NibuxStreamEvent::Exited { task_id, exit_code });
        Ok(())
    }

    pub fn stop_task(&self, task_id: &str) -> bool {
        let mut guard = self.running.lock().expect("nibux manager lock");
        if let Some(mut child) = guard.remove(task_id) {
            let _ = child.kill();
            let _ = child.wait();
            true
        } else {
            false
        }
    }

    pub fn stop_all(&self) {
        let mut guard = self.running.lock().expect("nibux manager lock");
        for (_, mut child) in guard.drain() {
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
    use super::*;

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
        };
        let args = NibuxManager::build_args(&req).expect("valid args");
        assert_eq!(
            args,
            vec![
                "exec",
                "Add unit tests",
                "--base-url",
                "http://127.0.0.1:8765/v1",
                "--model",
                "Qwen/Qwen2.5-Coder-7B",
                "--sandbox",
                "project",
                "--approve",
                "default",
            ]
        );
    }
}

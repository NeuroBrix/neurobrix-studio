//! The owned daemon's lifecycle: how Studio starts it, knows it is ready,
//! stops it cleanly, and survives it dying.
//!
//! Start goes ONLY through the public CLI with an argument array - never
//! a shell string. `serve --model <id> --foreground` makes the spawned
//! child the daemon itself: no fork, no detach; the handle Studio holds
//! IS the daemon's PID. Readiness is a validated `status` handshake
//! within a bounded window - never process spawn, never PID-file
//! presence (the engine writes the PID before the model loads and binds
//! the socket after; server.py `_start_serving`). A stop is confirmed by
//! process exit AND instance-file cleanup; anything less is reported as
//! not stopped, never assumed.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Child;

use super::client::{self, DaemonCallError};
use super::endpoint::{EndpointRecord, ResolveError};
use super::process::hidden_tokio_command;
use super::transport::{TransportError, TransportTimeouts};

/// The pause between reaps and file checks in the bounded stop loop.
const POLL_PAUSE: Duration = Duration::from_millis(100);

/// How much of a child's output pipe Studio keeps: the last few
/// kilobytes for diagnostics, never an unbounded dump.
const TAIL_LIMIT: usize = 8 * 1024;
const DRAIN_CHUNK: usize = 1024;

/// A bounded tail of a child's output pipe: drained off-thread so a
/// chatty daemon can never block on a full pipe. Incomplete UTF-8
/// sequences cross read boundaries - their bytes are held until a later
/// chunk completes them, so a multibyte character never becomes
/// replacement characters in the diagnostics.
fn spawn_drain(mut pipe: impl AsyncRead + Unpin + Send + 'static) -> Arc<Mutex<String>> {
    let shared = Arc::new(Mutex::new(String::new()));
    let buffer = Arc::clone(&shared);
    tokio::spawn(async move {
        let mut pending: Vec<u8> = Vec::new();
        let mut chunk = [0u8; DRAIN_CHUNK];
        loop {
            match pipe.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    pending.extend_from_slice(&chunk[..read]);
                    // Decode everything decodable now. An INCOMPLETE
                    // sequence at the end waits for the next read; a
                    // complete but undecodable one is kept lossily - held
                    // instead, a single stray byte would stall the tail
                    // for the rest of the daemon's life.
                    loop {
                        match std::str::from_utf8(&pending) {
                            Ok(text) => {
                                push_bounded(&buffer, text);
                                pending.clear();
                                break;
                            }
                            Err(error) => {
                                let valid = error.valid_up_to();
                                let bad = error.error_len();
                                if valid > 0 {
                                    let text = String::from_utf8(pending.drain(..valid).collect())
                                        .expect("the valid prefix is UTF-8");
                                    push_bounded(&buffer, &text);
                                }
                                match bad {
                                    Some(bytes) => {
                                        pending.drain(..bytes);
                                        push_bounded(&buffer, "\u{FFFD}");
                                    }
                                    None => break, // an incomplete sequence: wait
                                }
                            }
                        }
                    }
                }
            }
        }
        // The stream ended: an incomplete fragment is kept lossily rather
        // than discarded - the last thing the engine said matters most.
        if !pending.is_empty() {
            push_bounded(&buffer, &String::from_utf8_lossy(&pending));
        }
    });
    shared
}

/// Append to the bounded tail, keeping its last `TAIL_LIMIT` bytes cut at a
/// char boundary so multibyte output is never mangled mid-character.
fn push_bounded(tail: &Arc<Mutex<String>>, text: &str) {
    let mut tail = tail.lock().expect("tail lock");
    tail.push_str(text);
    if tail.len() > TAIL_LIMIT {
        let mut cut = tail.len() - TAIL_LIMIT;
        while cut < tail.len() && !tail.is_char_boundary(cut) {
            cut += 1;
        }
        tail.drain(..cut);
    }
}

/// What a reaped child looked like. `None` exit code = terminated by a
/// signal; reported, never guessed.
#[derive(Debug, Clone, PartialEq)]
pub struct ExitSummary {
    pub code: Option<i32>,
    pub stdout_excerpt: String,
    pub stderr_excerpt: String,
}

/// A daemon Studio started and still owns in this session. Sync on
/// purpose: the flows poll with async sleeps, so no method ever blocks
/// and the trait stays object-safe for the fakes.
pub trait OwnedChild: Send {
    /// Non-blocking reap; `None` while the child is alive.
    fn try_wait(&mut self) -> Option<ExitSummary>;
    /// The bounded output tails so far, `(stdout, stderr)`, without reaping.
    fn excerpts(&self) -> (String, String);
    /// Forcefully terminate the owned child process (SIGKILL / TerminateProcess).
    /// Idempotent if the child has already exited.
    fn start_kill(&mut self) -> Result<(), String>;
}

/// Synchronously terminate and reap an owned child during application exit.
pub fn kill_and_reap_sync(child: &mut dyn OwnedChild) {
    if child.try_wait().is_some() {
        return;
    }
    let _ = child.start_kill();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if child.try_wait().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// The real child behind `OwnedChild`: a tokio process with both pipes
/// drained into bounded tails.
struct TokioOwnedChild {
    child: Child,
    stdout_tail: Arc<Mutex<String>>,
    stderr_tail: Arc<Mutex<String>>,
}

impl OwnedChild for TokioOwnedChild {
    fn try_wait(&mut self) -> Option<ExitSummary> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(ExitSummary {
                code: status.code(),
                stdout_excerpt: self.stdout_tail.lock().expect("stdout tail").clone(),
                stderr_excerpt: self.stderr_tail.lock().expect("stderr tail").clone(),
            }),
            Ok(None) => None,
            // An error asking the OS is treated as still alive: the
            // bounded deadlines, not a guess, end the loops.
            Err(_) => None,
        }
    }

    fn excerpts(&self) -> (String, String) {
        (
            self.stdout_tail.lock().expect("stdout tail").clone(),
            self.stderr_tail.lock().expect("stderr tail").clone(),
        )
    }

    fn start_kill(&mut self) -> Result<(), String> {
        if self.try_wait().is_some() {
            return Ok(());
        }
        self.child.start_kill().map_err(|err| err.to_string())
    }
}

/// Start only through the public CLI, argument array only - there is no
/// shell anywhere, so no interpolation is possible by construction.
pub trait DaemonSpawner: Send + Sync {
    fn spawn(
        &self,
        executable: &Path,
        args: &[String],
        env: &[(String, String)],
    ) -> Result<Box<dyn OwnedChild>, String>;
}

pub struct SystemDaemonSpawner;

impl DaemonSpawner for SystemDaemonSpawner {
    fn spawn(
        &self,
        executable: &Path,
        args: &[String],
        env: &[(String, String)],
    ) -> Result<Box<dyn OwnedChild>, String> {
        let mut child = hidden_tokio_command(executable)
            .args(args)
            // The parent environment is inherited, never cleared - the
            // engine resolves PATH and home the way an interactive call
            // would; explicit pairs name the instance (NBX_SOCKET_PATH).
            .envs(env.iter().cloned())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| error.to_string())?;
        let stdout_tail = spawn_drain(child.stdout.take().expect("stdout piped"));
        let stderr_tail = spawn_drain(child.stderr.take().expect("stderr piped"));
        Ok(Box::new(TokioOwnedChild {
            child,
            stdout_tail,
            stderr_tail,
        }))
    }
}

/// The exact invocation Studio issues. The model id is an explicit input -
/// Studio never lists, picks, or validates models (Stage 4); the engine
/// is the authority. The idle timeout is passed explicitly so the value is
/// recorded in this invocation and read back from it - never hardcoded.
#[derive(Debug, Clone, PartialEq)]
pub struct ServeInvocation {
    pub model_id: String,
    pub idle_timeout_secs: u64,
}

/// `neurobrix serve --model <id> --foreground [--timeout N]`: the argument
/// array, in the engine's documented order.
pub fn serve_argument_array(invocation: &ServeInvocation) -> Vec<String> {
    vec![
        "serve".to_owned(),
        "--model".to_owned(),
        invocation.model_id.clone(),
        "--foreground".to_owned(),
        "--timeout".to_owned(),
        invocation.idle_timeout_secs.to_string(),
    ]
}

/// The engine's already-running refusal: cmd_serve prints
/// "[Serve] Daemon already running (PID …)" and exits 1 - the race where
/// a daemon started between Studio's pre-check and its spawn. Recognized
/// for what it is, never treated as a crash.
pub fn refused_because_already_running(exit: &ExitSummary) -> bool {
    exit.code == Some(1)
        && exit
            .stdout_excerpt
            .contains("[Serve] Daemon already running")
}

// ---------------------------------------------------------------------------
// Readiness: a validated status, never a spawn or a PID file

/// Bounded readiness. The deadline covers the model load - the engine's
/// own background start waits up to 300 s for its ready signal, so
/// Studio's budget matches that scale; the pause spaces the status
/// attempts while the daemon loads.
#[derive(Debug, Clone, Copy)]
pub struct ReadinessConfig {
    pub deadline: Duration,
    pub pause_between_attempts: Duration,
}

#[derive(Debug, PartialEq)]
pub enum ReadinessOutcome {
    /// The daemon answered a validated handshake; ready, and owned.
    Ready(client::StatusRecord),
    /// The child died before ever answering: a load failure, or the
    /// instance's already-running refusal (cmd_serve exits 1).
    ChildExited(ExitSummary),
    /// The deadline passed with the child alive and silent; the output so
    /// far carries what the engine was doing.
    TimedOut {
        stdout_excerpt: String,
        stderr_excerpt: String,
    },
    /// The daemon answered something Studio must refuse - surfaced
    /// immediately, never retried into success.
    Refused(String),
}

/// Readiness = a validated `status` within the window. The endpoint is
/// resolved fresh on every attempt: on a named Windows instance the port
/// file only appears when the daemon binds, so an address resolved once
/// before the loop would never see it.
pub async fn await_readiness(
    endpoint: &EndpointRecord,
    child: &mut dyn OwnedChild,
    timeouts: &TransportTimeouts,
    config: &ReadinessConfig,
) -> ReadinessOutcome {
    let deadline = Instant::now() + config.deadline;
    loop {
        // The child's early death carries the engine's own diagnostics.
        if let Some(exit) = child.try_wait() {
            return ReadinessOutcome::ChildExited(exit);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let (stdout_excerpt, stderr_excerpt) = child.excerpts();
            return ReadinessOutcome::TimedOut {
                stdout_excerpt,
                stderr_excerpt,
            };
        }
        let probe_timeouts = TransportTimeouts {
            connect: timeouts.connect.min(remaining),
            read: timeouts.read.min(remaining),
            write: timeouts.write.min(remaining),
        };
        match endpoint.resolve() {
            Ok(address) => match client::connect_and_read_status(&address, &probe_timeouts).await {
                Ok(record) => {
                    // The child may have died between the last reap and
                    // this answer - most often because it refused to start
                    // beside a daemon that took the instance mid-flight
                    // (the engine's already-running guard): its exit is the
                    // truth, not a readiness this answerer owns.
                    if let Some(exit) = child.try_wait() {
                        return ReadinessOutcome::ChildExited(exit);
                    }
                    // Never promote to Ready if the probe finished after the
                    // readiness deadline.
                    if Instant::now() >= deadline {
                        let (stdout_excerpt, stderr_excerpt) = child.excerpts();
                        return ReadinessOutcome::TimedOut {
                            stdout_excerpt,
                            stderr_excerpt,
                        };
                    }
                    return ReadinessOutcome::Ready(record);
                }
                // Nothing listening yet, or no answer in time, is the daemon
                // still loading or a computer under load: it is asked again
                // until the readiness deadline, and never taken for a refusal.
                Err(DaemonCallError::Transport(
                    TransportError::NotListening | TransportError::Timeout { .. },
                )) => {}
                Err(other) => {
                    // The daemon answered something Studio must refuse, or
                    // the transport failed in a way polling cannot fix; a
                    // death right after says more than the deadline ever
                    // will.
                    if let Some(exit) = child.try_wait() {
                        return ReadinessOutcome::ChildExited(exit);
                    }
                    return ReadinessOutcome::Refused(other.to_string());
                }
            },
            // A named Windows instance names no port until it binds; engine
            // 0.6.2 writes the port file in place, so an empty file during
            // startup is also retried within the readiness budget.
            Err(ResolveError::NoDaemon | ResolveError::EmptyPortFile(_)) => {}
            Err(error) => return ReadinessOutcome::Refused(error.to_string()),
        }
        // The next turn reaps the child, then checks the deadline.
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::time::sleep(config.pause_between_attempts.min(remaining)).await;
    }
}

// ---------------------------------------------------------------------------
// Death: expected and unexpected are different states

/// What the owned daemon's death looked like. Exit code 0 is the serve
/// loop breaking cleanly - the idle timeout (server.py prints
/// `[Daemon] Idle timeout (Ns) - shutting down`) or an external stop;
/// never zero, or a signal, is unexpected.
#[derive(Debug, Clone, PartialEq)]
pub struct DeathRecord {
    pub expected: bool,
    /// Some when this was the idle timeout of the serve invocation
    /// Studio issued - read from that invocation, never hardcoded.
    pub idle_timeout_secs: Option<u64>,
    pub exit: ExitSummary,
}

pub fn classify_death(exit: ExitSummary, invocation_idle_timeout_secs: Option<u64>) -> DeathRecord {
    let is_idle_shutdown = exit.code == Some(0)
        && exit
            .stdout_excerpt
            .lines()
            .any(|line| line.contains("Idle timeout (") && line.contains("shutting down"));
    let idle_timeout_secs = if is_idle_shutdown {
        invocation_idle_timeout_secs
    } else {
        None
    };
    DeathRecord {
        expected: exit.code == Some(0),
        idle_timeout_secs,
        exit,
    }
}

// ---------------------------------------------------------------------------
// Stop: confirmed by exit and cleanup, never by the response alone

#[derive(Debug, Clone, Copy)]
pub struct StopConfig {
    /// How long the child has to exit after the shutdown request.
    pub exit_deadline: Duration,
    /// How long the instance's files have to disappear after exit.
    pub cleanup_grace: Duration,
}

#[derive(Debug, PartialEq)]
pub enum StopOutcome {
    /// The child exited and the instance's files are gone - the only
    /// confirmed stop.
    Confirmed,
    /// The child exited but files from the dead daemon remain; the caller
    /// reports them as stale.
    ConfirmedWithStaleFiles,
    /// Not stopped: the shutdown request never landed, or the child
    /// outlived its exit deadline. The daemon is still running.
    Failed { reason: String },
}

/// Forcefully kill and reap an owned child when graceful shutdown cannot
/// reach it or timed out, then confirm instance-file cleanup.
pub async fn force_stop_owned(
    child: &mut dyn OwnedChild,
    instance_files: &[PathBuf],
    config: &StopConfig,
    graceful_reason: &str,
) -> StopOutcome {
    if child.try_wait().is_some() {
        return confirm_files(instance_files, config.cleanup_grace).await;
    }
    if let Err(kill_error) = child.start_kill() {
        if child.try_wait().is_some() {
            return confirm_files(instance_files, config.cleanup_grace).await;
        }
        return StopOutcome::Failed {
            reason: format!("{graceful_reason}; forced termination also failed: {kill_error}"),
        };
    }
    let kill_deadline = Instant::now() + config.exit_deadline.max(Duration::from_millis(200));
    loop {
        if child.try_wait().is_some() {
            return confirm_files(instance_files, config.cleanup_grace).await;
        }
        if Instant::now() >= kill_deadline {
            return StopOutcome::Failed {
                reason: format!(
                    "{graceful_reason}; the owned child did not exit after forced termination"
                ),
            };
        }
        tokio::time::sleep(POLL_PAUSE).await;
    }
}

/// Stop an owned daemon: prefer a graceful `shutdown` RPC on Studio's own
/// connection, then confirm exit and instance-file cleanup. If the owned
/// child cannot be reached, refuses the handshake, or outlives its graceful
/// exit deadline, forcefully terminate and reap it so no owned child is
/// ever stranded.
pub async fn stop_owned(
    endpoint: &EndpointRecord,
    child: &mut dyn OwnedChild,
    instance_files: &[PathBuf],
    timeouts: &TransportTimeouts,
    config: &StopConfig,
) -> StopOutcome {
    // It may have stopped on its own just before this call - an expected
    // death with its own reason, not a failure.
    if child.try_wait().is_some() {
        return confirm_files(instance_files, config.cleanup_grace).await;
    }
    // The stop dials what the record says right now, not an address
    // resolved before the daemon could have moved.
    let address = match endpoint.resolve() {
        Ok(address) => address,
        Err(error) => {
            let reason = format!("the instance's endpoint could not be resolved: {error}");
            return force_stop_owned(child, instance_files, config, &reason).await;
        }
    };
    // Re-reap immediately before validating: if the child has already
    // exited, the shutdown has no addressee - a daemon that took the
    // instance in the gap would be someone else's, and confirming the
    // files is the whole truth.
    if child.try_wait().is_some() {
        return confirm_files(instance_files, config.cleanup_grace).await;
    }
    // Validate the peer's status contract BEFORE sending shutdown so a
    // peer whose handshake Studio refused never receives `shutdown`.
    if let Err(error) = client::connect_and_read_status(&address, timeouts).await {
        let reason = format!("the shutdown request failed (status check refused): {error}");
        return force_stop_owned(child, instance_files, config, &reason).await;
    }
    if child.try_wait().is_some() {
        return confirm_files(instance_files, config.cleanup_grace).await;
    }
    let rpc_error = match client::request_shutdown(&address, timeouts).await {
        Ok(()) => None,
        Err(
            error @ DaemonCallError::Transport(
                TransportError::NotListening | TransportError::Connect(_),
            ),
        ) => {
            let reason = format!("the shutdown request failed: {error}");
            return force_stop_owned(child, instance_files, config, &reason).await;
        }
        Err(error) => {
            // The request may have reached the daemon and initiated shutdown
            // before the reply failed; observe the owned child for the
            // bounded exit window without resending shutdown.
            Some(error)
        }
    };
    let exit_deadline = Instant::now() + config.exit_deadline;
    loop {
        if child.try_wait().is_some() {
            return confirm_files(instance_files, config.cleanup_grace).await;
        }
        if Instant::now() >= exit_deadline {
            let reason = match rpc_error {
                Some(error) => format!(
                    "the shutdown request failed ({error}) and the daemon did not stop within {} seconds",
                    config.exit_deadline.as_secs()
                ),
                None => format!(
                    "the daemon did not stop within {} seconds",
                    config.exit_deadline.as_secs()
                ),
            };
            return force_stop_owned(child, instance_files, config, &reason).await;
        }
        tokio::time::sleep(POLL_PAUSE).await;
    }
}

/// The daemon removes its instance files on the way out (server.py
/// `_cleanup`); cleanup is confirmed, not assumed. The engine cleans the
/// socket, the pid, and a named Windows instance's port file - the log
/// persists by its own design.
async fn confirm_files(files: &[PathBuf], grace: Duration) -> StopOutcome {
    let deadline = Instant::now() + grace;
    loop {
        if files.iter().all(|file| {
            matches!(
                std::fs::symlink_metadata(file),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            )
        }) {
            return StopOutcome::Confirmed;
        }
        if Instant::now() >= deadline {
            return StopOutcome::ConfirmedWithStaleFiles;
        }
        tokio::time::sleep(POLL_PAUSE).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::testing::{
        dead_endpoint, envelope_with, fake_daemon, status_body, test_timeouts,
    };
    use serde_json::json;

    fn invocation() -> ServeInvocation {
        ServeInvocation {
            model_id: "TinyLlama-1.1B-Chat-v1.0".to_owned(),
            idle_timeout_secs: 1800,
        }
    }

    /// A test child: dies when scripted, alive until then, with the
    /// output tails the tests gave it.
    struct FakeChild {
        exit: Option<ExitSummary>,
        /// How many reaps report "still alive" before the exit appears -
        /// the stop path must poll.
        exit_after_polls: u32,
        stdout: String,
        stderr: String,
        kill_terminates: bool,
        killed: bool,
    }

    impl OwnedChild for FakeChild {
        fn try_wait(&mut self) -> Option<ExitSummary> {
            if self.exit_after_polls > 0 {
                self.exit_after_polls -= 1;
                return None;
            }
            self.exit.clone()
        }
        fn excerpts(&self) -> (String, String) {
            (self.stdout.clone(), self.stderr.clone())
        }
        fn start_kill(&mut self) -> Result<(), String> {
            self.killed = true;
            if self.kill_terminates {
                self.exit_after_polls = 0;
                self.exit = Some(ExitSummary {
                    code: None,
                    stdout_excerpt: self.stdout.clone(),
                    stderr_excerpt: self.stderr.clone(),
                });
                Ok(())
            } else {
                Err("simulated unkillable child".to_owned())
            }
        }
    }

    fn alive_child() -> FakeChild {
        FakeChild {
            exit: None,
            exit_after_polls: 0,
            stdout: String::new(),
            stderr: String::new(),
            kill_terminates: true,
            killed: false,
        }
    }

    fn unkillable_child() -> FakeChild {
        FakeChild {
            exit: None,
            exit_after_polls: 0,
            stdout: String::new(),
            stderr: String::new(),
            kill_terminates: false,
            killed: false,
        }
    }

    fn fast_readiness() -> ReadinessConfig {
        ReadinessConfig {
            // Never awaited by a test that passes: it only bounds a wedged one.
            deadline: Duration::from_secs(30),
            pause_between_attempts: Duration::from_millis(20),
        }
    }

    fn fast_stop() -> StopConfig {
        StopConfig {
            exit_deadline: Duration::from_secs(2),
            cleanup_grace: Duration::from_millis(300),
        }
    }

    fn shutdown_answer() -> serde_json::Value {
        json!({"protocol": 1, "engine": "0.8.1", "result": {"status": "ok"}})
    }

    /// A multi-connection fake daemon that answers each connection with the
    /// next scripted response (`None` closes without replying), recording
    /// every request it received.
    async fn scripted_daemon(
        answers: Vec<Option<serde_json::Value>>,
    ) -> (EndpointRecord, Arc<Mutex<Vec<serde_json::Value>>>) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind a loopback listener");
        let bound = listener.local_addr().expect("bound address");
        let received = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&received);
        tokio::spawn(async move {
            for answer in answers {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let Ok(request) =
                    crate::engine::transport::read_frame(&mut socket, Duration::from_secs(5)).await
                else {
                    return;
                };
                recorded.lock().expect("record lock").push(request);
                if let Some(reply) = answer {
                    let _ = crate::engine::transport::write_frame(
                        &mut socket,
                        &reply,
                        Duration::from_secs(5),
                    )
                    .await;
                }
            }
        });
        (
            EndpointRecord::Tcp {
                address: bound.ip(),
                port: Some(bound.port()),
                port_file: None,
            },
            received,
        )
    }

    #[test]
    fn the_serve_invocation_is_an_exact_argument_array() {
        assert_eq!(
            serve_argument_array(&invocation()),
            vec![
                "serve".to_owned(),
                "--model".to_owned(),
                "TinyLlama-1.1B-Chat-v1.0".to_owned(),
                "--foreground".to_owned(),
                "--timeout".to_owned(),
                "1800".to_owned(),
            ]
        );
        for argument in serve_argument_array(&invocation()) {
            assert!(
                !argument
                    .chars()
                    .any(|c| c.is_whitespace() || "|;&$><`".contains(c)),
                "the argument '{argument}' must stay a shell-free token"
            );
        }
    }

    #[test]
    fn the_already_running_refusal_is_recognized_not_treated_as_a_crash() {
        let refusal = ExitSummary {
            code: Some(1),
            stdout_excerpt: "[Serve] Daemon already running (PID 4711)".to_owned(),
            stderr_excerpt: String::new(),
        };
        assert!(refused_because_already_running(&refusal));
        let crash = ExitSummary {
            code: Some(1),
            stdout_excerpt: "Traceback (most recent call last):".to_owned(),
            stderr_excerpt: String::new(),
        };
        assert!(!refused_because_already_running(&crash));
    }

    #[tokio::test]
    async fn readiness_succeeds_when_a_daemon_answers_the_handshake() {
        let (endpoint, _) = fake_daemon(envelope_with(status_body())).await;
        let mut child = alive_child();
        let outcome =
            await_readiness(&endpoint, &mut child, &test_timeouts(), &fast_readiness()).await;
        assert!(matches!(outcome, ReadinessOutcome::Ready(_)));
    }

    #[tokio::test]
    async fn readiness_reports_the_childs_death_with_the_engines_diagnostics() {
        let mut child = FakeChild {
            exit: Some(ExitSummary {
                code: Some(1),
                stdout_excerpt: "[Serve] Loading model...".to_owned(),
                stderr_excerpt: "RuntimeError: CUDA out of memory".to_owned(),
            }),
            exit_after_polls: 0,
            stdout: String::new(),
            stderr: String::new(),
            kill_terminates: true,
            killed: false,
        };
        let endpoint = dead_endpoint().await;
        match await_readiness(&endpoint, &mut child, &test_timeouts(), &fast_readiness()).await {
            ReadinessOutcome::ChildExited(exit) => {
                assert_eq!(exit.code, Some(1));
                assert!(exit.stderr_excerpt.contains("CUDA out of memory"));
            }
            other => panic!("expected the child's death, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn readiness_times_out_with_the_childs_output_so_far() {
        let mut child = FakeChild {
            exit: None,
            exit_after_polls: 0,
            stdout: "[Serve] Loading model in background...".to_owned(),
            stderr: "downloading weights: 47%".to_owned(),
            kill_terminates: true,
            killed: false,
        };
        let endpoint = dead_endpoint().await;
        let config = ReadinessConfig {
            deadline: Duration::from_millis(150),
            pause_between_attempts: Duration::from_millis(20),
        };
        match await_readiness(&endpoint, &mut child, &test_timeouts(), &config).await {
            ReadinessOutcome::TimedOut {
                stdout_excerpt,
                stderr_excerpt,
            } => {
                assert!(stdout_excerpt.contains("Loading model"));
                assert!(stderr_excerpt.contains("downloading"));
            }
            other => panic!("expected a readiness timeout, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn readiness_asks_again_when_a_daemon_did_not_answer_in_time() {
        // The first connection is never answered, as on a computer under
        // load; the second one is.
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind");
        let bound = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _unanswered = listener.accept().await;
            while let Ok((mut socket, _)) = listener.accept().await {
                let io = Duration::from_secs(5);
                if crate::engine::transport::read_frame(&mut socket, io)
                    .await
                    .is_ok()
                {
                    let reply = envelope_with(status_body());
                    let _ = crate::engine::transport::write_frame(&mut socket, &reply, io).await;
                }
            }
        });
        let endpoint = EndpointRecord::Tcp {
            address: bound.ip(),
            port: Some(bound.port()),
            port_file: None,
        };
        let timeouts = TransportTimeouts {
            read: Duration::from_millis(200),
            ..test_timeouts()
        };
        let mut child = alive_child();
        match await_readiness(&endpoint, &mut child, &timeouts, &fast_readiness()).await {
            ReadinessOutcome::Ready(_) => {}
            other => panic!("a slow first answer is asked again, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn readiness_refuses_a_daemon_that_breaks_the_contract() {
        let mut body = status_body();
        body["protocol"] = json!(2);
        let (endpoint, _) = fake_daemon(envelope_with(body)).await;
        let mut child = alive_child();
        match await_readiness(&endpoint, &mut child, &test_timeouts(), &fast_readiness()).await {
            ReadinessOutcome::Refused(reason) => {
                assert!(reason.contains("protocol"), "reason: {reason}")
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn readiness_keeps_waiting_while_a_named_instance_names_no_port() {
        // A named Windows instance has no port file until the daemon binds;
        // "nothing to dial yet" is still loading, not a refusal.
        let mut child = alive_child();
        let endpoint = EndpointRecord::Tcp {
            address: "127.0.0.1".parse().expect("loopback"),
            port: None,
            port_file: Some(PathBuf::from("/definitely/not/a/real/daemon.port")),
        };
        let config = ReadinessConfig {
            deadline: Duration::from_millis(120),
            pause_between_attempts: Duration::from_millis(20),
        };
        match await_readiness(&endpoint, &mut child, &test_timeouts(), &config).await {
            ReadinessOutcome::TimedOut { .. } => {}
            other => panic!("expected the window to keep waiting, got {other:?}"),
        }
    }

    #[test]
    fn an_idle_timeout_death_is_expected_and_carries_the_invocations_timeout() {
        let exit = ExitSummary {
            code: Some(0),
            stdout_excerpt: "[Daemon] Idle timeout (1800s) - shutting down".to_owned(),
            stderr_excerpt: String::new(),
        };
        let death = classify_death(exit, Some(1800));
        assert!(death.expected);
        assert_eq!(death.idle_timeout_secs, Some(1800));
    }

    #[test]
    fn an_external_stop_is_expected_without_an_idle_timeout() {
        // The startup banner logs `[Daemon] Idle timeout: 1800s`; an
        // external SIGTERM with that line still in the tail must NOT be
        // classified as an idle-timeout shutdown.
        let exit = ExitSummary {
            code: Some(0),
            stdout_excerpt:
                "[Daemon] Idle timeout: 1800s\n[Daemon] Received SIGTERM - shutting down".to_owned(),
            stderr_excerpt: String::new(),
        };
        let death = classify_death(exit, Some(1800));
        assert!(death.expected);
        assert_eq!(death.idle_timeout_secs, None);
    }

    #[test]
    fn a_crash_or_a_signal_is_an_unexpected_death() {
        for exit in [
            ExitSummary {
                code: Some(1),
                stdout_excerpt: String::new(),
                stderr_excerpt: "Traceback (most recent call last):".to_owned(),
            },
            ExitSummary {
                code: None, // a signal has no exit code
                stdout_excerpt: String::new(),
                stderr_excerpt: String::new(),
            },
        ] {
            let death = classify_death(exit.clone(), Some(1800));
            assert!(!death.expected, "exit: {exit:?}");
            assert_eq!(death.idle_timeout_secs, None);
        }
    }

    #[tokio::test]
    async fn a_stop_confirms_exit_and_instance_cleanup() {
        let (endpoint, received) = scripted_daemon(vec![
            Some(envelope_with(status_body())),
            Some(shutdown_answer()),
        ])
        .await;
        let mut child = FakeChild {
            // The daemon exits shortly after taking the shutdown request -
            // allow 3 pre-shutdown reaps plus 2 polls in the exit loop.
            exit: Some(ExitSummary {
                code: Some(0),
                stdout_excerpt: "[Daemon] Cleaned up".to_owned(),
                stderr_excerpt: String::new(),
            }),
            exit_after_polls: 5,
            stdout: String::new(),
            stderr: String::new(),
            kill_terminates: true,
            killed: false,
        };
        // The instance files are already gone - the daemon cleaned up.
        let files = vec![PathBuf::from("/definitely/not/a/real/daemon.sock")];
        let outcome = stop_owned(
            &endpoint,
            &mut child,
            &files,
            &test_timeouts(),
            &fast_stop(),
        )
        .await;
        assert_eq!(outcome, StopOutcome::Confirmed);
        assert!(!child.killed, "graceful shutdown must not force-kill");
        let methods: Vec<String> = received
            .lock()
            .expect("record lock")
            .iter()
            .filter_map(|req| {
                req.get("method")
                    .and_then(|m| m.as_str())
                    .map(str::to_owned)
            })
            .collect();
        assert_eq!(methods, vec!["status", "shutdown"]);
    }

    #[tokio::test]
    async fn a_wedged_child_that_ignores_shutdown_is_force_killed_and_reaped() {
        let (endpoint, _) = scripted_daemon(vec![
            Some(envelope_with(status_body())),
            Some(shutdown_answer()),
        ])
        .await;
        let mut child = alive_child(); // ignores graceful shutdown, dies on kill
        let config = StopConfig {
            exit_deadline: Duration::from_millis(120),
            cleanup_grace: Duration::from_millis(100),
        };
        let outcome = stop_owned(&endpoint, &mut child, &[], &test_timeouts(), &config).await;
        assert_eq!(outcome, StopOutcome::Confirmed);
        assert!(
            child.killed,
            "wedged child must be force-killed after deadline"
        );
    }

    #[tokio::test]
    async fn an_unkillable_child_reports_explicit_stop_failure() {
        let (endpoint, _) = scripted_daemon(vec![
            Some(envelope_with(status_body())),
            Some(shutdown_answer()),
        ])
        .await;
        let mut child = unkillable_child();
        let config = StopConfig {
            exit_deadline: Duration::from_millis(120),
            cleanup_grace: Duration::from_millis(100),
        };
        match stop_owned(&endpoint, &mut child, &[], &test_timeouts(), &config).await {
            StopOutcome::Failed { reason } => {
                assert!(reason.contains("did not stop"), "reason: {reason}");
                assert!(reason.contains("forced termination"), "reason: {reason}");
            }
            other => panic!("an unkillable child must report Failed, got {other:?}"),
        }
        assert!(child.killed);
    }

    #[tokio::test]
    async fn a_stop_refuses_to_send_shutdown_when_status_validation_fails_and_kills_owned_child() {
        // A peer whose handshake Studio refused must never receive `shutdown`,
        // yet our owned child must still be terminated rather than stranded.
        let mut bad_status = status_body();
        bad_status["protocol"] = json!(2);
        let (endpoint, received) = scripted_daemon(vec![
            Some(envelope_with(bad_status)),
            Some(shutdown_answer()),
        ])
        .await;
        let mut child = alive_child();
        let outcome = stop_owned(&endpoint, &mut child, &[], &test_timeouts(), &fast_stop()).await;
        assert_eq!(outcome, StopOutcome::Confirmed);
        assert!(
            child.killed,
            "owned child must be killed when status handshake is refused"
        );
        let methods: Vec<String> = received
            .lock()
            .expect("record lock")
            .iter()
            .filter_map(|req| {
                req.get("method")
                    .and_then(|m| m.as_str())
                    .map(str::to_owned)
            })
            .collect();
        assert_eq!(methods, vec!["status"]);
    }

    #[tokio::test]
    async fn a_stop_observes_child_exit_when_shutdown_reply_fails_after_delivery() {
        // The peer validates status, receives `shutdown`, and closes the
        // connection without replying while the child finishes exiting.
        let (endpoint, received) =
            scripted_daemon(vec![Some(envelope_with(status_body())), None]).await;
        let mut child = FakeChild {
            exit: Some(ExitSummary {
                code: Some(0),
                stdout_excerpt: "[Daemon] Cleaned up".to_owned(),
                stderr_excerpt: String::new(),
            }),
            exit_after_polls: 5,
            stdout: String::new(),
            stderr: String::new(),
            kill_terminates: true,
            killed: false,
        };
        let outcome = stop_owned(&endpoint, &mut child, &[], &test_timeouts(), &fast_stop()).await;
        assert_eq!(outcome, StopOutcome::Confirmed);
        let methods: Vec<String> = received
            .lock()
            .expect("record lock")
            .iter()
            .filter_map(|req| {
                req.get("method")
                    .and_then(|m| m.as_str())
                    .map(str::to_owned)
            })
            .collect();
        assert_eq!(methods, vec!["status", "shutdown"]);

        // If the child does NOT exit within exit_deadline after a failed
        // post-delivery reply, stop_owned falls back to forced termination.
        let (endpoint_stuck, _) =
            scripted_daemon(vec![Some(envelope_with(status_body())), None]).await;
        let mut stuck = unkillable_child();
        let short_stop = StopConfig {
            exit_deadline: Duration::from_millis(120),
            cleanup_grace: Duration::from_millis(50),
        };
        match stop_owned(
            &endpoint_stuck,
            &mut stuck,
            &[],
            &test_timeouts(),
            &short_stop,
        )
        .await
        {
            StopOutcome::Failed { reason } => {
                assert!(
                    reason.contains("shutdown request failed"),
                    "reason: {reason}"
                );
                assert!(reason.contains("did not stop"), "reason: {reason}");
            }
            other => panic!(
                "expected failure when unkillable child outlives exit_deadline, got {other:?}"
            ),
        }
    }

    #[tokio::test]
    async fn readiness_never_returns_ready_when_a_slow_probe_exceeds_the_deadline() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind");
        let bound = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let _ = crate::engine::transport::read_frame(&mut socket, Duration::from_secs(5)).await;
            tokio::time::sleep(Duration::from_millis(250)).await;
            let _ = crate::engine::transport::write_frame(
                &mut socket,
                &envelope_with(status_body()),
                Duration::from_secs(5),
            )
            .await;
        });
        let endpoint = EndpointRecord::Tcp {
            address: bound.ip(),
            port: Some(bound.port()),
            port_file: None,
        };
        let mut child = alive_child();
        let config = ReadinessConfig {
            deadline: Duration::from_millis(80),
            pause_between_attempts: Duration::from_millis(20),
        };
        match await_readiness(&endpoint, &mut child, &test_timeouts(), &config).await {
            ReadinessOutcome::TimedOut { .. } => {}
            other => panic!("expected readiness timeout for slow probe, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn readiness_retries_an_empty_port_file_until_the_port_appears() {
        let (daemon_ep, _) = fake_daemon(envelope_with(status_body())).await;
        let EndpointRecord::Tcp {
            port: Some(bound_port),
            ..
        } = daemon_ep
        else {
            panic!("expected bound tcp port");
        };
        let dir = std::env::temp_dir().join("nbx-studio-lifecycle-tests");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let port_file = dir.join(format!("empty-then-bound-{}.port", std::process::id()));
        std::fs::write(&port_file, "").expect("create empty port file");

        let writer_path = port_file.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = std::fs::write(&writer_path, format!("{bound_port}\n"));
        });

        let endpoint = EndpointRecord::Tcp {
            address: "127.0.0.1".parse().expect("loopback"),
            port: None,
            port_file: Some(port_file.clone()),
        };
        let mut child = alive_child();
        let outcome =
            await_readiness(&endpoint, &mut child, &test_timeouts(), &fast_readiness()).await;
        let _ = std::fs::remove_file(&port_file);
        assert!(matches!(outcome, ReadinessOutcome::Ready(_)), "{outcome:?}");
    }

    #[tokio::test]
    async fn a_daemon_that_died_before_the_stop_is_confirmed_stopped() {
        let mut child = FakeChild {
            exit: Some(ExitSummary {
                code: Some(0),
                stdout_excerpt: String::new(),
                stderr_excerpt: String::new(),
            }),
            exit_after_polls: 0,
            stdout: String::new(),
            stderr: String::new(),
            kill_terminates: true,
            killed: false,
        };
        let endpoint = dead_endpoint().await; // nothing answers; it is gone
        let outcome = stop_owned(&endpoint, &mut child, &[], &test_timeouts(), &fast_stop()).await;
        assert_eq!(outcome, StopOutcome::Confirmed);
    }

    #[tokio::test]
    async fn an_unreachable_owned_child_is_killed_and_reaped_on_stop() {
        let mut child = alive_child(); // alive, but nothing answers its instance
        let endpoint = dead_endpoint().await;
        let outcome = stop_owned(&endpoint, &mut child, &[], &test_timeouts(), &fast_stop()).await;
        assert_eq!(outcome, StopOutcome::Confirmed);
        assert!(
            child.killed,
            "unreachable owned child must be killed rather than stranded"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_owned_kills_and_reaps_a_real_unreachable_os_child() {
        let mut child = SystemDaemonSpawner
            .spawn(
                Path::new("sh"),
                &["-c".to_owned(), "sleep 60".to_owned()],
                &[],
            )
            .expect("spawn sleep child");
        let endpoint = dead_endpoint().await;
        let outcome = stop_owned(
            &endpoint,
            child.as_mut(),
            &[],
            &test_timeouts(),
            &fast_stop(),
        )
        .await;
        assert_eq!(outcome, StopOutcome::Confirmed);
    }

    #[tokio::test]
    async fn files_surviving_a_confirmed_exit_are_reported_stale() {
        // A daemon that crashed before cleanup leaves its socket behind.
        let dir = std::env::temp_dir().join("nbx-studio-lifecycle-tests");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let leftover = dir.join(format!("stale-{}.sock", std::process::id()));
        std::fs::write(&leftover, b"").expect("write the leftover file");
        let mut child = FakeChild {
            exit: Some(ExitSummary {
                code: Some(0),
                stdout_excerpt: String::new(),
                stderr_excerpt: String::new(),
            }),
            exit_after_polls: 0,
            stdout: String::new(),
            stderr: String::new(),
            kill_terminates: true,
            killed: false,
        };
        let endpoint = dead_endpoint().await;
        let outcome = stop_owned(
            &endpoint,
            &mut child,
            std::slice::from_ref(&leftover),
            &test_timeouts(),
            &StopConfig {
                exit_deadline: Duration::from_secs(1),
                cleanup_grace: Duration::from_millis(150),
            },
        )
        .await;
        assert_eq!(outcome, StopOutcome::ConfirmedWithStaleFiles);
        let _ = std::fs::remove_file(&leftover);
    }

    /// Reap the test child within a deadline, yielding to the runtime
    /// between attempts so its drain tasks can deliver the final output.
    #[cfg(unix)]
    async fn reap_with_deadline(child: &mut dyn OwnedChild) -> Option<ExitSummary> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(exit) = child.try_wait() {
                return Some(exit);
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Real evidence for the spawner machinery: a real process, real
    /// pipes, real tails - no engine, no model. The drains may lag the
    /// exit by a scheduling beat, so the tails are polled until they
    /// settle, within a deadline.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_real_spawner_reaps_exit_and_output_tails() {
        let mut child = SystemDaemonSpawner
            .spawn(
                Path::new("sh"),
                &["-c".to_owned(), "echo out; echo err >&2; exit 7".to_owned()],
                &[],
            )
            .expect("spawn a real test child");
        let exit = reap_with_deadline(child.as_mut())
            .await
            .expect("the test child exits");
        assert_eq!(exit.code, Some(7));
        assert!(
            settled_contains(child.as_ref(), |stdout, stderr| {
                stdout.contains("out") && stderr.contains("err")
            })
            .await
        );
    }

    /// The tails keep the last few kilobytes of a flood, never the whole
    /// thing - and they keep the END of it, which is what diagnostics
    /// need.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_output_tails_are_bounded() {
        let mut child = SystemDaemonSpawner
            .spawn(
                Path::new("sh"),
                &[
                    "-c".to_owned(),
                    // 1818 whole 11-byte lines followed by a unique end
                    // marker so prefix retention cannot pass the suffix check.
                    "yes 0123456789 | head -c 19998; echo __TAIL_END__; exit 0".to_owned(),
                ],
                &[],
            )
            .expect("spawn a real test child");
        let exit = reap_with_deadline(child.as_mut())
            .await
            .expect("the test child exits");
        assert_eq!(exit.code, Some(0));
        let settled = settled_contains(child.as_ref(), |stdout, _| {
            stdout.ends_with("__TAIL_END__\n")
        })
        .await;
        assert!(settled, "the tail must keep the end of the flood");
        let (stdout, _) = child.excerpts();
        assert!(
            stdout.len() <= TAIL_LIMIT + 4,
            "the tail is bounded to ~{TAIL_LIMIT} bytes, got {}",
            stdout.len()
        );
    }

    /// A reader that emits the given chunks one per read, so a
    /// multibyte character can be split across them exactly as the test
    /// arranges.
    struct SplitChunks(Vec<Vec<u8>>);

    impl tokio::io::AsyncRead for SplitChunks {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            let reader = self.get_mut();
            if reader.0.is_empty() {
                return std::task::Poll::Ready(Ok(()));
            }
            let chunk = reader.0.remove(0);
            buf.put_slice(&chunk);
            std::task::Poll::Ready(Ok(()))
        }
    }

    /// The drained tail settles once every chunk has been consumed and
    /// the stream's EOF flushed whatever fragment remained.
    async fn tail_settles_to(tail: &Arc<Mutex<String>>, expected: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let text = tail.lock().expect("tail lock").clone();
            if text == expected {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn a_multibyte_character_split_across_reads_stays_intact() {
        // A pipe can deliver the bytes of one character in separate
        // reads; the drained tail must hold the character, not replacement
        // characters where it was split.
        let bytes = "é".as_bytes();
        let reader = SplitChunks(vec![
            b"ok ".to_vec(),
            bytes[..1].to_vec(),
            bytes[1..].to_vec(),
            b" done".to_vec(),
        ]);
        let tail = spawn_drain(reader);
        assert!(
            tail_settles_to(&tail, "ok é done").await,
            "the tail never settled: {}",
            tail.lock().expect("tail lock")
        );
    }

    /// A reader that emits the given chunks, then stays open and silent -
    /// a live daemon, not one that has exited.
    struct ChunksThenStall {
        chunks: Vec<Vec<u8>>,
    }

    impl tokio::io::AsyncRead for ChunksThenStall {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            let reader = self.get_mut();
            if reader.chunks.is_empty() {
                return std::task::Poll::Pending;
            }
            buf.put_slice(&reader.chunks.remove(0));
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn a_stray_undecodable_byte_does_not_wedge_the_live_tail() {
        // A corrupt byte in the middle of a live daemon's stream: the
        // bytes after it are still the user's diagnostics, and the buffer
        // must not grow without bound behind the bad byte.
        let tail = spawn_drain(ChunksThenStall {
            chunks: vec![b"before ".to_vec(), vec![0xFF], b"after".to_vec()],
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let text = tail.lock().expect("tail lock").clone();
            if text.contains("after") {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the tail stopped updating behind the bad byte: {text:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn an_incomplete_final_fragment_is_kept_lossily() {
        // The stream ended mid-character: the fragment is kept lossily -
        // the last thing the engine said matters more than a lost byte.
        let reader = SplitChunks(vec![b"start ".to_vec(), vec![0xC3]]);
        let tail = spawn_drain(reader);
        assert!(
            tail_settles_to(&tail, "start \u{FFFD}").await,
            "the tail never flushed its fragment: {}",
            tail.lock().expect("tail lock")
        );
    }

    #[tokio::test]
    async fn readiness_does_not_claim_a_daemon_the_child_does_not_own() {
        // Another daemon answers on the instance while the child refuses
        // to start beside it (the engine's already-running guard): the
        // child's exit is the truth, not the answerer's readiness.
        let (endpoint, _) = fake_daemon(envelope_with(status_body())).await;
        let mut child = FakeChild {
            exit: Some(ExitSummary {
                code: Some(1),
                stdout_excerpt: "[Serve] Daemon already running (PID 4711)".to_owned(),
                stderr_excerpt: String::new(),
            }),
            // Alive for the reap before the probe; the answer's re-reap
            // finds it exited - the answerer was never ours.
            exit_after_polls: 1,
            stdout: String::new(),
            stderr: String::new(),
            kill_terminates: true,
            killed: false,
        };
        match await_readiness(&endpoint, &mut child, &test_timeouts(), &fast_readiness()).await {
            ReadinessOutcome::ChildExited(exit) => {
                assert_eq!(exit.code, Some(1));
                assert!(
                    refused_because_already_running(&exit),
                    "the exit names the already-running refusal: {exit:?}"
                );
            }
            other => panic!("the answerer must not be claimed as ready, got {other:?}"),
        }
    }

    #[cfg(unix)]
    async fn settled_contains(child: &dyn OwnedChild, done: fn(&str, &str) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let (stdout, stderr) = child.excerpts();
            if done(&stdout, &stderr) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

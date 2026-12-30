//! The daemon manager: one owner of the daemon lifecycle for the whole
//! session. A daemon is Studio's only while the child handle from THIS
//! session exists; anything else that answers on the instance is
//! external - reported with its identity, never stopped.
//!
//! Locks are short and never held across an await: flows snapshot the
//! core state, run their probes and deadlines outside the lock, then
//! reconcile. A slow read can never block another command.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;

use super::client::{self, DaemonCallError, StatusRecord};
use super::discovery::EXECUTABLE_NAME;
use super::endpoint::{EndpointRecord, ResolveError, StudioInstance};
use super::info::{parse_info, InfoError};
use super::lifecycle::{
    self, classify_death, refused_because_already_running, DaemonSpawner, DeathRecord, ExitSummary,
    OwnedChild, ReadinessConfig, ReadinessOutcome, ServeInvocation, StopConfig, StopOutcome,
    SystemDaemonSpawner,
};
use super::process::{EngineLocator, ProcessFailure, ProcessRunner, SystemProcessRunner};
use super::transport::{TransportError, TransportTimeouts};
use super::version::{check_supported, VersionCheck, SUPPORTED_ENGINE_RANGE};
use super::{excerpt, non_empty_excerpt, DISCOVERY_ARGS, DISCOVERY_TIMEOUT};

/// The operations Stage 2 invokes, validated against the method names the
/// info record publishes. In 0.6.x the status result's `operations` key is
/// the daemon's LIVE operations, not the method names - so this check
/// belongs to the record that still carries them.
const REQUIRED_OPERATIONS: &[&str] = &["status", "shutdown"];

/// The manager's tunables. Defaults are Studio's own choices, documented
/// beside each field; the engine's contracts set the scale.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub transport: TransportTimeouts,
    /// The model-load window. The engine's own background start waits up
    /// to 300 s for its ready signal, so Studio's budget matches that
    /// scale instead of assuming faster hardware than the user has.
    pub readiness: ReadinessConfig,
    pub stop: StopConfig,
    /// The idle timeout Studio passes to `serve --timeout`. Recorded in
    /// the invocation and read back from it - never hardcoded at read.
    pub idle_timeout_secs: u64,
    /// The `info --json` probe budget - the same probe Stage 1 discovery
    /// runs, here with the instance env so it reports THIS instance's
    /// endpoint.
    pub info_timeout: Duration,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            transport: TransportTimeouts {
                connect: Duration::from_secs(2),
                read: Duration::from_secs(5),
                write: Duration::from_secs(5),
            },
            readiness: ReadinessConfig {
                deadline: Duration::from_secs(300),
                pause_between_attempts: Duration::from_millis(500),
            },
            stop: StopConfig {
                exit_deadline: Duration::from_secs(10),
                cleanup_grace: Duration::from_secs(5),
            },
            idle_timeout_secs: 1800,
            info_timeout: DISCOVERY_TIMEOUT,
        }
    }
}

/// The state of the daemon on Studio's instance, as one explicit value -
/// never a crash, never a silent fallback.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DaemonStatus {
    /// Nothing answers on the instance. `stale_files`: files a dead
    /// daemon left behind - reported; the engine cleans them on the next
    /// start.
    Stopped {
        stale_files: bool,
    },
    Starting {
        model: String,
    },
    Stopping,
    /// Owned by this session and answering a validated handshake.
    Ready {
        model: String,
        hardware: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        family: Option<String>,
        loaded: bool,
        mode: String,
        warm_serving: bool,
        engine_version: String,
        protocol_version: u64,
        /// From the serve invocation Studio issued.
        idle_timeout_secs: u64,
    },
    /// A daemon answers, but this session owns no handle for it. Never
    /// stopped by Studio.
    ExternalDaemon {
        model: String,
        hardware: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        family: Option<String>,
        loaded: bool,
        mode: String,
        warm_serving: bool,
        engine_version: String,
        protocol_version: u64,
    },
    /// The owned daemon is gone. Expected (the idle timeout, with the
    /// invocation's timeout, or an external stop) and unexpected deaths
    /// are distinct, explicit states.
    Died {
        expected: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        idle_timeout_secs: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostics: Option<String>,
    },
    Unavailable {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostics: Option<String>,
        /// True when this session still owns a child that can be stopped
        /// (e.g. a running child that did not answer in time).
        owned: bool,
    },
    ContractFailure {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostics: Option<String>,
        /// True when this session still owns a child that can be stopped
        /// (e.g. a refused start or a running child whose status probe failed).
        owned: bool,
    },
}

/// Structured failures for the mutation commands - validated by the
/// frontend too, never swallowed, never silently retried.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MutationFailure {
    /// A daemon this session did not start is already on the instance -
    /// reported with its identity, never killed or adopted.
    Conflict {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        engine_version: Option<String>,
    },
    DuplicateSubmission {
        message: String,
    },
    /// Nothing this session owns - an external daemon is never Studio's
    /// to stop.
    NoOwnedDaemon {
        message: String,
    },
    NotReady {
        message: String,
    },
    Spawn {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostics: Option<String>,
    },
    LoadFailed {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostics: Option<String>,
    },
    ReadinessTimeout {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        stdout_excerpt: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        stderr_excerpt: Option<String>,
    },
    ContractFailure {
        message: String,
    },
    /// The shutdown never produced a confirmed stop; the daemon is still
    /// running.
    StopFailed {
        message: String,
    },
    /// No NeuroBrix session is stored: starting a model needs one.
    SignedOut {
        message: String,
    },
    EngineUnavailable {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostics: Option<String>,
    },
}

/// Every way resolving the instance's endpoint can fail.
#[derive(Debug, PartialEq)]
enum ResolutionError {
    EngineMissing,
    Unavailable {
        reason: String,
        diagnostics: Option<String>,
    },
    ContractFailure {
        reason: String,
        diagnostics: Option<String>,
    },
    Incompatible {
        engine: String,
    },
    /// The engine installation cannot serve daemons at all.
    NoServingModule,
}

/// The outcome of one status probe, with "nothing to dial or nothing
/// answering" kept apart from real failures: a named Windows instance
/// that exited cleanly removes its port file, and that is the normal
/// stopped state - never a contract failure. Neither is an answer that did
/// not come in time: the daemon or the computer is busy, nothing was refused.
#[derive(Debug, PartialEq)]
enum ProbeError {
    NotListening,
    NoAnswerInTime,
    Failed(DaemonCallError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Starting,
    Ready,
    Stopping,
}

/// Shared handle to an owned child so exit cleanup (`stop_owned_sync`) can
/// terminate and reap it even while `start_claimed` or `stop` is awaiting
/// outside the `core` mutex. Once reaped or taken for shutdown, the inner
/// slot becomes `None`, preventing double-signalling or PID-reuse hazards.
#[derive(Clone)]
struct SharedChild(Arc<Mutex<Option<Box<dyn OwnedChild>>>>);

impl SharedChild {
    fn new(child: Box<dyn OwnedChild>) -> Self {
        Self(Arc::new(Mutex::new(Some(child))))
    }

    fn kill_and_reap_sync(&self) {
        let child = self.0.lock().expect("shared child lock").take();
        if let Some(mut child) = child {
            lifecycle::kill_and_reap_sync(child.as_mut());
        }
    }
}

impl OwnedChild for SharedChild {
    fn try_wait(&mut self) -> Option<ExitSummary> {
        let mut guard = self.0.lock().expect("shared child lock");
        match guard.as_mut() {
            Some(child) => {
                let exit = child.try_wait();
                if exit.is_some() {
                    *guard = None;
                }
                exit
            }
            None => Some(ExitSummary {
                code: None,
                stdout_excerpt: String::new(),
                stderr_excerpt: String::new(),
            }),
        }
    }

    fn excerpts(&self) -> (String, String) {
        let guard = self.0.lock().expect("shared child lock");
        guard
            .as_ref()
            .map_or_else(|| (String::new(), String::new()), |c| c.excerpts())
    }

    fn start_kill(&mut self) -> Result<(), String> {
        let mut guard = self.0.lock().expect("shared child lock");
        match guard.as_mut() {
            Some(child) => child.start_kill(),
            None => Ok(()),
        }
    }
}

/// One owned daemon's session state. Not `Debug`: the child handle behind
/// the trait object is an implementation detail the state never prints.
struct Core {
    /// The owned child while resting in `Starting` (post-timeout) or `Ready`.
    child: Option<SharedChild>,
    /// The owned child while an active `start_claimed` readiness poll or
    /// `stop` flow holds it outside the lock, so `stop_owned_sync` always
    /// terminates and reaps it on exit.
    in_flight_child: Option<SharedChild>,
    /// Set by `stop_owned_sync` so any concurrent spawn racing with exit is
    /// immediately terminated and reaped.
    shutting_down: bool,
    /// Monotonically incremented whenever a new child is stored; binds
    /// asynchronous status probes to the child they observed so a stale
    /// reply can never promote a replacement child.
    generation: u64,
    phase: Phase,
    /// The model of the daemon this session started.
    model: Option<String>,
    /// Recorded from the serve invocation when it started.
    idle_timeout_secs: Option<u64>,
    /// The last death of an owned daemon; shown until superseded by a
    /// new daemon or a fresh start.
    death: Option<DeathRecord>,
}

/// A consistent view of the core, taken under one short lock.
#[derive(Debug)]
struct Snapshot {
    has_child: bool,
    generation: u64,
    phase: Phase,
    model: Option<String>,
    idle_timeout_secs: Option<u64>,
    death: Option<DeathRecord>,
}

pub struct DaemonManager {
    core: Mutex<Core>,
    /// The instance's endpoint, resolved once per session through the
    /// env'd `info --json` probe and resolved to an address on every
    /// connection.
    endpoint: Mutex<Option<EndpointRecord>>,
    instance: StudioInstance,
    config: DaemonConfig,
    locator: Arc<dyn EngineLocator>,
    runner: Arc<dyn ProcessRunner>,
    spawner: Arc<dyn DaemonSpawner>,
}

impl DaemonManager {
    /// Real wiring: PATH locator, system runner, real spawner, the
    /// instance under the application cache directory.
    pub fn new(cache_dir: &Path) -> Self {
        Self::with_dependencies(
            cache_dir,
            Arc::new(super::process::ConfiguredEngineLocator {
                configured_path: None,
            }),
            Arc::new(SystemProcessRunner),
            Arc::new(SystemDaemonSpawner),
            DaemonConfig::default(),
        )
    }

    fn with_dependencies(
        cache_dir: &Path,
        locator: Arc<dyn EngineLocator>,
        runner: Arc<dyn ProcessRunner>,
        spawner: Arc<dyn DaemonSpawner>,
        config: DaemonConfig,
    ) -> Self {
        Self {
            core: Mutex::new(Core {
                child: None,
                in_flight_child: None,
                shutting_down: false,
                generation: 0,
                phase: Phase::Idle,
                model: None,
                idle_timeout_secs: None,
                death: None,
            }),
            endpoint: Mutex::new(None),
            instance: StudioInstance::under(cache_dir),
            config,
            locator,
            runner,
            spawner,
        }
    }

    fn lock_core(&self) -> std::sync::MutexGuard<'_, Core> {
        self.core
            .lock()
            .expect("the manager lock is never held across a panic")
    }

    // -----------------------------------------------------------------
    // Reading status: reads only; a read never starts or stops anything.

    pub async fn read_status(&self) -> DaemonStatus {
        let endpoint = match self.resolve_endpoint().await {
            Ok(endpoint) => endpoint,
            Err(error) => return resolution_to_status(&error),
        };
        let snapshot = self.reap_and_snapshot();

        match snapshot.phase {
            // An active start owns its transition and holds its child; a
            // start that handed the child back (its window passed, or the
            // daemon answered something refused) gets one bounded probe
            // per read - if it came up, the read finds it ready.
            Phase::Starting => {
                if !snapshot.has_child {
                    return starting_status(&snapshot);
                }
                match self.probe_status(&endpoint).await {
                    Ok(record) => {
                        if self.flip_starting_to_ready(snapshot.generation) {
                            ready_status(
                                &record,
                                snapshot
                                    .idle_timeout_secs
                                    .unwrap_or(self.config.idle_timeout_secs),
                            )
                        } else {
                            // The child exited or was replaced while the probe
                            // was in flight: discard the stale reply and report
                            // the current manager state instead.
                            self.current_status_without_probe()
                        }
                    }
                    // Nothing listening, or no answer in time, is still
                    // loading; a probe that
                    // FAILED is the daemon answering something Studio must
                    // refuse - reported, not hidden behind "starting", so
                    // the panel never shows progress for a refused start.
                    Err(ProbeError::NotListening | ProbeError::NoAnswerInTime) => {
                        starting_status(&snapshot)
                    }
                    Err(ProbeError::Failed(error)) => DaemonStatus::ContractFailure {
                        reason: error.to_string(),
                        diagnostics: None,
                        owned: self.owns_stoppable_child(),
                    },
                }
            }
            Phase::Ready => match self.probe_status(&endpoint).await {
                Ok(record) => ready_status(
                    &record,
                    snapshot
                        .idle_timeout_secs
                        .unwrap_or(self.config.idle_timeout_secs),
                ),
                Err(ProbeError::NotListening) => {
                    // It answered readiness before; if it died between the
                    // reap and the dial, the next reap says so.
                    match self.reap_death() {
                        Some(death) => died_status(&death),
                        None => DaemonStatus::Unavailable {
                            reason: "The owned daemon is no longer accepting connections."
                                .to_owned(),
                            diagnostics: None,
                            owned: self.owns_stoppable_child(),
                        },
                    }
                }
                Err(ProbeError::NoAnswerInTime) => match self.reap_death() {
                    Some(death) => died_status(&death),
                    None => no_answer_status(self.owns_stoppable_child()),
                },
                Err(ProbeError::Failed(error)) => DaemonStatus::ContractFailure {
                    reason: error.to_string(),
                    diagnostics: None,
                    owned: self.owns_stoppable_child(),
                },
            },
            Phase::Stopping => DaemonStatus::Stopping,
            Phase::Idle => match self.probe_status(&endpoint).await {
                Ok(record) => {
                    // A start may have committed while the probe was in
                    // flight: the manager's phase owns the truth, and the
                    // answering daemon is not reported external in that
                    // case - the stop control must not vanish behind it.
                    let status = {
                        let mut core = self.lock_core();
                        let status = external_probe_status(
                            core.phase,
                            core.child.is_some(),
                            &core.model,
                            &record,
                            core.idle_timeout_secs
                                .unwrap_or(self.config.idle_timeout_secs),
                        );
                        if matches!(status, DaemonStatus::ExternalDaemon { .. }) {
                            // A new reality supersedes the last death.
                            core.death = None;
                        }
                        status
                    };
                    status
                }
                Err(ProbeError::NotListening) => {
                    let stale_files = self
                        .instance
                        .instance_files()
                        .iter()
                        .any(|file| file.exists());
                    match snapshot.death {
                        Some(death) => died_status(&death),
                        None => DaemonStatus::Stopped { stale_files },
                    }
                }
                Err(ProbeError::NoAnswerInTime) => no_answer_status(false),
                Err(ProbeError::Failed(error)) => DaemonStatus::ContractFailure {
                    reason: error.to_string(),
                    diagnostics: None,
                    owned: false,
                },
            },
        }
    }

    /// Reap the owned child if it exited (classifying the death), then
    /// take a consistent snapshot - one short lock.
    fn reap_and_snapshot(&self) -> Snapshot {
        let mut core = self.lock_core();
        if let Some(child) = core.child.as_mut() {
            if let Some(exit) = child.try_wait() {
                let death = classify_death(exit, core.idle_timeout_secs);
                core.child = None;
                core.phase = Phase::Idle;
                core.death = Some(death);
            }
        }
        Snapshot {
            has_child: core.child.is_some(),
            generation: core.generation,
            phase: core.phase,
            model: core.model.clone(),
            idle_timeout_secs: core.idle_timeout_secs,
            death: core.death.clone(),
        }
    }

    /// Reap and classify only; `None` while the child is alive.
    fn reap_death(&self) -> Option<DeathRecord> {
        let mut core = self.lock_core();
        let exit = core.child.as_mut()?.try_wait()?;
        let death = classify_death(exit, core.idle_timeout_secs);
        core.child = None;
        core.phase = Phase::Idle;
        core.death = Some(death.clone());
        Some(death)
    }

    fn flip_starting_to_ready(&self, generation: u64) -> bool {
        let mut core = self.lock_core();
        if core.phase == Phase::Starting && core.child.is_some() && core.generation == generation {
            core.phase = Phase::Ready;
            true
        } else {
            false
        }
    }

    /// True while this session still holds a child handle eligible for a stop
    /// attempt (`Phase::Starting` or `Phase::Ready`).
    pub fn owns_stoppable_child(&self) -> bool {
        let core = self.lock_core();
        core.child.is_some() && matches!(core.phase, Phase::Starting | Phase::Ready)
    }

    /// Derive a non-probing status from the current core state when a stale
    /// probe reply is discarded.
    fn current_status_without_probe(&self) -> DaemonStatus {
        let snapshot = self.reap_and_snapshot();
        match snapshot.phase {
            Phase::Starting | Phase::Ready => starting_status(&snapshot),
            Phase::Stopping => DaemonStatus::Stopping,
            Phase::Idle => match snapshot.death {
                Some(death) => died_status(&death),
                None => DaemonStatus::Stopped {
                    stale_files: self
                        .instance
                        .instance_files()
                        .iter()
                        .any(|file| file.exists()),
                },
            },
        }
    }

    async fn probe_status(&self, endpoint: &EndpointRecord) -> Result<StatusRecord, ProbeError> {
        let address = endpoint.resolve().map_err(|error| match error {
            ResolveError::NoDaemon => ProbeError::NotListening,
            ResolveError::EmptyPortFile(_)
            | ResolveError::UnusablePortFile(_)
            | ResolveError::NonLoopbackAddress(_) => {
                ProbeError::Failed(DaemonCallError::Contract(error.to_string()))
            }
        })?;
        client::connect_and_read_status(&address, &self.config.transport)
            .await
            .map_err(|error| match error {
                DaemonCallError::Transport(TransportError::NotListening) => {
                    ProbeError::NotListening
                }
                DaemonCallError::Transport(TransportError::Timeout { .. }) => {
                    ProbeError::NoAnswerInTime
                }
                other => ProbeError::Failed(other),
            })
    }

    // -----------------------------------------------------------------
    // Starting: explicit user action only, duplicates rejected

    pub async fn start(&self, model_id: String) -> Result<DaemonStatus, MutationFailure> {
        let model_id = model_id.trim().to_owned();
        if model_id.is_empty() {
            return Err(MutationFailure::Spawn {
                message: "A model id is required to start the engine daemon.".to_owned(),
                diagnostics: None,
            });
        }
        if model_id.starts_with('-') {
            return Err(MutationFailure::Spawn {
                message: format!("Rejected unsafe model id starting with '-': '{model_id}'."),
                diagnostics: None,
            });
        }
        // Claim the start slot first: duplicate submissions are rejected,
        // never queued.
        {
            let mut core = self.lock_core();
            if core.shutting_down {
                return Err(MutationFailure::Spawn {
                    message: "Studio is shutting down.".to_owned(),
                    diagnostics: None,
                });
            }
            if core.phase != Phase::Idle {
                return Err(MutationFailure::DuplicateSubmission {
                    message: "A daemon start or stop is already in progress on this instance."
                        .to_owned(),
                });
            }
            core.phase = Phase::Starting;
            core.model = Some(model_id.clone());
            core.idle_timeout_secs = Some(self.config.idle_timeout_secs);
            core.death = None;
        }
        self.start_claimed(model_id).await
    }

    async fn start_claimed(&self, model_id: String) -> Result<DaemonStatus, MutationFailure> {
        let Some(executable) = self.locator.locate(EXECUTABLE_NAME) else {
            return Err(self.abandon_start(MutationFailure::EngineUnavailable {
                message: "No NeuroBrix engine was found on this computer.".to_owned(),
                diagnostics: None,
            }));
        };
        let endpoint = match self.resolve_endpoint().await {
            Ok(endpoint) => endpoint,
            Err(error) => return Err(self.abandon_start(resolution_to_failure(error))),
        };
        if let Err(error) = self.instance.ensure_directory() {
            return Err(self.abandon_start(MutationFailure::Spawn {
                message: "The engine instance directory could not be created.".to_owned(),
                diagnostics: Some(error.to_string()),
            }));
        }
        // A pre-existing daemon on the instance is a conflict - reported
        // with its identity, never killed or adopted. Only a validated
        // answer counts; anything else proceeds to the spawn, whose
        // already-running refusal is the engine's own diagnosis.
        if let Ok(address) = endpoint.resolve() {
            if let Ok(record) =
                client::connect_and_read_status(&address, &self.config.transport).await
            {
                return Err(self.abandon_start(MutationFailure::Conflict {
                    message: format!(
                        "A daemon this Studio session did not start is already serving \
                         '{}' on this instance.",
                        record.model
                    ),
                    engine_version: Some(record.engine),
                }));
            }
        }
        let invocation = ServeInvocation {
            model_id,
            idle_timeout_secs: self.config.idle_timeout_secs,
        };
        let args = lifecycle::serve_argument_array(&invocation);
        let env = self.instance.env();
        let raw_child = match self.spawner.spawn(&executable, &args, &env) {
            Ok(child) => child,
            Err(message) => {
                return Err(self.abandon_start(MutationFailure::Spawn {
                    message: "The engine daemon could not be started.".to_owned(),
                    diagnostics: Some(excerpt(&message)),
                }));
            }
        };
        let mut child = SharedChild::new(raw_child);
        {
            let mut core = self.lock_core();
            if core.shutting_down {
                drop(core);
                child.kill_and_reap_sync();
                return Err(self.abandon_start(MutationFailure::Spawn {
                    message: "Studio is shutting down.".to_owned(),
                    diagnostics: None,
                }));
            }
            core.in_flight_child = Some(child.clone());
        }
        let readiness = lifecycle::await_readiness(
            &endpoint,
            &mut child,
            &self.config.transport,
            &self.config.readiness,
        )
        .await;
        match readiness {
            ReadinessOutcome::Ready(record) => {
                let mut core = self.lock_core();
                core.in_flight_child = None;
                if core.shutting_down {
                    drop(core);
                    child.kill_and_reap_sync();
                    return Err(self.abandon_start(MutationFailure::Spawn {
                        message: "Studio is shutting down.".to_owned(),
                        diagnostics: None,
                    }));
                }
                core.generation += 1;
                core.child = Some(child);
                core.phase = Phase::Ready;
                core.death = None;
                Ok(ready_status(&record, self.config.idle_timeout_secs))
            }
            ReadinessOutcome::ChildExited(exit) => {
                {
                    let mut core = self.lock_core();
                    core.in_flight_child = None;
                }
                if refused_because_already_running(&exit) {
                    return Err(self.abandon_start(MutationFailure::Conflict {
                        message: "A daemon this Studio session did not start is already \
                                  running on this instance."
                            .to_owned(),
                        engine_version: None,
                    }));
                }
                Err(self.abandon_start(MutationFailure::LoadFailed {
                    message: "The engine daemon stopped before it became ready.".to_owned(),
                    exit_code: exit.code,
                    diagnostics: non_empty_excerpt(&exit.stderr_excerpt)
                        .or_else(|| non_empty_excerpt(&exit.stdout_excerpt)),
                }))
            }
            ReadinessOutcome::TimedOut {
                stdout_excerpt,
                stderr_excerpt,
            } => {
                // The window passed, but the child is alive and still
                // loading - it stays owned: a later read finds it if it
                // comes up, and its death is classified if it does not.
                let mut core = self.lock_core();
                core.in_flight_child = None;
                if core.shutting_down {
                    drop(core);
                    child.kill_and_reap_sync();
                    return Err(self.abandon_start(MutationFailure::Spawn {
                        message: "Studio is shutting down.".to_owned(),
                        diagnostics: None,
                    }));
                }
                core.generation += 1;
                core.child = Some(child);
                core.phase = Phase::Starting;
                Err(MutationFailure::ReadinessTimeout {
                    message: format!(
                        "The daemon did not become ready within {} seconds.",
                        self.config.readiness.deadline.as_secs()
                    ),
                    stdout_excerpt: non_empty_excerpt(&stdout_excerpt),
                    stderr_excerpt: non_empty_excerpt(&stderr_excerpt),
                })
            }
            ReadinessOutcome::Refused(reason) => {
                // The daemon is answering something Studio must refuse; it
                // stays owned and starting, and reads keep saying so.
                let mut core = self.lock_core();
                core.in_flight_child = None;
                if core.shutting_down {
                    drop(core);
                    child.kill_and_reap_sync();
                    return Err(self.abandon_start(MutationFailure::Spawn {
                        message: "Studio is shutting down.".to_owned(),
                        diagnostics: None,
                    }));
                }
                core.generation += 1;
                core.child = Some(child);
                core.phase = Phase::Starting;
                Err(MutationFailure::ContractFailure { message: reason })
            }
        }
    }

    /// Return the claimed start slot and hand back the failure.
    fn abandon_start(&self, failure: MutationFailure) -> MutationFailure {
        let mut core = self.lock_core();
        core.phase = Phase::Idle;
        core.model = None;
        core.idle_timeout_secs = None;
        failure
    }

    // -----------------------------------------------------------------
    // Stopping: only a daemon this session owns

    pub async fn stop(&self) -> Result<DaemonStatus, MutationFailure> {
        let (mut child, origin) = {
            let mut core = self.lock_core();
            match core.phase {
                Phase::Idle => {
                    return Err(MutationFailure::NoOwnedDaemon {
                        message: "No daemon is running that this Studio session owns.".to_owned(),
                    });
                }
                Phase::Stopping => {
                    return Err(MutationFailure::DuplicateSubmission {
                        message: "A daemon stop is already in progress on this instance."
                            .to_owned(),
                    });
                }
                Phase::Starting => {
                    // If it already died, say so.
                    if let Some(child) = core.child.as_mut() {
                        if let Some(exit) = child.try_wait() {
                            let death = classify_death(exit, core.idle_timeout_secs);
                            core.child = None;
                            core.phase = Phase::Idle;
                            core.death = Some(death.clone());
                            return Ok(died_status(&death));
                        }
                    }
                    if core.child.is_none() {
                        // An active start still owns its child: stopping it
                        // would race the readiness flow that holds it.
                        return Err(MutationFailure::NotReady {
                            message: "A daemon start is still in progress on this \
                                      instance; it cannot be stopped until it finishes."
                                .to_owned(),
                        });
                    }
                    // A start whose window passed still owns its child:
                    // attempt the stop anyway - a slow daemon may have bound
                    // since the last read - and report the refusal honestly
                    // when nothing answers. Without this, a wedged start
                    // has no recovery at all.
                    core.phase = Phase::Stopping;
                    let child = core.child.take().expect("checked above");
                    core.in_flight_child = Some(child.clone());
                    (child, Phase::Starting)
                }
                Phase::Ready => {
                    core.phase = Phase::Stopping;
                    let child = core
                        .child
                        .take()
                        .expect("a ready daemon always has its child handle");
                    core.in_flight_child = Some(child.clone());
                    (child, Phase::Ready)
                }
            }
        };
        let files = self.instance.instance_files();
        let outcome = match self.resolve_endpoint().await {
            Ok(endpoint) => {
                lifecycle::stop_owned(
                    &endpoint,
                    &mut child,
                    &files,
                    &self.config.transport,
                    &self.config.stop,
                )
                .await
            }
            Err(error) => {
                let reason = format!(
                    "endpoint resolution failed during stop ({:?})",
                    resolution_to_failure(error)
                );
                lifecycle::force_stop_owned(&mut child, &files, &self.config.stop, &reason).await
            }
        };
        match outcome {
            StopOutcome::Confirmed => {
                self.finish_stop();
                Ok(DaemonStatus::Stopped { stale_files: false })
            }
            StopOutcome::ConfirmedWithStaleFiles => {
                self.finish_stop();
                Ok(DaemonStatus::Stopped { stale_files: true })
            }
            StopOutcome::Failed { reason } => {
                // Not stopped: the daemon is still running and still
                // owned, back in the phase it was stopped from; a stop
                // timeout is never "stopped".
                self.restore_child(child, origin);
                Err(MutationFailure::StopFailed { message: reason })
            }
        }
    }

    /// Synchronously terminate and reap any Studio-owned daemon child.
    /// Called on Tauri `RunEvent::Exit` and `Drop` so no owned child ever
    /// outlives Studio. External daemons (not owned by this session) are
    /// never touched.
    pub fn stop_owned_sync(&self) {
        let (child, in_flight) = {
            let mut core = self.lock_core();
            core.shutting_down = true;
            let child = core.child.take();
            let in_flight = core.in_flight_child.take();
            if child.is_some() || in_flight.is_some() {
                core.phase = Phase::Idle;
                core.model = None;
                core.idle_timeout_secs = None;
                core.death = None;
            }
            (child, in_flight)
        };
        if let Some(child) = child {
            child.kill_and_reap_sync();
        }
        if let Some(in_flight) = in_flight {
            in_flight.kill_and_reap_sync();
        }
    }

    fn finish_stop(&self) {
        let mut core = self.lock_core();
        core.in_flight_child = None;
        core.phase = Phase::Idle;
        core.model = None;
        core.idle_timeout_secs = None;
        core.death = None;
    }

    /// The daemon outlived the stop attempt: it goes back to its phase,
    /// still owned.
    fn restore_child(&self, child: SharedChild, phase: Phase) {
        let mut core = self.lock_core();
        core.in_flight_child = None;
        if core.shutting_down {
            drop(core);
            child.kill_and_reap_sync();
            return;
        }
        core.child = Some(child);
        core.phase = phase;
    }

    // -----------------------------------------------------------------
    // Endpoint resolution: the engine's own record, cached per session

    async fn resolve_endpoint(&self) -> Result<EndpointRecord, ResolutionError> {
        {
            let cached = self.endpoint.lock().expect("the endpoint lock");
            if let Some(endpoint) = cached.as_ref() {
                return Ok(endpoint.clone());
            }
        }
        let Some(executable) = self.locator.locate(EXECUTABLE_NAME) else {
            return Err(ResolutionError::EngineMissing);
        };
        // The same probe discovery runs, with the instance env so the
        // record reports THIS instance's endpoint. Blocking I/O off the
        // async runtime: `info --json` imports the compute stack.
        let runner = Arc::clone(&self.runner);
        let args: Vec<&str> = DISCOVERY_ARGS.to_vec();
        let env = self.instance.env();
        let timeout = self.config.info_timeout;
        let outcome =
            tokio::task::spawn_blocking(move || runner.run(&executable, &args, &env, timeout))
                .await
                .map_err(|_| ResolutionError::Unavailable {
                    reason: "The engine endpoint check did not complete.".to_owned(),
                    diagnostics: None,
                })?
                .map_err(|failure| match failure {
                    ProcessFailure::Spawn(message) => ResolutionError::Unavailable {
                        reason: "The engine was found, but it could not be started.".to_owned(),
                        diagnostics: Some(excerpt(&message)),
                    },
                    ProcessFailure::Timeout { stderr } => ResolutionError::Unavailable {
                        reason: format!(
                            "The engine did not respond within {} seconds.",
                            timeout.as_secs()
                        ),
                        diagnostics: non_empty_excerpt(&stderr),
                    },
                })?;
        if outcome.exit_code != Some(0) {
            return Err(ResolutionError::Unavailable {
                reason: "The engine's endpoint check failed.".to_owned(),
                diagnostics: non_empty_excerpt(&outcome.stderr),
            });
        }
        let record = match parse_info(&outcome.stdout) {
            Ok(record) => record,
            Err(InfoError::InvalidJson(detail)) => {
                return Err(ResolutionError::ContractFailure {
                    reason: "The engine's info response was not valid JSON.".to_owned(),
                    diagnostics: Some(detail),
                });
            }
            Err(InfoError::UnsupportedSchema(schema)) => {
                return Err(ResolutionError::ContractFailure {
                    reason: format!(
                        "The engine reported info schema '{}', which this version of \
                         Studio does not understand.",
                        excerpt(&schema)
                    ),
                    diagnostics: None,
                });
            }
        };
        match check_supported(&record.engine) {
            Ok(VersionCheck::Compatible) => {}
            Ok(VersionCheck::Incompatible) => {
                return Err(ResolutionError::Incompatible {
                    engine: record.engine,
                });
            }
            Err(_) => {
                return Err(ResolutionError::ContractFailure {
                    reason: format!(
                        "The engine reported a version that is not valid SemVer: '{}'.",
                        excerpt(&record.engine)
                    ),
                    diagnostics: None,
                });
            }
        }
        // The method names the dispatcher answers live on the info record;
        // the daemon work requires the ones it calls.
        if let Some(operations) = &record.operations {
            for required in REQUIRED_OPERATIONS {
                if !operations.iter().any(|operation| operation == required) {
                    return Err(ResolutionError::ContractFailure {
                        reason: format!(
                            "The engine's dispatcher does not answer the required \
                             '{required}' operation."
                        ),
                        diagnostics: None,
                    });
                }
            }
        }
        let Some(endpoint) = record.endpoint else {
            return Err(ResolutionError::NoServingModule);
        };
        *self.endpoint.lock().expect("the endpoint lock") = Some(endpoint.clone());
        Ok(endpoint)
    }
}

impl Drop for DaemonManager {
    fn drop(&mut self) {
        self.stop_owned_sync();
    }
}

fn starting_status(snapshot: &Snapshot) -> DaemonStatus {
    DaemonStatus::Starting {
        model: snapshot.model.clone().unwrap_or_default(),
    }
}

fn ready_status(record: &StatusRecord, idle_timeout_secs: u64) -> DaemonStatus {
    DaemonStatus::Ready {
        model: record.model.clone(),
        hardware: record.hardware.clone(),
        family: record.family.clone(),
        loaded: record.loaded,
        mode: record.mode.clone(),
        warm_serving: record.warm_serving,
        engine_version: record.engine.clone(),
        protocol_version: record.protocol,
        idle_timeout_secs,
    }
}

fn external_status(record: &StatusRecord) -> DaemonStatus {
    DaemonStatus::ExternalDaemon {
        model: record.model.clone(),
        hardware: record.hardware.clone(),
        family: record.family.clone(),
        loaded: record.loaded,
        mode: record.mode.clone(),
        warm_serving: record.warm_serving,
        engine_version: record.engine.clone(),
        protocol_version: record.protocol,
    }
}

/// Classify a probe that found a live daemon, reconciled with the core:
/// a mutation that committed while the probe was in flight owns the
/// truth. Without this, a start racing the probe would see its own daemon
/// reported external - and the stop control vanish behind it - until the
/// next poll.
fn external_probe_status(
    phase: Phase,
    has_child: bool,
    model: &Option<String>,
    record: &StatusRecord,
    idle_timeout_secs: u64,
) -> DaemonStatus {
    match phase {
        Phase::Idle if !has_child => external_status(record),
        Phase::Starting | Phase::Idle => DaemonStatus::Starting {
            model: model.clone().unwrap_or_default(),
        },
        Phase::Ready => ready_status(record, idle_timeout_secs),
        Phase::Stopping => DaemonStatus::Stopping,
    }
}

fn died_status(death: &DeathRecord) -> DaemonStatus {
    DaemonStatus::Died {
        expected: death.expected,
        idle_timeout_secs: death.idle_timeout_secs,
        exit_code: death.exit.code,
        // The engine explains some exits on stdout (the ready record's
        // "failed" line) and some on stderr (a traceback); either is the
        // user's diagnostic, whichever one carries it.
        diagnostics: non_empty_excerpt(&death.exit.stderr_excerpt)
            .or_else(|| non_empty_excerpt(&death.exit.stdout_excerpt)),
    }
}

/// A daemon that took too long to answer: said as such, and read again at the
/// next poll.
fn no_answer_status(owned: bool) -> DaemonStatus {
    DaemonStatus::Unavailable {
        reason: "The engine daemon did not answer in time. It or this computer may be busy."
            .to_owned(),
        diagnostics: None,
        owned,
    }
}

fn resolution_to_status(error: &ResolutionError) -> DaemonStatus {
    match error {
        ResolutionError::EngineMissing => DaemonStatus::Unavailable {
            reason: "No NeuroBrix engine was found on this computer.".to_owned(),
            diagnostics: None,
            owned: false,
        },
        ResolutionError::Unavailable {
            reason,
            diagnostics,
        } => DaemonStatus::Unavailable {
            reason: reason.clone(),
            diagnostics: diagnostics.clone(),
            owned: false,
        },
        ResolutionError::ContractFailure {
            reason,
            diagnostics,
        } => DaemonStatus::ContractFailure {
            reason: reason.clone(),
            diagnostics: diagnostics.clone(),
            owned: false,
        },
        ResolutionError::Incompatible { engine } => DaemonStatus::Unavailable {
            reason: format!(
                "Engine {engine} is outside the tested range {SUPPORTED_ENGINE_RANGE}."
            ),
            diagnostics: None,
            owned: false,
        },
        ResolutionError::NoServingModule => DaemonStatus::Unavailable {
            reason: "The engine installation cannot serve daemons; its serving module \
                     is unavailable."
                .to_owned(),
            diagnostics: None,
            owned: false,
        },
    }
}

fn resolution_to_failure(error: ResolutionError) -> MutationFailure {
    match error {
        ResolutionError::EngineMissing => MutationFailure::EngineUnavailable {
            message: "No NeuroBrix engine was found on this computer.".to_owned(),
            diagnostics: None,
        },
        ResolutionError::Unavailable {
            reason,
            diagnostics,
        } => MutationFailure::EngineUnavailable {
            message: reason,
            diagnostics,
        },
        ResolutionError::ContractFailure {
            reason,
            diagnostics,
        } => MutationFailure::ContractFailure {
            message: diagnostics
                .map(|detail| format!("{reason} {detail}"))
                .unwrap_or(reason),
        },
        ResolutionError::Incompatible { engine } => MutationFailure::EngineUnavailable {
            message: format!(
                "Engine {engine} is outside the tested range {SUPPORTED_ENGINE_RANGE}."
            ),
            diagnostics: None,
        },
        ResolutionError::NoServingModule => MutationFailure::EngineUnavailable {
            message: "The engine installation cannot serve daemons; its serving module \
                     is unavailable."
                .to_owned(),
            diagnostics: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::process::ProcessOutcome;
    use crate::engine::testing::{
        dead_endpoint, envelope_with, mute_daemon, persistent_fake_daemon, status_body,
        test_timeouts,
    };
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    const EXECUTABLE: &str = "/usr/local/bin/neurobrix";
    const MODEL: &str = "TinyLlama-1.1B-Chat-v1.0";

    /// The info record the fake engine serves, naming the endpoint the
    /// tests control - the schema-2 record shape `info --json` produces
    /// in 0.6.x, with the method names Studio's daemon work requires.
    fn info_stdout(endpoint: &EndpointRecord) -> String {
        serde_json::to_string(&json!({
            "schema": "neurobrix.info/2",
            "engine": "0.8.1",
            "protocol": 1,
            "protocol_range": [1, 1],
            "operations": [
                "generate", "chat", "complete", "template",
                "new_chat", "status", "cancel", "shutdown"
            ],
            "endpoint": serde_json::to_value(endpoint).expect("the endpoint serializes"),
        }))
        .expect("the info record serializes")
    }

    /// A scripted child: alive while the flag is set, exiting with the
    /// given summary when the test clears the flag.
    struct ScriptedChild {
        alive: Arc<AtomicBool>,
        exit: lifecycle::ExitSummary,
        kill_terminates: bool,
    }

    impl OwnedChild for ScriptedChild {
        fn try_wait(&mut self) -> Option<lifecycle::ExitSummary> {
            if self.alive.load(Ordering::Relaxed) {
                None
            } else {
                Some(self.exit.clone())
            }
        }
        fn excerpts(&self) -> (String, String) {
            (
                self.exit.stdout_excerpt.clone(),
                self.exit.stderr_excerpt.clone(),
            )
        }
        fn start_kill(&mut self) -> Result<(), String> {
            if self.kill_terminates {
                self.alive.store(false, Ordering::Relaxed);
                Ok(())
            } else {
                Err("simulated unkillable child".to_owned())
            }
        }
    }

    /// One recorded spawn: the executable, its arguments, and the env pairs
    /// it carried.
    type RecordedSpawn = (PathBuf, Vec<String>, Vec<(String, String)>);

    /// The spawner the tests drive: records the invocation, hands out
    /// children whose death the test scripts through the shared flag.
    struct ScriptedSpawner {
        alive: Arc<AtomicBool>,
        exit: lifecycle::ExitSummary,
        kill_terminates: bool,
        recorded: Mutex<Vec<RecordedSpawn>>,
    }

    impl ScriptedSpawner {
        fn alive_exiting_with(exit: lifecycle::ExitSummary) -> (Arc<Self>, Arc<AtomicBool>) {
            let alive = Arc::new(AtomicBool::new(true));
            (
                Arc::new(Self {
                    alive: Arc::clone(&alive),
                    exit,
                    kill_terminates: true,
                    recorded: Mutex::new(Vec::new()),
                }),
                alive,
            )
        }

        fn always_alive() -> (Arc<Self>, Arc<AtomicBool>) {
            Self::alive_exiting_with(lifecycle::ExitSummary {
                code: Some(0),
                stdout_excerpt: String::new(),
                stderr_excerpt: String::new(),
            })
        }

        fn unkillable() -> (Arc<Self>, Arc<AtomicBool>) {
            let alive = Arc::new(AtomicBool::new(true));
            (
                Arc::new(Self {
                    alive: Arc::clone(&alive),
                    exit: lifecycle::ExitSummary {
                        code: Some(0),
                        stdout_excerpt: String::new(),
                        stderr_excerpt: String::new(),
                    },
                    kill_terminates: false,
                    recorded: Mutex::new(Vec::new()),
                }),
                alive,
            )
        }

        fn dead_on_arrival(exit: lifecycle::ExitSummary) -> Arc<dyn DaemonSpawner> {
            Arc::new(Self {
                alive: Arc::new(AtomicBool::new(false)),
                exit,
                kill_terminates: true,
                recorded: Mutex::new(Vec::new()),
            })
        }

        fn recorded(&self) -> Vec<RecordedSpawn> {
            self.recorded.lock().expect("spawner lock").clone()
        }
    }

    impl DaemonSpawner for ScriptedSpawner {
        fn spawn(
            &self,
            program: &Path,
            args: &[String],
            env: &[(String, String)],
        ) -> Result<Box<dyn OwnedChild>, String> {
            self.recorded.lock().expect("spawner lock").push((
                program.to_owned(),
                args.to_vec(),
                env.to_vec(),
            ));
            Ok(Box::new(ScriptedChild {
                alive: Arc::clone(&self.alive),
                exit: self.exit.clone(),
                kill_terminates: self.kill_terminates,
            }))
        }
    }

    /// A locator answering a fixed path (or none at all).
    struct FixedLocator(Option<PathBuf>);
    impl EngineLocator for FixedLocator {
        fn locate(&self, _name: &str) -> Option<PathBuf> {
            self.0.clone()
        }
    }

    /// The runner serving the fixed info record, recording the env each
    /// probe carried.
    struct InfoRunner {
        stdout: String,
        recorded_env: Mutex<Vec<Vec<(String, String)>>>,
    }

    impl ProcessRunner for InfoRunner {
        fn run(
            &self,
            _program: &Path,
            _args: &[&str],
            env: &[(String, String)],
            _timeout: Duration,
        ) -> Result<ProcessOutcome, ProcessFailure> {
            self.recorded_env
                .lock()
                .expect("runner lock")
                .push(env.to_vec());
            Ok(ProcessOutcome {
                exit_code: Some(0),
                stdout: self.stdout.clone(),
                stderr: String::new(),
            })
        }
    }

    /// A runner that cannot reach the engine at all.
    struct FailingRunner(ProcessFailure);
    impl ProcessRunner for FailingRunner {
        fn run(
            &self,
            _program: &Path,
            _args: &[&str],
            _env: &[(String, String)],
            _timeout: Duration,
        ) -> Result<ProcessOutcome, ProcessFailure> {
            Err(self.0.clone())
        }
    }

    fn fast_config() -> DaemonConfig {
        DaemonConfig {
            transport: test_timeouts(),
            readiness: ReadinessConfig {
                deadline: Duration::from_millis(300),
                pause_between_attempts: Duration::from_millis(20),
            },
            stop: StopConfig {
                exit_deadline: Duration::from_millis(200),
                cleanup_grace: Duration::from_millis(200),
            },
            idle_timeout_secs: 1800,
            info_timeout: Duration::from_secs(5),
        }
    }

    /// For a daemon that is expected to answer: the window only bounds a
    /// wedged test, so a computer under load never decides the outcome.
    fn patient_config() -> DaemonConfig {
        let mut config = fast_config();
        config.readiness.deadline = Duration::from_secs(30);
        config
    }

    fn manager_with(
        cache_dir: &Path,
        endpoint: &EndpointRecord,
        spawner: Arc<dyn DaemonSpawner>,
    ) -> DaemonManager {
        manager_configured(cache_dir, endpoint, spawner, fast_config())
    }

    fn manager_configured(
        cache_dir: &Path,
        endpoint: &EndpointRecord,
        spawner: Arc<dyn DaemonSpawner>,
        config: DaemonConfig,
    ) -> DaemonManager {
        DaemonManager::with_dependencies(
            cache_dir,
            Arc::new(FixedLocator(Some(PathBuf::from(EXECUTABLE)))),
            Arc::new(InfoRunner {
                stdout: info_stdout(endpoint),
                recorded_env: Mutex::new(Vec::new()),
            }),
            spawner,
            config,
        )
    }

    /// A fresh instance directory per test: unique per call, so parallel
    /// tests never wipe each other's instance files.
    fn temp_dir() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir()
            .join("nbx-studio-daemon-tests")
            .join(format!("instance-{}-{}", std::process::id(), id));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// A named-instance endpoint whose port file the tests control: the
    /// real Windows flow, where the port file only appears when the
    /// daemon binds - and where a start can succeed because the pre-spawn
    /// probe finds nothing to dial.
    fn port_file_endpoint(dir: &Path) -> (EndpointRecord, PathBuf) {
        let port_file = dir.join("engine").join("daemon.port");
        (
            EndpointRecord::Tcp {
                address: "127.0.0.1".parse().expect("loopback"),
                port: None,
                port_file: Some(port_file.clone()),
            },
            port_file,
        )
    }

    /// A start whose daemon comes up DURING the readiness window: the
    /// pre-spawn probe finds nothing (the port file does not exist yet),
    /// a child is spawned, and the daemon records its port while the
    /// readiness poll runs. The only honest way a start can succeed
    /// against a live fixture - a daemon answering at probe time is a
    /// conflict, by design.
    async fn start_with_daemon_coming_up(
        manager: Arc<DaemonManager>,
        spawner: &Arc<ScriptedSpawner>,
        port_file: &Path,
    ) -> (
        Result<DaemonStatus, MutationFailure>,
        Arc<Mutex<Vec<serde_json::Value>>>,
    ) {
        let already = spawner.recorded().len();
        let start = tokio::spawn(async move { manager.start(MODEL.to_owned()).await });
        // The probe has passed once the spawn is recorded.
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while spawner.recorded().len() == already {
            assert!(
                std::time::Instant::now() < deadline,
                "the start never spawned a child"
            );
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let (daemon_endpoint, received) =
            persistent_fake_daemon(envelope_with(status_body())).await;
        let EndpointRecord::Tcp {
            port: Some(bound_port),
            ..
        } = daemon_endpoint
        else {
            panic!("the fake daemon reports its bound port");
        };
        std::fs::write(port_file, bound_port.to_string()).expect("write the port file");
        let outcome = start.await.expect("the start task completes");
        (outcome, received)
    }

    #[test]
    fn an_external_probe_reconciles_with_the_phase_after_the_await() {
        // A start that committed while the probe was in flight owns the
        // truth: its daemon is never reported external - the stop control
        // must not vanish behind the race.
        let record: StatusRecord = serde_json::from_value(status_body()).expect("the fixture");
        let model = Some(MODEL.to_owned());
        assert!(matches!(
            external_probe_status(Phase::Idle, false, &model, &record, 1800),
            DaemonStatus::ExternalDaemon { .. }
        ));
        assert_eq!(
            external_probe_status(Phase::Starting, false, &model, &record, 1800),
            DaemonStatus::Starting {
                model: MODEL.to_owned()
            }
        );
        assert_eq!(
            external_probe_status(Phase::Idle, true, &model, &record, 1800),
            DaemonStatus::Starting {
                model: MODEL.to_owned()
            }
        );
        assert_eq!(
            external_probe_status(Phase::Stopping, false, &model, &record, 1800),
            DaemonStatus::Stopping
        );
        match external_probe_status(Phase::Ready, true, &model, &record, 1800) {
            DaemonStatus::Ready { model: m, .. } => assert_eq!(m, MODEL),
            other => panic!("a ready phase classifies its own daemon, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn status_reports_no_daemon_when_nothing_answers() {
        let endpoint = dead_endpoint().await;
        let manager = manager_with(&temp_dir(), &endpoint, always_alive_spawner());
        assert_eq!(
            manager.read_status().await,
            DaemonStatus::Stopped { stale_files: false }
        );
    }

    #[tokio::test]
    async fn status_reports_files_a_dead_daemon_left_behind() {
        let dir = temp_dir();
        // A socket file from a daemon that crashed without cleanup.
        let socket = dir.join("engine").join("daemon.sock");
        std::fs::create_dir_all(socket.parent().expect("a parent")).expect("dir");
        std::fs::write(&socket, b"").expect("write the stale socket");
        let endpoint = dead_endpoint().await;
        let manager = manager_with(&dir, &endpoint, always_alive_spawner());
        assert_eq!(
            manager.read_status().await,
            DaemonStatus::Stopped { stale_files: true }
        );
        let _ = std::fs::remove_file(&socket);
    }

    #[tokio::test]
    async fn a_dispatcher_missing_a_required_operation_is_a_contract_failure() {
        // The method names live on the info record in 0.6.x; a dispatcher
        // that cannot answer the ones Studio calls is refused by name.
        let endpoint = dead_endpoint().await;
        let stdout = serde_json::to_string(&json!({
            "schema": "neurobrix.info/2",
            "engine": "0.8.1",
            "protocol": 1,
            "protocol_range": [1, 1],
            "operations": ["generate", "chat", "status"],
            "endpoint": serde_json::to_value(&endpoint).expect("the endpoint serializes"),
        }))
        .expect("the info record serializes");
        let manager = DaemonManager::with_dependencies(
            &temp_dir(),
            Arc::new(FixedLocator(Some(PathBuf::from(EXECUTABLE)))),
            Arc::new(InfoRunner {
                stdout,
                recorded_env: Mutex::new(Vec::new()),
            }),
            always_alive_spawner(),
            fast_config(),
        );
        match manager.read_status().await {
            DaemonStatus::ContractFailure { reason, .. } => {
                assert!(reason.contains("'shutdown'"), "reason: {reason}");
            }
            other => panic!("expected a contract failure, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_external_daemon_is_reported_with_its_identity_and_never_stopped() {
        let (endpoint, received) = persistent_fake_daemon(envelope_with(status_body())).await;
        let manager = manager_with(&temp_dir(), &endpoint, always_alive_spawner());
        match manager.read_status().await {
            DaemonStatus::ExternalDaemon {
                model,
                engine_version,
                loaded,
                ..
            } => {
                assert_eq!(model, MODEL);
                assert_eq!(engine_version, "0.8.1");
                assert!(loaded);
            }
            other => panic!("expected an external daemon, got {other:?}"),
        }
        // Studio never stops a daemon it does not own.
        assert!(matches!(
            manager.stop().await,
            Err(MutationFailure::NoOwnedDaemon { .. })
        ));
        let requests = received.lock().expect("record lock").clone();
        assert!(
            requests.iter().all(|request| request["method"] == "status"),
            "no shutdown request may ever reach an external daemon"
        );
    }

    #[tokio::test]
    async fn status_is_unavailable_when_the_engine_is_absent() {
        let manager = DaemonManager::with_dependencies(
            &temp_dir(),
            Arc::new(FixedLocator(None)),
            Arc::new(FailingRunner(ProcessFailure::Spawn(String::new()))),
            always_alive_spawner(),
            fast_config(),
        );
        match manager.read_status().await {
            DaemonStatus::Unavailable { reason, .. } => {
                assert!(reason.contains("No NeuroBrix engine"), "reason: {reason}")
            }
            other => panic!("expected unavailable, got {other:?}"),
        }
        assert!(matches!(
            manager.start(MODEL.to_owned()).await,
            Err(MutationFailure::EngineUnavailable { .. })
        ));
    }

    #[tokio::test]
    async fn status_is_unavailable_when_the_engine_does_not_respond() {
        let manager = DaemonManager::with_dependencies(
            &temp_dir(),
            Arc::new(FixedLocator(Some(PathBuf::from(EXECUTABLE)))),
            Arc::new(FailingRunner(ProcessFailure::Timeout {
                stderr: String::new(),
            })),
            always_alive_spawner(),
            fast_config(),
        );
        match manager.read_status().await {
            DaemonStatus::Unavailable { reason, .. } => {
                assert!(reason.contains("did not respond"), "reason: {reason}")
            }
            other => panic!("expected unavailable, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn start_serves_the_argument_array_and_names_the_instance() {
        let dir = temp_dir();
        let (endpoint, port_file) = port_file_endpoint(&dir);
        let (spawner, _) = ScriptedSpawner::always_alive();
        let runner = Arc::new(InfoRunner {
            stdout: info_stdout(&endpoint),
            recorded_env: Mutex::new(Vec::new()),
        });
        let manager = Arc::new(DaemonManager::with_dependencies(
            &dir,
            Arc::new(FixedLocator(Some(PathBuf::from(EXECUTABLE)))),
            Arc::clone(&runner) as Arc<dyn ProcessRunner>,
            managed(&spawner),
            patient_config(),
        ));
        let (status, _) =
            start_with_daemon_coming_up(Arc::clone(&manager), &spawner, &port_file).await;
        let status = status.expect("the daemon came up and answered the handshake");
        match status {
            DaemonStatus::Ready {
                model,
                engine_version,
                protocol_version,
                idle_timeout_secs,
                ..
            } => {
                assert_eq!(model, MODEL);
                assert_eq!(engine_version, "0.8.1");
                assert_eq!(protocol_version, 1);
                assert_eq!(idle_timeout_secs, 1800);
            }
            other => panic!("expected a ready daemon, got {other:?}"),
        }
        let recorded = spawner.recorded();
        assert_eq!(recorded.len(), 1);
        let (program, args, env) = &recorded[0];
        assert_eq!(program, Path::new(EXECUTABLE));
        assert_eq!(
            args,
            &vec![
                "serve".to_owned(),
                "--model".to_owned(),
                MODEL.to_owned(),
                "--foreground".to_owned(),
                "--timeout".to_owned(),
                "1800".to_owned(),
            ]
        );
        let socket = dir.join("engine").join("daemon.sock");
        assert_eq!(
            env,
            &vec![(
                "NBX_SOCKET_PATH".to_owned(),
                socket.to_string_lossy().into_owned()
            )]
        );
        // The endpoint probe carried the same instance env.
        let probes = runner.recorded_env.lock().expect("runner lock").clone();
        assert!(
            probes.iter().any(|env| env.iter().any(
                |(key, value)| key == "NBX_SOCKET_PATH" && Path::new(value) == socket.as_path()
            )),
            "the info probe names the Studio instance"
        );
    }

    #[tokio::test]
    async fn start_refuses_a_daemon_someone_else_left_running() {
        let (endpoint, _) = persistent_fake_daemon(envelope_with(status_body())).await;
        let (spawner, _) = ScriptedSpawner::always_alive();
        let manager = manager_with(&temp_dir(), &endpoint, managed(&spawner));
        match manager.start(MODEL.to_owned()).await {
            Err(MutationFailure::Conflict { engine_version, .. }) => {
                assert_eq!(engine_version.as_deref(), Some("0.8.1"));
            }
            other => panic!("expected a conflict, got {other:?}"),
        }
        assert!(
            spawner.recorded().is_empty(),
            "a conflict never spawns a second daemon"
        );
    }

    #[tokio::test]
    async fn start_rejects_duplicate_submissions() {
        let endpoint = dead_endpoint().await;
        let (spawner, _) = ScriptedSpawner::always_alive();
        let manager = manager_with(&temp_dir(), &endpoint, managed(&spawner));
        assert!(matches!(
            manager.start(MODEL.to_owned()).await,
            Err(MutationFailure::ReadinessTimeout { .. })
        ));
        assert!(matches!(
            manager.start(MODEL.to_owned()).await,
            Err(MutationFailure::DuplicateSubmission { .. })
        ));
        assert_eq!(spawner.recorded().len(), 1, "only one child was spawned");
    }

    #[tokio::test]
    async fn start_surfaces_a_load_failure_with_the_engines_diagnostics() {
        let endpoint = dead_endpoint().await;
        let spawner = ScriptedSpawner::dead_on_arrival(lifecycle::ExitSummary {
            code: Some(1),
            stdout_excerpt: "[Serve] Loading model...".to_owned(),
            stderr_excerpt: "RuntimeError: CUDA out of memory".to_owned(),
        });
        let manager = manager_with(&temp_dir(), &endpoint, spawner);
        match manager.start(MODEL.to_owned()).await {
            Err(MutationFailure::LoadFailed {
                exit_code,
                diagnostics,
                ..
            }) => {
                assert_eq!(exit_code, Some(1));
                assert!(
                    diagnostics.as_deref().unwrap_or_default().contains("CUDA"),
                    "the engine's own diagnostics are surfaced"
                );
            }
            other => panic!("expected a load failure, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_readiness_timeout_keeps_the_owned_daemon_and_a_later_read_finds_it_ready() {
        let dir = temp_dir();
        // A named instance whose port file does not exist yet: nothing to
        // dial, like a Windows instance whose daemon has not bound.
        let port_file = dir.join("engine").join("daemon.port");
        let endpoint = EndpointRecord::Tcp {
            address: "127.0.0.1".parse().expect("loopback"),
            port: None,
            port_file: Some(port_file.clone()),
        };
        let (spawner, _) = ScriptedSpawner::always_alive();
        let manager = manager_with(&dir, &endpoint, managed(&spawner));
        assert!(matches!(
            manager.start(MODEL.to_owned()).await,
            Err(MutationFailure::ReadinessTimeout { .. })
        ));
        // The daemon comes up and records its port where its clients read
        // it - the read resolves the endpoint fresh and finds it ready.
        let (daemon_endpoint, _) = persistent_fake_daemon(envelope_with(status_body())).await;
        let EndpointRecord::Tcp {
            port: Some(bound_port),
            ..
        } = daemon_endpoint
        else {
            panic!("the fake daemon reports its bound port");
        };
        std::fs::write(&port_file, bound_port.to_string()).expect("write the port file");
        match manager.read_status().await {
            DaemonStatus::Ready { model, .. } => assert_eq!(model, MODEL),
            other => panic!("the read finds the daemon ready, got {other:?}"),
        }
        assert_eq!(spawner.recorded().len(), 1, "no second child was spawned");
    }

    #[tokio::test]
    async fn a_daemon_answering_what_studio_refuses_is_reported_not_hidden() {
        let mut body = status_body();
        body["protocol"] = json!(2);
        let (endpoint, _) = persistent_fake_daemon(envelope_with(body)).await;
        let (spawner, _) = ScriptedSpawner::always_alive();
        let manager =
            manager_configured(&temp_dir(), &endpoint, managed(&spawner), patient_config());
        assert!(matches!(
            manager.start(MODEL.to_owned()).await,
            Err(MutationFailure::ContractFailure { .. })
        ));
        // The refused daemon is still owned and starting, and reads say why
        // - a probe that FAILED is the answer it gave, never "starting".
        match manager.read_status().await {
            DaemonStatus::ContractFailure { reason, .. } => {
                assert!(reason.contains("protocol"), "reason: {reason}");
            }
            other => panic!("expected the refusal to be reported, got {other:?}"),
        }
    }

    /// The instance of a daemon that takes connections and never answers.
    async fn mute_config() -> (EndpointRecord, DaemonConfig) {
        let mut config = fast_config();
        config.transport.read = Duration::from_millis(100);
        (mute_daemon().await, config)
    }

    #[tokio::test]
    async fn a_start_not_answered_in_time_is_still_starting_never_refused() {
        let (endpoint, config) = mute_config().await;
        let (spawner, _) = ScriptedSpawner::always_alive();
        let manager = manager_configured(&temp_dir(), &endpoint, managed(&spawner), config);
        assert!(matches!(
            manager.start(MODEL.to_owned()).await,
            Err(MutationFailure::ReadinessTimeout { .. })
        ));
        assert!(matches!(
            manager.read_status().await,
            DaemonStatus::Starting { .. }
        ));
    }

    #[tokio::test]
    async fn a_ready_daemon_not_answering_in_time_is_busy_and_can_still_be_stopped() {
        let (endpoint, config) = mute_config().await;
        let (spawner, alive) = ScriptedSpawner::always_alive();
        let manager = manager_configured(&temp_dir(), &endpoint, managed(&spawner), config);
        let _ = manager.start(MODEL.to_owned()).await;
        // It answered once, and is busy since.
        manager.lock_core().phase = Phase::Ready;
        match manager.read_status().await {
            DaemonStatus::Unavailable { reason, owned, .. } => {
                assert!(reason.contains("did not answer in time"), "{reason}");
                assert!(owned, "its Stop stays offered");
            }
            other => panic!("no answer in time is not a refusal, got {other:?}"),
        }
        assert!(alive.load(Ordering::Relaxed), "a slow daemon is left alone");
    }

    #[tokio::test]
    async fn a_daemon_that_dies_during_an_unanswered_read_is_said_dead_not_busy() {
        let (endpoint, config) = mute_config().await;
        let (spawner, alive) = ScriptedSpawner::alive_exiting_with(lifecycle::ExitSummary {
            code: Some(137),
            stdout_excerpt: String::new(),
            stderr_excerpt: "Killed".to_owned(),
        });
        let manager = manager_configured(&temp_dir(), &endpoint, managed(&spawner), config);
        let _ = manager.start(MODEL.to_owned()).await;
        manager.lock_core().phase = Phase::Ready;
        // The read finds it alive and asks; it dies while the answer is awaited.
        let (status, ()) = tokio::join!(manager.read_status(), async {
            alive.store(false, Ordering::Relaxed);
        });
        match status {
            DaemonStatus::Died {
                exit_code,
                diagnostics,
                ..
            } => {
                assert_eq!(exit_code, Some(137));
                assert_eq!(diagnostics.as_deref(), Some("Killed"));
            }
            other => panic!("a dead daemon is not {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_external_daemon_not_answering_in_time_breaks_no_contract() {
        let (endpoint, config) = mute_config().await;
        let manager = manager_configured(&temp_dir(), &endpoint, always_alive_spawner(), config);
        match manager.read_status().await {
            DaemonStatus::Unavailable { reason, owned, .. } => {
                assert!(reason.contains("did not answer in time"), "{reason}");
                assert!(!owned, "Studio stops only what it started");
            }
            other => panic!("no answer in time is not a refusal, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_unexpected_death_is_an_explicit_state_until_the_next_start() {
        let (spawner, alive) = ScriptedSpawner::alive_exiting_with(lifecycle::ExitSummary {
            code: Some(1),
            stdout_excerpt: String::new(),
            stderr_excerpt: "Traceback (most recent call last):".to_owned(),
        });
        let dir = temp_dir();
        let (endpoint, port_file) = port_file_endpoint(&dir);
        let manager = Arc::new(manager_configured(
            &dir,
            &endpoint,
            managed(&spawner),
            patient_config(),
        ));
        let (status, _) =
            start_with_daemon_coming_up(Arc::clone(&manager), &spawner, &port_file).await;
        let status = status.expect("the daemon came up and answered the handshake");
        assert!(matches!(status, DaemonStatus::Ready { .. }));
        alive.store(false, Ordering::Relaxed); // the daemon crashes
                                               // and its instance files go with it, as the engine's cleanup does
        let _ = std::fs::remove_file(&port_file);
        match manager.read_status().await {
            DaemonStatus::Died {
                expected,
                exit_code,
                diagnostics,
                ..
            } => {
                assert!(!expected, "a crash is never an expected death");
                assert_eq!(exit_code, Some(1));
                assert!(diagnostics.is_some(), "the stderr excerpt is reported");
            }
            other => panic!("expected the death to be reported, got {other:?}"),
        }
        // A start after the confirmed death proceeds - the record does not
        // block it. (The scripted child is made alive again first.)
        alive.store(true, Ordering::Relaxed);
        let (status, _) =
            start_with_daemon_coming_up(Arc::clone(&manager), &spawner, &port_file).await;
        assert!(matches!(status, Ok(DaemonStatus::Ready { .. })));
        assert_eq!(spawner.recorded().len(), 2, "a fresh start was spawned");
    }

    #[tokio::test]
    async fn an_idle_timeout_death_is_expected_with_the_invocations_timeout() {
        let dir = temp_dir();
        let (endpoint, port_file) = port_file_endpoint(&dir);
        let (spawner, alive) = ScriptedSpawner::alive_exiting_with(lifecycle::ExitSummary {
            code: Some(0),
            stdout_excerpt: "[Daemon] Idle timeout (1800s) - shutting down".to_owned(),
            stderr_excerpt: String::new(),
        });
        let manager = Arc::new(manager_configured(
            &dir,
            &endpoint,
            managed(&spawner),
            patient_config(),
        ));
        let (status, _) =
            start_with_daemon_coming_up(Arc::clone(&manager), &spawner, &port_file).await;
        let status = status.expect("the daemon came up and answered the handshake");
        assert!(matches!(status, DaemonStatus::Ready { .. }));
        alive.store(false, Ordering::Relaxed); // the daemon idles out
        let _ = std::fs::remove_file(&port_file);
        match manager.read_status().await {
            DaemonStatus::Died {
                expected,
                idle_timeout_secs,
                ..
            } => {
                assert!(expected, "an idle timeout is an expected death");
                assert_eq!(
                    idle_timeout_secs,
                    Some(1800),
                    "the timeout comes from the invocation, not a constant"
                );
            }
            other => panic!("expected the idle death, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_live_owned_daemon_stops_through_the_shutdown_request() {
        // The full confirmed path with a LIVE child: the daemon is alive
        // when the stop begins, exits when the engine's shutdown method
        // reaches it, and its instance file is cleaned - the pre-dead
        // fixture covers only the exit-first branch of the same flow.
        let dir = temp_dir();
        let (endpoint, port_file) = port_file_endpoint(&dir);
        let (spawner, alive) = ScriptedSpawner::always_alive();
        let mut config = patient_config();
        // The watcher below ends the child: a computer under load may be
        // slow to run it, and the fallback kill must not come first.
        config.stop.exit_deadline = Duration::from_secs(30);
        let manager = Arc::new(manager_configured(
            &dir,
            &endpoint,
            managed(&spawner),
            config,
        ));
        let (status, received) =
            start_with_daemon_coming_up(Arc::clone(&manager), &spawner, &port_file).await;
        let status = status.expect("the daemon came up and answered the handshake");
        assert!(matches!(status, DaemonStatus::Ready { .. }));

        // A watcher standing in for the daemon's own shutdown handling:
        // when the engine method is called, the child exits and its
        // instance file is cleaned, as a real daemon's exit does.
        let watcher = {
            let received = Arc::clone(&received);
            let alive = Arc::clone(&alive);
            let port_file = port_file.clone();
            tokio::spawn(async move {
                let deadline = Instant::now() + Duration::from_secs(30);
                loop {
                    let requests = received.lock().expect("record lock").clone();
                    if requests
                        .iter()
                        .any(|request| request["method"] == "shutdown")
                    {
                        alive.store(false, Ordering::Relaxed);
                        let _ = std::fs::remove_file(&port_file);
                        return;
                    }
                    if Instant::now() >= deadline {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
        };

        assert_eq!(
            manager.stop().await,
            Ok(DaemonStatus::Stopped { stale_files: false })
        );
        let _ = watcher.await;
        let requests = received.lock().expect("record lock").clone();
        assert!(
            requests
                .iter()
                .any(|request| request["method"] == "shutdown"),
            "the stop used the engine's shutdown method"
        );
    }

    #[tokio::test]
    async fn stop_confirms_an_owned_daemon() {
        let dir = temp_dir();
        let (endpoint, port_file) = port_file_endpoint(&dir);
        let (spawner, alive) = ScriptedSpawner::always_alive();
        let manager = Arc::new(manager_configured(
            &dir,
            &endpoint,
            managed(&spawner),
            patient_config(),
        ));
        let (status, _) =
            start_with_daemon_coming_up(Arc::clone(&manager), &spawner, &port_file).await;
        let status = status.expect("the daemon came up and answered the handshake");
        assert!(matches!(status, DaemonStatus::Ready { .. }));
        alive.store(false, Ordering::Relaxed); // it exits when Studio stops it
                                               // and cleans its instance files, as a confirmed stop requires
        let _ = std::fs::remove_file(&port_file);
        assert_eq!(
            manager.stop().await,
            Ok(DaemonStatus::Stopped { stale_files: false })
        );
        assert_eq!(
            manager.read_status().await,
            DaemonStatus::Stopped { stale_files: false }
        );
    }

    #[tokio::test]
    async fn a_stop_timeout_is_not_stopped_and_the_daemon_stays_ready() {
        let dir = temp_dir();
        let (endpoint, port_file) = port_file_endpoint(&dir);
        // An unkillable child cannot be stopped even after fallback termination.
        let (spawner, alive) = ScriptedSpawner::unkillable();
        let manager = Arc::new(manager_configured(
            &dir,
            &endpoint,
            managed(&spawner),
            patient_config(),
        ));
        let (status, received) =
            start_with_daemon_coming_up(Arc::clone(&manager), &spawner, &port_file).await;
        let status = status.expect("the daemon came up and answered the handshake");
        assert!(matches!(status, DaemonStatus::Ready { .. }));
        match manager.stop().await {
            Err(MutationFailure::StopFailed { message }) => {
                assert!(message.contains("did not stop"), "message: {message}")
            }
            other => panic!("an unkillable stop timeout is never 'stopped', got {other:?}"),
        }
        assert!(alive.load(Ordering::Relaxed));
        match manager.read_status().await {
            DaemonStatus::Ready { model, .. } => assert_eq!(model, MODEL),
            other => panic!("the daemon stays owned and ready, got {other:?}"),
        }
        // The shutdown request did reach the engine method.
        let requests = received.lock().expect("record lock").clone();
        assert!(
            requests
                .iter()
                .any(|request| request["method"] == "shutdown"),
            "the stop used the engine's shutdown method"
        );
    }

    #[tokio::test]
    async fn stopping_a_still_starting_daemon_attempts_the_stop_and_reports_the_refusal() {
        // Nothing answers on the instance and the child is unkillable: the
        // failure is reported honestly and the child stays owned and starting.
        let endpoint = dead_endpoint().await;
        let (spawner, _) = ScriptedSpawner::unkillable();
        let manager = manager_with(&temp_dir(), &endpoint, managed(&spawner));
        assert!(matches!(
            manager.start(MODEL.to_owned()).await,
            Err(MutationFailure::ReadinessTimeout { .. })
        ));
        match manager.stop().await {
            Err(MutationFailure::StopFailed { message }) => {
                assert!(
                    message.contains("shutdown request failed"),
                    "message: {message}"
                );
            }
            other => panic!("expected the honest refusal, got {other:?}"),
        }
        match manager.read_status().await {
            DaemonStatus::Starting { model } => assert_eq!(model, MODEL),
            other => panic!("the child stays owned and starting, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn stopping_a_starting_daemon_that_has_bound_sends_the_shutdown() {
        // The readiness window passed with nothing to dial; the daemon
        // binds afterwards - the slow-start recovery path: the attempted
        // stop reaches the engine method, and falls back to forced kill
        // if the child ignores the graceful shutdown request.
        let dir = temp_dir();
        let (endpoint, port_file) = port_file_endpoint(&dir);
        let (spawner, alive) = ScriptedSpawner::always_alive();
        let manager = manager_with(&dir, &endpoint, managed(&spawner));
        assert!(matches!(
            manager.start(MODEL.to_owned()).await,
            Err(MutationFailure::ReadinessTimeout { .. })
        ));
        // The daemon binds late: the port file now names a live one.
        let (daemon_endpoint, received) =
            persistent_fake_daemon(envelope_with(status_body())).await;
        let EndpointRecord::Tcp {
            port: Some(bound_port),
            ..
        } = daemon_endpoint
        else {
            panic!("the fake daemon reports its bound port")
        };
        std::fs::write(&port_file, bound_port.to_string()).expect("write the port file");
        // Graceful shutdown is sent first; when the child ignores it, fallback
        // kill terminates and reaps the owned child instead of stranding it.
        assert!(matches!(
            manager.stop().await,
            Ok(DaemonStatus::Stopped { .. })
        ));
        assert!(!alive.load(Ordering::Relaxed));
        let requests = received.lock().expect("record lock").clone();
        assert!(
            requests
                .iter()
                .any(|request| request["method"] == "shutdown"),
            "the attempted stop reached the engine's shutdown method"
        );
        // The fake listener is still bound externally, so status now reports ExternalDaemon.
        match manager.read_status().await {
            DaemonStatus::ExternalDaemon { model, .. } => assert_eq!(model, MODEL),
            other => panic!("expected ExternalDaemon after owned child was killed, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn stopping_a_starting_daemon_that_already_died_reports_the_death() {
        let endpoint = dead_endpoint().await;
        let (spawner, alive) = ScriptedSpawner::always_alive();
        let manager = manager_with(&temp_dir(), &endpoint, managed(&spawner));
        assert!(matches!(
            manager.start(MODEL.to_owned()).await,
            Err(MutationFailure::ReadinessTimeout { .. })
        ));
        alive.store(false, Ordering::Relaxed); // it died before coming up
        match manager.stop().await {
            Ok(DaemonStatus::Died { .. }) => {
                // its own classified state - not a stop, not a guess
            }
            other => panic!("expected the death, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_stale_status_read_cannot_promote_a_replacement_starting_child() {
        let endpoint = dead_endpoint().await;
        let manager = manager_with(&temp_dir(), &endpoint, always_alive_spawner());

        // Child #1 times out readiness and stays owned in Phase::Starting.
        assert!(matches!(
            manager.start(MODEL.to_owned()).await,
            Err(MutationFailure::ReadinessTimeout { .. })
        ));
        let first_snapshot = manager.reap_and_snapshot();
        assert_eq!(first_snapshot.phase, Phase::Starting);
        assert!(first_snapshot.has_child);

        // Simulate child #1 exiting and being replaced by child #2 in
        // Phase::Starting (e.g. a refused replacement start).
        {
            let mut core = manager.lock_core();
            core.generation += 1;
            core.phase = Phase::Starting;
        }

        // A stale status read from child #1's generation must NOT promote
        // child #2 to Phase::Ready.
        assert!(!manager.flip_starting_to_ready(first_snapshot.generation));
        let after = manager.reap_and_snapshot();
        assert_eq!(after.phase, Phase::Starting);
        assert_ne!(after.generation, first_snapshot.generation);
    }

    #[tokio::test]
    async fn contract_failure_carries_ownership_for_owned_vs_unowned_daemons() {
        let mut bad_body = status_body();
        bad_body["protocol"] = json!(2);
        let (endpoint, _) = persistent_fake_daemon(envelope_with(bad_body)).await;

        // Unowned (Idle) daemon breaking the contract -> owned: false.
        let unowned_manager = manager_with(&temp_dir(), &endpoint, always_alive_spawner());
        match unowned_manager.read_status().await {
            DaemonStatus::ContractFailure { owned, .. } => assert!(!owned),
            other => panic!("expected unowned ContractFailure, got {other:?}"),
        }

        // Owned child whose start was refused -> stays owned, so reads
        // report ContractFailure with owned: true so the UI keeps Stop.
        let owned_manager = manager_with(&temp_dir(), &endpoint, always_alive_spawner());
        assert!(matches!(
            owned_manager.start(MODEL.to_owned()).await,
            Err(MutationFailure::ContractFailure { .. })
        ));
        match owned_manager.read_status().await {
            DaemonStatus::ContractFailure { owned, .. } => assert!(owned),
            other => panic!("expected owned ContractFailure, got {other:?}"),
        }
    }

    /// The spawner as its trait object, for manager construction; the
    /// concrete arc stays with the test for its recorded calls.
    fn managed(spawner: &Arc<ScriptedSpawner>) -> Arc<dyn DaemonSpawner> {
        spawner.clone()
    }

    fn always_alive_spawner() -> Arc<dyn DaemonSpawner> {
        let (spawner, _) = ScriptedSpawner::always_alive();
        spawner
    }

    /// Drop guard for a test-spawned native daemon child: terminates and
    /// reaps the process if the test panics or times out before graceful
    /// cleanup completes.
    struct NativeChildGuard {
        child: Option<std::process::Child>,
    }

    impl NativeChildGuard {
        fn new(child: std::process::Child) -> Self {
            Self { child: Some(child) }
        }

        fn try_wait(&mut self) -> Option<std::process::ExitStatus> {
            self.child.as_mut()?.try_wait().ok().flatten()
        }

        fn disarm(&mut self) {
            self.child = None;
        }
    }

    impl Drop for NativeChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    /// Derive the transport label from the resolved endpoint so native
    /// verification records the actual transport on every platform.
    fn native_transport_label(manager: &DaemonManager) -> &'static str {
        match manager.endpoint.lock().expect("endpoint lock").as_ref() {
            Some(EndpointRecord::Unix { .. }) => "unix socket",
            Some(EndpointRecord::Tcp { .. }) => "loopback TCP",
            None if cfg!(unix) => "unix socket",
            None => "loopback TCP",
        }
    }

    // ------------------------------------------------------------------
    // Native verification against a real engine - issue #15's recorded
    // evidence layer. Ignored in every normal run: these need the
    // engine's CLI on PATH and a model its cache can plan. Run:
    //
    //     PATH=<engine venv>/bin:$PATH cargo test --manifest-path \
    //       src-tauri/Cargo.toml -- --ignored --nocapture
    //
    // Fake-transport coverage lives with the fakes above; this section
    // is real-engine evidence only, and prints exactly what the issue
    // asks to record: engine version, protocol version, OS,
    // architecture, transport.

    /// The model the native run serves; any model the engine can plan.
    fn native_model() -> String {
        std::env::var("NBX_NATIVE_MODEL").unwrap_or_else(|_| "TinyLlama-1.1B-Chat-v1.0".to_owned())
    }

    /// The hardware profile a TERMINAL actor chooses. A terminal user
    /// may pass one; Studio's owned start passes none and takes the
    /// engine's auto-detection - so the external test exercises a real
    /// ready daemon while the owned test exercises whichever branch the
    /// machine's hardware allows.
    fn native_hardware() -> String {
        std::env::var("NBX_NATIVE_HARDWARE").unwrap_or_else(|_| "cpu-only-x86".to_owned())
    }

    #[tokio::test]
    #[ignore = "real-engine evidence: needs the engine CLI on PATH and a model it can plan"]
    async fn native_a_terminal_daemon_is_external_reported_and_never_stopped() {
        let model = native_model();
        let hardware = native_hardware();
        let instance = temp_dir();
        let socket = instance.join("engine").join("daemon.sock");
        std::fs::create_dir_all(socket.parent().expect("a parent")).expect("instance dir");

        // The terminal actor: the public CLI with the instance env - the
        // command a user runs, with its own hardware choice. Wrapped in a
        // Drop guard so a panic or timeout terminates and reaps the child.
        let mut terminal = NativeChildGuard::new(
            crate::engine::process::hidden_command("neurobrix")
                .args([
                    "serve",
                    "--model",
                    &model,
                    "--hardware",
                    &hardware,
                    "--foreground",
                ])
                .env("NBX_SOCKET_PATH", socket.to_string_lossy().as_ref())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("the engine CLI is on PATH for the native run"),
        );

        let manager = DaemonManager::new(&instance);
        // The daemon loads in its own time; the read reports it external,
        // through the handshake, with its identity.
        let deadline = Instant::now() + Duration::from_secs(600);
        let external = loop {
            if let Some(exit) = terminal.try_wait() {
                terminal.disarm();
                panic!("the terminal daemon exited before serving: {exit:?}");
            }
            match manager.read_status().await {
                status @ DaemonStatus::ExternalDaemon { .. } => break status,
                other => {
                    assert!(
                        Instant::now() < deadline,
                        "the terminal daemon never answered; last status: {other:?}"
                    );
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
        };
        let DaemonStatus::ExternalDaemon {
            model: serving,
            engine_version,
            protocol_version,
            ..
        } = &external
        else {
            unreachable!("the match above binds an external daemon")
        };
        let transport = native_transport_label(&manager);
        println!(
            "native evidence [external daemon]: engine {engine_version}, protocol \
             {protocol_version}, {} {}, {transport} - reported external with its identity",
            std::env::consts::OS,
            std::env::consts::ARCH,
        );
        assert_eq!(
            *serving, model,
            "the external daemon reports the model it serves"
        );

        // Studio never stops a daemon it does not own.
        assert!(matches!(
            manager.stop().await,
            Err(MutationFailure::NoOwnedDaemon { .. })
        ));
        // It is still running and still reported.
        assert!(matches!(
            manager.read_status().await,
            DaemonStatus::ExternalDaemon { .. }
        ));

        // Cleanup: the terminal actor stops its own daemon, then it exits.
        let _ = crate::engine::process::hidden_command("neurobrix")
            .arg("stop")
            .env("NBX_SOCKET_PATH", socket.to_string_lossy().as_ref())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if terminal.try_wait().is_some() {
                terminal.disarm();
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the terminal daemon did not stop"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    #[tokio::test]
    async fn start_refuses_model_ids_starting_with_dash() {
        let endpoint = dead_endpoint().await;
        let manager = manager_with(&temp_dir(), &endpoint, always_alive_spawner());
        match manager.start("--evil-flag".to_owned()).await {
            Err(MutationFailure::Spawn { message, .. }) => {
                assert!(message.contains("--evil-flag"), "message: {message}");
            }
            other => panic!("expected Spawn refusal for leading-dash model, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn stop_owned_sync_cleans_up_owned_child_on_exit() {
        let endpoint = dead_endpoint().await;
        let (spawner, alive) = ScriptedSpawner::always_alive();
        let manager = manager_with(&temp_dir(), &endpoint, managed(&spawner));
        // Timed-out start leaves the owned child in Phase::Starting.
        assert!(matches!(
            manager.start(MODEL.to_owned()).await,
            Err(MutationFailure::ReadinessTimeout { .. })
        ));
        assert!(alive.load(Ordering::Relaxed));
        manager.stop_owned_sync();
        assert!(
            !alive.load(Ordering::Relaxed),
            "stop_owned_sync must kill and reap the owned child on exit"
        );
        assert_eq!(
            manager.read_status().await,
            DaemonStatus::Stopped { stale_files: false }
        );
    }

    #[tokio::test]
    async fn stop_kills_and_reaps_unreachable_wedged_owned_child() {
        let endpoint = dead_endpoint().await;
        let (spawner, alive) = ScriptedSpawner::always_alive();
        let manager = manager_with(&temp_dir(), &endpoint, managed(&spawner));
        assert!(matches!(
            manager.start(MODEL.to_owned()).await,
            Err(MutationFailure::ReadinessTimeout { .. })
        ));
        assert!(alive.load(Ordering::Relaxed));
        let stopped = manager
            .stop()
            .await
            .expect("unreachable wedged child must be force-killed rather than stranded");
        assert_eq!(stopped, DaemonStatus::Stopped { stale_files: false });
        assert!(!alive.load(Ordering::Relaxed));
    }

    #[tokio::test]
    async fn stop_reports_failure_only_when_forced_kill_also_fails() {
        let endpoint = dead_endpoint().await;
        let (spawner, _alive) = ScriptedSpawner::unkillable();
        let manager = manager_with(&temp_dir(), &endpoint, managed(&spawner));
        assert!(matches!(
            manager.start(MODEL.to_owned()).await,
            Err(MutationFailure::ReadinessTimeout { .. })
        ));
        assert!(matches!(
            manager.stop().await,
            Err(MutationFailure::StopFailed { .. })
        ));
    }

    #[tokio::test]
    async fn stop_owned_sync_kills_in_flight_child_during_start_readiness() {
        let endpoint = dead_endpoint().await;
        let (spawner, alive) = ScriptedSpawner::always_alive();
        let mut config = fast_config();
        config.transport.connect = Duration::from_millis(200);
        config.readiness.deadline = Duration::from_secs(15);
        let manager = Arc::new(DaemonManager::with_dependencies(
            &temp_dir(),
            Arc::new(FixedLocator(Some(PathBuf::from(EXECUTABLE)))),
            Arc::new(InfoRunner {
                stdout: info_stdout(&endpoint),
                recorded_env: Mutex::new(Vec::new()),
            }),
            managed(&spawner),
            config,
        ));
        let starter = Arc::clone(&manager);
        let handle = tokio::spawn(async move { starter.start(MODEL.to_owned()).await });
        // Wait until the child is spawned and registered in-flight.
        let wait_deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < wait_deadline {
            if manager.lock_core().in_flight_child.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            manager.lock_core().in_flight_child.is_some(),
            "expected in_flight_child during start readiness"
        );
        assert!(alive.load(Ordering::Relaxed));

        // Exit cleanup fires while start_claimed is still polling readiness.
        manager.stop_owned_sync();
        assert!(
            !alive.load(Ordering::Relaxed),
            "in-flight child must be killed and reaped on stop_owned_sync"
        );
        assert!(handle.await.expect("start task joins").is_err());
    }

    #[tokio::test]
    #[ignore = "real-engine evidence: needs the engine CLI on PATH; exercises the load-failure branch on machines whose hardware the engine cannot plan"]
    async fn native_an_owned_start_is_ready_or_reports_the_engines_diagnostics() {
        let model = native_model();
        let instance = temp_dir();
        let manager = DaemonManager::new(&instance);

        // The owned start passes no --hardware: the engine is the
        // authority, so this is the production path. Either outcome is
        // the contract: readiness when the machine can plan the model,
        // or the engine's own refusal surfaced with its diagnostics.
        match manager.start(model.clone()).await {
            Ok(DaemonStatus::Ready {
                engine_version,
                protocol_version,
                model: serving,
                ..
            }) => {
                let transport = native_transport_label(&manager);
                println!(
                    "native evidence [owned start, ready branch]: engine \
                     {engine_version}, protocol {protocol_version}, {} {}, {transport}",
                    std::env::consts::OS,
                    std::env::consts::ARCH,
                );
                assert_eq!(serving, model);
                // The full success path: a status read, a confirmed stop,
                // and instance files cleaned.
                match manager.read_status().await {
                    DaemonStatus::Ready { model: m, .. } => assert_eq!(m, model),
                    other => panic!("the status read lost the daemon: {other:?}"),
                }
                match manager.stop().await {
                    Ok(DaemonStatus::Stopped { stale_files: false }) => {}
                    other => panic!("the confirmed stop did not report stopped: {other:?}"),
                }
                for name in ["daemon.sock", "daemon.pid", "daemon.port"] {
                    assert!(
                        !instance.join("engine").join(name).exists(),
                        "the {name} file remains after a confirmed stop"
                    );
                }
                println!("native evidence [owned stop]: confirmed exit and instance-file cleanup");
            }
            Err(MutationFailure::LoadFailed {
                exit_code,
                diagnostics,
                ..
            }) => {
                // The engine's own refusal - surfaced, not swallowed.
                let exit = exit_code.expect("the child's exit code is reported");
                let diagnostics = diagnostics.expect("the engine's diagnostics are surfaced");
                println!(
                    "native evidence [owned start, load-failure branch]: exit {exit}, \
                     the engine's own diagnostics: {diagnostics}"
                );
                assert!(!diagnostics.is_empty());
            }
            other => {
                panic!("an owned start is ready or reports the engine's diagnostics, got {other:?}")
            }
        }
    }
}

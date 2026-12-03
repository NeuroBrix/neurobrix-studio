import {
  type DaemonStatus,
  getDaemonStatus,
  startOwnedDaemon,
  stopOwnedDaemon,
  toMutationFailure,
} from "#lib/services/daemon.js";
import { normalizeTerminalOutput } from "#lib/utils/terminal-output.js";

/** The lifecycle the UI renders, derived from the manager's status —
 * never invented. A died daemon is an expected stop (the idle timeout or
 * an external stop) or a failure (a crash); an engine that cannot answer
 * is a failure with its reason. */
export type DaemonLifecycleState =
  | "stopped"
  | "starting"
  | "ready"
  | "stopping"
  | "failed"
  | "external_daemon";

/**
 * The Workspace panel's view of the daemon: reads poll, mutations are
 * explicit user actions, and failures are surfaced, never retried and
 * never swallowed. The next poll is scheduled only after the previous
 * read finishes; disposal stops the loop, so leaving the page stops
 * asking.
 */
export class DaemonLifecycle {
  status = $state.raw<DaemonStatus | undefined>(undefined);
  failure = $state.raw<string | null>(null);
  pendingAction = $state<"starting" | "stopping" | null>(null);
  isRefreshing = $state(false);

  #pollHandle: ReturnType<typeof setTimeout> | undefined;
  #disposed = false;
  /** Bumped by every mutation: a read that was in flight when a mutation
   * completed is superseded and discarded, so a stale Ready never
   * resurrects the stop control over a confirmed Stopped. */
  #epoch = 0;
  /** A mutation's failure stays visible across polls — only the user's
   * next action (a retry or a successful mutation) replaces it. */
  #failureIsFromMutation = false;

  get isMutating(): boolean {
    return this.pendingAction !== null;
  }

  constructor(
    private readonly pollIntervalMs = 5_000,
    private readonly read: () => Promise<DaemonStatus> = getDaemonStatus,
    private readonly startCall: (modelId: string) => Promise<DaemonStatus> = startOwnedDaemon,
    private readonly stopCall: () => Promise<DaemonStatus> = stopOwnedDaemon,
  ) {}

  /** Begin the bounded poll loop. Idempotent. */
  startPolling(): void {
    if (this.#disposed || this.#pollHandle !== undefined) return;
    void this.refresh();
  }

  /** Stop polling and ignore everything after; leaving the page stops
   * asking the engine anything. */
  dispose(): void {
    this.#disposed = true;
    if (this.#pollHandle !== undefined) clearTimeout(this.#pollHandle);
    this.#pollHandle = undefined;
  }

  /** Read-only: a read never starts or stops anything. A failed refresh
   * keeps the last successful status and shows the failure beside it. */
  async refresh(): Promise<void> {
    // A read concurrent with a mutation answers the state from before it:
    // it may not overwrite what the mutation committed. The mutation's own
    // completion schedules the next read, so nothing is lost here.
    if (this.#disposed || this.isRefreshing || this.isMutating) return;
    this.isRefreshing = true;
    const epoch = this.#epoch;
    try {
      const status = await this.read();
      // Superseded by a mutation: commit nothing — but fall through to
      // scheduling, or the loop dies here and the panel freezes.
      if (epoch === this.#epoch && !this.isMutating) {
        this.status = status;
        if (!this.#failureIsFromMutation) this.failure = null;
      }
    } catch (error) {
      if (epoch === this.#epoch && !this.isMutating) {
        this.failure = messageOf(error);
        this.#failureIsFromMutation = false;
      }
    } finally {
      this.isRefreshing = false;
    }
    this.#scheduleNext();
  }

  #scheduleNext(): void {
    if (this.#disposed || this.#pollHandle !== undefined) return;
    this.#pollHandle = setTimeout(() => {
      this.#pollHandle = undefined;
      void this.refresh();
    }, this.pollIntervalMs);
  }

  /** The lifecycle the UI renders, derived from the reported status. */
  get lifecycle(): DaemonLifecycleState | undefined {
    switch (this.status?.state) {
      case "stopped":
        return "stopped";
      case "starting":
        return "starting";
      case "ready":
        return "ready";
      case "external_daemon":
        return "external_daemon";
      case "stopping":
        return "stopping";
      case "died":
        return this.status.expected ? "stopped" : "failed";
      case "unavailable":
      case "contract_failure":
        return "failed";
      default:
        return undefined;
    }
  }

  /** Start an owned daemon for an explicit model. Explicit user action
   * only: duplicate submissions are rejected with a message (never
   * queued), and a rejection is surfaced with the engine's own
   * diagnostics, never silently retried. */
  async start(modelId: string): Promise<void> {
    if (this.#rejectWhenBusy("A daemon start or stop is already in progress.")) return;
    this.pendingAction = "starting";
    this.#epoch++;
    try {
      this.status = await this.startCall(modelId);
      this.failure = null;
      this.#failureIsFromMutation = false;
    } catch (error) {
      this.#surface(error);
    } finally {
      this.pendingAction = null;
      this.#scheduleNext();
    }
  }

  /** Stop the daemon this session owns — the command refuses anything it
   * does not own, and so does this. */
  async stop(): Promise<void> {
    if (this.#rejectWhenBusy("A daemon stop is already in progress.")) return;
    this.pendingAction = "stopping";
    this.#epoch++;
    try {
      this.status = await this.stopCall();
      this.failure = null;
      this.#failureIsFromMutation = false;
    } catch (error) {
      this.#surface(error);
    } finally {
      this.pendingAction = null;
      this.#scheduleNext();
    }
  }

  /** Reject only what this class can see: a disposed owner, or a
   * submission already in flight. Whether the daemon can be started or
   * stopped right now is the manager's own state machine — duplicating it
   * here silently disabled the recovery for a wedged start, which the
   * manager allows on purpose. */
  #rejectWhenBusy(message: string): boolean {
    if (this.#disposed) return true;
    if (this.isMutating) {
      this.failure = message;
      this.#failureIsFromMutation = true;
      return true;
    }
    return false;
  }

  /** A structured failure's every detail — message, engine version, exit
   * code, diagnostics, the engine's own stdout/stderr excerpts — or the
   * raw error's text; the engine's diagnostics reach the person reading
   * them, not a summary that drops them. */
  #surface(error: unknown): void {
    this.#failureIsFromMutation = true;
    const failure = toMutationFailure(error);
    if (!failure) {
      this.failure = messageOf(error);
      return;
    }
    const details = [failure.message || failure.kind];
    if ("engine_version" in failure && failure.engine_version !== undefined) {
      details.push(`Engine version: ${failure.engine_version}`);
    }
    if ("exit_code" in failure && failure.exit_code !== undefined) {
      details.push(`Exit code: ${failure.exit_code}`);
    }
    if ("diagnostics" in failure && failure.diagnostics !== undefined) {
      details.push(`Diagnostics: ${normalizeTerminalOutput(failure.diagnostics)}`);
    }
    if ("stdout_excerpt" in failure && failure.stdout_excerpt !== undefined) {
      details.push(`Stdout: ${normalizeTerminalOutput(failure.stdout_excerpt)}`);
    }
    if ("stderr_excerpt" in failure && failure.stderr_excerpt !== undefined) {
      details.push(`Stderr: ${normalizeTerminalOutput(failure.stderr_excerpt)}`);
    }
    this.failure = details.join("\n");
  }
}

function messageOf(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === "string") return error;
  return "The operation failed for an unknown reason.";
}

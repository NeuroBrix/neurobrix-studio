import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { DaemonStatus } from "#lib/services/daemon.js";
import { DaemonLifecycle } from "./daemon.svelte.js";

const stopped: DaemonStatus = { state: "stopped", stale_files: false };
const ready: DaemonStatus = {
  state: "ready",
  model: "TinyLlama-1.1B-Chat-v1.0",
  hardware: "v100-32g",
  family: "llm",
  loaded: true,
  mode: "compiled",
  warm_serving: true,
  engine_version: "0.6.2",
  protocol_version: 1,
  idle_timeout_secs: 1800,
};

describe("DaemonLifecycle", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  test("the poll loop reads once, then only after the interval", async () => {
    const read = vi.fn().mockResolvedValue(stopped);
    const daemon = new DaemonLifecycle(5_000, read);
    daemon.startPolling();
    await vi.advanceTimersByTimeAsync(0);
    expect(read).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(4_999);
    expect(read).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(read).toHaveBeenCalledTimes(2);
  });

  test("dispose stops the loop — leaving the page stops asking", async () => {
    const read = vi.fn().mockResolvedValue(stopped);
    const daemon = new DaemonLifecycle(5_000, read);
    daemon.startPolling();
    await vi.advanceTimersByTimeAsync(0);
    daemon.dispose();
    await vi.advanceTimersByTimeAsync(20_000);
    expect(read).toHaveBeenCalledTimes(1);
  });

  test("a failed refresh keeps the last status and shows the failure beside it", async () => {
    const read = vi
      .fn()
      .mockResolvedValueOnce(stopped)
      .mockRejectedValueOnce(new Error("IPC failed"));
    const daemon = new DaemonLifecycle(5_000, read);
    daemon.startPolling();
    await vi.advanceTimersByTimeAsync(0);
    expect(daemon.status).toEqual(stopped);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(daemon.status).toEqual(stopped);
    expect(daemon.failure).toBe("IPC failed");
  });

  test.each([
    ["stopped", { state: "stopped", stale_files: false } as DaemonStatus, "stopped"],
    ["starting", { state: "starting", model: "m" } as DaemonStatus, "starting"],
    ["ready", ready, "ready"],
    [
      "external daemon",
      {
        state: "external_daemon",
        model: "m",
        hardware: "hw",
        family: undefined,
        loaded: true,
        mode: "compiled",
        warm_serving: true,
        engine_version: "0.6.2",
        protocol_version: 1,
      } as DaemonStatus,
      "external_daemon",
    ],
    ["stopping", { state: "stopping" } as DaemonStatus, "stopping"],
    [
      "a died daemon with an idle timeout",
      { state: "died", expected: true, idle_timeout_secs: 1800 } as DaemonStatus,
      "stopped",
    ],
    [
      "a crashed daemon",
      { state: "died", expected: false, exit_code: 1 } as DaemonStatus,
      "failed",
    ],
    ["an unavailable engine", { state: "unavailable", reason: "none" } as DaemonStatus, "failed"],
    ["a contract failure", { state: "contract_failure", reason: "bad" } as DaemonStatus, "failed"],
  ])("maps the %s to its UI state", (_name, status, expected) => {
    const daemon = new DaemonLifecycle();
    daemon.status = status;
    expect(daemon.lifecycle).toBe(expected);
  });

  test("start calls the service with the model and adopts its status", async () => {
    const startCall = vi.fn().mockResolvedValue(ready);
    const daemon = new DaemonLifecycle(5_000, vi.fn(), startCall);
    daemon.status = stopped;
    await daemon.start("TinyLlama-1.1B-Chat-v1.0");
    expect(startCall).toHaveBeenCalledWith("TinyLlama-1.1B-Chat-v1.0");
    expect(daemon.status).toEqual(ready);
    expect(daemon.failure).toBeNull();
  });

  test("a start rejection surfaces the structured failure, never a retry", async () => {
    const startCall = vi.fn().mockRejectedValue({
      kind: "conflict",
      message: "A daemon is already serving.",
      engine_version: "0.6.2",
    });
    const daemon = new DaemonLifecycle(5_000, vi.fn(), startCall);
    daemon.status = stopped;
    await daemon.start("x");
    expect(daemon.failure).toContain("already serving");
    expect(daemon.failure).toContain("Engine version: 0.6.2");
    expect(startCall).toHaveBeenCalledTimes(1);
  });

  test("a structured load failure carries the engine's exit code and diagnostics", async () => {
    const startCall = vi.fn().mockRejectedValue({
      kind: "load_failed",
      message: "stopped before it became ready",
      exit_code: 1,
      diagnostics: "RuntimeError: CUDA out of memory",
    });
    const daemon = new DaemonLifecycle(5_000, vi.fn(), startCall);
    daemon.status = stopped;
    await daemon.start("x");
    expect(daemon.failure).toContain("Exit code: 1");
    expect(daemon.failure).toContain("Diagnostics: RuntimeError: CUDA out of memory");
  });

  test("a mutation failure survives the next successful poll", async () => {
    // A failed start is the user's information until they act again; the
    // next poll does not wipe it behind their back.
    const read = vi.fn().mockResolvedValue(stopped);
    const startCall = vi
      .fn()
      .mockRejectedValue({ kind: "conflict", message: "A daemon is already serving." });
    const daemon = new DaemonLifecycle(5_000, read, startCall);
    daemon.status = stopped;
    await daemon.start("x");
    expect(daemon.failure).toContain("already serving");
    await daemon.refresh();
    expect(daemon.status).toEqual(stopped);
    expect(daemon.failure).toContain("already serving");
  });

  test("a read superseded by a stop is discarded, not rendered", async () => {
    // The poll was in flight when the stop completed: its stale Ready
    // must not resurrect the stop control over a confirmed Stopped.
    const gate = Promise.withResolvers<DaemonStatus>();
    const read = vi.fn(() => gate.promise);
    const stopCall = vi.fn().mockResolvedValue(stopped);
    const daemon = new DaemonLifecycle(5_000, read, vi.fn(), stopCall);
    daemon.status = ready;
    const inFlight = daemon.refresh();
    await daemon.stop();
    expect(daemon.status).toEqual(stopped);
    gate.resolve(ready);
    await inFlight;
    expect(daemon.status).toEqual(stopped);
  });

  test("a read running concurrently with a mutation cannot overwrite it", async () => {
    // The read answered the state from BEFORE the mutation committed. It
    // is not merely late — it is wrong, and rendering it would show a
    // serving daemon after a confirmed stop.
    const readGate = Promise.withResolvers<DaemonStatus>();
    const mutationGate = Promise.withResolvers<DaemonStatus>();
    const read = vi.fn(() => readGate.promise);
    const daemon = new DaemonLifecycle(5_000, read, () => mutationGate.promise);
    daemon.status = ready;

    const mutation = daemon.start("x");
    expect(daemon.pendingAction).toBe("starting");
    const poll = daemon.refresh();
    expect(read).not.toHaveBeenCalled();
    mutationGate.resolve(stopped);
    await mutation;
    expect(daemon.pendingAction).toBeNull();
    expect(daemon.status).toEqual(stopped);

    readGate.resolve(ready);
    await poll;
    expect(daemon.status).toEqual(stopped);
  });

  test("a superseded read does not stop the poll loop", async () => {
    // A mutation during an in-flight read bumps the epoch. That read is
    // discarded — but it must still fall through to scheduling the next
    // one, or the panel silently freezes on the last status forever.
    const gate = Promise.withResolvers<DaemonStatus>();
    const read = vi.fn(() => gate.promise);
    const daemon = new DaemonLifecycle(5_000, read, vi.fn(), async () => stopped);

    daemon.startPolling(); // read #1, in flight
    expect(read).toHaveBeenCalledTimes(1);
    await daemon.stop(); // supersedes read #1, schedules the next poll
    await vi.advanceTimersByTimeAsync(5_000); // that poll is refused: #1 still in flight
    gate.resolve(ready);
    await vi.advanceTimersByTimeAsync(0); // read #1 returns, superseded

    await vi.advanceTimersByTimeAsync(5_000);
    expect(read.mock.calls.length).toBeGreaterThan(1);
  });

  test("a submission in flight is rejected without a second service call", async () => {
    const gate = Promise.withResolvers<DaemonStatus>();
    const startCall = vi.fn(() => gate.promise);
    const daemon = new DaemonLifecycle(5_000, vi.fn(), startCall);
    daemon.status = stopped;
    const first = daemon.start("x");
    await daemon.start("y");
    expect(startCall).toHaveBeenCalledTimes(1);
    expect(daemon.failure).toContain("already in progress");
    gate.resolve(stopped);
    await first;
  });

  test("a starting daemon can be stopped — the manager's recovery path", async () => {
    // The manager deliberately allows stopping a start whose window
    // passed: a slow daemon may have bound since. A frontend that
    // refused on its own reading of the status disabled that recovery
    // and made a wedged start unrecoverable.
    const stopCall = vi.fn().mockResolvedValue(stopped);
    const daemon = new DaemonLifecycle(5_000, vi.fn(), vi.fn(), stopCall);
    daemon.status = { state: "starting", model: "m" };
    await daemon.stop();
    expect(stopCall).toHaveBeenCalledTimes(1);
    expect(daemon.status).toEqual(stopped);
  });

  test("stop adopts its status and surfaces its failures", async () => {
    const stopCall = vi.fn().mockResolvedValue({ state: "stopped", stale_files: false });
    const daemon = new DaemonLifecycle(5_000, vi.fn(), vi.fn(), stopCall);
    daemon.status = ready;
    await daemon.stop();
    expect(stopCall).toHaveBeenCalledTimes(1);
    expect(daemon.status).toEqual(stopped);
    expect(daemon.failure).toBeNull();

    const refused = vi
      .fn()
      .mockRejectedValue({ kind: "stop_failed", message: "did not stop within 10 seconds" });
    const stubborn = new DaemonLifecycle(5_000, vi.fn(), vi.fn(), refused);
    stubborn.status = ready;
    await stubborn.stop();
    expect(stubborn.failure).toContain("did not stop");
  });
});

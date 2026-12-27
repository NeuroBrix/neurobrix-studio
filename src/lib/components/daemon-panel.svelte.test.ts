import { expect, test, vi } from "vitest";
import { render } from "vitest-browser-svelte";
import type { DaemonStatus } from "#lib/services/daemon.js";
import { DaemonLifecycle } from "#lib/states/daemon.svelte.js";
import DaemonPanel from "./daemon-panel.svelte";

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

/** A panel wired to a scripted lifecycle: the poll reads the given
 * status, and the tests hold the mutation mocks. */
function scripted(status: DaemonStatus) {
  const read = vi.fn().mockImplementation(async () => status);
  const startCall = vi.fn();
  const stopCall = vi.fn();
  const daemon = new DaemonLifecycle(60_000, read, startCall, stopCall);
  daemon.status = status;
  return { daemon, read, startCall, stopCall };
}

test("renders the ready state with the reported serving summary and a stop button", async () => {
  const { daemon } = scripted(ready);
  const screen = await render(DaemonPanel, { daemon });
  await expect
    .element(screen.getByText(/Serving TinyLlama-1\.1B-Chat-v1\.0 on v100-32g/))
    .toBeVisible();
  await expect.element(screen.getByRole("button", { name: "Stop daemon" })).toBeVisible();
});

test("renders an external daemon with its identity and never offers to stop it", async () => {
  const { daemon } = scripted({
    state: "external_daemon",
    model: "TinyLlama-1.1B-Chat-v1.0",
    hardware: "v100-32g",
    family: undefined,
    loaded: true,
    mode: "compiled",
    warm_serving: true,
    engine_version: "0.6.2",
    protocol_version: 1,
  });
  const screen = await render(DaemonPanel, { daemon });
  await expect
    .element(screen.getByText(/A daemon this Studio session did not start/))
    .toBeVisible();
  expect(screen.container.querySelector("button")).toBeNull();
});

test("renders the stopped state with the start form", async () => {
  const { daemon } = scripted({ state: "stopped", stale_files: false });
  const screen = await render(DaemonPanel, { daemon });
  await expect.element(screen.getByText("No daemon is running.")).toBeVisible();
  await expect.element(screen.getByRole("button", { name: "Start daemon" })).toBeVisible();
});

test("the start form submits the typed model id as the explicit start action", async () => {
  const { daemon, startCall } = scripted({ state: "stopped", stale_files: false });
  const screen = await render(DaemonPanel, { daemon });
  await screen.getByRole("textbox").fill("TinyLlama-1.1B-Chat-v1.0");
  await screen.getByRole("button", { name: "Start daemon" }).click();
  expect(startCall).toHaveBeenCalledWith("TinyLlama-1.1B-Chat-v1.0");
});

test("stale files from a dead daemon are reported, not hidden", async () => {
  const { daemon } = scripted({ state: "stopped", stale_files: true });
  const screen = await render(DaemonPanel, { daemon });
  await expect.element(screen.getByText(/files from a previous one remain/)).toBeVisible();
});

test("an expected death reports the recorded idle timeout", async () => {
  const { daemon } = scripted({
    state: "died",
    expected: true,
    idle_timeout_secs: 1800,
  });
  const screen = await render(DaemonPanel, { daemon });
  await expect.element(screen.getByText(/after 1800 s idle/)).toBeVisible();
});

test("a starting daemon offers the stop that recovers a wedged load", async () => {
  const { daemon, stopCall } = scripted({ state: "starting", model: "TinyLlama-1.1B-Chat-v1.0" });
  stopCall.mockResolvedValue({ state: "stopped", stale_files: false });
  const screen = await render(DaemonPanel, { daemon });
  await expect
    .element(screen.getByText("Starting the daemon for TinyLlama-1.1B-Chat-v1.0…"))
    .toBeVisible();
  await screen.getByRole("button", { name: "Stop daemon" }).click();
  expect(stopCall).toHaveBeenCalledTimes(1);
  await expect.element(screen.getByRole("button", { name: "Start daemon" })).toBeVisible();
});

test("pending start and stop mutations render their own state without stale status", async () => {
  const startGate = Promise.withResolvers<DaemonStatus>();
  const stopGate = Promise.withResolvers<DaemonStatus>();
  const daemon = new DaemonLifecycle(
    60_000,
    vi.fn().mockResolvedValue({ state: "stopped", stale_files: false }),
    vi.fn(() => startGate.promise),
    vi.fn(() => stopGate.promise),
  );
  daemon.status = { state: "stopped", stale_files: false };
  const screen = await render(DaemonPanel, { daemon });

  await screen.getByRole("textbox").fill("TinyLlama-1.1B-Chat-v1.0");
  await screen.getByRole("button", { name: "Start daemon" }).click();
  await expect.element(screen.getByText("Starting the daemon…")).toBeVisible();
  expect(screen.container.querySelector("button")).toBeNull();
  startGate.resolve(ready);
  await expect.element(screen.getByRole("button", { name: "Stop daemon" })).toBeVisible();

  await screen.getByRole("button", { name: "Stop daemon" }).click();
  await expect.element(screen.getByText("Stopping the daemon…")).toBeVisible();
  stopGate.resolve({ state: "stopped", stale_files: false });
  await expect.element(screen.getByText("No daemon is running.")).toBeVisible();
});

test("an owned contract failure keeps the Stop daemon button beside Check again", async () => {
  const { daemon, stopCall } = scripted({
    state: "contract_failure",
    reason: "the response speaks protocol version 2",
    diagnostics: "handshake refused",
    owned: true,
  });
  stopCall.mockResolvedValue({ state: "stopped", stale_files: false });
  const screen = await render(DaemonPanel, { daemon });
  await expect.element(screen.getByText(/protocol version 2/)).toBeVisible();
  await expect.element(screen.getByText("handshake refused")).toBeVisible();
  await expect.element(screen.getByRole("button", { name: "Check again" })).toBeVisible();
  await screen.getByRole("button", { name: "Stop daemon" }).click();
  expect(stopCall).toHaveBeenCalledTimes(1);
  await expect.element(screen.getByRole("button", { name: "Start daemon" })).toBeVisible();
});

test("an owned daemon that did not answer in time keeps its Stop daemon button", async () => {
  const { daemon, stopCall } = scripted({
    state: "unavailable",
    reason: "The engine daemon did not answer in time.",
    owned: true,
  });
  stopCall.mockResolvedValue({ state: "stopped", stale_files: false });
  const screen = await render(DaemonPanel, { daemon });
  await expect.element(screen.getByText(/did not answer in time/)).toBeVisible();
  await screen.getByRole("button", { name: "Stop daemon" }).click();
  expect(stopCall).toHaveBeenCalledTimes(1);
});

test("an unowned contract failure does not offer a Stop daemon button", async () => {
  const { daemon } = scripted({
    state: "contract_failure",
    reason: "the response speaks protocol version 2",
    owned: false,
  });
  const screen = await render(DaemonPanel, { daemon });
  await expect.element(screen.getByText(/protocol version 2/)).toBeVisible();
  await expect.element(screen.getByRole("button", { name: "Check again" })).toBeVisible();
  expect(
    Array.from(screen.container.querySelectorAll("button")).map((b) => b.textContent?.trim()),
  ).toEqual(["Check again"]);
});

test("Check again shows Checking… and is disabled while a refresh is in flight", async () => {
  const readGate = Promise.withResolvers<DaemonStatus>();
  const daemon = new DaemonLifecycle(
    60_000,
    vi.fn(() => readGate.promise),
  );
  daemon.status = {
    state: "unavailable",
    reason: "No NeuroBrix engine was found on this computer.",
  };
  const screen = await render(DaemonPanel, { daemon });
  const checkingBtn = screen.getByRole("button", { name: "Checking…" });
  await expect.element(checkingBtn).toBeVisible();
  await expect.element(checkingBtn).toBeDisabled();

  readGate.resolve({
    state: "unavailable",
    reason: "No NeuroBrix engine was found on this computer.",
  });
  const idleBtn = screen.getByRole("button", { name: "Check again" });
  await expect.element(idleBtn).toBeVisible();
  await expect.element(idleBtn).toBeEnabled();
});

test("a crash renders the failure path, its diagnostics, and a restart", async () => {
  const { daemon, read } = scripted({
    state: "died",
    expected: false,
    exit_code: 1,
    diagnostics: "RuntimeError: CUDA out of memory",
  });
  const screen = await render(DaemonPanel, { daemon });
  await expect.element(screen.getByText("The daemon stopped unexpectedly.")).toBeVisible();
  await expect.element(screen.getByText("Exit code 1.")).toBeVisible();
  await expect.element(screen.getByText("RuntimeError: CUDA out of memory")).toBeVisible();
  // The restart needs no app restart: the start form is back.
  await expect.element(screen.getByRole("button", { name: "Start daemon" })).toBeVisible();
  // The retry makes a NEW read - not the mount-time poll.
  const callsBeforeRetry = read.mock.calls.length;
  await screen.getByRole("button", { name: "Check again" }).click();
  expect(read).toHaveBeenCalledTimes(callsBeforeRetry + 1);
});

test("an unavailable engine renders its reason, its diagnostics, and a retry", async () => {
  const { daemon } = scripted({
    state: "unavailable",
    reason: "No NeuroBrix engine was found on this computer.",
    diagnostics: "exit code 2: neurobrix: command not found",
  });
  const screen = await render(DaemonPanel, { daemon });
  await expect.element(screen.getByText(/No NeuroBrix engine was found/)).toBeVisible();
  await expect.element(screen.getByText(/exit code 2/)).toBeVisible();
  await expect.element(screen.getByRole("button", { name: "Check again" })).toBeVisible();
});

test("a structured mutation failure is announced in full", async () => {
  const daemon = new DaemonLifecycle(
    60_000,
    vi.fn().mockResolvedValue({ state: "stopped", stale_files: false }),
    vi.fn().mockRejectedValue({
      kind: "load_failed",
      message: "stopped before it became ready",
      exit_code: 1,
      diagnostics: "RuntimeError: CUDA out of memory",
    }),
    vi.fn(),
  );
  daemon.status = { state: "stopped", stale_files: false };
  const screen = await render(DaemonPanel, { daemon });
  await screen.getByRole("textbox").fill("TinyLlama-1.1B-Chat-v1.0");
  await screen.getByRole("button", { name: "Start daemon" }).click();
  await expect
    .element(screen.getByRole("alert"))
    .toHaveTextContent(
      "stopped before it became ready Exit code: 1 Diagnostics: RuntimeError: CUDA out of memory",
    );
});

test("the poll failure is announced beside the status", async () => {
  const daemon = new DaemonLifecycle(
    60_000,
    vi.fn().mockImplementation(async () => {
      throw new Error("IPC failed");
    }),
  );
  const screen = await render(DaemonPanel, { daemon });
  await expect.element(screen.getByRole("alert")).toHaveTextContent("IPC failed");
});

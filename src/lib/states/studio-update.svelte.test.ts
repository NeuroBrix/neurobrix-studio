import { afterEach, describe, expect, test, vi } from "vitest";

const native = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {
    onmessage = null;
  },
  invoke: (...args: unknown[]) => native.invoke(...args),
  isTauri: () => true,
}));

import { studio } from "./studio.svelte.js";

const READY = { status: "ready_to_install", version: "0.1.7", notes: null } as const;

describe("Studio update: downloaded in the background, installed on demand", () => {
  afterEach(() => {
    native.invoke.mockReset();
    studio.studioUpdate = null;
    studio.studioUpdateDismissed = false;
    studio.studioUpdateError = null;
    studio.generating = false;
    studio.nibuxRunning = false;
    studio.downloading = false;
    studio.upgrading = false;
    studio.nibuxInstalling = false;
    studio.serveStarting = false;
  });

  test("the check downloads only: nothing is installed until the person asks", async () => {
    native.invoke.mockResolvedValue(READY);
    await studio.checkStudioUpdates();
    expect(studio.studioUpdate).toEqual(READY);
    expect(native.invoke.mock.calls.map((call) => call[0])).toEqual([
      "studio_check_and_download_update",
    ]);
  });

  test("a disabled updater (Store build) shows nothing; a failed check is shown", async () => {
    native.invoke.mockResolvedValueOnce({ status: "disabled" });
    await studio.checkStudioUpdates();
    expect(studio.studioUpdate).toBeNull();
    native.invoke.mockResolvedValueOnce({ status: "check_failed", reason: "offline" });
    await studio.checkStudioUpdates();
    expect(studio.studioUpdate).toEqual({ status: "check_failed", reason: "offline" });
  });

  test.each([
    [
      "generation",
      (): void => {
        studio.generating = true;
      },
    ],
    [
      "codeTask",
      (): void => {
        studio.nibuxRunning = true;
      },
    ],
    [
      "import",
      (): void => {
        studio.downloading = true;
      },
    ],
    [
      "engineInstall",
      (): void => {
        studio.upgrading = true;
      },
    ],
    [
      "engineInstall",
      (): void => {
        studio.nibuxInstalling = true;
      },
    ],
    [
      "modelStart",
      (): void => {
        studio.serveStarting = true;
      },
    ],
  ] as const)("the install is refused while a %s runs", async (blocker, start) => {
    studio.studioUpdate = READY;
    start();
    expect(studio.studioUpdateBlocker).toBe(blocker);
    await studio.installStudioUpdate();
    expect(native.invoke).not.toHaveBeenCalled();
  });

  test("Restart & Install asks the native side once Studio is idle", async () => {
    studio.studioUpdate = READY;
    native.invoke.mockResolvedValue("0.1.7");
    await studio.installStudioUpdate();
    expect(native.invoke).toHaveBeenCalledWith("studio_install_downloaded_update");
    expect(studio.studioUpdateError).toBeNull();
  });

  test("a failed install step brings the banner back with the manual download link", async () => {
    studio.studioUpdate = READY;
    studio.studioUpdateDismissed = true;
    native.invoke.mockRejectedValue(new Error("signature check failed"));
    await studio.installStudioUpdate();
    expect(studio.studioUpdate).toMatchObject({
      status: "fallback_manual",
      version: "0.1.7",
      download_url: "https://neurobrix.org/studio",
    });
    expect(studio.studioUpdateError).toContain("signature check failed");
    expect(studio.studioUpdateDismissed).toBe(false);
  });
});

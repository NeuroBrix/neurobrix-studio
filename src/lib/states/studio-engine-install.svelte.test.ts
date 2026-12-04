import { afterEach, describe, expect, test, vi } from "vitest";

const native = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {
    onmessage = null;
  },
  invoke: (...args: unknown[]) => native.invoke(...args),
  isTauri: () => true,
}));

import { DEFAULT_SETTINGS } from "#lib/services/studio.js";
import { studio } from "./studio.svelte.js";

const MANAGED = "/data/studio/engine-env/bin/neurobrix";

describe("StudioStore engine install", () => {
  afterEach(() => {
    native.invoke.mockReset();
  });

  test("a successful install takes over the engine path the native side stored", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, engineExecutablePath: "", servePort: 9001 };
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "engine_upgrade") return { success: true, message: "installed" };
      if (command === "settings_load") {
        return { ...DEFAULT_SETTINGS, engineExecutablePath: MANAGED };
      }
      throw new Error(`unexpected command ${command}`);
    });

    await studio.runEngineUpgrade();

    expect(studio.settings.engineExecutablePath).toBe(MANAGED);
    // Only the engine path is taken over; the rest of the in-memory settings stay.
    expect(studio.settings.servePort).toBe(9001);
  });

  test("a failed install keeps the settings the native side kept", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, engineExecutablePath: "", servePort: 9001 };
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "engine_upgrade") return { success: false, message: "no python" };
      if (command === "settings_load") return { ...DEFAULT_SETTINGS, engineExecutablePath: "" };
      throw new Error(`unexpected command ${command}`);
    });

    await studio.runEngineUpgrade();

    expect(studio.settings.engineExecutablePath).toBe("");
    expect(studio.settings.servePort).toBe(9001);
  });

  test("a managed install whose setup failed: the saved engine path and the cleared setup record are taken over", async () => {
    // The native side saves the new managed engine path and clears engineSetupCompletedAt when setup
    // fails after a successful managed install; the UI must take both, or a later Settings save writes the old ones back
    studio.settings = {
      ...DEFAULT_SETTINGS,
      engineExecutablePath: "",
      engineSetupCompletedAt: 1700000000,
      servePort: 9001,
    };
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "engine_upgrade") {
        return {
          success: false,
          message: "The engine was installed, but its setup (neurobrix setup) failed.",
          diagnostics: "verification failed",
        };
      }
      if (command === "settings_load") {
        return { ...DEFAULT_SETTINGS, engineExecutablePath: MANAGED, engineSetupCompletedAt: null };
      }
      throw new Error(`unexpected command ${command}`);
    });

    await studio.runEngineUpgrade();

    expect(studio.upgradeOutcome?.success).toBe(false);
    expect(studio.settings.engineExecutablePath).toBe(MANAGED);
    expect(studio.settings.engineSetupCompletedAt).toBeNull();
    expect(studio.settings.servePort).toBe(9001);
  });

  test("the recorded end of the install is taken over, so a later Settings save keeps it", async () => {
    const ended = {
      state: "failed",
      message: "No Python can run the engine.",
      finishedAt: 1796300000,
    };
    studio.settings = { ...DEFAULT_SETTINGS, engineInstallOutcome: null };
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "engine_upgrade") {
        return { success: false, message: ended.message };
      }
      if (command === "settings_load") {
        return { ...DEFAULT_SETTINGS, engineInstallOutcome: ended };
      }
      throw new Error(`unexpected command ${command}`);
    });

    await studio.runEngineUpgrade();

    expect(studio.settings.engineInstallOutcome).toEqual(ended);
  });
});

describe("StudioStore start-up engine maintenance", () => {
  afterEach(() => {
    native.invoke.mockReset();
    studio.dismissEngineMaintenance();
  });

  function engine(
    availability: Record<string, unknown>,
    release: { updateAvailable: boolean; latestVersion: string | null },
    upgrade = { success: true, message: "updated" },
  ) {
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "engine_discovery") return availability;
      if (command === "engine_check_release") {
        return { currentVersion: null, ...release };
      }
      if (command === "engine_upgrade") return upgrade;
      if (command === "settings_load") return { ...DEFAULT_SETTINGS };
      if (command === "serve_stop") return { state: "stopped", port: 8765 };
      throw new Error(`unexpected command ${command}`);
    });
  }

  test("installs a missing engine automatically and reports the outcome", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, autoCheckUpdates: true };
    studio.serveStatus = { state: "stopped", port: 8765 };
    engine(
      { state: "absent" },
      { updateAvailable: false, latestVersion: null },
      {
        success: true,
        message: "NeuroBrix engine installed (latest version).",
      },
    );

    await studio.maintainEngine();

    expect(native.invoke).toHaveBeenCalledWith(
      "engine_upgrade",
      expect.objectContaining({ onStep: expect.anything() }),
    );
    expect(studio.engineMaintenance).toEqual({
      phase: "done",
      message: "NeuroBrix engine installed (latest version).",
    });
  });

  test("updates an older engine automatically", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, autoCheckUpdates: true };
    studio.serveStatus = { state: "stopped", port: 8765 };
    engine(
      { state: "compatible", engine_version: "0.7.1" },
      { updateAvailable: true, latestVersion: "0.7.10" },
    );

    await studio.maintainEngine();

    expect(native.invoke).toHaveBeenCalledWith(
      "engine_upgrade",
      expect.objectContaining({ onStep: expect.anything() }),
    );
    expect(studio.engineMaintenance?.phase).toBe("done");
  });

  test("the notice says when the engine's own setup runs after the install", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, autoCheckUpdates: true };
    studio.serveStatus = { state: "stopped", port: 8765 };
    let phaseDuringSetup: string | undefined;
    native.invoke.mockImplementation(
      async (command: string, args?: { onStep?: { onmessage: (s: string) => void } }) => {
        if (command === "engine_discovery") return { state: "absent" };
        if (command === "engine_check_release")
          return { currentVersion: null, updateAvailable: false, latestVersion: null };
        if (command === "engine_upgrade") {
          args?.onStep?.onmessage("setup"); // the native side tells the step as setup starts
          phaseDuringSetup = studio.engineMaintenance?.phase;
          return {
            success: true,
            message:
              "NeuroBrix engine installed (latest version). Its setup finished (neurobrix setup).",
          };
        }
        if (command === "settings_load")
          return { ...DEFAULT_SETTINGS, engineSetupCompletedAt: 1796290000 };
        throw new Error(`unexpected command ${command}`);
      },
    );

    await studio.maintainEngine();

    expect(phaseDuringSetup).toBe("settingUp");
    expect(studio.engineMaintenance).toEqual({
      phase: "done",
      message: "NeuroBrix engine installed (latest version). Its setup finished (neurobrix setup).",
    });
    expect(studio.settings.engineSetupCompletedAt).toBe(1796290000);
  });

  test("the notice says when Studio installs a Python for the engine, then its setup", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, autoCheckUpdates: true };
    studio.serveStatus = { state: "stopped", port: 8765 };
    const phases: (string | undefined)[] = [];
    const message =
      "NeuroBrix engine installed (latest version). Its setup finished (neurobrix setup). " +
      "It runs on Python 3.13.11 (/data/python/cpython-3.13.11/bin/python3.13). " +
      "Studio installed this Python itself (with uv), because no Python on this machine could run the engine.";
    native.invoke.mockImplementation(
      async (command: string, args?: { onStep?: { onmessage: (s: string) => void } }) => {
        if (command === "engine_discovery") return { state: "absent" };
        if (command === "engine_check_release")
          return { currentVersion: null, updateAvailable: false, latestVersion: null };
        if (command === "engine_upgrade") {
          args?.onStep?.onmessage("python"); // no Python of the machine fits: Studio installs one
          phases.push(studio.engineMaintenance?.phase);
          args?.onStep?.onmessage("setup");
          phases.push(studio.engineMaintenance?.phase);
          return { success: true, message };
        }
        if (command === "settings_load")
          return { ...DEFAULT_SETTINGS, engineSetupCompletedAt: 1796290000 };
        throw new Error(`unexpected command ${command}`);
      },
    );

    await studio.maintainEngine();

    expect(phases).toEqual(["installingPython", "settingUp"]);
    expect(studio.engineMaintenance).toEqual({ phase: "done", message });
  });

  test("a failed setup is shown as a failure with its log", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, autoCheckUpdates: true };
    studio.serveStatus = { state: "stopped", port: 8765 };
    engine({ state: "absent" }, { updateAvailable: false, latestVersion: null }, {
      success: false,
      message: "The engine was installed, but its setup (neurobrix setup) failed.",
      diagnostics: "Plan: triton -> install\nverification failed",
    } as never);

    await studio.maintainEngine();

    expect(studio.engineMaintenance).toEqual({
      phase: "failed",
      message: "The engine was installed, but its setup (neurobrix setup) failed.",
      diagnostics: "Plan: triton -> install\nverification failed",
    });
  });

  test("a failure is shown with its diagnostics", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, autoCheckUpdates: true };
    studio.serveStatus = { state: "stopped", port: 8765 };
    engine({ state: "absent" }, { updateAvailable: false, latestVersion: null }, {
      success: false,
      message: "pip could not install the engine.",
      diagnostics: "no matching distribution",
    } as never);

    await studio.maintainEngine();

    expect(studio.engineMaintenance).toEqual({
      phase: "failed",
      message: "pip could not install the engine.",
      diagnostics: "no matching distribution",
    });
  });

  test("waits while a model is serving and updates once it stops", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, autoCheckUpdates: true };
    studio.serveStatus = {
      state: "running_owned",
      port: 8765,
      model: "TinyLlama-1.1B-Chat-v1.0",
      baseUrl: "http://127.0.0.1:8765/v1",
    } as never;
    engine(
      { state: "compatible", engine_version: "0.7.1" },
      { updateAvailable: true, latestVersion: "0.7.10" },
    );

    await studio.maintainEngine();
    expect(studio.engineMaintenance).toEqual({ phase: "deferred" });
    expect(native.invoke.mock.calls.map((call) => call[0])).not.toContain("engine_upgrade");

    await studio.stopDaemon();
    await vi.waitFor(() =>
      expect(native.invoke).toHaveBeenCalledWith(
        "engine_upgrade",
        expect.objectContaining({ onStep: expect.anything() }),
      ),
    );
    await vi.waitFor(() => expect(studio.engineMaintenance?.phase).toBe("done"));
  });

  test("a failed setup preserves both concise diagnostics and fullLog", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, autoCheckUpdates: true };
    studio.serveStatus = { state: "stopped", port: 8765 };
    engine({ state: "absent" }, { updateAvailable: false, latestVersion: null }, {
      success: false,
      message: "The engine was installed, but its setup (neurobrix setup) failed.",
      diagnostics: "OSError: [WinError 126] vc_redist.x64.exe missing",
      fullLog:
        "Looking in indexes: https://pypi.org/simple\n\n--- stderr ---\nOSError: [WinError 126] vc_redist.x64.exe missing",
    } as never);

    await studio.maintainEngine();

    expect(studio.engineMaintenance).toEqual({
      phase: "failed",
      message: "The engine was installed, but its setup (neurobrix setup) failed.",
      diagnostics: "OSError: [WinError 126] vc_redist.x64.exe missing",
      fullLog:
        "Looking in indexes: https://pypi.org/simple\n\n--- stderr ---\nOSError: [WinError 126] vc_redist.x64.exe missing",
    });
  });

  test("a stale setup-failed banner clears once the engine becomes ready", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, autoCheckUpdates: true };
    studio.serveStatus = { state: "stopped", port: 8765 };
    studio.engineMaintenance = {
      phase: "failed",
      message: "The engine was installed, but its setup (neurobrix setup) failed.",
      diagnostics: "vc_redist missing",
    };

    native.invoke.mockImplementation(async (command: string) => {
      if (command === "serve_status") {
        return {
          state: "running_owned",
          port: 8765,
          model: "TinyLlama-1.1B-Chat-v1.0",
          baseUrl: "http://127.0.0.1:8765/v1",
        };
      }
      throw new Error(`unexpected command ${command}`);
    });

    await studio.refreshServeStatus();
    expect(studio.engineMaintenance).toBeNull();
  });

  test("compatible engine with incomplete setup re-runs setup instead of silently succeeding", async () => {
    studio.serveStatus = { state: "stopped", port: 8765 };
    studio.settings = {
      ...DEFAULT_SETTINGS,
      autoCheckUpdates: true,
      engineExecutablePath: MANAGED,
      engineSetupCompletedAt: null,
    };
    studio.engineMaintenance = {
      phase: "failed",
      message: "The engine was installed, but its setup (neurobrix setup) failed.",
      diagnostics: "OSError: [WinError 126] vc_redist.x64.exe missing",
    };

    let phaseDuringUpgrade: string | undefined;
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "engine_discovery") {
        return { state: "compatible", engine_version: "0.7.10" };
      }
      if (command === "engine_check_release") {
        return { currentVersion: "0.7.10", updateAvailable: false, latestVersion: "0.7.10" };
      }
      if (command === "engine_upgrade") {
        phaseDuringUpgrade = studio.engineMaintenance?.phase;
        return {
          success: true,
          message: "NeuroBrix engine updated. Its setup finished (neurobrix setup).",
        };
      }
      if (command === "settings_load") {
        return {
          ...DEFAULT_SETTINGS,
          engineExecutablePath: MANAGED,
          engineSetupCompletedAt: 1796290100,
        };
      }
      throw new Error(`unexpected command ${command}`);
    });

    await studio.maintainEngine();

    expect(native.invoke).toHaveBeenCalledWith(
      "engine_upgrade",
      expect.objectContaining({ onStep: expect.anything() }),
    );
    expect(phaseDuringUpgrade).toBe("settingUp");
    expect(studio.engineMaintenance).toEqual({
      phase: "done",
      message: "NeuroBrix engine updated. Its setup finished (neurobrix setup).",
    });
    expect(studio.settings.engineSetupCompletedAt).toBe(1796290100);
  });

  test("compatible alone keeps an existing failure banner until setup succeeds or serve is running", async () => {
    const failedNotice = {
      phase: "failed" as const,
      message: "The engine was installed, but its setup (neurobrix setup) failed.",
      diagnostics: "OSError: [WinError 126] vc_redist.x64.exe missing",
    };

    // 1. Compatible + no-op maintenance (setupCompletedAt set): banner must NOT be cleared.
    studio.serveStatus = { state: "stopped", port: 8765 };
    studio.settings = {
      ...DEFAULT_SETTINGS,
      autoCheckUpdates: true,
      engineSetupCompletedAt: 1796290000,
    };
    studio.engineMaintenance = { ...failedNotice };
    engine(
      { state: "compatible", engine_version: "0.7.10" },
      { updateAvailable: false, latestVersion: "0.7.10" },
    );

    await studio.maintainEngine();
    expect(native.invoke.mock.calls.map((call) => call[0])).not.toContain("engine_upgrade");
    expect(studio.engineMaintenance).toEqual(failedNotice);

    // 2. Compatible + deferred maintenance (serving): failure banner must still be kept.
    native.invoke.mockReset();
    studio.serveStatus = {
      state: "running_owned",
      port: 8765,
      model: "TinyLlama-1.1B-Chat-v1.0",
      baseUrl: "http://127.0.0.1:8765/v1",
    } as never;
    studio.settings = {
      ...DEFAULT_SETTINGS,
      autoCheckUpdates: true,
      engineSetupCompletedAt: null,
    };
    studio.engineMaintenance = { ...failedNotice };
    engine(
      { state: "compatible", engine_version: "0.7.10" },
      { updateAvailable: false, latestVersion: "0.7.10" },
    );

    await studio.maintainEngine();
    expect(native.invoke.mock.calls.map((call) => call[0])).not.toContain("engine_upgrade");
    expect(studio.engineMaintenance).toEqual(failedNotice);

    // 3. Clearing via a real running serve clears the failure banner.
    native.invoke.mockReset();
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "serve_status") {
        return {
          state: "running_owned",
          port: 8765,
          model: "TinyLlama-1.1B-Chat-v1.0",
          baseUrl: "http://127.0.0.1:8765/v1",
        };
      }
      throw new Error(`unexpected command ${command}`);
    });

    await studio.refreshServeStatus();
    expect(studio.engineMaintenance).toBeNull();

    // 4. Clearing via a successful upgrade/setup also clears the failure banner.
    native.invoke.mockReset();
    studio.engineMaintenance = { ...failedNotice };
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "engine_upgrade") return { success: true, message: "setup ok" };
      if (command === "settings_load") {
        return { ...DEFAULT_SETTINGS, engineSetupCompletedAt: 1796290200 };
      }
      throw new Error(`unexpected command ${command}`);
    });

    await studio.runEngineUpgrade();
    expect(studio.engineMaintenance).toBeNull();
  });

  test("does nothing when the engine is current or the user turned the check off", async () => {
    studio.serveStatus = { state: "stopped", port: 8765 };
    studio.settings = {
      ...DEFAULT_SETTINGS,
      autoCheckUpdates: true,
      engineSetupCompletedAt: 1796290000,
    };
    engine(
      { state: "compatible", engine_version: "0.7.10" },
      { updateAvailable: false, latestVersion: "0.7.10" },
    );
    await studio.maintainEngine();
    expect(native.invoke.mock.calls.map((call) => call[0])).not.toContain("engine_upgrade");
    expect(studio.engineMaintenance).toBeNull();

    native.invoke.mockReset();
    studio.settings = { ...DEFAULT_SETTINGS, autoCheckUpdates: false };
    await studio.maintainEngine();
    expect(native.invoke).not.toHaveBeenCalled();
  });
});

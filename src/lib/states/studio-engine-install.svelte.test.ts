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

  test("a failed install leaves the settings untouched", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, engineExecutablePath: "" };
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "engine_upgrade") return { success: false, message: "no python" };
      throw new Error(`unexpected command ${command}`);
    });

    await studio.runEngineUpgrade();

    expect(studio.settings.engineExecutablePath).toBe("");
    expect(native.invoke).not.toHaveBeenCalledWith("settings_load");
  });
});

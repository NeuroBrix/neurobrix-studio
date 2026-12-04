import { afterEach, describe, expect, test, vi } from "vitest";

const native = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {
    onmessage: ((event: unknown) => void) | null = null;
  },
  invoke: (...args: unknown[]) => native.invoke(...args),
  isTauri: () => true,
}));

import { studio } from "./studio.svelte.js";

describe("Installing NBX Code from the Code panel", () => {
  afterEach(() => {
    native.invoke.mockReset();
    studio.nibuxStatus = { available: false };
    studio.nibuxInstallError = null;
  });

  test("the install action installs NBX Code, then the panel finds nibux by its absolute path", async () => {
    let installed = false;
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "nibux_install") {
        installed = true;
        return { success: true, message: "NBX Code installed (latest version)." };
      }
      if (command === "nibux_status") {
        return installed
          ? { available: true, executablePath: "/data/engine-env/bin/nibux" }
          : { available: false };
      }
      throw new Error(`unexpected command ${command}`);
    });

    const install = studio.installNbxCode();
    expect(studio.nibuxInstalling).toBe(true);
    await install;

    expect(native.invoke).toHaveBeenCalledWith("nibux_install");
    expect(studio.nibuxInstalling).toBe(false);
    expect(studio.nibuxInstallError).toBeNull();
    expect(studio.nibuxStatus).toEqual({
      available: true,
      executablePath: "/data/engine-env/bin/nibux",
    });
  });

  test("a failed install says why and leaves the panel able to try again", async () => {
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "nibux_install") {
        return {
          success: false,
          message: "pip could not install NBX Code.",
          diagnostics: "No matching distribution found for nbx-code",
        };
      }
      if (command === "nibux_status") return { available: false };
      throw new Error(`unexpected command ${command}`);
    });

    await studio.installNbxCode();

    expect(studio.nibuxInstalling).toBe(false);
    expect(studio.nibuxInstallError).toContain("pip could not install NBX Code.");
    expect(studio.nibuxInstallError).toContain("No matching distribution found for nbx-code");
    expect(studio.nibuxStatus.available).toBe(false);
  });
});

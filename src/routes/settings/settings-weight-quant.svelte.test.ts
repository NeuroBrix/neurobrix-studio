import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { userEvent } from "vitest/browser";
import { render } from "vitest-browser-svelte";
import { i18n } from "#lib/i18n/index.svelte.js";
import { DEFAULT_SETTINGS, migrateSettings } from "#lib/services/studio.js";
import { studio } from "#lib/states/studio.svelte.js";
import SettingsPage from "./+page.svelte";

function setupSettingsIPC() {
  mockIPC((command) => {
    if (command === "engine_discovery") {
      return { state: "compatible", engine_version: "0.8.2" };
    }
    if (command === "engine_serve_flags") {
      return {
        flags: ["--quantize-weights", "--drop-original-weights", "--kv-quant"],
        weightQuantModes: ["none", "int8", "int4", "int4_hadamard"],
        error: null,
      };
    }
    if (command === "engine_check_release") {
      return {
        currentVersion: "0.8.2",
        latestVersion: "0.8.2",
        updateAvailable: false,
      };
    }
    if (command === "storage_report") {
      return {
        dryRun: true,
        store: { dir: "/s", archives: 0, partials: 0, unverified: 0, bytes: 0 },
        cache: { dir: "/c", models: 0, leftovers: 0, bytes: 0 },
        freedBytes: 0,
        kept: [],
        failed: [],
      };
    }
    if (command === "keep_archive_get") {
      return { key: "keep_archive", value: false, default: false };
    }
    if (command === "get_app_info") {
      return { version: "0.1.5", os: "Linux", architecture: "x86_64" };
    }
    throw new Error(`Unexpected native command: ${command}`);
  });
}

beforeEach(() => {
  i18n.setLocale("en");
  studio.settings = { ...DEFAULT_SETTINGS };
  studio.catalog = { families: [], totalModels: 0, hubReachable: true };
  studio.selectedModel = null;
  studio.releaseCheck = null;
  studio.upgradeOutcome = null;
  vi.stubGlobal("isTauri", true);
});

afterEach(() => {
  clearMocks();
  vi.unstubAllGlobals();
  studio.releaseCheck = null;
  studio.upgradeOutcome = null;
  i18n.setLocale("en");
});

test("migrateSettings preserves int4 and int4_hadamard weight quantization modes", () => {
  for (const mode of ["none", "int8", "int4", "int4_hadamard"] as const) {
    const migrated = migrateSettings({ ...DEFAULT_SETTINGS, weightQuant: mode });
    expect(migrated.weightQuant).toBe(mode);
  }
});

for (const backend of ["auto", "compiled"] as const) {
  test(`allows selecting int4 and int4_hadamard when backend is ${backend}`, async () => {
    studio.settings = { ...DEFAULT_SETTINGS, backend, weightQuant: "none" };
    setupSettingsIPC();

    const screen = await render(SettingsPage);

    const int4Btn = screen.getByTestId("weight-quant-option-int4");
    const int4HadamardBtn = screen.getByTestId("weight-quant-option-int4_hadamard");

    await expect.element(int4Btn).toHaveAttribute("aria-disabled", "false");
    await expect.element(int4HadamardBtn).toHaveAttribute("aria-disabled", "false");

    await userEvent.click(int4Btn.element());
    await expect.element(int4Btn).toHaveAttribute("aria-pressed", "true");

    await userEvent.click(int4HadamardBtn.element());
    await expect.element(int4HadamardBtn).toHaveAttribute("aria-pressed", "true");
  });
}

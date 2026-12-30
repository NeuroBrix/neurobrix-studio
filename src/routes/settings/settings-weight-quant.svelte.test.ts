import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { userEvent } from "vitest/browser";
import { render } from "vitest-browser-svelte";
import { i18n } from "#lib/i18n/index.svelte.js";
import { announced } from "#lib/services/capabilities.fixture.js";
import { DEFAULT_SETTINGS, migrateSettings } from "#lib/services/studio.js";
import { studio } from "#lib/states/studio.svelte.js";
import SettingsPage from "./+page.svelte";

function setupSettingsIPC() {
  mockIPC((command) => {
    if (command === "engine_discovery") {
      return { state: "compatible", engine_version: "0.8.3" };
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
        currentVersion: "0.8.3",
        latestVersion: "0.8.3",
        updateAvailable: false,
      };
    }
    if (command === "settings_save") {
      return null;
    }
    if (command === "catalog_fetch") {
      return { families: [], totalModels: 0, hubReachable: true };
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
  studio.serveStatus = { state: "stopped", port: DEFAULT_SETTINGS.servePort };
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

test("disables unsupported serve_options, request_options, and per-branch weight_quant modes with explicit reasons and shows Restart banner on save", async () => {
  studio.settings = { ...DEFAULT_SETTINGS, backend: "compiled", weightQuant: "none" };
  studio.serveStatus = {
    state: "running_owned",
    model: "org/image-model",
    baseUrl: "http://127.0.0.1:8765/v1",
    port: DEFAULT_SETTINGS.servePort,
    capabilities: {
      ...announced("image"),
      serve_options: {
        decode_session: {
          supported: false,
          reason: "Flow 'diffusion' has no KV decode session.",
          flags: [
            "--max-context",
            "--kv-quant",
            "--hicache-l2-mb",
            "--hicache-l3-dir",
            "--no-compact",
          ],
          choices: [],
          unavailable: {},
        },
        weight_quant: {
          supported: true,
          reason: null,
          flags: ["--quantize-weights"],
          choices: ["none", "int8", "int4", "int4_hadamard"],
          unavailable: {},
          branches: {
            pytorch: {
              choices: ["none", "int8"],
              unavailable: {
                int4: "Requires cc >= 7.5 on PyTorch branch.",
                int4_hadamard: "Requires cc >= 7.5 on PyTorch branch.",
              },
            },
          },
        },
      },
      request_options: {
        temperature: {
          cli_flag: "--temperature",
          api_field: "temperature",
          kind: "number",
          supported: false,
          conditional: false,
          condition: null,
          reason: "Image diffusion ignores sampling temperature.",
          modes: [],
          default: null,
          choices: null,
        },
      },
    },
  };
  setupSettingsIPC();

  const screen = await render(SettingsPage);

  await expect.element(screen.getByTestId("setting-kv-quant")).toBeDisabled();
  await expect
    .element(screen.getByTestId("reason-kv-quant"))
    .toHaveTextContent("Flow 'diffusion' has no KV decode session.");
  await expect.element(screen.getByTestId("setting-max-context")).toBeDisabled();
  await expect.element(screen.getByTestId("setting-temperature")).toBeDisabled();
  await expect
    .element(screen.getByTestId("reason-temperature"))
    .toHaveTextContent("Image diffusion ignores sampling temperature.");

  // Per-branch weight_quant unavailable modes are disabled with explicit reason
  await expect
    .element(screen.getByTestId("weight-quant-option-int4"))
    .toHaveAttribute("aria-disabled", "true");
  await expect.element(screen.getByTestId("weight-quant-unavailable-reasons")).toBeVisible();
  expect(screen.getByTestId("weight-quant-unavailable-reasons").element().textContent).toContain(
    "Requires cc >= 7.5 on PyTorch branch.",
  );

  // Changing a serve setting and saving shows the Restart banner
  const portInput = screen.getByLabelText(i18n.t.settings.portLabel);
  await userEvent.clear(portInput.element());
  await userEvent.type(portInput.element(), "8766");
  await userEvent.click(
    screen.getByRole("button", { name: i18n.t.settings.saveSettings }).element(),
  );

  await expect.element(screen.getByTestId("settings-restart-banner")).toBeVisible();
});

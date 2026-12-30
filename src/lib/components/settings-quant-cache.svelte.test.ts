import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { userEvent } from "vitest/browser";
import { render } from "vitest-browser-svelte";
import { i18n } from "#lib/i18n/index.svelte.js";
import type { ModelQuantCacheStatus } from "#lib/services/quant-cache.js";
import { type CatalogModel, DEFAULT_SETTINGS } from "#lib/services/studio.js";
import { studio } from "#lib/states/studio.svelte.js";
import SettingsQuantCache from "./settings-quant-cache.svelte";

const SAMPLE_MODEL: CatalogModel = {
  slug: "Qwen/Qwen3-8B",
  name: "Qwen3 8B",
  org: "Qwen",
  category: "LLM",
  family: "Qwen3",
  description: "Test model",
  license: "Apache-2.0",
  fileSizeBytes: 14_800_000_000,
  installed: true,
  conversational: true,
};

beforeEach(() => {
  i18n.setLocale("en");
  studio.settings = { ...DEFAULT_SETTINGS };
  studio.catalog = {
    families: [{ id: "Qwen3", models: [SAMPLE_MODEL] }],
    totalModels: 1,
    hubReachable: true,
  };
  studio.selectedModel = SAMPLE_MODEL;
  studio.pendingDownloadModel = null;
  studio.serveStatus = { state: "stopped", port: DEFAULT_SETTINGS.servePort };
  vi.stubGlobal("isTauri", true);
});

afterEach(() => {
  clearMocks();
  vi.unstubAllGlobals();
  studio.selectedModel = null;
  studio.pendingDownloadModel = null;
  studio.serveStatus = { state: "stopped", port: DEFAULT_SETTINGS.servePort };
  studio.catalog = { families: [], totalModels: 0, hubReachable: true };
  i18n.setLocale("en");
});

test("clarifies --drop-original-weights as disk cache only and locks uncached modes when originals are dropped", async () => {
  const droppedStatus: ModelQuantCacheStatus = {
    modelSlug: SAMPLE_MODEL.slug,
    cacheStatus: "originals_dropped",
    hasOriginalWeights: false,
    originalBytes: 0,
    cachedQuantModes: ["int8"],
    variantBytes: { int8: 7_400_000_000 },
  };
  mockIPC((cmd) => {
    if (cmd === "inspect_model_quant_cache") return droppedStatus;
    if (cmd === "preview_model_plan") {
      return { state: "unavailable", reason: { code: "tauri_runtime_required" } };
    }
    throw new Error(`Unexpected command: ${cmd}`);
  });

  const onSelectWeightQuant = vi.fn();
  const onToggleDropOriginalWeights = vi.fn();

  const screen = await render(SettingsQuantCache, {
    weightQuant: "int8",
    dropOriginalWeights: false,
    quantSupported: true,
    dropFlagSupported: true,
    onSelectWeightQuant,
    onToggleDropOriginalWeights,
  });

  await expect
    .element(screen.getByText(/Remove original weights from disk cache after quantization/))
    .toBeVisible();
  await expect
    .element(
      screen.getByText(
        /Deletes the original model weights from your local disk cache after the quantized cache is written/,
      ),
    )
    .toBeVisible();

  const noneBtn = screen.getByTestId("weight-quant-option-none");
  const int8Btn = screen.getByTestId("weight-quant-option-int8");
  const int4Btn = screen.getByTestId("weight-quant-option-int4");

  await expect.element(noneBtn).toHaveAttribute("aria-disabled", "true");
  await expect.element(int8Btn).toHaveAttribute("aria-disabled", "false");
  await expect.element(int4Btn).toHaveAttribute("aria-disabled", "true");

  // Attempting to hover or click locked int4 must NOT change mode, and must display lock explanation + re-download CTA
  await userEvent.hover(int4Btn.element());
  (int4Btn.element() as HTMLButtonElement).click();
  expect(onSelectWeightQuant).not.toHaveBeenCalled();

  const banner = screen.getByTestId("quant-originals-locked-banner");
  await expect.element(banner).toBeVisible();
  expect(banner.element().textContent ?? "").toContain(
    "Original weights were removed from your disk cache after quantizing to int8.",
  );

  const openSpy = vi.spyOn(studio, "openDownloadModal");
  const redownloadBtn = screen.getByTestId("redownload-original-weights-btn");
  await expect.element(redownloadBtn).toBeVisible();
  await userEvent.click(redownloadBtn.element());
  expect(openSpy).toHaveBeenCalledWith(SAMPLE_MODEL, { replace: true });
  expect(studio.pendingDownloadModel?.slug).toBe(SAMPLE_MODEL.slug);
});

test("offers purge prompt when originals are on disk and switching int8 -> int4, and supports per-variant clear", async () => {
  const withOriginals: ModelQuantCacheStatus = {
    modelSlug: SAMPLE_MODEL.slug,
    cacheStatus: "ready",
    hasOriginalWeights: true,
    originalBytes: 14_800_000_000,
    cachedQuantModes: ["int8"],
    variantBytes: { int8: 7_400_000_000 },
  };
  let purged = false;
  mockIPC((cmd) => {
    if (cmd === "inspect_model_quant_cache") {
      return purged ? { ...withOriginals, cachedQuantModes: [], variantBytes: {} } : withOriginals;
    }
    if (cmd === "purge_model_quant_cache") {
      purged = true;
      return {
        freedBytes: 7_400_000_000,
        status: { ...withOriginals, cachedQuantModes: [], variantBytes: {} },
      };
    }
    throw new Error(`Unexpected command: ${cmd}`);
  });

  const screen = await render(SettingsQuantCache, {
    weightQuant: "int4",
    dropOriginalWeights: false,
    quantSupported: true,
    dropFlagSupported: true,
    onSelectWeightQuant: vi.fn(),
    onToggleDropOriginalWeights: vi.fn(),
  });

  const prompt = screen.getByTestId("quant-purge-prompt");
  await expect.element(prompt).toBeVisible();
  expect(prompt.element().textContent ?? "").toContain("int8");
  expect(prompt.element().textContent ?? "").toContain("int4");

  const purgeBtn = screen.getByTestId("purge-previous-quant-btn-int8");
  await userEvent.click(purgeBtn.element());

  await expect.element(screen.getByText(/Purged int8 quantized cache/)).toBeVisible();
  expect(purged).toBe(true);
});

test("does not false-lock Original (none) when cacheStatus is unknown or not_installed, and gates unsupported int4", async () => {
  const unknownStatus: ModelQuantCacheStatus = {
    modelSlug: SAMPLE_MODEL.slug,
    cacheStatus: "unknown",
    hasOriginalWeights: false,
    originalBytes: 0,
    cachedQuantModes: [],
    variantBytes: {},
  };
  mockIPC((cmd) => {
    if (cmd === "inspect_model_quant_cache") return unknownStatus;
    throw new Error(`Unexpected command: ${cmd}`);
  });

  const onSelectWeightQuant = vi.fn();
  const screen = await render(SettingsQuantCache, {
    weightQuant: "none",
    dropOriginalWeights: false,
    quantSupported: true,
    dropFlagSupported: true,
    supportedModes: ["none", "int8"],
    onSelectWeightQuant,
    onToggleDropOriginalWeights: vi.fn(),
  });

  await expect
    .element(screen.getByTestId("weight-quant-option-none"))
    .toHaveAttribute("aria-disabled", "false");
  await expect
    .element(screen.getByTestId("weight-quant-option-int8"))
    .toHaveAttribute("aria-disabled", "false");
  await expect
    .element(screen.getByTestId("weight-quant-option-int4"))
    .toHaveAttribute("aria-disabled", "true");
  await expect
    .element(screen.getByTestId("weight-quant-option-int4_hadamard"))
    .toHaveAttribute("aria-disabled", "true");
  await expect.element(screen.getByText(/Disk cache status unavailable/)).toBeVisible();
  expect(screen.getByTestId("quant-originals-locked-banner").query()).toBeNull();

  (screen.getByTestId("weight-quant-option-int4").element() as HTMLButtonElement).click();
  (screen.getByTestId("weight-quant-option-int4_hadamard").element() as HTMLButtonElement).click();
  expect(onSelectWeightQuant).not.toHaveBeenCalled();
});

test("renders and allows selecting int4_hadamard when supported by the engine", async () => {
  const readyStatus: ModelQuantCacheStatus = {
    modelSlug: SAMPLE_MODEL.slug,
    cacheStatus: "ready",
    hasOriginalWeights: true,
    originalBytes: 14_800_000_000,
    cachedQuantModes: [],
    variantBytes: {},
  };
  mockIPC((cmd) => {
    if (cmd === "inspect_model_quant_cache") return readyStatus;
    throw new Error(`Unexpected command: ${cmd}`);
  });

  const onSelectWeightQuant = vi.fn();
  const screen = await render(SettingsQuantCache, {
    weightQuant: "none",
    dropOriginalWeights: false,
    quantSupported: true,
    dropFlagSupported: true,
    supportedModes: ["none", "int8", "int4", "int4_hadamard"],
    onSelectWeightQuant,
    onToggleDropOriginalWeights: vi.fn(),
  });

  const hadamardBtn = screen.getByTestId("weight-quant-option-int4_hadamard");
  await expect.element(hadamardBtn).toBeVisible();
  await expect.element(hadamardBtn).toHaveAttribute("aria-disabled", "false");
  await userEvent.click(hadamardBtn.element());
  expect(onSelectWeightQuant).toHaveBeenCalledWith("int4_hadamard");
});

test("refuses purge in UI when the inspected model is currently being served", async () => {
  const withOriginals: ModelQuantCacheStatus = {
    modelSlug: SAMPLE_MODEL.slug,
    cacheStatus: "ready",
    hasOriginalWeights: true,
    originalBytes: 14_800_000_000,
    cachedQuantModes: ["int8"],
    variantBytes: { int8: 7_400_000_000 },
  };
  studio.serveStatus = {
    state: "running_owned",
    model: SAMPLE_MODEL.slug,
    baseUrl: "http://127.0.0.1:8765/v1",
    port: 8765,
  };
  let purgeCalled = false;
  mockIPC((cmd) => {
    if (cmd === "inspect_model_quant_cache") return withOriginals;
    if (cmd === "purge_model_quant_cache") {
      purgeCalled = true;
      throw new Error("Should not purge while serving");
    }
    throw new Error(`Unexpected command: ${cmd}`);
  });

  const screen = await render(SettingsQuantCache, {
    weightQuant: "int4",
    dropOriginalWeights: false,
    quantSupported: true,
    dropFlagSupported: true,
    onSelectWeightQuant: vi.fn(),
    onToggleDropOriginalWeights: vi.fn(),
  });

  await expect.element(screen.getByTestId("quant-cache-serve-active-notice")).toBeVisible();
  await expect.element(screen.getByTestId("clear-quant-cache-int8")).toBeDisabled();
  await expect.element(screen.getByTestId("purge-previous-quant-btn-int8")).toBeDisabled();
  expect(purgeCalled).toBe(false);
});

test("blocks mode selection when cache inspection is unresolved or failed", async () => {
  mockIPC((cmd) => {
    if (cmd === "inspect_model_quant_cache") {
      throw new Error("Engine cache inspection failed");
    }
    throw new Error(`Unexpected command: ${cmd}`);
  });

  const onSelectWeightQuant = vi.fn();
  const screen = await render(SettingsQuantCache, {
    weightQuant: "none",
    dropOriginalWeights: false,
    quantSupported: true,
    dropFlagSupported: true,
    onSelectWeightQuant,
    onToggleDropOriginalWeights: vi.fn(),
  });

  await expect.element(screen.getByText(/Engine cache inspection failed/)).toBeVisible();
  await expect
    .element(screen.getByTestId("weight-quant-option-int4"))
    .toHaveAttribute("aria-disabled", "true");
  (screen.getByTestId("weight-quant-option-int4").element() as HTMLButtonElement).click();
  expect(onSelectWeightQuant).not.toHaveBeenCalled();
});

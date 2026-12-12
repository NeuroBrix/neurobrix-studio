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
  vi.stubGlobal("isTauri", true);
});

afterEach(() => {
  clearMocks();
  vi.unstubAllGlobals();
  studio.selectedModel = null;
  studio.pendingDownloadModel = null;
  studio.catalog = { families: [], totalModels: 0, hubReachable: true };
  i18n.setLocale("en");
});

test("clarifies --drop-original-weights as disk cache only and locks uncached modes when originals are dropped", async () => {
  const droppedStatus: ModelQuantCacheStatus = {
    modelSlug: SAMPLE_MODEL.slug,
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
    .element(screen.getByText(/RAM and VRAM are always released automatically after quantization/))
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

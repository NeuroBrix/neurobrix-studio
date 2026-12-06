import { afterEach, describe, expect, test, vi } from "vitest";
import type { CatalogModel } from "#lib/services/studio.js";

const native = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {},
  invoke: (...args: unknown[]) => native.invoke(...args),
  isTauri: () => true,
}));

import { studio } from "./studio.svelte.js";

const MODEL_A: CatalogModel = {
  slug: "org/model-a",
  name: "Model A",
  org: "org",
  category: "LLM",
  family: "Llama",
  description: "First",
  license: "MIT",
  fileSizeBytes: 2_000_000_000,
  installed: false,
  conversational: true,
};

const MODEL_B: CatalogModel = {
  slug: "org/model-b",
  name: "Model B",
  org: "org",
  category: "LLM",
  family: "Llama",
  description: "Second",
  license: "MIT",
  fileSizeBytes: 12_000_000_000,
  installed: false,
  conversational: true,
};

function makePlanRecord(model: string, strategyTier: "all_gpu" | "partial_offload") {
  return {
    schema: "neurobrix.plan/1",
    model,
    family: "Llama",
    gpus: [
      {
        index: 0,
        name: "NVIDIA RTX 4090",
        brand: "nvidia",
        architecture: "ada",
        unifiedMemory: false,
        totalMb: 24576,
        freeMb: 22000,
        memoryBytes: 24576 * 1024 * 1024,
      },
    ],
    cardMemoryMb: 24576,
    cardFreeMb: 22000,
    downloadSizeBytes: 2_000_000_000,
    downloadSizeMb: 1907.35,
    totalWeightsBytes: 2_000_000_000,
    totalWeightsMb: 1907.35,
    memoryNeedBytes: 4_000_000_000,
    memoryNeedMb: 3814.7,
    strategy: strategyTier === "all_gpu" ? "single_gpu" : "expert_store",
    strategyLabel: strategyTier === "all_gpu" ? "Single GPU" : "Partial offload",
    strategyTier,
    needsConsent: false,
    estimateS: null,
    estimateDisplay: null,
    why: null,
    dtype: "bfloat16",
  };
}

describe("StudioState download plan preview", () => {
  afterEach(() => {
    native.invoke.mockReset();
    void studio.closeDownloadModal();
  });

  test("ignores stale plan response when switching models before the first request resolves", async () => {
    let resolveFirst!: (val: unknown) => void;
    let resolveSecond!: (val: unknown) => void;

    native.invoke.mockImplementation((command: string, args?: Record<string, unknown>) => {
      if (command !== "preview_model_plan") {
        throw new Error(`Unexpected command ${command}`);
      }
      if (args?.modelSlug === MODEL_A.slug) {
        return new Promise((resolve) => {
          resolveFirst = resolve;
        });
      }
      if (args?.modelSlug === MODEL_B.slug) {
        return new Promise((resolve) => {
          resolveSecond = resolve;
        });
      }
      throw new Error(`Unexpected slug ${String(args?.modelSlug)}`);
    });

    studio.openDownloadModal(MODEL_A);
    expect(studio.downloadPlanLoading).toBe(true);

    studio.openDownloadModal(MODEL_B);
    expect(studio.downloadPlanLoading).toBe(true);

    resolveSecond({ state: "available", plan: makePlanRecord(MODEL_B.slug, "partial_offload") });
    await vi.waitFor(() => expect(studio.downloadPlanLoading).toBe(false));
    expect(studio.downloadPlan?.model).toBe(MODEL_B.slug);
    expect(studio.downloadPlan?.strategyTier).toBe("partial_offload");

    resolveFirst({ state: "available", plan: makePlanRecord(MODEL_A.slug, "all_gpu") });
    await Promise.resolve();
    await Promise.resolve();

    expect(studio.downloadPlan?.model).toBe(MODEL_B.slug);
    expect(studio.downloadPlan?.strategyTier).toBe("partial_offload");
  });

  test("ignores in-flight plan response if the modal is closed before it resolves", async () => {
    let resolvePending!: (val: unknown) => void;
    native.invoke.mockImplementation(
      () =>
        new Promise((resolve) => {
          resolvePending = resolve;
        }),
    );

    studio.openDownloadModal(MODEL_A);
    expect(studio.downloadPlanLoading).toBe(true);

    await studio.closeDownloadModal();
    expect(studio.downloadPlanLoading).toBe(false);
    expect(studio.downloadPlan).toBeNull();

    resolvePending({ state: "available", plan: makePlanRecord(MODEL_A.slug, "all_gpu") });
    await Promise.resolve();
    await Promise.resolve();

    expect(studio.downloadPlan).toBeNull();
    expect(studio.downloadPlanLoading).toBe(false);
    expect(studio.downloadPlanDaemonNote).toBeNull();
  });

  test("preserves daemonNote from CLI fallback and clears it when switching models", async () => {
    native.invoke.mockResolvedValueOnce({
      state: "available",
      plan: makePlanRecord(MODEL_A.slug, "all_gpu"),
      daemonNote: { code: "http_error", status: 500, detail: "worker failed" },
    });

    studio.openDownloadModal(MODEL_A);
    await vi.waitFor(() => expect(studio.downloadPlanLoading).toBe(false));
    expect(studio.downloadPlanDaemonNote).toEqual({
      code: "http_error",
      status: 500,
      detail: "worker failed",
    });

    native.invoke.mockResolvedValueOnce({
      state: "available",
      plan: makePlanRecord(MODEL_B.slug, "partial_offload"),
      daemonNote: null,
    });
    studio.openDownloadModal(MODEL_B);
    expect(studio.downloadPlanDaemonNote).toBeNull();
    await vi.waitFor(() => expect(studio.downloadPlanLoading).toBe(false));
    expect(studio.downloadPlanDaemonNote).toBeNull();
  });
});

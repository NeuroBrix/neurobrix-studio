import * as v from "valibot";
import { beforeEach, describe, expect, test, vi } from "vitest";
import {
  type ModelPlanPreview,
  modelPlanOutcomeSchema,
  modelPlanPreviewSchema,
  previewModelPlan,
  resolvePlanBytes,
} from "./studio.js";

const native = vi.hoisted(() => ({ isTauri: vi.fn(), invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {},
  isTauri: native.isTauri,
  invoke: native.invoke,
}));

const BASE_PLAN: ModelPlanPreview = {
  schema: "neurobrix.plan/1",
  model: "Qwen/Qwen3-8B",
  family: "Qwen3",
  gpus: [
    {
      index: 0,
      name: "Tesla V100-SXM2-32GB",
      brand: "nvidia",
      architecture: "volta",
      unifiedMemory: false,
      totalMb: 32768,
      freeMb: 31500,
      memoryBytes: 34_359_738_368,
    },
  ],
  cardMemoryMb: 32768,
  cardFreeMb: 31500,
  downloadSizeBytes: 8_589_934_592,
  downloadSizeMb: 8192,
  totalWeightsBytes: 8_589_934_592,
  totalWeightsMb: 8192,
  memoryNeedBytes: 10_737_418_240,
  memoryNeedMb: 10240,
  strategy: "single_gpu",
  strategyLabel: "All on one GPU",
  strategyTier: "all_gpu",
  needsConsent: false,
  estimateS: null,
  estimateDisplay: null,
  why: "Fits in single GPU VRAM",
  dtype: "bfloat16",
};

describe("modelPlanPreviewSchema & previewModelPlan", () => {
  beforeEach(() => {
    native.isTauri.mockReset().mockReturnValue(true);
    native.invoke.mockReset();
  });

  test.each(["all_gpu", "partial_offload", "slow_consent", "cpu"] as const)(
    "parses strategyTier %s cleanly without refusal",
    (tier) => {
      const candidate = {
        ...BASE_PLAN,
        strategyTier: tier,
        needsConsent: tier === "slow_consent",
        estimateS: tier === "slow_consent" ? 4200 : null,
        estimateDisplay: tier === "slow_consent" ? "~1h 10m" : null,
      };
      const parsed = v.safeParse(modelPlanPreviewSchema, candidate);
      expect(parsed.success).toBe(true);
    },
  );

  test("accepts null and omitted optional fields", () => {
    const minimal = {
      schema: "neurobrix.plan/1",
      model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
      family: null,
      gpus: [],
      cardMemoryMb: null,
      cardFreeMb: null,
      downloadSizeBytes: null,
      downloadSizeMb: null,
      totalWeightsBytes: null,
      totalWeightsMb: null,
      memoryNeedBytes: null,
      memoryNeedMb: null,
      strategy: "lazy_sequential",
      strategyLabel: "CPU fallback",
      strategyTier: "cpu",
      needsConsent: true,
      estimateS: null,
      estimateDisplay: null,
      why: null,
      dtype: null,
    };
    expect(v.safeParse(modelPlanPreviewSchema, minimal).success).toBe(true);

    const outcome = v.safeParse(modelPlanOutcomeSchema, {
      state: "unavailable",
      reason: "Plan inputs not published on Hub.",
    });
    expect(outcome.success).toBe(true);
  });

  test("rejects unknown strategyTier values", () => {
    const invalid = { ...BASE_PLAN, strategyTier: "refused" };
    expect(v.safeParse(modelPlanPreviewSchema, invalid).success).toBe(false);
  });

  test("previewModelPlan forwards slug and validates engine response", async () => {
    native.invoke.mockResolvedValue({ state: "available", plan: BASE_PLAN });
    const result = await previewModelPlan("Qwen/Qwen3-8B", true);
    expect(native.invoke).toHaveBeenCalledWith("preview_model_plan", {
      modelSlug: "Qwen/Qwen3-8B",
      forceHub: true,
    });
    expect(result).toEqual({ state: "available", plan: BASE_PLAN });
  });

  test("previewModelPlan returns non-fatal unavailable state outside Tauri", async () => {
    native.isTauri.mockReturnValue(false);
    const result = await previewModelPlan("Qwen/Qwen3-8B");
    expect(result.state).toBe("unavailable");
  });

  test("resolvePlanBytes prefers positive bytes and converts MB cleanly", () => {
    expect(resolvePlanBytes(1_048_576, 2)).toBe(1_048_576);
    expect(resolvePlanBytes(null, 512)).toBe(512 * 1024 * 1024);
    expect(resolvePlanBytes(null, null)).toBeNull();
    expect(resolvePlanBytes(0, 0)).toBeNull();
  });
});

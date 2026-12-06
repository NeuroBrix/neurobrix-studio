import * as v from "valibot";
import { beforeEach, describe, expect, test, vi } from "vitest";
import { ar } from "#lib/i18n/locales/ar.js";
import { en } from "#lib/i18n/locales/en.js";
import { es } from "#lib/i18n/locales/es.js";
import { fr } from "#lib/i18n/locales/fr.js";
import {
  formatBytes,
  formatDaemonChannelNote,
  formatPlanBytes,
  formatPlanUnavailableReason,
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
      reason: {
        code: "daemon_definitive",
        issue: { code: "http_error", status: 404, detail: "Plan inputs not published on Hub." },
      },
    });
    expect(outcome.success).toBe(true);

    const bothFailed = v.safeParse(modelPlanOutcomeSchema, {
      state: "unavailable",
      reason: {
        code: "both_channels_failed",
        daemon: { code: "not_running" },
        cli: { code: "engine_not_installed" },
      },
    });
    expect(bothFailed.success).toBe(true);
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

  test("resolvePlanBytes prefers positive bytes and converts MB cleanly, preserving 0 only with allowZero", () => {
    expect(resolvePlanBytes(1_048_576, 2)).toBe(1_048_576);
    expect(resolvePlanBytes(null, 512)).toBe(512 * 1024 * 1024);
    expect(resolvePlanBytes(null, null)).toBeNull();
    expect(resolvePlanBytes(0, 0)).toBeNull();
    expect(resolvePlanBytes(null, 0, { allowZero: true })).toBe(0);
    expect(resolvePlanBytes(0, null, { allowZero: true })).toBe(0);
    expect(formatBytes(0)).toBe("—");
    expect(formatPlanBytes(0)).toBe("0 B");
    expect(formatPlanBytes(null)).toBe("—");
  });

  test("localizes structured unavailable reasons and daemon CLI notes across all locales without 'cannot run'", () => {
    const bothFailed = {
      code: "both_channels_failed" as const,
      daemon: { code: "not_running" as const },
      cli: { code: "engine_not_installed" as const },
    };
    const unsupported = {
      code: "both_channels_failed" as const,
      daemon: { code: "http_error" as const, status: 500, detail: "internal" },
      cli: { code: "plan_command_unsupported" as const },
    };
    for (const dict of [en, fr, es, ar]) {
      const msg1 = formatPlanUnavailableReason(bothFailed, dict);
      const msg2 = formatPlanUnavailableReason(unsupported, dict);
      expect(msg1.toLowerCase()).not.toContain("cannot run");
      expect(msg2.toLowerCase()).not.toContain("cannot run");
      expect(msg1).toContain("/v1/plan");
      expect(msg1).toContain("neurobrix plan");
      expect(msg2).toContain("500");
      expect(msg2).toContain("neurobrix plan");
      const note = formatDaemonChannelNote(
        { code: "http_error", status: 502, detail: "bad gateway" },
        dict,
      );
      expect(note).toContain("neurobrix plan");
      expect(note).toContain("/v1/plan");
      expect(note).toContain("502");
    }
  });
});

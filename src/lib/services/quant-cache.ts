import { invoke, isTauri } from "@tauri-apps/api/core";
import * as v from "valibot";

export type WeightQuantMode = "none" | "int8" | "int4";

export const WEIGHT_QUANT_MODES: readonly WeightQuantMode[] = ["none", "int8", "int4"];

export const quantCacheStateSchema = v.picklist([
  "unknown",
  "not_installed",
  "ready",
  "originals_dropped",
]);

export type QuantCacheState = v.InferOutput<typeof quantCacheStateSchema>;

export const modelQuantCacheStatusSchema = v.object({
  modelSlug: v.string(),
  cacheStatus: quantCacheStateSchema,
  hasOriginalWeights: v.boolean(),
  originalBytes: v.number(),
  cachedQuantModes: v.array(v.string()),
  variantBytes: v.record(v.string(), v.number()),
});

export type ModelQuantCacheStatus = v.InferOutput<typeof modelQuantCacheStatusSchema>;

export const purgeQuantCacheResultSchema = v.object({
  freedBytes: v.number(),
  status: modelQuantCacheStatusSchema,
});

export type PurgeQuantCacheResult = v.InferOutput<typeof purgeQuantCacheResultSchema>;

/**
 * Determine whether a quantization mode is locked because original precision weights were
 * dropped from disk (`hasOriginalWeights === false`) and `mode` is not already cached.
 * Cascaded lossy re-quantization (e.g. `int8 -> int4`) is forbidden.
 */
export function isQuantModeLocked(
  mode: WeightQuantMode,
  cache: ModelQuantCacheStatus | null,
): boolean {
  if (!cache || cache.cacheStatus !== "originals_dropped") {
    return false;
  }
  if (mode === "none") {
    return true;
  }
  return !cache.cachedQuantModes.includes(mode);
}

/**
 * When original weights are still on disk (`cacheStatus === "ready"`) and the user selects a
 * quantized target mode `M2`, return any previously cached quantized modes `M1 != M2` that can
 * be purged to reclaim disk space.
 */
export function getOtherCachedQuantModes(
  targetMode: WeightQuantMode,
  cache: ModelQuantCacheStatus | null,
): string[] {
  if (
    !cache ||
    cache.cacheStatus !== "ready" ||
    !cache.hasOriginalWeights ||
    targetMode === "none"
  ) {
    return [];
  }
  return cache.cachedQuantModes.filter((m) => m !== targetMode);
}

/** Primary cached quant mode label used in explanatory lock messages. */
export function primaryCachedQuantMode(cache: ModelQuantCacheStatus | null): string {
  return cache?.cachedQuantModes[0] ?? "quantized";
}

function parseWith<T extends v.BaseSchema<unknown, unknown, v.BaseIssue<unknown>>>(
  schema: T,
  label: string,
  raw: unknown,
): v.InferOutput<T> {
  const result = v.safeParse(schema, raw);
  if (!result.success) {
    const issue = result.issues[0];
    throw new Error(
      `Invalid ${label} response from engine: ${issue?.message ?? "schema mismatch"}`,
    );
  }
  return result.output;
}

export async function inspectModelQuantCache(modelSlug: string): Promise<ModelQuantCacheStatus> {
  if (!isTauri()) {
    return {
      modelSlug,
      cacheStatus: "unknown",
      hasOriginalWeights: false,
      originalBytes: 0,
      cachedQuantModes: [],
      variantBytes: {},
    };
  }
  const raw = await invoke<unknown>("inspect_model_quant_cache", { modelSlug });
  return parseWith(modelQuantCacheStatusSchema, "quant cache inspection", raw);
}

export async function purgeModelQuantCache(
  modelSlug: string,
  mode?: string | null,
): Promise<PurgeQuantCacheResult> {
  if (!isTauri()) {
    return {
      freedBytes: 0,
      status: {
        modelSlug,
        cacheStatus: "unknown",
        hasOriginalWeights: false,
        originalBytes: 0,
        cachedQuantModes: [],
        variantBytes: {},
      },
    };
  }
  const raw = await invoke<unknown>("purge_model_quant_cache", {
    modelSlug,
    mode: mode ?? null,
  });
  return parseWith(purgeQuantCacheResultSchema, "quant cache purge", raw);
}

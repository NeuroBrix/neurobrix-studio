import { invoke, isTauri } from "@tauri-apps/api/core";
import * as v from "valibot";

export const detectedGpuSchema = v.object({
  index: v.number(),
  name: v.string(),
  memory_bytes: v.optional(v.number(), 0),
  brand: v.optional(v.string(), ""),
  architecture: v.optional(v.string(), ""),
  unified_memory: v.optional(v.nullable(v.boolean())),
});

export type DetectedGpu = v.InferOutput<typeof detectedGpuSchema>;

export const engineBranchesSchema = v.object({
  torch: v.optional(v.nullable(v.string())),
  triton: v.optional(v.nullable(v.string())),
  validated_torch: v.optional(v.nullable(v.string())),
});

export type EngineBranches = v.InferOutput<typeof engineBranchesSchema>;

export const engineAvailabilitySchema = v.union([
  v.object({
    state: v.literal("compatible"),
    engine_version: v.string(),
    protocol_version: v.optional(v.string()),
    capabilities: v.optional(v.array(v.string())),
    hardware_profiles: v.optional(v.array(v.string())),
    gpus: v.optional(v.array(detectedGpuSchema)),
    branches: v.optional(v.nullable(engineBranchesSchema)),
  }),
  v.object({
    state: v.literal("incompatible"),
    engine_version: v.string(),
    supported_range: v.string(),
  }),
  v.object({
    state: v.literal("absent"),
  }),
  v.object({
    state: v.literal("unavailable"),
    reason: v.string(),
    diagnostics: v.optional(v.string()),
  }),
  v.object({
    state: v.literal("unsupported"),
    reason: v.string(),
  }),
  v.object({
    state: v.literal("contract_failure"),
    reason: v.string(),
    diagnostics: v.optional(v.string()),
  }),
]);

export type EngineAvailability = v.InferOutput<typeof engineAvailabilitySchema>;

export const engineDependencyKey = "engine:discovery";

export async function getEngineAvailability(): Promise<EngineAvailability> {
  if (!isTauri()) {
    return {
      state: "unavailable",
      reason: "Engine status is available in the desktop app, not in the browser preview.",
    };
  }

  try {
    const response: unknown = await invoke("engine_discovery");
    const paired = v.safeParse(engineAvailabilitySchema, response);
    if (paired.success) {
      return paired.output;
    }
    return {
      state: "contract_failure",
      reason: "The desktop shell returned an engine status this Studio build does not recognize.",
    };
  } catch (error) {
    return {
      state: "unavailable",
      reason: "Engine status could not be read from the desktop shell",
      diagnostics: error instanceof Error ? error.message : undefined,
    };
  }
}

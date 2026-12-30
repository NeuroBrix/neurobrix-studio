import { afterEach, describe, expect, test, vi } from "vitest";

const native = vi.hoisted(() => ({
  invoke: vi.fn(),
  isTauri: true,
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => native.invoke(...args),
  isTauri: () => native.isTauri,
}));

import {
  getOtherCachedQuantModes,
  inspectModelQuantCache,
  isQuantModeLocked,
  type ModelQuantCacheStatus,
  primaryCachedQuantMode,
  purgeModelQuantCache,
  WEIGHT_QUANT_MODES,
} from "./quant-cache.js";

describe("quant-cache state machine", () => {
  afterEach(() => {
    native.invoke.mockReset();
    native.isTauri = true;
  });

  test("exposes all four weight quantization modes including int4_hadamard", () => {
    expect(WEIGHT_QUANT_MODES).toEqual(["none", "int8", "int4", "int4_hadamard"]);
  });

  test("unlocks all modes when cache is null, ready, unknown, or not_installed", () => {
    expect(isQuantModeLocked("none", null)).toBe(false);
    expect(isQuantModeLocked("int8", null)).toBe(false);
    expect(isQuantModeLocked("int4", null)).toBe(false);
    expect(isQuantModeLocked("int4_hadamard", null)).toBe(false);

    const withOriginals: ModelQuantCacheStatus = {
      modelSlug: "Qwen/Qwen3-8B",
      cacheStatus: "ready",
      hasOriginalWeights: true,
      originalBytes: 14_000_000_000,
      cachedQuantModes: ["int8"],
      variantBytes: { int8: 7_500_000_000 },
    };
    expect(isQuantModeLocked("none", withOriginals)).toBe(false);
    expect(isQuantModeLocked("int8", withOriginals)).toBe(false);
    expect(isQuantModeLocked("int4", withOriginals)).toBe(false);

    for (const cacheStatus of ["unknown", "not_installed"] as const) {
      const nonDropped: ModelQuantCacheStatus = {
        modelSlug: "Qwen/Qwen3-8B",
        cacheStatus,
        hasOriginalWeights: false,
        originalBytes: 0,
        cachedQuantModes: [],
        variantBytes: {},
      };
      expect(isQuantModeLocked("none", nonDropped)).toBe(false);
      expect(isQuantModeLocked("int8", nonDropped)).toBe(false);
      expect(isQuantModeLocked("int4", nonDropped)).toBe(false);
    }
  });

  test("locks Original (none) and uncached modes only when cacheStatus is originals_dropped", () => {
    const droppedOriginals: ModelQuantCacheStatus = {
      modelSlug: "Qwen/Qwen3-8B",
      cacheStatus: "originals_dropped",
      hasOriginalWeights: false,
      originalBytes: 0,
      cachedQuantModes: ["int8"],
      variantBytes: { int8: 7_500_000_000 },
    };
    expect(isQuantModeLocked("none", droppedOriginals)).toBe(true);
    expect(isQuantModeLocked("int8", droppedOriginals)).toBe(false);
    expect(isQuantModeLocked("int4", droppedOriginals)).toBe(true);
    expect(isQuantModeLocked("int4_hadamard", droppedOriginals)).toBe(true);
    expect(primaryCachedQuantMode(droppedOriginals)).toBe("int8");
  });

  test("identifies superseded cached quant modes for purge prompt when switching M1 -> M2", () => {
    const withOriginalsAndInt8: ModelQuantCacheStatus = {
      modelSlug: "Qwen/Qwen3-8B",
      cacheStatus: "ready",
      hasOriginalWeights: true,
      originalBytes: 14_000_000_000,
      cachedQuantModes: ["int8"],
      variantBytes: { int8: 7_500_000_000 },
    };
    expect(getOtherCachedQuantModes("int4", withOriginalsAndInt8)).toEqual(["int8"]);
    expect(getOtherCachedQuantModes("int4_hadamard", withOriginalsAndInt8)).toEqual(["int8"]);
    expect(getOtherCachedQuantModes("int8", withOriginalsAndInt8)).toEqual([]);
    expect(getOtherCachedQuantModes("none", withOriginalsAndInt8)).toEqual([]);

    const dropped: ModelQuantCacheStatus = {
      ...withOriginalsAndInt8,
      cacheStatus: "originals_dropped",
      hasOriginalWeights: false,
      originalBytes: 0,
    };
    expect(getOtherCachedQuantModes("int4", dropped)).toEqual([]);
  });

  test("inspectModelQuantCache and purgeModelQuantCache validate IPC payloads", async () => {
    const status: ModelQuantCacheStatus = {
      modelSlug: "Qwen/Qwen3-8B",
      cacheStatus: "ready",
      hasOriginalWeights: true,
      originalBytes: 4096,
      cachedQuantModes: ["int8"],
      variantBytes: { int8: 2048 },
    };
    native.invoke.mockResolvedValueOnce(status);
    await expect(inspectModelQuantCache("Qwen/Qwen3-8B")).resolves.toEqual(status);
    expect(native.invoke).toHaveBeenCalledWith("inspect_model_quant_cache", {
      modelSlug: "Qwen/Qwen3-8B",
    });

    native.invoke.mockResolvedValueOnce({
      freedBytes: 2048,
      status: { ...status, cachedQuantModes: [], variantBytes: {} },
    });
    const purged = await purgeModelQuantCache("Qwen/Qwen3-8B", "int8");
    expect(purged.freedBytes).toBe(2048);
    expect(purged.status.cachedQuantModes).toEqual([]);
    expect(native.invoke).toHaveBeenCalledWith("purge_model_quant_cache", {
      modelSlug: "Qwen/Qwen3-8B",
      mode: "int8",
    });

    native.isTauri = false;
    await expect(inspectModelQuantCache("Qwen/Qwen3-8B")).rejects.toThrow(
      "Native Tauri runtime required",
    );
    await expect(purgeModelQuantCache("Qwen/Qwen3-8B", "int8")).rejects.toThrow(
      "Native Tauri runtime required",
    );
  });
});

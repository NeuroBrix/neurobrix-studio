import { afterEach, describe, expect, test, vi } from "vitest";
import { type CatalogModel, DEFAULT_SETTINGS } from "#lib/services/studio.js";

const native = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {
    onmessage: ((event: unknown) => void) | null = null;
  },
  invoke: (...args: unknown[]) => native.invoke(...args),
  isTauri: () => true,
}));

import { studio } from "./studio.svelte.js";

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

describe("StudioStore quantization flags & torch preflight", () => {
  afterEach(() => {
    native.invoke.mockReset();
    studio.settings = { ...DEFAULT_SETTINGS };
    studio.engineAvailability = { state: "absent" };
    studio.serveStatus = { state: "stopped", port: DEFAULT_SETTINGS.servePort };
    studio.torchPreflightIssue = null;
    studio.selectedModel = null;
    studio.serveStarting = false;
  });

  test("ensureServing blocks compiled mode on torch mismatch and switchToTritonAndServe launches with 0.8.1 flags", async () => {
    studio.settings = {
      ...DEFAULT_SETTINGS,
      backend: "compiled",
      weightQuant: "int4_hadamard",
      keepOriginalWeights: false,
      kvQuant: "fp8",
      ssdStreamBudgetMb: 512,
      chunkedPrefillTokens: 256,
      speculative: "ngram",
    };
    studio.engineAvailability = {
      state: "compatible",
      engine_version: "0.8.1",
      branches: { torch: "2.6.0+cu124", triton: "3.8.0" },
    };
    studio.selectedModel = SAMPLE_MODEL;

    await studio.ensureServing(SAMPLE_MODEL);
    expect(native.invoke).not.toHaveBeenCalled();
    expect(studio.torchPreflightIssue).toEqual({
      kind: "version_mismatch",
      installed: "2.6.0+cu124",
      expected: "2.14.0",
      tritonAvailable: true,
    });

    native.invoke.mockImplementation(async (command: string) => {
      if (command === "settings_save") return undefined;
      if (command === "serve_start") {
        return {
          state: "running_owned",
          model: SAMPLE_MODEL.slug,
          baseUrl: "http://127.0.0.1:8765/v1",
          port: 8765,
          runtimeQuant: { mode: "int4_hadamard", savedMb: 4096.0, quantTimeS: 2.5 },
        };
      }
      return undefined;
    });

    await studio.switchToTritonAndServe(SAMPLE_MODEL);
    expect(studio.settings.backend).toBe("triton");
    expect(studio.torchPreflightIssue).toBeNull();
    expect(studio.serveStatus.state).toBe("running_owned");

    const serveCall = native.invoke.mock.calls.find(([cmd]) => cmd === "serve_start");
    expect(serveCall?.[1]).toEqual({
      config: expect.objectContaining({
        model: SAMPLE_MODEL.slug,
        backend: "triton",
        weightQuant: "int4_hadamard",
        keepOriginalWeights: false,
        kvQuant: "fp8",
        ssdStreamBudgetMb: 512,
        chunkedPrefillTokens: 256,
        speculative: "ngram",
      }),
    });
  });

  test("extracts torchPreflightIssue from serve_start failure diagnostics", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, backend: "auto" };
    studio.engineAvailability = { state: "absent" };

    native.invoke.mockResolvedValueOnce({
      state: "failed",
      reason: "neurobrix serve exited before becoming ready (exit code: 1).",
      diagnostics:
        "RuntimeError: ZERO FALLBACK: this engine is validated with torch 2.14.0, no other; this environment has torch 2.6.0+cu124.",
    });

    await studio.ensureServing(SAMPLE_MODEL);
    expect(studio.torchPreflightIssue).toEqual({
      kind: "version_mismatch",
      installed: "2.6.0+cu124",
      expected: "2.14.0",
      tritonAvailable: true,
    });
  });
});

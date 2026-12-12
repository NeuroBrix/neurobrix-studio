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

describe("StudioStore optimization flags & torch preflight", () => {
  afterEach(() => {
    native.invoke.mockReset();
    studio.settings = { ...DEFAULT_SETTINGS };
    studio.engineAvailability = { state: "absent" };
    studio.serveStatus = { state: "stopped", port: DEFAULT_SETTINGS.servePort };
    studio.torchPreflightIssue = null;
    studio.backendSwitchedNotice = null;
    studio.selectedModel = null;
    studio.serveStarting = false;
  });

  test("ensureServing refreshes availability when absent (autoCheckUpdates off), blocks missing torch, and switchToTritonAndServe notifies & launches", async () => {
    studio.settings = {
      ...DEFAULT_SETTINGS,
      autoCheckUpdates: false,
      backend: "compiled",
      weightQuant: "int8",
      kvQuant: "fp8",
      ssdStreamBudgetMb: 512,
      chunkedPrefillTokens: 256,
      speculative: "ngram",
    };
    studio.engineAvailability = { state: "absent" };
    studio.selectedModel = SAMPLE_MODEL;

    native.invoke.mockImplementation(async (command: string) => {
      if (command === "engine_discovery") {
        return {
          state: "compatible",
          engine_version: "0.8.1",
          branches: { torch: null, triton: "3.8.0" },
        };
      }
      return undefined;
    });

    await studio.ensureServing(SAMPLE_MODEL);
    expect(native.invoke).toHaveBeenCalledWith("engine_discovery");
    expect(native.invoke).not.toHaveBeenCalledWith("serve_start", expect.anything());
    expect(studio.torchPreflightIssue).toEqual({
      kind: "missing",
      installed: null,
      expected: null,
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
          runtimeQuant: { mode: "int8", savedMb: 984.9, quantTimeS: 0.125 },
        };
      }
      return undefined;
    });

    await studio.switchToTritonAndServe(SAMPLE_MODEL);
    expect(studio.settings.backend).toBe("triton");
    expect(studio.backendSwitchedNotice).toBeTruthy();
    expect(studio.torchPreflightIssue).toBeNull();
    expect(studio.serveStatus.state).toBe("running_owned");

    const serveCall = native.invoke.mock.calls.find(([cmd]) => cmd === "serve_start");
    expect(serveCall?.[1]).toEqual({
      config: expect.objectContaining({
        model: SAMPLE_MODEL.slug,
        backend: "triton",
        weightQuant: "int8",
        kvQuant: "fp8",
        ssdStreamBudgetMb: 512,
        chunkedPrefillTokens: 256,
        speculative: "ngram",
      }),
    });
  });

  test("extracts torchPreflightIssue from verbatim engine v0.8.1 failure diagnostics", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, backend: "auto" };
    studio.engineAvailability = { state: "absent" };

    native.invoke.mockImplementation(async (command: string) => {
      if (command === "engine_discovery") {
        return { state: "absent" };
      }
      if (command === "serve_start") {
        return {
          state: "failed",
          reason: "neurobrix serve exited before becoming ready (exit code: 1).",
          diagnostics:
            "RuntimeError: ZERO FALLBACK: this engine is validated with torch 2.14.0, no other; this environment has torch 2.13.0+cu124: run 'neurobrix setup --branch pytorch' to install the validated torch==2.14.0 build matched to your OS, GPU, and driver",
        };
      }
      return undefined;
    });

    await studio.ensureServing(SAMPLE_MODEL);
    expect(studio.torchPreflightIssue).toEqual({
      kind: "version_mismatch",
      installed: "2.13.0+cu124",
      expected: "2.14.0",
      tritonAvailable: false,
    });
  });

  test("re-probes engine_discovery after a torch preflight block so Start 2 succeeds once torch is installed", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, backend: "sequential" };
    studio.engineAvailability = {
      state: "compatible",
      engine_version: "0.8.1",
      branches: { triton: "0.2.0" },
    };

    let torchInstalled = false;
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "engine_discovery") {
        return {
          state: "compatible",
          engine_version: "0.8.1",
          branches: torchInstalled ? { torch: "2.14.0", triton: "0.2.0" } : { triton: "0.2.0" },
        };
      }
      if (command === "serve_start") {
        return {
          state: "running_owned",
          model: SAMPLE_MODEL.slug,
          baseUrl: "http://127.0.0.1:8765/v1",
          port: 8765,
        };
      }
      return undefined;
    });

    await studio.ensureServing(SAMPLE_MODEL);
    expect(studio.torchPreflightIssue).toEqual({
      kind: "missing",
      installed: null,
      expected: null,
      tritonAvailable: true,
    });

    torchInstalled = true;
    await studio.ensureServing(SAMPLE_MODEL);
    expect(studio.torchPreflightIssue).toBeNull();
    expect(studio.serveStatus.state).toBe("running_owned");
    expect(native.invoke).toHaveBeenCalledWith(
      "serve_start",
      expect.objectContaining({
        config: expect.objectContaining({ backend: "sequential" }),
      }),
    );
  });

  test("bypasses Torch preflight when an external daemon is running and clears issue on backend change", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, backend: "compiled" };
    studio.engineAvailability = {
      state: "compatible",
      engine_version: "0.8.1",
      branches: { triton: "0.2.0" },
    };

    native.invoke.mockImplementation(async (command: string) => {
      if (command === "serve_status") {
        return {
          state: "running_external",
          models: [SAMPLE_MODEL.slug],
          baseUrl: "http://127.0.0.1:8765/v1",
          port: 8765,
        };
      }
      return undefined;
    });

    await studio.ensureServing(SAMPLE_MODEL);
    expect(studio.torchPreflightIssue).toBeNull();
    expect(studio.serveStatus.state).toBe("running_external");

    studio.torchPreflightIssue = {
      kind: "missing",
      installed: null,
      expected: null,
      tritonAvailable: true,
    };
    await studio.updateSettings({ ...studio.settings, backend: "triton" });
    expect(studio.torchPreflightIssue).toBeNull();
  });
});

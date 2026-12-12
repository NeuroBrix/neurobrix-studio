import { describe, expect, test } from "vitest";
import type { EngineAvailability } from "./engine-discovery.js";
import {
  backendRequiresTorch,
  checkTorchPreflight,
  formatTorchBackendLabel,
  parseTorchMismatchFromDiagnostics,
} from "./torch-preflight.js";

function makeCompatible(
  branches: { torch?: string | null; triton?: string | null } | null,
): EngineAvailability {
  return {
    state: "compatible",
    engine_version: "0.8.1",
    branches,
  };
}

describe("torch-preflight", () => {
  test("backendRequiresTorch identifies compiled/pytorch/sequential vs triton/auto", () => {
    expect(backendRequiresTorch("compiled")).toBe(true);
    expect(backendRequiresTorch("pytorch")).toBe(true);
    expect(backendRequiresTorch("sequential")).toBe(true);
    expect(backendRequiresTorch("triton")).toBe(false);
    expect(backendRequiresTorch("triton_sequential")).toBe(false);
    expect(backendRequiresTorch("auto", { torch: "2.13.0", triton: "3.8.0" })).toBe(false);
    expect(backendRequiresTorch("auto", { torch: "2.13.0", triton: null })).toBe(true);
  });

  test("checkTorchPreflight flags missing torch when compiled mode is selected", () => {
    expect(
      checkTorchPreflight("compiled", makeCompatible({ torch: null, triton: "3.8.0" })),
    ).toEqual({
      kind: "missing",
      installed: null,
      expected: null,
      tritonAvailable: true,
    });
    expect(
      checkTorchPreflight("triton", makeCompatible({ torch: null, triton: "3.8.0" })),
    ).toBeNull();
    expect(
      checkTorchPreflight("compiled", makeCompatible({ torch: "2.13.0+cu124", triton: "3.8.0" })),
    ).toBeNull();
  });

  test("formatTorchBackendLabel formats known backends and avoids --auto", () => {
    expect(formatTorchBackendLabel("auto")).toBe("auto");
    expect(formatTorchBackendLabel("compiled")).toBe("--compiled");
    expect(formatTorchBackendLabel("sequential")).toBe("--sequential");
    expect(formatTorchBackendLabel("triton_sequential")).toBe("--triton-sequential");
  });

  test("parseTorchMismatchFromDiagnostics parses verbatim engine v0.8.1 stderr without trailing colon", () => {
    const verbatim =
      "RuntimeError: ZERO FALLBACK: this engine is validated with torch 2.14.0, no other; this environment has torch 2.13.0+cu124: run 'neurobrix setup --branch pytorch' to install the validated torch==2.14.0 build matched to your OS, GPU, and driver";
    expect(parseTorchMismatchFromDiagnostics(verbatim)).toEqual({
      kind: "version_mismatch",
      installed: "2.13.0+cu124",
      expected: "2.14.0",
      tritonAvailable: true,
    });
    expect(parseTorchMismatchFromDiagnostics("unrelated error")).toBeNull();
  });
});

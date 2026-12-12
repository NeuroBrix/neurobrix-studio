import { describe, expect, test } from "vitest";
import type { EngineAvailability } from "./engine-discovery.js";
import {
  backendRequiresTorch,
  checkTorchPreflight,
  isTorchVersionValidated,
  parseTorchMismatchFromDiagnostics,
  VALIDATED_TORCH_VERSION,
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
  test("validates torch 2.14.0 with or without PEP 440 local suffix", () => {
    expect(isTorchVersionValidated("2.14.0")).toBe(true);
    expect(isTorchVersionValidated("2.14.0+cu124")).toBe(true);
    expect(isTorchVersionValidated("2.6.0+cu124")).toBe(false);
    expect(isTorchVersionValidated("2.13.1")).toBe(false);
  });

  test("backendRequiresTorch identifies compiled/pytorch/sequential vs triton/auto", () => {
    expect(backendRequiresTorch("compiled")).toBe(true);
    expect(backendRequiresTorch("pytorch")).toBe(true);
    expect(backendRequiresTorch("sequential")).toBe(true);
    expect(backendRequiresTorch("triton")).toBe(false);
    expect(backendRequiresTorch("triton_sequential")).toBe(false);
    expect(backendRequiresTorch("auto", { torch: "2.6.0", triton: "3.8.0" })).toBe(false);
    expect(backendRequiresTorch("auto", { torch: "2.6.0", triton: null })).toBe(true);
  });

  test("checkTorchPreflight flags mismatch on compiled and allows triton", () => {
    const avail = makeCompatible({ torch: "2.6.0+cu124", triton: "3.8.0" });
    expect(checkTorchPreflight("compiled", avail)).toEqual({
      kind: "version_mismatch",
      installed: "2.6.0+cu124",
      expected: VALIDATED_TORCH_VERSION,
      tritonAvailable: true,
    });
    expect(checkTorchPreflight("triton", avail)).toBeNull();
    expect(
      checkTorchPreflight("compiled", makeCompatible({ torch: "2.14.0+cu124", triton: "3.8.0" })),
    ).toBeNull();
    expect(
      checkTorchPreflight("compiled", makeCompatible({ torch: null, triton: "3.8.0" })),
    ).toEqual({
      kind: "missing",
      installed: null,
      expected: VALIDATED_TORCH_VERSION,
      tritonAvailable: true,
    });
  });

  test("parseTorchMismatchFromDiagnostics extracts version mismatch from ZERO FALLBACK error", () => {
    const diag =
      "RuntimeError: ZERO FALLBACK: this engine is validated with torch 2.14.0, no other; this environment has torch 2.6.0+cu124.";
    expect(parseTorchMismatchFromDiagnostics(diag)).toEqual({
      kind: "version_mismatch",
      installed: "2.6.0+cu124",
      expected: "2.14.0",
      tritonAvailable: true,
    });
    expect(parseTorchMismatchFromDiagnostics("unrelated error")).toBeNull();
  });
});

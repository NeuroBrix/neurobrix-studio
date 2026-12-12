import { describe, expect, test } from "vitest";
import type { EngineAvailability } from "./engine-discovery.js";
import {
  backendRequiresTorch,
  checkTorchPreflight,
  isTorchVersionValidated,
  parseTorchMismatchFromDiagnostics,
} from "./torch-preflight.js";

function makeCompatible(
  branches: {
    torch?: string | null;
    triton?: string | null;
    validated_torch?: string | null;
  } | null,
): EngineAvailability {
  return {
    state: "compatible",
    engine_version: "0.8.1",
    branches,
  };
}

describe("torch-preflight", () => {
  test("validates installed torch against engine-provided expected version", () => {
    expect(isTorchVersionValidated("2.14.0", "2.14.0")).toBe(true);
    expect(isTorchVersionValidated("2.14.0+cu124", "2.14.0")).toBe(true);
    expect(isTorchVersionValidated("2.13.0+cu124", "2.14.0")).toBe(false);
    expect(isTorchVersionValidated("2.15.0", "2.15.0")).toBe(true);
  });

  test("backendRequiresTorch identifies compiled/pytorch/sequential vs triton/auto", () => {
    expect(backendRequiresTorch("compiled")).toBe(true);
    expect(backendRequiresTorch("pytorch")).toBe(true);
    expect(backendRequiresTorch("sequential")).toBe(true);
    expect(backendRequiresTorch("triton")).toBe(false);
    expect(backendRequiresTorch("triton_sequential")).toBe(false);
    expect(backendRequiresTorch("auto", { torch: "2.13.0", triton: "3.8.0" })).toBe(false);
    expect(backendRequiresTorch("auto", { torch: "2.13.0", triton: null })).toBe(true);
  });

  test("checkTorchPreflight flags mismatch using engine validated_torch and flags missing torch", () => {
    const availWithExpected = makeCompatible({
      torch: "2.13.0+cu124",
      triton: "3.8.0",
      validated_torch: "2.14.0",
    });
    expect(checkTorchPreflight("compiled", availWithExpected)).toEqual({
      kind: "version_mismatch",
      installed: "2.13.0+cu124",
      expected: "2.14.0",
      tritonAvailable: true,
    });
    expect(checkTorchPreflight("triton", availWithExpected)).toBeNull();
    expect(
      checkTorchPreflight(
        "compiled",
        makeCompatible({ torch: "2.14.0+cu124", triton: "3.8.0", validated_torch: "2.14.0" }),
      ),
    ).toBeNull();
    expect(
      checkTorchPreflight("compiled", makeCompatible({ torch: null, triton: "3.8.0" })),
    ).toEqual({
      kind: "missing",
      installed: null,
      expected: null,
      tritonAvailable: true,
    });
  });

  test("parseTorchMismatchFromDiagnostics parses verbatim engine v0.8.1 stderr without trailing colon", () => {
    const verbatim =
      "RuntimeError: ZERO FALLBACK: this engine is validated with torch 2.14.0, no other; this environment has torch 2.13.0+cu124: run 'neurobrix setup --branch pytorch' or use --triton.";
    expect(parseTorchMismatchFromDiagnostics(verbatim)).toEqual({
      kind: "version_mismatch",
      installed: "2.13.0+cu124",
      expected: "2.14.0",
      tritonAvailable: true,
    });
    expect(parseTorchMismatchFromDiagnostics("unrelated error")).toBeNull();
  });
});

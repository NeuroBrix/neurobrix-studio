import type { EngineAvailability, EngineBranches } from "./engine-discovery.js";

export type TorchPreflightIssueKind = "version_mismatch" | "missing";

export interface TorchPreflightIssue {
  kind: TorchPreflightIssueKind;
  installed: string | null;
  expected: string | null;
  tritonAvailable: boolean;
}

/** Return true when `installed` matches `expected` (ignoring PEP 440 local build suffixes like `+cu124`). */
export function isTorchVersionValidated(installed: string, expected: string): boolean {
  const baseInstalled = installed.trim().split("+", 1)[0]?.trim() ?? "";
  const baseExpected = expected.trim().split("+", 1)[0]?.trim() ?? "";
  return baseInstalled.length > 0 && baseInstalled === baseExpected;
}

/** Return true when launching with `backend` requires the PyTorch (`--compiled`) branch. */
export function backendRequiresTorch(backend: string, branches?: EngineBranches | null): boolean {
  const normalized = backend.trim().toLowerCase();
  if (normalized === "compiled" || normalized === "pytorch" || normalized === "sequential") {
    return true;
  }
  if (
    normalized === "triton" ||
    normalized === "triton_sequential" ||
    normalized === "triton-sequential"
  ) {
    return false;
  }
  if (!branches) return false;
  return !branches.triton && Boolean(branches.torch);
}

/**
 * Pre-flight check run before `neurobrix serve` when the selected backend needs PyTorch.
 * Never hardcodes an expected torch version: compares against `branches.validated_torch`
 * when reported by the engine, or flags missing torch when `branches.torch` is absent.
 */
export function checkTorchPreflight(
  backend: string,
  availability: EngineAvailability | null | undefined,
): TorchPreflightIssue | null {
  if (availability?.state !== "compatible") {
    return null;
  }
  const branches = availability.branches;
  if (!branches || !backendRequiresTorch(backend, branches)) {
    return null;
  }

  const tritonAvailable = Boolean(branches.triton && branches.triton.trim().length > 0);
  const rawTorch = branches.torch?.trim() ?? "";
  const expected = branches.validated_torch?.trim() || null;

  if (!rawTorch) {
    return {
      kind: "missing",
      installed: null,
      expected,
      tritonAvailable,
    };
  }
  if (expected && !isTorchVersionValidated(rawTorch, expected)) {
    return {
      kind: "version_mismatch",
      installed: rawTorch,
      expected,
      tritonAvailable,
    };
  }
  return null;
}

const ZERO_FALLBACK_TORCH_RE =
  /validated with torch\s+([0-9][^\s,;):]*).*?this environment has torch\s+([^\s,;):]+)/i;

/**
 * Fallback parser for `neurobrix serve` stderr diagnostics when the engine exits with
 * `ZERO FALLBACK: this engine is validated with torch <expected>, no other; this environment has torch <installed>: ...`.
 */
export function parseTorchMismatchFromDiagnostics(
  diagnostics: string | undefined,
  tritonAvailable = true,
): TorchPreflightIssue | null {
  if (!diagnostics) return null;
  const match = ZERO_FALLBACK_TORCH_RE.exec(diagnostics);
  if (!match) return null;
  const expected = match[1]?.replace(/[.:]+$/, "") || null;
  const installed = match[2]?.replace(/[.:]+$/, "") || null;
  return {
    kind: installed ? "version_mismatch" : "missing",
    installed,
    expected,
    tritonAvailable,
  };
}

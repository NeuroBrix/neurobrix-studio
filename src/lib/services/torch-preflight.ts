import type { EngineAvailability, EngineBranches } from "./engine-discovery.js";

/** The PyTorch version validated against the NeuroBrix `--compiled` branch. */
export const VALIDATED_TORCH_VERSION = "2.14.0";

export type TorchPreflightIssueKind = "version_mismatch" | "missing";

export interface TorchPreflightIssue {
  kind: TorchPreflightIssueKind;
  installed: string | null;
  expected: string;
  tritonAvailable: boolean;
}

/** Return true when `raw` matches `2.14.0` (ignoring any PEP 440 local build suffix like `+cu124`). */
export function isTorchVersionValidated(raw: string): boolean {
  const base = raw.trim().split("+", 1)[0]?.trim() ?? "";
  return base === VALIDATED_TORCH_VERSION;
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
  // "auto" (or empty): only requires torch when Triton is absent and torch is present.
  if (!branches) return false;
  return !branches.triton && Boolean(branches.torch);
}

/**
 * Pre-flight check run before `neurobrix serve` when the selected backend needs PyTorch.
 * Returns `null` when compatible or when engine discovery has not reported branches yet.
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
  if (!rawTorch) {
    return {
      kind: "missing",
      installed: null,
      expected: VALIDATED_TORCH_VERSION,
      tritonAvailable,
    };
  }
  if (!isTorchVersionValidated(rawTorch)) {
    return {
      kind: "version_mismatch",
      installed: rawTorch,
      expected: VALIDATED_TORCH_VERSION,
      tritonAvailable,
    };
  }
  return null;
}

const ZERO_FALLBACK_TORCH_RE =
  /validated with torch\s+([0-9][^\s,;)]*).*?this environment has torch\s+([^\s,;)]+)/i;

/**
 * Fallback parser for `neurobrix serve` stderr diagnostics when the engine exits with
 * `ZERO FALLBACK: this engine is validated with torch 2.14.0 ... this environment has torch X`.
 */
export function parseTorchMismatchFromDiagnostics(
  diagnostics: string | undefined,
  tritonAvailable = true,
): TorchPreflightIssue | null {
  if (!diagnostics) return null;
  const match = ZERO_FALLBACK_TORCH_RE.exec(diagnostics);
  if (!match) return null;
  const expected = match[1]?.replace(/\.$/, "") || VALIDATED_TORCH_VERSION;
  const installed = match[2]?.replace(/\.$/, "") || null;
  return {
    kind: installed ? "version_mismatch" : "missing",
    installed,
    expected,
    tritonAvailable,
  };
}

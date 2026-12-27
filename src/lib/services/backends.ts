import type { EngineBranches } from "./engine-discovery.js";

/**
 * The engine's branches as the settings name them: the one list on this side of the bridge.
 * `flag` is what `neurobrix serve` takes; `auto` passes none and lets the engine choose.
 */
export const EXECUTION_BACKENDS = [
  { id: "auto", flag: null, branch: null, label: "backendAuto" },
  { id: "triton", flag: "--triton", branch: "triton", label: "backendTriton" },
  {
    id: "triton_sequential",
    flag: "--triton-sequential",
    branch: "triton",
    label: "backendTritonSeq",
  },
  { id: "compiled", flag: "--compiled", branch: "torch", label: "backendCompiled" },
  { id: "sequential", flag: "--sequential", branch: "torch", label: "backendSequential" },
] as const;

export type ExecutionBackend = (typeof EXECUTION_BACKENDS)[number]["id"];

/** The entry a stored setting names, in either spelling Studio has written; else undefined. */
export function executionBackend(setting: string) {
  const name = setting.trim().toLowerCase().replaceAll("-", "_");
  const id = name === "pytorch" ? "compiled" : name;
  return EXECUTION_BACKENDS.find((backend) => backend.id === id);
}

/** The branch a setting runs on; with `auto`, the one the installed engine has. */
export function backendBranch(
  setting: string,
  installed?: EngineBranches | null,
): "torch" | "triton" | null {
  const named = executionBackend(setting)?.branch;
  if (named) return named;
  if (!installed) return null;
  if (installed.triton) return "triton";
  return installed.torch ? "torch" : null;
}

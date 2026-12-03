import type { EngineAvailability } from "#lib/services/engine-discovery.js";

/**
 * What Studio does with the engine at start-up.
 *
 * - `install`: no engine on this computer.
 * - `update`: the installed engine is older than the latest published one.
 * - `setup`: the engine is installed and current, but its setup (`neurobrix setup`) has not completed yet.
 * - `defer`: an install, update, or setup is due, but a model is serving; it waits.
 * - `none`: nothing to do (current engine with completed setup, unsupported machine, unreadable state).
 */
export type MaintenanceAction = "install" | "update" | "setup" | "defer" | "none";

export interface MaintenanceInput {
  availability: EngineAvailability;
  /** `true` when the latest published version is newer than the installed one. */
  updateAvailable: boolean;
  /** `true` once `neurobrix setup` has completed for the installed engine. */
  setupCompleted: boolean;
  /** `true` while a model is being served (Studio's daemon or an external one). */
  serving: boolean;
}

/** Decide the start-up engine action. Pure: no I/O, no clock. */
export function decideMaintenance({
  availability,
  updateAvailable,
  setupCompleted,
  serving,
}: MaintenanceInput): MaintenanceAction {
  let due: "install" | "update" | "setup" | null = null;
  if (availability.state === "absent") {
    due = "install";
  } else if (
    (availability.state === "compatible" || availability.state === "incompatible") &&
    updateAvailable
  ) {
    due = "update";
  } else if (availability.state === "compatible" && !setupCompleted) {
    due = "setup";
  }
  if (due === null) return "none";
  return serving ? "defer" : due;
}

/** The engine version a release check compares against, when there is one. */
export function installedEngineVersion(availability: EngineAvailability): string | null {
  return availability.state === "compatible" || availability.state === "incompatible"
    ? availability.engine_version
    : null;
}

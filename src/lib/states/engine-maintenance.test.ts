import { describe, expect, test } from "vitest";
import { decideMaintenance, installedEngineVersion } from "./engine-maintenance.js";

const compatible = { state: "compatible", engine_version: "0.7.9" } as const;

describe("decideMaintenance", () => {
  test.each([
    ["absent engine, idle", { state: "absent" } as const, false, false, false, "install"],
    ["absent engine, serving", { state: "absent" } as const, false, false, true, "defer"],
    ["older engine, idle", compatible, true, true, false, "update"],
    ["older engine, serving", compatible, true, true, true, "defer"],
    ["current engine with completed setup", compatible, false, true, false, "none"],
    ["current engine with incomplete setup, idle", compatible, false, false, false, "setup"],
    ["current engine with incomplete setup, serving", compatible, false, false, true, "defer"],
    [
      "incompatible older engine",
      { state: "incompatible", engine_version: "0.6.0", supported_range: ">=0.7.0,<0.8" } as const,
      true,
      true,
      false,
      "update",
    ],
    [
      "unsupported machine",
      { state: "unsupported", reason: "This application does not run on this machine." } as const,
      true,
      false,
      false,
      "none",
    ],
    [
      "unreadable engine",
      { state: "unavailable", reason: "timed out" } as const,
      true,
      false,
      false,
      "none",
    ],
  ])("%s", (_name, availability, updateAvailable, setupCompleted, serving, expected) => {
    expect(decideMaintenance({ availability, updateAvailable, setupCompleted, serving })).toBe(
      expected,
    );
  });
});

describe("installedEngineVersion", () => {
  test("reads the version only from states that report one", () => {
    expect(installedEngineVersion(compatible)).toBe("0.7.9");
    expect(installedEngineVersion({ state: "absent" })).toBeNull();
  });
});

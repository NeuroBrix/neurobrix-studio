import { beforeEach, expect, test, vi } from "vitest";
import { checkEngineRelease } from "./studio.js";

const native = vi.hoisted(() => ({ isTauri: vi.fn(), invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {},
  isTauri: native.isTauri,
  invoke: native.invoke,
}));

beforeEach(() => {
  native.isTauri.mockReset().mockReturnValue(true);
  native.invoke.mockReset();
});

test("accepts valid engine release responses with and without optional fields", async () => {
  const aheadPayload = {
    currentVersion: "0.7.11",
    latestVersion: "0.7.10",
    updateAvailable: false,
    installedAhead: true,
  };
  native.invoke.mockResolvedValueOnce(aheadPayload);
  await expect(checkEngineRelease("0.7.11")).resolves.toEqual(aheadPayload);

  const errorPayload = {
    currentVersion: null,
    latestVersion: null,
    updateAvailable: false,
    error: "Release API returned HTTP 503.",
  };
  native.invoke.mockResolvedValueOnce(errorPayload);
  await expect(checkEngineRelease(null)).resolves.toEqual(errorPayload);
});

test("rejects malformed engine release payloads instead of trusting or defaulting fields", async () => {
  native.invoke.mockResolvedValueOnce({
    currentVersion: "0.7.10",
    latestVersion: "0.7.10",
    updateAvailable: false,
    installedAhead: "yes",
  });
  await expect(checkEngineRelease("0.7.10")).rejects.toThrow(/engine release check/i);

  native.invoke.mockResolvedValueOnce({
    currentVersion: "0.7.10",
    latestVersion: "0.7.10",
    updateAvailable: false,
    installedAhead: null,
  });
  await expect(checkEngineRelease("0.7.10")).rejects.toThrow(/engine release check/i);

  native.invoke.mockResolvedValueOnce({
    currentVersion: "0.7.10",
    latestVersion: "0.7.10",
    updateAvailable: "false",
  });
  await expect(checkEngineRelease("0.7.10")).rejects.toThrow(/engine release check/i);
});

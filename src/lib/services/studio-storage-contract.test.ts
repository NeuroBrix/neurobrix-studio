import { beforeEach, expect, test, vi } from "vitest";
import { keepArchiveGet, keepArchiveSet, storageClear, storageReport } from "./studio.js";

const native = vi.hoisted(() => ({ isTauri: vi.fn(), invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {},
  isTauri: native.isTauri,
  invoke: native.invoke,
}));

function mockIPC(answer: (command: string) => unknown): void {
  native.invoke.mockImplementation(async (command: string) => answer(command));
}

beforeEach(() => {
  native.isTauri.mockReset().mockReturnValue(true);
  native.invoke.mockReset();
});

const REPORT = {
  dryRun: true,
  store: { dir: "/s", archives: 1, partials: 0, unverified: 0, bytes: 10 },
  cache: null,
  freedBytes: 0,
  kept: [],
  failed: [],
};

test("a well-formed storage report and setting are returned as read", async () => {
  mockIPC((command) =>
    command.startsWith("storage") ? REPORT : { key: "keep_archive", value: true, default: false },
  );
  await expect(storageReport("store")).resolves.toEqual(REPORT);
  await expect(storageClear("store")).resolves.toEqual(REPORT);
  await expect(keepArchiveGet()).resolves.toEqual({
    key: "keep_archive",
    value: true,
    default: false,
  });
  await expect(keepArchiveSet(true)).resolves.toMatchObject({ value: true });
});

test("storage report accepts null, string, or omitted error", async () => {
  const withNull = { ...REPORT, error: null };
  mockIPC(() => withNull);
  await expect(storageReport("store")).resolves.toEqual(withNull);
  await expect(storageClear("store")).resolves.toEqual(withNull);

  const withMessage = { ...REPORT, error: "Permission denied" };
  mockIPC(() => withMessage);
  await expect(storageReport("store")).resolves.toEqual(withMessage);
  await expect(storageClear("store")).resolves.toEqual(withMessage);
});

test("a malformed storage report is refused, never passed on", async () => {
  mockIPC(() => ({ ...REPORT, store: { dir: "/s", bytes: "ten" } }));
  await expect(storageReport("store")).rejects.toThrow(/storage report/i);
  await expect(storageClear("store")).rejects.toThrow(/storage report/i);
});

test("a malformed keep_archive setting is refused, never passed on", async () => {
  mockIPC(() => ({ key: "keep_archive", value: "yes", default: false }));
  await expect(keepArchiveGet()).rejects.toThrow(/keep_archive/);
  await expect(keepArchiveSet(true)).rejects.toThrow(/keep_archive/);
});

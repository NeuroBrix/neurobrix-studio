import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { userEvent } from "vitest/browser";
import { render } from "vitest-browser-svelte";
import { studio } from "#lib/states/studio.svelte.js";
import SettingsStorage from "./settings-storage.svelte";

const GB = 1024 ** 3;
const STORE = {
  dir: "/home/u/.neurobrix/store",
  archives: 2,
  partials: 1,
  unverified: 1,
  bytes: 31 * GB,
};
const CACHE = { dir: "/home/u/.neurobrix/cache", models: 3, bytes: 12 * GB };

type Call = { command: string; part: unknown };
let calls: Call[] = [];
let cleared = { store: false, cache: false };
let keep = false;

function report(part: "store" | "cache", dryRun: boolean) {
  const empty = cleared[part];
  const store =
    part === "store"
      ? empty
        ? { ...STORE, archives: 0, partials: 0, unverified: 0, bytes: 0 }
        : STORE
      : null;
  const cache = part === "cache" ? (empty ? { ...CACHE, models: 0, bytes: 0 } : CACHE) : null;
  return {
    dryRun,
    store,
    cache,
    freedBytes: dryRun ? 0 : part === "store" ? STORE.bytes : CACHE.bytes,
  };
}

beforeEach(() => {
  calls = [];
  cleared = { store: false, cache: false };
  keep = false;
  vi.stubGlobal("isTauri", true);
  studio.downloading = false;
  studio.serveStatus = { state: "stopped", port: 8765 };
  mockIPC((command, args) => {
    const part = (args as { part?: "store" | "cache" })?.part;
    calls.push({ command, part });
    if (command === "keep_archive_get") return { key: "keep_archive", value: keep, default: false };
    if (command === "keep_archive_set") {
      keep = (args as { value: boolean }).value;
      return { key: "keep_archive", value: keep, default: false };
    }
    if (command === "storage_report" && part) return report(part, true);
    if (command === "storage_clear" && part) {
      const out = report(part, false);
      cleared[part] = true;
      return out;
    }
    throw new Error(`Unexpected native command: ${command}`);
  });
});

afterEach(() => {
  clearMocks();
  vi.unstubAllGlobals();
  studio.downloading = false;
  studio.serveStatus = { state: "stopped", port: 8765 };
});

test("shows the store and cache sizes read from the engine (dry runs only)", async () => {
  const screen = await render(SettingsStorage);
  await expect.element(screen.getByTestId("storage-store-size")).toHaveTextContent("31.0 GB");
  await expect.element(screen.getByTestId("storage-cache-size")).toHaveTextContent("12.0 GB");
  await expect
    .poll(() => screen.getByTestId("storage-store-detail").element().textContent ?? "")
    .toContain("2 archives");
  expect(calls.some((c) => c.command === "storage_clear")).toBe(false);
});

test("Clear store asks first, naming what goes and the space freed, then clears only the store", async () => {
  const screen = await render(SettingsStorage);
  await expect.element(screen.getByTestId("storage-store-size")).toHaveTextContent("31.0 GB");
  await userEvent.click(screen.getByRole("button", { name: "Clear store" }));
  const dialog = screen.getByRole("dialog");
  await expect.poll(() => dialog.element().textContent ?? "").toContain("31.0 GB");
  await expect.poll(() => dialog.element().textContent ?? "").toContain("downloaded again");
  expect(calls.some((c) => c.command === "storage_clear")).toBe(false);

  await userEvent.click(dialog.getByRole("button", { name: "Clear store" }));
  await expect.element(screen.getByTestId("storage-store-size")).toHaveTextContent("Empty");
  expect(calls.filter((c) => c.command === "storage_clear")).toEqual([
    { command: "storage_clear", part: "store" },
  ]);
  await expect.element(screen.getByTestId("storage-cache-size")).toHaveTextContent("12.0 GB");
});

test("cancelling the dialog clears nothing", async () => {
  const screen = await render(SettingsStorage);
  await expect.element(screen.getByTestId("storage-cache-size")).toHaveTextContent("12.0 GB");
  await userEvent.click(screen.getByRole("button", { name: "Clear cache" }));
  await userEvent.click(screen.getByRole("dialog").getByRole("button", { name: "Cancel" }));
  expect(calls.some((c) => c.command === "storage_clear")).toBe(false);
});

test("both buttons are disabled with the reason while a model is loaded", async () => {
  studio.serveStatus = {
    state: "running_owned",
    model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
    baseUrl: "http://127.0.0.1:8765/v1",
    port: 8765,
  };
  const screen = await render(SettingsStorage);
  await expect.element(screen.getByRole("button", { name: "Clear store" })).toBeDisabled();
  await expect.element(screen.getByRole("button", { name: "Clear cache" })).toBeDisabled();
  await expect
    .poll(() => screen.getByTestId("storage-blocked").element().textContent ?? "")
    .toContain("loaded");
});

test("both buttons are disabled with the reason while a model downloads", async () => {
  studio.downloading = true;
  const screen = await render(SettingsStorage);
  await expect.element(screen.getByRole("button", { name: "Clear store" })).toBeDisabled();
  await expect
    .poll(() => screen.getByTestId("storage-blocked").element().textContent ?? "")
    .toContain("download");
});

test("an engine too old to report its storage is named, never guessed at", async () => {
  clearMocks();
  mockIPC(() => {
    throw "This engine cannot report its storage; update the engine.";
  });
  const screen = await render(SettingsStorage);
  await expect
    .element(screen.getByRole("alert").first())
    .toHaveTextContent("This engine cannot report its storage; update the engine.");
  await expect.element(screen.getByRole("button", { name: "Clear store" })).toBeDisabled();
});

test("the keep-archives box shows the engine's setting, unchecked by default, and writes it", async () => {
  const screen = await render(SettingsStorage);
  const box = screen.getByRole("checkbox", { name: "Keep downloaded model archives (.nbx)" });
  await expect.element(box).toBeEnabled();
  await expect.element(box).not.toBeChecked();
  await expect
    .poll(() => screen.getByTestId("storage-keep-archive-help").element().textContent ?? "")
    .toContain("twice the space");
  await userEvent.click(box);
  await expect.element(box).toBeChecked();
  expect(calls.filter((c) => c.command === "keep_archive_set")).toHaveLength(1);
  expect(keep).toBe(true);
});

test("an engine without the setting shows the box disabled with the reason, never a guessed value", async () => {
  clearMocks();
  mockIPC((command) => {
    if (command === "keep_archive_get")
      throw "This engine cannot keep or delete archives on its own; update the engine.";
    if (command === "storage_report") return report("store", true);
    throw new Error(`Unexpected native command: ${command}`);
  });
  const screen = await render(SettingsStorage);
  const box = screen.getByRole("checkbox", { name: "Keep downloaded model archives (.nbx)" });
  await expect.element(box).toBeDisabled();
  await expect
    .poll(() => screen.getByTestId("storage-keep-archive-error").element().textContent ?? "")
    .toContain("update the engine");
});

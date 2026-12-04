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
const CACHE = { dir: "/home/u/.neurobrix/cache", models: 3, leftovers: 0, bytes: 12 * GB };

type Call = { command: string; part: unknown };
let calls: Call[] = [];
let cleared = { store: false, cache: false };
let keep = false;
/** What the next clear's record adds: items kept, items not removed, the engine's error. */
let clearExtra: Record<string, unknown> = {};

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
    kept: [],
    failed: [],
  };
}

beforeEach(() => {
  calls = [];
  cleared = { store: false, cache: false };
  keep = false;
  clearExtra = {};
  studio.serveStarting = false;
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
      const out = { ...report(part, false), ...clearExtra };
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
  studio.serveStarting = false;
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

test("while a model is served only Clear cache is disabled, with its reason; the store can be cleared", async () => {
  studio.serveStatus = {
    state: "running_owned",
    model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
    baseUrl: "http://127.0.0.1:8765/v1",
    port: 8765,
  };
  const screen = await render(SettingsStorage);
  await expect.element(screen.getByTestId("storage-store-size")).toHaveTextContent("31.0 GB");
  await expect.element(screen.getByRole("button", { name: "Clear cache" })).toBeDisabled();
  await expect.element(screen.getByRole("button", { name: "Clear store" })).toBeEnabled();
  await expect
    .poll(() => screen.getByTestId("storage-blocked").element().textContent ?? "")
    .toContain("cache");
});

test("Clear cache is disabled while a model is loading", async () => {
  studio.serveStarting = true;
  const screen = await render(SettingsStorage);
  await expect.element(screen.getByTestId("storage-cache-size")).toHaveTextContent("12.0 GB");
  await expect.element(screen.getByRole("button", { name: "Clear cache" })).toBeDisabled();
  await expect.element(screen.getByRole("button", { name: "Clear store" })).toBeEnabled();
});

test("a clear shows what the engine kept and what it could not remove, each with its reason", async () => {
  clearExtra = {
    kept: [{ path: "/home/u/.neurobrix/store/b.nbx.part", why: "an import is downloading it" }],
    failed: [{ path: "/home/u/.neurobrix/store/c.nbx", error: "Permission denied" }],
    error: "clean could not remove 1 item(s): /home/u/.neurobrix/store/c.nbx: Permission denied",
  };
  const screen = await render(SettingsStorage);
  await expect.element(screen.getByTestId("storage-store-size")).toHaveTextContent("31.0 GB");
  await userEvent.click(screen.getByRole("button", { name: "Clear store" }));
  await userEvent.click(screen.getByRole("dialog").getByRole("button", { name: "Clear store" }));
  const outcome = screen.getByTestId("storage-store-outcome");
  await expect.poll(() => outcome.element().textContent ?? "").toContain("b.nbx.part");
  await expect
    .poll(() => outcome.element().textContent ?? "")
    .toContain("an import is downloading it");
  await expect.poll(() => outcome.element().textContent ?? "").toContain("c.nbx");
  await expect.poll(() => outcome.element().textContent ?? "").toContain("Permission denied");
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

test("a successful engine upgrade reads the storage and the setting again", async () => {
  clearMocks();
  let upgraded = false;
  mockIPC((command, args) => {
    const part = (args as { part?: "store" | "cache" })?.part;
    if (!upgraded) throw "This engine cannot report its storage; update the engine.";
    if (command === "keep_archive_get")
      return { key: "keep_archive", value: false, default: false };
    if (command === "storage_report" && part) return report(part, true);
    throw new Error(`Unexpected native command: ${command}`);
  });
  const screen = await render(SettingsStorage);
  await expect.element(screen.getByRole("button", { name: "Clear store" })).toBeDisabled();
  upgraded = true;
  studio.upgradeOutcome = { success: true, message: "updated" };
  await expect.element(screen.getByTestId("storage-store-size")).toHaveTextContent("31.0 GB");
  await expect.element(screen.getByRole("button", { name: "Clear store" })).toBeEnabled();
  await expect
    .element(screen.getByRole("checkbox", { name: "Keep downloaded model archives (.nbx)" }))
    .toBeEnabled();
  studio.upgradeOutcome = null;
});

test("the dialog takes the focus, keeps Tab inside, closes on Escape and gives the focus back", async () => {
  const screen = await render(SettingsStorage);
  await expect.element(screen.getByTestId("storage-store-size")).toHaveTextContent("31.0 GB");
  const opener = screen.getByRole("button", { name: "Clear store" });
  await userEvent.click(opener);
  const dialog = screen.getByRole("dialog");
  const cancel = dialog.getByRole("button", { name: "Cancel" });
  const confirm = dialog.getByRole("button", { name: "Clear store" });
  await expect.poll(() => document.activeElement).toBe(cancel.element());
  await userEvent.keyboard("{Tab}");
  expect(document.activeElement).toBe(confirm.element());
  await userEvent.keyboard("{Tab}");
  expect(document.activeElement).toBe(cancel.element());
  await userEvent.keyboard("{Shift>}{Tab}{/Shift}");
  expect(document.activeElement).toBe(confirm.element());
  await userEvent.keyboard("{Escape}");
  await expect.poll(() => screen.container.querySelector("[role=dialog]")).toBeNull();
  await expect.poll(() => document.activeElement).toBe(opener.element());
  expect(calls.some((c) => c.command === "storage_clear")).toBe(false);
});

test("the dialog is modal for the whole page: nothing outside the Storage section takes the focus", async () => {
  const outside = document.createElement("button");
  outside.textContent = "Another setting";
  document.body.append(outside);
  try {
    const screen = await render(SettingsStorage);
    await expect.element(screen.getByTestId("storage-store-size")).toHaveTextContent("31.0 GB");
    await userEvent.click(screen.getByRole("button", { name: "Clear store" }));
    const dialog = screen.getByRole("dialog");
    await expect.poll(() => dialog.element().matches(":modal")).toBe(true);
    outside.focus();
    expect(document.activeElement).not.toBe(outside);
  } finally {
    outside.remove();
  }
});

test("a clear that empties its part leaves the focus on the section, never on a disabled button", async () => {
  const screen = await render(SettingsStorage);
  await expect.element(screen.getByTestId("storage-store-size")).toHaveTextContent("31.0 GB");
  await userEvent.click(screen.getByRole("button", { name: "Clear store" }));
  await userEvent.click(screen.getByRole("dialog").getByRole("button", { name: "Clear store" }));
  await expect.element(screen.getByTestId("storage-store-size")).toHaveTextContent("Empty");
  await expect
    .poll(() => document.activeElement)
    .toBe(screen.getByTestId("storage-heading").element());
  expect((document.activeElement as HTMLButtonElement).disabled ?? false).toBe(false);
});

test("a download that starts while the dialog is open disables the confirmation and names why", async () => {
  const screen = await render(SettingsStorage);
  await expect.element(screen.getByTestId("storage-store-size")).toHaveTextContent("31.0 GB");
  await userEvent.click(screen.getByRole("button", { name: "Clear store" }));
  const dialog = screen.getByRole("dialog");
  studio.downloading = true;
  await expect.element(dialog.getByRole("button", { name: "Clear store" })).toBeDisabled();
  await expect.poll(() => dialog.element().textContent ?? "").toContain("download");
  await expect.element(dialog.getByRole("button", { name: "Cancel" })).toBeEnabled();
  expect(calls.some((c) => c.command === "storage_clear")).toBe(false);
});

test.each([
  ["Escape", () => userEvent.keyboard("{Escape}")],
  ["Cancel", () => userEvent.click(document.querySelector("dialog button") as HTMLElement)],
])(
  "closing with %s after a download started gives the focus to the section, not the disabled opener",
  async (_how, close) => {
    const screen = await render(SettingsStorage);
    await expect.element(screen.getByTestId("storage-store-size")).toHaveTextContent("31.0 GB");
    const opener = screen
      .getByRole("button", { name: "Clear store" })
      .element() as HTMLButtonElement;
    await userEvent.click(opener);
    studio.downloading = true;
    await expect.poll(() => opener.disabled).toBe(true);
    await close();
    await expect.poll(() => screen.container.querySelector("dialog")).toBeNull();
    await expect
      .poll(() => document.activeElement)
      .toBe(screen.getByTestId("storage-heading").element());
  },
);

test("a failed clear keeps its error after the sizes are read again", async () => {
  clearMocks();
  mockIPC((command, args) => {
    const part = (args as { part?: "store" | "cache" })?.part;
    calls.push({ command, part });
    if (command === "keep_archive_get")
      return { key: "keep_archive", value: false, default: false };
    if (command === "storage_report" && part) return report(part, true);
    if (command === "storage_clear") throw "An import is extracting; try again when it ends.";
    throw new Error(`Unexpected native command: ${command}`);
  });
  const screen = await render(SettingsStorage);
  await expect.element(screen.getByTestId("storage-store-size")).toHaveTextContent("31.0 GB");
  await userEvent.click(screen.getByRole("button", { name: "Clear store" }));
  await userEvent.click(screen.getByRole("dialog").getByRole("button", { name: "Clear store" }));
  await expect
    .poll(() => calls.filter((c) => c.command === "storage_report" && c.part === "store").length)
    .toBe(2);
  await expect
    .element(screen.getByRole("alert").first())
    .toHaveTextContent("An import is extracting; try again when it ends.");
});

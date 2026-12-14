import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { render } from "vitest-browser-svelte";
import { i18n } from "#lib/i18n/index.svelte.js";
import ShowInFolder from "./show-in-folder.svelte";

const SAVED = "/home/someone/Downloads/NeuroBrix Studio/speech_1765700000000.wav";
const reveal = vi.fn<(paths: unknown) => unknown>();

beforeEach(() => {
  i18n.setLocale("en");
  reveal.mockReset();
  vi.stubGlobal("isTauri", true);
  mockIPC((command, payload) => {
    if (command === "plugin:opener|reveal_item_in_dir") {
      return reveal((payload as Record<string, unknown>).paths);
    }
    throw new Error(`Unexpected native command: ${command}`);
  });
});

afterEach(() => {
  clearMocks();
  vi.unstubAllGlobals();
});

test("Show in folder asks the opener to reveal the saved file", async () => {
  const screen = await render(ShowInFolder, { path: SAVED });
  await screen.getByRole("button", { name: "Show in folder" }).click();
  await vi.waitFor(() => expect(reveal).toHaveBeenCalledExactlyOnceWith([SAVED]));
  expect(screen.container.querySelector("[role='alert']")).toBeNull();
});

test("a file the opener cannot reveal is reported in its own words", async () => {
  reveal.mockImplementation(() => {
    throw "Failed to reveal: No such file or directory (os error 2)";
  });
  const screen = await render(ShowInFolder, { path: SAVED });
  await screen.getByRole("button", { name: "Show in folder" }).click();
  await expect
    .element(screen.getByRole("alert"))
    .toHaveTextContent("Failed to reveal: No such file or directory (os error 2)");
});

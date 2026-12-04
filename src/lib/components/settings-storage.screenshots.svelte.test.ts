import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, expect, test, vi } from "vitest";
import { page } from "vitest/browser";
import { render } from "vitest-browser-svelte";
import "../../routes/layout.css";
import SettingsStorage from "./settings-storage.svelte";

const GB = 1024 ** 3;

afterEach(() => {
  clearMocks();
  vi.unstubAllGlobals();
  document.documentElement.classList.remove("dark");
});

// Settings > Storage in both themes, for the release review (written beside this file).
test("Settings > Storage, light and dark", async () => {
  vi.stubGlobal("isTauri", true);
  mockIPC((command, args) => {
    const part = (args as { part?: string }).part;
    if (command === "keep_archive_get")
      return { key: "keep_archive", value: false, default: false };
    if (command !== "storage_report") throw new Error(`Unexpected native command: ${command}`);
    return {
      dryRun: true,
      store:
        part === "store"
          ? { dir: "~/.neurobrix/store", archives: 2, partials: 1, unverified: 1, bytes: 31 * GB }
          : null,
      cache:
        part === "cache"
          ? { dir: "~/.neurobrix/cache", models: 3, leftovers: 0, bytes: 12 * GB }
          : null,
      freedBytes: 0,
      kept: [],
      failed: [],
    };
  });
  for (const theme of ["light", "dark"] as const) {
    document.documentElement.classList.toggle("dark", theme === "dark");
    document.body.className = "bg-background text-foreground p-6";
    const screen = await render(SettingsStorage);
    await expect.element(screen.getByTestId("storage-cache-size")).toHaveTextContent("12.0 GB");
    await page.screenshot({ path: `__screenshots__/settings-storage-${theme}.png` });
    await screen.unmount();
  }
});

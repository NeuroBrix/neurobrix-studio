import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { userEvent } from "vitest/browser";
import { render } from "vitest-browser-svelte";
import { i18n } from "#lib/i18n/index.svelte.js";
import { DEFAULT_SETTINGS } from "#lib/services/studio.js";
import { studio } from "#lib/states/studio.svelte.js";
import SettingsPage from "./+page.svelte";

function setupMockIPC(
  availability: Record<string, unknown>,
  releaseCheck?: Record<string, unknown>,
) {
  mockIPC((command) => {
    if (command === "engine_discovery") return availability;
    if (command === "engine_check_release") {
      return (
        releaseCheck ?? {
          currentVersion: null,
          latestVersion: "0.7.10",
          updateAvailable: false,
        }
      );
    }
    if (command === "storage_report") {
      return {
        dryRun: true,
        store: { dir: "/s", archives: 0, partials: 0, unverified: 0, bytes: 0 },
        cache: { dir: "/c", models: 0, leftovers: 0, bytes: 0 },
        freedBytes: 0,
        kept: [],
        failed: [],
      };
    }
    if (command === "keep_archive_get") {
      return { key: "keep_archive", value: false, default: false };
    }
    if (command === "get_app_info") {
      return { version: "0.1.3", os: "Linux", architecture: "x86_64" };
    }
    throw new Error(`Unexpected native command: ${command}`);
  });
}

beforeEach(() => {
  i18n.setLocale("en");
  studio.settings = { ...DEFAULT_SETTINGS };
  studio.releaseCheck = null;
  studio.upgradeOutcome = null;
  vi.stubGlobal("isTauri", true);
});

afterEach(() => {
  clearMocks();
  vi.unstubAllGlobals();
  studio.releaseCheck = null;
  studio.upgradeOutcome = null;
  i18n.setLocale("en");
});

test("when installed 0.7.11 is newer than published 0.7.10, renders 0.7.11 and never labels 0.7.10 as up to date", async () => {
  setupMockIPC({ state: "compatible", engine_version: "0.7.11" });
  studio.releaseCheck = {
    currentVersion: "0.7.11",
    latestVersion: "0.7.10",
    updateAvailable: false,
    installedAhead: true,
  };

  const screen = await render(SettingsPage);
  const status = screen.getByText(/Engine is up to date/);
  await expect.element(status).toBeVisible();
  expect(status.element().textContent ?? "").toContain("0.7.11");
  expect(status.element().textContent ?? "").toContain("newer than published 0.7.10");
  expect(status.element().textContent ?? "").not.toContain("Engine is up to date. (0.7.10)");
});

test("when installed 0.7.11rc1 is newer with installedAhead, renders 0.7.11rc1 across locales", async () => {
  setupMockIPC({ state: "compatible", engine_version: "0.7.11rc1" });
  studio.releaseCheck = {
    currentVersion: "0.7.11rc1",
    latestVersion: "0.7.10",
    updateAvailable: false,
    installedAhead: true,
  };

  const screen = await render(SettingsPage);
  const status = screen.getByText(/Engine is up to date/);
  await expect.element(status).toBeVisible();
  expect(status.element().textContent ?? "").toContain("0.7.11rc1");
  expect(status.element().textContent ?? "").toContain("0.7.10");

  i18n.setLocale("fr");
  await expect
    .element(screen.getByText(/plus récent que la version publiée 0\.7\.10/))
    .toBeVisible();
  i18n.setLocale("es");
  await expect
    .element(screen.getByText(/más reciente que la versión publicada 0\.7\.10/))
    .toBeVisible();
  i18n.setLocale("ar");
  await expect.element(screen.getByText(/أحدث من الإصدار المنشور 0\.7\.10/)).toBeVisible();
});

test("when installedAhead is omitted even with a different version string, does not claim newer than published", async () => {
  setupMockIPC({ state: "compatible", engine_version: "0.7.9" });
  studio.releaseCheck = {
    currentVersion: "0.7.9",
    latestVersion: "0.7.10",
    updateAvailable: false,
  };

  const screen = await render(SettingsPage);
  const status = screen.getByText(/Engine is up to date/);
  await expect.element(status).toBeVisible();
  expect(status.element().textContent ?? "").toContain("0.7.9");
  expect(status.element().textContent ?? "").not.toContain("newer than published");
});

test("when refreshEngine discovers 0.7.10 after a 0.7.11 ahead check, invalidates stale ahead notice and re-checks", async () => {
  const checkedVersions: (string | null)[] = [];
  mockIPC((command, args) => {
    if (command === "engine_discovery") return { state: "compatible", engine_version: "0.7.10" };
    if (command === "engine_check_release") {
      const payload = args as { currentVersion: string | null };
      checkedVersions.push(payload.currentVersion);
      return {
        currentVersion: payload.currentVersion,
        latestVersion: "0.7.10",
        updateAvailable: false,
        installedAhead: false,
      };
    }
    if (command === "storage_report") {
      return {
        dryRun: true,
        store: { dir: "/s", archives: 0, partials: 0, unverified: 0, bytes: 0 },
        cache: { dir: "/c", models: 0, leftovers: 0, bytes: 0 },
        freedBytes: 0,
        kept: [],
        failed: [],
      };
    }
    if (command === "keep_archive_get") {
      return { key: "keep_archive", value: false, default: false };
    }
    if (command === "get_app_info") {
      return { version: "0.1.3", os: "Linux", architecture: "x86_64" };
    }
    throw new Error(`Unexpected native command: ${command}`);
  });

  studio.releaseCheck = {
    currentVersion: "0.7.11",
    latestVersion: "0.7.10",
    updateAvailable: false,
    installedAhead: true,
  };

  const screen = await render(SettingsPage);
  await vi.waitFor(() => expect(checkedVersions).toEqual(["0.7.10"]));
  const status = screen.getByText(/Engine is up to date/);
  await expect.element(status).toBeVisible();
  expect(status.element().textContent ?? "").toContain("0.7.10");
  expect(status.element().textContent ?? "").not.toContain("newer than published");
});

test("when saving settings switches engine from 0.7.11 to 0.7.9, invalidates stale releaseCheck and re-checks for 0.7.9", async () => {
  let installedVersion = "0.7.11";
  const checkedVersions: (string | null)[] = [];
  mockIPC((command, args) => {
    if (command === "engine_discovery") {
      return { state: "compatible", engine_version: installedVersion };
    }
    if (command === "engine_check_release") {
      const payload = args as { currentVersion: string | null };
      checkedVersions.push(payload.currentVersion);
      return {
        currentVersion: payload.currentVersion,
        latestVersion: "0.7.10",
        updateAvailable: payload.currentVersion === "0.7.9",
        installedAhead: payload.currentVersion === "0.7.11",
      };
    }
    if (command === "settings_save") return undefined;
    if (command === "catalog_fetch") {
      return { families: [], totalModels: 0, installedCount: 0, hubReachable: false };
    }
    if (command === "storage_report") {
      return {
        dryRun: true,
        store: { dir: "/s", archives: 0, partials: 0, unverified: 0, bytes: 0 },
        cache: { dir: "/c", models: 0, leftovers: 0, bytes: 0 },
        freedBytes: 0,
        kept: [],
        failed: [],
      };
    }
    if (command === "keep_archive_get") {
      return { key: "keep_archive", value: false, default: false };
    }
    if (command === "get_app_info") {
      return { version: "0.1.3", os: "Linux", architecture: "x86_64" };
    }
    throw new Error(`Unexpected native command: ${command}`);
  });

  studio.releaseCheck = {
    currentVersion: "0.7.11",
    latestVersion: "0.7.10",
    updateAvailable: false,
    installedAhead: true,
  };

  const screen = await render(SettingsPage);
  await expect.element(screen.getByText(/0\.7\.11 — newer than published 0\.7\.10/)).toBeVisible();
  expect(checkedVersions).toEqual([]);

  installedVersion = "0.7.9";
  await userEvent.click(screen.getByRole("button", { name: i18n.t.settings.saveSettings }));

  await vi.waitFor(() => expect(checkedVersions).toEqual(["0.7.9"]));
  await expect.element(screen.getByText(/New engine release available:/)).toBeVisible();
  expect(screen.container.textContent ?? "").not.toContain("newer than published");
});

test("when installed 0.7.10 matches published 0.7.10, renders 0.7.10", async () => {
  setupMockIPC({ state: "compatible", engine_version: "0.7.10" });
  studio.releaseCheck = {
    currentVersion: "0.7.10",
    latestVersion: "0.7.10",
    updateAvailable: false,
  };

  const screen = await render(SettingsPage);
  const status = screen.getByText(/Engine is up to date/);
  await expect.element(status).toBeVisible();
  expect(status.element().textContent ?? "").toContain("0.7.10");
});

test("when installed version is null and published is 0.7.10, falls back safely", async () => {
  setupMockIPC({ state: "absent" });
  studio.releaseCheck = {
    currentVersion: null,
    latestVersion: "0.7.10",
    updateAvailable: false,
  };

  const screen = await render(SettingsPage);
  const status = screen.getByText(/Engine is up to date/);
  await expect.element(status).toBeVisible();
  expect(status.element().textContent ?? "").toContain("0.7.10");
});

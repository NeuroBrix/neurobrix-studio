import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { render } from "vitest-browser-svelte";
import { i18n } from "#lib/i18n/index.svelte.js";
import { DEFAULT_SETTINGS } from "#lib/services/studio.js";
import { studio } from "#lib/states/studio.svelte.js";
import SettingsPage from "./+page.svelte";

let failSignOut = false;

function setupMockIPC() {
  mockIPC((command) => {
    if (command === "engine_discovery") return { state: "compatible", engine_version: "0.7.10" };
    if (command === "engine_check_release") {
      return { currentVersion: "0.7.10", latestVersion: "0.7.10", updateAvailable: false };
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
    if (command === "auth_sign_out") {
      if (failSignOut) {
        throw new Error("Could not revoke session");
      }
      return { state: "signed_out" };
    }
    throw new Error(`Unexpected native command: ${command}`);
  });
}

beforeEach(() => {
  failSignOut = false;
  i18n.setLocale("en");
  studio.settings = { ...DEFAULT_SETTINGS };
  studio.authStatus = { state: "signed_out" };
  studio.authError = null;
  vi.stubGlobal("isTauri", true);
  setupMockIPC();
});

afterEach(() => {
  clearMocks();
  vi.unstubAllGlobals();
  studio.authStatus = { state: "signed_out" };
  studio.authError = null;
  i18n.setLocale("en");
});

test("renders signed-in Hub account card with avatar, name, handle, and email in Settings", async () => {
  studio.authStatus = {
    state: "signed_in",
    user: {
      id: "cmabc123",
      name: "Ada Lovelace",
      username: "ada",
      email: "ada@example.org",
      image: null,
      role: "USER",
      avatarUrl: null,
    },
  };

  const screen = await render(SettingsPage);
  await expect.element(screen.getByTestId("settings-account-card")).toBeVisible();
  await expect.element(screen.getByTestId("account-initials")).toHaveTextContent("AL");
  await expect.element(screen.getByText("Ada Lovelace")).toBeVisible();
  await expect.element(screen.getByText("@ada")).toBeVisible();
  await expect.element(screen.getByText("ada@example.org")).toBeVisible();
});

test("omits Settings account card when signed out", async () => {
  const screen = await render(SettingsPage);
  expect(screen.container.querySelector("[data-testid='settings-account-card']")).toBeNull();
});

test("displays sign-out error in Settings account card when sign-out fails", async () => {
  failSignOut = true;
  studio.authStatus = {
    state: "signed_in",
    user: {
      id: "cmabc123",
      name: "Ada Lovelace",
      username: "ada",
      email: "ada@example.org",
      image: null,
      role: "USER",
      avatarUrl: null,
    },
  };

  const screen = await render(SettingsPage);
  await screen.getByRole("button", { name: "Sign out" }).click();

  await expect.element(screen.getByTestId("settings-auth-error")).toBeVisible();
  await expect
    .element(screen.getByTestId("settings-auth-error"))
    .toHaveTextContent("Could not revoke session");
  await expect.element(screen.getByTestId("settings-account-card")).toBeVisible();
});

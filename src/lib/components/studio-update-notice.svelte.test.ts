import { expect, test, vi } from "vitest";
import { render } from "vitest-browser-svelte";
import StudioUpdateNotice from "./studio-update-notice.svelte";

const READY = { status: "ready_to_install", version: "0.1.7", notes: null } as const;

test("a downloaded update offers Restart & Install and Later", async () => {
  const install = vi.fn();
  const later = vi.fn();
  const screen = await render(StudioUpdateNotice, {
    update: READY,
    blocker: null,
    installing: false,
    error: null,
    install,
    later,
    testid: "studio-update-banner",
  });
  await expect
    .element(screen.getByText("NeuroBrix Studio 0.1.7 has been downloaded and is ready to install"))
    .toBeVisible();
  await screen.getByTestId("studio-update-install").click();
  expect(install).toHaveBeenCalledOnce();
  await screen.getByTestId("studio-update-later").click();
  expect(later).toHaveBeenCalledOnce();
});

test("Restart & Install is disabled with its reason while a generation runs", async () => {
  const screen = await render(StudioUpdateNotice, {
    update: READY,
    blocker: "generation",
    installing: false,
    error: null,
    install: () => {},
    testid: "app-info-studio-update",
  });
  await expect.element(screen.getByTestId("studio-update-install")).toBeDisabled();
  await expect
    .element(screen.getByTestId("studio-update-install"))
    .toHaveAccessibleDescription("Available once the generation finishes.");
  expect(screen.container.querySelector("[data-testid=studio-update-later]")).toBeNull();
});

test("a failed step shows the manual download link", async () => {
  const screen = await render(StudioUpdateNotice, {
    update: {
      status: "fallback_manual",
      version: "0.1.7",
      download_url: "https://neurobrix.org/studio",
      reason: "signature rejected",
    },
    blocker: null,
    installing: false,
    error: "signature rejected",
    install: () => {},
    later: () => {},
    testid: "studio-update-banner",
  });
  await expect.element(screen.getByRole("alert")).toBeVisible();
  await expect
    .element(screen.getByRole("link", { name: "Download from neurobrix.org/studio" }))
    .toHaveAttribute("href", "https://neurobrix.org/studio");
  expect(screen.container.querySelector("[data-testid=studio-update-install]")).toBeNull();
});

import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { userEvent } from "vitest/browser";
import { render } from "vitest-browser-svelte";
import { i18n } from "#lib/i18n/index.svelte.js";
import type { CatalogModel } from "#lib/services/studio.js";
import { studio } from "#lib/states/studio.svelte.js";
import HubDownloadModal from "./hub-download-modal.svelte";

const MODEL: CatalogModel = {
  slug: "ibm-granite/granite-3.1-1b-a400m-instruct",
  name: "Granite 3.1 1B",
  org: "ibm-granite",
  category: "LLM",
  family: "Granite",
  description: "Test model",
  license: "Apache-2.0",
  fileSizeBytes: 1_000_000_000,
  installed: false,
  conversational: true,
};

describe("HubDownloadModal", () => {
  beforeEach(() => {
    i18n.setLocale("en");
    studio.openDownloadModal(MODEL);
  });

  afterEach(() => {
    vi.restoreAllMocks();
    void studio.closeDownloadModal();
    i18n.setLocale("en");
  });

  test("shows Cancel while downloading and Done after completion across locales", async () => {
    studio.downloading = true;
    studio.downloadSuccess = false;

    const screen = await render(HubDownloadModal);
    await expect.element(screen.getByRole("button", { name: "Cancel" }).last()).toBeVisible();

    studio.downloading = false;
    studio.downloadSuccess = true;

    await expect.element(screen.getByText("Model downloaded and ready.")).toBeVisible();

    const doneButton = screen.getByRole("button", { name: "Done" });
    await expect.element(doneButton).toBeVisible();
    expect(screen.container.textContent).not.toContain("Cancel");

    i18n.setLocale("fr");
    await expect.element(screen.getByRole("button", { name: "Terminé" })).toBeVisible();
    i18n.setLocale("es");
    await expect.element(screen.getByRole("button", { name: "Listo" })).toBeVisible();
    i18n.setLocale("ar");
    await expect.element(screen.getByRole("button", { name: "تم" })).toBeVisible();

    i18n.setLocale("en");
    await userEvent.click(doneButton);
    expect(studio.pendingDownloadModel).toBeNull();
    expect(studio.downloadSuccess).toBe(false);
  });

  test("clicking Done while downloading is still true dismisses without cancelling a completed import", async () => {
    const cancelSpy = vi.spyOn(studio, "cancelHubDownload").mockResolvedValue();
    studio.downloading = true;
    studio.downloadSuccess = true;

    const screen = await render(HubDownloadModal);
    const doneButton = screen.getByRole("button", { name: "Done" });
    await expect.element(doneButton).toBeVisible();

    await userEvent.click(doneButton);

    expect(cancelSpy).not.toHaveBeenCalled();
    expect(studio.pendingDownloadModel).toBeNull();
    expect(studio.downloadSuccess).toBe(false);
    studio.downloading = false;
  });

  test("clicking Cancel while downloading without success still requests cancellation", async () => {
    const cancelSpy = vi.spyOn(studio, "cancelHubDownload").mockResolvedValue();
    studio.downloading = true;
    studio.downloadSuccess = false;

    const screen = await render(HubDownloadModal);
    const cancelButton = screen.getByRole("button", { name: "Cancel" }).last();
    await expect.element(cancelButton).toBeVisible();

    await userEvent.click(cancelButton);

    expect(cancelSpy).toHaveBeenCalledTimes(1);
    expect(studio.pendingDownloadModel?.slug).toBe(MODEL.slug);
    studio.downloading = false;
  });
});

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
  beforeEach(async () => {
    i18n.setLocale("en");
    studio.openDownloadModal(MODEL);
    await vi.waitFor(() => expect(studio.downloadPlanLoading).toBe(false));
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

  test("displays download size, memory need, card memory, and planner strategy across tiers without refusal", async () => {
    const makePlan = (
      tier: "all_gpu" | "partial_offload" | "slow_consent" | "cpu",
      overrides: Partial<import("#lib/services/studio.js").ModelPlanPreview> = {},
    ): import("#lib/services/studio.js").ModelPlanPreview => ({
      schema: "neurobrix.plan/1",
      model: MODEL.slug,
      family: "Granite",
      gpus: [
        {
          index: 0,
          name: "NVIDIA RTX 4090",
          brand: "nvidia",
          architecture: "ada",
          unifiedMemory: false,
          totalMb: 24576,
          freeMb: 22528,
          memoryBytes: 24576 * 1024 * 1024,
        },
      ],
      cardMemoryMb: 24576,
      cardFreeMb: 22528,
      downloadSizeBytes: 2 * 1024 ** 3,
      downloadSizeMb: 2048,
      totalWeightsBytes: 2 * 1024 ** 3,
      totalWeightsMb: 2048,
      memoryNeedBytes: 3 * 1024 ** 3,
      memoryNeedMb: 3072,
      strategy: "single_gpu",
      strategyLabel: "Single GPU",
      strategyTier: tier,
      needsConsent: tier === "slow_consent",
      estimateS: null,
      estimateDisplay: null,
      why: "Fits comfortably on the card",
      dtype: "bfloat16",
      ...overrides,
    });

    studio.downloadPlanLoading = false;
    studio.downloadPlanUnavailableReason = null;
    studio.downloadPlan = makePlan("all_gpu");

    const screen = await render(HubDownloadModal);
    await expect
      .poll(() => screen.getByTestId("plan-download-size").element().textContent ?? "")
      .toContain("2.0 GB");
    await expect
      .poll(() => screen.getByTestId("plan-memory-need").element().textContent ?? "")
      .toContain("3.0 GB");
    await expect
      .poll(() => screen.getByTestId("plan-card-memory").element().textContent ?? "")
      .toContain("24.0 GB");
    await expect
      .poll(() => screen.getByTestId("plan-card-memory").element().textContent ?? "")
      .toContain("NVIDIA RTX 4090");
    await expect
      .poll(() => screen.getByTestId("plan-strategy-tier").element().textContent ?? "")
      .toContain("All on the GPU");
    expect(screen.container.textContent?.toLowerCase()).not.toContain("will not run");
    await expect
      .element(screen.getByRole("button", { name: "Accept licence & download" }))
      .toBeEnabled();

    studio.downloadPlan = makePlan("partial_offload", {
      strategy: "expert_store",
      strategyLabel: "Expert offload",
    });
    await expect
      .poll(() => screen.getByTestId("plan-strategy-tier").element().textContent ?? "")
      .toContain("Part offloaded");
    await expect
      .element(screen.getByRole("button", { name: "Accept licence & download" }))
      .toBeEnabled();

    studio.downloadPlan = makePlan("slow_consent", {
      strategy: "layer_streaming",
      strategyLabel: "Layer streaming",
      needsConsent: true,
      estimateS: 5400,
      estimateDisplay: "~1h 30m",
    });
    await expect
      .poll(() => screen.getByTestId("plan-strategy-tier").element().textContent ?? "")
      .toContain("Slow plan needing consent");
    await expect.element(screen.getByTestId("plan-slow-consent-note")).toBeVisible();
    expect(screen.container.textContent).toContain("~1h 30m");
    expect(screen.container.textContent?.toLowerCase()).not.toContain("will not run");
    await expect
      .element(screen.getByRole("button", { name: "Accept licence & download" }))
      .toBeEnabled();

    studio.downloadPlan = makePlan("slow_consent", {
      strategy: "layer_streaming",
      strategyLabel: "Host streaming",
      needsConsent: true,
      estimateS: null,
      estimateDisplay: null,
    });
    await expect.poll(() => screen.container.textContent ?? "").toContain("no estimate");
    expect(screen.container.textContent?.toLowerCase()).not.toContain("judged");
    expect(screen.container.textContent?.toLowerCase()).not.toContain("verified");

    studio.downloadPlan = makePlan("cpu", {
      gpus: [],
      cardMemoryMb: null,
      cardFreeMb: null,
      strategy: "cpu_offload",
      strategyLabel: "CPU execution",
      needsConsent: false,
    });
    await expect
      .poll(() => screen.getByTestId("plan-card-memory").element().textContent ?? "")
      .toContain("No GPU (CPU)");
    await expect
      .element(screen.getByRole("button", { name: "Accept licence & download" }))
      .toBeEnabled();
  });

  test("keeps Download enabled and shows non-fatal notice when plan preview is unavailable", async () => {
    studio.downloadPlanLoading = false;
    studio.downloadPlan = null;
    studio.downloadPlanUnavailableReason =
      "Pre-download plan inputs are not available for this model.";

    const screen = await render(HubDownloadModal);
    await expect
      .poll(() => screen.getByTestId("plan-unavailable-note").element().textContent ?? "")
      .toContain("Pre-download plan inputs are not available for this model.");
    expect(screen.container.textContent?.toLowerCase()).not.toContain("will not run");
    await expect
      .element(screen.getByRole("button", { name: "Accept licence & download" }))
      .toBeEnabled();
  });
});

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
    const tierClass = screen.getByTestId("plan-strategy-tier").element().className;
    expect(tierClass).not.toContain("rounded-full");
    expect(tierClass).not.toContain("bg-emerald-");
    expect(tierClass).not.toContain("bg-sky-");
    expect(tierClass).not.toContain("bg-amber-");
    expect(screen.container.textContent?.toLowerCase()).not.toContain("will not run");
    await expect.element(screen.getByRole("button", { name: "Download" })).toBeEnabled();

    studio.downloadPlan = makePlan("partial_offload", {
      strategy: "expert_store",
      strategyLabel: "Expert offload",
    });
    await expect
      .poll(() => screen.getByTestId("plan-strategy-tier").element().textContent ?? "")
      .toContain("Part offloaded");
    await expect.element(screen.getByRole("button", { name: "Download" })).toBeEnabled();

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
    await expect.element(screen.getByRole("button", { name: "Download" })).toBeEnabled();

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
    await expect.element(screen.getByTestId("plan-slow-consent-note")).toBeVisible();
    await expect.poll(() => screen.container.textContent ?? "").toContain("no estimate");
    await expect.element(screen.getByRole("button", { name: "Download" })).toBeEnabled();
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
    await expect.element(screen.getByRole("button", { name: "Download" })).toBeEnabled();
  });

  test("surfaces daemonNote beside CLI plan and localizes structured unavailable reasons across locales", async () => {
    studio.downloadPlanLoading = false;
    studio.downloadPlanUnavailableReason = null;
    studio.downloadPlan = {
      schema: "neurobrix.plan/1",
      model: MODEL.slug,
      family: "Granite",
      gpus: [],
      cardMemoryMb: null,
      cardFreeMb: null,
      downloadSizeBytes: 1_000_000_000,
      downloadSizeMb: 953.67,
      totalWeightsBytes: 1_000_000_000,
      totalWeightsMb: 953.67,
      memoryNeedBytes: 1_500_000_000,
      memoryNeedMb: 1430.5,
      strategy: "cpu_offload",
      strategyLabel: "CPU execution",
      strategyTier: "cpu",
      needsConsent: false,
      estimateS: null,
      estimateDisplay: null,
      why: null,
      dtype: "bfloat16",
    };
    studio.downloadPlanDaemonNote = {
      code: "http_error",
      status: 500,
      detail: "daemon worker busy",
    };

    const screen = await render(HubDownloadModal);
    await expect
      .poll(() => screen.getByTestId("plan-daemon-note").element().textContent ?? "")
      .toContain("neurobrix plan");
    expect(screen.getByTestId("plan-daemon-note").element().textContent).toContain("HTTP 500");

    studio.downloadPlan = null;
    studio.downloadPlanDaemonNote = null;
    studio.downloadPlanUnavailableReason = {
      code: "both_channels_failed",
      daemon: { code: "not_running" },
      cli: { code: "engine_not_installed" },
    };

    await expect
      .poll(() => screen.getByTestId("plan-unavailable-note").element().textContent ?? "")
      .toContain("Daemon /v1/plan is not running");
    expect(screen.getByTestId("plan-unavailable-note").element().textContent).toContain(
      "CLI neurobrix plan",
    );
    expect(
      screen.getByTestId("plan-unavailable-note").element().textContent?.toLowerCase(),
    ).not.toContain("cannot run");

    i18n.setLocale("fr");
    await expect
      .poll(() => screen.getByTestId("plan-unavailable-note").element().textContent ?? "")
      .toContain("n'est pas démarré");
  });

  test("preserves 0 B free when cardFreeMb is 0 instead of hiding the free-memory line", async () => {
    studio.downloadPlanLoading = false;
    studio.downloadPlanUnavailableReason = null;
    studio.downloadPlan = {
      schema: "neurobrix.plan/1",
      model: MODEL.slug,
      family: "Granite",
      gpus: [
        {
          index: 0,
          name: "NVIDIA GeForce RTX 4090",
          brand: "nvidia",
          architecture: "ada",
          unifiedMemory: false,
          totalMb: 8192,
          freeMb: 0,
          memoryBytes: 8192 * 1024 * 1024,
        },
      ],
      cardMemoryMb: 8192,
      cardFreeMb: 0,
      downloadSizeBytes: 2 * 1024 ** 3,
      downloadSizeMb: 2048,
      totalWeightsBytes: 2 * 1024 ** 3,
      totalWeightsMb: 2048,
      memoryNeedBytes: 3 * 1024 ** 3,
      memoryNeedMb: 3072,
      strategy: "cpu_offload",
      strategyLabel: "CPU offload",
      strategyTier: "partial_offload",
      needsConsent: false,
      estimateS: null,
      estimateDisplay: null,
      why: "GPU memory currently full",
      dtype: "bfloat16",
    };

    const screen = await render(HubDownloadModal);
    await expect
      .poll(() => screen.getByTestId("plan-card-memory").element().textContent ?? "")
      .toContain("8.0 GB");
    await expect
      .poll(() => screen.getByTestId("plan-card-memory").element().textContent ?? "")
      .toContain("0 B free");
  });

  test("shows localized unknown capacity instead of No GPU (CPU) when a GPU is listed with null cardMemoryMb", async () => {
    studio.downloadPlanLoading = false;
    studio.downloadPlanUnavailableReason = null;
    studio.downloadPlan = {
      schema: "neurobrix.plan/1",
      model: MODEL.slug,
      family: "Granite",
      gpus: [
        {
          index: 0,
          name: "NVIDIA GeForce RTX 4090",
          brand: "nvidia",
          architecture: "ada",
          unifiedMemory: false,
          totalMb: 24576,
          freeMb: null,
          memoryBytes: 24576 * 1024 * 1024,
        },
      ],
      cardMemoryMb: null,
      cardFreeMb: null,
      downloadSizeBytes: 2 * 1024 ** 3,
      downloadSizeMb: 2048,
      totalWeightsBytes: 2 * 1024 ** 3,
      totalWeightsMb: 2048,
      memoryNeedBytes: 3 * 1024 ** 3,
      memoryNeedMb: 3072,
      strategy: "single_gpu",
      strategyLabel: "Single GPU",
      strategyTier: "all_gpu",
      needsConsent: false,
      estimateS: null,
      estimateDisplay: null,
      why: "GPU selected with unreported total capacity",
      dtype: "bfloat16",
    };

    const screen = await render(HubDownloadModal);
    await expect
      .poll(() => screen.getByTestId("plan-card-memory").element().textContent ?? "")
      .toContain("NVIDIA GeForce RTX 4090");
    await expect
      .poll(() => screen.getByTestId("plan-card-memory").element().textContent ?? "")
      .toContain("Unknown capacity");
    expect(screen.getByTestId("plan-card-memory").element().textContent).not.toContain(
      "No GPU (CPU)",
    );

    i18n.setLocale("fr");
    await expect
      .poll(() => screen.getByTestId("plan-card-memory").element().textContent ?? "")
      .toContain("Capacité inconnue");
    i18n.setLocale("es");
    await expect
      .poll(() => screen.getByTestId("plan-card-memory").element().textContent ?? "")
      .toContain("Capacidad desconocida");
    i18n.setLocale("ar");
    await expect
      .poll(() => screen.getByTestId("plan-card-memory").element().textContent ?? "")
      .toContain("سعة غير معروفة");
  });

  test("allows 1-click download without any license acceptance checkbox and displays license info only", async () => {
    const gatedModel: CatalogModel = {
      ...MODEL,
      slug: "google/gemma-4-31b-it",
      name: "Gemma 4 31B",
      license: "Gemma Terms of Use",
    };
    studio.openDownloadModal(gatedModel);
    await vi.waitFor(() => expect(studio.downloadPlanLoading).toBe(false));
    const confirmSpy = vi.spyOn(studio, "confirmHubDownload").mockResolvedValue();

    const screen = await render(HubDownloadModal);
    await expect.element(screen.getByText("Gemma Terms of Use")).toBeVisible();
    expect(screen.container.querySelector('[data-testid="form-gated-license-box"]')).toBeNull();
    expect(
      screen.container.querySelector('[data-testid="form-gated-license-checkbox"]'),
    ).toBeNull();

    const downloadBtn = screen.getByRole("button", { name: "Download" });
    await expect.element(downloadBtn).toBeEnabled();
    await userEvent.click(downloadBtn);
    expect(confirmSpy).toHaveBeenCalledTimes(1);
  });
});

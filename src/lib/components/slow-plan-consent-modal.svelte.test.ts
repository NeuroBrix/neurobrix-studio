import { afterEach, describe, expect, test, vi } from "vitest";
import { userEvent } from "vitest/browser";
import { render } from "vitest-browser-svelte";
import { i18n } from "#lib/i18n/index.svelte.js";
import type { SlowPlanConsentPayload } from "#lib/services/slow-plan-consent.js";
import SlowPlanConsentModal from "./slow-plan-consent-modal.svelte";

const SAMPLE_PAYLOAD: SlowPlanConsentPayload = {
  error: "slow_plan_consent_required",
  model: "Qwen/Qwen2.5-32B-Instruct",
  strategy: "cpu_offload",
  strategy_label: "CPU offload (weights streamed from system RAM)",
  estimate_s: 7200,
  estimate_display: "~2h 00m (~0.4 tok/s)",
  estimate_rate: { value: 0.4, unit: "tok/s" },
  message:
    "Loading Qwen/Qwen2.5-32B-Instruct requires CPU offload. This may take a very long time.",
};

describe("SlowPlanConsentModal", () => {
  afterEach(() => {
    i18n.setLocale("en");
  });

  test("displays model, plain strategy label, estimate, explicit warning, and focuses Cancel by default", async () => {
    const onaccept = vi.fn();
    const oncancel = vi.fn();

    const screen = await render(SlowPlanConsentModal, {
      payload: SAMPLE_PAYLOAD,
      onaccept,
      oncancel,
    });

    const dialog = screen.getByRole("dialog");
    await expect.element(dialog).toBeVisible();
    await expect.element(screen.getByText("Qwen/Qwen2.5-32B-Instruct")).toBeVisible();
    await expect
      .element(screen.getByText("CPU offload (weights streamed from system RAM)"))
      .toBeVisible();
    await expect.element(screen.getByText("~2h 00m (~0.4 tok/s)")).toBeVisible();
    await expect.element(screen.getByText("This may take a very long time.")).toBeVisible();

    const cancelBtn = screen.getByRole("button", { name: "Cancel" });
    const acceptBtn = screen.getByRole("button", { name: "Accept" });
    await expect.element(cancelBtn).toHaveFocus();

    // Tab wraps between Cancel and Accept inside the dialog.
    await userEvent.keyboard("{Tab}");
    await expect.element(acceptBtn).toHaveFocus();
    await userEvent.keyboard("{Tab}");
    await expect.element(cancelBtn).toHaveFocus();
    await userEvent.keyboard("{Shift>}{Tab}{/Shift}");
    await expect.element(acceptBtn).toHaveFocus();

    // Escape cancels cleanly.
    await userEvent.keyboard("{Escape}");
    expect(oncancel).toHaveBeenCalledTimes(1);
    expect(onaccept).not.toHaveBeenCalled();
  });

  test("falls back to raw strategy and unknown estimate when labels are empty", async () => {
    const screen = await render(SlowPlanConsentModal, {
      payload: {
        ...SAMPLE_PAYLOAD,
        strategy: "full_cpu",
        strategy_label: "   ",
        estimate_s: null,
        estimate_display: "",
        estimate_rate: null,
      },
      onaccept: vi.fn(),
      oncancel: vi.fn(),
    });

    await expect.element(screen.getByText("full_cpu")).toBeVisible();
    await expect.element(screen.getByText("unknown")).toBeVisible();
  });

  test("triggers Accept callback on click and restores focus when closed", async () => {
    const trigger = document.createElement("button");
    trigger.textContent = "Send trigger";
    document.body.appendChild(trigger);
    trigger.focus();

    const onaccept = vi.fn();
    const oncancel = vi.fn();

    const screen = await render(SlowPlanConsentModal, {
      payload: SAMPLE_PAYLOAD,
      onaccept,
      oncancel,
    });

    await screen.getByRole("button", { name: "Accept" }).click();
    expect(onaccept).toHaveBeenCalledTimes(1);

    await screen.rerender({ payload: null, onaccept, oncancel });
    expect(document.activeElement).toBe(trigger);
    trigger.remove();
  });

  test("renders localized warning and actions in fr, ar, and es", async () => {
    i18n.setLocale("fr");
    const screen = await render(SlowPlanConsentModal, {
      payload: SAMPLE_PAYLOAD,
      onaccept: vi.fn(),
      oncancel: vi.fn(),
    });

    await expect
      .element(screen.getByText("Cette opération peut prendre beaucoup de temps."))
      .toBeVisible();
    await expect.element(screen.getByRole("button", { name: "Annuler" })).toBeVisible();
    await expect.element(screen.getByRole("button", { name: "Accepter" })).toBeVisible();

    i18n.setLocale("ar");
    await expect.element(screen.getByText("قد يستغرق هذا وقتاً طويلاً جداً.")).toBeVisible();
    await expect.element(screen.getByRole("button", { name: "إلغاء" })).toBeVisible();
    await expect.element(screen.getByRole("button", { name: "قبول" })).toBeVisible();

    i18n.setLocale("es");
    await expect.element(screen.getByText("Esto puede tardar mucho tiempo.")).toBeVisible();
    await expect.element(screen.getByRole("button", { name: "Cancelar" })).toBeVisible();
    await expect.element(screen.getByRole("button", { name: "Aceptar" })).toBeVisible();
  });

  test("localizes engine 'unknown' and 'Unknown' estimate_display values across locales", async () => {
    i18n.setLocale("fr");
    const screen = await render(SlowPlanConsentModal, {
      payload: {
        ...SAMPLE_PAYLOAD,
        estimate_s: null,
        estimate_display: "unknown",
        estimate_rate: null,
      },
      onaccept: vi.fn(),
      oncancel: vi.fn(),
    });

    await expect.element(screen.getByText("inconnu")).toBeVisible();

    await screen.rerender({
      payload: {
        ...SAMPLE_PAYLOAD,
        estimate_s: null,
        estimate_display: " Unknown ",
        estimate_rate: null,
      },
      onaccept: vi.fn(),
      oncancel: vi.fn(),
    });

    i18n.setLocale("ar");
    await expect.element(screen.getByText("غير معروف")).toBeVisible();

    i18n.setLocale("es");
    await expect.element(screen.getByText("desconocido")).toBeVisible();
  });
});

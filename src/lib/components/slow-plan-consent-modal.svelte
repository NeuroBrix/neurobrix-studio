<script lang="ts">
  import { i18n } from "#lib/i18n/index.svelte.js";
  import type { SlowPlanConsentPayload } from "#lib/services/slow-plan-consent.js";

  interface Props {
    payload: SlowPlanConsentPayload | null;
    onaccept: () => void;
    oncancel: () => void;
  }

  let { payload, onaccept, oncancel }: Props = $props();

  let cancelBtn = $state<HTMLButtonElement | null>(null);
  let acceptBtn = $state<HTMLButtonElement | null>(null);
  let previousFocus: HTMLElement | null = null;

  const strategyText = $derived.by(() => {
    if (!payload) return "";
    const label = payload.strategy_label.trim();
    return label || payload.strategy;
  });

  const estimateText = $derived.by(() => {
    if (!payload) return "";
    const display = payload.estimate_display.trim();
    if (!display || display.toLowerCase() === "unknown") {
      return i18n.t.slowPlanModal.estimateUnknown;
    }
    return display;
  });

  $effect(() => {
    if (payload && cancelBtn) {
      if (!previousFocus && document.activeElement instanceof HTMLElement) {
        previousFocus = document.activeElement;
      }
      cancelBtn.focus();
    } else if (!payload && previousFocus) {
      const target = previousFocus;
      previousFocus = null;
      target.focus();
    }
  });

  function handleKeydown(event: KeyboardEvent): void {
    if (event.key === "Escape") {
      event.preventDefault();
      oncancel();
    } else if (event.key === "Tab" && cancelBtn && acceptBtn) {
      if (event.shiftKey) {
        if (document.activeElement === cancelBtn || document.activeElement !== acceptBtn) {
          event.preventDefault();
          acceptBtn.focus();
        }
      } else if (document.activeElement === acceptBtn || document.activeElement !== cancelBtn) {
        event.preventDefault();
        cancelBtn.focus();
      }
    }
  }
</script>

{#if payload}
  <div
    role="dialog"
    aria-modal="true"
    aria-labelledby="slow-plan-consent-title"
    aria-describedby="slow-plan-consent-warning"
    tabindex="-1"
    onkeydown={handleKeydown}
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-xs"
  >
    <div class="w-full max-w-md rounded-xl border bg-background p-5 text-foreground shadow-xl">
      <div class="flex items-center gap-2.5">
        <svg
          aria-hidden="true"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="2"
          stroke-linecap="round"
          stroke-linejoin="round"
          class="size-5 shrink-0 text-amber-600 dark:text-amber-400"
        >
          <path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3" />
          <path d="M12 9v4" />
          <path d="M12 17h.01" />
        </svg>
        <h3 id="slow-plan-consent-title" class="text-base font-semibold">
          {i18n.t.slowPlanModal.title}
        </h3>
      </div>

      <p
        id="slow-plan-consent-warning"
        class="mt-3 rounded-lg border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-sm font-medium text-amber-900 dark:text-amber-200"
      >
        {i18n.t.slowPlanModal.warning}
      </p>

      <dl class="mt-4 space-y-2 rounded-lg border bg-muted/40 p-3.5 text-sm">
        <div class="flex justify-between gap-4">
          <dt class="text-muted-foreground">{i18n.t.slowPlanModal.modelLabel}</dt>
          <dd class="text-end font-mono text-xs font-medium break-all">{payload.model}</dd>
        </div>
        <div class="flex justify-between gap-4">
          <dt class="text-muted-foreground">{i18n.t.slowPlanModal.strategyLabel}</dt>
          <dd class="text-end font-medium">{strategyText}</dd>
        </div>
        <div class="flex justify-between gap-4">
          <dt class="text-muted-foreground">{i18n.t.slowPlanModal.estimateLabel}</dt>
          <dd class="text-end font-medium">{estimateText}</dd>
        </div>
      </dl>

      <div class="mt-5 flex justify-end gap-2">
        <button
          bind:this={cancelBtn}
          type="button"
          onclick={oncancel}
          class="rounded-lg border px-4 py-2 text-sm font-medium hover:bg-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
        >
          {i18n.t.slowPlanModal.cancel}
        </button>
        <button
          bind:this={acceptBtn}
          type="button"
          onclick={onaccept}
          class="rounded-lg bg-primary px-4 py-2 text-sm font-medium text-primary-foreground hover:opacity-90 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
        >
          {i18n.t.slowPlanModal.accept}
        </button>
      </div>
    </div>
  </div>
{/if}

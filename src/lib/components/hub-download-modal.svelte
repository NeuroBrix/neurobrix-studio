<script lang="ts">
  import { CloudDownload, Loader2, X } from "@lucide/svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import {
    formatBytes,
    formatDaemonChannelNote,
    formatPlanBytes,
    formatPlanUnavailableReason,
    hasAcceptedFormGatedLicense,
    isFormGatedLicense,
    recordFormGatedLicenseAcceptance,
    resolvePlanBytes,
    type StrategyTier,
  } from "#lib/services/studio.js";
  import { studio } from "#lib/states/studio.svelte.js";

  const plan = $derived(studio.downloadPlan);

  const needsFormLicenseGate = $derived(
    Boolean(studio.pendingDownloadModel && isFormGatedLicense(studio.pendingDownloadModel.license)),
  );

  let formLicenseAccepted = $state(false);

  $effect(() => {
    const model = studio.pendingDownloadModel;
    formLicenseAccepted =
      model && isFormGatedLicense(model.license)
        ? hasAcceptedFormGatedLicense(model.slug, model.license ?? "")
        : false;
  });

  const downloadSizeBytes = $derived.by(() => {
    const fromPlan = resolvePlanBytes(plan?.downloadSizeBytes, plan?.downloadSizeMb);
    return fromPlan ?? studio.pendingDownloadModel?.fileSizeBytes ?? null;
  });

  const memoryNeedBytes = $derived(resolvePlanBytes(plan?.memoryNeedBytes, plan?.memoryNeedMb));

  const cardMemoryBytes = $derived(resolvePlanBytes(null, plan?.cardMemoryMb));

  const cardFreeBytes = $derived(resolvePlanBytes(null, plan?.cardFreeMb, { allowZero: true }));

  const primaryGpuName = $derived.by(() => {
    if (!plan || plan.gpus.length === 0) return null;
    const match =
      plan.cardMemoryMb != null
        ? plan.gpus.find((g) => g.totalMb === plan.cardMemoryMb)
        : undefined;
    return (match ?? plan.gpus[0])?.name || null;
  });

  const isSlowPlan = $derived(
    Boolean(
      plan &&
        (plan.needsConsent || plan.strategyTier === "slow_consent" || plan.strategyTier === "cpu"),
    ),
  );

  const daemonNoteMessage = $derived(
    studio.downloadPlanDaemonNote
      ? formatDaemonChannelNote(studio.downloadPlanDaemonNote, i18n.t)
      : null,
  );

  const unavailableMessage = $derived.by(() => {
    const reason = studio.downloadPlanUnavailableReason;
    if (!reason) return null;
    return typeof reason === "string" ? reason : formatPlanUnavailableReason(reason, i18n.t);
  });

  function tierLabel(tier: StrategyTier): string {
    switch (tier) {
      case "all_gpu":
        return i18n.t.hubModal.tierAllGpu;
      case "partial_offload":
        return i18n.t.hubModal.tierPartialOffload;
      case "slow_consent":
        return i18n.t.hubModal.tierSlowConsent;
      case "cpu":
        return i18n.t.hubModal.tierCpu;
    }
  }
</script>

{#if studio.pendingDownloadModel}
  {@const model = studio.pendingDownloadModel}
  <div
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-xs"
    role="dialog"
    aria-modal="true"
    aria-labelledby="hub-download-title"
  >
    <div class="w-full max-w-lg rounded-xl border bg-background p-6 text-foreground shadow-xl">
      <div class="flex items-start justify-between gap-4">
        <div class="flex items-center gap-2.5">
          <CloudDownload class="size-5 shrink-0 text-primary" />
          <h2 id="hub-download-title" class="text-lg font-semibold">{i18n.t.hubModal.title}</h2>
        </div>
        <button
          type="button"
          class="rounded-md p-1 text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-40"
          onclick={() => studio.closeDownloadModal()}
          aria-label={studio.downloadSuccess ? i18n.t.hubModal.close : i18n.t.hubModal.cancel}
        >
          <X class="size-4" />
        </button>
      </div>

      <p class="mt-3 text-sm text-muted-foreground">{i18n.t.hubModal.description}</p>

      <dl class="mt-4 space-y-2 rounded-lg border bg-muted/40 p-3.5 text-sm">
        <div class="flex justify-between gap-4">
          <dt class="text-muted-foreground">{i18n.t.workspace.modelButton}</dt>
          <dd class="font-mono text-xs font-medium">{model.slug}</dd>
        </div>
        {#if model.license}
          <div class="flex justify-between gap-4">
            <dt class="text-muted-foreground">{i18n.t.hubModal.licenseLabel}</dt>
            <dd class="font-medium">{model.license}</dd>
          </div>
        {/if}
      </dl>

      <div class="mt-3 grid grid-cols-1 gap-2 sm:grid-cols-3">
        <div class="rounded-lg border bg-muted/30 p-3" data-testid="plan-download-size">
          <div class="text-xs text-muted-foreground">{i18n.t.hubModal.sizeLabel}</div>
          <div class="mt-1 text-sm font-semibold">{formatBytes(downloadSizeBytes)}</div>
        </div>

        <div class="rounded-lg border bg-muted/30 p-3" data-testid="plan-memory-need">
          <div class="text-xs text-muted-foreground">{i18n.t.hubModal.memoryNeedLabel}</div>
          <div class="mt-1 text-sm font-semibold">
            {#if studio.downloadPlanLoading && !plan}
              <span class="text-muted-foreground">…</span>
            {:else}
              {formatBytes(memoryNeedBytes)}
            {/if}
          </div>
          {#if plan?.dtype}
            <div class="mt-0.5 text-[11px] text-muted-foreground">{plan.dtype}</div>
          {/if}
        </div>

        <div class="rounded-lg border bg-muted/30 p-3" data-testid="plan-card-memory">
          <div class="text-xs text-muted-foreground">{i18n.t.hubModal.cardMemoryLabel}</div>
          <div class="mt-1 text-sm font-semibold">
            {#if studio.downloadPlanLoading && !plan}
              <span class="text-muted-foreground">…</span>
            {:else if plan && cardMemoryBytes !== null}
              {formatBytes(cardMemoryBytes)}
            {:else if plan && plan.gpus.length > 0}
              {i18n.t.hubModal.unknownCardMemory}
            {:else if plan}
              {i18n.t.hubModal.cpuOnlyCard}
            {:else}
              -
            {/if}
          </div>
          {#if plan && cardFreeBytes !== null}
            <div class="mt-0.5 text-[11px] text-muted-foreground">
              {formatPlanBytes(cardFreeBytes)} {i18n.t.hubModal.cardFreeSuffix}
            </div>
          {/if}
          {#if primaryGpuName}
            <div class="mt-0.5 truncate text-[11px] text-muted-foreground" title={primaryGpuName}>
              {primaryGpuName}
            </div>
          {/if}
        </div>
      </div>

      {#if studio.downloadPlanLoading && !plan}
        <div
          class="mt-3 flex items-center gap-2 rounded-lg border bg-muted/20 px-3 py-2 text-xs text-muted-foreground"
          data-testid="plan-loading"
        >
          <Loader2 class="size-3.5 animate-spin shrink-0" />
          <span>{i18n.t.hubModal.planLoading}</span>
        </div>
      {:else if plan}
        <div class="mt-3 space-y-2 rounded-lg border bg-muted/30 p-3 text-xs">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <span class="text-muted-foreground">{i18n.t.hubModal.plannerStrategyLabel}</span>
            <span data-testid="plan-strategy-tier" class="font-medium text-foreground">
              {tierLabel(plan.strategyTier)}
            </span>
          </div>
          {#if plan.strategyLabel}
            <div class="font-medium text-foreground">{plan.strategyLabel}</div>
          {/if}
          {#if plan.why}
            <p class="text-muted-foreground">{plan.why}</p>
          {/if}
          {#if plan.estimateDisplay || isSlowPlan}
            <div class="text-muted-foreground">
              {i18n.t.hubModal.estimateLabel}:
              <span class="font-medium text-foreground">
                {plan.estimateDisplay || i18n.t.slowPlanModal.noEstimate}
              </span>
            </div>
          {/if}
          {#if isSlowPlan}
            <p
              data-testid="plan-slow-consent-note"
              class="rounded-md border border-amber-500/40 bg-amber-500/10 px-2.5 py-2 text-amber-900 dark:text-amber-200"
            >
              {plan.needsConsent ? i18n.t.hubModal.slowConsentNote : i18n.t.hubModal.slowPlanNotice}
            </p>
          {/if}
          {#if daemonNoteMessage}
            <p data-testid="plan-daemon-note" class="text-[11px] text-muted-foreground">
              {daemonNoteMessage}
            </p>
          {/if}
        </div>
      {:else if unavailableMessage}
        <p
          data-testid="plan-unavailable-note"
          class="mt-3 rounded-lg border bg-muted/20 px-3 py-2 text-xs text-muted-foreground"
        >
          {unavailableMessage}
        </p>
      {/if}

      {#if studio.downloadLogs.length > 0}
        <div
          class="mt-4 max-h-40 overflow-y-auto rounded-md border bg-muted/30 p-2.5 font-mono text-xs text-muted-foreground"
        >
          {#each studio.downloadLogs as line, idx (idx)}
            <div class="whitespace-pre-wrap">{line}</div>
          {/each}
        </div>
      {/if}

      {#if studio.downloadError}
        <p
          role="alert"
          class="mt-3 rounded-md border border-destructive/50 bg-destructive/10 p-2.5 text-xs text-destructive"
        >
          {i18n.t.hubModal.failed}: {studio.downloadError}
        </p>
      {/if}

      {#if studio.downloadCancelled}
        <p
          role="status"
          class="mt-3 rounded-md border bg-muted/40 p-2.5 text-xs text-muted-foreground"
        >
          {i18n.t.hubModal.stopped}
        </p>
      {/if}

      {#if studio.downloadSuccess}
        <p
          role="status"
          class="mt-3 rounded-md border border-emerald-500/40 bg-emerald-500/10 p-2.5 text-xs text-emerald-700 dark:text-emerald-300"
        >
          {i18n.t.hubModal.completed}
        </p>
      {/if}

      {#if needsFormLicenseGate && !studio.downloadSuccess}
        <div
          class="mt-3 rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-xs text-amber-900 dark:text-amber-200"
          data-testid="form-gated-license-box"
        >
          <p>{i18n.t.hubModal.formGatedLicenseNotice}</p>
          <label class="mt-2 flex cursor-pointer items-start gap-2 font-medium">
            <input
              type="checkbox"
              class="mt-0.5 size-3.5 shrink-0 accent-primary"
              bind:checked={formLicenseAccepted}
              data-testid="form-gated-license-checkbox"
            >
            <span>{i18n.t.hubModal.formGatedLicenseCheckbox}</span>
          </label>
        </div>
      {/if}

      <div class="mt-5 flex justify-end gap-2">
        <button
          type="button"
          class={studio.downloadSuccess
            ? "rounded-md bg-primary px-4 py-2 text-sm font-medium text-primary-foreground hover:opacity-90"
            : "rounded-md border px-3.5 py-2 text-sm font-medium hover:bg-muted disabled:opacity-40"}
          onclick={() =>
            studio.downloadSuccess || !studio.downloading
              ? studio.closeDownloadModal()
              : studio.cancelHubDownload()}
        >
          {studio.downloadSuccess ? i18n.t.hubModal.done : i18n.t.hubModal.cancel}
        </button>
        {#if !studio.downloadSuccess}
          <button
            type="button"
            class="inline-flex items-center gap-2 rounded-md bg-primary px-4 py-2 text-sm font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50"
            onclick={() => {
              if (needsFormLicenseGate) {
                recordFormGatedLicenseAcceptance(model.slug, model.license ?? "");
              }
              void studio.confirmHubDownload();
            }}
            disabled={studio.downloading || (needsFormLicenseGate && !formLicenseAccepted)}
          >
            <CloudDownload class="size-4" />
            {studio.downloading
              ? i18n.t.hubModal.downloading
              : studio.downloadCancelled
                ? i18n.t.hubModal.resumeDownload
                : i18n.t.hubModal.confirmDownload}
          </button>
        {/if}
      </div>
    </div>
  </div>
{/if}

<script lang="ts">
  import { HardDrive, Lock, RefreshCw, Trash2 } from "@lucide/svelte";
  import { onMount } from "svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import {
    getOtherCachedQuantModes,
    inspectModelQuantCache,
    isQuantModeLocked,
    type ModelQuantCacheStatus,
    primaryCachedQuantMode,
    purgeModelQuantCache,
    WEIGHT_QUANT_MODES,
    type WeightQuantMode,
  } from "#lib/services/quant-cache.js";
  import { type CatalogModel, formatBytes } from "#lib/services/studio.js";
  import { studio } from "#lib/states/studio.svelte.js";

  interface Props {
    weightQuant: WeightQuantMode;
    dropOriginalWeights: boolean;
    quantSupported: boolean;
    dropFlagSupported: boolean;
    modelUnsupportedReason?: string | null;
    supportedModes?: readonly string[];
    unavailableModes?: Readonly<Record<string, string>>;
    onSelectWeightQuant: (mode: WeightQuantMode) => void;
    onToggleDropOriginalWeights: (value: boolean) => void;
  }

  let {
    weightQuant,
    dropOriginalWeights,
    quantSupported,
    dropFlagSupported,
    modelUnsupportedReason = null,
    supportedModes = WEIGHT_QUANT_MODES,
    unavailableModes = {},
    onSelectWeightQuant,
    onToggleDropOriginalWeights,
  }: Props = $props();

  const installedModels = $derived<CatalogModel[]>(
    studio.catalog.families.flatMap((f) => f.models).filter((m) => m.installed),
  );

  let manualModelSlug = $state<string | null>(null);
  const inspectedModel = $derived.by<CatalogModel | null>(() => {
    if (manualModelSlug) {
      const found = installedModels.find((m) => m.slug === manualModelSlug);
      if (found) return found;
    }
    if (studio.selectedModel?.installed) {
      return studio.selectedModel;
    }
    return installedModels[0] ?? null;
  });

  let cacheStatus = $state.raw<ModelQuantCacheStatus | null>(null);
  let lastInspectedSlug = $state<string | null>(null);
  let inspectLoading = $state(false);
  let inspectError = $state<string | null>(null);
  let purgingMode = $state<string | null>(null);
  let purgeNotice = $state<string | null>(null);
  let purgeError = $state<string | null>(null);
  let lockedAttemptMode = $state<WeightQuantMode | null>(null);
  let opSeq = 0;

  const isInspectedModelServed = $derived.by(() => {
    const slug = inspectedModel?.slug;
    if (!slug) return false;
    if (studio.serveStatus.state === "running_owned") {
      return studio.serveStatus.model === slug;
    }
    if (studio.serveStatus.state === "running_external") {
      return studio.serveStatus.models.includes(slug);
    }
    return false;
  });

  const isInspectionUnresolved = $derived(
    inspectedModel !== null &&
      (cacheStatus === null || cacheStatus.modelSlug !== inspectedModel.slug),
  );

  function fill(template: string, values: Record<string, string | number>): string {
    return template.replace(/\{(\w+)\}/g, (all, key: string) =>
      key in values ? String(values[key]) : all,
    );
  }

  function modeLabel(mode: WeightQuantMode): string {
    switch (mode) {
      case "none":
        return i18n.t.settings.weightQuantNone;
      case "int8":
        return i18n.t.settings.weightQuantInt8;
      case "int4":
        return i18n.t.settings.weightQuantInt4;
      case "int4_hadamard":
        return i18n.t.settings.weightQuantInt4Hadamard;
    }
  }

  async function refreshCache(slug: string | null): Promise<void> {
    const seq = ++opSeq;
    if (slug !== lastInspectedSlug) {
      lastInspectedSlug = slug;
      cacheStatus = null;
      inspectError = null;
      purgeNotice = null;
      purgeError = null;
      lockedAttemptMode = null;
    }
    if (!slug) {
      cacheStatus = null;
      inspectError = null;
      inspectLoading = false;
      return;
    }
    inspectLoading = true;
    inspectError = null;
    try {
      const status = await inspectModelQuantCache(slug);
      if (seq !== opSeq || inspectedModel?.slug !== slug) return;
      cacheStatus = status;
      lockedAttemptMode = null;
    } catch (err: unknown) {
      if (seq !== opSeq || inspectedModel?.slug !== slug) return;
      inspectError = err instanceof Error ? err.message : String(err);
    } finally {
      if (seq === opSeq) {
        inspectLoading = false;
      }
    }
  }

  onMount(() => {
    void refreshCache(inspectedModel?.slug ?? null);
  });

  $effect(() => {
    const slug = inspectedModel?.slug ?? null;
    void refreshCache(slug);
  });

  function isModeSupported(mode: WeightQuantMode): boolean {
    if (!quantSupported || modelUnsupportedReason) return false;
    if (mode === "none") return true;
    if (mode in unavailableModes) return false;
    return supportedModes.includes(mode);
  }

  const unavailableModeEntries = $derived(
    Object.entries(unavailableModes).filter(([, reason]) => reason.trim().length > 0),
  );

  function handleModeClick(mode: WeightQuantMode): void {
    if (!isModeSupported(mode) || isInspectionUnresolved) return;
    if (isQuantModeLocked(mode, cacheStatus)) {
      lockedAttemptMode = mode;
      return;
    }
    lockedAttemptMode = null;
    purgeNotice = null;
    onSelectWeightQuant(mode);
  }

  function handleModeHover(mode: WeightQuantMode): void {
    if (isModeSupported(mode) && !isInspectionUnresolved && isQuantModeLocked(mode, cacheStatus)) {
      lockedAttemptMode = mode;
    }
  }

  async function handlePurge(mode: string): Promise<void> {
    const targetSlug = inspectedModel?.slug;
    if (!targetSlug || purgingMode || cacheStatus?.modelSlug !== targetSlug) return;
    if (isInspectedModelServed) {
      purgeError = i18n.t.settings.quantCacheServeActiveError;
      return;
    }
    const seq = ++opSeq;
    inspectLoading = false;
    purgingMode = mode;
    purgeError = null;
    purgeNotice = null;
    try {
      const res = await purgeModelQuantCache(targetSlug, mode);
      if (seq !== opSeq || inspectedModel?.slug !== targetSlug) return;
      cacheStatus = res.status;
      purgeNotice = fill(i18n.t.settings.quantCachePurgedNotice, {
        mode,
        size: formatBytes(res.freedBytes),
      });
    } catch (err: unknown) {
      if (seq !== opSeq || inspectedModel?.slug !== targetSlug) return;
      purgeError = err instanceof Error ? err.message : String(err);
    } finally {
      if (seq === opSeq || inspectedModel?.slug !== targetSlug) {
        purgingMode = null;
      }
    }
  }

  function handleRedownloadOriginals(): void {
    if (!inspectedModel) return;
    studio.openDownloadModal(inspectedModel, { replace: true });
  }

  const otherCachedModes = $derived(getOtherCachedQuantModes(weightQuant, cacheStatus));
  const showLockedBanner = $derived(
    Boolean(
      cacheStatus &&
        cacheStatus.cacheStatus === "originals_dropped" &&
        (lockedAttemptMode !== null || isQuantModeLocked(weightQuant, cacheStatus)),
    ),
  );
</script>

<div class="space-y-3 rounded-lg border bg-background/60 p-3.5 md:col-span-2">
  <div class="flex flex-wrap items-center justify-between gap-2">
    <span class="text-sm font-medium">{i18n.t.settings.weightQuantLabel}</span>
    {#if installedModels.length > 0 && inspectedModel}
      <div class="flex items-center gap-2 text-xs">
        <span class="text-muted-foreground">{i18n.t.settings.quantCacheModelLabel}:</span>
        {#if installedModels.length > 1}
          <select
            aria-label={i18n.t.settings.quantCacheModelLabel}
            value={inspectedModel.slug}
            onchange={(e) => {
              manualModelSlug = (e.currentTarget as HTMLSelectElement).value;
            }}
            class="rounded border bg-background px-2 py-1 font-mono text-[11px]"
          >
            {#each installedModels as m (m.slug)}
              <option value={m.slug}>{m.slug}</option>
            {/each}
          </select>
        {:else}
          <span class="rounded bg-muted px-2 py-0.5 font-mono text-[11px]"
            >{inspectedModel.slug}</span
          >
        {/if}
        <button
          type="button"
          onclick={() => refreshCache(inspectedModel?.slug ?? null)}
          disabled={inspectLoading}
          title={i18n.t.models.refresh}
          class="rounded border p-1 hover:bg-accent disabled:opacity-50"
        >
          <RefreshCw class="size-3 {inspectLoading ? 'animate-spin' : ''}" />
        </button>
      </div>
    {/if}
  </div>

  <fieldset
    aria-label={i18n.t.settings.weightQuantLabel}
    data-testid="setting-weight-quant"
    class="grid gap-2 sm:grid-cols-2"
  >
    {#each WEIGHT_QUANT_MODES as mode (mode)}
      {@const locked = isQuantModeLocked(mode, cacheStatus)}
      {@const modeSupported = isModeSupported(mode)}
      {@const unavailableReason = unavailableModes[mode] ?? null}
      {@const selected = weightQuant === mode}
      {@const disabled = locked || !modeSupported || isInspectionUnresolved}
      <button
        type="button"
        aria-pressed={selected}
        aria-disabled={disabled}
        title={unavailableReason ?? undefined}
        data-testid="weight-quant-option-{mode}"
        onclick={() => handleModeClick(mode)}
        onmouseenter={() => handleModeHover(mode)}
        onfocus={() => handleModeHover(mode)}
        class="flex items-center justify-between gap-2 rounded-md border px-3 py-2 text-left text-xs transition-colors {selected
          ? 'border-primary bg-primary/10 font-medium text-foreground'
          : disabled
            ? 'cursor-not-allowed border-dashed bg-muted/40 text-muted-foreground opacity-65'
            : 'bg-background hover:bg-accent'}"
      >
        <span class="truncate">{modeLabel(mode)}</span>
        {#if locked}
          <Lock class="size-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
        {/if}
      </button>
    {/each}
  </fieldset>

  {#if modelUnsupportedReason}
    <span class="block text-[11px] text-muted-foreground" data-testid="weight-quant-model-reason">
      {modelUnsupportedReason}
    </span>
  {:else if !quantSupported}
    <span class="block text-[11px] text-muted-foreground">
      {i18n.t.settings.flagUnsupportedByEngine}
    </span>
  {:else if unavailableModeEntries.length > 0}
    <ul
      class="space-y-0.5 text-[11px] text-muted-foreground"
      data-testid="weight-quant-unavailable-reasons"
    >
      {#each unavailableModeEntries as [mode, reason] (mode)}
        <li>{mode}: {reason}</li>
      {/each}
    </ul>
  {/if}

  {#if cacheStatus}
    <div
      data-testid="quant-cache-summary"
      class="flex flex-wrap items-center gap-2 text-[11px] text-muted-foreground"
    >
      <span class="inline-flex items-center gap-1 rounded-full border px-2 py-0.5">
        <HardDrive class="size-3" />
        {#if cacheStatus.cacheStatus === "ready"}
          {fill(i18n.t.settings.quantCacheOriginalsPresent, {
            size: formatBytes(cacheStatus.originalBytes),
          })}
        {:else if cacheStatus.cacheStatus === "originals_dropped"}
          {i18n.t.settings.quantCacheOriginalsMissing}
        {:else if cacheStatus.cacheStatus === "not_installed"}
          {i18n.t.settings.quantCacheNotInstalled}
        {:else}
          {i18n.t.settings.quantCacheUnknown}
        {/if}
      </span>

      {#each cacheStatus.cachedQuantModes as cachedMode (cachedMode)}
        {@const bytes = cacheStatus.variantBytes[cachedMode] ?? 0}
        <span
          class="inline-flex items-center gap-1.5 rounded-full border bg-muted/40 px-2 py-0.5 text-foreground"
        >
          <span>
            {fill(i18n.t.settings.quantCacheVariantEntry, {
              mode: cachedMode,
              size: formatBytes(bytes),
            })}
          </span>
          <button
            type="button"
            disabled={purgingMode !== null || isInspectedModelServed}
            data-testid="clear-quant-cache-{cachedMode}"
            onclick={() => handlePurge(cachedMode)}
            title={i18n.t.settings.quantCacheClearVariant}
            class="inline-flex items-center gap-0.5 rounded px-1 py-0.5 text-[10px] text-destructive hover:bg-destructive/10 disabled:opacity-50"
          >
            <Trash2 class="size-2.5" />
            {i18n.t.settings.quantCacheClearVariant}
          </button>
        </span>
      {/each}
    </div>
  {/if}

  {#if showLockedBanner && cacheStatus}
    <div
      role="alert"
      data-testid="quant-originals-locked-banner"
      class="flex flex-wrap items-center justify-between gap-2 rounded-md border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-950 dark:text-amber-100"
    >
      <span class="min-w-0 flex-1">
        {fill(i18n.t.settings.quantCacheLockedBanner, {
          mode: primaryCachedQuantMode(cacheStatus),
        })}
      </span>
      {#if inspectedModel}
        <button
          type="button"
          data-testid="redownload-original-weights-btn"
          onclick={handleRedownloadOriginals}
          class="shrink-0 rounded-md border border-amber-600/40 bg-background px-2.5 py-1 text-[11px] font-medium hover:bg-accent"
        >
          {i18n.t.settings.quantCacheRedownloadBtn}
        </button>
      {/if}
    </div>
  {/if}

  {#if otherCachedModes.length > 0 && cacheStatus}
    {#each otherCachedModes as prevMode (prevMode)}
      {@const prevBytes = cacheStatus.variantBytes[prevMode] ?? 0}
      <div
        role="status"
        data-testid="quant-purge-prompt"
        class="flex flex-wrap items-center justify-between gap-2 rounded-md border border-sky-500/40 bg-sky-500/10 px-3 py-2 text-xs text-sky-950 dark:text-sky-100"
      >
        <span class="min-w-0 flex-1">
          {fill(i18n.t.settings.quantCachePurgePrompt, {
            previous: prevMode,
            next: weightQuant,
            size: formatBytes(prevBytes),
          })}
        </span>
        <button
          type="button"
          disabled={purgingMode !== null || isInspectedModelServed}
          data-testid="purge-previous-quant-btn-{prevMode}"
          onclick={() => handlePurge(prevMode)}
          class="shrink-0 rounded-md border border-sky-600/40 bg-background px-2.5 py-1 text-[11px] font-medium hover:bg-accent disabled:opacity-50"
        >
          {fill(i18n.t.settings.quantCachePurgeBtn, { mode: prevMode })}
        </button>
      </div>
    {/each}
  {/if}

  {#if isInspectedModelServed && cacheStatus && cacheStatus.cachedQuantModes.length > 0}
    <p
      role="status"
      data-testid="quant-cache-serve-active-notice"
      class="text-[11px] text-amber-700 dark:text-amber-300"
    >
      {i18n.t.settings.quantCacheServeActiveError}
    </p>
  {/if}

  {#if purgeNotice}
    <p role="status" class="text-[11px] text-emerald-700 dark:text-emerald-300">
      {purgeNotice}
    </p>
  {/if}

  {#if purgeError || inspectError}
    <p role="alert" class="text-[11px] text-destructive">
      {purgeError ?? inspectError}
    </p>
  {/if}

  <label
    title={i18n.t.settings.dropOriginalWeightsHelp}
    class="flex cursor-pointer items-start gap-2.5 pt-1 text-xs"
  >
    <input
      type="checkbox"
      data-testid="setting-drop-original-weights"
      checked={dropOriginalWeights}
      disabled={!quantSupported || !dropFlagSupported || Boolean(modelUnsupportedReason) || weightQuant === "none"}
      onchange={(e) => {
        onToggleDropOriginalWeights((e.currentTarget as HTMLInputElement).checked);
      }}
      class="mt-0.5 size-4 accent-primary disabled:opacity-50"
    >
    <span class="space-y-0.5">
      <span class="block font-medium">{i18n.t.settings.dropOriginalWeightsLabel}</span>
      <span class="block text-[11px] text-muted-foreground">
        {i18n.t.settings.dropOriginalWeightsHelp}
      </span>
      {#if quantSupported && !dropFlagSupported}
        <span class="block text-[11px] text-muted-foreground">
          {i18n.t.settings.flagUnsupportedByEngine}
        </span>
      {/if}
    </span>
  </label>
</div>

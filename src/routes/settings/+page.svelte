<script lang="ts">
  import { Globe, Monitor, Moon, RefreshCw, Save, Sun } from "@lucide/svelte";
  import { onMount } from "svelte";
  import AppInformation from "#lib/components/app-information.svelte";
  import EngineStatus from "#lib/components/engine-status.svelte";
  import { i18n, LOCALE_LABELS, SUPPORTED_LOCALES } from "#lib/i18n/index.svelte.js";
  import {
    type EngineAvailability,
    getEngineAvailability,
  } from "#lib/services/engine-discovery.js";
  import type { StudioSettings, StudioTheme } from "#lib/services/studio.js";
  import { studio } from "#lib/states/studio.svelte.js";

  let draft = $state<StudioSettings>({ ...studio.settings });
  let savedNotice = $state(false);
  let engineAvailability = $state.raw<EngineAvailability | null>(null);

  const currentEngineVersion = $derived(
    engineAvailability &&
      (engineAvailability.state === "compatible" || engineAvailability.state === "incompatible")
      ? engineAvailability.engine_version
      : null,
  );

  async function refreshEngine(): Promise<void> {
    engineAvailability = await getEngineAvailability();
  }

  onMount(() => {
    void refreshEngine();
  });

  $effect(() => {
    draft = { ...studio.settings };
  });

  async function handleLocaleChange(event: Event): Promise<void> {
    const locale = (event.currentTarget as HTMLSelectElement).value;
    draft = { ...draft, locale };
    await studio.updateSettings(draft);
  }

  async function handleThemeChange(theme: StudioTheme): Promise<void> {
    draft = { ...draft, theme };
    await studio.updateSettings(draft);
  }

  async function handleSave(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    await studio.updateSettings(draft);
    savedNotice = true;
    await Promise.all([refreshEngine(), studio.refreshCatalog()]);
  }
</script>

<h1 class="text-3xl font-semibold tracking-tight">{i18n.t.settings.title}</h1>

<!-- Appearance / Theme selector (System / Light / Dark) -->
<section class="max-w-2xl space-y-3 rounded-xl border bg-background p-5">
  <h2 class="text-lg font-semibold">{i18n.t.settings.appearanceSection}</h2>
  <fieldset class="space-y-1.5 text-sm">
    <legend class="font-medium">{i18n.t.settings.themeLabel}</legend>
    <div class="flex flex-wrap gap-2 pt-1">
      <button
        type="button"
        aria-pressed={draft.theme === "system"}
        onclick={() => handleThemeChange("system")}
        class="inline-flex items-center gap-2 rounded-lg border px-3.5 py-2 text-sm font-medium transition {draft.theme === 'system'
          ? 'border-primary bg-primary text-primary-foreground'
          : 'hover:bg-accent'}"
      >
        <Monitor class="size-4" />
        {i18n.t.settings.themeSystem}
      </button>
      <button
        type="button"
        aria-pressed={draft.theme === "light"}
        onclick={() => handleThemeChange("light")}
        class="inline-flex items-center gap-2 rounded-lg border px-3.5 py-2 text-sm font-medium transition {draft.theme === 'light'
          ? 'border-primary bg-primary text-primary-foreground'
          : 'hover:bg-accent'}"
      >
        <Sun class="size-4" />
        {i18n.t.settings.themeLight}
      </button>
      <button
        type="button"
        aria-pressed={draft.theme === "dark"}
        onclick={() => handleThemeChange("dark")}
        class="inline-flex items-center gap-2 rounded-lg border px-3.5 py-2 text-sm font-medium transition {draft.theme === 'dark'
          ? 'border-primary bg-primary text-primary-foreground'
          : 'hover:bg-accent'}"
      >
        <Moon class="size-4" />
        {i18n.t.settings.themeDark}
      </button>
    </div>
  </fieldset>
</section>

<!-- Language selector (EN / FR / AR RTL / ES) -->
<section class="max-w-2xl space-y-3 rounded-xl border bg-background p-5">
  <div class="flex items-center gap-2">
    <Globe class="size-4 text-primary" />
    <h2 class="text-lg font-semibold">{i18n.t.settings.languageSection}</h2>
  </div>
  <p class="text-xs text-muted-foreground">{i18n.t.settings.languageHelp}</p>
  <label class="block space-y-1 text-sm">
    <span class="font-medium">{i18n.t.settings.languageLabel}</span>
    <select
      value={draft.locale}
      onchange={handleLocaleChange}
      class="block w-full max-w-xs rounded-md border bg-background px-3 py-2 text-sm"
    >
      {#each SUPPORTED_LOCALES as code (code)}
        <option value={code}>{LOCALE_LABELS[code]} ({code.toUpperCase()})</option>
      {/each}
    </select>
  </label>
</section>

<!-- Engine status & automatic release update check -->
<section class="max-w-2xl space-y-4 rounded-xl border bg-background p-5">
  <div class="flex flex-wrap items-center justify-between gap-3">
    <h2 class="text-lg font-semibold">{i18n.t.settings.engineUpdatesSection}</h2>
    <button
      type="button"
      onclick={() => studio.checkUpdates(currentEngineVersion)}
      class="inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-xs font-medium hover:bg-accent"
    >
      <RefreshCw class="size-3.5" />
      {i18n.t.settings.checkUpdates}
    </button>
  </div>

  {#if engineAvailability}
    <EngineStatus availability={engineAvailability} refresh={() => void refreshEngine()} />
  {/if}

  {#if studio.releaseCheck}
    <div class="rounded-lg border bg-muted/30 p-3 text-xs">
      {#if studio.releaseCheck.error}
        <p class="text-destructive">{studio.releaseCheck.error}</p>
      {:else if studio.releaseCheck.updateAvailable}
        <div class="flex flex-wrap items-center justify-between gap-2">
          <p class="font-medium">
            {i18n.t.settings.updateAvailable} <strong>{studio.releaseCheck.latestVersion}</strong>
          </p>
          <button
            type="button"
            disabled={studio.upgrading}
            onclick={() => studio.runEngineUpgrade()}
            class="rounded-md bg-primary px-3 py-1.5 font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50"
          >
            {i18n.t.settings.upgradeNow}
          </button>
        </div>
      {:else}
        <p class="text-emerald-700 dark:text-emerald-300">
          {i18n.t.settings.upToDate}
          ({studio.releaseCheck.latestVersion ?? "—"})
        </p>
      {/if}
    </div>
  {/if}

  {#if studio.upgradeOutcome}
    <p
      role="status"
      class="rounded-md border p-2.5 text-xs {studio.upgradeOutcome.success
        ? 'border-emerald-500/40 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
        : 'border-destructive/50 bg-destructive/10 text-destructive'}"
    >
      {studio.upgradeOutcome.message}
    </p>
  {/if}
</section>

<!-- Engine Flags mapped to neurobrix serve --http -->
<form onsubmit={handleSave} class="max-w-2xl space-y-4 rounded-xl border bg-background p-5">
  <h2 class="text-lg font-semibold">{i18n.t.settings.engineFlagsSection}</h2>

  <label class="block space-y-1 text-sm">
    <span class="font-medium">{i18n.t.settings.enginePathLabel}</span>
    <input
      type="text"
      bind:value={draft.engineExecutablePath}
      placeholder={i18n.t.settings.enginePathPlaceholder}
      class="block w-full rounded-md border bg-background px-3 py-2 font-mono text-xs"
    >
  </label>

  <div class="grid gap-4 md:grid-cols-2">
    <label class="space-y-1 text-sm">
      <span class="font-medium">{i18n.t.settings.backendLabel}</span>
      <select
        bind:value={draft.backend}
        class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
      >
        <option value="triton">{i18n.t.settings.backendTriton}</option>
        <option value="pytorch">{i18n.t.settings.backendPytorch}</option>
      </select>
    </label>

    <label class="space-y-1 text-sm">
      <span class="font-medium">{i18n.t.settings.portLabel}</span>
      <input
        type="number"
        min="1024"
        max="65535"
        bind:value={draft.servePort}
        class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
      >
    </label>

    <label class="space-y-1 text-sm">
      <span class="font-medium">{i18n.t.settings.deviceLabel}</span>
      <input
        type="text"
        bind:value={draft.device}
        placeholder={i18n.t.settings.devicePlaceholder}
        class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
      >
    </label>

    <label class="space-y-1 text-sm">
      <span class="font-medium">{i18n.t.settings.temperatureLabel}</span>
      <input
        type="number"
        step="0.05"
        min="0"
        max="2"
        bind:value={draft.temperature}
        class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
      >
    </label>

    <label class="space-y-1 text-sm">
      <span class="font-medium">{i18n.t.settings.maxTokensLabel}</span>
      <input
        type="number"
        min="16"
        max="65536"
        bind:value={draft.maxTokens}
        class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
      >
    </label>

    <label class="space-y-1 text-sm">
      <span class="font-medium">{i18n.t.settings.topPLabel}</span>
      <input
        type="number"
        step="0.05"
        min="0"
        max="1"
        bind:value={draft.topP}
        class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
      >
    </label>

    <label class="space-y-1 text-sm">
      <span class="font-medium">{i18n.t.settings.imageStepsLabel}</span>
      <input
        type="number"
        min="1"
        max="100"
        bind:value={draft.imageSteps}
        class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
      >
    </label>

    <label class="space-y-1 text-sm">
      <span class="font-medium">{i18n.t.settings.imageSizeLabel}</span>
      <input
        type="text"
        bind:value={draft.imageSize}
        class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
      >
    </label>
  </div>

  <label class="block space-y-1 text-sm">
    <span class="font-medium">{i18n.t.settings.extraFlagsLabel}</span>
    <input
      type="text"
      bind:value={draft.extraServeFlags}
      placeholder={i18n.t.settings.extraFlagsPlaceholder}
      class="block w-full rounded-md border bg-background px-3 py-2 font-mono text-xs"
    >
  </label>

  <div class="flex items-center justify-between pt-2">
    {#if savedNotice}
      <span role="status" class="text-xs text-emerald-700 dark:text-emerald-300">
        {i18n.t.settings.settingsSaved}
      </span>
    {:else}
      <span></span>
    {/if}
    <button
      type="submit"
      class="inline-flex items-center gap-1.5 rounded-md bg-primary px-4 py-2 text-sm font-medium text-primary-foreground hover:opacity-90"
    >
      <Save class="size-4" />
      {i18n.t.settings.saveSettings}
    </button>
  </div>
</form>

<AppInformation />

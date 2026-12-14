<script lang="ts">
  import {
    Cpu,
    Globe,
    LogOut,
    Monitor,
    Moon,
    RefreshCw,
    Save,
    Sliders,
    Sun,
    Terminal,
  } from "@lucide/svelte";
  import { onMount, tick } from "svelte";
  import AccountAvatar from "#lib/components/account-avatar.svelte";
  import AppInformation from "#lib/components/app-information.svelte";
  import EngineStatus from "#lib/components/engine-status.svelte";
  import SettingsOutputFolder from "#lib/components/settings-output-folder.svelte";
  import SettingsQuantCache from "#lib/components/settings-quant-cache.svelte";
  import SettingsStorage from "#lib/components/settings-storage.svelte";
  import { i18n, LOCALE_LABELS, SUPPORTED_LOCALES } from "#lib/i18n/index.svelte.js";
  import {
    type DetectedGpu,
    type EngineAvailability,
    getEngineAvailability,
  } from "#lib/services/engine-discovery.js";
  import {
    formatBytes,
    type GpuSelectionMode,
    getEngineServeFlags,
    type StudioSettings,
    type StudioTheme,
  } from "#lib/services/studio.js";
  import { studio } from "#lib/states/studio.svelte.js";

  let draft = $state<StudioSettings>({ ...studio.settings });
  let savedNotice = $state(false);
  let engineAvailability = $state.raw<EngineAvailability | null>(null);
  let supportedServeFlags = $state.raw<Set<string>>(new Set());
  let supportedWeightQuantModes = $state.raw<string[]>([]);
  let serveFlagsError = $state<string | null>(null);
  let serveFlagsSeq = 0;

  function isFlagSupported(flag: string): boolean {
    return supportedServeFlags.has(flag);
  }

  const effectiveWeightQuantModes = $derived.by<string[]>(() => {
    if (!isFlagSupported("--quantize-weights")) {
      return [];
    }
    const base = supportedWeightQuantModes;
    if (draft.backend !== "triton" && draft.backend !== "triton_sequential") {
      return base.filter((m) => m !== "int4" && m !== "int4_hadamard");
    }
    return base;
  });

  async function refreshServeFlags(): Promise<void> {
    const seq = ++serveFlagsSeq;
    try {
      const outcome = await getEngineServeFlags();
      if (seq !== serveFlagsSeq) return;
      supportedServeFlags = new Set(outcome.flags);
      supportedWeightQuantModes = outcome.weightQuantModes ?? [];
      serveFlagsError = outcome.error ?? null;
    } catch (err) {
      if (seq !== serveFlagsSeq) return;
      supportedServeFlags = new Set();
      supportedWeightQuantModes = [];
      serveFlagsError = err instanceof Error ? err.message : String(err);
    }
  }

  const signedInUser = $derived(
    studio.authStatus.state === "signed_in" ? studio.authStatus.user : null,
  );

  const currentEngineVersion = $derived(
    engineAvailability &&
      (engineAvailability.state === "compatible" || engineAvailability.state === "incompatible")
      ? engineAvailability.engine_version
      : null,
  );

  const hardwareProfiles = $derived<string[]>(
    engineAvailability?.state === "compatible" ? (engineAvailability.hardware_profiles ?? []) : [],
  );

  const detectedGpus = $derived<DetectedGpu[]>(
    engineAvailability?.state === "compatible" ? (engineAvailability.gpus ?? []) : [],
  );

  const isKnownProfile = $derived(
    draft.hardwareProfile === "" || hardwareProfiles.includes(draft.hardwareProfile),
  );

  async function refreshEngine(): Promise<void> {
    const availability = await getEngineAvailability();
    engineAvailability = availability;
    const detectedVersion =
      availability.state === "compatible" || availability.state === "incompatible"
        ? availability.engine_version
        : null;
    if (studio.releaseCheck && studio.releaseCheck.currentVersion !== detectedVersion) {
      studio.releaseCheck = null;
      if (availability.state !== "unsupported") {
        await studio.checkUpdates(detectedVersion);
      }
    }
    await refreshServeFlags();
  }

  async function installOrUpgradeEngine(): Promise<void> {
    const unsaved = draft;
    await studio.runEngineUpgrade();
    if (studio.upgradeOutcome?.success) {
      // Keep the user's unsaved edits; take only the engine path the
      // install stored.
      await tick();
      draft = { ...unsaved, engineExecutablePath: studio.settings.engineExecutablePath };
      await refreshEngine();
      if (!studio.releaseCheck || studio.releaseCheck.currentVersion !== currentEngineVersion) {
        await studio.checkUpdates(currentEngineVersion);
      }
    }
  }

  onMount(() => {
    void refreshEngine();
  });

  $effect(() => {
    draft = {
      ...studio.settings,
      selectedGpuIndices: [...studio.settings.selectedGpuIndices],
    };
  });

  function parseOptionalInt(raw: string): number | null {
    const trimmed = raw.trim();
    if (!trimmed) return null;
    const parsed = Number.parseInt(trimmed, 10);
    return Number.isFinite(parsed) ? parsed : null;
  }

  function parseOptionalFloat(raw: string): number | null {
    const trimmed = raw.trim();
    if (!trimmed) return null;
    const parsed = Number.parseFloat(trimmed);
    return Number.isFinite(parsed) ? parsed : null;
  }

  /** A chosen or reset output folder is stored at once, with the rest of the draft. */
  async function handleOutputFolderChange(outputFolder: string): Promise<void> {
    draft = { ...draft, outputFolder };
    await studio.updateSettings(draft);
  }

  async function handleLocaleChange(event: Event): Promise<void> {
    const locale = (event.currentTarget as HTMLSelectElement).value;
    draft = { ...draft, locale };
    await studio.updateSettings(draft);
  }

  async function handleThemeChange(theme: StudioTheme): Promise<void> {
    draft = { ...draft, theme };
    await studio.updateSettings(draft);
  }

  function handleGpuModeChange(mode: GpuSelectionMode): void {
    let nextIndices = draft.selectedGpuIndices;
    if (mode === "selected" && nextIndices.length === 0) {
      nextIndices = detectedGpus.length > 0 ? [detectedGpus[0].index] : [0];
    }
    draft = { ...draft, gpuSelectionMode: mode, selectedGpuIndices: nextIndices };
  }

  function toggleGpuIndex(index: number): void {
    const exists = draft.selectedGpuIndices.includes(index);
    const next = exists
      ? draft.selectedGpuIndices.filter((i) => i !== index)
      : [...draft.selectedGpuIndices, index].sort((a, b) => a - b);
    draft = { ...draft, selectedGpuIndices: next };
  }

  function handleManualGpuIndices(raw: string): void {
    const parsed = raw
      .split(",")
      .map((s) => Number.parseInt(s.trim(), 10))
      .filter((n) => Number.isInteger(n) && n >= 0);
    draft = { ...draft, selectedGpuIndices: [...new Set(parsed)].sort((a, b) => a - b) };
  }

  async function handleSave(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    await studio.updateSettings(draft);
    savedNotice = true;
    await Promise.all([refreshEngine(), studio.refreshCatalog()]);
  }
</script>

<h1 class="text-3xl font-semibold tracking-tight">{i18n.t.settings.title}</h1>

{#if signedInUser}
  <section
    data-testid="settings-account-card"
    class="max-w-3xl space-y-3 rounded-xl border bg-background p-5"
  >
    <h2 class="text-lg font-semibold">{i18n.t.auth.accountSection}</h2>
    <div class="flex flex-wrap items-center justify-between gap-4">
      <div class="flex min-w-0 items-center gap-3.5">
        <AccountAvatar user={signedInUser} size="lg" />
        <div class="min-w-0 space-y-0.5">
          <p class="truncate text-sm font-semibold">
            {signedInUser.name || signedInUser.username || i18n.t.auth.signedInAs}
          </p>
          {#if signedInUser.username}
            <p class="truncate text-xs text-muted-foreground">@{signedInUser.username}</p>
          {/if}
          {#if signedInUser.email}
            <p class="truncate text-xs text-muted-foreground">{signedInUser.email}</p>
          {/if}
        </div>
      </div>
      <button
        type="button"
        onclick={() => void studio.signOut()}
        class="inline-flex items-center gap-1.5 rounded-lg border px-3 py-1.5 text-xs font-medium transition hover:bg-accent"
      >
        <LogOut class="size-3.5" />
        {i18n.t.auth.signOut}
      </button>
    </div>
    {#if studio.authError}
      <p
        role="alert"
        data-testid="settings-auth-error"
        class="rounded-lg border border-destructive/40 bg-destructive/10 p-2.5 text-xs text-destructive"
      >
        {studio.authError}
      </p>
    {/if}
  </section>
{/if}

<!-- Appearance / Theme selector (System / Light / Dark) -->
<section class="max-w-3xl space-y-3 rounded-xl border bg-background p-5">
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
<section class="max-w-3xl space-y-3 rounded-xl border bg-background p-5">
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

<!-- Output folder: where generated images and speech are saved -->
<SettingsOutputFolder folder={draft.outputFolder} onChange={handleOutputFolderChange} />

<!-- Storage: the store and the cache, each cleared on its own -->
<SettingsStorage />

<!-- Engine status & automatic release update check -->
<section class="max-w-3xl space-y-4 rounded-xl border bg-background p-5">
  <div class="flex flex-wrap items-center justify-between gap-3">
    <h2 class="text-lg font-semibold">{i18n.t.settings.engineUpdatesSection}</h2>
    {#if engineAvailability?.state !== "unsupported"}
      <button
        type="button"
        onclick={() => studio.checkUpdates(currentEngineVersion)}
        class="inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-xs font-medium hover:bg-accent"
      >
        <RefreshCw class="size-3.5" />
        {i18n.t.settings.checkUpdates}
      </button>
    {/if}
  </div>

  {#if engineAvailability}
    <EngineStatus availability={engineAvailability} refresh={() => void refreshEngine()} />
  {/if}

  {#if engineAvailability?.state === "absent"}
    <button
      type="button"
      disabled={studio.upgrading}
      onclick={() => void installOrUpgradeEngine()}
      class="rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50"
    >
      {i18n.t.settings.installEngine}
    </button>
  {/if}

  {#if studio.releaseCheck && engineAvailability?.state !== "unsupported"}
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
            onclick={() => void installOrUpgradeEngine()}
            class="rounded-md bg-primary px-3 py-1.5 font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50"
          >
            {i18n.t.settings.upgradeNow}
          </button>
        </div>
      {:else}
        {@const installedVersion =
          engineAvailability?.state === "absent"
            ? null
            : (currentEngineVersion ?? studio.releaseCheck.currentVersion ?? null)}
        {@const latestVersion = studio.releaseCheck.latestVersion ?? null}
        {@const releaseMatchesInstalled = installedVersion === studio.releaseCheck.currentVersion}
        {@const isAhead = releaseMatchesInstalled && studio.releaseCheck.installedAhead === true}
        <p class="text-emerald-700 dark:text-emerald-300">
          {#if isAhead && installedVersion !== null && latestVersion !== null}
            {i18n.t.settings.upToDateAhead
              .replace("{installed}", installedVersion)
              .replace("{latest}", latestVersion)}
          {:else}
            {i18n.t.settings.upToDate}
            ({installedVersion ?? latestVersion ?? "-"})
          {/if}
        </p>
      {/if}
    </div>
  {/if}

  {#if studio.upgradeOutcome}
    <div
      role={studio.upgradeOutcome.success ? "status" : "alert"}
      class="space-y-1.5 rounded-md border p-2.5 text-xs {studio.upgradeOutcome.success
        ? 'border-emerald-500/40 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
        : 'border-destructive/50 bg-destructive/10 text-destructive'}"
    >
      <p>{studio.upgradeOutcome.message}</p>
      {#if !studio.upgradeOutcome.success && studio.upgradeOutcome.diagnostics}
        <pre
          class="max-w-full overflow-x-auto whitespace-pre-wrap text-xs"
        >{studio.upgradeOutcome.diagnostics}</pre>
      {/if}
      {#if !studio.upgradeOutcome.success && studio.upgradeOutcome.fullLog && studio.upgradeOutcome.fullLog !== studio.upgradeOutcome.diagnostics}
        <details class="pt-0.5 text-xs">
          <summary class="cursor-pointer select-none font-medium underline underline-offset-2">
            {i18n.t.settings.engineShowFullLog}
          </summary>
          <pre
            class="mt-1.5 max-h-64 max-w-full overflow-auto whitespace-pre-wrap rounded border border-destructive/30 bg-background/60 p-2 text-xs text-foreground"
          >{studio.upgradeOutcome.fullLog}</pre>
        </details>
      {/if}
    </div>
  {/if}
</section>

<!-- Complete Engine Configuration & Flags -->
<form onsubmit={handleSave} class="max-w-3xl space-y-6 rounded-xl border bg-background p-5">
  <div class="flex items-center gap-2">
    <Sliders class="size-4 text-primary" />
    <h2 class="text-lg font-semibold">{i18n.t.settings.engineFlagsSection}</h2>
  </div>

  <!-- 1. Hardware & Prism Placement -->
  <div class="space-y-4 rounded-lg border bg-muted/20 p-4">
    <div class="flex items-center gap-2">
      <Cpu class="size-4 text-primary" />
      <h3 class="text-sm font-semibold">{i18n.t.settings.hardwareSection}</h3>
    </div>
    <p class="text-xs text-muted-foreground">{i18n.t.settings.hardwareHelp}</p>

    <div class="grid gap-4 md:grid-cols-2">
      <label class="space-y-1 text-sm">
        <span class="font-medium">{i18n.t.settings.hardwareProfileLabel}</span>
        <select
          value={isKnownProfile ? draft.hardwareProfile : "__custom__"}
          onchange={(e) => {
            const val = (e.currentTarget as HTMLSelectElement).value;
            if (val !== "__custom__") {
              draft = { ...draft, hardwareProfile: val };
            }
          }}
          class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
        >
          <option value="">{i18n.t.settings.hardwareProfileAuto}</option>
          {#each hardwareProfiles as profile (profile)}
            <option value={profile}>{profile}</option>
          {/each}
          {#if !isKnownProfile}
            <option value="__custom__">{draft.hardwareProfile}</option>
          {/if}
        </select>
      </label>

      <label class="space-y-1 text-sm">
        <span class="font-medium">{i18n.t.settings.hardwareProfileLabel}</span>
        <input
          type="text"
          bind:value={draft.hardwareProfile}
          placeholder={i18n.t.settings.hardwareProfileCustomPlaceholder}
          class="block w-full rounded-md border bg-background px-3 py-2 font-mono text-xs"
        >
      </label>
    </div>

    <fieldset class="space-y-2 text-sm">
      <legend class="font-medium">{i18n.t.settings.gpuModeLabel}</legend>
      <div class="flex flex-wrap gap-2 pt-1">
        <button
          type="button"
          aria-pressed={draft.gpuSelectionMode === "all"}
          onclick={() => handleGpuModeChange("all")}
          class="rounded-lg border px-3 py-1.5 text-xs font-medium transition {draft.gpuSelectionMode === 'all'
            ? 'border-primary bg-primary text-primary-foreground'
            : 'hover:bg-accent'}"
        >
          {i18n.t.settings.gpuModeAll}
        </button>
        <button
          type="button"
          aria-pressed={draft.gpuSelectionMode === "selected"}
          onclick={() => handleGpuModeChange("selected")}
          class="rounded-lg border px-3 py-1.5 text-xs font-medium transition {draft.gpuSelectionMode === 'selected'
            ? 'border-primary bg-primary text-primary-foreground'
            : 'hover:bg-accent'}"
        >
          {i18n.t.settings.gpuModeSelected}
        </button>
        <button
          type="button"
          aria-pressed={draft.gpuSelectionMode === "cpu_only"}
          onclick={() => handleGpuModeChange("cpu_only")}
          class="rounded-lg border px-3 py-1.5 text-xs font-medium transition {draft.gpuSelectionMode === 'cpu_only'
            ? 'border-primary bg-primary text-primary-foreground'
            : 'hover:bg-accent'}"
        >
          {i18n.t.settings.gpuModeCpuOnly}
        </button>
      </div>
    </fieldset>

    {#if draft.gpuSelectionMode === "selected"}
      <div class="space-y-2">
        <p class="text-xs text-muted-foreground">{i18n.t.settings.gpuSelectHelp}</p>
        {#if detectedGpus.length > 0}
          <div class="grid gap-2 md:grid-cols-2">
            {#each detectedGpus as gpu (gpu.index)}
              <label
                class="flex cursor-pointer items-center gap-2.5 rounded-lg border bg-background px-3 py-2 text-xs hover:bg-accent/50"
              >
                <input
                  type="checkbox"
                  checked={draft.selectedGpuIndices.includes(gpu.index)}
                  onchange={() => toggleGpuIndex(gpu.index)}
                  class="size-4 accent-primary"
                >
                <span class="min-w-0 flex-1">
                  <span class="block font-medium">GPU {gpu.index} - {gpu.name}</span>
                  <span class="block text-muted-foreground">
                    {formatBytes(gpu.memory_bytes)}
                    · {gpu.brand || "-"} · {gpu.architecture || "-"}
                  </span>
                </span>
              </label>
            {/each}
          </div>
        {:else}
          <p class="text-xs text-muted-foreground">{i18n.t.settings.noGpusDetected}</p>
          <input
            type="text"
            value={draft.selectedGpuIndices.join(",")}
            oninput={(e) => handleManualGpuIndices((e.currentTarget as HTMLInputElement).value)}
            placeholder="0"
            class="block w-full max-w-xs rounded-md border bg-background px-3 py-1.5 font-mono text-xs"
          >
        {/if}
      </div>
    {/if}
  </div>

  <!-- 2. Execution Engine & Serving Daemon -->
  <div class="space-y-4 rounded-lg border bg-muted/20 p-4">
    <h3 class="text-sm font-semibold">{i18n.t.settings.servingSection}</h3>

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
          <option value="auto">{i18n.t.settings.backendAuto}</option>
          <option value="triton">{i18n.t.settings.backendTriton}</option>
          <option value="triton_sequential">{i18n.t.settings.backendTritonSeq}</option>
          <option value="compiled">{i18n.t.settings.backendCompiled}</option>
          <option value="sequential">{i18n.t.settings.backendSequential}</option>
        </select>
      </label>

      <label class="space-y-1 text-sm">
        <span class="font-medium">{i18n.t.settings.hostLabel}</span>
        <input
          type="text"
          bind:value={draft.serveHost}
          placeholder="127.0.0.1"
          class="block w-full rounded-md border bg-background px-3 py-2 font-mono text-xs"
        >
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
        <span class="font-medium">{i18n.t.settings.maxContextLabel}</span>
        <input
          type="number"
          min="128"
          step="128"
          value={draft.maxContext ?? ""}
          oninput={(e) => {
            draft = {
              ...draft,
              maxContext: parseOptionalInt((e.currentTarget as HTMLInputElement).value),
            };
          }}
          placeholder={i18n.t.settings.maxContextPlaceholder}
          class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
        >
      </label>

      <label class="space-y-1 text-sm">
        <span class="font-medium">{i18n.t.settings.keepAliveLabel}</span>
        <input
          type="number"
          step="1"
          min="-1"
          value={draft.keepAlive ?? ""}
          oninput={(e) => {
            draft = {
              ...draft,
              keepAlive: parseOptionalFloat((e.currentTarget as HTMLInputElement).value),
            };
          }}
          placeholder={i18n.t.settings.keepAlivePlaceholder}
          class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
        >
      </label>

      <label class="space-y-1 text-sm">
        <span class="font-medium">{i18n.t.settings.timeoutLabel}</span>
        <input
          type="number"
          min="10"
          step="10"
          value={draft.serveTimeout ?? ""}
          oninput={(e) => {
            draft = {
              ...draft,
              serveTimeout: parseOptionalInt((e.currentTarget as HTMLInputElement).value),
            };
          }}
          placeholder={i18n.t.settings.timeoutPlaceholder}
          class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
        >
      </label>
    </div>

    <label class="block space-y-1 text-sm">
      <span class="font-medium">{i18n.t.settings.apiKeyFileLabel}</span>
      <input
        type="text"
        bind:value={draft.apiKeyFile}
        placeholder={i18n.t.settings.apiKeyFilePlaceholder}
        class="block w-full rounded-md border bg-background px-3 py-2 font-mono text-xs"
      >
    </label>

    <div class="space-y-2 pt-1">
      <label class="flex cursor-pointer items-center gap-2.5 text-xs">
        <input type="checkbox" bind:checked={draft.certifiedOnly} class="size-4 accent-primary">
        <span>{i18n.t.settings.certifiedOnlyLabel}</span>
      </label>
      <label class="flex cursor-pointer items-center gap-2.5 text-xs">
        <input type="checkbox" bind:checked={draft.acceptSlowDefault} class="size-4 accent-primary">
        <span>{i18n.t.settings.acceptSlowDefaultLabel}</span>
      </label>
    </div>

    <div class="space-y-3 border-t pt-4">
      <h4 class="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
        {i18n.t.settings.quantizationSection}
      </h4>

      {#if serveFlagsError}
        <div
          role="alert"
          data-testid="serve-flags-error"
          class="flex items-center justify-between gap-2 rounded-md border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-950 dark:text-amber-100"
        >
          <span>{i18n.t.settings.flagProbeErrorPrefix} {serveFlagsError}</span>
          <button
            type="button"
            onclick={() => refreshServeFlags()}
            class="rounded border px-2 py-0.5 text-[11px] hover:bg-background/60"
          >
            {i18n.t.settings.flagProbeRetry}
          </button>
        </div>
      {/if}

      <div class="grid gap-4 md:grid-cols-2">
        <SettingsQuantCache
          weightQuant={draft.weightQuant}
          dropOriginalWeights={draft.dropOriginalWeights}
          quantSupported={isFlagSupported("--quantize-weights")}
          dropFlagSupported={isFlagSupported("--drop-original-weights")}
          supportedModes={effectiveWeightQuantModes}
          onSelectWeightQuant={(mode) => {
            draft = { ...draft, weightQuant: mode };
          }}
          onToggleDropOriginalWeights={(value) => {
            draft = { ...draft, dropOriginalWeights: value };
          }}
        />

        <label class="space-y-1 text-sm">
          <span class="font-medium">{i18n.t.settings.kvQuantLabel}</span>
          <select
            bind:value={draft.kvQuant}
            disabled={!isFlagSupported("--kv-quant")}
            data-testid="setting-kv-quant"
            class="block w-full rounded-md border bg-background px-3 py-2 text-sm disabled:opacity-50"
          >
            <option value="none">{i18n.t.settings.kvQuantNone}</option>
            <option value="int8">{i18n.t.settings.kvQuantInt8}</option>
            <option value="fp8">{i18n.t.settings.kvQuantFp8}</option>
            <option value="int4_asymmetric">{i18n.t.settings.kvQuantInt4Asymmetric}</option>
          </select>
          {#if !isFlagSupported("--kv-quant")}
            <span class="block text-[11px] text-muted-foreground">
              {i18n.t.settings.flagUnsupportedByEngine}
            </span>
          {/if}
        </label>

        <label class="space-y-1 text-sm">
          <span class="font-medium">{i18n.t.settings.speculativeLabel}</span>
          <select
            bind:value={draft.speculative}
            disabled={!isFlagSupported("--speculative")}
            data-testid="setting-speculative"
            class="block w-full rounded-md border bg-background px-3 py-2 text-sm disabled:opacity-50"
          >
            <option value="none">{i18n.t.settings.speculativeNone}</option>
            <option value="ngram">{i18n.t.settings.speculativeNgram}</option>
          </select>
          {#if !isFlagSupported("--speculative")}
            <span class="block text-[11px] text-muted-foreground">
              {i18n.t.settings.flagUnsupportedByEngine}
            </span>
          {/if}
        </label>

        <label class="space-y-1 text-sm">
          <span class="font-medium">{i18n.t.settings.ssdStreamBudgetLabel}</span>
          <input
            type="number"
            min="0"
            step="64"
            disabled={!isFlagSupported("--ssd-stream-budget-mb")}
            value={draft.ssdStreamBudgetMb ?? ""}
            oninput={(e) => {
              draft = {
                ...draft,
                ssdStreamBudgetMb: parseOptionalInt((e.currentTarget as HTMLInputElement).value),
              };
            }}
            placeholder={i18n.t.settings.ssdStreamBudgetPlaceholder}
            data-testid="setting-ssd-stream-budget"
            class="block w-full rounded-md border bg-background px-3 py-2 text-sm disabled:opacity-50"
          >
          {#if !isFlagSupported("--ssd-stream-budget-mb")}
            <span class="block text-[11px] text-muted-foreground">
              {i18n.t.settings.flagUnsupportedByEngine}
            </span>
          {/if}
        </label>

        <label class="space-y-1 text-sm">
          <span class="font-medium">{i18n.t.settings.chunkedPrefillLabel}</span>
          <input
            type="number"
            min="0"
            step="64"
            disabled={!isFlagSupported("--chunked-prefill-tokens")}
            value={draft.chunkedPrefillTokens ?? ""}
            oninput={(e) => {
              draft = {
                ...draft,
                chunkedPrefillTokens: parseOptionalInt((e.currentTarget as HTMLInputElement).value),
              };
            }}
            placeholder={i18n.t.settings.chunkedPrefillPlaceholder}
            data-testid="setting-chunked-prefill"
            class="block w-full rounded-md border bg-background px-3 py-2 text-sm disabled:opacity-50"
          >
          {#if !isFlagSupported("--chunked-prefill-tokens")}
            <span class="block text-[11px] text-muted-foreground">
              {i18n.t.settings.flagUnsupportedByEngine}
            </span>
          {/if}
        </label>
      </div>
    </div>
  </div>

  <!-- 3. Text Generation & Sampling Defaults -->
  <div class="space-y-4 rounded-lg border bg-muted/20 p-4">
    <h3 class="text-sm font-semibold">{i18n.t.settings.generationSection}</h3>

    <div class="grid gap-4 md:grid-cols-3">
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
          min="1"
          step="1"
          value={draft.maxTokens ?? ""}
          oninput={(e) => {
            draft = {
              ...draft,
              maxTokens: parseOptionalInt((e.currentTarget as HTMLInputElement).value),
            };
          }}
          placeholder={i18n.t.settings.maxTokensPlaceholder}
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
        <span class="font-medium">{i18n.t.settings.topKLabel}</span>
        <input
          type="number"
          min="0"
          step="1"
          value={draft.topK ?? ""}
          oninput={(e) => {
            draft = {
              ...draft,
              topK: parseOptionalInt((e.currentTarget as HTMLInputElement).value),
            };
          }}
          placeholder={i18n.t.settings.topKPlaceholder}
          class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
        >
      </label>

      <label class="space-y-1 text-sm">
        <span class="font-medium">{i18n.t.settings.repetitionPenaltyLabel}</span>
        <input
          type="number"
          step="0.05"
          min="0.5"
          max="3"
          value={draft.repetitionPenalty ?? ""}
          oninput={(e) => {
            draft = {
              ...draft,
              repetitionPenalty: parseOptionalFloat((e.currentTarget as HTMLInputElement).value),
            };
          }}
          placeholder={i18n.t.settings.repetitionPenaltyPlaceholder}
          class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
        >
      </label>

      <label class="space-y-1 text-sm">
        <span class="font-medium">{i18n.t.settings.seedLabel}</span>
        <input
          type="number"
          step="1"
          value={draft.seed ?? ""}
          oninput={(e) => {
            draft = {
              ...draft,
              seed: parseOptionalInt((e.currentTarget as HTMLInputElement).value),
            };
          }}
          placeholder={i18n.t.settings.seedPlaceholder}
          class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
        >
      </label>
    </div>
  </div>

  <!-- 4. Image & Media Generation Defaults -->
  <div class="space-y-4 rounded-lg border bg-muted/20 p-4">
    <h3 class="text-sm font-semibold">{i18n.t.settings.mediaSection}</h3>

    <div class="grid gap-4 md:grid-cols-3">
      <label class="space-y-1 text-sm">
        <span class="font-medium">{i18n.t.settings.imageSizeLabel}</span>
        <input
          type="text"
          bind:value={draft.imageSize}
          placeholder="1024x1024"
          class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
        >
      </label>

      <label class="space-y-1 text-sm">
        <span class="font-medium">{i18n.t.settings.imageStepsLabel}</span>
        <input
          type="number"
          min="1"
          max="150"
          bind:value={draft.imageSteps}
          class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
        >
      </label>

      <label class="space-y-1 text-sm">
        <span class="font-medium">{i18n.t.settings.guidanceScaleLabel}</span>
        <input
          type="number"
          step="0.5"
          min="0"
          max="30"
          value={draft.imageGuidanceScale ?? ""}
          oninput={(e) => {
            draft = {
              ...draft,
              imageGuidanceScale: parseOptionalFloat((e.currentTarget as HTMLInputElement).value),
            };
          }}
          placeholder={i18n.t.settings.guidanceScalePlaceholder}
          class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
        >
      </label>
    </div>
  </div>

  <!-- 5. Diagnostics & Advanced -->
  <div class="space-y-4 rounded-lg border bg-muted/20 p-4">
    <div class="flex items-center gap-2">
      <Terminal class="size-4 text-primary" />
      <h3 class="text-sm font-semibold">{i18n.t.settings.diagnosticsSection}</h3>
    </div>

    <div class="grid gap-4 md:grid-cols-2">
      <label class="space-y-1 text-sm">
        <span class="font-medium">{i18n.t.settings.verbosityLabel}</span>
        <select
          bind:value={draft.verbosity}
          class="block w-full rounded-md border bg-background px-3 py-2 text-sm"
        >
          <option value="normal">{i18n.t.settings.verbosityNormal}</option>
          <option value="verbose">{i18n.t.settings.verbosityVerbose}</option>
          <option value="debug">{i18n.t.settings.verbosityDebug}</option>
        </select>
      </label>

      <label class="space-y-1 text-sm">
        <span class="font-medium">{i18n.t.settings.extraFlagsLabel}</span>
        <input
          type="text"
          bind:value={draft.extraServeFlags}
          placeholder={i18n.t.settings.extraFlagsPlaceholder}
          class="block w-full rounded-md border bg-background px-3 py-2 font-mono text-xs"
        >
      </label>
    </div>

    <label class="flex cursor-pointer items-center gap-2.5 text-xs">
      <input type="checkbox" bind:checked={draft.disableUpdateCheck} class="size-4 accent-primary">
      <span>{i18n.t.settings.disableUpdateCheckLabel}</span>
    </label>
  </div>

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

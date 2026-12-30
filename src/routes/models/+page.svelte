<script lang="ts">
  import { CloudDownload, RefreshCw } from "@lucide/svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import { collectSpecialties, filterCatalogFamilies } from "#lib/services/catalog-filter.js";
  import type { CatalogModel } from "#lib/services/studio.js";
  import { formatBytes } from "#lib/services/studio.js";
  import { isWorkspaceSupportedCategory, studio } from "#lib/states/studio.svelte.js";
  import { goto } from "$app/navigation";
  import { resolve } from "$app/paths";

  let query = $state("");
  let selectedFamily = $state<string>("ALL");
  let selectedSpecialty = $state<string | null>(null);

  const availableSpecialties = $derived(collectSpecialties(studio.catalog.families));
  const effectiveSpecialty = $derived(
    selectedSpecialty !== null && availableSpecialties.includes(selectedSpecialty)
      ? selectedSpecialty
      : null,
  );

  const filteredFamilies = $derived(
    filterCatalogFamilies(studio.catalog.families, {
      query,
      selectedFamily,
      selectedSpecialty: effectiveSpecialty,
      specialtyLabel: (slug) => i18n.specialtyLabel(slug),
    }),
  );

  function runCommandFor(model: CatalogModel): string {
    const fam = (model.family || model.category || "").toLowerCase();
    if (fam.includes("upscal")) {
      return `neurobrix upscale --model ${model.slug} --input-image image.png --output out.png`;
    }
    if (fam.includes("video")) {
      return `neurobrix run --model ${model.slug} --prompt "A calm river flowing through a forest" --output out.mp4`;
    }
    if (fam.includes("image")) {
      return `neurobrix run --model ${model.slug} --prompt "A serene mountain landscape at sunrise" --output out.png`;
    }
    if (fam.includes("stt") || fam.includes("speech_to_text") || fam.includes("speech-to-text")) {
      return `neurobrix run --model ${model.slug} --audio audio.wav`;
    }
    if (fam.includes("tts") || fam.includes("text_to_speech") || fam.includes("text-to-speech")) {
      return `neurobrix run --model ${model.slug} --prompt "Hello from NeuroBrix." --output speech.wav`;
    }
    if (fam.includes("audio")) {
      return `neurobrix run --model ${model.slug} --audio audio.wav --prompt "Describe this audio."`;
    }
    if (fam.includes("vlm") || fam.includes("vision")) {
      return `neurobrix run --model ${model.slug} --input-image image.png --prompt "Describe this image."`;
    }
    return `neurobrix run --model ${model.slug} --prompt "Hello!"`;
  }

  async function loadAndOpen(slug: string): Promise<void> {
    const model = studio.catalog.families.flatMap((f) => f.models).find((m) => m.slug === slug);
    if (!model || !isWorkspaceSupportedCategory(model.category)) return;
    studio.selectModel(model);
    if (model.installed) {
      await goto(resolve("/workspace"));
    }
  }
</script>

<section class="space-y-6">
  <div class="flex flex-wrap items-center justify-between gap-4">
    <div>
      <h1 class="text-3xl font-semibold tracking-tight">{i18n.t.models.title}</h1>
      <p class="mt-1 text-sm text-muted-foreground">{i18n.t.models.subtitle}</p>
    </div>
    <button
      type="button"
      onclick={() => studio.refreshCatalog()}
      disabled={studio.catalogLoading}
      class="inline-flex items-center gap-2 rounded-lg border px-3.5 py-2 text-sm font-medium hover:bg-accent disabled:opacity-50"
    >
      <RefreshCw class="size-4 {studio.catalogLoading ? 'animate-spin' : ''}" />
      {i18n.t.models.refresh}
    </button>
  </div>

  <div class="flex flex-wrap items-center gap-3 text-xs">
    <span class="rounded-full bg-muted px-3 py-1 font-medium text-muted-foreground">
      {i18n.t.models.totalCount}: {studio.catalog.totalModels}
    </span>
  </div>

  {#if studio.catalog.warning}
    <p
      class="rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-xs text-amber-800 dark:text-amber-200"
    >
      {#if studio.catalog.hubReachable}
        {studio.catalog.warning}
      {:else}
        {i18n.t.models.hubOffline}
        ({studio.catalog.warning})
      {/if}
    </p>
  {/if}

  {#if studio.serveStatus.state === "failed" || studio.inferenceError}
    <div
      role="alert"
      data-testid="models-lifecycle-error"
      class="space-y-2 rounded-lg border border-destructive/40 bg-destructive/10 p-3 text-xs text-destructive"
    >
      <p class="font-semibold">
        {studio.serveStatus.state === "failed"
          ? studio.serveStatus.reason
          : studio.inferenceError}
      </p>
      {#if studio.serveStatus.state === "failed" && studio.serveStatus.diagnostics}
        <pre class="whitespace-pre-wrap font-mono text-[11px] opacity-90">{studio.serveStatus
            .diagnostics}</pre>
      {/if}
      {#if studio.serveStatus.state === "failed" && studio.inferenceError && studio.inferenceError !== studio.serveStatus.reason}
        <p class="opacity-90">{studio.inferenceError}</p>
      {/if}
      <div class="flex flex-wrap gap-2">
        <a
          href={resolve("/settings")}
          class="inline-flex items-center rounded-md border border-destructive/40 px-2.5 py-1 font-medium hover:bg-destructive/10"
        >
          {i18n.t.nav.settings}
        </a>
        <button
          type="button"
          onclick={() => {
            studio.inferenceError = null;
          }}
          class="inline-flex items-center rounded-md border border-destructive/40 px-2.5 py-1 font-medium hover:bg-destructive/10"
        >
          {i18n.t.hubModal.close}
        </button>
      </div>
    </div>
  {/if}

  <div class="flex flex-wrap items-center gap-3">
    <input
      type="search"
      bind:value={query}
      placeholder={i18n.t.models.searchPlaceholder}
      class="w-full max-w-md rounded-lg border bg-background px-3 py-2 text-sm"
    >
    <div class="flex flex-wrap gap-1.5">
      <button
        type="button"
        onclick={() => {
          selectedFamily = "ALL";
        }}
        class="rounded-full border px-2.5 py-1 text-xs font-medium {selectedFamily === 'ALL'
          ? 'bg-primary text-primary-foreground'
          : 'hover:bg-accent'}"
      >
        {i18n.t.models.allFamilies}
      </button>
      {#each studio.catalog.families as family (family.id)}
        <button
          type="button"
          onclick={() => {
            selectedFamily = family.id;
          }}
          class="rounded-full border px-2.5 py-1 text-xs font-medium {selectedFamily === family.id
            ? 'bg-primary text-primary-foreground'
            : 'hover:bg-accent'}"
        >
          {i18n.familyLabel(family.id)}
        </button>
      {/each}
    </div>
  </div>

  {#if availableSpecialties.length > 0}
    <div class="flex flex-wrap items-center gap-1.5">
      <span class="text-xs font-medium text-muted-foreground">
        {i18n.t.models.specialtyFilterLabel}:
      </span>
      <button
        type="button"
        aria-pressed={effectiveSpecialty === null}
        onclick={() => {
          selectedSpecialty = null;
        }}
        class="rounded-full border px-2.5 py-1 text-xs font-medium {effectiveSpecialty === null
          ? 'bg-primary text-primary-foreground'
          : 'hover:bg-accent'}"
      >
        {i18n.t.models.allSpecialties}
      </button>
      {#each availableSpecialties as spec (spec)}
        <button
          type="button"
          aria-pressed={effectiveSpecialty === spec}
          onclick={() => {
            selectedSpecialty = spec;
          }}
          class="rounded-full border px-2.5 py-1 text-xs font-medium {effectiveSpecialty === spec
            ? 'bg-primary text-primary-foreground'
            : 'hover:bg-accent'}"
        >
          {i18n.specialtyLabel(spec)}
        </button>
      {/each}
    </div>
  {/if}

  <div class="space-y-6">
    {#if filteredFamilies.length === 0 && !studio.catalogLoading}
      <p
        role="status"
        data-testid="models-empty-state"
        class="rounded-xl border bg-muted/20 p-6 text-center text-sm text-muted-foreground"
      >
        {studio.catalog.families.length > 0
          ? i18n.t.models.noMatchingModels
          : i18n.t.models.hubOffline}
      </p>
    {/if}
    {#each filteredFamilies as group (group.id)}
      <div class="space-y-3">
        <h2 class="text-lg font-semibold">
          {i18n.familyLabel(group.id)}
          <span class="text-sm font-normal text-muted-foreground">({group.models.length})</span>
        </h2>
        <div class="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
          {#each group.models as model (model.slug)}
            <article
              class="flex flex-col justify-between rounded-xl border bg-background p-4 shadow-2xs"
            >
              <div class="space-y-1.5">
                <h3 class="truncate font-semibold">{model.name}</h3>
                <p class="font-mono text-xs text-muted-foreground">{model.slug}</p>
                {#if (model.specialties?.length ?? 0) > 0}
                  <div class="flex flex-wrap gap-1 pt-0.5">
                    {#each model.specialties ?? [] as spec (spec)}
                      <span
                        class="rounded-full bg-secondary px-2 py-0.5 text-[11px] font-medium text-secondary-foreground"
                      >
                        {i18n.specialtyLabel(spec)}
                      </span>
                    {/each}
                  </div>
                {/if}
                {#if model.description}
                  <p class="line-clamp-2 text-xs text-muted-foreground">{model.description}</p>
                {/if}
                <div class="mt-2 space-y-1 rounded-md bg-muted/50 p-2 font-mono text-[11px]">
                  <div
                    class="text-[10px] font-sans font-medium uppercase tracking-wide text-muted-foreground"
                  >
                    {i18n.t.models.runCommandsLabel}
                  </div>
                  <div class="truncate select-all">{runCommandFor(model)}</div>
                  <div class="truncate select-all">neurobrix serve --model {model.slug}</div>
                </div>
              </div>

              <div class="mt-4 flex items-center justify-between border-t pt-3 text-xs">
                <span class="text-muted-foreground">
                  {formatBytes(model.fileSizeBytes)}
                  · {model.license || "-"}
                </span>
                {#if model.installed}
                  {@const isOwnedRunning =
                    studio.serveStatus.state === "running_owned" &&
                    studio.serveStatus.model === model.slug}
                  <div class="flex items-center gap-1.5">
                    {#if isOwnedRunning}
                      <span
                        class="rounded-full bg-emerald-500/15 px-2 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300"
                      >
                        {i18n.t.workspace.running}
                      </span>
                      <button
                        type="button"
                        disabled={studio.serveStopping || studio.serveStarting}
                        onclick={() => studio.stopModel()}
                        class="rounded-md border border-destructive/40 px-2.5 py-1.5 font-medium text-destructive hover:bg-destructive/10 disabled:opacity-40"
                      >
                        {i18n.t.workspace.stopModel}
                      </button>
                    {:else if isWorkspaceSupportedCategory(model.category)}
                      <button
                        type="button"
                        disabled={studio.serveStarting || studio.serveStopping}
                        onclick={() => studio.startModel(model)}
                        class="rounded-md border px-2.5 py-1.5 font-medium hover:bg-accent disabled:opacity-40"
                      >
                        {i18n.t.workspace.start}
                      </button>
                    {/if}
                    <button
                      type="button"
                      disabled={!isWorkspaceSupportedCategory(model.category)}
                      onclick={() => loadAndOpen(model.slug)}
                      class="rounded-md bg-primary px-3 py-1.5 font-medium text-primary-foreground hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-40"
                    >
                      {i18n.t.models.useModel}
                    </button>
                  </div>
                {:else}
                  <button
                    type="button"
                    onclick={() => studio.openDownloadModal(model)}
                    class="inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 font-medium hover:bg-accent"
                  >
                    <CloudDownload class="size-3.5" />
                    {i18n.t.models.downloadAction}
                  </button>
                {/if}
              </div>
            </article>
          {/each}
        </div>
      </div>
    {/each}
  </div>
</section>

<script lang="ts">
  import { CloudDownload, HardDrive, RefreshCw } from "@lucide/svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import { formatBytes } from "#lib/services/studio.js";
  import { isWorkspaceSupportedCategory, studio } from "#lib/states/studio.svelte.js";
  import { goto } from "$app/navigation";
  import { resolve } from "$app/paths";

  let query = $state("");
  let selectedFamily = $state<string>("ALL");

  const filteredFamilies = $derived.by(() => {
    const q = query.trim().toLowerCase();
    return studio.catalog.families
      .filter((f) => selectedFamily === "ALL" || f.id === selectedFamily)
      .map((f) => ({
        ...f,
        models: f.models.filter(
          (m) =>
            !q ||
            m.name.toLowerCase().includes(q) ||
            m.slug.toLowerCase().includes(q) ||
            m.org.toLowerCase().includes(q) ||
            f.id.toLowerCase().includes(q),
        ),
      }))
      .filter((f) => f.models.length > 0);
  });

  async function loadAndOpen(slug: string): Promise<void> {
    const model = studio.catalog.families.flatMap((f) => f.models).find((m) => m.slug === slug);
    if (!model || !isWorkspaceSupportedCategory(model.category)) return;
    await studio.selectModel(model);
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
    <span
      class="rounded-full bg-emerald-500/15 px-3 py-1 font-medium text-emerald-700 dark:text-emerald-300"
    >
      {i18n.t.models.installedCount}: {studio.catalog.installedCount}
    </span>
    <span class="rounded-full bg-muted px-3 py-1 font-medium text-muted-foreground">
      {i18n.t.models.totalCount}: {studio.catalog.totalModels}
    </span>
  </div>

  {#if !studio.catalog.hubReachable && studio.catalog.warning}
    <p
      class="rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-xs text-amber-800 dark:text-amber-200"
    >
      {i18n.t.models.hubOffline}
      ({studio.catalog.warning})
    </p>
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
        ALL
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

  <div class="space-y-6">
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
                <div class="flex items-start justify-between gap-2">
                  <h3 class="truncate font-semibold">{model.name}</h3>
                  {#if model.installed}
                    <span
                      class="inline-flex shrink-0 items-center gap-1 rounded-full bg-emerald-500/15 px-2 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300"
                    >
                      <HardDrive class="size-3" />
                      {i18n.t.models.installedBadge}
                    </span>
                  {:else}
                    <span
                      class="inline-flex shrink-0 items-center gap-1 rounded-full bg-sky-500/15 px-2 py-0.5 text-[11px] font-medium text-sky-700 dark:text-sky-300"
                    >
                      <CloudDownload class="size-3" />
                      {i18n.t.models.hubBadge}
                    </span>
                  {/if}
                </div>
                <p class="font-mono text-xs text-muted-foreground">{model.slug}</p>
                {#if model.description}
                  <p class="line-clamp-2 text-xs text-muted-foreground">{model.description}</p>
                {/if}
              </div>

              <div class="mt-4 flex items-center justify-between border-t pt-3 text-xs">
                <span class="text-muted-foreground">
                  {formatBytes(model.fileSizeBytes)}
                  · {model.license || "—"}
                </span>
                {#if model.installed}
                  <button
                    type="button"
                    disabled={!isWorkspaceSupportedCategory(model.category)}
                    onclick={() => loadAndOpen(model.slug)}
                    class="rounded-md bg-primary px-3 py-1.5 font-medium text-primary-foreground hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-40"
                  >
                    {i18n.t.models.useModel}
                  </button>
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

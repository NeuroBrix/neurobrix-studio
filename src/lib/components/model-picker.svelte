<script lang="ts">
  import { Check, ChevronDown, ChevronRight, CloudDownload, HardDrive } from "@lucide/svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import { collectSpecialties, filterCatalogFamilies } from "#lib/services/catalog-filter.js";
  import type { CatalogModel, FamilyGroup } from "#lib/services/studio.js";
  import { formatBytes } from "#lib/services/studio.js";
  import { isWorkspaceSupportedCategory, studio } from "#lib/states/studio.svelte.js";

  let open = $state(false);
  let activeFamilyId = $state<string | null>(null);
  let query = $state("");
  let selectedSpecialty = $state<string | null>(null);

  const supportedFamilies = $derived<FamilyGroup[]>(
    studio.catalog.families
      .filter((f) => isWorkspaceSupportedCategory(f.id))
      .map((f) => ({
        ...f,
        models: f.models.filter((m) => isWorkspaceSupportedCategory(m.category)),
      }))
      .filter((f) => f.models.length > 0),
  );
  const availableSpecialties = $derived(collectSpecialties(supportedFamilies));
  const effectiveSpecialty = $derived(
    selectedSpecialty !== null && availableSpecialties.includes(selectedSpecialty)
      ? selectedSpecialty
      : null,
  );
  const families = $derived<FamilyGroup[]>(
    filterCatalogFamilies(supportedFamilies, {
      query,
      selectedFamily: "ALL",
      selectedSpecialty: effectiveSpecialty,
      specialtyLabel: (slug) => i18n.specialtyLabel(slug),
    }),
  );
  const activeFamily = $derived.by(() => {
    if (families.length === 0) return null;
    if (activeFamilyId) {
      const found = families.find((f) => f.id === activeFamilyId);
      if (found) return found;
    }
    return families[0];
  });

  function toggleMenu(): void {
    open = !open;
    if (open && !activeFamilyId && families.length > 0) {
      activeFamilyId = families[0].id;
    }
  }

  function closeMenu(): void {
    open = false;
  }

  function handleSelect(model: CatalogModel): void {
    closeMenu();
    studio.selectModel(model);
  }

  function handleKeydown(event: KeyboardEvent): void {
    if (event.key === "Escape" && open) {
      closeMenu();
    }
  }
</script>

<svelte:window onkeydown={handleKeydown} />

<div class="relative inline-block">
  <button
    type="button"
    aria-haspopup="menu"
    aria-expanded={open}
    onclick={toggleMenu}
    class="inline-flex items-center gap-2 rounded-lg border bg-background px-3 py-1.5 text-sm font-medium shadow-2xs transition hover:bg-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
  >
    <span class="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
      {i18n.t.workspace.modelButton}
    </span>
    <span class="max-w-[16rem] truncate font-medium text-foreground">
      {studio.selectedModel ? studio.selectedModel.name : i18n.t.workspace.selectModel}
    </span>
    {#if studio.selectedModel}
      <span class="rounded bg-muted px-1.5 py-0.5 text-[10px] font-semibold text-muted-foreground">
        {i18n.familyLabel(studio.selectedModel.category)}
      </span>
      {#each studio.selectedModel.specialties ?? [] as spec (spec)}
        <span
          class="hidden rounded bg-secondary px-1.5 py-0.5 text-[10px] font-medium text-secondary-foreground sm:inline"
        >
          {i18n.specialtyLabel(spec)}
        </span>
      {/each}
    {/if}
    <ChevronDown class="size-4 text-muted-foreground" />
  </button>

  {#if open}
    <!-- Backdrop click-away -->
    <button
      type="button"
      class="fixed inset-0 z-30 cursor-default bg-transparent"
      onclick={closeMenu}
      aria-label={i18n.t.workspace.closeModelMenu}
      tabindex="-1"
    ></button>

    <div
      role="menu"
      aria-label={i18n.t.workspace.familiesHeading}
      class="absolute start-0 z-40 mt-2 flex min-w-[34rem] max-w-[92vw] flex-col overflow-hidden rounded-xl border bg-popover text-popover-foreground shadow-xl"
    >
      <!-- Search and specialty filter header -->
      <div class="space-y-2 border-b bg-muted/20 p-2.5">
        <input
          type="search"
          bind:value={query}
          placeholder={i18n.t.models.searchPlaceholder}
          class="w-full rounded-md border bg-background px-2.5 py-1.5 text-xs focus-visible:outline-2 focus-visible:outline-ring"
        >
        {#if availableSpecialties.length > 0}
          <div class="flex flex-wrap items-center gap-1">
            <button
              type="button"
              aria-pressed={effectiveSpecialty === null}
              onclick={() => {
                selectedSpecialty = null;
              }}
              class="rounded-full border px-2 py-0.5 text-[11px] font-medium {effectiveSpecialty ===
              null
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
                class="rounded-full border px-2 py-0.5 text-[11px] font-medium {effectiveSpecialty ===
                spec
                  ? 'bg-primary text-primary-foreground'
                  : 'hover:bg-accent'}"
              >
                {i18n.specialtyLabel(spec)}
              </button>
            {/each}
          </div>
        {/if}
      </div>

      <div class="flex min-w-0">
        <!-- Left column: Model Families -->
        <div class="w-56 shrink-0 border-e bg-muted/25 p-2">
          <p
            class="px-2.5 py-1.5 text-[11px] font-semibold uppercase tracking-wider text-muted-foreground"
          >
            {i18n.t.workspace.familiesHeading}
          </p>
          {#if families.length === 0}
            <p class="px-2.5 py-3 text-xs text-muted-foreground">
              {studio.catalogLoading
                ? "…"
                : supportedFamilies.length > 0
                  ? i18n.t.models.noMatchingModels
                  : i18n.t.models.hubOffline}
            </p>
          {:else}
            <ul class="space-y-0.5">
              {#each families as family (family.id)}
                {@const isActive = activeFamily?.id === family.id}
                {@const localCount = family.models.filter((m) => m.installed).length}
                <li>
                  <button
                    type="button"
                    role="menuitem"
                    onmouseenter={() => {
                    activeFamilyId = family.id;
                  }}
                    onfocus={() => {
                    activeFamilyId = family.id;
                  }}
                    onclick={() => {
                    activeFamilyId = family.id;
                  }}
                    class="flex w-full items-center justify-between rounded-md px-2.5 py-2 text-start text-sm transition {isActive
                    ? 'bg-accent font-semibold text-accent-foreground'
                    : 'hover:bg-accent/60'}"
                  >
                    <span class="truncate">{i18n.familyLabel(family.id)}</span>
                    <span class="flex items-center gap-1.5 text-xs text-muted-foreground">
                      <span>{localCount}/{family.models.length}</span>
                      <ChevronRight class="size-3.5 rtl:rotate-180" />
                    </span>
                  </button>
                </li>
              {/each}
            </ul>
          {/if}
        </div>

        <!-- Right submenu: Models in hovered family -->
        <div class="max-h-96 min-w-0 flex-1 overflow-y-auto p-2">
          {#if activeFamily}
            <p
              class="px-2.5 py-1.5 text-[11px] font-semibold uppercase tracking-wider text-muted-foreground"
            >
              {i18n.familyLabel(activeFamily.id)}
              ({activeFamily.models.length})
            </p>
            <ul class="space-y-1">
              {#each activeFamily.models as model (model.slug)}
                {@const isSelected = studio.selectedModel?.slug === model.slug}
                <li>
                  <button
                    type="button"
                    role="menuitem"
                    onclick={() => handleSelect(model)}
                    class="flex w-full items-center justify-between gap-3 rounded-lg px-2.5 py-2 text-start transition hover:bg-accent {isSelected
                    ? 'bg-accent/80 ring-1 ring-ring'
                    : ''}"
                  >
                    <div class="min-w-0 flex-1">
                      <div class="flex items-center gap-2">
                        <span class="truncate text-sm font-medium">{model.name}</span>
                        {#if isSelected}
                          <Check class="size-3.5 shrink-0 text-primary" />
                        {/if}
                      </div>
                      <p class="truncate text-xs text-muted-foreground">
                        {model.org}
                        · {formatBytes(model.fileSizeBytes)}
                      </p>
                      {#if (model.specialties?.length ?? 0) > 0}
                        <div class="mt-1 flex flex-wrap gap-1">
                          {#each model.specialties ?? [] as spec (spec)}
                            <span
                              class="rounded-full bg-secondary px-1.5 py-0.5 text-[10px] font-medium text-secondary-foreground"
                            >
                              {i18n.specialtyLabel(spec)}
                            </span>
                          {/each}
                        </div>
                      {/if}
                    </div>

                    {#if model.installed}
                      <span
                        class="inline-flex shrink-0 items-center gap-1 rounded-full bg-emerald-500/15 px-2 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300"
                        title={i18n.t.workspace.cachedLocal}
                      >
                        <HardDrive class="size-3" />
                        {i18n.t.models.installedBadge}
                      </span>
                    {:else}
                      <span
                        class="inline-flex shrink-0 items-center gap-1 rounded-full bg-sky-500/15 px-2 py-0.5 text-[11px] font-medium text-sky-700 dark:text-sky-300"
                        title={i18n.t.workspace.availableOnHub}
                      >
                        <CloudDownload class="size-3.5" />
                        {i18n.t.models.hubBadge}
                      </span>
                    {/if}
                  </button>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      </div>
    </div>
  {/if}
</div>

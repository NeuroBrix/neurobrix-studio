<script lang="ts">
  import { onMount } from "svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import {
    formatBytes,
    type KeepArchiveSetting,
    keepArchiveGet,
    keepArchiveSet,
    type StoragePart,
    type StorageReport,
    storageClear,
    storageReport,
  } from "#lib/services/studio.js";
  import { studio } from "#lib/states/studio.svelte.js";

  const PARTS: StoragePart[] = ["store", "cache"];

  let reports = $state<Record<StoragePart, StorageReport | null>>({ store: null, cache: null });
  let errors = $state<Record<StoragePart, string | null>>({ store: null, cache: null });
  let reading = $state(false);
  let clearing = $state(false);
  let confirming = $state<StoragePart | null>(null);
  let freedNote = $state<string | null>(null);
  let keepArchive = $state<KeepArchiveSetting | null>(null);
  let keepArchiveError = $state<string | null>(null);
  let keepArchiveSaving = $state(false);

  /** `{key}` in a translated line, replaced by its value. */
  function fill(template: string, values: Record<string, string | number>): string {
    return template.replace(/\{(\w+)\}/g, (all, key: string) =>
      key in values ? String(values[key]) : all,
    );
  }

  function bytesOf(part: StoragePart): number {
    const r = reports[part];
    return (part === "store" ? r?.store?.bytes : r?.cache?.bytes) ?? 0;
  }

  function countOf(part: StoragePart): number {
    const r = reports[part];
    if (part === "store") {
      const s = r?.store;
      return s ? s.archives + s.partials + s.unverified : 0;
    }
    return r?.cache?.models ?? 0;
  }

  function sizeText(part: StoragePart): string {
    if (!reports[part]) return errors[part] ? "—" : i18n.t.storage.reading;
    const bytes = bytesOf(part);
    return bytes > 0 ? formatBytes(bytes) : i18n.t.storage.empty;
  }

  /** Why clearing is not possible now, or null. */
  const blocked = $derived(
    studio.serveStatus.state === "running_owned"
      ? i18n.t.storage.blockedServing
      : studio.downloading
        ? i18n.t.storage.blockedDownloading
        : null,
  );

  async function read(part: StoragePart): Promise<void> {
    try {
      reports[part] = await storageReport(part);
      errors[part] = null;
    } catch (err: unknown) {
      reports[part] = null;
      errors[part] = err instanceof Error ? err.message : String(err);
    }
  }

  async function readAll(): Promise<void> {
    reading = true;
    await Promise.all(PARTS.map(read));
    reading = false;
  }

  async function clear(part: StoragePart): Promise<void> {
    confirming = null;
    clearing = true;
    freedNote = null;
    try {
      const done = await storageClear(part);
      freedNote = fill(i18n.t.storage.freed, { size: formatBytes(done.freedBytes) });
    } catch (err: unknown) {
      errors[part] = err instanceof Error ? err.message : String(err);
    } finally {
      clearing = false;
      await read(part);
    }
  }

  function message(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
  }

  async function readKeepArchive(): Promise<void> {
    try {
      keepArchive = await keepArchiveGet();
      keepArchiveError = null;
    } catch (err: unknown) {
      keepArchive = null;
      keepArchiveError = message(err);
    }
  }

  async function writeKeepArchive(value: boolean): Promise<void> {
    keepArchiveSaving = true;
    try {
      keepArchive = await keepArchiveSet(value);
      keepArchiveError = null;
    } catch (err: unknown) {
      keepArchiveError = message(err);
    } finally {
      keepArchiveSaving = false;
    }
  }

  onMount(() => {
    void readAll();
    void readKeepArchive();
  });
</script>

<section class="max-w-3xl space-y-4 rounded-xl border bg-background p-5">
  <div>
    <h2 class="text-lg font-semibold">{i18n.t.storage.title}</h2>
    <p class="mt-1 text-sm text-muted-foreground">{i18n.t.storage.description}</p>
  </div>

  {#each PARTS as part (part)}
    {@const r = reports[part]}
    <div
      class="flex flex-wrap items-center justify-between gap-3 rounded-lg border bg-muted/30 p-3.5"
    >
      <div class="min-w-0">
        <p class="text-sm font-medium">
          {part === "store" ? i18n.t.storage.storeLabel : i18n.t.storage.cacheLabel}
        </p>
        <p class="text-lg font-semibold" data-testid="storage-{part}-size">{sizeText(part)}</p>
        {#if r?.store && part === "store"}
          <p class="text-xs text-muted-foreground" data-testid="storage-store-detail">
            {fill(i18n.t.storage.storeDetail, r.store)}
          </p>
        {:else if r?.cache && part === "cache"}
          <p class="text-xs text-muted-foreground" data-testid="storage-cache-detail">
            {fill(i18n.t.storage.cacheDetail, r.cache)}
          </p>
        {/if}
        {#if errors[part]}
          <p role="alert" class="mt-1 text-xs text-destructive">{errors[part]}</p>
        {/if}
      </div>
      <button
        type="button"
        class="rounded-md border px-3.5 py-2 text-sm font-medium hover:bg-muted disabled:opacity-40"
        disabled={blocked !== null || reading || clearing || !r || countOf(part) === 0}
        onclick={() => {
          confirming = part;
        }}
      >
        {part === "store" ? i18n.t.storage.clearStore : i18n.t.storage.clearCache}
      </button>
    </div>
  {/each}

  <div class="space-y-1 rounded-lg border bg-muted/30 p-3.5">
    <label class="flex items-center gap-2 text-sm font-medium">
      <input
        type="checkbox"
        class="size-4"
        checked={keepArchive?.value ?? false}
        disabled={keepArchive === null || keepArchiveSaving}
        onchange={(e) => writeKeepArchive(e.currentTarget.checked)}
      >
      {i18n.t.storage.keepArchiveLabel}
    </label>
    <p class="text-xs text-muted-foreground" data-testid="storage-keep-archive-help">
      {i18n.t.storage.keepArchiveHelp}
    </p>
    {#if keepArchiveError}
      <p role="alert" class="text-xs text-destructive" data-testid="storage-keep-archive-error">
        {keepArchiveError}
      </p>
    {/if}
  </div>

  {#if blocked}
    <p data-testid="storage-blocked" class="text-xs text-muted-foreground">{blocked}</p>
  {/if}
  {#if freedNote}
    <p role="status" class="text-xs text-emerald-700 dark:text-emerald-300">{freedNote}</p>
  {/if}
</section>

{#if confirming}
  {@const part = confirming}
  <div
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-xs"
    role="dialog"
    aria-modal="true"
    aria-labelledby="storage-confirm-title"
  >
    <div class="w-full max-w-md rounded-xl border bg-background p-6 text-foreground shadow-xl">
      <h3 id="storage-confirm-title" class="text-lg font-semibold">
        {part === "store" ? i18n.t.storage.clearStore : i18n.t.storage.clearCache}
      </h3>
      <p class="mt-3 text-sm text-muted-foreground">
        {fill(part === "store" ? i18n.t.storage.confirmStore : i18n.t.storage.confirmCache, {
          count: countOf(part),
          size: formatBytes(bytesOf(part)),
        })}
      </p>
      <div class="mt-5 flex justify-end gap-2">
        <button
          type="button"
          class="rounded-md border px-3.5 py-2 text-sm font-medium hover:bg-muted"
          onclick={() => {
            confirming = null;
          }}
        >
          {i18n.t.storage.cancel}
        </button>
        <button
          type="button"
          class="rounded-md bg-destructive px-4 py-2 text-sm font-medium text-white hover:opacity-90"
          onclick={() => clear(part)}
        >
          {part === "store" ? i18n.t.storage.clearStore : i18n.t.storage.clearCache}
        </button>
      </div>
    </div>
  </div>
{/if}

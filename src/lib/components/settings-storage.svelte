<script lang="ts">
  import { untrack } from "svelte";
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
  /** A failed clear, kept apart from the size reads so a later read never hides it. */
  let clearErrors = $state<Record<StoragePart, string | null>>({ store: null, cache: null });
  let reading = $state(false);
  let clearing = $state(false);
  let confirming = $state<StoragePart | null>(null);
  let freedNote = $state<string | null>(null);
  /** What the last clear of each part kept and could not remove, as the engine said it. */
  let outcomes = $state<Record<StoragePart, StorageReport | null>>({ store: null, cache: null });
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

  /**
   * Why clearing `part` is not possible now, or null. A download blocks both parts; a model that is
   * loading or served reads from the cache only, so it blocks the cache and leaves the store alone.
   */
  function blockedFor(part: StoragePart): string | null {
    if (studio.downloading) return i18n.t.storage.blockedDownloading;
    if (part === "cache" && studio.isServing) return i18n.t.storage.blockedServing;
    return null;
  }

  /** Each reason that holds now, once. */
  const blockedReasons = $derived([...new Set(PARTS.map(blockedFor).filter((r) => r !== null))]);

  /** A path's last part: the file or folder the person recognises. */
  function nameOf(path: string): string {
    return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
  }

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
    // checked again at the click: a download or a load may have started since the dialog opened
    if (blockedFor(part) !== null) return;
    // the Clear button is disabled while clearing (and stays so once its part is empty): the
    // focus goes to the section's heading, never back to a disabled button
    closeDialog(headingEl);
    clearing = true;
    freedNote = null;
    clearErrors[part] = null;
    outcomes[part] = null;
    try {
      const done = await storageClear(part);
      freedNote = fill(i18n.t.storage.freed, { size: formatBytes(done.freedBytes) });
      outcomes[part] = done.kept.length > 0 || done.failed.length > 0 ? done : null;
    } catch (err: unknown) {
      clearErrors[part] = message(err);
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

  // Read at mount, and again when the engine changes: a successful upgrade or another
  // configured engine may now report what the previous one could not.
  let seenEngine: { path: string; outcome: object | null } | null = null;
  $effect(() => {
    const path = studio.settings.engineExecutablePath;
    const outcome = studio.upgradeOutcome?.success ? studio.upgradeOutcome : null;
    const fresh =
      seenEngine === null ||
      path !== seenEngine.path ||
      (outcome !== null && outcome !== seenEngine.outcome);
    seenEngine = { path, outcome };
    if (fresh) {
      untrack(() => {
        void readAll();
        void readKeepArchive();
      });
    }
  });

  // The confirm dialog is the browser's own modal (showModal): the whole page behind it is inert.
  // Focus moves to Cancel, Tab stays inside, Escape closes, and the focus goes back.
  let opener: HTMLElement | null = null;
  let dialogEl = $state<HTMLDialogElement | null>(null);
  let headingEl = $state<HTMLHeadingElement | null>(null);
  let cancelBtn = $state<HTMLButtonElement | null>(null);
  let confirmBtn = $state<HTMLButtonElement | null>(null);

  function openDialog(part: StoragePart, from: HTMLElement): void {
    opener = from;
    confirming = part;
  }

  /**
   * Closes the dialog; the focus goes to `to`, else back to the button that opened it, unless
   * that button is disabled now (a download or a load started meanwhile): then to the heading.
   */
  function closeDialog(to: HTMLElement | null = null): void {
    const back = to ?? opener;
    opener = null;
    dialogEl?.close();
    confirming = null;
    const usable = back !== null && !(back instanceof HTMLButtonElement && back.disabled);
    (usable ? back : headingEl)?.focus();
  }

  $effect(() => {
    if (confirming && dialogEl && !dialogEl.open) {
      dialogEl.showModal();
      cancelBtn?.focus();
    }
  });

  function dialogCancel(event: Event): void {
    // Escape: closed here, so the state and the focus follow
    event.preventDefault();
    closeDialog();
  }

  function dialogKeydown(event: KeyboardEvent): void {
    if (event.key !== "Tab" || !cancelBtn) return;
    const stops = [cancelBtn, confirmBtn].filter(
      (b): b is HTMLButtonElement => b !== null && !b.disabled,
    );
    const at = stops.indexOf(document.activeElement as HTMLButtonElement);
    const next = event.shiftKey ? at - 1 : at + 1;
    event.preventDefault();
    stops[(next + stops.length) % stops.length].focus();
  }
</script>

<section class="max-w-3xl space-y-4 rounded-xl border bg-background p-5">
  <div>
    <h2
      bind:this={headingEl}
      tabindex="-1"
      data-testid="storage-heading"
      class="text-lg font-semibold outline-none"
    >
      {i18n.t.storage.title}
    </h2>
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
        {#if outcomes[part]}
          {@const done = outcomes[part]}
          <ul class="mt-1 space-y-0.5 text-xs" data-testid="storage-{part}-outcome">
            {#each done.kept as item (item.path)}
              <li class="text-muted-foreground" title={item.path}>
                {fill(i18n.t.storage.keptItem, { name: nameOf(item.path), why: item.why })}
              </li>
            {/each}
            {#each done.failed as item (item.path)}
              <li class="text-destructive" title={item.path}>
                {fill(i18n.t.storage.notRemovedItem, { name: nameOf(item.path), error: item.error })}
              </li>
            {/each}
          </ul>
        {/if}
        {#if clearErrors[part]}
          <p role="alert" class="mt-1 text-xs text-destructive">{clearErrors[part]}</p>
        {/if}
        {#if errors[part]}
          <p role="alert" class="mt-1 text-xs text-destructive">{errors[part]}</p>
        {/if}
      </div>
      <button
        type="button"
        class="rounded-md border px-3.5 py-2 text-sm font-medium hover:bg-muted disabled:opacity-40"
        disabled={blockedFor(part) !== null || reading || clearing || !r || countOf(part) === 0}
        onclick={(e) => openDialog(part, e.currentTarget)}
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

  {#if blockedReasons.length > 0}
    <p data-testid="storage-blocked" class="text-xs text-muted-foreground">
      {blockedReasons.join(" ")}
    </p>
  {/if}
  {#if freedNote}
    <p role="status" class="text-xs text-emerald-700 dark:text-emerald-300">{freedNote}</p>
  {/if}
</section>

{#if confirming}
  {@const part = confirming}
  <dialog
    bind:this={dialogEl}
    class="m-auto w-full max-w-md rounded-xl border bg-background p-6 text-foreground shadow-xl backdrop:bg-black/50 backdrop:backdrop-blur-xs"
    aria-labelledby="storage-confirm-title"
    oncancel={dialogCancel}
    onkeydown={dialogKeydown}
  >
    <h3 id="storage-confirm-title" class="text-lg font-semibold">
      {part === "store" ? i18n.t.storage.clearStore : i18n.t.storage.clearCache}
    </h3>
    <p class="mt-3 text-sm text-muted-foreground">
      {fill(part === "store" ? i18n.t.storage.confirmStore : i18n.t.storage.confirmCache, {
        count: countOf(part),
        size: formatBytes(bytesOf(part)),
      })}
    </p>
    {#if confirming && blockedFor(confirming)}
      <p class="mt-3 text-sm text-destructive" data-testid="storage-confirm-blocked">
        {blockedFor(confirming)}
      </p>
    {/if}
    <div class="mt-5 flex justify-end gap-2">
      <button
        type="button"
        class="rounded-md border px-3.5 py-2 text-sm font-medium hover:bg-muted"
        bind:this={cancelBtn}
        onclick={() => closeDialog()}
      >
        {i18n.t.storage.cancel}
      </button>
      <button
        type="button"
        class="rounded-md bg-destructive px-4 py-2 text-sm font-medium text-white hover:opacity-90 disabled:opacity-40"
        bind:this={confirmBtn}
        disabled={confirming === null || blockedFor(confirming) !== null}
        onclick={() => clear(part)}
      >
        {part === "store" ? i18n.t.storage.clearStore : i18n.t.storage.clearCache}
      </button>
    </div>
  </dialog>
{/if}

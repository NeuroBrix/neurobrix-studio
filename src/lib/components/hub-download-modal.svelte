<script lang="ts">
  import { CloudDownload, X } from "@lucide/svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import { formatBytes } from "#lib/services/studio.js";
  import { studio } from "#lib/states/studio.svelte.js";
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
        <div class="flex justify-between gap-4">
          <dt class="text-muted-foreground">{i18n.t.hubModal.sizeLabel}</dt>
          <dd class="font-medium">{formatBytes(model.fileSizeBytes)}</dd>
        </div>
        {#if model.license}
          <div class="flex justify-between gap-4">
            <dt class="text-muted-foreground">{i18n.t.hubModal.licenseLabel}</dt>
            <dd class="font-medium">{model.license}</dd>
          </div>
        {/if}
      </dl>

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
            onclick={() => studio.confirmHubDownload()}
            disabled={studio.downloading}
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

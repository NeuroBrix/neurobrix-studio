<script lang="ts">
  import { i18n } from "#lib/i18n/index.svelte.js";
  import type { EngineMaintenanceNotice } from "#lib/states/studio.svelte.js";

  interface Props {
    notice: EngineMaintenanceNotice;
    dismiss: () => void;
  }

  let { notice, dismiss }: Props = $props();

  const busy = $derived(
    notice.phase === "installing" ||
      notice.phase === "updating" ||
      notice.phase === "installingPython" ||
      notice.phase === "settingUp",
  );
</script>

<div
  role={notice.phase === "failed" ? "alert" : "status"}
  aria-live="polite"
  aria-busy={busy}
  class="flex flex-wrap items-start justify-between gap-3 rounded-md border p-3 text-sm {notice.phase ===
  'failed'
    ? 'border-destructive/50 bg-destructive/10 text-destructive'
    : notice.phase === 'done'
      ? 'border-emerald-500/40 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
      : 'bg-muted/40'}"
>
  <div class="space-y-1">
    {#if notice.phase === "installing"}
      <p>{i18n.t.settings.engineInstalling}</p>
    {:else if notice.phase === "updating"}
      <p>{i18n.t.settings.engineUpdating}</p>
    {:else if notice.phase === "installingPython"}
      <p>{i18n.t.settings.engineInstallingPython}</p>
    {:else if notice.phase === "settingUp"}
      <p>{i18n.t.settings.engineSettingUp}</p>
    {:else if notice.phase === "deferred"}
      <p>{i18n.t.settings.engineDeferred}</p>
    {:else if notice.phase === "done"}
      <p>{notice.message}</p>
    {:else if notice.phase === "failed"}
      <p>{notice.message}</p>
      {#if notice.diagnostics}
        <pre
          class="max-w-full overflow-x-auto whitespace-pre-wrap text-xs"
        >{notice.diagnostics}</pre>
      {/if}
      {#if notice.fullLog && notice.fullLog !== notice.diagnostics}
        <details class="pt-1 text-xs">
          <summary class="cursor-pointer select-none font-medium underline underline-offset-2">
            {i18n.t.settings.engineShowFullLog}
          </summary>
          <pre
            class="mt-1.5 max-h-64 max-w-full overflow-auto whitespace-pre-wrap rounded border border-destructive/30 bg-background/60 p-2 text-xs text-foreground"
          >{notice.fullLog}</pre>
        </details>
      {/if}
    {/if}
  </div>
  {#if !busy}
    <button
      type="button"
      onclick={dismiss}
      class="rounded-md border px-2.5 py-1 text-xs font-medium hover:bg-accent"
    >
      {i18n.t.settings.engineNoticeDismiss}
    </button>
  {/if}
</div>

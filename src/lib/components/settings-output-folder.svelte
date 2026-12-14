<script lang="ts">
  import { FolderOutput } from "@lucide/svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import { checkOutputFolder, chooseOutputFolder } from "#lib/services/output-folder.js";

  interface Props {
    /** The stored setting: a folder, or empty for the default. */
    folder: string;
    /** Store a new setting (a checked folder, or empty to go back to the default). */
    onChange: (folder: string) => Promise<void>;
  }

  let { folder, onChange }: Props = $props();

  /** Where media is saved now, as the native side resolved it. */
  let current = $state<string | null>(null);
  let error = $state<string | null>(null);
  let busy = $state(false);

  function message(cause: unknown): string {
    return cause instanceof Error ? cause.message : String(cause);
  }

  $effect(() => {
    const wanted = folder;
    let stale = false;
    current = null;
    checkOutputFolder(wanted).then(
      (resolved) => {
        if (stale) return;
        current = resolved;
        error = null;
      },
      (cause: unknown) => {
        if (!stale) error = message(cause);
      },
    );
    return () => {
      stale = true;
    };
  });

  async function choose(): Promise<void> {
    busy = true;
    try {
      const picked = await chooseOutputFolder(current);
      if (picked === null) return;
      await checkOutputFolder(picked);
      error = null;
      await onChange(picked);
    } catch (cause: unknown) {
      error = message(cause);
    } finally {
      busy = false;
    }
  }

  async function reset(): Promise<void> {
    busy = true;
    try {
      error = null;
      await onChange("");
    } catch (cause: unknown) {
      error = message(cause);
    } finally {
      busy = false;
    }
  }
</script>

<section class="max-w-3xl space-y-3 rounded-xl border bg-background p-5">
  <div class="flex items-center gap-2">
    <FolderOutput class="size-4 text-primary" />
    <h2 class="text-lg font-semibold">{i18n.t.settings.outputFolderSection}</h2>
  </div>
  <p class="text-xs text-muted-foreground">{i18n.t.settings.outputFolderHelp}</p>
  <label class="block space-y-1 text-sm">
    <span class="font-medium">
      {i18n.t.settings.outputFolderLabel}
      {#if folder.trim() === ""}
        <span class="font-normal text-muted-foreground"
          >({i18n.t.settings.outputFolderDefault})</span
        >
      {/if}
    </span>
    <input
      type="text"
      readonly
      value={current ?? ""}
      class="block w-full rounded-md border bg-muted/40 px-3 py-2 font-mono text-xs"
    >
  </label>
  {#if error}
    <p role="alert" class="whitespace-pre-wrap text-xs text-destructive">{error}</p>
  {/if}
  <div class="flex flex-wrap gap-2">
    <button
      type="button"
      onclick={() => void choose()}
      disabled={busy}
      class="rounded-md border px-3 py-1.5 text-sm font-medium hover:bg-accent disabled:opacity-60"
    >
      {i18n.t.settings.outputFolderChoose}
    </button>
    <button
      type="button"
      onclick={() => void reset()}
      disabled={busy || folder.trim() === ""}
      class="rounded-md border px-3 py-1.5 text-sm font-medium hover:bg-accent disabled:opacity-60"
    >
      {i18n.t.settings.outputFolderReset}
    </button>
  </div>
</section>

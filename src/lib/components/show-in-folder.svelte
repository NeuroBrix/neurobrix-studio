<script lang="ts">
  import { FolderOpen } from "@lucide/svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import { showInFolder } from "#lib/services/output-folder.js";

  interface Props {
    /** The file Studio saved for this image or speech reply. */
    path: string;
  }

  let { path }: Props = $props();

  let error = $state<string | null>(null);

  async function reveal(): Promise<void> {
    error = null;
    try {
      await showInFolder(path);
    } catch (cause: unknown) {
      error = cause instanceof Error ? cause.message : String(cause);
    }
  }
</script>

<div class="flex shrink-0 items-center gap-2">
  {#if error}
    <span role="alert" class="whitespace-pre-wrap text-destructive">{error}</span>
  {/if}
  <button
    type="button"
    onclick={() => void reveal()}
    class="inline-flex items-center gap-1 rounded-md border bg-background px-2.5 py-1 font-medium text-foreground hover:bg-accent"
  >
    <FolderOpen class="size-3.5" />
    {i18n.t.workspace.showInFolder}
  </button>
</div>

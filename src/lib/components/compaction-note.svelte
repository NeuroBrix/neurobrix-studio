<script lang="ts">
  import { i18n } from "#lib/i18n/index.svelte.js";
  import type { Compaction } from "#lib/services/studio.js";

  interface Props {
    /** The engine's announcement, carried by the last message its summary stands for. */
    compaction: Compaction;
  }

  let { compaction }: Props = $props();
</script>

<details class="text-center text-xs text-muted-foreground" role="note">
  <summary class="cursor-pointer">{i18n.t.workspace.compactionNote}</summary>
  <p class="mx-auto mt-1 max-w-2xl whitespace-pre-wrap text-start">{compaction.summary}</p>
</details>

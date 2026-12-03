<script lang="ts">
  interface Props {
    /** One discreet line: what the engine did (compacted the conversation, cut an answer at the context end, a note). */
    label: string;
    /** The engine's own words behind it (its summary, its note), readable on demand. */
    detail?: string;
  }

  let { label, detail }: Props = $props();
</script>

{#if detail}
  <details class="text-center text-xs text-muted-foreground" role="note">
    <summary class="cursor-pointer">{label}</summary>
    <p class="mx-auto mt-1 max-w-2xl whitespace-pre-wrap text-start">{detail}</p>
  </details>
{:else}
  <p class="text-center text-xs text-muted-foreground" role="note">{label}</p>
{/if}

<script lang="ts">
  import type { Attachment } from "#lib/services/studio.js";

  let { kind, src, label }: { kind: Attachment["kind"]; src: string; label: string } = $props();
</script>

{#if kind === "audio"}
  <!-- biome-ignore lint/a11y/useMediaCaption: the user's own file or the model's, which carry no captions -->
  <audio controls {src} aria-label={label} class="w-full max-w-md"></audio>
{:else if kind === "video"}
  <!-- svelte-ignore a11y_media_has_caption -->
  <!-- biome-ignore lint/a11y/useMediaCaption: the user's own file or the model's, which carry no captions -->
  <video
    controls
    {src}
    aria-label={label}
    class="max-h-[28rem] rounded-lg border object-contain"
  ></video>
{:else}
  <img {src} alt={label} class="max-h-[28rem] rounded-lg border object-contain">
{/if}

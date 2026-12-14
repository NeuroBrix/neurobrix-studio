<script lang="ts">
  import { AudioLines } from "@lucide/svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import type { Voice } from "#lib/services/speech.js";
  import type { VoiceSelection } from "#lib/states/voices.svelte.js";

  interface Props {
    /** The served model's voices and the choice; the owner loads and resets it. */
    selection: VoiceSelection;
  }

  let { selection }: Props = $props();

  const voices = $derived(selection.list?.data ?? []);

  /** The id, then what the engine says of the voice (language, gender) when it says it. */
  function describe(voice: Voice): string {
    const facts = [voice.language, voice.gender].filter((fact): fact is string => Boolean(fact));
    const isDefault = selection.list?.default === voice.id;
    const extra = [...facts, ...(isDefault ? [i18n.t.workspace.voiceDefault] : [])];
    return extra.length > 0 ? `${voice.id} (${extra.join(", ")})` : voice.id;
  }

  function handleChange(event: Event): void {
    selection.select((event.currentTarget as HTMLSelectElement).value);
  }
</script>

{#if selection.error}
  <div
    role="alert"
    class="inline-flex items-center gap-2 rounded-md border border-destructive/50 bg-destructive/10 px-2 py-1 text-xs text-destructive"
  >
    <span class="whitespace-pre-wrap">{i18n.t.workspace.voicesError}: {selection.error}</span>
    <button
      type="button"
      onclick={() => void selection.reload()}
      class="rounded border border-destructive/50 px-2 py-0.5 font-medium hover:bg-destructive/10"
    >
      {i18n.t.workspace.voicesRetry}
    </button>
  </div>
{:else if selection.isLoading && selection.list === undefined}
  <span role="status" class="text-xs text-muted-foreground">{i18n.t.workspace.voicesLoading}</span>
{/if}

{#if voices.length > 0}
  <div class="inline-flex items-center gap-1.5">
    <AudioLines class="size-3.5 text-muted-foreground" aria-hidden="true" />
    <label for="voice-selector" class="text-xs font-medium text-muted-foreground">
      {i18n.t.workspace.voiceLabel}
    </label>
    <select
      id="voice-selector"
      value={selection.selected ?? ""}
      onchange={handleChange}
      aria-describedby={selection.choiceRequired ? "voice-choice-hint" : undefined}
      aria-invalid={selection.choiceRequired}
      class="rounded-md border bg-background px-2 py-1 text-xs"
    >
      {#if selection.selected === null}
        <option value="" disabled>{i18n.t.workspace.voiceChoose}</option>
      {/if}
      {#each voices as voice (voice.id)}
        <option value={voice.id}>{describe(voice)}</option>
      {/each}
    </select>
    {#if selection.choiceRequired}
      <span id="voice-choice-hint" class="text-xs text-amber-700 dark:text-amber-300">
        {i18n.t.workspace.voiceChoiceRequired}
      </span>
    {/if}
  </div>
{/if}

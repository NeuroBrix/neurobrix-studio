<script lang="ts">
  import { X } from "@lucide/svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import {
    formatLanguageOption,
    isFileKind,
    type MediaOption,
    mediaLabel,
    type OptionDraft,
    type OptionValue,
    readAttachment,
  } from "#lib/services/media-options.js";
  import type { Attachment } from "#lib/services/studio.js";

  let {
    options,
    owner,
    draft,
    onchange,
    onerror,
  }: {
    options: MediaOption[];
    /** The model the options are for. */
    owner: string | undefined;
    draft: OptionDraft;
    onchange: (key: string, value: OptionValue) => void;
    onerror: (message: string) => void;
  } = $props();

  const main = $derived(options.filter((option) => option.main));
  const advanced = $derived(options.filter((option) => !option.main));

  const field =
    "w-full rounded-md border bg-background px-2 py-1.5 text-xs disabled:cursor-not-allowed disabled:opacity-50";

  function choiceLabel(option: MediaOption, value: string): string {
    return option.key === "language" ? formatLanguageOption(value, i18n.locale) : value;
  }

  function textOf(key: string): string {
    const value = draft[key];
    return typeof value === "string" ? value : "";
  }

  function filesOf(key: string): Attachment[] {
    const value = draft[key];
    return Array.isArray(value) ? value : [];
  }

  async function pick(option: MediaOption, input: HTMLInputElement): Promise<void> {
    const { kind, key, many } = option;
    if (!isFileKind(kind)) return;
    const picked = [...(input.files ?? [])];
    // the same file can be picked again after it was removed
    input.value = "";
    if (picked.length === 0) return;
    const asked = owner;
    try {
      const read = await Promise.all(picked.map((file) => readAttachment(file, kind)));
      // the model changed while the file was read: it was picked for the other one
      if (owner !== asked) return;
      onchange(key, many ? [...filesOf(key), ...read] : read);
    } catch (err) {
      onerror(err instanceof Error ? err.message : String(err));
    }
  }
</script>

{#snippet control(option: MediaOption)}
  {@const id = `media-option-${option.key}`}
  {@const unsupported = option.supported === false}
  {@const reason = unsupported ? (option.reason ?? undefined) : undefined}
  <div
    class="min-w-0 space-y-1"
    class:opacity-60={unsupported}
    title={reason}
    data-testid={`media-option-wrap-${option.key}`}
  >
    <label for={id} class="block text-xs font-medium text-muted-foreground">
      {option.main ? mediaLabel(i18n.t.media.labels, option.key) : option.key}
    </label>
    {#if isFileKind(option.kind)}
      <input
        {id}
        type="file"
        accept={`${option.kind}/*`}
        multiple={option.many}
        disabled={unsupported}
        class={field}
        onchange={(event) => void pick(option, event.currentTarget)}
      >
      {#each filesOf(option.key) as file, index (index)}
        <span class="flex items-center gap-1 rounded-md bg-muted px-2 py-1 text-xs">
          <span class="truncate" dir="ltr">{file.name}</span>
          <button
            type="button"
            aria-label={`${i18n.t.media.remove} ${file.name}`}
            onclick={() => onchange(
              option.key,
              filesOf(option.key).filter((_, at) => at !== index),
            )}
          >
            <X class="size-3" />
          </button>
        </span>
      {/each}
    {:else if option.kind === "boolean" || option.kind === "choice" || (option.key === "language" && (option.choices?.length ?? 0) > 0)}
      <select
        {id}
        class={field}
        disabled={unsupported}
        value={textOf(option.key)}
        onchange={(event) => onchange(option.key, event.currentTarget.value)}
      >
        <option value="">{option.placeholder ?? ""}</option>
        {#if option.kind === "boolean"}
          <option value="true">{i18n.t.media.yes}</option>
          <option value="false">{i18n.t.media.no}</option>
        {:else}
          {#each option.choices ?? [] as value (value)}
            <option {value}>{choiceLabel(option, value)}</option>
          {/each}
        {/if}
      </select>
    {:else if option.kind === "lines"}
      <textarea
        {id}
        rows={1}
        class={field}
        disabled={unsupported}
        placeholder={option.placeholder}
        value={textOf(option.key)}
        oninput={(event) => onchange(option.key, event.currentTarget.value)}
      ></textarea>
      {#if option.choices?.length}
        <p class="max-h-16 overflow-y-auto text-[11px] text-muted-foreground">
          {i18n.t.media.voiceHint}
          <span dir="ltr">{option.choices.join(", ")}</span>
        </p>
      {/if}
    {:else}
      <input
        {id}
        type="text"
        disabled={unsupported}
        inputmode={option.kind === "integer" || option.kind === "number" ? "decimal" : undefined}
        list={option.choices?.length ? `${id}-choices` : undefined}
        class={field}
        placeholder={option.placeholder}
        value={textOf(option.key)}
        oninput={(event) => onchange(option.key, event.currentTarget.value)}
      >
      {#if option.choices?.length}
        <datalist id={`${id}-choices`}>
          {#each option.choices as value (value)}
            <option {value}>{choiceLabel(option, value)}</option>
          {/each}
        </datalist>
      {/if}
    {/if}
    {#if unsupported && option.reason}
      <p
        class="text-[11px] text-muted-foreground"
        data-testid={`media-option-reason-${option.key}`}
      >
        {option.reason}
      </p>
    {/if}
  </div>
{/snippet}

<section
  aria-label={i18n.t.media.options}
  data-testid="media-options"
  class="max-h-[40svh] space-y-3 overflow-y-auto rounded-lg border bg-muted/20 p-3"
>
  <div class="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
    {#each main as option (option.key)}
      {@render control(option)}
    {/each}
  </div>
  {#if advanced.length > 0}
    <details>
      <summary class="cursor-pointer text-xs font-medium">{i18n.t.media.advanced}</summary>
      <div class="mt-3 grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
        {#each advanced as option (option.key)}
          {@render control(option)}
        {/each}
      </div>
    </details>
  {/if}
  <p class="text-[11px] text-muted-foreground">{i18n.t.media.note}</p>
</section>

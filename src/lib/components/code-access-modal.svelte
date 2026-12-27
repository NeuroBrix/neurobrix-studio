<script lang="ts">
  import { i18n } from "#lib/i18n/index.svelte.js";
  import {
    CODE_ACCESS_LEVELS,
    type CodeAccess,
    type CodeAccessRequest,
  } from "#lib/services/code-access.js";

  interface Props {
    request: CodeAccessRequest | null;
    onaccept: (access: CodeAccess) => void;
    oncancel: () => void;
  }

  let { request, onaccept, oncancel }: Props = $props();

  // Nothing is chosen for the person: the task starts once they have picked an answer.
  let choice = $state<CodeAccess | null>(null);

  // A native modal dialog keeps the focus inside, and gives it back when it closes.
  function openModal(dialog: HTMLDialogElement): () => void {
    choice = null;
    dialog.showModal();
    return () => dialog.close();
  }
</script>

{#if request}
  <dialog
    {@attach openModal}
    aria-labelledby="code-access-title"
    aria-describedby="code-access-question"
    oncancel={(event) => {
      event.preventDefault();
      oncancel();
    }}
    class="m-auto w-full max-w-md rounded-xl border bg-background p-5 text-foreground shadow-xl backdrop:bg-black/50"
  >
    <h3 id="code-access-title" class="text-base font-semibold">{i18n.t.codeAccessModal.title}</h3>
    <p id="code-access-question" class="mt-2 text-sm text-muted-foreground">
      {i18n.t.codeAccessModal.question}
    </p>

    <dl class="mt-4 space-y-2 rounded-lg border bg-muted/40 p-3.5 text-sm">
      <div>
        <dt class="text-muted-foreground">{i18n.t.codeAccessModal.taskLabel}</dt>
        <dd class="max-h-24 overflow-y-auto whitespace-pre-wrap break-words">{request.prompt}</dd>
      </div>
      <div>
        <dt class="text-muted-foreground">{i18n.t.codeAccessModal.folderLabel}</dt>
        <dd class="font-mono text-xs break-all" dir="ltr">{request.workingDir}</dd>
      </div>
    </dl>

    <fieldset class="mt-4 space-y-2">
      <legend class="sr-only">{i18n.t.codeAccessModal.title}</legend>
      {#each CODE_ACCESS_LEVELS as level (level)}
        <label
          class="flex cursor-pointer items-start gap-2.5 rounded-lg border p-3 text-sm has-checked:border-primary has-checked:bg-primary/5"
        >
          <input type="radio" name="code-access" value={level} bind:group={choice} class="mt-1">
          <span>
            <span class="block font-medium">{i18n.t.codeAccessModal[level].label}</span>
            <span class="block text-xs text-muted-foreground">
              {i18n.t.codeAccessModal[level].detail}
            </span>
          </span>
        </label>
      {/each}
    </fieldset>

    <div class="mt-5 flex justify-end gap-2">
      <button
        type="button"
        onclick={oncancel}
        class="rounded-lg border px-4 py-2 text-sm font-medium hover:bg-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
      >
        {i18n.t.codeAccessModal.cancel}
      </button>
      <button
        type="button"
        disabled={choice === null}
        onclick={() => {
          if (choice) onaccept(choice);
        }}
        class="rounded-lg bg-primary px-4 py-2 text-sm font-medium text-primary-foreground hover:opacity-90 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring disabled:opacity-40"
      >
        {i18n.t.codeAccessModal.accept}
      </button>
    </div>
  </dialog>
{/if}

<script lang="ts">
  import {
    Download,
    FileText,
    FolderOpen,
    MessageSquare,
    Plus,
    Send,
    Square,
    Terminal,
  } from "@lucide/svelte";
  import EngineNote from "#lib/components/engine-note.svelte";
  import ModelPicker from "#lib/components/model-picker.svelte";
  import SlowPlanConsentModal from "#lib/components/slow-plan-consent-modal.svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import { engineLines } from "#lib/services/engine-notes.js";
  import { studio } from "#lib/states/studio.svelte.js";

  let promptDraft = $state("");
  let cancelStartBtn = $state<HTMLButtonElement | null>(null);
  let confirmStartBtn = $state<HTMLButtonElement | null>(null);
  let previousFocusBeforeConfirm: HTMLElement | null = null;

  $effect(() => {
    if (studio.pendingStartConfirm && cancelStartBtn) {
      if (!previousFocusBeforeConfirm && document.activeElement instanceof HTMLElement) {
        previousFocusBeforeConfirm = document.activeElement;
      }
      cancelStartBtn.focus();
    } else if (!studio.pendingStartConfirm && previousFocusBeforeConfirm) {
      const target = previousFocusBeforeConfirm;
      previousFocusBeforeConfirm = null;
      target.focus();
    }
  });

  function formatModelSize(bytes: number | null): string {
    if (!bytes || bytes <= 0) return "size unknown";
    const gb = bytes / (1024 * 1024 * 1024);
    if (gb >= 1) return `${gb.toFixed(1)} GB`;
    const mb = bytes / (1024 * 1024);
    return `${mb.toFixed(0)} MB`;
  }

  function handleCancelStart(): void {
    const restored = studio.cancelPendingStart();
    if (restored && !promptDraft.trim()) {
      promptDraft = restored;
    }
  }

  function handleCancelSlowPlan(): void {
    const restored = studio.cancelSlowPlanConsent();
    if (restored && !promptDraft.trim()) {
      promptDraft = restored;
    }
  }
  let memoryDrawerOpen = $state(false);
  let memoryDraft = $state("");
  let memoryDraftProjectId = $state<string | null>(null);
  let memorySavedNotice = $state(false);

  const activeMemoryReady = $derived(
    Boolean(
      studio.activeProjectId &&
        studio.activeProjectMemory &&
        studio.activeProjectMemory.projectId === studio.activeProjectId,
    ),
  );

  const placeholder = $derived.by(() => {
    if (studio.workspaceMode === "code") return i18n.t.workspace.promptPlaceholderCode;
    const cat = studio.selectedModel?.category ?? "LLM";
    if (cat === "IMAGE") {
      return i18n.t.workspace.promptPlaceholderImage;
    }
    return i18n.t.workspace.promptPlaceholderChat;
  });

  const isStatelessFamily = $derived(
    studio.selectedModel ? !studio.selectedModel.conversational : false,
  );

  function handleSubmit(event: SubmitEvent): void {
    event.preventDefault();
    const text = promptDraft.trim();
    if (!text) return;
    promptDraft = "";
    void studio.sendPrompt(text);
  }

  function handleKeydown(event: KeyboardEvent): void {
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      const text = promptDraft.trim();
      if (!text) return;
      promptDraft = "";
      void studio.sendPrompt(text);
    }
  }

  function openMemoryEditor(): void {
    if (memoryDrawerOpen) {
      memoryDrawerOpen = false;
      memoryDraftProjectId = null;
      return;
    }
    if (!activeMemoryReady || !studio.activeProjectMemory || !studio.activeProjectId) {
      return;
    }
    memoryDraftProjectId = studio.activeProjectId;
    memoryDraft = studio.activeProjectMemory.instructionsMarkdown;
    memorySavedNotice = false;
    memoryDrawerOpen = true;
  }

  async function handleSaveMemory(): Promise<void> {
    if (!memoryDraftProjectId || memoryDraftProjectId !== studio.activeProjectId) {
      return;
    }
    const saved = await studio.saveActiveProjectMemory(memoryDraft, memoryDraftProjectId);
    if (saved) {
      memorySavedNotice = true;
    }
  }

  function handleProjectChange(event: Event): void {
    const value = (event.currentTarget as HTMLSelectElement).value;
    memoryDrawerOpen = false;
    memoryDraftProjectId = null;
    memorySavedNotice = false;
    void studio.selectProject(value || null);
  }
</script>

<section class="flex min-h-[calc(100svh-5rem)] flex-col gap-4">
  <!-- Top workspace bar: Model picker + Serve status + Project + Chat/Code tabs -->
  <div class="flex flex-wrap items-center justify-between gap-3 border-b pb-3">
    <div class="flex flex-wrap items-center gap-2.5">
      <ModelPicker />

      <!-- Serve lifecycle badge -->
      {#if studio.serveStarting}
        <span
          class="rounded-full bg-amber-500/15 px-2.5 py-1 text-xs font-medium text-amber-700 dark:text-amber-300"
        >
          {i18n.t.workspace.startingEngine}
        </span>
      {:else if studio.serveStatus.state === "running_owned"}
        <span
          class="inline-flex items-center gap-2 rounded-full bg-emerald-500/15 px-2.5 py-1 text-xs font-medium text-emerald-700 dark:text-emerald-300"
        >
          <span>{i18n.t.workspace.engineRunning} :{studio.serveStatus.port}</span>
          <button
            type="button"
            onclick={() => studio.stopDaemon()}
            class="underline hover:opacity-80"
          >
            {i18n.t.workspace.stopEngine}
          </button>
        </span>
      {:else if studio.serveStatus.state === "running_external"}
        <span
          class="rounded-full bg-sky-500/15 px-2.5 py-1 text-xs font-medium text-sky-700 dark:text-sky-300"
        >
          {i18n.t.workspace.engineExternal}
          :{studio.serveStatus.port}
        </span>
      {:else if studio.serveStatus.state === "failed"}
        <span
          class="rounded-full bg-destructive/15 px-2.5 py-1 text-xs font-medium text-destructive"
        >
          {studio.serveStatus.reason}
        </span>
      {:else}
        <span class="rounded-full bg-muted px-2.5 py-1 text-xs text-muted-foreground">
          {i18n.t.workspace.engineStopped}
        </span>
      {/if}

      <!-- Project selector -->
      {#if studio.projects.length > 0}
        <div class="inline-flex items-center gap-1.5">
          <FolderOpen class="size-3.5 text-muted-foreground" />
          <select
            aria-label={i18n.t.workspace.projectLabel}
            value={studio.activeProjectId ?? ""}
            onchange={handleProjectChange}
            class="rounded-md border bg-background px-2 py-1 text-xs"
          >
            <option value="">{i18n.t.workspace.noProject}</option>
            {#each studio.projects as proj (proj.id)}
              <option value={proj.id}>{proj.name}</option>
            {/each}
          </select>
          {#if studio.activeProjectId}
            <button
              type="button"
              onclick={openMemoryEditor}
              disabled={!activeMemoryReady}
              class="inline-flex items-center gap-1 rounded-md border px-2 py-1 text-xs hover:bg-accent disabled:cursor-not-allowed disabled:opacity-50"
              title={i18n.t.workspace.editMemory}
            >
              <FileText class="size-3.5" />
              nibux.md
            </button>
          {/if}
        </div>
      {/if}

      <button
        type="button"
        onclick={() => studio.newConversation()}
        class="inline-flex items-center gap-1 rounded-md border px-2.5 py-1 text-xs font-medium hover:bg-accent"
      >
        <Plus class="size-3.5" />
        {i18n.t.workspace.newConversation}
      </button>
    </div>

    <!-- Top-right Chat | Code switcher -->
    <div
      role="tablist"
      aria-label="Workspace mode"
      class="inline-flex rounded-lg border bg-muted/40 p-0.5"
    >
      <button
        type="button"
        role="tab"
        aria-selected={studio.workspaceMode === "chat"}
        onclick={() => {
          studio.workspaceMode = "chat";
        }}
        class="inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-semibold transition {studio.workspaceMode === 'chat'
          ? 'bg-background text-foreground shadow-2xs'
          : 'text-muted-foreground hover:text-foreground'}"
      >
        <MessageSquare class="size-3.5" />
        {i18n.t.workspace.chatTab}
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={studio.workspaceMode === "code"}
        onclick={() => {
          studio.workspaceMode = "code";
        }}
        class="inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-semibold transition {studio.workspaceMode === 'code'
          ? 'bg-background text-foreground shadow-2xs'
          : 'text-muted-foreground hover:text-foreground'}"
      >
        <Terminal class="size-3.5" />
        {i18n.t.workspace.codeTab}
      </button>
    </div>
  </div>

  {#if studio.serveStatus.state === "failed" && studio.serveStatus.diagnostics}
    <div
      role="alert"
      class="rounded-lg border border-destructive/40 bg-destructive/10 p-3 text-xs text-destructive"
    >
      <p class="font-semibold">{studio.serveStatus.reason}</p>
      <pre class="mt-1.5 whitespace-pre-wrap font-mono text-[11px] opacity-90">{studio.serveStatus
          .diagnostics}</pre>
    </div>
  {/if}

  <!-- Optional inline nibux.md project memory editor -->
  {#if memoryDrawerOpen && activeMemoryReady && memoryDraftProjectId === studio.activeProjectId && studio.activeProjectMemory}
    <div class="rounded-lg border bg-muted/20 p-4">
      <div class="mb-2 flex items-center justify-between">
        <label for="project-memory-editor" class="text-xs font-semibold">
          {i18n.t.workspace.editMemory}
        </label>
        <span class="font-mono text-[11px] text-muted-foreground">
          {studio.activeProjectMemory.rootPath}
        </span>
      </div>
      <textarea
        id="project-memory-editor"
        bind:value={memoryDraft}
        rows={5}
        class="w-full rounded-md border bg-background p-2.5 font-mono text-xs"
      ></textarea>
      <div class="mt-2 flex items-center justify-between">
        {#if memorySavedNotice}
          <span class="text-xs text-emerald-600 dark:text-emerald-400">
            {i18n.t.workspace.memorySaved}
          </span>
        {:else}
          <span></span>
        {/if}
        <button
          type="button"
          onclick={handleSaveMemory}
          class="rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90"
        >
          {i18n.t.workspace.saveMemory}
        </button>
      </div>
    </div>
  {/if}

  <!-- Main adaptive canvas -->
  <div class="flex-1 overflow-y-auto rounded-xl border bg-muted/15 p-4">
    {#if studio.workspaceMode === "code"}
      <!-- Code Tab: nibux background agent terminal view -->
      <div class="space-y-3">
        <div class="flex items-center justify-between rounded-lg border bg-background p-3 text-xs">
          <div class="flex items-center gap-2">
            <Terminal class="size-4 text-primary" />
            <span class="font-medium">{i18n.t.workspace.codeAgentBanner}</span>
          </div>
          <span
            class="rounded-full px-2 py-0.5 font-medium {studio.nibuxRunning
              ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
              : 'bg-muted text-muted-foreground'}"
          >
            {studio.nibuxRunning ? i18n.t.workspace.nibuxRunning : i18n.t.workspace.nibuxIdle}
          </span>
        </div>

        {#if !studio.nibuxStatus.available}
          <p
            class="rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-xs text-amber-800 dark:text-amber-200"
          >
            {i18n.t.workspace.nibuxMissing}
          </p>
        {/if}

        <div class="min-h-72 rounded-lg border bg-zinc-950 p-4 font-mono text-xs text-zinc-100">
          {#if studio.nibuxLogs.length === 0}
            <p class="text-zinc-500">$ nibux exec …</p>
          {:else}
            {#each studio.nibuxLogs as entry (entry.id)}
              <div
                class="whitespace-pre-wrap break-words {entry.stream === 'stderr'
                  ? 'text-red-400'
                  : entry.stream === 'system'
                    ? 'text-sky-400'
                    : 'text-zinc-100'}"
              >
                {entry.text}
              </div>
            {/each}
          {/if}
        </div>
      </div>
    {:else}
      <!-- Chat / Adaptive Multi-family Canvas -->
      {#if isStatelessFamily}
        <p class="mb-3 rounded-md border bg-background px-3 py-2 text-xs text-muted-foreground">
          {i18n.t.workspace.statelessNotice}
        </p>
      {/if}

      {#if studio.messages.length === 0}
        <div
          class="flex h-full min-h-64 flex-col items-center justify-center text-center text-muted-foreground"
        >
          <h1 class="text-xl font-semibold text-foreground">{i18n.t.nav.workspace}</h1>
          <p class="mt-1 max-w-md text-sm">
            {studio.selectedModel
              ? `${studio.selectedModel.name} (${i18n.familyLabel(studio.selectedModel.category)})`
              : i18n.t.workspace.selectModel}
          </p>
        </div>
      {:else}
        <div class="space-y-4">
          {#each studio.messages as msg (msg.id)}
            <article
              class="rounded-xl border p-4 {msg.role === 'user'
                ? 'ms-auto max-w-2xl bg-primary/10'
                : 'max-w-3xl bg-background'}"
            >
              <p
                class="mb-1 text-[11px] font-semibold uppercase tracking-wide text-muted-foreground"
              >
                {msg.role}
              </p>

              {#if msg.reasoning}
                <details
                  class="mb-2 rounded-md border bg-muted/40 p-2 text-xs text-muted-foreground"
                >
                  <summary class="cursor-pointer font-medium">
                    {i18n.t.workspace.reasoningLabel}
                  </summary>
                  <p class="mt-1.5 whitespace-pre-wrap">{msg.reasoning}</p>
                </details>
              {/if}

              {#if msg.mediaDataUrl}
                <div class="space-y-2">
                  <img
                    src={msg.mediaDataUrl}
                    alt={msg.content}
                    class="max-h-[28rem] rounded-lg border object-contain"
                  >
                  <div
                    class="flex items-center justify-between gap-2 text-xs text-muted-foreground"
                  >
                    <span class="truncate font-mono">{msg.mediaPath ?? ""}</span>
                    <a
                      href={msg.mediaDataUrl}
                      download={`neurobrix-${msg.id}.png`}
                      class="inline-flex items-center gap-1 rounded-md border bg-background px-2.5 py-1 font-medium text-foreground hover:bg-accent"
                    >
                      <Download class="size-3.5" />
                      {i18n.t.workspace.downloadAsset}
                    </a>
                  </div>
                </div>
              {:else}
                <div class="whitespace-pre-wrap break-words text-sm leading-relaxed">
                  {msg.content}
                </div>
              {/if}
            </article>
            {#each engineLines(msg, i18n.t.workspace) as line (line.label)}
              <EngineNote label={line.label} detail={line.detail} />
            {/each}
          {/each}
        </div>
      {/if}
    {/if}
  </div>

  {#if studio.inferenceError}
    <p
      role="alert"
      class="rounded-md border border-destructive/50 bg-destructive/10 px-3 py-2 text-xs text-destructive"
    >
      <span class="whitespace-pre-wrap">{studio.inferenceError}</span>
      {#if studio.outdatedModel}
        <button
          type="button"
          class="mt-2 block rounded-md border border-destructive/50 px-2.5 py-1 font-medium hover:bg-destructive/10"
          onclick={() => studio.updateOutdatedModel()}
        >
          {i18n.t.workspace.updateModel}
        </button>
      {/if}
      {#if studio.engineOutdatedModel}
        <button
          type="button"
          class="mt-2 block rounded-md border border-destructive/50 px-2.5 py-1 font-medium hover:bg-destructive/10 disabled:opacity-60"
          disabled={studio.upgrading}
          onclick={() => studio.updateEngineForModel()}
        >
          {studio.upgrading ? i18n.t.settings.engineUpdating : i18n.t.workspace.updateEngine}
        </button>
      {/if}
    </p>
  {/if}

  <!-- Unified bottom prompt bar -->
  <form
    onsubmit={handleSubmit}
    class="flex items-end gap-2 rounded-xl border bg-background p-2.5 shadow-2xs"
  >
    <label for="workspace-prompt" class="sr-only">{i18n.t.workspace.promptLabel}</label>
    <textarea
      id="workspace-prompt"
      bind:value={promptDraft}
      onkeydown={handleKeydown}
      rows={2}
      {placeholder}
      class="min-h-[2.75rem] flex-1 resize-none bg-transparent px-2 py-1.5 text-sm outline-none"
    ></textarea>
    {#if studio.generating || studio.nibuxRunning}
      <button
        type="button"
        onclick={() => studio.stopGeneration()}
        class="inline-flex items-center gap-1.5 rounded-lg bg-destructive px-4 py-2 text-sm font-medium text-destructive-foreground hover:opacity-90"
      >
        <Square class="size-4" />
        {i18n.t.workspace.stop}
      </button>
    {:else}
      <button
        type="submit"
        disabled={!promptDraft.trim()}
        class="inline-flex items-center gap-1.5 rounded-lg bg-primary px-4 py-2 text-sm font-medium text-primary-foreground hover:opacity-90 disabled:opacity-40"
      >
        <Send class="size-4" />
        {i18n.t.workspace.send}
      </button>
    {/if}
  </form>

  {#if studio.pendingStartConfirm}
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="confirm-start-title"
      tabindex="-1"
      onkeydown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          handleCancelStart();
        } else if (e.key === "Tab" && cancelStartBtn && confirmStartBtn) {
          if (e.shiftKey && document.activeElement === cancelStartBtn) {
            e.preventDefault();
            confirmStartBtn.focus();
          } else if (!e.shiftKey && document.activeElement === confirmStartBtn) {
            e.preventDefault();
            cancelStartBtn.focus();
          }
        }
      }}
      class="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4"
    >
      <div class="w-full max-w-md rounded-xl border bg-background p-5 shadow-lg">
        <h3 id="confirm-start-title" class="text-base font-semibold">
          Start model before sending?
        </h3>
        <p class="mt-2 text-sm text-muted-foreground">
          {#if studio.serveStatus.state === "running_owned"}
            Currently serving <strong class="text-foreground">{studio.serveStatus.model}</strong>.
            Switching to
          {:else}
            The engine is currently idle. Starting
          {/if}
          <strong class="text-foreground">{studio.pendingStartConfirm.model.name}</strong>
          ({formatModelSize(studio.pendingStartConfirm.model.fileSizeBytes)}) will load it into
          memory before sending your prompt.
        </p>
        <div class="mt-5 flex justify-end gap-2">
          <button
            bind:this={cancelStartBtn}
            type="button"
            onclick={handleCancelStart}
            class="rounded-lg border px-4 py-2 text-sm font-medium hover:bg-muted"
          >
            Cancel
          </button>
          <button
            bind:this={confirmStartBtn}
            type="button"
            onclick={() => void studio.confirmPendingStart()}
            class="rounded-lg bg-primary px-4 py-2 text-sm font-medium text-primary-foreground hover:opacity-90"
          >
            Start &amp; send
          </button>
        </div>
      </div>
    </div>
  {/if}
  <SlowPlanConsentModal
    payload={studio.pendingSlowPlanConsent?.payload ?? null}
    oncancel={handleCancelSlowPlan}
    onaccept={() => void studio.confirmSlowPlanConsent()}
  />
</section>

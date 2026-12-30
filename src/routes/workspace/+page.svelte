<script lang="ts">
  import {
    Download,
    FileText,
    FolderOpen,
    Loader2,
    MessageSquare,
    Paperclip,
    Plus,
    Send,
    Square,
    Terminal,
    X,
  } from "@lucide/svelte";
  import CodeAccessModal from "#lib/components/code-access-modal.svelte";
  import EngineNote from "#lib/components/engine-note.svelte";
  import MediaOptionsPanel from "#lib/components/media-options-panel.svelte";
  import MediaView from "#lib/components/media-view.svelte";
  import ModelPicker from "#lib/components/model-picker.svelte";
  import SlowPlanConsentModal from "#lib/components/slow-plan-consent-modal.svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import { engineLines } from "#lib/services/engine-notes.js";
  import {
    chatInputs,
    kindOfType,
    mediaFileName,
    mediaOptions,
    mediaRoute,
    readAttachment,
  } from "#lib/services/media-options.js";
  import { formatTorchBackendLabel } from "#lib/services/torch-preflight.js";
  import { studio } from "#lib/states/studio.svelte.js";

  let promptDraft = $state("");
  let slowPlanDeclinedNotice = $state(false);
  let chatScrollEl = $state<HTMLDivElement | null>(null);
  // seconds shown while a model loads (the engine reports no load progress of its own)
  let now = $state(Date.now());
  $effect(() => {
    if (studio.modelLoadStartedAt === null) return;
    const timer = setInterval(() => {
      now = Date.now();
    }, 1000);
    return () => clearInterval(timer);
  });
  $effect(() => {
    const chatCount = studio.messages.length;
    const chatLast = chatCount > 0 ? studio.messages[chatCount - 1] : null;
    const codeCount = studio.codeMessages.length;
    const codeLast = codeCount > 0 ? studio.codeMessages[codeCount - 1] : null;
    const _track = `${studio.workspaceMode}:${chatCount}:${chatLast?.content.length ?? 0}:${chatLast?.reasoning?.length ?? 0}:${studio.generating}:${codeCount}:${codeLast?.content.length ?? 0}:${codeLast?.steps?.length ?? 0}:${studio.nibuxRunning}`;
    if (chatScrollEl && _track) {
      chatScrollEl.scrollTop = chatScrollEl.scrollHeight;
    }
  });
  const model = $derived(studio.modelState);
  const loadSeconds = $derived(
    studio.modelLoadStartedAt === null
      ? 0
      : Math.max(0, Math.round((now - studio.modelLoadStartedAt) / 1000)),
  );

  function handleCancelSlowPlan(): void {
    const restored = studio.cancelSlowPlanConsent();
    slowPlanDeclinedNotice = true;
    if (restored && !promptDraft.trim()) {
      promptDraft = restored;
    }
  }

  function handleCancelCodeAccess(): void {
    const restored = studio.cancelCodeAccess();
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

  // what the served model takes, as the engine announces it
  const inChat = $derived(studio.workspaceMode === "chat");
  const codeSupport = $derived(studio.codeTabSupport);
  const codeUnsupportedReason = $derived(
    codeSupport.reason ?? i18n.t.workspace.codeUnsupportedModel,
  );
  const route = $derived(
    mediaRoute(studio.activeCapabilities, studio.selectedModel?.category, studio.mediaDraft),
  );
  const options = $derived(
    inChat ? mediaOptions(studio.activeCapabilities, studio.mediaDraft) : [],
  );
  const attachable = $derived(
    inChat ? chatInputs(studio.activeCapabilities, studio.mediaDraft) : [],
  );
  const canSend = $derived(
    (studio.workspaceMode !== "code" || codeSupport.supported) &&
      (Boolean(promptDraft.trim()) || studio.sendsWithoutText),
  );

  async function handleAttach(input: HTMLInputElement): Promise<void> {
    const picked = [...(input.files ?? [])];
    input.value = "";
    const slug = studio.selectedModel?.slug;
    const conversation = studio.activeConversationId;
    for (const file of picked) {
      const kind = kindOfType(file.type);
      if (!kind || !attachable.includes(kind)) {
        studio.inferenceError = i18n.t.media.wrongFile.replace("{name}", file.name);
        continue;
      }
      try {
        const read = await readAttachment(file, kind);
        // the model or the conversation changed while the file was read: it was picked for the other one
        if (studio.selectedModel?.slug !== slug || studio.activeConversationId !== conversation) {
          return;
        }
        studio.attachments = [...studio.attachments, read];
      } catch (err) {
        studio.inferenceError = err instanceof Error ? err.message : String(err);
      }
    }
  }

  async function send(): Promise<void> {
    if (!canSend || studio.generating || studio.nibuxRunning) return;
    slowPlanDeclinedNotice = false;
    const text = promptDraft.trim();
    promptDraft = "";
    const left = await studio.sendPrompt(text);
    if (!left && !promptDraft.trim()) promptDraft = text;
  }

  const placeholder = $derived.by(() => {
    if (studio.workspaceMode === "code") return i18n.t.workspace.promptPlaceholderCode;
    const { media, workspace } = i18n.t;
    const family = studio.activeCapabilities?.family || studio.selectedModel?.category;
    if (family?.toUpperCase() === "UPSCALER") return media.placeholderUpscaler;
    switch (route) {
      case "images":
        return workspace.promptPlaceholderImage;
      case "videos":
        return media.placeholderVideo;
      case "speech":
        return media.placeholderSpeech;
      case "transcriptions":
        return media.placeholderTranscription;
      default:
        return workspace.promptPlaceholderChat;
    }
  });

  const isStatelessFamily = $derived(
    studio.selectedModel ? !studio.selectedModel.conversational : false,
  );

  function handleSubmit(event: SubmitEvent): void {
    event.preventDefault();
    void send();
  }

  function handleKeydown(event: KeyboardEvent): void {
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      void send();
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

      <!-- Model control: live status pill + explicit Start / Switch & Start / Stop -->
      <span
        role="status"
        data-testid="model-state"
        class="rounded-full px-2.5 py-1 text-xs font-medium {studio.serveStopping
          ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
          : model.state === 'ready'
            ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
            : model.state === 'loading'
              ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
              : model.state === 'error'
                ? 'bg-destructive/15 text-destructive'
                : 'bg-muted text-muted-foreground'}"
      >
        {#if studio.serveStopping}
          {i18n.t.workspace.stopping}…
        {:else if model.state === "loading"}
          {i18n.t.workspace.starting}… {loadSeconds} s
        {:else if model.state === "ready"}
          {studio.serveStatus.state === "running_external"
            ? `${i18n.t.workspace.engineExternal} :${studio.serveStatus.port}`
            : studio.activeServeConfig
              ? `${i18n.t.workspace.running} · ${studio.activeServeConfig.backend}${studio.activeServeConfig.hardwareProfile ? ` · profile: ${studio.activeServeConfig.hardwareProfile}` : ""}`
              : i18n.t.workspace.running}
        {:else if model.state === "error"}
          {i18n.t.workspace.modelError}: {model.reason}
        {:else if model.loaded}
          {i18n.t.workspace.notLoaded}
          · {i18n.t.workspace.modelLoadedOther} {model.loaded}
        {:else}
          {i18n.t.workspace.stopped}
        {/if}
      </span>
      {#if studio.serveStatus.state === "running_owned" && studio.serveStatus.runtimeQuant}
        {@const rq = studio.serveStatus.runtimeQuant}
        <span
          data-testid="runtime-quant-badge"
          class="rounded-full bg-emerald-500/15 px-2.5 py-1 text-xs font-medium text-emerald-700 dark:text-emerald-300"
        >
          {i18n.t.workspace.runtimeQuantBadge
            .replace("{mode}", rq.mode)
            .replace("{savedMb}", rq.savedMb.toFixed(1))
            .replace("{quantTimeS}", rq.quantTimeS.toFixed(2))}
        </span>
      {/if}
      {#if model.state === "loading" || (model.state === "ready" && studio.serveStatus.state === "running_owned")}
        <button
          type="button"
          data-testid="model-stop-btn"
          disabled={studio.serveStopping}
          onclick={() => studio.stopModel()}
          class="rounded-md border border-destructive/40 px-2.5 py-1 text-xs font-medium text-destructive hover:bg-destructive/10 disabled:opacity-40"
        >
          {i18n.t.workspace.stopModel}
        </button>
      {:else if model.state !== "ready"}
        <button
          type="button"
          data-testid="model-start-btn"
          onclick={() => studio.startModel()}
          disabled={studio.serveStopping || !studio.selectedModel?.installed}
          class="rounded-md bg-primary px-2.5 py-1 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-40"
        >
          {model.state === "unloaded" && model.loaded
            ? i18n.t.workspace.switchAndStart
            : i18n.t.workspace.start}
        </button>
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
      aria-label={i18n.t.workspace.workspaceModeLabel}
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
        data-testid="code-tab-btn"
        aria-selected={studio.workspaceMode === "code"}
        aria-disabled={!codeSupport.supported}
        disabled={!codeSupport.supported && studio.workspaceMode !== "code"}
        title={!codeSupport.supported ? codeUnsupportedReason : undefined}
        onclick={() => {
          if (codeSupport.supported) {
            studio.workspaceMode = "code";
          }
        }}
        class="inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-semibold transition {studio.workspaceMode === 'code'
          ? 'bg-background text-foreground shadow-2xs'
          : 'text-muted-foreground hover:text-foreground'} {!codeSupport.supported
          ? 'cursor-not-allowed opacity-45'
          : ''}"
      >
        <Terminal class="size-3.5" />
        {i18n.t.workspace.codeTab}
      </button>
    </div>
  </div>

  {#if studio.backendSwitchedNotice}
    <div
      role="status"
      data-testid="backend-switched-notice"
      class="flex items-center justify-between gap-2 rounded-lg border border-sky-500/40 bg-sky-500/10 px-3 py-2 text-xs text-sky-950 dark:text-sky-100"
    >
      <span>{studio.backendSwitchedNotice}</span>
      <button
        type="button"
        onclick={() => studio.dismissBackendSwitchedNotice()}
        class="rounded border px-2 py-0.5 text-[11px] hover:bg-background/60"
      >
        {i18n.t.workspace.torchPreflightDismiss}
      </button>
    </div>
  {/if}

  {#if studio.torchPreflightIssue}
    {@const issue = studio.torchPreflightIssue}
    {@const backendFlag = formatTorchBackendLabel(studio.settings.backend)}
    <div
      role="alert"
      data-testid="torch-preflight-alert"
      class="rounded-lg border border-amber-500/50 bg-amber-500/10 p-3 text-xs text-amber-950 dark:text-amber-100"
    >
      <div class="flex items-start justify-between gap-3">
        <div class="space-y-1.5">
          <p class="font-semibold">
            {i18n.t.workspace.torchPreflightTitle.replace("{backend}", backendFlag)}
          </p>
          <p>
            {#if issue.installed}
              {i18n.t.workspace.torchPreflightMismatch
                .replace("{installed}", issue.installed)
                .replace("{expected}", issue.expected ?? "")
                .replace("{backend}", backendFlag)}
            {:else}
              {i18n.t.workspace.torchPreflightMissingUnknownExpected.replace("{backend}", backendFlag)}
            {/if}
          </p>
          <div class="flex flex-wrap items-center gap-2 pt-1">
            {#if issue.tritonAvailable}
              <button
                type="button"
                data-testid="torch-preflight-switch-triton"
                onclick={() => studio.switchToTritonAndServe(studio.selectedModel)}
                class="rounded-md bg-primary px-2.5 py-1 text-xs font-medium text-primary-foreground hover:opacity-90"
              >
                {i18n.t.workspace.torchPreflightSwitchTriton}
              </button>
            {/if}
            <button
              type="button"
              data-testid="torch-preflight-install-pytorch"
              disabled={studio.installingPyTorch || studio.upgrading}
              onclick={() => void studio.installPyTorchBranch()}
              class="rounded-md border border-amber-700/40 bg-background px-2.5 py-1 text-xs font-medium text-foreground hover:bg-accent disabled:opacity-50"
            >
              {studio.installingPyTorch
                ? i18n.t.workspace.torchPreflightInstallingPyTorch
                : i18n.t.workspace.torchPreflightInstallPyTorch}
            </button>
          </div>
        </div>
        <button
          type="button"
          onclick={() => studio.dismissTorchPreflight()}
          class="rounded border px-2 py-0.5 text-[11px] hover:bg-background/60"
        >
          {i18n.t.workspace.torchPreflightDismiss}
        </button>
      </div>
    </div>
  {/if}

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
  <div bind:this={chatScrollEl} class="flex-1 overflow-y-auto rounded-xl border bg-muted/15 p-4">
    {#if studio.workspaceMode === "code"}
      <!-- Code Tab: multi-turn conversational coding chat (zero raw JSON output) -->
      <div class="space-y-4">
        <div
          class="flex flex-wrap items-center justify-between gap-2 rounded-lg border bg-background p-3 text-xs"
        >
          <div class="flex flex-wrap items-center gap-2">
            <Terminal class="size-4 text-primary" />
            <span class="font-medium">{i18n.t.workspace.codeAgentBanner}</span>
            {#if studio.codeSessionPath}
              <span
                data-testid="code-session-badge"
                class="rounded-full bg-emerald-500/15 px-2 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300"
              >
                {i18n.t.workspace.codeSessionActive}
              </span>
            {/if}
          </div>
          <div class="flex items-center gap-2">
            <span
              class="rounded-full px-2 py-0.5 font-medium {studio.nibuxRunning
                ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                : 'bg-muted text-muted-foreground'}"
            >
              {studio.nibuxRunning ? i18n.t.workspace.nibuxRunning : i18n.t.workspace.nibuxIdle}
            </span>
            <button
              type="button"
              data-testid="code-new-session-btn"
              disabled={studio.nibuxRunning ||
                (studio.codeMessages.length === 0 && !studio.codeSessionPath)}
              onclick={() => studio.newCodeSession()}
              class="inline-flex items-center gap-1 rounded-md border px-2 py-1 text-xs font-medium hover:bg-accent disabled:cursor-not-allowed disabled:opacity-45"
            >
              <Plus class="size-3" />
              {i18n.t.workspace.codeNewSession}
            </button>
          </div>
        </div>

        {#if !codeSupport.supported}
          <div
            role="alert"
            data-testid="code-unsupported-banner"
            class="rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-xs text-amber-900 dark:text-amber-200"
          >
            {codeUnsupportedReason}
          </div>
        {/if}

        {#if !studio.nibuxStatus.available}
          <div
            class="flex flex-wrap items-center gap-3 rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-xs text-amber-800 dark:text-amber-200"
          >
            <p class="min-w-0 flex-1">{i18n.t.workspace.nibuxMissing}</p>
            <button
              type="button"
              class="rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50"
              onclick={() => studio.installNbxCode()}
              disabled={studio.nibuxInstalling}
            >
              {studio.nibuxInstalling ? i18n.t.workspace.nibuxInstalling : i18n.t.workspace.nibuxInstall}
            </button>
          </div>
          {#if studio.nibuxInstallError}
            <p
              role="alert"
              class="whitespace-pre-wrap rounded-md border border-destructive/50 bg-destructive/10 p-2.5 text-xs text-destructive"
            >
              {studio.nibuxInstallError}
            </p>
          {/if}
        {/if}

        <div data-testid="code-chat-thread" class="space-y-4">
          {#if studio.codeMessages.length === 0}
            <div
              class="flex min-h-64 flex-col items-center justify-center text-center text-muted-foreground"
            >
              <h1 class="text-xl font-semibold text-foreground">{i18n.t.workspace.codeTab}</h1>
              <p class="mt-1 max-w-md text-sm">
                {i18n.t.workspace.codeEmptyHint}
              </p>
            </div>
          {:else}
            {#each studio.codeMessages as msg (msg.id)}
              <article
                data-testid={msg.role === "user" ? "code-msg-user" : "code-msg-assistant"}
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

                {#if msg.steps && msg.steps.length > 0}
                  <div class="mb-2.5 space-y-1.5">
                    {#each msg.steps as step (step.id)}
                      <details
                        data-testid="code-tool-step"
                        class="rounded-lg border bg-muted/30 px-3 py-2 text-xs"
                      >
                        <summary
                          class="flex cursor-pointer list-none items-center justify-between gap-2"
                        >
                          <span class="font-medium text-foreground">{step.title}</span>
                          <span
                            class="shrink-0 rounded-full px-2 py-0.5 text-[11px] font-medium {step.status === 'done'
                              ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                              : step.status === 'refused'
                                ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                                : step.status === 'error'
                                  ? 'bg-destructive/15 text-destructive'
                                  : 'bg-sky-500/15 text-sky-700 dark:text-sky-300'}"
                          >
                            {step.status === "done"
                              ? i18n.t.workspace.codeToolStepDone
                              : step.status === "refused"
                                ? i18n.t.workspace.codeToolStepRefused
                                : step.status === "error"
                                  ? i18n.t.workspace.codeToolStepError
                                  : i18n.t.workspace.codeToolStepRunning}
                          </span>
                        </summary>
                        <div class="mt-2 space-y-1.5 border-t pt-2 text-muted-foreground">
                          {#if step.planSteps && step.planSteps.length > 0}
                            <ul class="space-y-1">
                              {#each step.planSteps as item, idx (idx)}
                                <li class="flex items-start gap-2">
                                  <span class="font-mono text-[11px]">
                                    {item.status === "done"
                                      ? "[x]"
                                      : item.status === "in_progress"
                                        ? "[~]"
                                        : "[ ]"}
                                  </span>
                                  <span
                                    class={item.status === "done"
                                      ? "line-through opacity-75"
                                      : "text-foreground"}
                                  >
                                    {item.text}
                                  </span>
                                </li>
                              {/each}
                            </ul>
                          {/if}
                          {#if step.details}
                            <p class="whitespace-pre-wrap break-words text-[11px]">
                              {step.details}
                            </p>
                          {/if}
                          {#if step.statusReason}
                            <p class="text-[11px] text-amber-700 dark:text-amber-300">
                              {step.statusReason}
                            </p>
                          {/if}
                          {#if step.output}
                            <pre
                              class="max-h-48 overflow-auto whitespace-pre-wrap break-words rounded bg-muted/60 p-2 font-mono text-[11px] text-foreground"
                            >{step.output}</pre>
                          {/if}
                        </div>
                      </details>
                    {/each}
                  </div>
                {/if}

                {#if msg.content}
                  <div class="whitespace-pre-wrap break-words text-sm leading-relaxed">
                    {msg.content}
                  </div>
                {:else if msg.role === "assistant" && msg.status === "running"}
                  <div class="flex items-center gap-2 text-xs text-muted-foreground">
                    <Loader2 class="size-3.5 animate-spin text-primary" />
                    <span>{i18n.t.workspace.nibuxRunning}</span>
                  </div>
                {/if}

                {#if msg.warnings && msg.warnings.length > 0}
                  <div
                    role="alert"
                    class="mt-2.5 space-y-1 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive"
                  >
                    {#each msg.warnings as warning, idx (idx)}
                      <p class="whitespace-pre-wrap break-words">{warning}</p>
                    {/each}
                  </div>
                {/if}
              </article>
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

              {#each msg.attachments ?? [] as file, index (index)}
                <figure class="mb-2 space-y-1">
                  <MediaView kind={file.kind} src={file.dataUrl} label={file.name} />
                  <figcaption class="truncate text-xs text-muted-foreground" dir="ltr">
                    {file.name}
                  </figcaption>
                </figure>
              {/each}

              {#if !msg.mediaDataUrl || msg.spokenReply}
                <div class="whitespace-pre-wrap break-words text-sm leading-relaxed">
                  {msg.content}
                </div>
              {/if}
              {#if msg.mediaDataUrl}
                <div class="space-y-2" class:mt-2={msg.spokenReply}>
                  <MediaView
                    kind={kindOfType(msg.mediaMime) ?? "image"}
                    src={msg.mediaDataUrl}
                    label={msg.spokenReply ? i18n.t.media.labels.reply_aloud : msg.content}
                  />
                  <div
                    class="flex items-center justify-between gap-2 text-xs text-muted-foreground"
                  >
                    <span class="truncate font-mono">{msg.mediaPath ?? ""}</span>
                    <a
                      href={msg.mediaDataUrl}
                      download={mediaFileName(msg.id, msg.mediaPath, msg.mediaMime)}
                      class="inline-flex items-center gap-1 rounded-md border bg-background px-2.5 py-1 font-medium text-foreground hover:bg-accent"
                    >
                      <Download class="size-3.5" />
                      {i18n.t.workspace.downloadAsset}
                    </a>
                  </div>
                </div>
              {/if}
            </article>
            {#each engineLines(msg, i18n.t.workspace) as line (line.label)}
              <EngineNote label={line.label} detail={line.detail} />
            {/each}
          {/each}
          {#if studio.generating && !studio.sendLoading && route !== null}
            <div
              role="status"
              data-testid="media-generating-indicator"
              class="flex items-center gap-2 rounded-xl border bg-background px-4 py-3 text-xs text-muted-foreground"
            >
              <Loader2 class="size-4 animate-spin text-primary" />
              <span>
                {route === "speech" ? i18n.t.workspace.speechPending : i18n.t.workspace.mediaPending}
              </span>
            </div>
          {/if}
        </div>
      {/if}
    {/if}
  </div>

  {#if model.state === "loading" && studio.modelLoadDetail}
    <p class="px-1 font-mono text-xs break-all text-muted-foreground" dir="ltr">
      {studio.modelLoadDetail}
    </p>
  {/if}

  {#if studio.modelLoadLine}
    {@const line = studio.modelLoadLine}
    <p
      role="status"
      data-testid="model-load-line"
      class="flex items-center gap-2 px-1 text-xs {line.phase === 'error'
        ? 'text-destructive'
        : 'text-muted-foreground'}"
    >
      {#if line.phase === "loading"}
        {#if line.replaced}
          {i18n.t.workspace.unloadingLine} {line.replaced} ·
        {/if}
        {i18n.t.workspace.loadingLine} {line.model}… {loadSeconds} s
      {:else if line.phase === "ready"}
        {line.model}
        - {i18n.t.workspace.running}
      {:else}
        {`${line.model} - ${i18n.t.workspace.modelError}${line.reason ? `: ${line.reason}` : ""}`}
      {/if}
    </p>
  {/if}

  {#if slowPlanDeclinedNotice}
    <p
      role="status"
      data-testid="slow-plan-declined-hint"
      class="flex items-center justify-between gap-2 rounded-md border bg-muted/40 px-3 py-2 text-xs text-muted-foreground"
    >
      <span>{i18n.t.slowPlanModal.settingsHint}</span>
      <button
        type="button"
        onclick={() => {
          slowPlanDeclinedNotice = false;
        }}
        class="rounded border px-2 py-0.5 text-[11px] hover:bg-background"
      >
        {i18n.t.workspace.torchPreflightDismiss}
      </button>
    </p>
  {/if}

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
  {#if studio.activeCapabilities?.controls.negativePrompt}
    <div class="flex items-center gap-2 rounded-lg border bg-muted/20 px-3 py-1.5">
      <label
        for="workspace-negative-prompt"
        class="shrink-0 text-xs font-medium text-muted-foreground"
      >
        {i18n.t.workspace.negativePromptLabel}
      </label>
      <input
        id="workspace-negative-prompt"
        data-testid="negative-prompt-input"
        type="text"
        bind:value={studio.negativePrompt}
        placeholder={i18n.t.workspace.negativePromptPlaceholder}
        class="flex-1 bg-transparent text-xs outline-none"
      >
    </div>
  {/if}
  {#if inChat && options.length > 0}
    <MediaOptionsPanel
      {options}
      owner={studio.selectedModel?.slug}
      draft={studio.mediaDraft}
      onchange={(key, value) => studio.setMediaOption(key, value)}
      onerror={(message) => {
        studio.inferenceError = message;
      }}
    />
  {:else if inChat && route && !studio.activeCapabilities}
    <p class="px-1 text-xs text-muted-foreground" data-testid="media-start-hint">
      {i18n.t.media.startHint}
    </p>
  {/if}
  {#if attachable.length > 0 && studio.attachments.length > 0}
    <ul class="flex flex-wrap gap-2" data-testid="attachments">
      {#each studio.attachments as file, index (index)}
        <li class="flex max-w-60 items-center gap-1.5 rounded-md border bg-muted/40 p-1.5 text-xs">
          {#if file.kind === "image"}
            <img src={file.dataUrl} alt="" class="size-8 rounded object-cover">
          {/if}
          <span class="truncate" dir="ltr">{file.name}</span>
          <button
            type="button"
            aria-label={`${i18n.t.media.remove} ${file.name}`}
            onclick={() => {
              studio.attachments = studio.attachments.filter((_, at) => at !== index);
            }}
          >
            <X class="size-3.5" />
          </button>
        </li>
      {/each}
    </ul>
  {/if}
  <form
    onsubmit={handleSubmit}
    class="flex items-end gap-2 rounded-xl border bg-background p-2.5 shadow-2xs"
  >
    {#if inChat && !route}
      {#if attachable.length > 0}
        <label
          class="cursor-pointer rounded-lg border p-2 text-muted-foreground focus-within:ring-2 hover:bg-muted"
          title={i18n.t.media.attach}
        >
          <Paperclip class="size-4" />
          <span class="sr-only">{i18n.t.media.attach}</span>
          <input
            type="file"
            multiple
            class="sr-only"
            data-testid="attach-input"
            accept={attachable.map((kind) => `${kind}/*`).join(",")}
            onchange={(event) => void handleAttach(event.currentTarget)}
          >
        </label>
      {:else}
        <button
          type="button"
          disabled
          data-testid="attach-disabled-btn"
          title={i18n.t.media.attachUnsupported}
          aria-label={i18n.t.media.attachUnsupported}
          class="cursor-not-allowed rounded-lg border p-2 text-muted-foreground opacity-45"
        >
          <Paperclip class="size-4" />
        </button>
      {/if}
    {/if}
    <label for="workspace-prompt" class="sr-only">{i18n.t.workspace.promptLabel}</label>
    <textarea
      id="workspace-prompt"
      bind:value={promptDraft}
      onkeydown={handleKeydown}
      rows={2}
      {placeholder}
      class="min-h-[2.75rem] flex-1 resize-none bg-transparent px-2 py-1.5 text-sm outline-none"
    ></textarea>
    {#if !route && studio.activeCapabilities?.controls.thinking.supported}
      <button
        type="button"
        data-testid="thinking-toggle"
        aria-pressed={studio.effectiveThinking}
        onclick={() => studio.toggleThinking()}
        class="rounded-lg border px-2.5 py-2 text-xs font-medium transition {studio.effectiveThinking
          ? 'border-primary/40 bg-primary/10 text-primary'
          : 'text-muted-foreground hover:bg-muted'}"
      >
        {studio.effectiveThinking ? i18n.t.workspace.thinkingOn : i18n.t.workspace.thinkingOff}
      </button>
    {/if}
    {#if (studio.generating || studio.nibuxRunning) && !studio.sendLoading}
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
        disabled={!canSend || studio.sendLoading}
        class="inline-flex items-center gap-1.5 rounded-lg bg-primary px-4 py-2 text-sm font-medium text-primary-foreground hover:opacity-90 disabled:opacity-40"
      >
        <Send class="size-4" />
        {i18n.t.workspace.send}
      </button>
    {/if}
  </form>

  <CodeAccessModal
    request={studio.pendingCodeAccess}
    oncancel={handleCancelCodeAccess}
    onaccept={(access) => void studio.confirmCodeAccess(access)}
  />

  <SlowPlanConsentModal
    payload={studio.pendingSlowPlanConsent?.payload ?? null}
    oncancel={handleCancelSlowPlan}
    onaccept={() => void studio.confirmSlowPlanConsent()}
  />
</section>

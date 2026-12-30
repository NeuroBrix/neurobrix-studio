import { i18n } from "#lib/i18n/index.svelte.js";
import { adoptCompaction, chatPayload } from "#lib/services/chat-history.js";
import {
  CODE_ACCESS_SETTINGS,
  type CodeAccess,
  type CodeAccessGrant,
  type CodeAccessRequest,
  refusedTool,
} from "#lib/services/code-access.js";
import { type EngineAvailability, getEngineAvailability } from "#lib/services/engine-discovery.js";
import {
  buildMediaRequest,
  buildSpokenReply,
  chatInputs,
  goesWithoutText,
  MediaInputError,
  mediaLabel,
  mediaOptions,
  mediaRoute,
  type OptionDraft,
  sentFiles,
} from "#lib/services/media-options.js";
import {
  type Attachment,
  type AuthStatus,
  type CatalogModel,
  type CodeChatMessage,
  type CodeToolStep,
  type ContainerFit,
  type ConversationRecord,
  type ConversationSummary,
  cancelHubImport,
  cancelHubSignIn,
  cancelInference,
  checkAndDownloadStudioUpdate,
  checkCodeTabSupport,
  checkEngineRelease,
  cleanNibuxStderrLine,
  type DaemonChannelIssue,
  DEFAULT_SETTINGS,
  deleteHistoryItem,
  fetchCatalog,
  formatNibuxLine,
  formatUserError,
  generateMedia,
  getAuthStatus,
  getNibuxStatus,
  getServeStatus,
  importHubModel,
  installDownloadedStudioUpdate,
  installNbxCode,
  isNativeRuntime,
  listHistory,
  listProjects,
  loadHistoryItem,
  loadSettings,
  type MediaRoute,
  type ModelCapabilities,
  type ModelCatalog,
  type ModelPlanPreview,
  type NibuxAvailability,
  OUTDATED_CONTAINER_REFUSAL,
  type PlanUnavailableReason,
  type ProjectMemory,
  type ProjectRecord,
  parseNibuxStreamEvent,
  previewModelPlan,
  type ReleaseCheck,
  readProjectMemory,
  runNibuxTask,
  type ServeStatus,
  type SlowPlanConsentPayload,
  SlowPlanConsentRequiredError,
  STUDIO_MANUAL_DOWNLOAD_URL,
  type StoredMessage,
  type StudioSettings,
  type StudioUpdateOutcome,
  saveHistoryItem,
  saveProject,
  saveSettings,
  signInWithHub,
  signOutFromHub,
  startServe,
  stopNibuxTask,
  stopServe,
  streamChat,
  type UpgradeOutcome,
  upgradeEngine,
  writeProjectInstructions,
} from "#lib/services/studio.js";
import {
  checkTorchPreflight,
  parseTorchMismatchFromDiagnostics,
  type TorchPreflightIssue,
} from "#lib/services/torch-preflight.js";
import { decideMaintenance, installedEngineVersion } from "./engine-maintenance.js";

/** The start-up engine install/update, as the notice shows it. */
export type EngineMaintenanceNotice =
  | { phase: "installing" | "updating" | "installingPython" | "settingUp" | "deferred" }
  | { phase: "done"; message: string }
  | { phase: "failed"; message: string; diagnostics?: string; fullLog?: string };

export interface NibuxLogLine {
  id: string;
  stream: "stdout" | "stderr" | "system";
  text: string;
}

export interface PendingSlowPlanConsent {
  payload: SlowPlanConsentPayload;
  prompt: string;
  retry: () => Promise<void>;
}

const UNSUPPORTED_WORKSPACE_CATEGORIES = new Set(["EMBEDDING"]);
/** How often a loading engine is asked where it is. */
const LOADING_POLL_MS = 2000;
const MAX_DOWNLOAD_LOGS = 80;
const MAX_NIBUX_LOGS = 500;
const ACTIVE_PROJECT_STORAGE_KEY = "neurobrix.studio.activeProjectId.v1";

function readSavedProjectId(): string | null {
  if (typeof localStorage === "undefined") return null;
  try {
    const val = localStorage.getItem(ACTIVE_PROJECT_STORAGE_KEY);
    return val?.trim() ? val.trim() : null;
  } catch {
    return null;
  }
}

function writeSavedProjectId(projectId: string | null): void {
  if (typeof localStorage === "undefined") return;
  try {
    if (projectId) {
      localStorage.setItem(ACTIVE_PROJECT_STORAGE_KEY, projectId);
    } else {
      localStorage.removeItem(ACTIVE_PROJECT_STORAGE_KEY);
    }
  } catch {
    // Ignore storage errors in restricted webviews.
  }
}

export function isWorkspaceSupportedCategory(category: string): boolean {
  return !UNSUPPORTED_WORKSPACE_CATEGORIES.has(category.trim().toUpperCase());
}

function makeId(prefix: string): string {
  return `${prefix}_${Date.now()}_${Math.random().toString(36).slice(2, 8)}`;
}

function applyThemeToDocument(theme: string): void {
  if (typeof document === "undefined") return;
  const prefersDark =
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-color-scheme: dark)").matches;
  const isDark = theme === "dark" || (theme === "system" && prefersDark);
  document.documentElement.classList.toggle("dark", isDark);
}

/** The selected model's state beside the selector. */
export type ModelState =
  | { state: "unloaded"; loaded?: string }
  | { state: "loading" }
  | { state: "ready" }
  | { state: "error"; reason: string };

/** The conversation's line while a send loads its model. */
export interface ModelLoadLine {
  model: string;
  replaced?: string;
  phase: "loading" | "ready" | "error";
  reason?: string;
}

export class StudioState {
  initialized = $state(false);
  settings = $state<StudioSettings>({ ...DEFAULT_SETTINGS });
  engineAvailability = $state.raw<EngineAvailability>({ state: "absent" });

  // Enterprise Hub Authentication (RFC 8252 PKCE)
  authStatus = $state.raw<AuthStatus>({ state: "signed_out" });
  authChecking = $state(true);
  authSigningIn = $state(false);
  authError = $state<string | null>(null);
  isAuthGateActive = $derived(
    !(import.meta.env.DEV && import.meta.env.VITE_STUDIO_DEMO_AUTH === "1") &&
      isNativeRuntime() &&
      !this.authChecking &&
      this.authStatus.state !== "signed_in",
  );
  catalog = $state.raw<ModelCatalog>({
    families: [],
    totalModels: 0,
    hubReachable: false,
  });
  catalogLoading = $state(false);

  serveStatus = $state.raw<ServeStatus>({ state: "stopped", port: DEFAULT_SETTINGS.servePort });
  serveStarting = $state(false);
  serveStopping = $state(false);
  torchPreflightIssue = $state.raw<TorchPreflightIssue | null>(null);
  backendSwitchedNotice = $state<string | null>(null);
  activeServeConfig = $state<{
    backend: StudioSettings["backend"];
    hardwareProfile: string;
  } | null>(null);
  private servePromise: Promise<void> | null = null;
  private serveStatusSeq = 0;
  private projectMemorySeq = 0;

  selectedModel = $state.raw<CatalogModel | null>(null);
  workspaceMode = $state<"chat" | "code">("chat");

  /** The one line the conversation shows while a send loads (or switches to) its model. */
  modelLoadLine = $state.raw<ModelLoadLine | null>(null);
  /** When the current load started (the Loading state shows the seconds since). */
  modelLoadStartedAt = $state<number | null>(null);

  // Slow-plan consent modal state (HTTP 409 slow_plan_consent_required)
  pendingSlowPlanConsent = $state.raw<PendingSlowPlanConsent | null>(null);
  /** The Code task waiting for the person's answer on what it may do. */
  pendingCodeAccess = $state.raw<CodeAccessRequest | null>(null);
  /** The last line a loading engine wrote. */
  modelLoadDetail = $state<string | null>(null);

  // Hub download confirmation modal state
  pendingDownloadModel = $state.raw<CatalogModel | null>(null);
  downloadPlanLoading = $state(false);
  downloadPlan = $state.raw<ModelPlanPreview | null>(null);
  downloadPlanDaemonNote = $state.raw<DaemonChannelIssue | null>(null);
  downloadPlanUnavailableReason = $state.raw<PlanUnavailableReason | string | null>(null);
  private downloadPlanSeq = 0;
  downloading = $state(false);
  /** A send is loading its model inline: Send stays disabled (never Stop) until it is ready. */
  sendLoading = $state(false);
  /** The person stopped the last download; what was downloaded is kept for the next one. */
  downloadCancelled = $state(false);
  /** The dialog was closed while downloading: it closes once the download has stopped. */
  private closeAfterCancel = false;
  downloadLogs = $state<string[]>([]);
  private downloadStreamLastIdx: Partial<Record<"stdout" | "stderr", number>> = {};
  downloadError = $state<string | null>(null);
  downloadSuccess = $state(false);

  // Conversation / generation state
  activeConversationId = $state<string>(makeId("conv"));
  messages = $state<StoredMessage[]>([]);
  generating = $state(false);
  inferenceError = $state<string | null>(null);

  // History & Projects
  history = $state.raw<ConversationSummary[]>([]);
  projects = $state.raw<ProjectRecord[]>([]);
  activeProjectId = $state<string | null>(null);
  activeProjectMemory = $state.raw<ProjectMemory | null>(null);

  // Release & Updater
  releaseCheck = $state.raw<ReleaseCheck | null>(null);
  /** The last answer of the Studio update check: a downloaded update or the manual link. */
  studioUpdate = $state.raw<StudioUpdateOutcome | null>(null);
  /** "Later": the banner hides for this session; Settings > App Information keeps the install. */
  studioUpdateDismissed = $state(false);
  studioUpdateInstalling = $state(false);
  studioUpdateError = $state<string | null>(null);
  upgrading = $state(false);
  installingPyTorch = $state(false);
  engineMaintenance = $state.raw<EngineMaintenanceNotice | null>(null);
  private upgradePromise: Promise<void> | null = null;
  private maintenanceDeferred = false;
  upgradeOutcome = $state.raw<UpgradeOutcome | null>(null);

  // nibux (Code tab)
  nibuxStatus = $state.raw<NibuxAvailability>({ available: false });
  /** NBX Code is being installed from the Code panel. */
  nibuxInstalling = $state(false);
  /** Why the last NBX Code install failed, with the tail of its output. */
  nibuxInstallError = $state<string | null>(null);
  nibuxTaskId = $state<string | null>(null);
  nibuxRunning = $state(false);
  nibuxLogs = $state<NibuxLogLine[]>([]);
  codeMessages = $state<CodeChatMessage[]>([]);
  codeSessionPath = $state<string | null>(null);
  private nibuxStreamLastId: Partial<Record<"stdout" | "stderr", string>> = {};

  // Capability-driven per-session inference controls (/v1/capabilities)
  enableThinking = $state<boolean | null>(null);
  negativePrompt = $state("");
  /** The files the next chat message carries. */
  attachments = $state.raw<Attachment[]>([]);
  /** The options the user set for the served model's route, by the engine's names. */
  mediaDraft = $state.raw<OptionDraft>({});

  activeCapabilities = $derived.by((): ModelCapabilities | null => {
    if (
      this.serveStatus.state === "running_owned" ||
      this.serveStatus.state === "running_external"
    ) {
      return this.serveStatus.capabilities ?? null;
    }
    return null;
  });

  codeTabSupport = $derived.by(() =>
    checkCodeTabSupport(this.selectedModel, this.activeCapabilities),
  );

  effectiveThinking = $derived.by((): boolean => {
    if (this.enableThinking !== null) return this.enableThinking;
    return this.activeCapabilities?.controls?.thinking?.default ?? true;
  });

  toggleThinking(): void {
    this.enableThinking = !this.effectiveThinking;
  }

  activeBaseUrl = $derived.by(() => {
    if (
      this.serveStatus.state === "running_owned" ||
      this.serveStatus.state === "running_external"
    ) {
      return this.serveStatus.baseUrl;
    }
    return `http://127.0.0.1:${this.settings.servePort}/v1`;
  });

  async init(): Promise<void> {
    if (this.initialized) return;
    this.initialized = true;
    const loaded = await loadSettings();
    this.settings = loaded;
    i18n.setLocale(loaded.locale);
    applyThemeToDocument(loaded.theme);

    // Only the catalog waits for the serve status: its first pick follows the model the engine
    // already serves. The other reads start with the probe.
    const serveRead = this.refreshServeStatus();
    await Promise.all([
      this.refreshAuthStatus(),
      serveRead,
      serveRead.catch(() => undefined).then(() => this.refreshCatalog()),
      this.refreshHistory(),
      this.refreshProjects(),
      this.refreshNibuxStatus(),
    ]);
    // In the background: the window stays usable while the engine installs.
    void this.maintainEngine();
    if (this.settings.autoCheckUpdates) {
      void this.checkStudioUpdates();
    }
  }

  /**
   * In the background: a newer Studio is downloaded and verified, never installed here.
   * A check that could not reach either source says so with the manual link; only the
   * Store build, whose updates come from the Store, shows nothing.
   */
  async checkStudioUpdates(): Promise<void> {
    const result = await checkAndDownloadStudioUpdate();
    if (
      result?.status === "ready_to_install" ||
      result?.status === "fallback_manual" ||
      result?.status === "check_failed"
    ) {
      this.studioUpdate = result;
    } else if (result?.status === "up_to_date") {
      this.studioUpdate = null;
    }
  }

  dismissStudioUpdate(): void {
    this.studioUpdateDismissed = true;
  }

  /** What keeps "Restart & Install" disabled: an install would cut this work short. */
  get studioUpdateBlocker():
    | "generation"
    | "codeTask"
    | "import"
    | "engineInstall"
    | "modelStart"
    | null {
    if (this.generating) return "generation";
    if (this.nibuxRunning) return "codeTask";
    if (this.downloading) return "import";
    if (this.upgrading || this.nibuxInstalling) return "engineInstall";
    if (this.serveStarting) return "modelStart";
    return null;
  }

  /** "Restart & Install". A refusal or a failed step leaves the manual download link shown. */
  async installStudioUpdate(): Promise<void> {
    if (this.studioUpdate?.status !== "ready_to_install") return;
    if (this.studioUpdateInstalling || this.studioUpdateBlocker !== null) return;
    this.studioUpdateInstalling = true;
    this.studioUpdateError = null;
    try {
      await installDownloadedStudioUpdate();
    } catch (err: unknown) {
      this.studioUpdateError = formatUserError(err);
      this.studioUpdate = {
        status: "fallback_manual",
        version: this.studioUpdate.version,
        download_url: STUDIO_MANUAL_DOWNLOAD_URL,
        reason: this.studioUpdateError,
      };
      this.studioUpdateDismissed = false;
    } finally {
      this.studioUpdateInstalling = false;
    }
  }

  async installPyTorchBranch(): Promise<void> {
    if (this.installingPyTorch) return;
    this.installingPyTorch = true;
    this.inferenceError = null;
    try {
      await this.runEngineUpgrade("pytorch");
      if (isNativeRuntime()) {
        const refreshed = await getEngineAvailability();
        this.engineAvailability = refreshed;
        if (!checkTorchPreflight(this.settings.backend, refreshed)) {
          this.torchPreflightIssue = null;
        }
      }
    } catch (err: unknown) {
      this.inferenceError = formatUserError(err);
    } finally {
      this.installingPyTorch = false;
    }
  }

  async restartLoadedModel(): Promise<void> {
    if (this.serveStatus.state !== "running_owned") return;
    const loadedSlug = this.serveStatus.model;
    const target =
      this.catalog.families.flatMap((g) => g.models).find((m) => m.slug === loadedSlug) ??
      this.selectedModel;
    await this.stopModel();
    if (target?.installed) {
      await this.startModel(target);
    }
  }

  async refreshAuthStatus(): Promise<void> {
    this.authChecking = true;
    try {
      this.authStatus = await getAuthStatus();
    } finally {
      this.authChecking = false;
    }
  }

  async signIn(mode: "login" | "register" = "login"): Promise<void> {
    if (this.authSigningIn) return;
    this.authSigningIn = true;
    this.authError = null;
    try {
      this.authStatus = await signInWithHub(mode);
    } catch (err: unknown) {
      this.authError = err instanceof Error ? err.message : String(err);
    } finally {
      this.authSigningIn = false;
    }
  }

  async cancelSignIn(): Promise<void> {
    await cancelHubSignIn();
    this.authSigningIn = false;
  }

  async signOut(): Promise<void> {
    this.authError = null;
    try {
      const next = await signOutFromHub();
      this.authStatus = next;
      if (next.state === "signed_out" && next.warning) {
        this.authError = next.warning;
      }
    } catch (err: unknown) {
      this.authError = err instanceof Error ? err.message : String(err);
    }
  }

  async updateSettings(next: StudioSettings): Promise<void> {
    if (next.backend !== this.settings.backend) {
      this.torchPreflightIssue = null;
    }
    this.settings = { ...next };
    i18n.setLocale(next.locale);
    applyThemeToDocument(next.theme);
    await saveSettings(this.settings);
  }

  async refreshCatalog(): Promise<void> {
    this.catalogLoading = true;
    try {
      this.catalog = await fetchCatalog();
      if (!this.selectedModel) {
        const installedSupported = this.catalog.families
          .filter((group) => isWorkspaceSupportedCategory(group.id))
          .flatMap((group) => group.models)
          .filter((m) => m.installed && isWorkspaceSupportedCategory(m.category));
        if (installedSupported.length > 0) {
          installedSupported.sort(
            (a, b) =>
              (a.fileSizeBytes ?? Number.MAX_SAFE_INTEGER) -
              (b.fileSizeBytes ?? Number.MAX_SAFE_INTEGER),
          );
          // A model the engine already serves is the selection; the smallest installed one is
          // the pick only when nothing is served.
          const served =
            this.serveStatus.state === "running_owned"
              ? [this.serveStatus.model]
              : this.serveStatus.state === "running_external"
                ? this.serveStatus.models
                : [];
          this.selectedModel =
            installedSupported.find((m) => served.includes(m.slug)) ?? installedSupported[0];
        }
      }
    } finally {
      this.catalogLoading = false;
    }
  }

  async refreshServeStatus(): Promise<void> {
    const seq = ++this.serveStatusSeq;
    const status = await getServeStatus(this.settings.servePort);
    if (seq === this.serveStatusSeq) {
      this.serveStatus = status;
      if (status.state === "running_owned" || status.state === "running_external") {
        this.clearStaleMaintenanceFailure();
      } else if (status.state === "loading" && this.servePromise === null) {
        // An engine this window did not start itself (it was reloaded): follow it to the end.
        setTimeout(() => void this.refreshServeStatus(), LOADING_POLL_MS);
      }
    }
  }

  /** Reads what the loading engine says, without touching the status its start will give. */
  private async refreshLoadDetail(): Promise<void> {
    try {
      const status = await getServeStatus(this.settings.servePort);
      if (this.modelLoadStartedAt !== null && status.state === "loading") {
        this.modelLoadDetail = status.lastLogLine ?? null;
      }
    } catch {
      // The start itself reports a failure; a missed reading only leaves the last line shown.
    }
  }

  async refreshHistory(): Promise<void> {
    this.history = await listHistory();
  }

  async refreshProjects(): Promise<void> {
    this.projects = await listProjects();
    if (!this.activeProjectId) {
      const saved = readSavedProjectId();
      if (saved && this.projects.some((p) => p.id === saved)) {
        await this.selectProject(saved);
      }
    }
  }

  async refreshNibuxStatus(): Promise<void> {
    this.nibuxStatus = await getNibuxStatus();
  }

  /** The Code panel's "Install NBX Code": installs it as its own uv tool, then looks again. */
  async installNbxCode(): Promise<void> {
    if (this.nibuxInstalling) return;
    this.nibuxInstalling = true;
    this.nibuxInstallError = null;
    try {
      const outcome = await installNbxCode();
      if (!outcome.success) {
        this.nibuxInstallError = [outcome.message, outcome.diagnostics].filter(Boolean).join("\n");
      }
      await this.refreshNibuxStatus();
    } catch (err: unknown) {
      this.nibuxInstallError = err instanceof Error ? err.message : String(err);
    } finally {
      this.nibuxInstalling = false;
    }
  }

  selectModel(model: CatalogModel): void {
    if (!isWorkspaceSupportedCategory(model.category)) {
      this.inferenceError = `Model family "${model.category}" is not yet supported in the workspace.`;
      return;
    }
    if (!model.installed) {
      this.openDownloadModal(model);
      return;
    }
    this.inferenceError = null;
    if (this.selectedModel?.slug !== model.slug) {
      this.enableThinking = null;
      this.negativePrompt = "";
      this.attachments = [];
      this.mediaDraft = {};
    }
    this.selectedModel = model;
  }

  async ensureServing(model: CatalogModel): Promise<void> {
    // A container outside the versions the engine runs is offered its update before any serve.
    if (model.containerFit) {
      this.noteContainerFit(model, model.containerFit);
      return;
    }
    // Never start a model on an engine that is being installed or replaced.
    if (this.upgradePromise) await this.upgradePromise;
    while (this.servePromise) {
      await this.servePromise;
      if (this.serveStatus.state === "running_owned" && this.serveStatus.model === model.slug) {
        return;
      }
    }
    if (this.serveStatus.state === "running_owned" && this.serveStatus.model === model.slug) {
      return;
    }
    this.serveStarting = true;
    this.inferenceError = null;
    const hadTorchIssue = this.torchPreflightIssue !== null;
    this.torchPreflightIssue = null;
    let run!: Promise<void>;
    run = (async () => {
      if ((this.engineAvailability.state !== "compatible" || hadTorchIssue) && isNativeRuntime()) {
        try {
          const refreshed = await getEngineAvailability();
          if (refreshed && typeof refreshed === "object" && "state" in refreshed) {
            this.engineAvailability = refreshed;
          }
        } catch (err) {
          console.warn("[studio] engine discovery at serve time failed:", err);
        }
      }
      const preflightIssue = checkTorchPreflight(this.settings.backend, this.engineAvailability);
      if (preflightIssue) {
        if (isNativeRuntime()) {
          try {
            const liveStatus = await getServeStatus(this.settings.servePort);
            if (liveStatus.state === "running_external") {
              this.serveStatus = liveStatus;
              return;
            }
          } catch {
            // Probe failure falls through to show the local Torch preflight banner.
          }
        }
        this.torchPreflightIssue = preflightIssue;
        return;
      }
      const extraArgs = this.settings.extraServeFlags
        .split(/\s+/)
        .map((s) => s.trim())
        .filter(Boolean);
      const requestedConfig = {
        backend: this.settings.backend,
        hardwareProfile: this.settings.hardwareProfile,
      };
      const seq = ++this.serveStatusSeq;
      const nextStatus = await startServe({
        model: model.slug,
        host: this.settings.serveHost || undefined,
        port: this.settings.servePort,
        backend: requestedConfig.backend,
        hardwareProfile: requestedConfig.hardwareProfile || undefined,
        gpuSelectionMode: this.settings.gpuSelectionMode,
        selectedGpuIndices: this.settings.selectedGpuIndices,
        keepAlive: this.settings.keepAlive,
        maxContext: this.settings.maxContext,
        timeout: this.settings.serveTimeout,
        apiKeyFile: this.settings.apiKeyFile || undefined,
        verbosity: this.settings.verbosity,
        certifiedOnly: this.settings.certifiedOnly,
        acceptSlow: this.settings.acceptSlowDefault,
        disableUpdateCheck: this.settings.disableUpdateCheck,
        extraArgs,
        weightQuant: this.settings.weightQuant,
        dropOriginalWeights: this.settings.dropOriginalWeights,
        kvQuant: this.settings.kvQuant,
        ssdStreamBudgetMb: this.settings.ssdStreamBudgetMb,
        chunkedPrefillTokens: this.settings.chunkedPrefillTokens,
        speculative: this.settings.speculative,
      });
      if (seq === this.serveStatusSeq) {
        this.serveStatus = nextStatus;
        this.activeServeConfig = nextStatus.state === "running_owned" ? requestedConfig : null;
        if (nextStatus.state === "running_owned" || nextStatus.state === "running_external") {
          this.clearStaleMaintenanceFailure();
          this.torchPreflightIssue = null;
        } else if (nextStatus.state === "failed") {
          const tritonAvailable =
            this.engineAvailability.state === "compatible" &&
            Boolean(this.engineAvailability.branches?.triton);
          this.torchPreflightIssue = parseTorchMismatchFromDiagnostics(
            nextStatus.diagnostics,
            tritonAvailable,
          );
        }
      }
    })();
    this.servePromise = run;
    try {
      await run;
    } finally {
      if (this.servePromise === run) {
        this.serveStarting = false;
        this.servePromise = null;
      }
    }
  }

  dismissTorchPreflight(): void {
    this.torchPreflightIssue = null;
  }

  dismissBackendSwitchedNotice(): void {
    this.backendSwitchedNotice = null;
  }

  async switchToTritonAndServe(model?: CatalogModel | null): Promise<void> {
    this.torchPreflightIssue = null;
    try {
      await this.updateSettings({ ...this.settings, backend: "triton" });
      this.backendSwitchedNotice = i18n.t.workspace.torchPreflightSwitchedNotice;
      const target = model ?? this.selectedModel;
      if (target) {
        await this.ensureServing(target);
      }
    } catch (err: unknown) {
      this.inferenceError = err instanceof Error ? err.message : String(err);
    }
  }

  async stopDaemon(): Promise<void> {
    this.inferenceError = null;
    this.serveStopping = true;
    const seq = ++this.serveStatusSeq;
    try {
      const nextStatus = await stopServe(this.settings.servePort);
      if (seq === this.serveStatusSeq) {
        this.serveStatus = nextStatus;
        if (nextStatus.state !== "running_owned") {
          this.activeServeConfig = null;
        }
      }
    } catch (err: unknown) {
      this.inferenceError = err instanceof Error ? err.message : String(err);
    } finally {
      this.serveStopping = false;
    }
    if (this.maintenanceDeferred && !this.isServing) {
      void this.maintainEngine();
    }
  }

  /** The model the engine refused because its container is in an older format; Studio offers its update. */
  outdatedModel = $state<CatalogModel | null>(null);
  /** The model whose container is newer than the engine runs; Studio offers the engine update. */
  engineOutdatedModel = $state<CatalogModel | null>(null);

  /** What the person reads when a container is outside the engine's range, and which update is offered. */
  private noteContainerFit(model: CatalogModel, fit: ContainerFit): void {
    switch (fit.kind) {
      case "modelOlder":
        this.outdatedModel = model;
        this.inferenceError = i18n.t.workspace.outdatedModel;
        return;
      case "engineOlder":
        this.engineOutdatedModel = model;
        this.inferenceError = i18n.t.workspace.engineOutdated;
        return;
      case "refused":
        this.inferenceError = `${i18n.t.workspace.containerVersionRefused}\n${fit.reason}`;
        return;
    }
  }

  /** Update the engine for a model it is too old to run, then read the catalog again. */
  async updateEngineForModel(): Promise<void> {
    if (!this.engineOutdatedModel) return;
    await this.runEngineUpgrade();
    if (!this.upgradeOutcome?.success) {
      this.inferenceError = this.upgradeOutcome?.message ?? this.inferenceError;
      return;
    }
    this.engineOutdatedModel = null;
    this.inferenceError = null;
    await this.refreshCatalog();
  }
  /** The open download replaces the installed copy of the model (Update this model). */
  private downloadReplaces = false;

  /** What the person reads when the model could not be served: the engine's own message, and for an
   * outdated container the offer to update the model. */
  noteServeFailure(model: CatalogModel): void {
    if (this.serveStatus.state !== "failed") return;
    const reason = this.serveStatus.reason;
    if (reason.includes(OUTDATED_CONTAINER_REFUSAL)) {
      this.outdatedModel = model;
      this.inferenceError = `${i18n.t.workspace.outdatedModel}\n${reason}`;
    } else {
      this.inferenceError = reason;
    }
  }

  /** Download the outdated model again from the Hub; the engine swaps the new container in once extracted. */
  updateOutdatedModel(): void {
    const model = this.outdatedModel;
    if (!model) return;
    this.openDownloadModal(model, { replace: true });
  }

  openDownloadModal(model: CatalogModel, options?: { replace?: boolean }): void {
    const replace = options?.replace === true;
    const seq = ++this.downloadPlanSeq;
    this.downloadReplaces = replace;
    this.pendingDownloadModel = model;
    this.downloadPlan = null;
    this.downloadPlanDaemonNote = null;
    this.downloadPlanUnavailableReason = null;
    this.downloadPlanLoading = true;
    this.downloadStreamLastIdx = {};
    this.downloadLogs = [];
    this.downloadError = null;
    this.downloadSuccess = false;
    void this.loadDownloadPlan(model.slug, replace, seq);
  }

  private async loadDownloadPlan(slug: string, forceHub: boolean, seq: number): Promise<void> {
    try {
      const outcome = await previewModelPlan(slug, forceHub);
      if (seq !== this.downloadPlanSeq || this.pendingDownloadModel?.slug !== slug) return;
      if (outcome.state === "available") {
        this.downloadPlan = outcome.plan;
        this.downloadPlanDaemonNote = outcome.daemonNote ?? null;
        this.downloadPlanUnavailableReason = null;
      } else {
        this.downloadPlan = null;
        this.downloadPlanDaemonNote = null;
        this.downloadPlanUnavailableReason = outcome.reason;
      }
    } catch (err: unknown) {
      if (seq !== this.downloadPlanSeq || this.pendingDownloadModel?.slug !== slug) return;
      this.downloadPlan = null;
      this.downloadPlanDaemonNote = null;
      this.downloadPlanUnavailableReason =
        err instanceof Error ? err.message : i18n.t.hubModal.planErrors.unavailableFallback;
    } finally {
      if (seq === this.downloadPlanSeq && this.pendingDownloadModel?.slug === slug) {
        this.downloadPlanLoading = false;
      }
    }
  }

  /** Stop the running download (Cancel, or the dialog's close button while it runs). */
  async cancelHubDownload(): Promise<void> {
    const target = this.pendingDownloadModel;
    if (!target || !this.downloading || this.downloadSuccess) return;
    // false: the download already ended, and its own ending (done, stopped or failed) is shown
    try {
      await cancelHubImport(target.slug);
    } catch (err: unknown) {
      this.downloadError = err instanceof Error ? err.message : String(err);
    }
  }

  async closeDownloadModal(): Promise<void> {
    if (this.downloading && !this.downloadSuccess) {
      this.closeAfterCancel = true;
      await this.cancelHubDownload();
      return;
    }
    this.downloadPlanSeq += 1;
    this.closeAfterCancel = false;
    this.downloadCancelled = false;
    this.pendingDownloadModel = null;
    this.downloadPlanLoading = false;
    this.downloadPlan = null;
    this.downloadPlanDaemonNote = null;
    this.downloadPlanUnavailableReason = null;
    this.downloadStreamLastIdx = {};
    this.downloadLogs = [];
    this.downloadError = null;
    this.downloadSuccess = false;
  }

  private applyDownloadLog(line: string, replace: boolean, stream: "stdout" | "stderr"): void {
    const prevIdx = this.downloadStreamLastIdx[stream];
    if (replace && prevIdx !== undefined && prevIdx >= 0 && prevIdx < this.downloadLogs.length) {
      const next = [...this.downloadLogs];
      next[prevIdx] = line;
      this.downloadLogs = next;
      return;
    }
    const combined = [...this.downloadLogs, line];
    const overflow = combined.length > MAX_DOWNLOAD_LOGS ? combined.length - MAX_DOWNLOAD_LOGS : 0;
    this.downloadLogs = overflow > 0 ? combined.slice(overflow) : combined;
    if (overflow > 0) {
      for (const key of ["stdout", "stderr"] as const) {
        const idx = this.downloadStreamLastIdx[key];
        if (idx !== undefined) {
          this.downloadStreamLastIdx[key] = idx >= overflow ? idx - overflow : undefined;
        }
      }
    }
    this.downloadStreamLastIdx[stream] = this.downloadLogs.length - 1;
  }

  async confirmHubDownload(): Promise<void> {
    const target = this.pendingDownloadModel;
    if (!target || this.downloading) return;
    this.downloading = true;
    this.downloadError = null;
    this.downloadSuccess = false;
    this.downloadCancelled = false;
    this.downloadStreamLastIdx = {};
    this.downloadLogs = [];

    try {
      const replaces = this.downloadReplaces;
      await importHubModel(
        target.slug,
        (ev) => {
          if (ev.event === "log") {
            this.applyDownloadLog(ev.line, ev.replace === true, ev.stream ?? "stdout");
          } else if (ev.event === "failed") {
            this.downloadError = ev.reason;
          } else if (ev.event === "completed") {
            this.downloadSuccess = true;
          } else if (ev.event === "cancelled") {
            this.downloadCancelled = true;
          }
        },
        replaces,
      );
      this.downloadSuccess = true;
      if (replaces && this.outdatedModel?.slug === target.slug) {
        this.outdatedModel = null;
        this.inferenceError = null;
      }
      await this.refreshCatalog();
      const updated = this.catalog.families
        .flatMap((g) => g.models)
        .find((m) => m.slug === target.slug);
      if (updated && isWorkspaceSupportedCategory(updated.category)) {
        this.selectedModel = updated;
      }
    } catch (err: unknown) {
      if (!this.downloadCancelled) {
        this.downloadError = err instanceof Error ? err.message : String(err);
      }
    } finally {
      this.downloading = false;
      if (this.closeAfterCancel) {
        // the dialog closes after a stop or a success; a real failure stays shown with its reason
        if (this.downloadError) {
          this.closeAfterCancel = false;
        } else {
          await this.closeDownloadModal();
        }
      }
    }
  }

  newCodeSession(): void {
    this.codeMessages = [];
    this.codeSessionPath = null;
    this.nibuxLogs = [];
    this.inferenceError = null;
  }

  newConversation(): void {
    if (this.workspaceMode === "code") {
      this.newCodeSession();
      return;
    }
    this.activeConversationId = makeId("conv");
    this.messages = [];
    this.attachments = [];
    this.inferenceError = null;
  }

  async openConversation(id: string): Promise<void> {
    const rec = await loadHistoryItem(id);
    this.activeConversationId = rec.id;
    this.attachments = [];
    if (this.selectedModel?.slug !== rec.modelSlug) this.mediaDraft = {};
    this.messages = rec.messages;
    this.workspaceMode = rec.mode === "code" ? "code" : "chat";
    void this.selectProject(rec.projectId ?? null);
    this.selectedModel = null;
    const match = this.catalog.families
      .flatMap((g) => g.models)
      .find((m) => m.slug === rec.modelSlug);
    if (match && !isWorkspaceSupportedCategory(match.category)) {
      this.inferenceError = `Saved model "${match.slug}" (${match.category}) is not yet supported in the workspace. Select another model before continuing.`;
    } else if (match?.installed) {
      this.selectedModel = match;
      this.inferenceError = null;
    } else if (match) {
      this.inferenceError = `Saved model "${match.slug}" is not installed locally. Download it from the Hub before continuing.`;
      this.openDownloadModal(match);
    } else if (rec.modelSlug) {
      this.inferenceError = `Saved model "${rec.modelSlug}" is no longer available in the catalog. Select a model before continuing.`;
    }
  }

  async removeConversation(id: string): Promise<void> {
    await deleteHistoryItem(id);
    if (this.activeConversationId === id) {
      this.newConversation();
    }
    await this.refreshHistory();
  }

  async persistCurrentConversation(context?: {
    conversationId: string;
    modelSlug: string;
    family: string;
    mode: "chat" | "code";
    projectId: string | null;
    messages: StoredMessage[];
  }): Promise<void> {
    const messages = context?.messages ?? this.messages;
    if (messages.length === 0) return;
    const firstUser = messages.find((m) => m.role === "user");
    const title = (firstUser?.content ?? "Session").slice(0, 64);
    const record: ConversationRecord = {
      id: context?.conversationId ?? this.activeConversationId,
      title,
      modelSlug: context?.modelSlug ?? this.selectedModel?.slug ?? "",
      family: context?.family ?? this.selectedModel?.category ?? "LLM",
      mode: context?.mode ?? this.workspaceMode,
      projectId: (context ? context.projectId : this.activeProjectId) ?? undefined,
      updatedAt: Date.now(),
      messages: $state.snapshot(messages),
    };
    await saveHistoryItem(record);
    await this.refreshHistory();
  }

  private async ensureModelReady(model: CatalogModel): Promise<boolean> {
    if (this.servePromise) {
      await this.servePromise;
    }
    const ready =
      this.serveStatus.state === "running_external" ||
      (this.serveStatus.state === "running_owned" && this.serveStatus.model === model.slug);
    if (!ready) {
      await this.ensureServing(model);
    }
    if (this.serveStatus.state === "failed") {
      this.noteServeFailure(model);
      return false;
    }
    if (
      this.serveStatus.state !== "running_external" &&
      !(this.serveStatus.state === "running_owned" && this.serveStatus.model === model.slug)
    ) {
      this.inferenceError = i18n.t.workspace.engineNotReady;
      return false;
    }
    return true;
  }

  isModelCurrentlyServing(model: CatalogModel): boolean {
    if (this.serveStarting || this.servePromise !== null) {
      return false;
    }
    return (
      this.serveStatus.state === "running_external" ||
      (this.serveStatus.state === "running_owned" && this.serveStatus.model === model.slug)
    );
  }

  /** The selected model's state, always shown beside the selector. */
  get modelState(): ModelState {
    if (this.serveStarting || this.servePromise !== null) return { state: "loading" };
    const status = this.serveStatus;
    if (status.state === "loading") return { state: "loading" };
    if (status.state === "failed") return { state: "error", reason: status.reason };
    if (status.state === "running_external") return { state: "ready" };
    if (status.state === "running_owned") {
      if (!this.selectedModel || status.model === this.selectedModel.slug) {
        return { state: "ready" };
      }
      return { state: "unloaded", loaded: status.model };
    }
    return { state: "unloaded" };
  }

  /** Explicit Start button: start the given (or currently selected) installed model. */
  async startModel(model?: CatalogModel | null): Promise<void> {
    const target = model ?? this.selectedModel;
    if (!target?.installed) return;
    this.selectModel(target);
    try {
      const ready = await this.loadModel(target);
      if (!ready) {
        if (this.inferenceError === null) this.noteServeFailure(target);
        this.inferenceError ??= i18n.t.workspace.engineNotReady;
      }
    } catch (err: unknown) {
      this.inferenceError = err instanceof Error ? err.message : String(err);
    }
  }

  /** Explicit Stop button: stop the owned serving daemon and release VRAM/RAM. */
  async stopModel(): Promise<void> {
    this.modelLoadLine = null;
    await this.stopDaemon();
  }

  private async loadModel(model: CatalogModel): Promise<boolean> {
    this.modelLoadStartedAt = Date.now();
    const poll = setInterval(() => void this.refreshLoadDetail(), LOADING_POLL_MS);
    try {
      await this.ensureServing(model);
    } finally {
      clearInterval(poll);
      this.modelLoadDetail = null;
      this.modelLoadStartedAt = null;
    }
    return this.isModelCurrentlyServing(model);
  }

  /** A send with its model not loaded loads it in the conversation: one line, no question. */
  private async loadInline(model: CatalogModel): Promise<boolean> {
    const replaced =
      this.serveStatus.state === "running_owned" && this.serveStatus.model !== model.slug
        ? this.serveStatus.model
        : undefined;
    this.modelLoadLine = { model: model.name, replaced, phase: "loading" };
    this.inferenceError = null;
    const ready = await this.loadModel(model);
    if (ready) {
      this.modelLoadLine = { model: model.name, replaced, phase: "ready" };
      return true;
    }
    // The serve's own note first: an engine refusal (with the model update for an outdated
    // container), or the update a container outside the engine's range was already offered.
    if (this.inferenceError === null) this.noteServeFailure(model);
    this.inferenceError ??= i18n.t.workspace.engineNotReady;
    const reason =
      this.serveStatus.state === "failed" ? this.serveStatus.reason : this.inferenceError;
    this.modelLoadLine = { model: model.name, replaced, phase: "error", reason };
    return false;
  }

  cancelSlowPlanConsent(): string | null {
    const prompt = this.pendingSlowPlanConsent?.prompt ?? null;
    this.pendingSlowPlanConsent = null;
    return prompt;
  }

  async confirmSlowPlanConsent(): Promise<void> {
    const pending = this.pendingSlowPlanConsent;
    if (!pending) return;
    this.pendingSlowPlanConsent = null;
    await pending.retry();
  }

  /** Closes the question without an answer: nothing runs, and the task text is given back. */
  cancelCodeAccess(): string | null {
    const prompt = this.pendingCodeAccess?.prompt ?? null;
    this.pendingCodeAccess = null;
    return prompt;
  }

  async confirmCodeAccess(access: CodeAccess): Promise<void> {
    const pending = this.pendingCodeAccess;
    if (!pending) return;
    this.pendingCodeAccess = null;
    await this.sendPrompt(pending.prompt, {
      codeAccess: { access, workingDir: pending.workingDir },
    });
  }

  /** Whether a send may leave with no text: the served model works from a file the user gave. */
  sendsWithoutText = $derived.by(
    (): boolean =>
      this.workspaceMode === "chat" &&
      goesWithoutText(this.activeCapabilities, this.attachments, this.mediaDraft),
  );

  setMediaOption(key: string, value: OptionDraft[string]): void {
    this.mediaDraft = { ...this.mediaDraft, [key]: value };
  }

  /** What the workspace's settings say of a generation the user set no option for. */
  private mediaSettings(route: MediaRoute): Record<string, unknown> {
    const { imageSize, imageSteps, imageGuidanceScale, seed } = this.settings;
    const family = this.activeCapabilities?.family.toLowerCase() ?? "image";
    const said: Record<string, unknown> = route === "transcriptions" ? {} : { seed };
    if (route === "images" && family === "image") {
      // an image the user gives has its own size
      if (!this.mediaDraft.input_image?.length) said.size = imageSize;
      said.steps = imageSteps;
      said.guidance_scale = imageGuidanceScale;
    }
    if (
      (route === "images" || route === "videos") &&
      this.activeCapabilities?.controls.negativePrompt
    ) {
      said.negative_prompt = this.negativePrompt.trim() || null;
    }
    // an empty field keeps the model's own value: a setting never replaces a default the engine announces
    for (const { key, placeholder } of mediaOptions(this.activeCapabilities, this.mediaDraft)) {
      if (placeholder !== undefined && key !== "seed") delete said[key];
    }
    return Object.fromEntries(Object.entries(said).filter(([, value]) => value != null));
  }

  /** The answer of a media route, one message for each file it made and one for its text. */
  private async askForMedia(
    route: MediaRoute,
    model: CatalogModel,
    prompt: string,
    request: ReturnType<typeof buildMediaRequest>,
    acceptSlow: boolean | undefined,
  ): Promise<StoredMessage[]> {
    const reply = await generateMedia({
      baseUrl: this.activeBaseUrl,
      model: model.slug,
      route,
      fields: { ...this.mediaSettings(route), ...request.fields },
      ...(request.file ? { file: request.file } : {}),
      acceptSlow,
    });
    const answer = (content: string): StoredMessage => ({
      id: makeId("msg"),
      role: "assistant",
      content,
      createdAt: Date.now(),
    });
    const made = reply.media.map((media) => ({
      ...answer(prompt),
      mediaDataUrl: media.dataUrl,
      mediaPath: media.savedPath,
      mediaMime: media.mimeType,
    }));
    return typeof reply.text === "string" ? [...made, answer(reply.text)] : made;
  }

  /** Sends what the user wrote; false when nothing left because an input is missing or wrong (the text is theirs to keep). */
  async sendPrompt(
    prompt: string,
    options?: { acceptSlow?: boolean; codeAccess?: CodeAccessGrant },
  ): Promise<boolean> {
    const trimmed = prompt.trim();
    if ((!trimmed && !this.sendsWithoutText) || this.generating || this.nibuxRunning) return true;
    if (!this.selectedModel) {
      this.inferenceError = i18n.t.workspace.noModelSelected;
      return true;
    }
    if (!isWorkspaceSupportedCategory(this.selectedModel.category)) {
      this.inferenceError = `Model family "${this.selectedModel.category}" is not yet supported in the workspace.`;
      return true;
    }
    if (!this.selectedModel.installed) {
      this.openDownloadModal(this.selectedModel);
      return true;
    }
    if (this.workspaceMode === "code") {
      if (!this.codeTabSupport.supported) {
        this.inferenceError = this.codeTabSupport.reason ?? i18n.t.workspace.codeUnsupportedModel;
        return true;
      }
      if (!options?.codeAccess) {
        const workingDir = this.activeProjectMemory?.rootPath?.trim();
        if (!workingDir) {
          this.inferenceError = i18n.t.workspace.codeNeedsProject;
          return true;
        }
        this.pendingCodeAccess = { prompt: trimmed, workingDir };
        return true;
      }
    }
    // One send, one stream: from here a second send is refused, through the model's load too.
    this.inferenceError = null;
    this.generating = true;
    if (!this.isModelCurrentlyServing(this.selectedModel)) {
      this.sendLoading = true;
      const ready = await this.loadInline(this.selectedModel).finally(() => {
        this.sendLoading = false;
      });
      if (!ready) {
        this.generating = false;
        return true;
      }
    }

    if (options?.codeAccess) {
      this.generating = false;
      await this.launchNibux(trimmed, options.codeAccess);
      return true;
    }

    const capturedModel = this.selectedModel;
    const capturedConversationId = this.activeConversationId;
    const capturedMode = this.workspaceMode;
    const capturedProjectId = this.activeProjectId;
    const capturedInstructions = this.activeProjectMemory?.instructionsMarkdown.trim() ?? "";
    const messagesBeforeSend = this.messages;
    const { attachments, mediaDraft } = this;
    // the answer belongs to the conversation it was asked in, whichever one is shown when it comes
    let thread = messagesBeforeSend;
    const show = (messages: StoredMessage[]): void => {
      thread = messages;
      if (this.activeConversationId === capturedConversationId) this.messages = messages;
    };

    try {
      const ready = await this.ensureModelReady(capturedModel);
      if (!ready) {
        return true;
      }

      const route = mediaRoute(this.activeCapabilities, capturedModel.category, mediaDraft);
      if (!route && !trimmed && attachments.length === 0) return true;
      const allowedChatInputs = route ? [] : chatInputs(this.activeCapabilities, mediaDraft);
      const validChatAttachments = route
        ? []
        : attachments.filter((att) => allowedChatInputs.includes(att.kind));
      const request = route
        ? buildMediaRequest(this.activeCapabilities, route, trimmed, mediaDraft)
        : null;
      const spoken = route ? {} : buildSpokenReply(this.activeCapabilities, mediaDraft);
      const files = route ? sentFiles(this.activeCapabilities, mediaDraft) : validChatAttachments;
      const userMsg: StoredMessage = {
        id: makeId("msg"),
        role: "user",
        content: trimmed,
        ...(files.length > 0 ? { attachments: files } : {}),
        createdAt: Date.now(),
      };
      show([...thread, userMsg]);

      if (route && request) {
        const answers = await this.askForMedia(
          route,
          capturedModel,
          trimmed,
          request,
          options?.acceptSlow,
        );
        show([...thread, ...answers]);
      } else {
        this.attachments = [];
        const assistantId = makeId("msg");
        const assistantMsg: StoredMessage = {
          id: assistantId,
          role: "assistant",
          content: "",
          createdAt: Date.now(),
        };
        show([...thread, assistantMsg]);

        const historySlice = capturedModel.conversational ? thread.slice(0, -1) : [userMsg];
        const sent = chatPayload(
          capturedInstructions || undefined,
          historySlice,
          allowedChatInputs,
        );

        const explicitMaxTokens =
          typeof this.settings.maxTokens === "number" &&
          Number.isFinite(this.settings.maxTokens) &&
          this.settings.maxTokens >= 1
            ? Math.floor(this.settings.maxTokens)
            : undefined;

        // Only send temperature / topP when the user changed them from Studio's defaults,
        // so the container's own defaults (e.g. top_p = 0.8) are never silently overwritten.
        const customTemperature =
          typeof this.settings.temperature === "number" &&
          Number.isFinite(this.settings.temperature) &&
          this.settings.temperature !== DEFAULT_SETTINGS.temperature
            ? this.settings.temperature
            : undefined;
        const customTopP =
          typeof this.settings.topP === "number" &&
          Number.isFinite(this.settings.topP) &&
          this.settings.topP !== DEFAULT_SETTINGS.topP
            ? this.settings.topP
            : undefined;

        const thinkingSupported = Boolean(this.activeCapabilities?.controls?.thinking?.supported);
        const thinkingValue = thinkingSupported ? this.effectiveThinking : undefined;

        await streamChat(
          {
            baseUrl: this.activeBaseUrl,
            model: capturedModel.slug,
            messages: sent.messages,
            ...(customTemperature !== undefined ? { temperature: customTemperature } : {}),
            ...(explicitMaxTokens !== undefined ? { maxTokens: explicitMaxTokens } : {}),
            ...(customTopP !== undefined ? { topP: customTopP } : {}),
            topK: this.settings.topK,
            repetitionPenalty: this.settings.repetitionPenalty,
            seed: this.settings.seed,
            ...(thinkingValue !== undefined ? { enableThinking: thinkingValue } : {}),
            ...(Object.keys(spoken).length > 0 ? { fields: spoken } : {}),
            acceptSlow: options?.acceptSlow,
          },
          (ev) => {
            if (ev.event === "delta") {
              show(
                thread.map((m) =>
                  m.id === assistantId
                    ? {
                        ...m,
                        content: m.content + ev.content,
                        reasoning: ev.reasoning ? (m.reasoning ?? "") + ev.reasoning : m.reasoning,
                      }
                    : m,
                ),
              );
            } else if (ev.event === "note" || ev.event === "finish") {
              const fact =
                ev.event === "note" ? { engineNote: ev.text } : { finishReason: ev.reason };
              show(thread.map((m) => (m.id === assistantId ? { ...m, ...fact } : m)));
            } else if (ev.event === "audio") {
              const sound = {
                mediaDataUrl: ev.dataUrl,
                mediaPath: ev.savedPath,
                mediaMime: ev.mimeType,
                spokenReply: true,
              };
              show(thread.map((m) => (m.id === assistantId ? { ...m, ...sound } : m)));
            } else if (ev.event === "compaction" && capturedModel.conversational) {
              const { event: _event, ...compaction } = ev;
              try {
                show(adoptCompaction(thread, sent, compaction));
              } catch (err: unknown) {
                this.inferenceError = formatUserError(err);
              }
            } else if (ev.event === "error") {
              this.inferenceError = formatUserError(ev.message);
            }
          },
        );
      }
      await this.persistCurrentConversation({
        conversationId: capturedConversationId,
        modelSlug: capturedModel.slug,
        family: capturedModel.category,
        mode: capturedMode,
        projectId: capturedProjectId,
        messages: thread,
      });
    } catch (err: unknown) {
      if (err instanceof SlowPlanConsentRequiredError) {
        if (this.activeConversationId === capturedConversationId) {
          this.messages = messagesBeforeSend;
          this.attachments = attachments;
        }
        this.inferenceError = null;
        this.pendingSlowPlanConsent = {
          payload: err.payload,
          prompt: trimmed,
          retry: async () => {
            this.selectedModel = capturedModel;
            this.attachments = attachments;
            this.mediaDraft = mediaDraft;
            await this.sendPrompt(trimmed, { acceptSlow: true });
          },
        };
      } else if (err instanceof MediaInputError) {
        const said =
          err.reason === "missing" ? i18n.t.media.missingInput : i18n.t.media.invalidValue;
        this.inferenceError = said.replace("{option}", mediaLabel(i18n.t.media.labels, err.key));
        return false;
      } else {
        this.inferenceError = formatUserError(err);
      }
    } finally {
      this.generating = false;
    }
    return true;
  }

  async stopGeneration(): Promise<void> {
    if (this.workspaceMode === "code" && this.nibuxTaskId) {
      await stopNibuxTask(this.nibuxTaskId);
      this.nibuxRunning = false;
      return;
    }
    await cancelInference();
    this.generating = false;
  }

  async selectProject(projectId: string | null): Promise<void> {
    const seq = ++this.projectMemorySeq;
    if (projectId !== this.activeProjectId) {
      this.codeSessionPath = null;
    }
    this.activeProjectId = projectId;
    writeSavedProjectId(projectId);
    this.activeProjectMemory = null;
    if (!projectId) {
      return;
    }
    const memory = await readProjectMemory(projectId);
    if (seq === this.projectMemorySeq && this.activeProjectId === projectId) {
      this.activeProjectMemory = memory;
    }
  }

  async createProject(name: string, rootPath: string): Promise<void> {
    const id = makeId("proj");
    this.projects = await saveProject({
      id,
      name,
      rootPath,
      createdAt: Date.now(),
    });
    await this.selectProject(id);
  }

  async saveActiveProjectMemory(markdown: string, expectedProjectId?: string): Promise<boolean> {
    const projectId = expectedProjectId ?? this.activeProjectId;
    if (!projectId || this.activeProjectId !== projectId) return false;
    const seq = ++this.projectMemorySeq;
    await writeProjectInstructions(projectId, markdown);
    const memory = await readProjectMemory(projectId);
    if (seq === this.projectMemorySeq && this.activeProjectId === projectId) {
      this.activeProjectMemory = memory;
    }
    return true;
  }

  async checkUpdates(currentVersion: string | null): Promise<void> {
    this.releaseCheck = await checkEngineRelease(currentVersion);
  }

  get isServing(): boolean {
    return (
      this.serveStarting ||
      this.serveStatus.state === "running_owned" ||
      this.serveStatus.state === "running_external"
    );
  }

  /**
   * Start-up engine maintenance: install the engine when it is missing and
   * update it when a newer one is published, with a visible notice and its
   * outcome. Never while a model is serving: it waits until the model stops.
   */
  async maintainEngine(): Promise<void> {
    if (!this.settings.autoCheckUpdates || this.upgrading) return;
    const availability = await getEngineAvailability();
    this.engineAvailability = availability;
    const version = installedEngineVersion(availability);
    let updateAvailable = false;
    if (version !== null) {
      await this.checkUpdates(version);
      updateAvailable = this.releaseCheck?.updateAvailable === true;
    }
    const action = decideMaintenance({
      availability,
      updateAvailable,
      setupCompleted: this.settings.engineSetupCompletedAt != null,
      serving: this.isServing,
    });
    if (action === "none") {
      this.maintenanceDeferred = false;
      return;
    }
    if (action === "defer") {
      this.maintenanceDeferred = true;
      if (this.engineMaintenance?.phase !== "failed") {
        this.engineMaintenance = { phase: "deferred" };
      }
      return;
    }
    this.maintenanceDeferred = false;
    this.engineMaintenance = {
      phase: action === "install" ? "installing" : action === "setup" ? "settingUp" : "updating",
    };
    await this.runEngineUpgrade();
    const outcome = this.upgradeOutcome;
    this.engineMaintenance = outcome?.success
      ? { phase: "done", message: outcome.message }
      : {
          phase: "failed",
          message: outcome?.message ?? "The engine could not be installed or updated.",
          diagnostics: outcome?.diagnostics,
          ...(outcome?.fullLog ? { fullLog: outcome.fullLog } : {}),
        };
    if (outcome?.success && version !== null) {
      const latestAvail = await getEngineAvailability();
      this.engineAvailability = latestAvail;
      await this.checkUpdates(installedEngineVersion(latestAvail));
    }
  }

  dismissEngineMaintenance(): void {
    this.engineMaintenance = null;
  }

  private clearStaleMaintenanceFailure(): void {
    if (this.engineMaintenance?.phase === "failed") {
      this.engineMaintenance = null;
    }
  }

  async runEngineUpgrade(branch?: "pytorch" | "triton"): Promise<void> {
    if (this.upgradePromise) return this.upgradePromise;
    this.upgrading = true;
    this.upgradeOutcome = null;
    const run = (async () => {
      try {
        this.upgradeOutcome = await upgradeEngine((step) => {
          // the notice says when Studio installs a Python for the engine, and when the
          // engine's own `neurobrix setup` runs (after every install or update)
          if (this.engineMaintenance !== null && this.engineMaintenance.phase !== "deferred") {
            this.engineMaintenance = {
              phase: step === "python" ? "installingPython" : "settingUp",
            };
          }
        }, branch);
        if (this.upgradeOutcome?.success) {
          this.clearStaleMaintenanceFailure();
        }
        if (isNativeRuntime()) {
          // The native side saves the engine path and the setup record whenever
          // it answers, success or not (a managed install whose setup failed
          // keeps its new path and clears the record): take both over so a
          // later save from Settings cannot write the old values back.
          const persisted = await loadSettings();
          // ...and how the install ended (done or failed), which the native side records too
          const outcome = persisted.engineInstallOutcome ?? null;
          const known = this.settings.engineInstallOutcome ?? null;
          if (
            persisted.engineExecutablePath !== this.settings.engineExecutablePath ||
            persisted.engineSetupCompletedAt !== this.settings.engineSetupCompletedAt ||
            outcome?.finishedAt !== known?.finishedAt ||
            outcome?.state !== known?.state
          ) {
            this.settings = {
              ...this.settings,
              engineExecutablePath: persisted.engineExecutablePath,
              engineSetupCompletedAt: persisted.engineSetupCompletedAt,
              engineInstallOutcome: outcome,
            };
          }
        }
      } finally {
        this.upgrading = false;
        this.upgradePromise = null;
      }
    })();
    this.upgradePromise = run;
    return run;
  }

  private applyNibuxOutput(stream: "stdout" | "stderr", line: string, replace: boolean): void {
    const prevId = this.nibuxStreamLastId[stream];
    if (replace && prevId !== undefined) {
      const idx = this.nibuxLogs.findIndex((entry) => entry.id === prevId);
      if (idx !== -1) {
        const next = [...this.nibuxLogs];
        next[idx] = { ...next[idx], text: line };
        this.nibuxLogs = next;
        return;
      }
    }
    const id = makeId("log");
    const combined = [...this.nibuxLogs, { id, stream, text: line }];
    this.nibuxLogs = combined.length > MAX_NIBUX_LOGS ? combined.slice(-MAX_NIBUX_LOGS) : combined;
    this.nibuxStreamLastId[stream] = id;
  }

  private updateCodeAssistant(
    assistantId: string,
    updater: (msg: CodeChatMessage) => CodeChatMessage,
  ): void {
    this.codeMessages = this.codeMessages.map((msg) =>
      msg.id === assistantId ? updater(msg) : msg,
    );
  }

  private applyNibuxChatEvent(assistantId: string, line: string): void {
    const parsed = parseNibuxStreamEvent(line);
    if (parsed.kind === "ignore" || parsed.kind === "needs_consent") return;

    if (parsed.kind === "text") {
      this.updateCodeAssistant(assistantId, (msg) => ({
        ...msg,
        content: msg.content + parsed.text,
      }));
      return;
    }
    if (parsed.kind === "plain") {
      this.updateCodeAssistant(assistantId, (msg) => ({
        ...msg,
        content: msg.content ? `${msg.content}\n${parsed.text}` : parsed.text,
      }));
      return;
    }
    if (parsed.kind === "reasoning") {
      this.updateCodeAssistant(assistantId, (msg) => ({
        ...msg,
        reasoning: msg.reasoning ? `${msg.reasoning}${parsed.text}` : parsed.text,
      }));
      return;
    }
    if (parsed.kind === "call") {
      const step: CodeToolStep = {
        id: makeId("step"),
        tool: parsed.tool,
        title: parsed.title,
        ...(parsed.details ? { details: parsed.details } : {}),
        status: "running",
      };
      this.updateCodeAssistant(assistantId, (msg) => ({
        ...msg,
        steps: [...(msg.steps ?? []), step],
      }));
      return;
    }
    if (parsed.kind === "decision") {
      const isRefused = parsed.verdict === "ask" || parsed.verdict === "deny";
      this.updateCodeAssistant(assistantId, (msg) => {
        const steps = [...(msg.steps ?? [])];
        let idx = -1;
        for (let i = steps.length - 1; i >= 0; i--) {
          if (steps[i].tool === parsed.tool && steps[i].status === "running") {
            idx = i;
            break;
          }
        }
        if (idx !== -1) {
          steps[idx] = {
            ...steps[idx],
            status: isRefused ? "refused" : "running",
            ...(parsed.reason ? { statusReason: parsed.reason } : {}),
          };
        } else if (isRefused) {
          steps.push({
            id: makeId("step"),
            tool: parsed.tool,
            title: parsed.tool,
            status: "refused",
            ...(parsed.reason ? { statusReason: parsed.reason } : {}),
          });
        }
        return { ...msg, steps };
      });
      return;
    }
    if (parsed.kind === "result") {
      this.updateCodeAssistant(assistantId, (msg) => {
        const steps = [...(msg.steps ?? [])];
        let idx = -1;
        for (let i = steps.length - 1; i >= 0; i--) {
          if (steps[i].tool === parsed.tool && steps[i].status === "running") {
            idx = i;
            break;
          }
        }
        if (idx === -1) {
          for (let i = steps.length - 1; i >= 0; i--) {
            if (
              steps[i].tool === parsed.tool &&
              steps[i].status === "refused" &&
              !steps[i].output
            ) {
              idx = i;
              break;
            }
          }
        }
        if (idx !== -1) {
          const prev = steps[idx];
          const nextStatus: CodeToolStep["status"] =
            prev.status === "refused" ? "refused" : parsed.ok ? "done" : "error";
          steps[idx] = {
            ...prev,
            status: nextStatus,
            ...(parsed.output && !(prev.tool === "plan" && parsed.ok)
              ? { output: parsed.output }
              : {}),
          };
        } else {
          steps.push({
            id: makeId("step"),
            tool: parsed.tool,
            title: parsed.tool,
            status: parsed.ok ? "done" : "error",
            ...(parsed.output ? { output: parsed.output } : {}),
          });
        }
        return { ...msg, steps };
      });
      return;
    }
    if (parsed.kind === "plan") {
      const step: CodeToolStep = {
        id: makeId("plan"),
        tool: "plan",
        title: parsed.title,
        ...(parsed.details ? { details: parsed.details } : {}),
        ...(parsed.steps.length > 0 ? { planSteps: parsed.steps } : {}),
        status: parsed.fromCall ? "running" : "done",
      };
      this.updateCodeAssistant(assistantId, (msg) => ({
        ...msg,
        steps: [...(msg.steps ?? []), step],
      }));
      return;
    }
    if (parsed.kind === "warning") {
      this.updateCodeAssistant(assistantId, (msg) => {
        const prev = msg.warnings ?? [];
        if (prev.at(-1) === parsed.message) return msg;
        return { ...msg, warnings: [...prev, parsed.message] };
      });
      return;
    }
    if (parsed.kind === "mcp") {
      const step: CodeToolStep = {
        id: makeId("mcp"),
        tool: "mcp",
        title: `MCP ${parsed.server}`,
        status: parsed.ok ? "done" : "refused",
        statusReason: parsed.message,
      };
      this.updateCodeAssistant(assistantId, (msg) => ({
        ...msg,
        steps: [...(msg.steps ?? []), step],
      }));
      return;
    }
    if (parsed.kind === "compacted") {
      const step: CodeToolStep = {
        id: makeId("compact"),
        tool: "compacted",
        title:
          parsed.summaryTokens !== undefined
            ? `Context compacted (${parsed.summaryTokens} tokens)`
            : "Context compacted",
        status: "done",
      };
      this.updateCodeAssistant(assistantId, (msg) => ({
        ...msg,
        steps: [...(msg.steps ?? []), step],
      }));
      return;
    }
    if (parsed.kind === "end") {
      if (parsed.session) {
        this.codeSessionPath = parsed.session;
      }
      this.updateCodeAssistant(assistantId, (msg) => {
        const hasOutcomeFailure =
          Boolean(parsed.outcome) &&
          parsed.outcome !== "done" &&
          parsed.outcome !== "needs_consent";
        const nextContent =
          parsed.answer ??
          (msg.content.trim()
            ? msg.content
            : hasOutcomeFailure
              ? (parsed.why ?? i18n.t.workspace.codeNotDone)
              : msg.content);
        const nextStatus: CodeChatMessage["status"] = hasOutcomeFailure
          ? parsed.outcome === "refused"
            ? "refused"
            : "error"
          : "done";
        return {
          ...msg,
          content: nextContent,
          status: nextStatus,
        };
      });
      return;
    }
    if (parsed.kind === "error") {
      this.updateCodeAssistant(assistantId, (msg) => ({
        ...msg,
        warnings: [...(msg.warnings ?? []), parsed.message],
        status: "error",
      }));
    }
  }

  async launchNibux(prompt: string, grant: CodeAccessGrant, acceptSlow = false): Promise<void> {
    const capturedModel = this.selectedModel;
    if (!capturedModel) return;
    this.inferenceError = null;
    this.nibuxRunning = true;
    const codeMessagesBeforeSend = this.codeMessages;
    const userMsg: CodeChatMessage = {
      id: makeId("cmsg"),
      role: "user",
      content: prompt,
      createdAt: Date.now(),
    };
    const assistantId = makeId("cmsg");
    const assistantMsg: CodeChatMessage = {
      id: assistantId,
      role: "assistant",
      content: "",
      steps: [],
      warnings: [],
      status: "running",
      createdAt: Date.now(),
    };
    try {
      const ready = await this.ensureModelReady(capturedModel);
      if (!ready) {
        this.nibuxRunning = false;
        return;
      }
      this.codeMessages = [...codeMessagesBeforeSend, userMsg, assistantMsg];
      const taskId = makeId("nibux");
      this.nibuxTaskId = taskId;
      this.nibuxStreamLastId = {};
      // Kept apart from the shown lines, which are bounded: a refusal is never lost with them.
      const refused: string[] = [];
      let consentRequested = false;
      let stdoutConsentReason: string | null = null;
      const openSlowPlanConsent = (rawReason: string): void => {
        consentRequested = true;
        this.nibuxStreamLastId = {};
        this.nibuxRunning = false;
        this.codeMessages = codeMessagesBeforeSend;
        const reason = rawReason.trim() || i18n.t.slowPlanModal.warning;
        this.pendingSlowPlanConsent = {
          payload: {
            error: "slow_plan_consent_required",
            model: capturedModel.slug,
            strategy: "slow_plan",
            strategy_label: reason,
            estimate_s: null,
            estimate_display: null,
            estimate_rate: null,
            message: reason,
          },
          prompt,
          retry: async () => {
            this.selectedModel = capturedModel;
            await this.launchNibux(prompt, grant, true);
          },
        };
      };
      this.nibuxLogs = [
        ...this.nibuxLogs,
        {
          id: makeId("log"),
          stream: "system",
          text: `$ nibux exec "${prompt}" --model ${capturedModel.slug}`,
        },
      ];
      await runNibuxTask(
        {
          taskId,
          prompt,
          baseUrl: this.activeBaseUrl,
          model: capturedModel.slug,
          workingDir: grant.workingDir,
          ...CODE_ACCESS_SETTINGS[grant.access],
          ...(acceptSlow ? { acceptSlow: true } : {}),
          ...(this.codeSessionPath ? { resume: this.codeSessionPath } : {}),
        },
        (ev) => {
          if (ev.event === "stdout") {
            const tool = refusedTool(ev.line);
            if (tool !== null && !refused.includes(tool)) refused.push(tool);
            const parsedLine = parseNibuxStreamEvent(ev.line);
            if (parsedLine.kind === "needs_consent") {
              stdoutConsentReason = parsedLine.why ?? "";
            }
            this.applyNibuxOutput("stdout", formatNibuxLine(ev.line), ev.replace === true);
            this.applyNibuxChatEvent(assistantId, ev.line);
          } else if (ev.event === "stderr") {
            this.applyNibuxOutput("stderr", formatNibuxLine(ev.line), ev.replace === true);
            const cleaned = cleanNibuxStderrLine(ev.line);
            if (cleaned) {
              this.updateCodeAssistant(assistantId, (msg) => {
                const prev = msg.warnings ?? [];
                if (prev.at(-1) === cleaned) return msg;
                return { ...msg, warnings: [...prev, cleaned] };
              });
            }
          } else if (ev.event === "needs_consent") {
            openSlowPlanConsent(ev.reason);
          } else if (ev.event === "exited") {
            this.nibuxStreamLastId = {};
            if (!consentRequested && ev.exit_code === 75 && stdoutConsentReason !== null) {
              openSlowPlanConsent(stdoutConsentReason);
              return;
            }
            if (!consentRequested) {
              const exited = `[exited: ${ev.exit_code ?? "signal"}]`;
              const notDone =
                refused.length > 0
                  ? `${i18n.t.workspace.codeRefused} ${refused.join(", ")}`
                  : ev.exit_code === 0
                    ? null
                    : i18n.t.workspace.codeNotDone;
              this.nibuxLogs = [
                ...this.nibuxLogs,
                {
                  id: makeId("log"),
                  stream: notDone === null ? "system" : "stderr",
                  text: notDone === null ? exited : `${exited} ${notDone}`,
                },
              ];
              this.updateCodeAssistant(assistantId, (msg) => {
                if (refused.length > 0) {
                  const note = `${i18n.t.workspace.codeRefused} ${refused.join(", ")}`;
                  const warnings = msg.warnings ?? [];
                  return {
                    ...msg,
                    status: "refused",
                    warnings: warnings.includes(note) ? warnings : [...warnings, note],
                  };
                }
                if (ev.exit_code !== 0) {
                  const warnings = msg.warnings ?? [];
                  const note = i18n.t.workspace.codeNotDone;
                  return {
                    ...msg,
                    status: "error",
                    warnings: warnings.length === 0 && !msg.content.trim() ? [note] : warnings,
                  };
                }
                return { ...msg, status: msg.status === "running" ? "done" : msg.status };
              });
            }
            this.nibuxRunning = false;
          } else if (ev.event === "error") {
            this.nibuxStreamLastId = {};
            const cleaned = formatUserError(ev.message);
            this.nibuxLogs = [
              ...this.nibuxLogs,
              { id: makeId("log"), stream: "stderr", text: cleaned },
            ];
            this.updateCodeAssistant(assistantId, (msg) => ({
              ...msg,
              status: "error",
              warnings: [...(msg.warnings ?? []), cleaned],
            }));
            this.nibuxRunning = false;
          }
        },
      );
    } catch (err: unknown) {
      const msg = formatUserError(err);
      this.inferenceError = msg;
      this.nibuxLogs = [
        ...this.nibuxLogs,
        {
          id: makeId("log"),
          stream: "stderr",
          text: msg,
        },
      ];
      this.updateCodeAssistant(assistantId, (m) => ({
        ...m,
        status: "error",
        warnings: [...(m.warnings ?? []), msg],
      }));
      this.nibuxRunning = false;
    }
  }
}

export const studio = new StudioState();

export type Locale = "en" | "fr" | "ar" | "es";

export const SUPPORTED_LOCALES: readonly Locale[] = ["en", "fr", "ar", "es"] as const;

export const LOCALE_LABELS: Record<Locale, string> = {
  en: "English",
  fr: "Français",
  ar: "العربية",
  es: "Español",
};

export function isRtlLocale(locale: Locale): boolean {
  return locale === "ar";
}

export function normalizeLocale(input: string | null | undefined): Locale {
  const short = (input ?? "en").trim().toLowerCase().slice(0, 2);
  if (short === "fr" || short === "ar" || short === "es" || short === "en") {
    return short;
  }
  return "en";
}

export interface Messages {
  nav: {
    workspace: string;
    models: string;
    history: string;
    settings: string;
    skipToContent: string;
  };
  workspace: {
    outdatedModel: string;
    updateModel: string;
    engineOutdated: string;
    updateEngine: string;
    containerVersionRefused: string;
    chatTab: string;
    codeTab: string;
    modelButton: string;
    selectModel: string;
    noModelSelected: string;
    familiesHeading: string;
    cachedLocal: string;
    availableOnHub: string;
    downloadFromHub: string;
    engineExternal: string;
    load: string;
    unload: string;
    modelUnloaded: string;
    modelLoading: string;
    modelReady: string;
    modelError: string;
    modelLoadedOther: string;
    loadingLine: string;
    unloadingLine: string;
    promptLabel: string;
    promptPlaceholderChat: string;
    promptPlaceholderImage: string;
    promptPlaceholderVideo: string;
    promptPlaceholderAudio: string;
    promptPlaceholderUpscale: string;
    promptPlaceholderCode: string;
    send: string;
    stop: string;
    newConversation: string;
    downloadAsset: string;
    reasoningLabel: string;
    compactionNote: string;
    cutAtContextEnd: string;
    cutAtLengthLimit: string;
    engineNoteLabel: string;
    statelessNotice: string;
    mediaPending: string;
    codeAgentBanner: string;
    nibuxMissing: string;
    nibuxInstall: string;
    nibuxInstalling: string;
    nibuxRunning: string;
    nibuxIdle: string;
    projectLabel: string;
    noProject: string;
    editMemory: string;
    saveMemory: string;
    memorySaved: string;
  };
  hubModal: {
    title: string;
    description: string;
    sizeLabel: string;
    memoryNeedLabel: string;
    cardMemoryLabel: string;
    cardFreeSuffix: string;
    cpuOnlyCard: string;
    plannerStrategyLabel: string;
    planLoading: string;
    tierAllGpu: string;
    tierPartialOffload: string;
    tierSlowConsent: string;
    tierCpu: string;
    estimateLabel: string;
    slowConsentNote: string;
    licenseLabel: string;
    confirmDownload: string;
    cancel: string;
    done: string;
    close: string;
    downloading: string;
    completed: string;
    failed: string;
    stopped: string;
    resumeDownload: string;
  };
  slowPlanModal: {
    title: string;
    warning: string;
    modelLabel: string;
    strategyLabel: string;
    estimateLabel: string;
    noEstimate: string;
    accept: string;
    cancel: string;
  };
  families: {
    LLM: string;
    CODE: string;
    MULTIMODAL: string;
    VLM: string;
    AUDIO_LLM: string;
    IMAGE: string;
    VIDEO: string;
    TTS: string;
    STT: string;
    UPSCALER: string;
    LOCAL: string;
    OTHER: string;
  };
  models: {
    title: string;
    subtitle: string;
    refresh: string;
    searchPlaceholder: string;
    installedCount: string;
    totalCount: string;
    hubOffline: string;
    installedBadge: string;
    hubBadge: string;
    useModel: string;
    downloadAction: string;
  };
  history: {
    title: string;
    subtitle: string;
    empty: string;
    open: string;
    delete: string;
    messagesCount: string;
    projectsHeading: string;
    newProject: string;
    projectNamePlaceholder: string;
    projectPathPlaceholder: string;
    createProject: string;
  };
  settings: {
    title: string;
    appearanceSection: string;
    themeLabel: string;
    themeSystem: string;
    themeLight: string;
    themeDark: string;
    languageSection: string;
    languageLabel: string;
    languageHelp: string;
    engineUpdatesSection: string;
    enginePathLabel: string;
    enginePathPlaceholder: string;
    checkUpdates: string;
    engineInstalling: string;
    engineUpdating: string;
    engineInstallingPython: string;
    engineSettingUp: string;
    engineDeferred: string;
    engineNoticeDismiss: string;
    engineShowFullLog: string;
    installEngine: string;
    upgradeNow: string;
    upToDate: string;
    upToDateAhead: string;
    updateAvailable: string;
    engineFlagsSection: string;
    hardwareSection: string;
    hardwareHelp: string;
    hardwareProfileLabel: string;
    hardwareProfileAuto: string;
    hardwareProfileCustomPlaceholder: string;
    gpuModeLabel: string;
    gpuModeAll: string;
    gpuModeSelected: string;
    gpuModeCpuOnly: string;
    gpuSelectHelp: string;
    noGpusDetected: string;
    servingSection: string;
    backendLabel: string;
    backendAuto: string;
    backendTriton: string;
    backendTritonSeq: string;
    backendCompiled: string;
    backendSequential: string;
    hostLabel: string;
    portLabel: string;
    maxContextLabel: string;
    maxContextPlaceholder: string;
    keepAliveLabel: string;
    keepAlivePlaceholder: string;
    timeoutLabel: string;
    timeoutPlaceholder: string;
    apiKeyFileLabel: string;
    apiKeyFilePlaceholder: string;
    generationSection: string;
    temperatureLabel: string;
    maxTokensLabel: string;
    maxTokensPlaceholder: string;
    topPLabel: string;
    topKLabel: string;
    topKPlaceholder: string;
    repetitionPenaltyLabel: string;
    repetitionPenaltyPlaceholder: string;
    seedLabel: string;
    seedPlaceholder: string;
    mediaSection: string;
    imageStepsLabel: string;
    imageSizeLabel: string;
    guidanceScaleLabel: string;
    guidanceScalePlaceholder: string;
    diagnosticsSection: string;
    verbosityLabel: string;
    verbosityNormal: string;
    verbosityVerbose: string;
    verbosityDebug: string;
    disableUpdateCheckLabel: string;
    extraFlagsLabel: string;
    extraFlagsPlaceholder: string;
    saveSettings: string;
    settingsSaved: string;
  };
  auth: {
    signIn: string;
    signOut: string;
    createAccount: string;
    gateTitle: string;
    gateSubtitle: string;
    gateProvidersNote: string;
    waitingForBrowser: string;
    cancelSignIn: string;
    signedInAs: string;
    avatarAlt: string;
    accountSection: string;
  };
  storage: {
    title: string;
    description: string;
    storeLabel: string;
    cacheLabel: string;
    storeDetail: string;
    cacheDetail: string;
    empty: string;
    clearStore: string;
    clearCache: string;
    confirmStore: string;
    confirmCache: string;
    cancel: string;
    freed: string;
    blockedServing: string;
    keptItem: string;
    notRemovedItem: string;
    blockedDownloading: string;
    keepArchiveLabel: string;
    keepArchiveHelp: string;
    reading: string;
  };
}

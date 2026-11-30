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
    chatTab: string;
    codeTab: string;
    modelButton: string;
    selectModel: string;
    noModelSelected: string;
    familiesHeading: string;
    cachedLocal: string;
    availableOnHub: string;
    downloadFromHub: string;
    startingEngine: string;
    engineRunning: string;
    engineExternal: string;
    engineStopped: string;
    stopEngine: string;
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
    statelessNotice: string;
    mediaPending: string;
    codeAgentBanner: string;
    nibuxMissing: string;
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
    licenseLabel: string;
    confirmDownload: string;
    cancel: string;
    downloading: string;
    completed: string;
    failed: string;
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
    upgradeNow: string;
    upToDate: string;
    updateAvailable: string;
    engineFlagsSection: string;
    backendLabel: string;
    backendTriton: string;
    backendPytorch: string;
    portLabel: string;
    deviceLabel: string;
    devicePlaceholder: string;
    temperatureLabel: string;
    maxTokensLabel: string;
    topPLabel: string;
    imageStepsLabel: string;
    imageSizeLabel: string;
    extraFlagsLabel: string;
    extraFlagsPlaceholder: string;
    saveSettings: string;
    settingsSaved: string;
  };
}

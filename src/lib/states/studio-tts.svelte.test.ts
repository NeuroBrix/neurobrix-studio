import { beforeEach, describe, expect, test, vi } from "vitest";
import type { SpeechRequest, VoiceList } from "#lib/services/speech.js";
import { type CatalogModel, SlowPlanConsentRequiredError } from "#lib/services/studio.js";

const mockListVoices = vi.fn<(baseUrl: string) => Promise<VoiceList | null>>();
const mockGenerateSpeech =
  vi.fn<
    (request: SpeechRequest) => Promise<{ dataUrl: string; savedPath: string; mimeType: string }>
  >();
const mockSaveHistoryItem = vi.fn().mockResolvedValue(undefined);
const mockListHistory = vi.fn().mockResolvedValue([]);
const mockGenerateImage =
  vi.fn<() => Promise<{ dataUrl: string; savedPath: string; mimeType: string }>>();

vi.mock("#lib/services/speech.js", async (importOriginal) => {
  const actual = await importOriginal<typeof import("#lib/services/speech.js")>();
  return {
    ...actual,
    listVoices: (baseUrl: string) => mockListVoices(baseUrl),
    generateSpeech: (request: SpeechRequest) => mockGenerateSpeech(request),
  };
});

vi.mock("#lib/services/studio.js", async (importOriginal) => {
  const actual = await importOriginal<typeof import("#lib/services/studio.js")>();
  return {
    ...actual,
    saveHistoryItem: (...args: unknown[]) => mockSaveHistoryItem(...args),
    listHistory: () => mockListHistory(),
    generateImage: () => mockGenerateImage(),
  };
});

import { isWorkspaceSupportedCategory, StudioState } from "./studio.svelte.js";

const SPEECH_MODEL: CatalogModel = {
  slug: "org/speech-model",
  name: "Speech model",
  org: "org",
  category: "TTS",
  family: "tts",
  description: "Text to speech",
  license: "Apache-2.0",
  fileSizeBytes: 1024,
  installed: true,
  conversational: false,
};

const MEDIA = {
  dataUrl: "data:audio/wav;base64,UklGRg==",
  savedPath: "/outputs/speech_1.wav",
  mimeType: "audio/wav",
};

const IMAGE_MODEL: CatalogModel = {
  ...SPEECH_MODEL,
  slug: "org/image-model",
  name: "Image model",
  category: "IMAGE",
  family: "image",
  description: "Text to image",
};

function deferred<T>(): {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason: unknown) => void;
} {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const OTHER_SPEECH_MODEL: CatalogModel = {
  ...SPEECH_MODEL,
  slug: "org/other-speech-model",
  name: "Other speech model",
};

function makeRunningState(model: CatalogModel = SPEECH_MODEL): StudioState {
  const state = new StudioState();
  state.selectedModel = model;
  state.serveStatus = {
    state: "running_owned",
    model: model.slug,
    baseUrl: "http://127.0.0.1:8765/v1",
    port: 8765,
  };
  return state;
}

describe("StudioState text-to-speech send", () => {
  beforeEach(() => {
    mockListVoices.mockReset();
    mockGenerateSpeech.mockReset();
    mockGenerateImage.mockReset();
    mockSaveHistoryItem.mockClear();
  });

  test("speech models are usable in the workspace; the other unsupported families stay out", () => {
    expect(isWorkspaceSupportedCategory("TTS")).toBe(true);
    expect(isWorkspaceSupportedCategory("STT")).toBe(false);
    expect(isWorkspaceSupportedCategory("VIDEO")).toBe(false);
    expect(isWorkspaceSupportedCategory("UPSCALER")).toBe(false);
  });

  test("a send speaks the text with the chosen voice and shows the audio", async () => {
    mockListVoices.mockResolvedValue({
      object: "list",
      default: "voice_a",
      data: [{ id: "voice_a" }, { id: "voice_b" }],
    });
    mockGenerateSpeech.mockResolvedValueOnce(MEDIA);
    const state = makeRunningState();
    await state.voices.load(state.activeBaseUrl, SPEECH_MODEL.slug);
    state.voices.select("voice_b");

    await state.sendPrompt("Hello there");

    expect(mockGenerateSpeech).toHaveBeenCalledOnce();
    expect(mockGenerateSpeech.mock.calls[0][0]).toMatchObject({
      baseUrl: "http://127.0.0.1:8765/v1",
      model: SPEECH_MODEL.slug,
      input: "Hello there",
      voice: "voice_b",
    });
    expect(state.inferenceError).toBeNull();
    expect(state.messages.map((m) => m.role)).toEqual(["user", "assistant"]);
    expect(state.messages[1]).toMatchObject({
      content: "Hello there",
      mediaDataUrl: MEDIA.dataUrl,
      mediaPath: MEDIA.savedPath,
      mediaMime: "audio/wav",
    });
    expect(mockSaveHistoryItem).toHaveBeenCalledOnce();
  });

  test("several voices and no default: the send waits for a choice and nothing is sent", async () => {
    mockListVoices.mockResolvedValue({
      object: "list",
      default: null,
      data: [{ id: "voice_a" }, { id: "voice_b" }],
    });
    const state = makeRunningState();

    await expect(state.sendPrompt("Hello there")).resolves.toBe("Hello there");

    expect(mockListVoices).toHaveBeenCalledOnce();
    expect(mockGenerateSpeech).not.toHaveBeenCalled();
    expect(state.messages).toEqual([]);
    expect(state.inferenceError).toMatch(/voice/i);
    expect(state.generating).toBe(false);

    state.voices.select("voice_a");
    mockGenerateSpeech.mockResolvedValueOnce(MEDIA);
    await state.sendPrompt("Hello there");
    expect(mockGenerateSpeech.mock.calls[0][0].voice).toBe("voice_a");
  });

  test("a model without a voice list is spoken without a voice", async () => {
    mockListVoices.mockResolvedValue(null);
    mockGenerateSpeech.mockResolvedValueOnce(MEDIA);
    const state = makeRunningState();

    await state.sendPrompt("Hello there");

    expect(mockGenerateSpeech.mock.calls[0][0].voice).toBeNull();
    expect(state.messages).toHaveLength(2);
  });

  test("an engine refusal is shown as the engine said it", async () => {
    mockListVoices.mockResolvedValue(null);
    const refusal = 'Engine returned HTTP 400 Bad Request: {"error":{"param":"voice"}}';
    mockGenerateSpeech.mockRejectedValueOnce(refusal);
    const state = makeRunningState();

    await state.sendPrompt("Hello there");

    expect(state.inferenceError).toBe(refusal);
    expect(state.generating).toBe(false);
  });

  test("Stop pressed while the voices are read: the send stands down and nothing is sent", async () => {
    const read = deferred<VoiceList | null>();
    mockListVoices.mockReturnValueOnce(read.promise);
    const state = makeRunningState();

    const send = state.sendPrompt("Hello there");
    await vi.waitFor(() => expect(mockListVoices).toHaveBeenCalledOnce());
    await state.stopGeneration();
    read.resolve(null);

    await expect(send).resolves.toBeNull();
    expect(mockGenerateSpeech).not.toHaveBeenCalled();
    expect(state.messages).toEqual([]);
    expect(state.generating).toBe(false);
  });

  test("a failed voice read sends nothing, says why and gives the text back", async () => {
    mockListVoices.mockRejectedValueOnce(new Error("voices unreadable"));
    const state = makeRunningState();

    await expect(state.sendPrompt("Hello there")).resolves.toBe("Hello there");

    expect(mockGenerateSpeech).not.toHaveBeenCalled();
    expect(state.messages).toEqual([]);
    expect(state.inferenceError).toContain("voices unreadable");
    expect(state.generating).toBe(false);
  });

  test("a voice read that no longer belongs to the sent model sends nothing", async () => {
    const read = deferred<VoiceList | null>();
    mockListVoices.mockReturnValueOnce(read.promise);
    const state = makeRunningState();

    const send = state.sendPrompt("Hello there");
    await vi.waitFor(() => expect(mockListVoices).toHaveBeenCalledOnce());
    // Another model is chosen meanwhile: its voices replace the pending read.
    state.voices.reset();
    read.resolve({ object: "list", default: "voice_a", data: [{ id: "voice_a" }] });

    await expect(send).resolves.toBe("Hello there");
    expect(mockGenerateSpeech).not.toHaveBeenCalled();
    expect(state.messages).toEqual([]);
    expect(state.inferenceError).not.toBeNull();
  });

  test("another speech model's loaded voices never speak a send made for the first model", async () => {
    const firstRead = deferred<VoiceList | null>();
    mockListVoices
      .mockReturnValueOnce(firstRead.promise)
      .mockResolvedValueOnce({ object: "list", default: "voice_b", data: [{ id: "voice_b" }] });
    const state = makeRunningState();

    const send = state.sendPrompt("Hello there");
    await vi.waitFor(() => expect(mockListVoices).toHaveBeenCalledOnce());
    // The person switches to another speech model, whose voice list loads at once.
    await state.voices.load(state.activeBaseUrl, OTHER_SPEECH_MODEL.slug);
    expect(state.voices.list?.data.map((voice) => voice.id)).toEqual(["voice_b"]);
    firstRead.resolve({ object: "list", default: "voice_a", data: [{ id: "voice_a" }] });

    await expect(send).resolves.toBe("Hello there");
    expect(mockGenerateSpeech).not.toHaveBeenCalled();
    expect(state.messages).toEqual([]);
    expect(state.inferenceError).not.toBeNull();
    expect(state.generating).toBe(false);
  });

  test("a failed reload of a list read earlier sends nothing, though the earlier list is kept", async () => {
    mockListVoices.mockResolvedValueOnce({
      object: "list",
      default: "voice_a",
      data: [{ id: "voice_a" }],
    });
    const state = makeRunningState();
    await state.voices.load(state.activeBaseUrl, SPEECH_MODEL.slug);
    const reread = deferred<VoiceList | null>();
    mockListVoices.mockReturnValueOnce(reread.promise);
    const reload = state.voices.reload();

    const send = state.sendPrompt("Hello there");
    reread.reject(new Error("voices unreadable"));
    await reload;

    expect(state.voices.list?.data.map((voice) => voice.id)).toEqual(["voice_a"]);
    expect(state.voices.error).toBe("voices unreadable");
    await expect(send).resolves.toBe("Hello there");
    expect(mockListVoices).toHaveBeenCalledTimes(2);
    expect(mockGenerateSpeech).not.toHaveBeenCalled();
    expect(state.messages).toEqual([]);
    expect(state.inferenceError).toContain("voices unreadable");
  });

  test("a stopped send finishing late leaves Generating to the newer send still running", async () => {
    mockListVoices.mockResolvedValue(null);
    const spokenA = deferred<typeof MEDIA>();
    const spokenB = deferred<typeof MEDIA>();
    mockGenerateSpeech.mockReturnValueOnce(spokenA.promise).mockReturnValueOnce(spokenB.promise);
    const state = makeRunningState();

    const sendA = state.sendPrompt("First text");
    await vi.waitFor(() => expect(mockGenerateSpeech).toHaveBeenCalledOnce());
    await state.stopGeneration();
    expect(state.generating).toBe(false);
    const sendB = state.sendPrompt("Second text");
    await vi.waitFor(() => expect(mockGenerateSpeech).toHaveBeenCalledTimes(2));
    expect(state.generating).toBe(true);

    const shownBefore = [...state.messages];
    const savedBefore = mockSaveHistoryItem.mock.calls.length;
    spokenA.resolve({ ...MEDIA, savedPath: "/outputs/stopped.wav" });
    await sendA;
    expect(state.generating).toBe(true);
    // The stopped send neither replaces the shown turns nor saves its conversation.
    expect(state.messages).toEqual(shownBefore);
    expect(mockSaveHistoryItem.mock.calls.length).toBe(savedBefore);

    spokenB.resolve(MEDIA);
    await sendB;
    expect(state.generating).toBe(false);
    const paths = state.messages.map((m) => m.mediaPath).filter(Boolean);
    expect(paths).toEqual([MEDIA.savedPath]);
    expect(mockSaveHistoryItem.mock.calls.length).toBe(savedBefore + 1);
    const saved = JSON.stringify(mockSaveHistoryItem.mock.calls.at(-1));
    expect(saved).toContain("Second text");
    expect(saved).not.toContain("/outputs/stopped.wav");
  });

  const LATE_FAILURES: [string, () => Error][] = [
    ["an engine error", () => new Error("the stopped request failed")],
    [
      "a slow-plan consent request",
      () =>
        new SlowPlanConsentRequiredError({
          error: "slow_plan_consent_required",
          model: "hexgrad/Kokoro-82M",
          strategy: "cpu_offload",
          strategy_label: "CPU offload",
          estimate_s: 600,
          estimate_display: "~10m",
          estimate_rate: { value: 1, unit: "s/step" },
          message: "The stopped send asks for consent.",
        }),
    ],
  ];

  test.each(LATE_FAILURES)(
    "a stopped send failing late with %s changes neither the newer send's error, turns nor consent",
    async (_kind, failure) => {
      mockListVoices.mockResolvedValue(null);
      const spokenA = deferred<typeof MEDIA>();
      const spokenB = deferred<typeof MEDIA>();
      mockGenerateSpeech.mockReturnValueOnce(spokenA.promise).mockReturnValueOnce(spokenB.promise);
      const state = makeRunningState();

      const sendA = state.sendPrompt("First text");
      await vi.waitFor(() => expect(mockGenerateSpeech).toHaveBeenCalledOnce());
      await state.stopGeneration();
      const sendB = state.sendPrompt("Second text");
      await vi.waitFor(() => expect(mockGenerateSpeech).toHaveBeenCalledTimes(2));
      const shownBefore = [...state.messages];

      spokenA.reject(failure());
      await sendA;
      expect(state.inferenceError).toBeNull();
      expect(state.messages).toEqual(shownBefore);
      expect(state.pendingSlowPlanConsent).toBeNull();
      expect(state.generating).toBe(true);

      spokenB.resolve(MEDIA);
      await sendB;
      expect(state.inferenceError).toBeNull();
      expect(state.generating).toBe(false);
    },
  );

  test("the voice spoken is the one chosen when Send was pressed, not one picked meanwhile", async () => {
    mockListVoices.mockResolvedValueOnce({
      object: "list",
      default: "voice_a",
      data: [{ id: "voice_a" }, { id: "voice_b" }],
    });
    mockGenerateSpeech.mockResolvedValueOnce(MEDIA);
    const state = makeRunningState();
    await state.voices.load(state.activeBaseUrl, SPEECH_MODEL.slug);
    state.voices.select("voice_b");
    const reread = deferred<VoiceList | null>();
    mockListVoices.mockReturnValueOnce(reread.promise);
    const reload = state.voices.reload();

    const send = state.sendPrompt("Hello there");
    // While the voices are read again, the person picks another voice.
    state.voices.select("voice_a");
    reread.resolve({
      object: "list",
      default: "voice_a",
      data: [{ id: "voice_a" }, { id: "voice_b" }],
    });
    await reload;
    await send;

    expect(mockGenerateSpeech).toHaveBeenCalledOnce();
    expect(mockGenerateSpeech.mock.calls[0][0].voice).toBe("voice_b");
  });

  test("speech finishing after a new session completes its own conversation, not the new one", async () => {
    mockListVoices.mockResolvedValue(null);
    const spoken = deferred<typeof MEDIA>();
    mockGenerateSpeech.mockReturnValueOnce(spoken.promise);
    const state = makeRunningState();
    const conversationA = state.activeConversationId;

    const send = state.sendPrompt("Hello there");
    await vi.waitFor(() => expect(mockGenerateSpeech).toHaveBeenCalledOnce());
    state.newConversation();
    spoken.resolve(MEDIA);
    await send;

    expect(state.activeConversationId).not.toBe(conversationA);
    expect(state.messages).toEqual([]);
    expect(mockSaveHistoryItem).toHaveBeenCalledOnce();
    const record = mockSaveHistoryItem.mock.calls[0][0] as {
      id: string;
      messages: { role: string; mediaDataUrl?: string }[];
    };
    expect(record.id).toBe(conversationA);
    expect(record.messages.map((m) => m.role)).toEqual(["user", "assistant"]);
    expect(record.messages[1].mediaDataUrl).toBe(MEDIA.dataUrl);
  });

  test("an image finishing after a new session completes its own conversation, not the new one", async () => {
    const drawn = deferred<{ dataUrl: string; savedPath: string; mimeType: string }>();
    mockGenerateImage.mockReturnValueOnce(drawn.promise);
    const state = makeRunningState(IMAGE_MODEL);
    const conversationA = state.activeConversationId;

    const send = state.sendPrompt("A lighthouse");
    await vi.waitFor(() => expect(mockGenerateImage).toHaveBeenCalledOnce());
    state.newConversation();
    drawn.resolve({
      dataUrl: "data:image/png;base64,AA==",
      savedPath: "/o/i.png",
      mimeType: "image/png",
    });
    await send;

    expect(state.messages).toEqual([]);
    const record = mockSaveHistoryItem.mock.calls[0][0] as { id: string; messages: unknown[] };
    expect(record.id).toBe(conversationA);
    expect(record.messages).toHaveLength(2);
  });

  test("the voice choice blocks Send in chat mode only (the selector is hidden in Code mode)", async () => {
    mockListVoices.mockResolvedValue({
      object: "list",
      default: null,
      data: [{ id: "voice_a" }, { id: "voice_b" }],
    });
    const state = makeRunningState();
    await state.voices.load(state.activeBaseUrl, SPEECH_MODEL.slug);

    expect(state.voiceChoiceBlocksSend).toBe(true);
    state.workspaceMode = "code";
    expect(state.voiceChoiceBlocksSend).toBe(false);
    state.workspaceMode = "chat";
    state.voices.select("voice_a");
    expect(state.voiceChoiceBlocksSend).toBe(false);
  });
});

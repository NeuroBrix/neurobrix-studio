import { beforeEach, describe, expect, test, vi } from "vitest";
import type { SpeechRequest, VoiceList } from "#lib/services/speech.js";
import type { CatalogModel } from "#lib/services/studio.js";

const mockListVoices = vi.fn<(baseUrl: string) => Promise<VoiceList | null>>();
const mockGenerateSpeech =
  vi.fn<
    (request: SpeechRequest) => Promise<{ dataUrl: string; savedPath: string; mimeType: string }>
  >();
const mockSaveHistoryItem = vi.fn().mockResolvedValue(undefined);
const mockListHistory = vi.fn().mockResolvedValue([]);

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

function makeRunningState(): StudioState {
  const state = new StudioState();
  state.selectedModel = SPEECH_MODEL;
  state.serveStatus = {
    state: "running_owned",
    model: SPEECH_MODEL.slug,
    baseUrl: "http://127.0.0.1:8765/v1",
    port: 8765,
  };
  return state;
}

describe("StudioState text-to-speech send", () => {
  beforeEach(() => {
    mockListVoices.mockReset();
    mockGenerateSpeech.mockReset();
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

    await state.sendPrompt("Hello there");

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
});

import { beforeEach, describe, expect, test, vi } from "vitest";
import { i18n } from "#lib/i18n/index.svelte.js";
import { announced, sample } from "#lib/services/capabilities.fixture.js";
import type {
  CatalogModel,
  ConversationRecord,
  MediaReply,
  MediaRequest,
  ModelCapabilities,
  StreamEvent,
} from "#lib/services/studio.js";
import { SlowPlanConsentRequiredError } from "#lib/services/studio.js";

const mockStreamChat =
  vi.fn<(request: unknown, onEvent: (ev: StreamEvent) => void) => Promise<void>>();
const mockSaveHistoryItem = vi.fn<(record: ConversationRecord) => Promise<void>>();
const mockGenerateMedia = vi.fn<(request: MediaRequest) => Promise<MediaReply>>();

vi.mock("#lib/services/studio.js", async (importOriginal) => ({
  ...(await importOriginal<typeof import("#lib/services/studio.js")>()),
  streamChat: (request: unknown, onEvent: (ev: StreamEvent) => void) =>
    mockStreamChat(request, onEvent),
  generateMedia: (request: MediaRequest) => mockGenerateMedia(request),
  saveHistoryItem: (record: ConversationRecord) => mockSaveHistoryItem(record),
  // the saved conversation carries its model's name as its id here
  loadHistoryItem: async (id: string) => ({ id, modelSlug: id, mode: "chat", messages: [] }),
  listHistory: async () => [],
}));

import { StudioState } from "./studio.svelte.js";

const picture = sample("image", "a.png");
const sound = sample("audio", "a.wav");

function serving(category: string, capabilities: ModelCapabilities | null): StudioState {
  const model: CatalogModel = {
    slug: "org/model",
    name: "Model",
    org: "org",
    category,
    family: category.toLowerCase(),
    description: "",
    license: "Apache-2.0",
    fileSizeBytes: 1,
    installed: true,
    conversational: category === "VLM",
  };
  const state = new StudioState();
  state.selectedModel = model;
  state.serveStatus = {
    state: "running_owned",
    model: model.slug,
    baseUrl: "http://127.0.0.1:8765/v1",
    port: 8765,
    capabilities,
  };
  return state;
}

const made = (mimeType: string, savedPath: string) => ({
  dataUrl: `data:${mimeType};base64,AA`,
  savedPath,
  mimeType,
});

const slowPlan = new SlowPlanConsentRequiredError({
  error: "slow_plan_consent_required",
  model: "org/model",
  strategy: "cpu_offload",
  strategy_label: "CPU offload",
  estimate_s: null,
  estimate_display: null,
  estimate_rate: null,
  message: "slow",
});

describe("what each family of model is sent, and what its answer shows", () => {
  beforeEach(() => {
    i18n.setLocale("en");
    mockStreamChat.mockReset().mockImplementation(async (_request, onEvent) => {
      onEvent({ event: "delta", content: "A cat." });
      onEvent({ event: "done" });
    });
    mockSaveHistoryItem.mockReset().mockResolvedValue(undefined);
    mockGenerateMedia.mockReset().mockResolvedValue({ media: [] });
  });

  test("a chat message leaves with its files, once, and the history keeps them", async () => {
    const state = serving("VLM", announced("vlm", { inputs: { image: true } }));
    state.attachments = [picture];
    expect(await state.sendPrompt("What is this?")).toBe(true);
    expect(mockStreamChat.mock.calls[0][0]).toMatchObject({
      messages: [{ role: "user", content: "What is this?", attachments: [picture] }],
    });
    expect(state.attachments).toEqual([]);
    expect(state.messages[0].attachments).toEqual([picture]);
    await state.sendPrompt("And its colour?");
    expect(mockStreamChat.mock.calls[1][0]).toMatchObject({
      messages: [
        { content: "What is this?", attachments: [picture] },
        { role: "assistant" },
        { content: "And its colour?" },
      ],
    });
    expect(state.messages[2]).not.toHaveProperty("attachments");
  });

  test("a reply said aloud is asked for, heard beside its text, and resent as text", async () => {
    const speaks = announced("multimodal", {
      modes: ["text", "audio"],
      controls: { voices: { supported: true, items: [{ id: "Ethan" }], cloning: false } },
    });
    const state = serving("VLM", speaks);
    mockStreamChat.mockImplementation(async (_request, onEvent) => {
      onEvent({ event: "delta", content: "A cat." });
      onEvent({ event: "audio", ...made("audio/wav", "/out/speech_1.wav") });
      onEvent({ event: "done" });
    });
    state.mediaDraft = { reply_aloud: "true", voice: "Ethan" };
    await state.sendPrompt("What is this?");
    expect(mockStreamChat.mock.calls[0][0]).toMatchObject({
      fields: { modalities: ["text", "audio"], audio: { voice: "Ethan" } },
    });
    const answer = {
      content: "A cat.",
      spokenReply: true,
      mediaPath: "/out/speech_1.wav",
      mediaMime: "audio/wav",
    };
    expect(state.messages[1]).toMatchObject(answer);
    expect(mockSaveHistoryItem.mock.calls[0][0].messages[1]).toMatchObject(answer);
    state.mediaDraft = {};
    await state.sendPrompt("And now?");
    const second = mockStreamChat.mock.calls[1][0] as { messages: unknown[] };
    expect(second).not.toHaveProperty("fields");
    expect(second.messages[1]).toEqual({ role: "assistant", content: "A cat." });
  });

  test("a model that talks and draws is asked for an image, then talks again", async () => {
    const state = serving("VLM", announced("multimodal", { modes: ["text", "image"] }));
    mockGenerateMedia.mockResolvedValue({ media: [made("image/png", "/out/a.png")] });
    state.mediaDraft = { reply_as_image: "true" };
    await state.sendPrompt("A red fox.");
    expect(mockStreamChat).not.toHaveBeenCalled();
    const request = mockGenerateMedia.mock.calls[0][0];
    expect(request).toMatchObject({ route: "images", fields: { prompt: "A red fox." } });
    // its size, steps and guidance are its own, not the workspace's
    for (const key of ["size", "steps", "guidance_scale", "reply_as_image"]) {
      expect(request.fields).not.toHaveProperty(key);
    }
    expect(state.messages[1]).toMatchObject({ mediaPath: "/out/a.png", mediaMime: "image/png" });
    state.mediaDraft = { reply_as_image: "false" };
    await state.sendPrompt("What did you draw?");
    expect(mockStreamChat).toHaveBeenCalledTimes(1);
    expect(mockGenerateMedia).toHaveBeenCalledTimes(1);
  });

  test("a file alone is a message for a model that reads it, never in the code tab", async () => {
    const state = serving("VLM", announced("vlm", { inputs: { image: true } }));
    expect(state.sendsWithoutText).toBe(false);
    await state.sendPrompt("  ");
    expect(mockStreamChat).not.toHaveBeenCalled();
    state.attachments = [picture];
    expect(state.sendsWithoutText).toBe(true);
    await state.sendPrompt("");
    expect(mockStreamChat).toHaveBeenCalledTimes(1);
    state.attachments = [picture];
    state.workspaceMode = "code";
    expect(state.sendsWithoutText).toBe(false);
  });

  test("speech: the text and the voice leave, the sound comes back", async () => {
    const state = serving(
      "TTS",
      announced("tts", {
        controls: { voices: { supported: true, items: [{ id: "anna" }], cloning: false } },
      }),
    );
    state.settings.seed = 7;
    state.setMediaOption("voice", "anna");
    mockGenerateMedia.mockResolvedValue({ media: [made("audio/wav", "/out/s.wav")] });
    await state.sendPrompt("Hello there");
    expect(mockGenerateMedia).toHaveBeenCalledWith({
      baseUrl: "http://127.0.0.1:8765/v1",
      model: "org/model",
      route: "speech",
      fields: { seed: 7, input: "Hello there", voice: "anna" },
      acceptSlow: undefined,
    });
    expect(state.messages[1]).toMatchObject({
      role: "assistant",
      mediaMime: "audio/wav",
      mediaPath: "/out/s.wav",
    });
  });

  test("a transcription: the sound leaves with no text, its text is the answer", async () => {
    const state = serving("STT", announced("stt", { inputs: { required: ["audio"] } }));
    state.settings.seed = 7;
    state.setMediaOption("file", [sound]);
    mockGenerateMedia.mockResolvedValue({ media: [], text: "Good morning." });
    await state.sendPrompt("");
    expect(mockGenerateMedia.mock.calls[0][0]).toMatchObject({
      route: "transcriptions",
      fields: {},
      file: { name: "a.wav", dataUrl: sound.dataUrl },
    });
    expect(mockGenerateMedia.mock.calls[0][0].fields).toEqual({});
    expect(state.messages).toMatchObject([
      { role: "user", content: "", attachments: [sound] },
      { role: "assistant", content: "Good morning." },
    ]);
    expect(state.messages[1].mediaDataUrl).toBeUndefined();
  });

  test("a silent recording has an empty answer, not none", async () => {
    const state = serving("STT", announced("stt"));
    state.setMediaOption("file", [sound]);
    mockGenerateMedia.mockResolvedValue({ media: [], text: "" });
    await state.sendPrompt("");
    expect(state.messages).toHaveLength(2);
  });

  test("a video leaves with its start image, and none of the image settings", async () => {
    const state = serving(
      "VIDEO",
      announced("video", {
        modes: ["i2v"],
        controls: { negativePrompt: true },
      }),
    );
    state.negativePrompt = " blurry ";
    state.setMediaOption("input_image", [picture]);
    mockGenerateMedia.mockResolvedValue({ media: [made("video/mp4", "/out/v.mp4")] });
    await state.sendPrompt("It runs");
    const { fields, route } = mockGenerateMedia.mock.calls[0][0];
    expect(route).toBe("videos");
    expect(fields).toMatchObject({
      prompt: "It runs",
      input_image: picture.dataUrl,
      negative_prompt: "blurry",
    });
    expect(fields).not.toHaveProperty("size");
    expect(fields).not.toHaveProperty("steps");
    expect(state.messages[0].attachments).toEqual([picture]);
    expect(state.messages[1].mediaMime).toBe("video/mp4");
  });

  test("an upscaler takes the image alone, and none of the image settings", async () => {
    const state = serving("UPSCALER", announced("upscaler", { inputs: { image: true } }));
    state.settings.seed = null;
    state.setMediaOption("input_image", [picture]);
    state.setMediaOption("outscale", "4");
    await state.sendPrompt("");
    expect(mockGenerateMedia.mock.calls[0][0]).toMatchObject({ route: "images" });
    expect(mockGenerateMedia.mock.calls[0][0].fields).toEqual({
      input_image: picture.dataUrl,
      outscale: 4,
    });
  });

  test("an image takes the settings, an option typed wins, an image given keeps its size", async () => {
    const state = serving("IMAGE", announced("image", { inputs: { image: true } }));
    Object.assign(state.settings, {
      imageSize: "1024x1024",
      imageSteps: 20,
      imageGuidanceScale: 3.5,
      seed: 7,
    });
    state.setMediaOption("steps", "4");
    state.negativePrompt = "blurry";
    await state.sendPrompt("A fox");
    expect(mockGenerateMedia.mock.calls[0][0].fields).toEqual({
      prompt: "A fox",
      size: "1024x1024",
      steps: 4,
      guidance_scale: 3.5,
      seed: 7,
    });
    state.setMediaOption("input_image", [picture]);
    await state.sendPrompt("In snow");
    expect(mockGenerateMedia.mock.calls[1][0].fields).not.toHaveProperty("size");
    // taken back: the size of the settings is said again
    state.setMediaOption("input_image", []);
    await state.sendPrompt("In rain");
    expect(mockGenerateMedia.mock.calls[2][0].fields).toHaveProperty("size", "1024x1024");
  });

  test("an empty field keeps the default the engine announces, never the setting", async () => {
    const state = serving(
      "IMAGE",
      announced("image", {
        controls: { resolution: { defaultWidth: 512, defaultHeight: 768 } },
        defaults: { steps: 4, guidance_scale: 0, seed: 1 },
      }),
    );
    Object.assign(state.settings, { imageGuidanceScale: 3.5, seed: 7 });
    await state.sendPrompt("A fox");
    expect(mockGenerateMedia.mock.calls[0][0].fields).toEqual({ prompt: "A fox", seed: 7 });
    state.setMediaOption("steps", "8");
    await state.sendPrompt("A fox");
    expect(mockGenerateMedia.mock.calls[1][0].fields).toMatchObject({ steps: 8 });
  });

  test("a late image is kept in the conversation that asked for it, not in the one shown", async () => {
    const state = serving("IMAGE", null);
    const asked = state.activeConversationId;
    let reply: (reply: MediaReply) => void = () => undefined;
    mockGenerateMedia.mockReturnValueOnce(new Promise((resolve) => (reply = resolve)));
    const sent = state.sendPrompt("A fox");
    await vi.waitFor(() => expect(mockGenerateMedia).toHaveBeenCalled());
    state.newConversation();
    reply({ media: [made("image/png", "/1.png")] });
    await sent;
    expect(state.messages).toEqual([]);
    expect(mockSaveHistoryItem).toHaveBeenCalledTimes(1);
    expect(mockSaveHistoryItem.mock.calls[0][0]).toMatchObject({
      id: asked,
      title: "A fox",
      messages: [{ content: "A fox" }, { mediaPath: "/1.png" }],
    });
  });

  test("a late chat answer is kept in the conversation that asked for it", async () => {
    const state = serving("VLM", announced("vlm"));
    const asked = state.activeConversationId;
    let end: () => void = () => undefined;
    mockStreamChat.mockImplementationOnce(async (_request, onEvent) => {
      onEvent({ event: "delta", content: "A " });
      await new Promise<void>((resolve) => (end = resolve));
      onEvent({ event: "delta", content: "cat." });
    });
    const sent = state.sendPrompt("What is this?");
    await vi.waitFor(() => expect(state.messages[1]?.content).toBe("A "));
    state.newConversation();
    end();
    await sent;
    expect(state.messages).toEqual([]);
    expect(mockSaveHistoryItem.mock.calls[0][0]).toMatchObject({
      id: asked,
      messages: [{ content: "What is this?" }, { content: "A cat." }],
    });
  });

  test("a saved conversation opened on another model leaves the files and options behind", async () => {
    const state = serving("STT", announced("stt"));
    state.attachments = [picture];
    state.setMediaOption("file", [sound]);
    await state.openConversation("org/model");
    expect(state.mediaDraft).toEqual({ file: [sound] });
    expect(state.attachments).toEqual([]);
    state.selectedModel = serving("STT", null).selectedModel;
    await state.openConversation("org/other");
    expect(state.mediaDraft).toEqual({});
  });

  test("several results are several answers", async () => {
    const state = serving("IMAGE", null);
    mockGenerateMedia.mockResolvedValue({
      media: [made("image/png", "/1.png"), made("image/png", "/2.png")],
    });
    await state.sendPrompt("Two foxes");
    expect(state.messages.map((message) => message.mediaPath)).toEqual([
      undefined,
      "/1.png",
      "/2.png",
    ]);
  });

  test("a missing input is named in the user's language and nothing is sent or shown", async () => {
    i18n.setLocale("fr");
    const state = serving(
      "VIDEO",
      announced("video", { inputs: { image: true, required: ["image"] } }),
    );
    expect(await state.sendPrompt("It runs")).toBe(false);
    expect(state.inferenceError).toBe("Ce modèle a besoin de : Image de départ.");
    expect(state.messages).toEqual([]);
    expect(state.generating).toBe(false);
    expect(mockGenerateMedia).not.toHaveBeenCalled();
    state.setMediaOption("input_image", [picture]);
    state.setMediaOption("flow_shift", "much");
    expect(await state.sendPrompt("It runs")).toBe(false);
    expect(state.inferenceError).toContain("flow_shift");
  });

  test("a slow plan gives the files back on Cancel and sends them again on Accept", async () => {
    const state = serving("VLM", announced("vlm", { inputs: { image: true } }));
    state.attachments = [picture];
    mockStreamChat.mockRejectedValueOnce(slowPlan);
    await state.sendPrompt("What is this?");
    expect(state.pendingSlowPlanConsent).not.toBeNull();
    expect(state.attachments).toEqual([picture]);
    expect(state.messages).toEqual([]);
    state.attachments = [];
    await state.confirmSlowPlanConsent();
    expect(mockStreamChat.mock.calls[1][0]).toMatchObject({
      acceptSlow: true,
      messages: [{ attachments: [picture] }],
    });
  });

  test("a slow plan accepted sends the options as they were", async () => {
    const state = serving("TTS", announced("tts"));
    state.setMediaOption("language", "fr");
    mockGenerateMedia.mockRejectedValueOnce(slowPlan);
    await state.sendPrompt("Bonjour");
    state.setMediaOption("language", "en");
    await state.confirmSlowPlanConsent();
    expect(mockGenerateMedia.mock.calls[1][0]).toMatchObject({
      acceptSlow: true,
      fields: { language: "fr" },
    });
  });

  test("another model starts without the files and options of the last one", async () => {
    const state = serving("STT", announced("stt"));
    state.attachments = [picture];
    state.setMediaOption("file", [sound]);
    const current = state.selectedModel as CatalogModel;
    state.selectModel(current);
    expect(state.mediaDraft).toEqual({ file: [sound] });
    state.selectModel({ ...current, slug: "org/other" });
    expect(state.mediaDraft).toEqual({});
    expect(state.attachments).toEqual([]);
  });

  test("a new conversation starts without the files of the last one", () => {
    const state = serving("VLM", announced("vlm", { inputs: { image: true } }));
    state.attachments = [picture];
    state.newConversation();
    expect(state.attachments).toEqual([]);
  });
});

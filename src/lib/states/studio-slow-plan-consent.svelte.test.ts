import { beforeEach, describe, expect, test, vi } from "vitest";
import type { CatalogModel, SlowPlanConsentPayload, StreamEvent } from "#lib/services/studio.js";
import { SlowPlanConsentRequiredError } from "#lib/services/studio.js";

const mockStreamChat =
  vi.fn<
    (
      request: { model: string; acceptSlow?: boolean },
      onEvent: (ev: StreamEvent) => void,
    ) => Promise<void>
  >();
const mockGenerateImage =
  vi.fn<
    (request: {
      model: string;
      prompt: string;
      acceptSlow?: boolean;
    }) => Promise<{ dataUrl: string; savedPath: string; mimeType: string }>
  >();
const mockSaveHistoryItem = vi.fn().mockResolvedValue(undefined);
const mockListHistory = vi.fn().mockResolvedValue([]);

vi.mock("#lib/services/studio.js", async (importOriginal) => {
  const actual = await importOriginal<typeof import("#lib/services/studio.js")>();
  return {
    ...actual,
    streamChat: (
      request: Parameters<typeof actual.streamChat>[0],
      onEvent: Parameters<typeof actual.streamChat>[1],
    ) => mockStreamChat(request, onEvent),
    generateImage: (request: Parameters<typeof actual.generateImage>[0]) =>
      mockGenerateImage(request),
    saveHistoryItem: (...args: unknown[]) => mockSaveHistoryItem(...args),
    listHistory: () => mockListHistory(),
  };
});

import { StudioState } from "./studio.svelte.js";

const CHAT_MODEL: CatalogModel = {
  slug: "Qwen/Qwen2.5-32B-Instruct",
  name: "Qwen 2.5 32B Instruct",
  org: "Qwen",
  category: "LLM",
  family: "llm",
  description: "Large language model",
  license: "Apache-2.0",
  fileSizeBytes: 20 * 1024 * 1024 * 1024,
  installed: true,
  conversational: true,
};

const IMAGE_MODEL: CatalogModel = {
  slug: "FLUX.1-dev",
  name: "FLUX.1 Dev",
  org: "black-forest-labs",
  category: "IMAGE",
  family: "image",
  description: "Image generation model",
  license: "FLUX-Non-Commercial",
  fileSizeBytes: 18 * 1024 * 1024 * 1024,
  installed: true,
  conversational: false,
};

const CONSENT_PAYLOAD: SlowPlanConsentPayload = {
  error: "slow_plan_consent_required",
  model: "Qwen/Qwen2.5-32B-Instruct",
  strategy: "cpu_offload",
  strategy_label: "CPU offload (weights streamed from system RAM)",
  estimate_s: 7200,
  estimate_display: "~2h 00m (~0.4 tok/s)",
  estimate_rate: { value: 0.4, unit: "tok/s" },
  message:
    "Loading Qwen/Qwen2.5-32B-Instruct requires CPU offload. This may take a very long time.",
};

function makeRunningState(model: CatalogModel): StudioState {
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

describe("StudioState slow-plan consent flow", () => {
  beforeEach(() => {
    mockStreamChat.mockReset();
    mockGenerateImage.mockReset();
    mockSaveHistoryItem.mockClear();
    mockListHistory.mockClear();
  });

  test("HTTP 409 opens pendingSlowPlanConsent; Cancel clears modal, restores draft, and does not resend", async () => {
    const state = makeRunningState(CHAT_MODEL);
    mockStreamChat.mockRejectedValueOnce(new SlowPlanConsentRequiredError(CONSENT_PAYLOAD));

    await state.sendPrompt("Explain quantum error correction");

    expect(state.pendingSlowPlanConsent?.payload).toEqual(CONSENT_PAYLOAD);
    expect(state.pendingSlowPlanConsent?.prompt).toBe("Explain quantum error correction");
    expect(state.messages).toEqual([]);
    expect(state.inferenceError).toBeNull();
    expect(state.generating).toBe(false);
    expect(mockStreamChat).toHaveBeenCalledTimes(1);
    expect(mockStreamChat.mock.calls[0][0].acceptSlow).toBeUndefined();

    const restoredDraft = state.cancelSlowPlanConsent();
    expect(restoredDraft).toBe("Explain quantum error correction");
    expect(state.pendingSlowPlanConsent).toBeNull();
    expect(mockStreamChat).toHaveBeenCalledTimes(1);
    expect(state.messages).toEqual([]);
  });

  test("Accept resends the exact chat request with acceptSlow: true and succeeds", async () => {
    const state = makeRunningState(CHAT_MODEL);
    mockStreamChat
      .mockRejectedValueOnce(new SlowPlanConsentRequiredError(CONSENT_PAYLOAD))
      .mockImplementationOnce(async (_request, onEvent) => {
        onEvent({ event: "delta", content: "Hello after consent!" });
        onEvent({ event: "done" });
      });

    await state.sendPrompt("Say hello");
    expect(state.pendingSlowPlanConsent?.payload).toEqual(CONSENT_PAYLOAD);

    await state.confirmSlowPlanConsent();

    expect(state.pendingSlowPlanConsent).toBeNull();
    expect(mockStreamChat).toHaveBeenCalledTimes(2);
    expect(mockStreamChat.mock.calls[0][0].acceptSlow).toBeUndefined();
    expect(mockStreamChat.mock.calls[1][0].acceptSlow).toBe(true);
    expect(state.inferenceError).toBeNull();
    expect(state.messages).toHaveLength(2);
    expect(state.messages[0]).toMatchObject({ role: "user", content: "Say hello" });
    expect(state.messages[1]).toMatchObject({
      role: "assistant",
      content: "Hello after consent!",
    });
  });

  test("Image generation HTTP 409 opens consent modal and Accept retries generateImage with acceptSlow: true", async () => {
    const state = makeRunningState(IMAGE_MODEL);
    const imageConsent: SlowPlanConsentPayload = {
      ...CONSENT_PAYLOAD,
      model: IMAGE_MODEL.slug,
      strategy: "full_cpu",
      strategy_label: "Full CPU execution",
      estimate_s: null,
      estimate_display: "unknown",
      estimate_rate: null,
    };

    mockGenerateImage
      .mockRejectedValueOnce(new SlowPlanConsentRequiredError(imageConsent))
      .mockResolvedValueOnce({
        dataUrl: "data:image/png;base64,AAAA",
        savedPath: "/tmp/image_1.png",
        mimeType: "image/png",
      });

    await state.sendPrompt("A red fox in snow");
    expect(state.pendingSlowPlanConsent?.payload).toEqual(imageConsent);
    expect(state.messages).toEqual([]);

    await state.confirmSlowPlanConsent();

    expect(state.pendingSlowPlanConsent).toBeNull();
    expect(mockGenerateImage).toHaveBeenCalledTimes(2);
    expect(mockGenerateImage.mock.calls[0][0].acceptSlow).toBeUndefined();
    expect(mockGenerateImage.mock.calls[1][0].acceptSlow).toBe(true);
    expect(state.messages).toHaveLength(2);
    expect(state.messages[1]).toMatchObject({
      role: "assistant",
      mediaDataUrl: "data:image/png;base64,AAAA",
      mediaPath: "/tmp/image_1.png",
    });
  });

  test("switching conversations during an in-flight 409 does not overwrite the active conversation messages", async () => {
    const state = makeRunningState(CHAT_MODEL);
    state.messages = [
      { id: "msg-a1", role: "user", content: "Conversation A message", createdAt: 1 },
    ];

    let rejectInFlight!: (err: unknown) => void;
    mockStreamChat.mockImplementationOnce(
      () =>
        new Promise<void>((_resolve, reject) => {
          rejectInFlight = reject;
        }),
    );

    const pendingSend = state.sendPrompt("Prompt in conversation A");
    // Wait a microtask so sendPrompt has appended messages and entered streamChat.
    await Promise.resolve();
    await Promise.resolve();

    // User switches to a new conversation B while A's request is still in flight.
    state.newConversation();
    const convBMessage = {
      id: "msg-b1",
      role: "user" as const,
      content: "Conversation B message",
      createdAt: 2,
    };
    state.messages = [convBMessage];

    // Conversation A's in-flight request now fails with HTTP 409 slow-plan consent.
    rejectInFlight(new SlowPlanConsentRequiredError(CONSENT_PAYLOAD));
    await pendingSend;

    expect(state.messages).toEqual([convBMessage]);
    expect(state.inferenceError).toBeNull();
    expect(state.pendingSlowPlanConsent?.payload).toEqual(CONSENT_PAYLOAD);
  });
});

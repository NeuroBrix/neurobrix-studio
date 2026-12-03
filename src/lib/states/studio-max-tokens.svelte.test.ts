import { beforeEach, describe, expect, test, vi } from "vitest";
import type { CatalogModel, StreamEvent } from "#lib/services/studio.js";
import { estimatePromptTokens } from "#lib/services/studio.js";

const mockStreamChat =
  vi.fn<(request: Record<string, unknown>, onEvent: (ev: StreamEvent) => void) => Promise<void>>();
const mockSaveHistoryItem = vi.fn().mockResolvedValue(undefined);
const mockListHistory = vi.fn().mockResolvedValue([]);

vi.mock("#lib/services/studio.js", async (importOriginal) => {
  const actual = await importOriginal<typeof import("#lib/services/studio.js")>();
  return {
    ...actual,
    streamChat: (
      request: Parameters<typeof actual.streamChat>[0],
      onEvent: Parameters<typeof actual.streamChat>[1],
    ) => mockStreamChat(request as Record<string, unknown>, onEvent),
    saveHistoryItem: (...args: unknown[]) => mockSaveHistoryItem(...args),
    listHistory: () => mockListHistory(),
  };
});

import { StudioState } from "./studio.svelte.js";

const TINYLLAMA_MODEL: CatalogModel = {
  slug: "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
  name: "TinyLlama 1.1B Chat v1.0",
  org: "TinyLlama",
  category: "LLM",
  family: "llm",
  description: "Compact 2048-context language model",
  license: "Apache-2.0",
  fileSizeBytes: 2_100_000_000,
  contextLength: 2048,
  installed: true,
  conversational: true,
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

describe("StudioState sendPrompt maxTokens handling", () => {
  beforeEach(() => {
    mockStreamChat.mockReset();
    mockStreamChat.mockResolvedValue(undefined);
    mockSaveHistoryItem.mockClear();
    mockListHistory.mockClear();
  });

  test("default settings omit maxTokens completely on chat requests", async () => {
    const state = makeRunningState(TINYLLAMA_MODEL);

    await state.sendPrompt("What is the capital of France?");

    expect(mockStreamChat).toHaveBeenCalledTimes(1);
    const req = mockStreamChat.mock.calls[0][0];
    expect("maxTokens" in req).toBe(false);
  });

  test("explicit user maxTokens within model context is forwarded", async () => {
    const state = makeRunningState(TINYLLAMA_MODEL);
    state.settings = { ...state.settings, maxTokens: 256 };

    await state.sendPrompt("What is the capital of France?");

    expect(mockStreamChat).toHaveBeenCalledTimes(1);
    const req = mockStreamChat.mock.calls[0][0];
    expect(req.maxTokens).toBe(256);
    expect(req.contextLength).toBe(2048);
  });

  test("explicit user maxTokens exceeding contextLength - prompt is clamped", async () => {
    const state = makeRunningState(TINYLLAMA_MODEL);
    state.settings = { ...state.settings, maxTokens: 4096 };
    const prompt = "What is the capital of France?";
    const estimated = estimatePromptTokens([{ role: "user", content: prompt }]);

    await state.sendPrompt(prompt);

    expect(mockStreamChat).toHaveBeenCalledTimes(1);
    const req = mockStreamChat.mock.calls[0][0];
    expect(req.maxTokens).toBe(2048 - estimated);
  });
});

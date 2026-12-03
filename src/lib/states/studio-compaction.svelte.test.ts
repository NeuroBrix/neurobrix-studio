import { beforeEach, describe, expect, test, vi } from "vitest";
import type { CatalogModel, StreamEvent } from "#lib/services/studio.js";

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

describe("StudioState adopts the engine's compaction", () => {
  beforeEach(() => {
    mockStreamChat.mockReset();
    mockSaveHistoryItem.mockClear();
    mockListHistory.mockClear();
  });

  test("a reply that compacted marks the conversation, and the next request sends the engine's head verbatim", async () => {
    const state = makeRunningState(TINYLLAMA_MODEL);
    mockStreamChat.mockImplementationOnce(async (_req, onEvent) => {
      onEvent({ event: "delta", content: "Paris." });
    });
    await state.sendPrompt("Capital of France?");
    mockStreamChat.mockImplementationOnce(async (_req, onEvent) => {
      onEvent({ event: "delta", content: "Rome." });
      onEvent({
        event: "compaction",
        compactedMessages: 2,
        summary: "France: Paris.",
        header: "[Compacted:]",
        replaces: 3,
        messages: [{ role: "user", content: "ENGINE HEAD" }],
      });
    });
    await state.sendPrompt("And of Italy?");

    expect(state.messages.map((m) => m.content)).toEqual([
      "Capital of France?",
      "Paris.",
      "And of Italy?",
      "Rome.",
    ]);
    expect(state.messages.map((m) => m.compaction !== undefined)).toEqual([
      false,
      false,
      true,
      false,
    ]);
    expect(state.inferenceError).toBeNull();

    mockStreamChat.mockImplementationOnce(async () => {});
    await state.sendPrompt("Thanks");
    const req = mockStreamChat.mock.calls[2][0];
    expect(req.messages).toEqual([
      { role: "user", content: "ENGINE HEAD" },
      { role: "assistant", content: "Rome." },
      { role: "user", content: "Thanks" },
    ]);
  });

  test("an announcement that does not fit what was sent is said, and the conversation is left as it was", async () => {
    const state = makeRunningState(TINYLLAMA_MODEL);
    mockStreamChat.mockImplementationOnce(async (_req, onEvent) => {
      onEvent({
        event: "compaction",
        compactedMessages: 8,
        summary: "s",
        header: "h",
        replaces: 9,
        messages: [{ role: "user", content: "H" }],
      });
    });
    await state.sendPrompt("Hi");
    expect(state.inferenceError).toMatch(/replaces 9 of the 1/);
    expect(state.messages.some((m) => m.compaction)).toBe(false);
  });
});

describe("StudioState keeps what the engine says of an answer", () => {
  beforeEach(() => {
    mockStreamChat.mockReset();
  });

  test("a reply with the engine's note that ended at its bound is kept on the answer", async () => {
    const state = makeRunningState(TINYLLAMA_MODEL);
    mockStreamChat.mockImplementationOnce(async (_req, onEvent) => {
      onEvent({ event: "note", text: "max_tokens 9000 is past the context" });
      onEvent({ event: "delta", content: "Paris" });
      onEvent({ event: "finish", reason: "length" });
    });
    await state.sendPrompt("Capital of France?");
    const answer = state.messages[1];
    expect(answer.content).toBe("Paris");
    expect(answer.engineNote).toBe("max_tokens 9000 is past the context");
    expect(answer.finishReason).toBe("length");
    expect(state.messages[0].engineNote).toBeUndefined();
  });
});

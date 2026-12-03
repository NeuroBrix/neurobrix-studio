import { beforeEach, describe, expect, test, vi } from "vitest";

const mockInvoke = vi.fn();

vi.mock("@tauri-apps/api/core", () => {
  class MockChannel<T> {
    onmessage: ((event: T) => void) | null = null;
  }
  return {
    Channel: MockChannel,
    invoke: (...args: unknown[]) => mockInvoke(...args),
    isTauri: () => true,
  };
});

import {
  DEFAULT_SETTINGS,
  estimatePromptTokens,
  resolveChatMaxTokens,
  streamChat,
} from "./studio.js";

describe("chat max_tokens default omission and metadata-driven clamping", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
    mockInvoke.mockResolvedValue(undefined);
  });

  test("DEFAULT_SETTINGS leaves maxTokens unset (null) instead of hardcoding a token limit", () => {
    expect(DEFAULT_SETTINGS.maxTokens).toBeNull();
  });

  test("streamChat omits maxTokens from the IPC payload when unset or null", async () => {
    await streamChat(
      {
        baseUrl: "http://127.0.0.1:8765/v1",
        model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
        messages: [{ role: "user", content: "What is the capital of France?" }],
        maxTokens: null,
      },
      () => {},
    );

    expect(mockInvoke).toHaveBeenCalledTimes(1);
    const [, args] = mockInvoke.mock.calls[0] as [string, { request: Record<string, unknown> }];
    const serialized = JSON.parse(JSON.stringify(args.request)) as Record<string, unknown>;
    expect("maxTokens" in serialized).toBe(false);
    expect("max_tokens" in serialized).toBe(false);
  });

  test("streamChat forwards an explicit user maxTokens when it fits within model context", async () => {
    await streamChat(
      {
        baseUrl: "http://127.0.0.1:8765/v1",
        model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
        messages: [{ role: "user", content: "What is the capital of France?" }],
        maxTokens: 256,
        contextLength: 2048,
      },
      () => {},
    );

    expect(mockInvoke).toHaveBeenCalledTimes(1);
    const [, args] = mockInvoke.mock.calls[0] as [string, { request: Record<string, unknown> }];
    expect(args.request.maxTokens).toBe(256);
  });

  test("streamChat clamps explicit maxTokens to model contextLength minus estimated prompt tokens", async () => {
    const messages = [{ role: "user", content: "What is the capital of France?" }];
    const estimatedPrompt = estimatePromptTokens(messages);

    await streamChat(
      {
        baseUrl: "http://127.0.0.1:8765/v1",
        model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
        messages,
        maxTokens: 4096,
        contextLength: 2048,
      },
      () => {},
    );

    expect(mockInvoke).toHaveBeenCalledTimes(1);
    const [, args] = mockInvoke.mock.calls[0] as [string, { request: Record<string, unknown> }];
    expect(args.request.maxTokens).toBe(2048 - estimatedPrompt);
    expect((args.request.maxTokens as number) + estimatedPrompt).toBeLessThanOrEqual(2048);
  });

  test("resolveChatMaxTokens never applies a hardcoded fallback when contextLength is unknown", () => {
    expect(resolveChatMaxTokens(null, 2048, 22)).toBeUndefined();
    expect(resolveChatMaxTokens(undefined, 2048, 22)).toBeUndefined();
    expect(resolveChatMaxTokens(8192, null, 22)).toBe(8192);
    expect(resolveChatMaxTokens(8192, undefined, 22)).toBe(8192);
  });
});

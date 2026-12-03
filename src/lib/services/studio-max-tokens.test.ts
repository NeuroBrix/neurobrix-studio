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
  CURRENT_SETTINGS_SCHEMA_VERSION,
  DEFAULT_SETTINGS,
  loadSettings,
  migrateSettings,
  type StudioSettings,
  streamChat,
} from "./studio.js";

describe("chat max_tokens default omission and settings migration", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
    mockInvoke.mockResolvedValue(undefined);
  });

  test("DEFAULT_SETTINGS leaves maxTokens unset (null) and sets current schemaVersion", () => {
    expect(DEFAULT_SETTINGS.maxTokens).toBeNull();
    expect(DEFAULT_SETTINGS.schemaVersion).toBe(CURRENT_SETTINGS_SCHEMA_VERSION);
  });

  test("streamChat omits maxTokens from the IPC payload when unset, null, or zero", async () => {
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

  test("streamChat forwards an explicit user maxTokens verbatim", async () => {
    await streamChat(
      {
        baseUrl: "http://127.0.0.1:8765/v1",
        model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
        messages: [{ role: "user", content: "What is the capital of France?" }],
        maxTokens: 4096,
      },
      () => {},
    );

    expect(mockInvoke).toHaveBeenCalledTimes(1);
    const [, args] = mockInvoke.mock.calls[0] as [string, { request: Record<string, unknown> }];
    expect(args.request.maxTokens).toBe(4096);
  });

  test("legacy settings without schemaVersion clear the old hardcoded 2048 maxTokens", async () => {
    const legacy: StudioSettings = { ...DEFAULT_SETTINGS, maxTokens: 2048 };
    delete legacy.schemaVersion;

    const migrated = migrateSettings(legacy);
    expect(migrated.maxTokens).toBeNull();
    expect(migrated.schemaVersion).toBe(CURRENT_SETTINGS_SCHEMA_VERSION);

    mockInvoke.mockResolvedValueOnce(legacy);
    const loaded = await loadSettings();
    expect(loaded.maxTokens).toBeNull();
    expect(loaded.schemaVersion).toBe(CURRENT_SETTINGS_SCHEMA_VERSION);
  });

  test("legacy settings without schemaVersion preserve a non-default user maxTokens", () => {
    const legacy: StudioSettings = { ...DEFAULT_SETTINGS, maxTokens: 512 };
    delete legacy.schemaVersion;

    const migrated = migrateSettings(legacy);
    expect(migrated.maxTokens).toBe(512);
    expect(migrated.schemaVersion).toBe(CURRENT_SETTINGS_SCHEMA_VERSION);
  });

  test("migrated settings with schemaVersion 1 preserve an explicit 2048 maxTokens", () => {
    const v1: StudioSettings = {
      ...DEFAULT_SETTINGS,
      schemaVersion: 1,
      maxTokens: 2048,
    };

    const result = migrateSettings(v1);
    expect(result.maxTokens).toBe(2048);
    expect(result.schemaVersion).toBe(1);
  });
});

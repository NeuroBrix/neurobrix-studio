import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { CatalogModel } from "#lib/services/studio.js";

const native = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {
    onmessage: ((event: unknown) => void) | null = null;
  },
  invoke: (...args: unknown[]) => native.invoke(...args),
  isTauri: () => true,
}));

import { studio } from "./studio.svelte.js";

const TINY: CatalogModel = {
  slug: "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
  name: "TinyLlama 1.1B Chat",
  org: "TinyLlama",
  category: "LLM",
  family: "llm",
  description: "Small local chat model",
  license: "Apache-2.0",
  fileSizeBytes: 2_200_000_000,
  installed: true,
  conversational: true,
};

const QWEN: CatalogModel = {
  ...TINY,
  slug: "Qwen/Qwen2.5-Coder-7B-Instruct",
  name: "Qwen 2.5 Coder 7B",
  org: "Qwen",
};

type Call = [string, Record<string, unknown> | undefined];

/** The serve daemon Studio owns, as the native side answers it. */
function nativeServe(opts: { startFails?: string } = {}): Call[] {
  const calls: Call[] = [];
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    calls.push([command, args]);
    if (command === "serve_start") {
      const model = (args?.config as { model: string } | undefined)?.model;
      if (opts.startFails) return { state: "failed", reason: opts.startFails };
      return { state: "running_owned", model, baseUrl: "http://127.0.0.1:8765/v1", port: 8765 };
    }
    if (command === "serve_stop") return { state: "stopped", port: 8765 };
    if (command === "inference_chat_stream") return;
    if (command === "history_save" || command === "history_list") return [];
    return undefined;
  });
  return calls;
}

const started = (calls: Call[]) =>
  calls
    .filter(([c]) => c === "serve_start")
    .map(([, a]) => (a?.config as { model: string } | undefined)?.model);

describe("Loading and unloading a model", () => {
  beforeEach(() => {
    studio.serveStatus = { state: "stopped", port: 8765 };
    studio.serveStarting = false;
    studio.selectedModel = null;
    studio.workspaceMode = "chat";
    studio.messages = [];
    studio.modelLoadLine = null;
  });
  afterEach(() => {
    native.invoke.mockReset();
  });

  test("selecting a model does not load it", () => {
    const calls = nativeServe();
    studio.selectModel(TINY);
    expect(studio.selectedModel?.slug).toBe(TINY.slug);
    expect(started(calls)).toEqual([]);
    expect(studio.modelState).toEqual({ state: "unloaded" });
  });

  test("Load loads the selected model and the state reads Ready", async () => {
    const calls = nativeServe();
    studio.selectModel(TINY);
    await studio.loadSelectedModel();
    expect(started(calls)).toEqual([TINY.slug]);
    expect(studio.modelState).toEqual({ state: "ready" });
  });

  test("sending with nothing loaded loads the model inline, with no question asked", async () => {
    const calls = nativeServe();
    studio.selectModel(TINY);
    await studio.sendPrompt("What is the capital of France?");
    expect(started(calls)).toEqual([TINY.slug]);
    expect(calls.some(([c]) => c === "inference_chat_stream")).toBe(true);
    expect(studio.modelLoadLine).toMatchObject({ model: TINY.name, phase: "ready" });
    expect("pendingStartConfirm" in studio).toBe(false);
  });

  test("switching model unloads the loaded one and loads the new one, with one inline line", async () => {
    const calls = nativeServe();
    studio.serveStatus = {
      state: "running_owned",
      model: TINY.slug,
      baseUrl: "http://127.0.0.1:8765/v1",
      port: 8765,
    };
    studio.selectModel(QWEN);
    expect(studio.modelState).toEqual({ state: "unloaded", loaded: TINY.slug });
    await studio.sendPrompt("Write a function.");
    expect(started(calls)).toEqual([QWEN.slug]);
    expect(studio.modelLoadLine).toMatchObject({
      model: QWEN.name,
      replaced: TINY.slug,
      phase: "ready",
    });
  });

  test("Unload stops the loaded model", async () => {
    const calls = nativeServe();
    studio.selectModel(TINY);
    await studio.loadSelectedModel();
    await studio.unloadModel();
    expect(calls.some(([c]) => c === "serve_stop")).toBe(true);
    expect(studio.modelState).toEqual({ state: "unloaded" });
  });

  test("a load that fails shows the reason as the model state", async () => {
    nativeServe({ startFails: "Not enough memory for this plan." });
    studio.selectModel(TINY);
    await studio.loadSelectedModel();
    expect(studio.modelState).toEqual({
      state: "error",
      reason: "Not enough memory for this plan.",
    });
  });
});

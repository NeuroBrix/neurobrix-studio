import { describe, expect, test, vi } from "vitest";
import type { CatalogModel } from "#lib/services/studio.js";
import { studio } from "./studio.svelte.js";

const SAMPLE_MODEL: CatalogModel = {
  slug: "TinyLlama-1.1B-Chat-v1.0",
  name: "TinyLlama 1.1B Chat",
  org: "TinyLlama",
  category: "LLM",
  family: "llm",
  description: "Small local chat model",
  license: "Apache-2.0",
  fileSizeBytes: Math.round(2.1 * 1024 * 1024 * 1024),
  installed: true,
  conversational: true,
};

const SECOND_MODEL: CatalogModel = {
  ...SAMPLE_MODEL,
  slug: "Qwen2.5-Coder-7B-Instruct",
  name: "Qwen 2.5 Coder 7B",
  org: "Qwen",
  fileSizeBytes: Math.round(14.5 * 1024 * 1024 * 1024),
};

describe("StudioStore start-on-send confirmation", () => {
  test("selecting an installed model only updates selectedModel and never auto-starts serving", async () => {
    studio.selectedModel = null;
    studio.serveStatus = { state: "stopped", port: 8765 };
    studio.serveStarting = false;
    studio.pendingStartConfirm = null;
    studio.inferenceError = "Previous error";

    const ensureServingSpy = vi.spyOn(studio, "ensureServing");
    try {
      studio.selectModel(SECOND_MODEL);

      expect(studio.selectedModel).toEqual(SECOND_MODEL);
      expect(studio.inferenceError).toBeNull();
      expect(studio.serveStarting).toBe(false);
      expect(studio.serveStatus).toEqual({ state: "stopped", port: 8765 });
      expect(ensureServingSpy).not.toHaveBeenCalled();

      // Sending a prompt afterwards still asks for explicit confirmation.
      await studio.sendPrompt("Write a unit test");
      expect(studio.pendingStartConfirm).toEqual({
        model: SECOND_MODEL,
        prompt: "Write a unit test",
      });
      expect(ensureServingSpy).not.toHaveBeenCalled();
    } finally {
      ensureServingSpy.mockRestore();
      studio.cancelPendingStart();
    }
  });

  test("sending with an idle engine asks for confirmation instead of starting silently", async () => {
    studio.selectedModel = SAMPLE_MODEL;
    studio.serveStatus = { state: "stopped", port: 8765 };
    studio.pendingStartConfirm = null;
    studio.generating = false;
    studio.nibuxRunning = false;

    await studio.sendPrompt("Hello world");

    expect(studio.pendingStartConfirm).toEqual({
      model: SAMPLE_MODEL,
      prompt: "Hello world",
    });
    expect(studio.serveStarting).toBe(false);
    expect(studio.generating).toBe(false);

    const restored = studio.cancelPendingStart();
    expect(restored).toBe("Hello world");
    expect(studio.pendingStartConfirm).toBeNull();
    expect(studio.serveStarting).toBe(false);
  });

  test("a pending model start cannot bypass confirmation even if serveStatus still names selectedModel", async () => {
    studio.selectedModel = SAMPLE_MODEL;
    studio.serveStatus = {
      state: "running_owned",
      model: SAMPLE_MODEL.slug,
      baseUrl: "http://127.0.0.1:8765/v1",
      port: 8765,
    };
    studio.serveStarting = true;
    studio.pendingStartConfirm = null;
    studio.generating = false;
    studio.nibuxRunning = false;

    await studio.sendPrompt("Switch while starting");

    expect(studio.pendingStartConfirm).toEqual({
      model: SAMPLE_MODEL,
      prompt: "Switch while starting",
    });
    expect(studio.generating).toBe(false);

    studio.cancelPendingStart();
    studio.serveStarting = false;
  });
});

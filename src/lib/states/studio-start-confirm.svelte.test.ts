import { describe, expect, test } from "vitest";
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

describe("StudioStore start-on-send confirmation", () => {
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

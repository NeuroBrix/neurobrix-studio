import { afterEach, describe, expect, test, vi } from "vitest";
import type { CatalogModel, ImportProgressEvent } from "#lib/services/studio.js";

const native = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {
    onmessage: ((event: unknown) => void) | null = null;
  },
  invoke: (...args: unknown[]) => native.invoke(...args),
  isTauri: () => true,
}));

import { i18n } from "#lib/i18n/index.svelte.js";
import { DEFAULT_SETTINGS } from "#lib/services/studio.js";
import { studio } from "./studio.svelte.js";

const OLD_MODEL: CatalogModel = {
  slug: "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
  name: "TinyLlama-1.1B-Chat-v1.0",
  org: "TinyLlama",
  category: "LLM",
  family: "llm",
  description: "Test model",
  license: "Apache-2.0",
  fileSizeBytes: 2_200_000_000,
  installed: true,
  conversational: true,
};

/** The engine's own refusal of a container in an older format, as `serve` reports it. */
const ENGINE_REFUSAL =
  "NBX CONTAINER VERSION: container 'TinyLlama-1.1B-Chat-v1.0' uses outdated container format " +
  "(legacy nbx_version='0.1', missing nbx_container_version); NeuroBrix 0.7.0 requires " +
  "nbx_container_version='0.2'.";

describe("A model whose container is outside the engine's range", () => {
  afterEach(() => {
    native.invoke.mockReset();
    studio.closeDownloadModal();
    studio.outdatedModel = null;
    studio.engineOutdatedModel = null;
    studio.inferenceError = null;
    studio.serveStatus = { state: "stopped", port: DEFAULT_SETTINGS.servePort };
  });

  test("a local 0.2 model is served when the engine runs 0.2..0.2, even if the hub has 0.3", async () => {
    // The catalog reads the engine range: inside it there is no fit, whatever the hub serves.
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "serve_start") {
        return { state: "running_owned", port: DEFAULT_SETTINGS.servePort, model: OLD_MODEL.slug };
      }
      throw new Error(`unexpected command ${command}`);
    });

    await studio.ensureServing({ ...OLD_MODEL, containerFit: null });

    expect(native.invoke).toHaveBeenCalledWith("serve_start", expect.anything());
    expect(studio.outdatedModel).toBeNull();
    expect(studio.engineOutdatedModel).toBeNull();
    expect(studio.inferenceError).toBeNull();
  });

  test("a container below the engine range is offered the model update, without serving it", async () => {
    native.invoke.mockImplementation(async (command: string) => {
      throw new Error(`unexpected command ${command}`);
    });

    await studio.ensureServing({
      ...OLD_MODEL,
      containerFit: { kind: "modelOlder", local: "0.1", min: "0.2" },
    });

    expect(native.invoke).not.toHaveBeenCalled();
    expect(studio.outdatedModel?.slug).toBe(OLD_MODEL.slug);
    expect(studio.engineOutdatedModel).toBeNull();
    expect(studio.inferenceError).toBe(i18n.t.workspace.outdatedModel);
    expect(studio.serveStarting).toBe(false);
  });

  test("a container above the engine range is offered the engine update, without serving it", async () => {
    const calls: string[] = [];
    native.invoke.mockImplementation(async (command: string) => {
      calls.push(command);
      if (command === "engine_upgrade") return { success: true, message: "updated" };
      if (command === "settings_load") return DEFAULT_SETTINGS;
      if (command === "catalog_fetch") {
        return {
          families: [{ id: "LLM", models: [{ ...OLD_MODEL, containerFit: null }] }],
          totalModels: 1,
          installedCount: 1,
          hubReachable: true,
        };
      }
      throw new Error(`unexpected command ${command}`);
    });
    const NEWER = {
      ...OLD_MODEL,
      containerFit: { kind: "engineOlder", local: "0.3", max: "0.2" },
    } as const;

    await studio.ensureServing(NEWER);

    expect(calls).toEqual([]);
    expect(studio.engineOutdatedModel?.slug).toBe(OLD_MODEL.slug);
    expect(studio.outdatedModel).toBeNull();
    expect(studio.inferenceError).toBe(i18n.t.workspace.engineOutdated);

    await studio.updateEngineForModel();

    expect(calls).toContain("engine_upgrade");
    expect(calls).not.toContain("catalog_import_model");
    expect(studio.engineOutdatedModel).toBeNull();
    expect(studio.inferenceError).toBeNull();
  });

  test("a container version Studio cannot read is refused by name, without serving it", async () => {
    native.invoke.mockImplementation(async (command: string) => {
      throw new Error(`unexpected command ${command}`);
    });

    await studio.ensureServing({
      ...OLD_MODEL,
      containerFit: { kind: "refused", reason: "supported_container_versions: no `max` version" },
    });

    expect(native.invoke).not.toHaveBeenCalled();
    expect(studio.inferenceError).toContain(i18n.t.workspace.containerVersionRefused);
    expect(studio.inferenceError).toContain("supported_container_versions: no `max` version");
  });

  test("the engine's refusal offers to update the model and keeps the engine's message", async () => {
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "serve_start") {
        return { state: "failed", reason: ENGINE_REFUSAL };
      }
      throw new Error(`unexpected command ${command}`);
    });

    await studio.ensureServing(OLD_MODEL);
    studio.noteServeFailure(OLD_MODEL);

    expect(studio.outdatedModel?.slug).toBe(OLD_MODEL.slug);
    expect(studio.inferenceError).toContain(ENGINE_REFUSAL);
  });

  test("Update this model downloads it again from the Hub, replacing the installed copy", async () => {
    const imports: unknown[] = [];
    native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "catalog_import_model") {
        imports.push({ slug: args?.slug, force: args?.force });
        const channel = args?.onEvent as { onmessage: ((ev: ImportProgressEvent) => void) | null };
        channel.onmessage?.({ event: "completed", slug: OLD_MODEL.slug });
        return;
      }
      if (command === "catalog_fetch") {
        return {
          families: [{ id: "LLM", models: [OLD_MODEL] }],
          totalModels: 1,
          installedCount: 1,
          hubReachable: true,
        };
      }
      throw new Error(`unexpected command ${command}`);
    });
    studio.outdatedModel = OLD_MODEL;

    studio.updateOutdatedModel();
    expect(studio.pendingDownloadModel?.slug).toBe(OLD_MODEL.slug);
    await studio.confirmHubDownload();

    expect(imports).toEqual([{ slug: OLD_MODEL.slug, force: true }]);
    expect(studio.outdatedModel).toBeNull();
  });
});

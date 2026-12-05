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

import { studio } from "./studio.svelte.js";

const BIG_MODEL: CatalogModel = {
  slug: "Tongyi-MAI/Z-Image-Turbo",
  name: "Z-Image-Turbo",
  org: "Tongyi-MAI",
  category: "IMAGE",
  family: "Z-Image",
  description: "Test model",
  license: "Apache-2.0",
  fileSizeBytes: 30_000_000_000,
  installed: false,
  conversational: false,
};

/** A download that runs until Studio asks to cancel it, as the engine's import does. */
function runningDownload(): { cancelCalls: unknown[] } {
  const seen = { cancelCalls: [] as unknown[] };
  let stop: (() => void) | null = null;
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === "catalog_import_model") {
      const channel = args?.onEvent as {
        onmessage: ((ev: ImportProgressEvent) => void) | null;
      };
      channel.onmessage?.({ event: "started", slug: BIG_MODEL.slug });
      channel.onmessage?.({
        event: "log",
        line: "3%|▎ | 0.9G/30G",
        replace: false,
        stream: "stderr",
      });
      await new Promise<void>((resolve) => {
        stop = resolve;
      });
      channel.onmessage?.({ event: "cancelled", slug: BIG_MODEL.slug });
      throw new Error("Download stopped.");
    }
    if (command === "catalog_cancel_import") {
      seen.cancelCalls.push(args);
      stop?.();
      return true;
    }
    throw new Error(`unexpected command ${command}`);
  });
  return seen;
}

describe("Stopping a model download", () => {
  afterEach(() => {
    native.invoke.mockReset();
    studio.closeDownloadModal();
  });

  test("Cancel during a download stops the import by name and is not reported as a failure", async () => {
    studio.openDownloadModal(BIG_MODEL);
    const seen = runningDownload();
    const download = studio.confirmHubDownload();
    await vi.waitFor(() => expect(studio.downloading).toBe(true));

    await studio.cancelHubDownload();
    await download;

    expect(seen.cancelCalls).toEqual([{ slug: BIG_MODEL.slug }]);
    expect(studio.downloading).toBe(false);
    expect(studio.downloadCancelled).toBe(true);
    expect(studio.downloadError).toBeNull();
    expect(studio.downloadSuccess).toBe(false);
    expect(studio.pendingDownloadModel).not.toBeNull();
  });

  test("closing the dialog during a download that then fails keeps the dialog open with the error", async () => {
    studio.openDownloadModal(BIG_MODEL);
    let stop: (() => void) | null = null;
    native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "catalog_import_model") {
        const channel = args?.onEvent as {
          onmessage: ((ev: ImportProgressEvent) => void) | null;
        };
        channel.onmessage?.({ event: "started", slug: BIG_MODEL.slug });
        await new Promise<void>((resolve) => {
          stop = resolve;
        });
        channel.onmessage?.({
          event: "failed",
          slug: BIG_MODEL.slug,
          reason: "Model import failed (exit code: 1) — the disk is full",
        });
        throw new Error("Model import failed (exit code: 1) — the disk is full");
      }
      if (command === "catalog_cancel_import") {
        stop?.();
        return true;
      }
      throw new Error(`unexpected command ${command}`);
    });
    const download = studio.confirmHubDownload();
    await vi.waitFor(() => expect(studio.downloading).toBe(true));

    await studio.closeDownloadModal();
    await download;

    expect(studio.downloading).toBe(false);
    expect(studio.pendingDownloadModel?.slug).toBe(BIG_MODEL.slug);
    expect(studio.downloadError).toContain("the disk is full");
  });

  test("closing the dialog during a download stops it and closes", async () => {
    studio.openDownloadModal(BIG_MODEL);
    const seen = runningDownload();
    const download = studio.confirmHubDownload();
    await vi.waitFor(() => expect(studio.downloading).toBe(true));

    await studio.closeDownloadModal();
    await download;

    expect(seen.cancelCalls).toEqual([{ slug: BIG_MODEL.slug }]);
    expect(studio.downloading).toBe(false);
    expect(studio.pendingDownloadModel).toBeNull();
  });

  test("closing after completion while catalog refresh is still running dismisses without cancelling", async () => {
    studio.openDownloadModal(BIG_MODEL);
    let finishCatalog!: () => void;
    const cancelCalls: unknown[] = [];
    native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "catalog_import_model") {
        const channel = args?.onEvent as {
          onmessage: ((ev: ImportProgressEvent) => void) | null;
        };
        channel.onmessage?.({ event: "started", slug: BIG_MODEL.slug });
        channel.onmessage?.({ event: "completed", slug: BIG_MODEL.slug });
        return undefined;
      }
      if (command === "catalog_fetch") {
        await new Promise<void>((resolve) => {
          finishCatalog = resolve;
        });
        return { families: [], totalModels: 0, installedCount: 0, hubReachable: true };
      }
      if (command === "catalog_cancel_import") {
        cancelCalls.push(args);
        return true;
      }
      throw new Error(`unexpected command ${command}`);
    });

    const download = studio.confirmHubDownload();
    await vi.waitFor(() => expect(studio.downloadSuccess).toBe(true));
    expect(studio.downloading).toBe(true);

    await studio.cancelHubDownload();
    expect(cancelCalls).toEqual([]);

    await studio.closeDownloadModal();
    expect(cancelCalls).toEqual([]);
    expect(studio.pendingDownloadModel).toBeNull();
    expect(studio.downloadSuccess).toBe(false);

    finishCatalog();
    await download;
    expect(studio.downloading).toBe(false);
    expect(cancelCalls).toEqual([]);
  });
});

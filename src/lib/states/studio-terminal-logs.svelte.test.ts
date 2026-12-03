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

import { DEFAULT_SETTINGS } from "#lib/services/studio.js";
import { studio } from "./studio.svelte.js";

const SAMPLE_MODEL: CatalogModel = {
  slug: "Qwen/Qwen3-8B",
  name: "Qwen3 8B",
  org: "Qwen",
  category: "LLM",
  family: "Qwen3",
  description: "Test model",
  license: "Apache-2.0",
  fileSizeBytes: 14_800_000_000,
  installed: false,
  conversational: true,
};

describe("StudioStore terminal output normalization", () => {
  afterEach(() => {
    native.invoke.mockReset();
    studio.closeDownloadModal();
    studio.dismissEngineMaintenance();
  });

  test("hub download logs render tqdm carriage-return progress in place across chunks", async () => {
    studio.openDownloadModal(SAMPLE_MODEL);
    native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "catalog_import_model") {
        const channel = args?.onEvent as { onmessage: ((ev: ImportProgressEvent) => void) | null };
        channel.onmessage?.({ event: "started", slug: SAMPLE_MODEL.slug });
        channel.onmessage?.({ event: "log", line: "Downloading Qwen/Qwen3-8B...\n" });
        channel.onmessage?.({
          event: "log",
          line: "0%|          | 0.00/14.8G [00:00<?, ?B/s]\r15%|█▌        | 2.22/14.8G [00:05<00:28, 440MB/s]\r",
        });
        channel.onmessage?.({
          event: "log",
          line: "100%|██████████| 14.8G/14.8G [00:33<00:00, 448MB/s]\nDone.\n",
        });
        channel.onmessage?.({ event: "completed", slug: SAMPLE_MODEL.slug });
        return;
      }
      if (command === "catalog_fetch") {
        return {
          families: [{ id: "Qwen3", models: [{ ...SAMPLE_MODEL, installed: true }] }],
          totalModels: 1,
          installedCount: 1,
          hubReachable: true,
        };
      }
      throw new Error(`unexpected command ${command}`);
    });

    await studio.confirmHubDownload();

    expect(studio.downloadLogs).toEqual([
      "Downloading Qwen/Qwen3-8B...",
      "100%|██████████| 14.8G/14.8G [00:33<00:00, 448MB/s]",
      "Done.",
    ]);
  });

  test("engine install/setup failure diagnostics and fullLog collapse bare carriage returns", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, autoCheckUpdates: true };
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "engine_discovery") return { state: "absent" };
      if (command === "engine_upgrade") {
        return {
          success: false,
          message: "The engine was installed, but its setup (neurobrix setup) failed.",
          diagnostics: "Downloading wheel 10%\rDownloading wheel 50%\rERROR: checksum mismatch",
          fullLog:
            "Step 1\r\nDownloading wheel 10%\rDownloading wheel 100%\r\nERROR: checksum mismatch\r\n",
        };
      }
      if (command === "settings_load") return { ...DEFAULT_SETTINGS };
      throw new Error(`unexpected command ${command}`);
    });

    await studio.maintainEngine();

    expect(studio.upgradeOutcome).toEqual({
      success: false,
      message: "The engine was installed, but its setup (neurobrix setup) failed.",
      diagnostics: "ERROR: checksum mismatch",
      fullLog: "Step 1\nDownloading wheel 100%\nERROR: checksum mismatch",
    });
    expect(studio.engineMaintenance).toEqual({
      phase: "failed",
      message: "The engine was installed, but its setup (neurobrix setup) failed.",
      diagnostics: "ERROR: checksum mismatch",
      fullLog: "Step 1\nDownloading wheel 100%\nERROR: checksum mismatch",
    });
  });
});

import { afterEach, describe, expect, test, vi } from "vitest";
import type { CatalogModel, ImportProgressEvent, NibuxStreamEvent } from "#lib/services/studio.js";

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

describe("StudioStore terminal log updates", () => {
  afterEach(() => {
    native.invoke.mockReset();
    studio.closeDownloadModal();
    studio.dismissEngineMaintenance();
    studio.selectedModel = null;
    studio.activeProjectMemory = null;
    studio.serveStatus = { state: "stopped", port: DEFAULT_SETTINGS.servePort };
    studio.nibuxLogs = [];
  });

  test("hub download logs apply Rust replace updates per stream without clobbering interleaved stderr", async () => {
    studio.openDownloadModal(SAMPLE_MODEL);
    native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "catalog_import_model") {
        const channel = args?.onEvent as {
          onmessage: ((ev: ImportProgressEvent) => void) | null;
        };
        channel.onmessage?.({ event: "started", slug: SAMPLE_MODEL.slug });
        channel.onmessage?.({
          event: "log",
          line: "Downloading Qwen/Qwen3-8B...",
          replace: false,
          stream: "stdout",
        });
        channel.onmessage?.({
          event: "log",
          line: "0%|          | 0.00/14.8G [00:00<?, ?B/s]",
          replace: false,
          stream: "stdout",
        });
        channel.onmessage?.({
          event: "log",
          line: "warning: retrying mirror",
          replace: false,
          stream: "stderr",
        });
        channel.onmessage?.({
          event: "log",
          line: "100%|██████████| 14.8G/14.8G [00:33<00:00, 448MB/s]",
          replace: true,
          stream: "stdout",
        });
        channel.onmessage?.({
          event: "log",
          line: "Done.",
          replace: false,
          stream: "stdout",
        });
        channel.onmessage?.({ event: "completed", slug: SAMPLE_MODEL.slug });
        return;
      }
      if (command === "catalog_fetch") {
        return {
          families: [{ id: "Qwen3", models: [{ ...SAMPLE_MODEL, installed: true }] }],
          totalModels: 1,
          hubReachable: true,
        };
      }
      throw new Error(`unexpected command ${command}`);
    });

    await studio.confirmHubDownload();

    expect(studio.downloadLogs).toEqual([
      "Downloading Qwen/Qwen3-8B...",
      "100%|██████████| 14.8G/14.8G [00:33<00:00, 448MB/s]",
      "warning: retrying mirror",
      "Done.",
    ]);
  });

  test("nibux logs apply Rust replace updates independently for interleaved stdout and stderr", async () => {
    studio.selectedModel = { ...SAMPLE_MODEL, installed: true };
    studio.serveStatus = {
      state: "running_owned",
      model: SAMPLE_MODEL.slug,
      baseUrl: "http://127.0.0.1:8765/v1",
      port: 8765,
    };
    studio.activeProjectMemory = {
      projectId: "proj_1",
      rootPath: "/tmp/demo-project",
      instructionsMarkdown: "",
      memoryFiles: [],
    };

    native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "nibux_run") {
        const channel = args?.onEvent as {
          onmessage: ((ev: NibuxStreamEvent) => void) | null;
        };
        const taskId = String((args?.request as { taskId?: string } | undefined)?.taskId ?? "t1");
        channel.onmessage?.({ event: "started", task_id: taskId });
        channel.onmessage?.({
          event: "stdout",
          task_id: taskId,
          line: "10% building",
          replace: false,
        });
        channel.onmessage?.({
          event: "stderr",
          task_id: taskId,
          line: "warning: slow disk",
          replace: false,
        });
        channel.onmessage?.({
          event: "stdout",
          task_id: taskId,
          line: "100% built",
          replace: true,
        });
        channel.onmessage?.({
          event: "stdout",
          task_id: taskId,
          line: "All checks passed.",
          replace: false,
        });
        channel.onmessage?.({ event: "exited", task_id: taskId, exit_code: 0 });
        return;
      }
      throw new Error(`unexpected command ${command}`);
    });

    await studio.launchNibux("run tests", {
      access: "edits",
      workingDir: "/tmp/demo-project",
    });

    expect(studio.nibuxLogs.map(({ stream, text }) => ({ stream, text }))).toEqual([
      { stream: "system", text: '$ nibux exec "run tests" --model Qwen/Qwen3-8B' },
      { stream: "stdout", text: "100% built" },
      { stream: "stderr", text: "warning: slow disk" },
      { stream: "stdout", text: "All checks passed." },
      { stream: "system", text: "[exited: 0]" },
    ]);
  });

  test("engine install/setup failure displays Rust-normalized diagnostics and fullLog directly", async () => {
    studio.settings = { ...DEFAULT_SETTINGS, autoCheckUpdates: true };
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "engine_discovery") return { state: "absent" };
      if (command === "engine_upgrade") {
        return {
          success: false,
          message: "The engine was installed, but its setup (neurobrix setup) failed.",
          diagnostics: "ERROR: checksum mismatch",
          fullLog: "Step 1\nDownloading wheel 100%\nERROR: checksum mismatch",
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

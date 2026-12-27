import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { CatalogModel, NibuxStreamEvent, ProjectMemory } from "#lib/services/studio.js";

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

const SAMPLE_MODEL: CatalogModel = {
  slug: "Qwen/Qwen3-8B",
  name: "Qwen3 8B",
  org: "Qwen",
  category: "LLM",
  family: "Qwen3",
  description: "Test model",
  license: "Apache-2.0",
  fileSizeBytes: 14_800_000_000,
  installed: true,
  conversational: true,
};

const PROJECT: ProjectMemory = {
  projectId: "proj_1",
  rootPath: "/tmp/demo-project",
  instructionsMarkdown: "",
  memoryFiles: [],
};

/** A served model, and an NBX Code that writes `output` then ends with `exitCode`. */
function nativeCode(exitCode: number, output: { line: string; replace?: boolean }[] = []) {
  const runs: Record<string, unknown>[] = [];
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === "nibux_run") {
      runs.push(args?.request as Record<string, unknown>);
      const channel = args?.onEvent as { onmessage: ((ev: NibuxStreamEvent) => void) | null };
      const taskId = String(runs.at(-1)?.taskId ?? "t1");
      for (const said of output) {
        channel.onmessage?.({ event: "stdout", task_id: taskId, ...said });
      }
      channel.onmessage?.({ event: "exited", task_id: taskId, exit_code: exitCode });
      return;
    }
    return undefined;
  });
  return runs;
}

describe("What a Code task may do", () => {
  beforeEach(() => {
    studio.selectedModel = SAMPLE_MODEL;
    studio.workspaceMode = "code";
    studio.serveStatus = {
      state: "running_owned",
      model: SAMPLE_MODEL.slug,
      baseUrl: "http://127.0.0.1:8765/v1",
      port: DEFAULT_SETTINGS.servePort,
    };
    studio.activeProjectMemory = PROJECT;
    studio.nibuxLogs = [];
    studio.inferenceError = null;
  });
  afterEach(() => {
    native.invoke.mockReset();
    studio.cancelCodeAccess();
    studio.selectedModel = null;
    studio.activeProjectMemory = null;
    studio.workspaceMode = "chat";
    studio.serveStatus = { state: "stopped", port: DEFAULT_SETTINGS.servePort };
  });

  test("asks first: nothing runs until the person answers, nor after a refusal", async () => {
    const runs = nativeCode(0);
    await studio.sendPrompt("write a file");
    expect(studio.pendingCodeAccess).toEqual({
      prompt: "write a file",
      workingDir: PROJECT.rootPath,
    });
    expect(studio.cancelCodeAccess()).toBe("write a file");
    expect(runs).toEqual([]);
  });

  test.each([
    ["read", "read-only", "default"],
    ["edits", "project", "edits"],
    ["commands", "project", "free"],
  ] as const)(
    "the answer %s runs with sandbox %s and approve %s",
    async (access, sandbox, approve) => {
      const runs = nativeCode(0);
      await studio.sendPrompt("write a file");
      await studio.confirmCodeAccess(access);
      expect(runs).toHaveLength(1);
      expect(runs[0]).toMatchObject({ workingDir: PROJECT.rootPath, sandbox, approve });
      // The answer was for that task only.
      await studio.sendPrompt("another file");
      expect(studio.pendingCodeAccess?.prompt).toBe("another file");
    },
  );

  test("a task that ends in error is said not done", async () => {
    nativeCode(1);
    await studio.sendPrompt("write a file");
    await studio.confirmCodeAccess("edits");
    const last = studio.nibuxLogs.at(-1);
    expect(last?.stream).toBe("stderr");
    expect(last?.text).toContain(i18n.t.workspace.codeNotDone);
  });

  const decision = (tool: string, verdict: string) =>
    JSON.stringify({ event: "decision", tool, verdict, rule: null, level: "read-only" });
  const end = { line: '{"answer":"I wrote it.","event":"end","outcome":"done"}' };

  test.each([
    ["ask", 0],
    ["deny", 0],
    ["ask", 7],
  ])(
    "a call refused (%s) is a task not done, whatever the exit code (%i)",
    async (verdict, code) => {
      const whole = decision("create", verdict);
      // The line first comes cut, then whole in its place; enough lines follow to push it off the screen.
      const later = Array.from({ length: 3000 }, () => ({ line: '{"event":"text","text":"x"}' }));
      nativeCode(code, [
        { line: whole.slice(0, 30) },
        { line: whole, replace: true },
        { line: whole },
        ...later,
        end,
      ]);
      await studio.sendPrompt("write a file");
      await studio.confirmCodeAccess("read");
      expect(studio.nibuxLogs.some((entry) => entry.text === whole)).toBe(false);
      const last = studio.nibuxLogs.at(-1);
      expect(last?.stream).toBe("stderr");
      expect(last?.text).toBe(`[exited: ${code}] ${i18n.t.workspace.codeRefused} create`);
    },
  );

  test("a call allowed, or one that failed, is not a refusal", async () => {
    nativeCode(0, [
      { line: decision("shell", "allow") },
      // Another event may carry a verdict and the word: only a decision is one.
      { line: '{"event":"result","tool":"shell","verdict":"deny","output":"decision"}' },
      {
        line: '{"event":"result","tool":"shell","is_error":true,"output":"\\"decision\\" \\"ask\\""}',
      },
      end,
    ]);
    await studio.sendPrompt("write a file");
    await studio.confirmCodeAccess("commands");
    expect(studio.nibuxLogs.at(-1)).toMatchObject({ stream: "system", text: "[exited: 0]" });
  });

  test("without a project folder the task is refused in words", async () => {
    const runs = nativeCode(0);
    studio.activeProjectMemory = null;
    await studio.sendPrompt("write a file");
    expect(studio.pendingCodeAccess).toBeNull();
    expect(studio.inferenceError).toBe(i18n.t.workspace.codeNeedsProject);
    expect(runs).toEqual([]);
  });
});

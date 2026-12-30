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
    studio.codeMessages = [];
    studio.codeSessionPath = null;
    studio.inferenceError = null;
  });
  afterEach(() => {
    native.invoke.mockReset();
    studio.cancelCodeAccess();
    studio.cancelSlowPlanConsent();
    studio.codeMessages = [];
    studio.codeSessionPath = null;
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

  test("renders multi-turn Code chat with tool cards, zero raw JSON, and resumes sessionPath", async () => {
    const runs = nativeCode(0, [
      { line: '{"event":"call","tool":"read","arguments":"{\\"path\\":\\"villes.txt\\"}"}' },
      { line: '{"event":"result","tool":"read","is_error":false,"output":"Paris\\nLyon"}' },
      {
        line: JSON.stringify({
          event: "end",
          outcome: "done",
          answer: "I read villes.txt and found 2 cities.",
          session: "/tmp/demo-project/.nibux/session-42.jsonl",
        }),
      },
    ]);

    await studio.sendPrompt("Read villes.txt");
    await studio.confirmCodeAccess("read");

    expect(studio.codeSessionPath).toBe("/tmp/demo-project/.nibux/session-42.jsonl");
    expect(studio.codeMessages).toHaveLength(2);
    expect(studio.codeMessages[0]).toMatchObject({ role: "user", content: "Read villes.txt" });
    expect(studio.codeMessages[1]).toMatchObject({
      role: "assistant",
      content: "I read villes.txt and found 2 cities.",
      status: "done",
    });
    expect(studio.codeMessages[1].steps).toHaveLength(1);
    expect(studio.codeMessages[1].steps?.[0]).toMatchObject({
      tool: "read",
      title: "Read villes.txt",
      status: "done",
      output: "Paris\nLyon",
    });
    // Zero raw JSON displayed in assistant content
    expect(studio.codeMessages[1].content).not.toContain('{"event"');

    // Second turn automatically passes resume: codeSessionPath
    await studio.sendPrompt("Now write total.txt");
    await studio.confirmCodeAccess("edits");
    expect(runs).toHaveLength(2);
    expect(runs[1]).toMatchObject({ resume: "/tmp/demo-project/.nibux/session-42.jsonl" });
    expect(studio.codeMessages).toHaveLength(4);

    // New session resets codeSessionPath and thread
    studio.newCodeSession();
    expect(studio.codeSessionPath).toBeNull();
    expect(studio.codeMessages).toEqual([]);
  });

  test("handles exit 75 needs_consent without duplicating turns and retries with acceptSlow", async () => {
    const runs: Record<string, unknown>[] = [];
    native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "nibux_run") {
        const req = args?.request as Record<string, unknown>;
        runs.push(req);
        const channel = args?.onEvent as { onmessage: ((ev: NibuxStreamEvent) => void) | null };
        const taskId = String(req.taskId ?? "t1");
        if (!req.acceptSlow) {
          channel.onmessage?.({
            event: "needs_consent",
            task_id: taskId,
            reason: "Layer streaming required on this GPU",
          });
          channel.onmessage?.({ event: "exited", task_id: taskId, exit_code: 75 });
        } else {
          channel.onmessage?.({
            event: "stdout",
            task_id: taskId,
            line: '{"event":"end","outcome":"done","answer":"Completed after consent."}',
          });
          channel.onmessage?.({ event: "exited", task_id: taskId, exit_code: 0 });
        }
      }
      return undefined;
    });

    await studio.sendPrompt("Refactor module");
    await studio.confirmCodeAccess("edits");
    expect(studio.pendingSlowPlanConsent).not.toBeNull();
    // Turn rolled back while awaiting consent
    expect(studio.codeMessages).toHaveLength(0);

    await studio.confirmSlowPlanConsent();
    expect(runs).toHaveLength(2);
    expect(runs[1]).toMatchObject({ acceptSlow: true });
    expect(studio.codeMessages).toHaveLength(2);
    expect(studio.codeMessages[1].content).toBe("Completed after consent.");
  });

  test("blocks Code send with clear message when model does not support tool calling", async () => {
    const runs = nativeCode(0);
    studio.selectedModel = {
      ...SAMPLE_MODEL,
      slug: "org/image-gen",
      category: "IMAGE",
      conversational: false,
    };
    await studio.sendPrompt("Edit main.ts");
    expect(studio.pendingCodeAccess).toBeNull();
    expect(studio.inferenceError).toBe(i18n.t.workspace.codeUnsupportedModel);
    expect(runs).toEqual([]);
  });

  test("handles real nibux plan call (status doing), refused decision+result without duplicate card, warning/mcp/compacted, and exit 75 stdout fallback", async () => {
    nativeCode(0, [
      {
        line: JSON.stringify({
          event: "call",
          tool: "plan",
          arguments: JSON.stringify({
            items: [
              { text: "Inspect repo", status: "done" },
              { text: "Edit file", status: "doing" },
            ],
          }),
        }),
      },
      { line: '{"event":"result","tool":"plan","is_error":false,"output":"plan updated"}' },
      {
        line: JSON.stringify({
          event: "call",
          tool: "create",
          arguments: '{"path":"out.txt"}',
        }),
      },
      {
        line: JSON.stringify({
          event: "decision",
          tool: "create",
          verdict: "ask",
          rule: null,
          note: "no human is here to answer (mode default)",
        }),
      },
      { line: '{"event":"result","tool":"create","is_error":true,"output":"tool refused"}' },
      { line: '{"event":"warning","text":"Plaintext HTTP endpoint"}' },
      { line: '{"event":"mcp","server":"docs","refused":"disabled in read-only"}' },
      { line: '{"event":"compacted","summary_tokens":320}' },
      { line: '{"event":"end","outcome":"done","answer":"Finished with warnings."}' },
    ]);

    await studio.sendPrompt("Run plan");
    await studio.confirmCodeAccess("read");

    const assistant = studio.codeMessages[1];
    // Exactly 4 steps: plan (updated in place), create (refused, NOT duplicated), mcp, compacted
    expect(assistant.steps).toHaveLength(4);
    expect(assistant.steps?.[0]).toMatchObject({
      tool: "plan",
      title: "Plan (1/2)",
      status: "done",
      planSteps: [
        { text: "Inspect repo", status: "done" },
        { text: "Edit file", status: "in_progress" },
      ],
    });
    expect(assistant.steps?.[1]).toMatchObject({
      tool: "create",
      title: "Create out.txt",
      status: "refused",
      statusReason: "no human is here to answer (mode default)",
      output: "tool refused",
    });
    expect(assistant.steps?.[2]).toMatchObject({
      tool: "mcp",
      title: "MCP docs",
      status: "refused",
      statusReason: "disabled in read-only",
    });
    expect(assistant.steps?.[3]).toMatchObject({
      tool: "compacted",
      title: "Context compacted (320 tokens)",
      status: "done",
    });
    expect(assistant.warnings).toContain("Plaintext HTTP endpoint");

    // Fallback exit 75 with stdout needs_consent (no separate needs_consent event)
    studio.codeMessages = [];
    nativeCode(75, [{ line: '{"outcome":"needs_consent","why":"Slow CPU offload plan"}' }]);
    await studio.sendPrompt("Heavy task");
    await studio.confirmCodeAccess("read");
    expect(studio.pendingSlowPlanConsent?.payload.message).toBe("Slow CPU offload plan");
    expect(studio.codeMessages).toHaveLength(0);
  });

  test("installPyTorchBranch passes branch: 'pytorch' to engine_upgrade", async () => {
    const calls: { command: string; args?: Record<string, unknown> }[] = [];
    native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args });
      if (command === "engine_upgrade") return { success: true, message: "PyTorch ready" };
      if (command === "settings_load") return { ...DEFAULT_SETTINGS };
      if (command === "engine_discovery") return { state: "compatible", engine_version: "0.8.3" };
      return undefined;
    });

    await studio.installPyTorchBranch();
    const upgradeCall = calls.find((c) => c.command === "engine_upgrade");
    expect(upgradeCall?.args).toMatchObject({ branch: "pytorch" });
  });

  test("refreshProjects restores activeProjectId from localStorage across restarts", async () => {
    localStorage.setItem("neurobrix.studio.activeProjectId.v1", "proj_saved");
    studio.activeProjectId = null;
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "projects_list") {
        return [
          { id: "proj_other", name: "Other", rootPath: "/tmp/other", createdAt: 1 },
          { id: "proj_saved", name: "Saved", rootPath: "/tmp/saved", createdAt: 2 },
        ];
      }
      if (command === "projects_read_memory") {
        return {
          projectId: "proj_saved",
          rootPath: "/tmp/saved",
          instructionsMarkdown: "",
          memoryFiles: [],
        };
      }
      return undefined;
    });

    await studio.refreshProjects();
    expect(studio.activeProjectId).toBe("proj_saved");
    expect(studio.activeProjectMemory?.rootPath).toBe("/tmp/saved");
    localStorage.removeItem("neurobrix.studio.activeProjectId.v1");
  });
});

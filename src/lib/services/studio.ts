import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import * as v from "valibot";
import type { Messages } from "#lib/i18n/types.js";
import type { ExecutionBackend } from "./backends.js";
import {
  parseSlowPlanConsentFromError,
  SlowPlanConsentContractError,
  type SlowPlanConsentPayload,
  SlowPlanConsentRequiredError,
} from "./slow-plan-consent.js";

export {
  ACCEPT_SLOW_HEADER,
  ACCEPT_SLOW_HEADER_VALUE,
  buildInferenceHeaders,
  fetchInference,
  parseSlowPlanConsentFromError,
  parseSlowPlanConsentFromResponse,
  parseSlowPlanConsentPayload,
  SLOW_PLAN_CONSENT_ERROR_CODE,
  SlowPlanConsentContractError,
  type SlowPlanConsentPayload,
  SlowPlanConsentRequiredError,
  type SlowPlanEstimateRate,
  slowPlanConsentPayloadSchema,
  slowPlanEstimateRateSchema,
} from "./slow-plan-consent.js";

export type StudioTheme = "system" | "light" | "dark";
export type { ExecutionBackend };
export type GpuSelectionMode = "all" | "selected" | "cpu_only";
export type EngineVerbosity = "normal" | "verbose" | "debug";
export type WeightQuantMode = "none" | "int8" | "int4" | "int4_hadamard";
export type KvQuantMode = "none" | "int8" | "fp8" | "int4_asymmetric";
export type SpeculativeMode = "none" | "ngram";

export const CURRENT_SETTINGS_SCHEMA_VERSION = 1;
const LEGACY_DEFAULT_MAX_TOKENS = 2048;

/** The end of an engine install or update, as Studio stored it. */
export interface EngineInstallOutcome {
  state: "done" | "failed";
  message: string;
  /** unix seconds */
  finishedAt: number;
}

export interface StudioSettings {
  schemaVersion?: number;
  locale: string;
  theme: StudioTheme;
  engineExecutablePath: string;
  /** When the engine's own `neurobrix setup` last finished after a Studio install or update (unix seconds). */
  engineSetupCompletedAt?: number | null;
  /** How Studio's last engine install or update ended (Studio writes it; the UI only keeps it). */
  engineInstallOutcome?: EngineInstallOutcome | null;
  serveHost: string;
  servePort: number;
  backend: string;
  hardwareProfile: string;
  gpuSelectionMode: GpuSelectionMode;
  selectedGpuIndices: number[];
  keepAlive: number | null;
  maxContext: number | null;
  serveTimeout: number | null;
  apiKeyFile: string;
  temperature: number;
  maxTokens: number | null;
  topP: number;
  topK: number | null;
  repetitionPenalty: number | null;
  seed: number | null;
  imageSteps: number;
  imageSize: string;
  imageGuidanceScale: number | null;
  verbosity: EngineVerbosity;
  certifiedOnly: boolean;
  acceptSlowDefault: boolean;
  disableUpdateCheck: boolean;
  autoCheckUpdates: boolean;
  extraServeFlags: string;
  weightQuant: WeightQuantMode;
  dropOriginalWeights: boolean;
  kvQuant: KvQuantMode;
  ssdStreamBudgetMb: number | null;
  chunkedPrefillTokens: number | null;
  speculative: SpeculativeMode;
}

export const DEFAULT_SETTINGS: StudioSettings = {
  schemaVersion: CURRENT_SETTINGS_SCHEMA_VERSION,
  locale: "en",
  theme: "system",
  engineExecutablePath: "",
  engineSetupCompletedAt: null,
  engineInstallOutcome: null,
  serveHost: "127.0.0.1",
  servePort: 8765,
  backend: "auto",
  hardwareProfile: "",
  gpuSelectionMode: "all",
  selectedGpuIndices: [],
  keepAlive: null,
  maxContext: null,
  serveTimeout: null,
  apiKeyFile: "",
  temperature: 0.7,
  maxTokens: null,
  topP: 0.95,
  topK: null,
  repetitionPenalty: null,
  seed: null,
  imageSteps: 20,
  imageSize: "1024x1024",
  imageGuidanceScale: null,
  verbosity: "normal",
  certifiedOnly: false,
  acceptSlowDefault: false,
  disableUpdateCheck: false,
  autoCheckUpdates: true,
  extraServeFlags: "",
  weightQuant: "none",
  dropOriginalWeights: false,
  kvQuant: "none",
  ssdStreamBudgetMb: null,
  chunkedPrefillTokens: null,
  speculative: "none",
};

export interface CatalogModel {
  slug: string;
  name: string;
  org: string;
  category: string;
  family: string;
  description: string;
  license: string;
  fileSizeBytes: number | null;
  installed: boolean;
  conversational: boolean;
  /** Domain/task specialties from container manifest.json or Hub catalogue. */
  specialties?: string[];
  /** The installed container is outside the versions the engine runs, and the update that fixes it;
   * absent or null: serve it (inside the range, or an engine that does not publish its range). */
  containerFit?: ContainerFit | null;
}

/** Where an installed container stands against the engine's supported range (`info --json`). */
export type ContainerFit =
  | { kind: "modelOlder"; local: string; min: string }
  | { kind: "engineOlder"; local: string; max: string }
  | { kind: "refused"; reason: string };

export interface FamilyGroup {
  id: string;
  models: CatalogModel[];
}

export interface ModelCatalog {
  families: FamilyGroup[];
  totalModels: number;
  hubReachable: boolean;
  warning?: string;
}

export interface RuntimeQuantSummary {
  mode: string;
  quantizedTensors?: number | null;
  cacheHits?: number | null;
  savedMb: number;
  quantTimeS: number;
  loadS?: number | null;
}

export type ServeStatus =
  | { state: "stopped"; port: number }
  | { state: "loading"; model: string; port: number; lastLogLine?: string | null }
  | {
      state: "running_owned";
      model: string;
      baseUrl: string;
      port: number;
      runtimeQuant?: RuntimeQuantSummary | null;
      capabilities?: ModelCapabilities | null;
    }
  | {
      state: "running_external";
      models: string[];
      baseUrl: string;
      port: number;
      capabilities?: ModelCapabilities | null;
    }
  | { state: "failed"; reason: string; diagnostics?: string };

export interface UpgradeOutcome {
  success: boolean;
  message: string;
  diagnostics?: string;
  fullLog?: string;
}

/**
 * The engine's announcement that it folded the oldest messages of a request into its own summary:
 * `messages` is the head it built, standing for the request's first `replaces` non-system messages;
 * the rest is for display.
 */
export interface Compaction {
  compactedMessages: number;
  summary: string;
  header: string;
  replaces: number;
  messages: { role: "user" | "assistant" | "system"; content: string }[];
}

/** A file sent with a message, whole, as a data URL. */
export interface Attachment {
  kind: "image" | "audio" | "video";
  name: string;
  dataUrl: string;
}

export interface StoredMessage {
  id: string;
  role: "user" | "assistant" | "system";
  content: string;
  /** On a user message: the files sent with it. */
  attachments?: Attachment[];
  reasoning?: string;
  mediaDataUrl?: string;
  mediaPath?: string;
  mediaMime?: string;
  /** On an answer: its media is the answer said aloud, shown beside its text. */
  spokenReply?: boolean;
  createdAt: number;
  /** On the first message the engine kept when it compacted: see `chat-history.ts`. */
  compaction?: Compaction;
  /** On an answer: the engine's informational note on its reply (`X-NeuroBrix-Note`). */
  engineNote?: string;
  /** On an answer: why it ended, as the engine said (`length`: cut at its bound or the context end). */
  finishReason?: string;
}

export interface ConversationRecord {
  id: string;
  title: string;
  modelSlug: string;
  family: string;
  mode: "chat" | "code";
  projectId?: string;
  updatedAt: number;
  messages: StoredMessage[];
}

export interface ConversationSummary {
  id: string;
  title: string;
  modelSlug: string;
  family: string;
  mode: string;
  projectId?: string;
  updatedAt: number;
  messageCount: number;
}

export interface ProjectRecord {
  id: string;
  name: string;
  rootPath: string;
  createdAt: number;
}

export interface MemoryFileEntry {
  name: string;
  content: string;
}

export interface ProjectMemory {
  projectId: string;
  rootPath: string;
  instructionsMarkdown: string;
  memoryFiles: MemoryFileEntry[];
}

export interface NibuxAvailability {
  available: boolean;
  executablePath?: string;
}

export const streamEventSchema = v.variant("event", [
  v.object({
    event: v.literal("delta"),
    content: v.string(),
    reasoning: v.optional(v.string()),
  }),
  v.object({
    event: v.literal("compaction"),
    compactedMessages: v.number(),
    summary: v.string(),
    header: v.string(),
    replaces: v.number(),
    messages: v.array(
      v.object({ role: v.picklist(["user", "assistant", "system"]), content: v.string() }),
    ),
  }),
  v.object({
    event: v.literal("note"),
    text: v.string(),
  }),
  v.object({
    event: v.literal("finish"),
    reason: v.string(),
  }),
  v.object({
    event: v.literal("audio"),
    dataUrl: v.string(),
    savedPath: v.string(),
    mimeType: v.string(),
  }),
  v.object({
    event: v.literal("done"),
  }),
  v.object({
    event: v.literal("cancelled"),
  }),
  v.object({
    event: v.literal("error"),
    message: v.string(),
  }),
]);

export type StreamEvent = v.InferOutput<typeof streamEventSchema>;

export class StreamEventContractError extends Error {
  constructor(details: string) {
    super(`Invalid stream event payload from inference channel: ${details}.`);
    this.name = "StreamEventContractError";
  }
}

export type ImportProgressEvent =
  | { event: "started"; slug: string }
  | { event: "log"; line: string; replace?: boolean; stream?: "stdout" | "stderr" }
  | { event: "completed"; slug: string }
  | { event: "failed"; slug: string; reason: string }
  | { event: "cancelled"; slug: string };

export type NibuxStreamEvent =
  | { event: "started"; task_id: string }
  | { event: "stdout"; task_id: string; line: string; replace?: boolean }
  | { event: "stderr"; task_id: string; line: string; replace?: boolean }
  | { event: "needs_consent"; task_id: string; reason: string }
  | { event: "exited"; task_id: string; exit_code: number | null }
  | { event: "error"; task_id: string; message: string };

export interface CodePlanStep {
  text: string;
  status: "pending" | "in_progress" | "done";
}

export interface CodeToolStep {
  id: string;
  tool: string;
  title: string;
  details?: string;
  output?: string;
  status: "running" | "done" | "error" | "refused";
  statusReason?: string;
  planSteps?: CodePlanStep[];
}

export interface CodeChatMessage {
  id: string;
  role: "user" | "assistant";
  content: string;
  reasoning?: string;
  steps?: CodeToolStep[];
  warnings?: string[];
  status?: "running" | "done" | "error" | "refused";
  createdAt: number;
}

export type ParsedNibuxEvent =
  | { kind: "text"; text: string }
  | { kind: "reasoning"; text: string }
  | { kind: "call"; tool: string; title: string; details?: string }
  | { kind: "decision"; tool: string; verdict: "allow" | "ask" | "deny"; reason?: string }
  | { kind: "result"; tool: string; ok: boolean; output?: string }
  | { kind: "plan"; title: string; steps: CodePlanStep[]; details?: string; fromCall?: boolean }
  | { kind: "warning"; message: string }
  | { kind: "mcp"; server: string; message: string; ok: boolean }
  | { kind: "compacted"; summaryTokens?: number }
  | { kind: "end"; answer?: string; outcome?: string; why?: string; session?: string }
  | { kind: "error"; message: string }
  | { kind: "needs_consent"; why?: string }
  | { kind: "ignore" }
  | { kind: "plain"; text: string };

const ANSI_ESCAPE_RE = new RegExp(`${String.fromCharCode(0x1b)}\\[[0-9;]*[A-Za-z]`, "g");

function stripAnsi(text: string): string {
  return text.replace(ANSI_ESCAPE_RE, "");
}

function parseToolArgs(raw: unknown): Record<string, unknown> | null {
  if (raw && typeof raw === "object" && !Array.isArray(raw)) {
    return raw as Record<string, unknown>;
  }
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
      try {
        const parsed = JSON.parse(trimmed) as unknown;
        if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
          return parsed as Record<string, unknown>;
        }
      } catch {
        return null;
      }
    }
  }
  return null;
}

function formatToolActionTitle(tool: string, argsObj: Record<string, unknown> | null): string {
  const normalized = tool.trim().toLowerCase();
  const strArg = (...keys: string[]): string | null => {
    if (!argsObj) return null;
    for (const k of keys) {
      const val = argsObj[k];
      if (typeof val === "string" && val.trim()) return val.trim();
    }
    return null;
  };
  const target = strArg("path", "file", "file_path", "filepath", "target", "dir", "directory");
  const cmd = strArg("command", "cmd");
  const query = strArg("pattern", "query", "glob", "search", "regex");
  const clip = (s: string, max = 72) => (s.length > max ? `${s.slice(0, max - 1)}…` : s);

  if (normalized === "read" || normalized === "read_file" || normalized === "view") {
    return target ? `Read ${clip(target)}` : "Read file";
  }
  if (normalized === "create" || normalized === "create_file") {
    return target ? `Create ${clip(target)}` : "Create file";
  }
  if (normalized === "write" || normalized === "write_file") {
    return target ? `Write ${clip(target)}` : "Write file";
  }
  if (
    normalized === "edit" ||
    normalized === "edit_file" ||
    normalized === "replace" ||
    normalized === "patch"
  ) {
    return target ? `Edit ${clip(target)}` : "Edit file";
  }
  if (normalized === "delete" || normalized === "delete_file" || normalized === "remove") {
    return target ? `Delete ${clip(target)}` : "Delete file";
  }
  if (
    normalized === "shell" ||
    normalized === "bash" ||
    normalized === "run" ||
    normalized === "exec" ||
    normalized === "command" ||
    normalized === "run_command"
  ) {
    return cmd ? `Run command: ${clip(cmd)}` : "Run command";
  }
  if (
    normalized === "search" ||
    normalized === "grep" ||
    normalized === "ripgrep" ||
    normalized === "find" ||
    normalized === "glob"
  ) {
    const what = query ?? target;
    return what ? `Search ${clip(what)}` : "Search workspace";
  }
  if (normalized === "list" || normalized === "ls" || normalized === "list_dir") {
    return target ? `List ${clip(target)}` : "List files";
  }
  const label = tool
    .trim()
    .replace(/[_-]+/g, " ")
    .replace(/^\w/, (c) => c.toUpperCase());
  const hint = target ?? cmd ?? query;
  return hint ? `${label}: ${clip(hint)}` : label || "Tool step";
}

function formatToolArgsDetails(
  raw: unknown,
  argsObj: Record<string, unknown> | null,
): string | undefined {
  if (argsObj) {
    const lines: string[] = [];
    for (const [k, val] of Object.entries(argsObj)) {
      if (val === undefined || val === null) continue;
      if (typeof val === "string") {
        const clean = val.trim();
        if (!clean) continue;
        lines.push(`${k}: ${clean.length > 240 ? `${clean.slice(0, 239)}…` : clean}`);
      } else if (typeof val === "number" || typeof val === "boolean") {
        lines.push(`${k}: ${String(val)}`);
      } else if (Array.isArray(val)) {
        const parts = val
          .map((item) => {
            if (typeof item === "string") return item.trim();
            if (typeof item === "number" || typeof item === "boolean") return String(item);
            if (item && typeof item === "object" && !Array.isArray(item)) {
              const obj = item as Record<string, unknown>;
              const text =
                (typeof obj.text === "string" && obj.text.trim()) ||
                (typeof obj.title === "string" && obj.title.trim()) ||
                (typeof obj.name === "string" && obj.name.trim()) ||
                (typeof obj.path === "string" && obj.path.trim()) ||
                "";
              if (text) return text;
            }
            return "";
          })
          .filter(Boolean);
        const joined = parts.join(", ");
        if (joined) {
          lines.push(`${k}: ${joined.length > 200 ? `${joined.slice(0, 199)}…` : joined}`);
        }
      }
    }
    return lines.length > 0 ? lines.join("\n") : undefined;
  }
  if (typeof raw === "string") {
    const clean = raw.trim();
    if (clean && !clean.startsWith("{")) {
      return clean.length > 240 ? `${clean.slice(0, 239)}…` : clean;
    }
  }
  return undefined;
}

function parsePlanSteps(raw: unknown): CodePlanStep[] {
  if (!Array.isArray(raw)) return [];
  const out: CodePlanStep[] = [];
  for (const item of raw) {
    if (typeof item === "string" && item.trim()) {
      out.push({ text: item.trim(), status: "pending" });
    } else if (item && typeof item === "object" && !Array.isArray(item)) {
      const obj = item as Record<string, unknown>;
      const text =
        (typeof obj.text === "string" && obj.text.trim()) ||
        (typeof obj.step === "string" && obj.step.trim()) ||
        (typeof obj.title === "string" && obj.title.trim()) ||
        (typeof obj.description === "string" && obj.description.trim()) ||
        (typeof obj.content === "string" && obj.content.trim()) ||
        "";
      if (!text) continue;
      const rawStatus = typeof obj.status === "string" ? obj.status.trim().toLowerCase() : "";
      let status: CodePlanStep["status"] = "pending";
      if (
        obj.done === true ||
        obj.completed === true ||
        rawStatus === "done" ||
        rawStatus === "completed"
      ) {
        status = "done";
      } else if (
        rawStatus === "doing" ||
        rawStatus === "in_progress" ||
        rawStatus === "running" ||
        rawStatus === "active"
      ) {
        status = "in_progress";
      }
      out.push({ text, status });
    }
  }
  return out;
}

/**
 * Parse one `nibux exec --output stream-json` stdout line into a structured conversational event.
 * Never returns raw JSON or raw OpenAI payloads as visible user text.
 */
export function parseNibuxStreamEvent(line: string): ParsedNibuxEvent {
  const clean = stripAnsi(line);
  const trimmed = clean.trim();
  if (!trimmed) return { kind: "ignore" };
  if (trimmed.startsWith("{")) {
    if (!trimmed.endsWith("}")) {
      // Partial JSON chunk while a line is still streaming: never show raw JSON to the user.
      return { kind: "ignore" };
    }
    try {
      const parsed = JSON.parse(trimmed) as Record<string, unknown>;
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
        return { kind: "ignore" };
      }
      const ev = typeof parsed.event === "string" ? parsed.event.trim().toLowerCase() : null;
      const outcome = typeof parsed.outcome === "string" ? parsed.outcome.trim() : undefined;
      const why =
        typeof parsed.why === "string" && parsed.why.trim() ? parsed.why.trim() : undefined;

      if (outcome === "needs_consent") {
        return { kind: "needs_consent", why };
      }
      if (ev === "text" || ev === "assistant" || ev === "message" || ev === "final") {
        const text =
          typeof parsed.text === "string"
            ? parsed.text
            : typeof parsed.content === "string"
              ? parsed.content
              : typeof parsed.delta === "string"
                ? parsed.delta
                : "";
        return text ? { kind: "text", text } : { kind: "ignore" };
      }
      if (ev === "thought" || ev === "thinking" || ev === "reasoning") {
        const text =
          typeof parsed.text === "string"
            ? parsed.text
            : typeof parsed.content === "string"
              ? parsed.content
              : "";
        return text ? { kind: "reasoning", text } : { kind: "ignore" };
      }
      if (ev === "call") {
        const tool =
          (typeof parsed.tool === "string" && parsed.tool.trim()) ||
          (typeof parsed.name === "string" && parsed.name.trim()) ||
          "tool";
        const rawArgs = parsed.args ?? parsed.arguments ?? parsed.input;
        const argsObj = parseToolArgs(rawArgs);
        if (tool.toLowerCase() === "plan") {
          const steps = parsePlanSteps(
            argsObj?.items ?? argsObj?.steps ?? argsObj?.tasks ?? argsObj?.plan ?? [],
          );
          const doneCount = steps.filter((s) => s.status === "done").length;
          const title = steps.length > 0 ? `Plan (${doneCount}/${steps.length})` : "Plan updated";
          return {
            kind: "plan",
            title,
            steps,
            fromCall: true,
          };
        }
        return {
          kind: "call",
          tool,
          title: formatToolActionTitle(tool, argsObj),
          details: formatToolArgsDetails(rawArgs, argsObj),
        };
      }
      if (ev === "decision") {
        const tool =
          (typeof parsed.tool === "string" && parsed.tool.trim()) ||
          (typeof parsed.name === "string" && parsed.name.trim()) ||
          "tool";
        const rawVerdict =
          typeof parsed.verdict === "string" ? parsed.verdict.trim().toLowerCase() : "allow";
        const verdict: "allow" | "ask" | "deny" =
          rawVerdict === "deny" ? "deny" : rawVerdict === "ask" ? "ask" : "allow";
        const reason =
          (typeof parsed.note === "string" && parsed.note.trim()) ||
          (typeof parsed.reason === "string" && parsed.reason.trim()) ||
          (typeof parsed.why === "string" && parsed.why.trim()) ||
          (typeof parsed.rule === "string" && parsed.rule.trim()) ||
          undefined;
        return { kind: "decision", tool, verdict, reason };
      }
      if (ev === "result" || ev === "tool_result") {
        const tool =
          (typeof parsed.tool === "string" && parsed.tool.trim()) ||
          (typeof parsed.name === "string" && parsed.name.trim()) ||
          "tool";
        const ok = !(
          parsed.is_error === true ||
          parsed.ok === false ||
          typeof parsed.error === "string"
        );
        const rawOut =
          typeof parsed.error === "string"
            ? parsed.error
            : typeof parsed.output === "string"
              ? parsed.output
              : typeof parsed.summary === "string"
                ? parsed.summary
                : typeof parsed.result === "string"
                  ? parsed.result
                  : typeof parsed.content === "string"
                    ? parsed.content
                    : "";
        const cleanedOut = stripAnsi(rawOut).trim();
        return {
          kind: "result",
          tool,
          ok,
          output: cleanedOut || undefined,
        };
      }
      if (ev === "warning") {
        const message =
          (typeof parsed.text === "string" && parsed.text.trim()) ||
          (typeof parsed.message === "string" && parsed.message.trim()) ||
          "";
        return message ? { kind: "warning", message: stripAnsi(message) } : { kind: "ignore" };
      }
      if (ev === "mcp") {
        const server = (typeof parsed.server === "string" && parsed.server.trim()) || "mcp";
        const refused =
          (typeof parsed.refused === "string" && parsed.refused.trim()) ||
          (typeof parsed.error === "string" && parsed.error.trim()) ||
          "";
        const status =
          refused ||
          (typeof parsed.status === "string" && parsed.status.trim()) ||
          (typeof parsed.message === "string" && parsed.message.trim()) ||
          "connected";
        return {
          kind: "mcp",
          server,
          message: stripAnsi(status),
          ok: !refused,
        };
      }
      if (ev === "compacted") {
        const tokens =
          typeof parsed.summary_tokens === "number" && Number.isFinite(parsed.summary_tokens)
            ? parsed.summary_tokens
            : undefined;
        return { kind: "compacted", summaryTokens: tokens };
      }
      if (ev === "plan") {
        const steps = parsePlanSteps(
          parsed.steps ??
            parsed.items ??
            parsed.tasks ??
            (Array.isArray(parsed.plan) ? parsed.plan : []),
        );
        const rawText =
          typeof parsed.summary === "string"
            ? parsed.summary.trim()
            : typeof parsed.plan === "string"
              ? parsed.plan.trim()
              : typeof parsed.text === "string"
                ? parsed.text.trim()
                : "";
        const doneCount = steps.filter((s) => s.status === "done").length;
        const title = steps.length > 0 ? `Plan (${doneCount}/${steps.length})` : "Plan updated";
        return {
          kind: "plan",
          title,
          steps,
          details: rawText || undefined,
        };
      }
      if (ev === "end") {
        const answer =
          typeof parsed.answer === "string" && parsed.answer.trim()
            ? stripAnsi(parsed.answer).trim()
            : undefined;
        const session =
          typeof parsed.session === "string" && parsed.session.trim()
            ? parsed.session.trim()
            : undefined;
        return { kind: "end", answer, outcome, why, session };
      }
      if (ev === "error") {
        const msg =
          (typeof parsed.message === "string" && parsed.message.trim()) ||
          (typeof parsed.error === "string" && parsed.error.trim()) ||
          (typeof parsed.detail === "string" && parsed.detail.trim()) ||
          "";
        return msg ? { kind: "error", message: formatUserError(msg) } : { kind: "ignore" };
      }
      // OpenAI-style chunk fallback if ever emitted: extract only human text, never raw JSON.
      if (Array.isArray(parsed.choices) && parsed.choices.length > 0) {
        const first = parsed.choices[0] as Record<string, unknown> | undefined;
        const delta = first?.delta as Record<string, unknown> | undefined;
        const message = first?.message as Record<string, unknown> | undefined;
        const content =
          typeof delta?.content === "string"
            ? delta.content
            : typeof message?.content === "string"
              ? message.content
              : "";
        return content ? { kind: "text", text: content } : { kind: "ignore" };
      }
      return { kind: "ignore" };
    } catch {
      return { kind: "ignore" };
    }
  }
  return { kind: "plain", text: trimmed };
}

/** Clean a `nibux` stderr line for human display (strips ANSI noise and raw JSON envelopes). */
export function cleanNibuxStderrLine(line: string): string {
  const cleaned = stripAnsi(line).trim();
  if (!cleaned) return "";
  if (cleaned.startsWith("{") && cleaned.endsWith("}")) {
    const parsed = parseNibuxStreamEvent(cleaned);
    if (parsed.kind === "error") return parsed.message;
    if (parsed.kind === "needs_consent") return "";
    const extracted = formatUserError(cleaned);
    return extracted !== cleaned ? extracted : "";
  }
  return formatUserError(cleaned);
}

const NON_TOOL_MODEL_CATEGORIES = new Set([
  "IMAGE",
  "VIDEO",
  "TTS",
  "STT",
  "MUSIC",
  "UPSCALER",
  "AUDIO",
  "EMBEDDING",
]);

/**
 * Determine whether the selected/loaded model supports chat + tool calling required by NBX Code.
 * Accepts all general, code, reasoning, medical, scientific LLMs and frontier multimodal models
 * (VLM, MULTIMODAL, AUDIO_LLM); refuses pure media models or models explicitly declaring no tool support.
 */
export function checkCodeTabSupport(
  model: CatalogModel | null,
  capabilities: ModelCapabilities | null,
): { supported: boolean; reason: string | null } {
  if (model && !model.conversational) {
    return { supported: false, reason: null };
  }
  if (capabilities) {
    const familyUpper = capabilities.family.trim().toUpperCase();
    if (NON_TOOL_MODEL_CATEGORIES.has(familyUpper)) {
      return { supported: false, reason: null };
    }
    const toolChoice = capabilities.tool_choice ?? capabilities.toolChoice;
    if (Array.isArray(toolChoice) && toolChoice.length === 0) {
      return { supported: false, reason: null };
    }
    if (
      capabilities.tools === false ||
      capabilities.tool_calling === false ||
      capabilities.toolCalling === false
    ) {
      return { supported: false, reason: null };
    }
    const reqOpts = getRequestOptions(capabilities);
    if (reqOpts?.tools && !reqOpts.tools.supported) {
      return { supported: false, reason: reqOpts.tools.reason ?? null };
    }
    if (reqOpts?.tool_choice && !reqOpts.tool_choice.supported) {
      return { supported: false, reason: reqOpts.tool_choice.reason ?? null };
    }
    return { supported: true, reason: null };
  }
  if (!model) return { supported: true, reason: null };
  const categoryUpper = model.category.trim().toUpperCase();
  if (NON_TOOL_MODEL_CATEGORIES.has(categoryUpper) || !model.conversational) {
    return { supported: false, reason: null };
  }
  return { supported: true, reason: null };
}

/** Format a JSON stream event line from `nibux` into a human-readable line. */
export function formatNibuxLine(line: string): string {
  const trimmed = line.trim();
  if (!trimmed.startsWith("{") || !trimmed.endsWith("}")) return line;
  try {
    const parsed = JSON.parse(trimmed) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return line;
    const ev = typeof parsed.event === "string" ? parsed.event : null;
    const outcome = typeof parsed.outcome === "string" ? parsed.outcome : null;
    if (outcome === "needs_consent") {
      const why = typeof parsed.why === "string" && parsed.why.trim() ? parsed.why.trim() : "";
      return why ? `[consent required] ${why}` : "[consent required]";
    }
    if (ev === "call") {
      const tool =
        typeof parsed.tool === "string"
          ? parsed.tool
          : typeof parsed.name === "string"
            ? parsed.name
            : "tool";
      const args = parsed.args ?? parsed.arguments ?? parsed.input;
      const summary =
        typeof args === "string"
          ? args
          : args && typeof args === "object"
            ? Object.entries(args as Record<string, unknown>)
                .slice(0, 3)
                .map(([k, val]) => `${k}=${typeof val === "string" ? val : JSON.stringify(val)}`)
                .join(", ")
            : "";
      return summary ? `> ${tool}(${summary})` : `> ${tool}()`;
    }
    if (ev === "result" || ev === "tool_result") {
      const tool =
        typeof parsed.tool === "string"
          ? parsed.tool
          : typeof parsed.name === "string"
            ? parsed.name
            : "result";
      const ok = parsed.ok === false || parsed.error ? "error" : "ok";
      const detail =
        typeof parsed.error === "string"
          ? parsed.error
          : typeof parsed.output === "string"
            ? parsed.output.slice(0, 160)
            : typeof parsed.summary === "string"
              ? parsed.summary
              : "";
      return detail ? `< ${tool} [${ok}]: ${detail}` : `< ${tool} [${ok}]`;
    }
    if (ev === "thought" || ev === "thinking" || ev === "reasoning") {
      const text =
        typeof parsed.text === "string"
          ? parsed.text
          : typeof parsed.content === "string"
            ? parsed.content
            : "";
      return text ? `[thinking] ${text}` : line;
    }
    if (ev === "message" || ev === "assistant" || ev === "text" || ev === "final") {
      const text =
        typeof parsed.text === "string"
          ? parsed.text
          : typeof parsed.content === "string"
            ? parsed.content
            : "";
      return text || line;
    }
    if (ev === "error") {
      const msg =
        typeof parsed.message === "string"
          ? parsed.message
          : typeof parsed.error === "string"
            ? parsed.error
            : "";
      return msg ? `[error] ${msg}` : line;
    }
    if (ev === "refused") {
      const tool = typeof parsed.tool === "string" ? parsed.tool : "";
      const why = typeof parsed.reason === "string" ? parsed.reason : "";
      return tool ? `[refused] ${tool}${why ? `: ${why}` : ""}` : line;
    }
    if (ev) {
      const msg =
        typeof parsed.message === "string"
          ? parsed.message
          : typeof parsed.detail === "string"
            ? parsed.detail
            : "";
      return msg ? `[${ev}] ${msg}` : `[${ev}]`;
    }
  } catch {
    // Not valid JSON, return as-is.
  }
  return line;
}

/** Extract a clean human-readable message from raw error strings that may embed JSON payloads. */
export function formatUserError(raw: unknown): string {
  const text = raw instanceof Error ? raw.message : String(raw ?? "");
  const trimmed = text.trim();
  if (!trimmed) return "";
  const jsonStart = trimmed.indexOf("{");
  const jsonEnd = trimmed.lastIndexOf("}");
  if (jsonStart !== -1 && jsonEnd > jsonStart) {
    const prefix = trimmed
      .slice(0, jsonStart)
      .replace(/[:\s]+$/, "")
      .trim();
    const candidate = trimmed.slice(jsonStart, jsonEnd + 1);
    try {
      const parsed = JSON.parse(candidate) as Record<string, unknown>;
      const nestedError =
        parsed.error && typeof parsed.error === "object" && !Array.isArray(parsed.error)
          ? (parsed.error as Record<string, unknown>)
          : null;
      const extracted =
        (typeof nestedError?.message === "string" && nestedError.message.trim()) ||
        (typeof parsed.detail === "string" && parsed.detail.trim()) ||
        (typeof parsed.message === "string" && parsed.message.trim()) ||
        (typeof parsed.error === "string" && parsed.error.trim()) ||
        null;
      if (extracted) {
        return prefix ? `${prefix}: ${extracted}` : extracted;
      }
    } catch {
      // Keep original text if JSON is incomplete or malformed.
    }
  }
  return trimmed;
}

/** Filter out internal or auto-generated machine-hash hardware profiles from user-facing lists. */
export function filterHardwareProfiles(profiles: readonly string[]): string[] {
  return profiles.filter((p) => {
    const trimmed = p.trim();
    if (!trimmed) return false;
    if (trimmed.startsWith("_")) return false;
    if (/^default-[0-9a-f]{6,}$/i.test(trimmed)) return false;
    return true;
  });
}

export interface ExtraServeTuning {
  ropeFactor: number | null;
  hicacheL2Mb: number | null;
  hicacheL3Dir: string;
  maxConcurrent: number | null;
  noCompact: boolean;
}

const MANAGED_EXTRA_VALUE_FLAGS = new Set([
  "--rope-factor",
  "--hicache-l2-mb",
  "--hicache-l3-dir",
  "--max-concurrent",
]);

function splitFlagTokens(raw: string): string[] {
  return raw
    .trim()
    .split(/\s+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

/** Parse dedicated serve tuning flags out of `extraServeFlags`. */
export function parseExtraServeTuning(extraServeFlags: string): ExtraServeTuning {
  const tokens = splitFlagTokens(extraServeFlags);
  let ropeFactor: number | null = null;
  let hicacheL2Mb: number | null = null;
  let hicacheL3Dir = "";
  let maxConcurrent: number | null = null;
  let noCompact = false;

  for (let i = 0; i < tokens.length; i++) {
    const tok = tokens[i];
    if (tok === "--no-compact") {
      noCompact = true;
      continue;
    }
    let name = tok;
    let value: string | undefined;
    const eq = tok.indexOf("=");
    if (eq > 0) {
      name = tok.slice(0, eq);
      value = tok.slice(eq + 1);
    } else if (MANAGED_EXTRA_VALUE_FLAGS.has(tok) && i + 1 < tokens.length) {
      value = tokens[i + 1];
      i += 1;
    }
    if (value === undefined) continue;
    if (name === "--rope-factor") {
      const n = Number.parseFloat(value);
      if (Number.isFinite(n) && n > 0) ropeFactor = n;
    } else if (name === "--hicache-l2-mb") {
      const n = Number.parseInt(value, 10);
      if (Number.isFinite(n) && n >= 0) hicacheL2Mb = n;
    } else if (name === "--hicache-l3-dir") {
      hicacheL3Dir = value;
    } else if (name === "--max-concurrent") {
      const n = Number.parseInt(value, 10);
      if (Number.isFinite(n) && n >= 1) maxConcurrent = n;
    }
  }

  return { ropeFactor, hicacheL2Mb, hicacheL3Dir, maxConcurrent, noCompact };
}

/** Update dedicated serve tuning flags inside `extraServeFlags`, preserving other user tokens. */
export function updateExtraServeTuning(
  extraServeFlags: string,
  patch: Partial<ExtraServeTuning>,
): string {
  const current = parseExtraServeTuning(extraServeFlags);
  const next: ExtraServeTuning = { ...current, ...patch };
  const tokens = splitFlagTokens(extraServeFlags);
  const preserved: string[] = [];

  for (let i = 0; i < tokens.length; i++) {
    const tok = tokens[i];
    if (tok === "--no-compact") continue;
    const eq = tok.indexOf("=");
    if (eq > 0 && MANAGED_EXTRA_VALUE_FLAGS.has(tok.slice(0, eq))) continue;
    if (MANAGED_EXTRA_VALUE_FLAGS.has(tok)) {
      if (i + 1 < tokens.length && !tokens[i + 1].startsWith("--")) {
        i += 1;
      }
      continue;
    }
    preserved.push(tok);
  }

  if (next.ropeFactor !== null && Number.isFinite(next.ropeFactor) && next.ropeFactor > 0) {
    preserved.push(`--rope-factor=${next.ropeFactor}`);
  }
  if (next.hicacheL2Mb !== null && Number.isFinite(next.hicacheL2Mb) && next.hicacheL2Mb >= 0) {
    preserved.push(`--hicache-l2-mb=${Math.floor(next.hicacheL2Mb)}`);
  }
  if (next.hicacheL3Dir.trim()) {
    preserved.push(`--hicache-l3-dir=${next.hicacheL3Dir.trim()}`);
  }
  if (
    next.maxConcurrent !== null &&
    Number.isFinite(next.maxConcurrent) &&
    next.maxConcurrent >= 1
  ) {
    preserved.push(`--max-concurrent=${Math.floor(next.maxConcurrent)}`);
  }
  if (next.noCompact) {
    preserved.push("--no-compact");
  }

  return preserved.join(" ");
}

export const HUB_ORIGIN = "https://neurobrix.org";

export const hubUserSchema = v.object({
  id: v.string(),
  name: v.nullish(v.string()),
  username: v.nullish(v.string()),
  email: v.nullish(v.string()),
  image: v.nullish(v.string()),
  role: v.string(),
  /** Hub-hosted copy of the account picture, the only avatar URL Studio loads. */
  avatarUrl: v.nullish(v.string()),
});

export type HubUser = v.InferOutput<typeof hubUserSchema>;

export const authStatusSchema = v.variant("state", [
  v.object({ state: v.literal("signed_out"), warning: v.optional(v.string()) }),
  v.object({ state: v.literal("signed_in"), user: hubUserSchema }),
]);

export type AuthStatus = v.InferOutput<typeof authStatusSchema>;

/**
 * Frontend defense-in-depth mirror of Rust's `sanitize_avatar_url` (`src-tauri/src/auth.rs`):
 * Rust normalizes every `HubUser` before it crosses IPC, and this second gate protects against
 * values supplied outside Rust (tests, local state, or future callers).
 *
 * Accept `https:` only when the parsed origin matches the configured Hub origin, and `http:`
 * only when `hubOrigin` itself is `http:` with a matching origin (for local/test). Rejects
 * third-party origins, credentials, relative paths, and untrusted schemes (`javascript:`,
 * `data:`, `file:`, etc.).
 */
export function safeAvatarUrl(
  raw: string | null | undefined,
  hubOrigin = HUB_ORIGIN,
): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (/^data:image\/(?:png|jpeg|webp|gif);base64,[A-Za-z0-9+/=]+$/.test(trimmed)) {
    return trimmed;
  }
  let parsed: URL;
  let hub: URL;
  try {
    parsed = new URL(trimmed);
    hub = new URL(hubOrigin);
  } catch {
    return null;
  }
  if (parsed.username || parsed.password) return null;
  if (parsed.protocol !== "https:" && parsed.protocol !== "http:") return null;
  if (hub.protocol !== "https:" && hub.protocol !== "http:") return null;
  if (parsed.protocol !== hub.protocol || parsed.origin !== hub.origin) {
    return null;
  }
  return parsed.toString();
}

/** Compute up to two deterministic initials from display name, username, or email. */
export function accountInitials(user: Pick<HubUser, "name" | "username" | "email">): string {
  const words = (user.name ?? "").trim().split(/\s+/).filter(Boolean);
  if (words.length > 0) {
    return words
      .slice(0, 2)
      .map((w) => Array.from(w)[0] ?? "")
      .join("")
      .toUpperCase();
  }
  const fallback = (user.username || user.email || "").trim();
  const first = Array.from(fallback)[0];
  return first ? first.toUpperCase() : "?";
}

export interface GeneratedMedia {
  dataUrl: string;
  savedPath: string;
  mimeType: string;
}

/** The engine's routes that answer with a file, or with the text of one. */
export type MediaRoute = "images" | "videos" | "speech" | "transcriptions";

export interface MediaRequest {
  baseUrl: string;
  model: string;
  route: MediaRoute;
  /** The body of the request, under the engine's own names. */
  fields: Record<string, unknown>;
  /** The sound file of a transcription. */
  file?: { name: string; dataUrl: string };
  acceptSlow?: boolean;
}

export interface MediaReply {
  media: GeneratedMedia[];
  text?: string | null;
}

export function isNativeRuntime(): boolean {
  return isTauri();
}

export async function getAuthStatus(): Promise<AuthStatus> {
  if (!isTauri()) return { state: "signed_out" };
  const raw = await invoke<unknown>("auth_status");
  return parseReply(authStatusSchema, "auth status", raw);
}

export async function signInWithHub(mode: "login" | "register" = "login"): Promise<AuthStatus> {
  if (!isTauri()) {
    throw new Error("Native Tauri runtime required for Hub sign-in.");
  }
  const raw = await invoke<unknown>("auth_sign_in", { mode });
  return parseReply(authStatusSchema, "auth status", raw);
}

export async function cancelHubSignIn(): Promise<boolean> {
  if (!isTauri()) return false;
  return invoke<boolean>("auth_cancel_sign_in");
}

export async function signOutFromHub(): Promise<AuthStatus> {
  if (!isTauri()) return { state: "signed_out" };
  const raw = await invoke<unknown>("auth_sign_out");
  return parseReply(authStatusSchema, "auth status", raw);
}

const VALID_WEIGHT_QUANT_MODES = new Set<WeightQuantMode>([
  "none",
  "int8",
  "int4",
  "int4_hadamard",
]);
const VALID_KV_QUANT_MODES = new Set<KvQuantMode>(["none", "int8", "fp8", "int4_asymmetric"]);
const VALID_SPECULATIVE_MODES = new Set<SpeculativeMode>(["none", "ngram"]);

function normalizeOptionalPositiveInt(value: unknown): number | null {
  if (typeof value !== "number" || !Number.isInteger(value) || value < 0) return null;
  return value;
}

const settingsQuantFlagsSchema = v.object({
  dropOriginalWeights: v.optional(v.boolean(), false),
});

export function migrateSettings(settings: StudioSettings): StudioSettings {
  const version = typeof settings.schemaVersion === "number" ? settings.schemaVersion : 0;
  const weightQuant: WeightQuantMode = VALID_WEIGHT_QUANT_MODES.has(settings.weightQuant)
    ? settings.weightQuant
    : "none";
  const dropOriginalWeights =
    typeof settings.dropOriginalWeights === "boolean" ? settings.dropOriginalWeights : false;
  const kvQuant: KvQuantMode = VALID_KV_QUANT_MODES.has(settings.kvQuant)
    ? settings.kvQuant
    : "none";
  const speculative: SpeculativeMode = VALID_SPECULATIVE_MODES.has(settings.speculative)
    ? settings.speculative
    : "none";
  const ssdStreamBudgetMb = normalizeOptionalPositiveInt(settings.ssdStreamBudgetMb);
  const chunkedPrefillTokens = normalizeOptionalPositiveInt(settings.chunkedPrefillTokens);
  if (version < 1) {
    return {
      ...settings,
      weightQuant,
      dropOriginalWeights,
      kvQuant,
      speculative,
      ssdStreamBudgetMb,
      chunkedPrefillTokens,
      maxTokens: settings.maxTokens === LEGACY_DEFAULT_MAX_TOKENS ? null : settings.maxTokens,
      schemaVersion: CURRENT_SETTINGS_SCHEMA_VERSION,
    };
  }
  return {
    ...settings,
    weightQuant,
    dropOriginalWeights,
    kvQuant,
    speculative,
    ssdStreamBudgetMb,
    chunkedPrefillTokens,
    schemaVersion: version,
  };
}

export async function loadSettings(): Promise<StudioSettings> {
  if (!isTauri()) return migrateSettings({ ...DEFAULT_SETTINGS });
  const raw = await invoke<unknown>("settings_load");
  if (typeof raw !== "object" || raw === null) {
    throw new Error("Invalid settings payload from native runtime.");
  }
  const parsedFlags = v.safeParse(settingsQuantFlagsSchema, raw);
  if (!parsedFlags.success) {
    const issue = parsedFlags.issues[0];
    throw new Error(`Invalid dropOriginalWeights setting: ${issue?.message ?? "type mismatch"}`);
  }
  return migrateSettings({
    ...(raw as StudioSettings),
    dropOriginalWeights: parsedFlags.output.dropOriginalWeights,
  });
}

export async function saveSettings(settings: StudioSettings): Promise<void> {
  if (!isTauri()) return;
  await invoke("settings_save", {
    settings: {
      ...settings,
      schemaVersion: CURRENT_SETTINGS_SCHEMA_VERSION,
    },
  });
}

export async function fetchCatalog(): Promise<ModelCatalog> {
  if (!isTauri()) {
    return {
      families: [],
      totalModels: 0,
      hubReachable: false,
      warning: "Native Tauri runtime required to inspect local cache and Hub.",
    };
  }
  return invoke<ModelCatalog>("catalog_fetch");
}

export async function importHubModel(
  slug: string,
  onProgress: (ev: ImportProgressEvent) => void,
  force = false,
): Promise<void> {
  if (!isTauri()) throw new Error("Native Tauri runtime required to import models.");
  const channel = new Channel<ImportProgressEvent>();
  channel.onmessage = onProgress;
  await invoke("catalog_import_model", { slug, force, onEvent: channel });
}

/** Stop the running download of `slug`; false when none runs. The engine keeps what it downloaded. */
export async function cancelHubImport(slug: string): Promise<boolean> {
  if (!isTauri()) return false;
  return invoke<boolean>("catalog_cancel_import", { slug });
}

/** The engine's named refusal of a container in a format it no longer runs (`serve`, `run`). */
export const OUTDATED_CONTAINER_REFUSAL = "NBX CONTAINER VERSION:";

export const runtimeQuantSummarySchema = v.object({
  mode: v.string(),
  quantizedTensors: v.optional(v.nullable(v.number())),
  cacheHits: v.optional(v.nullable(v.number())),
  savedMb: v.number(),
  quantTimeS: v.number(),
  loadS: v.optional(v.nullable(v.number())),
});

const optionalFact = <T extends v.GenericSchema>(schema: T) => v.optional(v.nullable(schema));
const names = v.optional(v.array(v.string()), []);
const flag = v.optional(v.boolean(), false);

export const requestOptionSpecSchema = v.object({
  cli_flag: v.optional(v.string()),
  cliFlag: v.optional(v.string()),
  api_field: optionalFact(v.string()),
  apiField: optionalFact(v.string()),
  kind: v.optional(v.string(), "str"),
  supported: v.boolean(),
  conditional: v.optional(v.boolean(), false),
  condition: optionalFact(v.string()),
  reason: optionalFact(v.string()),
  modes: names,
  default: v.optional(v.unknown()),
  choices: optionalFact(v.array(v.unknown())),
});

export type RequestOptionSpec = v.InferOutput<typeof requestOptionSpecSchema>;

export const serveOptionBranchSchema = v.object({
  choices: v.optional(v.array(v.string())),
  unavailable: v.optional(v.record(v.string(), v.string())),
});

export type ServeOptionBranch = v.InferOutput<typeof serveOptionBranchSchema>;

export const serveOptionGroupSchema = v.object({
  supported: v.boolean(),
  reason: optionalFact(v.string()),
  flags: names,
  choices: v.optional(v.array(v.string())),
  unavailable: v.optional(v.record(v.string(), v.string())),
  branches: v.optional(v.record(v.string(), serveOptionBranchSchema)),
});

export type ServeOptionGroup = v.InferOutput<typeof serveOptionGroupSchema>;

/** What `/v1/capabilities` announces; a part an older engine does not announce reads as "not supported". */
export const modelCapabilitiesSchema = v.object({
  family: v.string(),
  modes: v.optional(v.object({ supported: names, default: optionalFact(v.string()) }), {}),
  inputs: v.object({
    text: v.boolean(),
    image: v.boolean(),
    video: v.boolean(),
    audio: v.boolean(),
    referenceAudio: v.boolean(),
    required: names,
  }),
  controls: v.object({
    negativePrompt: v.boolean(),
    thinking: v.object({
      supported: v.boolean(),
      default: optionalFact(v.boolean()),
    }),
    voices: v.object({
      supported: v.boolean(),
      default: optionalFact(v.string()),
      items: v.array(
        v.object({
          id: v.string(),
          language: optionalFact(v.string()),
          gender: optionalFact(v.string()),
        }),
      ),
      cloning: v.boolean(),
    }),
    strength: v.optional(v.object({ supported: flag, default: optionalFact(v.number()) }), {}),
    speech: v.optional(
      v.object({
        options: names,
        languages: names,
        speechModels: names,
        textReadings: names,
        taggers: names,
        wordTimestamps: names,
        maxPhonemes: optionalFact(v.number()),
        stream: flag,
      }),
      {},
    ),
    stt: v.optional(
      v.object({
        supported: flag,
        languages: names,
        supportsAutoLanguage: flag,
        tasks: names,
      }),
      {},
    ),
    resolution: v.optional(
      v.object({
        supported: flag,
        defaultWidth: optionalFact(v.number()),
        defaultHeight: optionalFact(v.number()),
      }),
      {},
    ),
    video: v.optional(
      v.object({
        supported: flag,
        defaultNumFrames: optionalFact(v.number()),
        defaultFps: optionalFact(v.number()),
      }),
      {},
    ),
  }),
  defaults: v.optional(v.record(v.string(), v.unknown()), {}),
  request_options: v.optional(v.record(v.string(), requestOptionSpecSchema)),
  requestOptions: v.optional(v.record(v.string(), requestOptionSpecSchema)),
  serve_options: v.optional(v.record(v.string(), serveOptionGroupSchema)),
  serveOptions: v.optional(v.record(v.string(), serveOptionGroupSchema)),
  tool_choice: optionalFact(v.array(v.string())),
  toolChoice: optionalFact(v.array(v.string())),
  tool_calling: optionalFact(v.boolean()),
  toolCalling: optionalFact(v.boolean()),
  tools: optionalFact(v.boolean()),
});

export type ModelCapabilities = v.InferOutput<typeof modelCapabilitiesSchema>;

/** Read declarative `request_options` from capabilities (supports snake_case and camelCase). */
export function getRequestOptions(
  capabilities: ModelCapabilities | null | undefined,
): Record<string, RequestOptionSpec> | null {
  if (!capabilities) return null;
  const map = capabilities.request_options ?? capabilities.requestOptions;
  return map && Object.keys(map).length > 0 ? map : null;
}

/** Read declarative `serve_options` from capabilities (supports snake_case and camelCase). */
export function getServeOptions(
  capabilities: ModelCapabilities | null | undefined,
): Record<string, ServeOptionGroup> | null {
  if (!capabilities) return null;
  const map = capabilities.serve_options ?? capabilities.serveOptions;
  return map && Object.keys(map).length > 0 ? map : null;
}

/** Return whether a CLI serve flag is supported by the loaded model, with its explicit reason if not. */
export function findServeFlagStatus(
  capabilities: ModelCapabilities | null | undefined,
  cliFlag: string,
): { supported: boolean; reason: string | null } {
  const groups = getServeOptions(capabilities);
  if (!groups) return { supported: true, reason: null };
  for (const group of Object.values(groups)) {
    if (group.flags.includes(cliFlag)) {
      return {
        supported: group.supported,
        reason: group.supported ? null : (group.reason ?? null),
      };
    }
  }
  return { supported: true, reason: null };
}

/**
 * Resolve declarative `serve_options.weight_quant` mode availability for the active model
 * and selected execution branch (`pytorch` for `"compiled"`/`"pytorch"`, `"triton"` for `"triton"`).
 */
export function resolveWeightQuantCapabilities(
  capabilities: ModelCapabilities | null | undefined,
  backend: string,
): {
  supported: boolean;
  reason: string | null;
  allowedModes: string[] | null;
  unavailable: Record<string, string>;
} {
  const groups = getServeOptions(capabilities);
  const wq = groups?.weight_quant;
  if (!wq) {
    return { supported: true, reason: null, allowedModes: null, unavailable: {} };
  }
  if (!wq.supported) {
    return {
      supported: false,
      reason: wq.reason ?? null,
      allowedModes: [],
      unavailable: wq.unavailable ?? {},
    };
  }
  const normalized = backend.trim().toLowerCase();
  const branchKey =
    normalized === "compiled" || normalized === "pytorch"
      ? "pytorch"
      : normalized === "triton"
        ? "triton"
        : null;
  const branchInfo = branchKey && wq.branches ? wq.branches[branchKey] : undefined;
  const choices = branchInfo?.choices ?? wq.choices ?? [];
  const unavailable = branchInfo?.unavailable ?? wq.unavailable ?? {};
  const hasExplicitModes = choices.length > 0 || Object.keys(unavailable).length > 0;
  return {
    supported: true,
    reason: null,
    allowedModes: hasExplicitModes ? choices : null,
    unavailable,
  };
}

/** Return whether a request option (by key or api_field) is supported by the loaded model, with its reason. */
export function findRequestOptionStatus(
  capabilities: ModelCapabilities | null | undefined,
  key: string,
): { supported: boolean; reason: string | null; defaultValue: unknown } {
  const opts = getRequestOptions(capabilities);
  if (!opts) return { supported: true, reason: null, defaultValue: undefined };
  const direct = opts[key];
  if (direct) {
    return {
      supported: direct.supported,
      reason: direct.supported ? null : (direct.reason ?? null),
      defaultValue: direct.default,
    };
  }
  for (const spec of Object.values(opts)) {
    const field = spec.api_field ?? spec.apiField;
    if (field === key) {
      return {
        supported: spec.supported,
        reason: spec.supported ? null : (spec.reason ?? null),
        defaultValue: spec.default,
      };
    }
  }
  return { supported: true, reason: null, defaultValue: undefined };
}

export const serveStatusSchema = v.variant("state", [
  v.object({ state: v.literal("stopped"), port: v.number() }),
  v.object({
    state: v.literal("loading"),
    model: v.string(),
    port: v.number(),
    lastLogLine: v.optional(v.nullable(v.string())),
  }),
  v.object({
    state: v.literal("running_owned"),
    model: v.string(),
    baseUrl: v.optional(v.string(), ""),
    port: v.number(),
    runtimeQuant: v.optional(v.nullable(runtimeQuantSummarySchema)),
    capabilities: v.optional(v.nullable(modelCapabilitiesSchema)),
  }),
  v.object({
    state: v.literal("running_external"),
    models: v.array(v.string()),
    baseUrl: v.optional(v.string(), ""),
    port: v.number(),
    capabilities: v.optional(v.nullable(modelCapabilitiesSchema)),
  }),
  v.object({
    state: v.literal("failed"),
    reason: v.string(),
    diagnostics: v.optional(v.string()),
  }),
]);

export async function getServeStatus(port: number): Promise<ServeStatus> {
  if (!isTauri()) return { state: "stopped", port };
  const raw = await invoke<unknown>("serve_status", { port });
  return parseReply(serveStatusSchema, "serve status", raw);
}

export async function startServe(config: {
  model: string;
  host?: string;
  port: number;
  backend?: string;
  hardwareProfile?: string;
  gpuSelectionMode?: GpuSelectionMode;
  selectedGpuIndices?: number[];
  keepAlive?: number | null;
  maxContext?: number | null;
  timeout?: number | null;
  apiKeyFile?: string;
  verbosity?: EngineVerbosity;
  certifiedOnly?: boolean;
  acceptSlow?: boolean;
  disableUpdateCheck?: boolean;
  extraArgs?: string[];
  weightQuant?: WeightQuantMode;
  dropOriginalWeights?: boolean;
  kvQuant?: KvQuantMode;
  ssdStreamBudgetMb?: number | null;
  chunkedPrefillTokens?: number | null;
  speculative?: SpeculativeMode;
}): Promise<ServeStatus> {
  if (!isTauri()) {
    return { state: "failed", reason: "Native Tauri runtime required to start the engine." };
  }
  const raw = await invoke<unknown>("serve_start", { config });
  return parseReply(serveStatusSchema, "serve status", raw);
}

export async function stopServe(port: number): Promise<ServeStatus> {
  if (!isTauri()) return { state: "stopped", port };
  const raw = await invoke<unknown>("serve_stop", { port });
  return parseReply(serveStatusSchema, "serve status", raw);
}

export const serveFlagsOutcomeSchema = v.object({
  flags: v.array(v.string()),
  weightQuantModes: v.optional(v.array(v.string()), []),
  error: v.optional(v.nullable(v.string())),
});

export type ServeFlagsOutcome = v.InferOutput<typeof serveFlagsOutcomeSchema>;

export async function getEngineServeFlags(): Promise<ServeFlagsOutcome> {
  if (!isTauri()) return { flags: [], weightQuantModes: [], error: null };
  const raw = await invoke<unknown>("engine_serve_flags");
  return parseReply(serveFlagsOutcomeSchema, "serve flags", raw);
}

export const releaseCheckSchema = v.object({
  currentVersion: v.nullable(v.string()),
  latestVersion: v.nullable(v.string()),
  updateAvailable: v.boolean(),
  installedAhead: v.optional(v.boolean()),
  error: v.optional(v.string()),
});

export type ReleaseCheck = v.InferOutput<typeof releaseCheckSchema>;

export async function checkEngineRelease(currentVersion: string | null): Promise<ReleaseCheck> {
  if (!isTauri()) {
    return { currentVersion, latestVersion: null, updateAvailable: false };
  }
  const raw = await invoke<unknown>("engine_check_release", { currentVersion });
  return parseReply(releaseCheckSchema, "engine release check", raw);
}

/** Where Studio is downloaded by hand when the automatic update cannot finish. */
export const STUDIO_MANUAL_DOWNLOAD_URL = "https://neurobrix.org/studio";

export const studioUpdateOutcomeSchema = v.variant("status", [
  v.object({
    status: v.literal("ready_to_install"),
    version: v.string(),
    notes: v.optional(v.nullable(v.string())),
  }),
  v.object({ status: v.literal("up_to_date") }),
  v.object({
    status: v.literal("fallback_manual"),
    version: v.optional(v.nullable(v.string())),
    download_url: v.string(),
    reason: v.string(),
  }),
  v.object({ status: v.literal("check_failed"), reason: v.string() }),
  v.object({ status: v.literal("disabled") }),
]);

export type StudioUpdateOutcome = v.InferOutput<typeof studioUpdateOutcomeSchema>;

/**
 * The background half of a Studio update: the native side asks the signed feed and
 * downloads a newer Studio, its signature verified, without installing it. Never throws:
 * a missing command or a refused reply reads as a failed check, which shows nothing.
 */
export async function checkAndDownloadStudioUpdate(): Promise<StudioUpdateOutcome | null> {
  if (!isTauri()) return null;
  try {
    const raw = await invoke<unknown>("studio_check_and_download_update");
    return parseReply(studioUpdateOutcomeSchema, "studio update check", raw);
  } catch {
    return null;
  }
}

/**
 * "Restart & Install": the native side refuses while Studio is busy, stops the engine it
 * started, checks the signature once more and installs. On success Studio restarts (on
 * Windows the installer closes it); a refusal or a failure throws its message.
 */
export async function installDownloadedStudioUpdate(): Promise<void> {
  if (!isTauri()) throw new Error("Native Tauri runtime required to install an update.");
  await invoke<string>("studio_install_downloaded_update");
}

/** A step of an engine install or update, told by the native side as it starts. */
/** "python": no Python of the machine can run the engine, Studio installs one (uv); "setup": `neurobrix setup`. */
export type EngineMaintenanceStep = "python" | "setup";

export async function upgradeEngine(
  onStep: (step: EngineMaintenanceStep) => void = () => {},
  branch?: "pytorch" | "triton",
): Promise<UpgradeOutcome> {
  if (!isTauri()) {
    return { success: false, message: "Native Tauri runtime required." };
  }
  const channel = new Channel<EngineMaintenanceStep>();
  channel.onmessage = onStep;
  return invoke<UpgradeOutcome>("engine_upgrade", {
    onStep: channel,
    ...(branch ? { branch } : {}),
  });
}

export async function streamChat(
  request: {
    baseUrl: string;
    model: string;
    messages: { role: string; content: string; attachments?: Attachment[] }[];
    temperature?: number;
    maxTokens?: number | null;
    topP?: number;
    topK?: number | null;
    repetitionPenalty?: number | null;
    seed?: number | null;
    enableThinking?: boolean | null;
    /** The options of a spoken reply, named as the engine reads them. */
    fields?: Record<string, unknown>;
    acceptSlow?: boolean;
  },
  onEvent: (ev: StreamEvent) => void,
): Promise<void> {
  if (!isTauri()) throw new Error("Native Tauri runtime required for inference.");
  const explicitMaxTokens =
    typeof request.maxTokens === "number" &&
    Number.isFinite(request.maxTokens) &&
    request.maxTokens >= 1
      ? Math.floor(request.maxTokens)
      : undefined;
  const { maxTokens: _ignoredMaxTokens, ...rest } = request;
  const payload = {
    ...rest,
    ...(explicitMaxTokens !== undefined ? { maxTokens: explicitMaxTokens } : {}),
  };
  const channel = new Channel<unknown>();
  let consentPayload: SlowPlanConsentPayload | null = null;
  let contractError: Error | null = null;
  channel.onmessage = (raw: unknown) => {
    const parsedEvent = v.safeParse(streamEventSchema, raw);
    if (!parsedEvent.success) {
      contractError ??= new StreamEventContractError(v.summarize(parsedEvent.issues));
      return;
    }
    const ev = parsedEvent.output;
    if (ev.event === "error") {
      try {
        const parsedConsent = parseSlowPlanConsentFromError(ev.message);
        if (parsedConsent) {
          consentPayload = parsedConsent;
          return;
        }
      } catch (err: unknown) {
        if (err instanceof SlowPlanConsentContractError) {
          contractError ??= err;
          return;
        }
        throw err;
      }
    }
    onEvent(ev);
  };
  try {
    await invoke("inference_chat_stream", { request: payload, onEvent: channel });
  } catch (err: unknown) {
    if (consentPayload) {
      throw new SlowPlanConsentRequiredError(consentPayload);
    }
    if (contractError) {
      throw contractError;
    }
    const parsed = parseSlowPlanConsentFromError(err);
    if (parsed) {
      throw new SlowPlanConsentRequiredError(parsed);
    }
    throw err;
  }
  if (consentPayload) {
    throw new SlowPlanConsentRequiredError(consentPayload);
  }
  if (contractError) {
    throw contractError;
  }
}

export async function cancelInference(): Promise<boolean> {
  if (!isTauri()) return false;
  return invoke<boolean>("inference_cancel");
}

export async function generateMedia(request: MediaRequest): Promise<MediaReply> {
  if (!isTauri()) throw new Error("Native Tauri runtime required for generation.");
  try {
    return await invoke<MediaReply>("inference_generate_media", { request });
  } catch (err: unknown) {
    const parsed = parseSlowPlanConsentFromError(err);
    if (parsed) {
      throw new SlowPlanConsentRequiredError(parsed);
    }
    throw err;
  }
}

export async function listHistory(): Promise<ConversationSummary[]> {
  if (!isTauri()) return [];
  return invoke<ConversationSummary[]>("history_list");
}

export async function loadHistoryItem(id: string): Promise<ConversationRecord> {
  return invoke<ConversationRecord>("history_load", { id });
}

export async function saveHistoryItem(record: ConversationRecord): Promise<void> {
  if (!isTauri()) return;
  await invoke("history_save", { record });
}

export async function deleteHistoryItem(id: string): Promise<void> {
  if (!isTauri()) return;
  await invoke("history_delete", { id });
}

export async function listProjects(): Promise<ProjectRecord[]> {
  if (!isTauri()) return [];
  return invoke<ProjectRecord[]>("projects_list");
}

export async function saveProject(project: ProjectRecord): Promise<ProjectRecord[]> {
  if (!isTauri()) return [];
  return invoke<ProjectRecord[]>("projects_save", { project });
}

export async function readProjectMemory(projectId: string): Promise<ProjectMemory> {
  return invoke<ProjectMemory>("projects_read_memory", { projectId });
}

export async function writeProjectInstructions(projectId: string, markdown: string): Promise<void> {
  if (!isTauri()) return;
  await invoke("projects_write_instructions", { projectId, markdown });
}

/** Install NBX Code (nibux) as its own uv tool, or bring it to its latest. */
export async function installNbxCode(): Promise<UpgradeOutcome> {
  if (!isTauri()) {
    return { success: false, message: "Native Tauri runtime required to install NBX Code." };
  }
  return invoke<UpgradeOutcome>("nibux_install");
}

export async function getNibuxStatus(): Promise<NibuxAvailability> {
  if (!isTauri()) return { available: false };
  return invoke<NibuxAvailability>("nibux_status");
}

export async function runNibuxTask(
  request: {
    taskId: string;
    prompt: string;
    baseUrl: string;
    model: string;
    workingDir: string;
    sandbox: string;
    approve: string;
    acceptSlow?: boolean;
    resume?: string;
  },
  onEvent: (ev: NibuxStreamEvent) => void,
): Promise<void> {
  if (!isTauri()) throw new Error("Native Tauri runtime required to run nibux.");
  const channel = new Channel<NibuxStreamEvent>();
  channel.onmessage = onEvent;
  await invoke("nibux_run", { request, onEvent: channel });
}

export async function stopNibuxTask(taskId: string): Promise<boolean> {
  if (!isTauri()) return false;
  return invoke<boolean>("nibux_stop", { taskId });
}

/** A part of the engine's storage (Settings > Storage). */
export type StoragePart = "store" | "cache";

const count = v.pipe(v.number(), v.integer(), v.minValue(0));

export const storageReportSchema = v.object({
  dryRun: v.boolean(),
  store: v.nullable(
    v.object({
      dir: v.string(),
      archives: count,
      partials: count,
      unverified: count,
      bytes: count,
    }),
  ),
  cache: v.nullable(v.object({ dir: v.string(), models: count, leftovers: count, bytes: count })),
  freedBytes: count,
  /** Left in place on purpose (a download still running, a model in use), each with why. */
  kept: v.array(v.object({ path: v.string(), why: v.string() })),
  /** Could not be removed, each with the system's error. */
  failed: v.array(v.object({ path: v.string(), error: v.string() })),
  /** Set when anything failed; the counts still state what was done. */
  error: v.nullish(v.string()),
});

export type StorageReport = v.InferOutput<typeof storageReportSchema>;

/** The engine's `keep_archive` setting: keep a model's .nbx archive after installing it. */
export const keepArchiveSettingSchema = v.object({
  key: v.literal("keep_archive"),
  value: v.boolean(),
  default: v.boolean(),
});

export type KeepArchiveSetting = v.InferOutput<typeof keepArchiveSettingSchema>;

export const strategyTierSchema = v.picklist(["all_gpu", "partial_offload", "slow_consent", "cpu"]);

export type StrategyTier = v.InferOutput<typeof strategyTierSchema>;

export const plannedGpuSchema = v.object({
  index: v.number(),
  name: v.string(),
  brand: v.optional(v.string(), ""),
  architecture: v.optional(v.string(), ""),
  unifiedMemory: v.nullish(v.boolean()),
  totalMb: v.number(),
  freeMb: v.nullish(v.number()),
  memoryBytes: v.optional(v.number(), 0),
});

export type PlannedGpu = v.InferOutput<typeof plannedGpuSchema>;

export const modelPlanPreviewSchema = v.object({
  schema: v.string(),
  model: v.string(),
  family: v.nullish(v.string()),
  gpus: v.optional(v.array(plannedGpuSchema), []),
  cardMemoryMb: v.nullish(v.number()),
  cardFreeMb: v.nullish(v.number()),
  downloadSizeBytes: v.nullish(v.number()),
  downloadSizeMb: v.nullish(v.number()),
  totalWeightsBytes: v.nullish(v.number()),
  totalWeightsMb: v.nullish(v.number()),
  memoryNeedBytes: v.nullish(v.number()),
  memoryNeedMb: v.nullish(v.number()),
  strategy: v.string(),
  strategyLabel: v.string(),
  strategyTier: strategyTierSchema,
  needsConsent: v.boolean(),
  estimateS: v.nullish(v.number()),
  estimateDisplay: v.nullish(v.string()),
  why: v.nullish(v.string()),
  dtype: v.nullish(v.string()),
});

export type ModelPlanPreview = v.InferOutput<typeof modelPlanPreviewSchema>;

export const daemonChannelIssueSchema = v.variant("code", [
  v.object({ code: v.literal("not_running") }),
  v.object({ code: v.literal("failed"), detail: v.string() }),
  v.object({ code: v.literal("non_loopback_skipped") }),
  v.object({ code: v.literal("unsupported_route") }),
  v.object({ code: v.literal("unreachable"), detail: v.string() }),
  v.object({
    code: v.literal("http_error"),
    status: v.number(),
    detail: v.nullish(v.string()),
  }),
  v.object({ code: v.literal("unsupported_payload"), detail: v.string() }),
  v.object({ code: v.literal("client_setup_failed"), detail: v.string() }),
]);

export type DaemonChannelIssue = v.InferOutput<typeof daemonChannelIssueSchema>;

export const cliChannelIssueSchema = v.variant("code", [
  v.object({ code: v.literal("engine_not_installed") }),
  v.object({ code: v.literal("plan_command_unsupported") }),
  v.object({ code: v.literal("invalid_settings"), detail: v.string() }),
  v.object({ code: v.literal("spawn_failed"), detail: v.string() }),
  v.object({ code: v.literal("timed_out") }),
  v.object({ code: v.literal("exited_without_plan"), exitCode: v.string() }),
  v.object({ code: v.literal("failed"), detail: v.string() }),
  v.object({ code: v.literal("unsupported_payload"), detail: v.string() }),
  v.object({ code: v.literal("task_failed") }),
]);

export type CliChannelIssue = v.InferOutput<typeof cliChannelIssueSchema>;

export const planUnavailableReasonSchema = v.variant("code", [
  v.object({ code: v.literal("tauri_runtime_required") }),
  v.object({ code: v.literal("invalid_slug"), slug: v.string() }),
  v.object({ code: v.literal("daemon_definitive"), issue: daemonChannelIssueSchema }),
  v.object({
    code: v.literal("both_channels_failed"),
    daemon: daemonChannelIssueSchema,
    cli: cliChannelIssueSchema,
  }),
]);

export type PlanUnavailableReason = v.InferOutput<typeof planUnavailableReasonSchema>;

export const modelPlanOutcomeSchema = v.variant("state", [
  v.object({
    state: v.literal("available"),
    plan: modelPlanPreviewSchema,
    daemonNote: v.nullish(daemonChannelIssueSchema),
  }),
  v.object({ state: v.literal("unavailable"), reason: planUnavailableReasonSchema }),
]);

export type ModelPlanOutcome = v.InferOutput<typeof modelPlanOutcomeSchema>;

export async function previewModelPlan(
  modelSlug: string,
  forceHub = false,
): Promise<ModelPlanOutcome> {
  if (!isTauri()) {
    return {
      state: "unavailable",
      reason: { code: "tauri_runtime_required" },
    };
  }
  const raw = await invoke<unknown>("preview_model_plan", { modelSlug, forceHub });
  return parseReply(modelPlanOutcomeSchema, "model plan preview", raw);
}

function fillPlanTemplate(template: string, values: Record<string, string | number>): string {
  return template.replace(/\{(\w+)\}/g, (_, key: string) => String(values[key] ?? ""));
}

/** Localize a daemon channel issue using the active Studio dictionary. */
export function formatDaemonChannelIssue(issue: DaemonChannelIssue, messages: Messages): string {
  const e = messages.hubModal.planErrors;
  switch (issue.code) {
    case "not_running":
      return e.daemonNotRunning;
    case "failed":
      return fillPlanTemplate(e.daemonFailed, { detail: issue.detail });
    case "non_loopback_skipped":
      return e.daemonNonLoopbackSkipped;
    case "unsupported_route":
      return e.daemonUnsupportedRoute;
    case "unreachable":
      return fillPlanTemplate(e.daemonUnreachable, { detail: issue.detail });
    case "http_error":
      return issue.detail
        ? fillPlanTemplate(e.daemonHttpErrorWithDetail, {
            status: issue.status,
            detail: issue.detail,
          })
        : fillPlanTemplate(e.daemonHttpError, { status: issue.status });
    case "unsupported_payload":
      return fillPlanTemplate(e.daemonUnsupportedPayload, { detail: issue.detail });
    case "client_setup_failed":
      return fillPlanTemplate(e.daemonClientSetupFailed, { detail: issue.detail });
  }
}

/** Localize a CLI channel issue using the active Studio dictionary. */
export function formatCliChannelIssue(issue: CliChannelIssue, messages: Messages): string {
  const e = messages.hubModal.planErrors;
  switch (issue.code) {
    case "engine_not_installed":
      return e.cliEngineNotInstalled;
    case "plan_command_unsupported":
      return e.cliPlanCommandUnsupported;
    case "invalid_settings":
      return fillPlanTemplate(e.cliInvalidSettings, { detail: issue.detail });
    case "spawn_failed":
      return fillPlanTemplate(e.cliSpawnFailed, { detail: issue.detail });
    case "timed_out":
      return e.cliTimedOut;
    case "exited_without_plan":
      return fillPlanTemplate(e.cliExitedWithoutPlan, { exitCode: issue.exitCode });
    case "failed":
      return fillPlanTemplate(e.cliFailed, { detail: issue.detail });
    case "unsupported_payload":
      return fillPlanTemplate(e.cliUnsupportedPayload, { detail: issue.detail });
    case "task_failed":
      return e.cliTaskFailed;
  }
}

/** Localize a structured unavailable plan reason using the active Studio dictionary. */
export function formatPlanUnavailableReason(
  reason: PlanUnavailableReason,
  messages: Messages,
): string {
  const e = messages.hubModal.planErrors;
  switch (reason.code) {
    case "tauri_runtime_required":
      return e.tauriRuntimeRequired;
    case "invalid_slug":
      return fillPlanTemplate(e.invalidSlug, { slug: reason.slug });
    case "daemon_definitive":
      return formatDaemonChannelIssue(reason.issue, messages);
    case "both_channels_failed":
      return fillPlanTemplate(e.bothChannels, {
        daemon: formatDaemonChannelIssue(reason.daemon, messages),
        cli: formatCliChannelIssue(reason.cli, messages),
      });
  }
}

/** Localize the non-blocking daemon diagnostic shown beside a CLI-computed plan. */
export function formatDaemonChannelNote(issue: DaemonChannelIssue, messages: Messages): string {
  return fillPlanTemplate(messages.hubModal.daemonCliNote, {
    daemon: formatDaemonChannelIssue(issue, messages),
  });
}

/** Resolve a size reported in bytes or megabytes (MiB) into bytes for `formatBytes`. */
export function resolvePlanBytes(
  bytes: number | null | undefined,
  mb: number | null | undefined,
  { allowZero = false }: { allowZero?: boolean } = {},
): number | null {
  const isValid = (val: unknown): val is number =>
    typeof val === "number" && Number.isFinite(val) && (allowZero ? val >= 0 : val > 0);
  if (isValid(bytes)) return bytes;
  if (isValid(mb)) return mb * 1024 * 1024;
  return null;
}

/** Format a byte count for plan tiles, preserving `0` as `"0 B"` rather than `"-"`. */
export function formatPlanBytes(bytes: number | null | undefined): string {
  if (bytes === 0) return "0 B";
  return formatBytes(bytes);
}

/** A native reply checked against its schema; a mismatch is refused with what was wrong. */
function parseReply<S extends v.GenericSchema>(
  schema: S,
  what: string,
  raw: unknown,
): v.InferOutput<S> {
  const parsed = v.safeParse(schema, raw);
  if (!parsed.success) {
    throw new Error(`Invalid ${what} from the native side: ${v.summarize(parsed.issues)}.`);
  }
  return parsed.output;
}

/** What `part` holds, read by the engine's dry run (nothing deleted). */
export async function storageReport(part: StoragePart): Promise<StorageReport> {
  const raw = await invoke<unknown>("storage_report", { part });
  return parseReply(storageReportSchema, "storage report", raw);
}

/** Clear `part` through the engine (after the person confirmed). */
export async function storageClear(part: StoragePart): Promise<StorageReport> {
  const raw = await invoke<unknown>("storage_clear", { part });
  return parseReply(storageReportSchema, "storage report", raw);
}

export async function keepArchiveGet(): Promise<KeepArchiveSetting> {
  const raw = await invoke<unknown>("keep_archive_get");
  return parseReply(keepArchiveSettingSchema, "keep_archive setting", raw);
}

export async function keepArchiveSet(value: boolean): Promise<KeepArchiveSetting> {
  const raw = await invoke<unknown>("keep_archive_set", { value });
  return parseReply(keepArchiveSettingSchema, "keep_archive setting", raw);
}

export function formatBytes(bytes: number | null | undefined): string {
  if (!bytes || bytes <= 0) return "-";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let idx = 0;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx += 1;
  }
  return `${value.toFixed(idx === 0 ? 0 : 1)} ${units[idx]}`;
}

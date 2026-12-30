/**
 * What the workspace lets the user give a served model, read from what the engine announces of it
 * (`/v1/capabilities`): the route its family answers on, the files it reads and the options of that
 * route. Every option bears the engine's own name; one left empty is not sent, so the model keeps
 * its own value.
 */
import {
  type Attachment,
  getRequestOptions,
  type MediaRoute,
  type ModelCapabilities,
  type RequestOptionSpec,
} from "./studio.js";

export type OptionKind =
  | "integer"
  | "number"
  | "numberOrText"
  | "boolean"
  | "text"
  | "lines"
  | "choice"
  | Attachment["kind"];

export interface MediaOption {
  key: string;
  kind: OptionKind;
  /** The values offered: the only ones of a `choice`, suggestions for a text. */
  choices?: string[];
  /** The model's own value, shown while the field is empty. */
  placeholder?: string;
  /** A file option that takes several files. */
  many?: boolean;
  /** Shown first, under a translated label. */
  main?: boolean;
  /** Whether the loaded model reads this option (false => rendered disabled with `reason`). */
  supported?: boolean;
  /** Engine-provided reason why this option is unsupported for the loaded model. */
  reason?: string | null;
  /** Optional condition note from the engine when conditionally supported. */
  condition?: string | null;
}

/** Map 1-letter speech language codes and ISO-639 codes to readable names. */
const SINGLE_LETTER_LANGUAGES: Record<string, string> = {
  a: "American English",
  b: "British English",
  e: "Spanish",
  f: "French",
  h: "Hindi",
  i: "Italian",
  j: "Japanese",
  p: "Brazilian Portuguese",
  z: "Mandarin Chinese",
};

export function formatLanguageOption(code: string, uiLocale = "en"): string {
  const trimmed = code.trim();
  if (!trimmed) return "";
  const lower = trimmed.toLowerCase();
  if (SINGLE_LETTER_LANGUAGES[lower]) {
    return `${SINGLE_LETTER_LANGUAGES[lower]} (${trimmed})`;
  }
  try {
    const dn = new Intl.DisplayNames([uiLocale, "en"], { type: "language" });
    const name = dn.of(trimmed);
    if (name && name.toLowerCase() !== lower) {
      const capitalized = name.charAt(0).toUpperCase() + name.slice(1);
      return `${capitalized} (${trimmed})`;
    }
  } catch {
    // Fall back to raw code if Intl.DisplayNames rejects a non-standard tag.
  }
  return trimmed;
}

export type OptionValue = string | Attachment[];
export type OptionDraft = Record<string, OptionValue>;

/** Why a request cannot leave: an input the model needs is missing, or a value is not what its option reads. */
export class MediaInputError extends Error {
  constructor(
    readonly reason: "missing" | "invalid",
    readonly key: string,
  ) {
    super(`${reason}: ${key}`);
    this.name = "MediaInputError";
  }
}

const FAMILY_ROUTES: Record<string, MediaRoute> = {
  image: "images",
  upscaler: "images",
  video: "videos",
  tts: "speech",
  stt: "transcriptions",
};

function familyRoute(family: string | undefined): MediaRoute | null {
  return FAMILY_ROUTES[(family ?? "").trim().toLowerCase()] ?? null;
}

/** Whether a model that talks also draws: the user then says which of the two the reply is. */
function choosesItsReply(c: ModelCapabilities): boolean {
  return (
    !familyRoute(c.family) && ["text", "image"].every((mode) => c.modes.supported.includes(mode))
  );
}

/** The route of the served model; null for a reply in the chat. */
export function mediaRoute(
  capabilities: ModelCapabilities | null,
  category: string | undefined,
  draft: OptionDraft = {},
): MediaRoute | null {
  const route = familyRoute(capabilities?.family || category);
  if (route || !capabilities?.modes.supported.includes("image")) return route;
  return choosesItsReply(capabilities) && draft.reply_as_image !== "true" ? null : "images";
}

/** The files a chat message may carry to the served model. */
export function chatInputs(
  capabilities: ModelCapabilities | null,
  draft: OptionDraft = {},
): Attachment["kind"][] {
  if (!capabilities || mediaRoute(capabilities, undefined, draft)) return [];
  return (["image", "audio", "video"] as const).filter((kind) => capabilities.inputs[kind]);
}

export function isFileKind(kind: OptionKind): kind is Attachment["kind"] {
  return kind === "image" || kind === "audio" || kind === "video";
}

function first(kind: OptionKind, key: string, more: Partial<MediaOption> = {}): MediaOption {
  return { key, kind, main: true, ...more };
}

function choice(key: string, ...choices: string[]): MediaOption {
  return { key, kind: "choice", choices };
}

function announcedSize(c: ModelCapabilities): string | undefined {
  const { defaultWidth, defaultHeight } = c.controls.resolution;
  return defaultWidth && defaultHeight ? `${defaultWidth}x${defaultHeight}` : undefined;
}

/** Presentation-only grouping: options shown in the top grid when supported. */
const PRIMARY_OPTION_KEYS = new Set([
  "input_image",
  "last_image",
  "input_video",
  "mask_image",
  "reference_image",
  "reference_images",
  "input_audio",
  "reference_audio",
  "reference_text",
  "file",
  "voice",
  "language",
  "size",
  "steps",
  "guidance_scale",
  "seed",
  "strength",
  "num_frames",
  "fps",
  "n",
  "speed",
  "task",
  "response_format",
  "outscale",
  "reply_aloud",
  "reply_as_image",
]);

/** Options handled directly by the prompt bar or transport, not by the options panel. */
const EXCLUDED_PANEL_KEYS = new Set([
  "prompt",
  "input",
  "negative_prompt",
  "output",
  "model",
  "messages",
  "stream",
]);

const MULTI_FILE_KEYS = new Set(["reference_images", "reference_audio"]);
const MULTI_LINE_KEYS = new Set(["voice", "reference_text", "lora_path"]);
const NUMBER_OR_TEXT_KEYS = new Set(["speed", "motion_score"]);

const FILE_OPTION_KINDS: Record<string, Attachment["kind"]> = {
  input_image: "image",
  last_image: "image",
  mask_image: "image",
  reference_image: "image",
  reference_images: "image",
  input_video: "video",
  video: "video",
  input_audio: "audio",
  audio: "audio",
  reference_audio: "audio",
  file: "audio",
};

/** Exact HTTP keys accepted by each engine endpoint (`serving/openai_api/routes.py`). */
const ROUTE_ALLOWED_KEYS: Record<MediaRoute, ReadonlySet<string>> = {
  images: new Set([
    "input_image",
    "mask_image",
    "reference_image",
    "input_video",
    "strength",
    "n",
    "size",
    "response_format",
    "seed",
    "steps",
    "guidance_scale",
    "output_format",
    "quality",
    "pag_scale",
    "guidance_mode",
    "decoder",
    "scheduler",
    "flow_shift",
    "style",
    "cfg_normalization",
    "cfg_truncation",
    "interval_guidance",
    "outscale",
    "alpha_upsampler",
    "ext",
    "tile",
    "tile_pad",
    "tile_overlap",
    "pre_pad",
    "patches_size",
    "padding",
    "pad_size",
    "fps",
    "lora_path",
    "lora_scale",
    "image_guidance_scale",
    "reference_guidance",
    "translate_prompt",
  ]),
  videos: new Set([
    "input_image",
    "last_image",
    "input_video",
    "video",
    "mask_image",
    "input_video_at",
    "input_video_frames",
    "strength",
    "n",
    "size",
    "num_frames",
    "fps",
    "steps",
    "guidance_scale",
    "guidance_scale_2",
    "image_guidance_scale",
    "control_scale",
    "seed",
    "reference_images",
    "reference_image",
    "scheduler",
    "flow_shift",
    "guidance_type",
    "apg_mode",
    "stg_scale",
    "stg_layers",
    "step_spacing",
    "motion_score",
    "lora_path",
    "lora_scale",
    "response_format",
    "output_format",
  ]),
  speech: new Set([
    "input_audio",
    "input_type",
    "exaggeration",
    "tts_model",
    "text_reading",
    "top_p",
    "top_k",
    "min_p",
    "repetition_penalty",
    "max_tokens",
    "speed",
    "split_pattern",
    "tagger",
    "phonemes_only",
    "word_timestamps",
    "voice",
    "no_voice",
    "reference_audio",
    "reference_text",
    "steps",
    "guidance_scale",
    "language",
    "task",
    "response_format",
    "seed",
    "temperature",
  ]),
  transcriptions: new Set([
    "file",
    "language",
    "task",
    "response_format",
    "temperature",
    "timestamp_granularities",
    "word_timestamps",
    "beam_size",
    "best_of",
    "patience",
    "length_penalty",
    "condition_on_previous_text",
    "compression_ratio_threshold",
    "logprob_threshold",
    "no_speech_threshold",
    "clip_timestamps",
    "hallucination_silence_threshold",
    "suppress_tokens",
    "carry_initial_prompt",
    "max_tokens",
    "prepend_punctuations",
    "append_punctuations",
    "decoding_strategy",
    "score_norm",
    "softmax_temperature",
    "maes_num_steps",
    "maes_prefix_alpha",
    "maes_expansion_gamma",
    "maes_expansion_beta",
    "segment_gap_threshold",
    "ngram_lm_model",
    "ngram_lm_alpha",
    "temperature_increment_on_fallback",
    "max_line_width",
    "max_line_count",
    "max_words_per_line",
    "highlight_words",
  ]),
};

/** Spoken-reply keys exposed on chat (`route === null`) when the model supports `["text", "audio"]`. */
const CHAT_SPOKEN_KEYS = new Set(["voice", "reference_audio", "language", "task"]);

function inferFileKind(key: string): Attachment["kind"] | null {
  return FILE_OPTION_KINDS[key] ?? null;
}

function optionKindFromSpec(key: string, spec: RequestOptionSpec, choices?: string[]): OptionKind {
  if (key === "size") return "text";
  if (spec.kind === "file_image") return "image";
  if (spec.kind === "file_audio") return "audio";
  if (spec.kind === "file_video") return "video";
  const fileKind = inferFileKind(key);
  if (fileKind) {
    return fileKind;
  }
  if (spec.kind === "string_list" || MULTI_LINE_KEYS.has(key)) return "lines";
  if (NUMBER_OR_TEXT_KEYS.has(key)) return "numberOrText";
  if (spec.kind === "bool" || spec.kind === "boolean") return "boolean";
  if (choices && choices.length > 0 && key !== "language" && key !== "voice") {
    return "choice";
  }
  if (spec.kind === "int" || spec.kind === "integer") return "integer";
  if (spec.kind === "float" || spec.kind === "number") return "number";
  return "text";
}

function stringChoices(raw: unknown[] | null | undefined): string[] | undefined {
  if (!Array.isArray(raw) || raw.length === 0) return undefined;
  const list = raw
    .map((item) => (typeof item === "string" || typeof item === "number" ? String(item) : ""))
    .filter(Boolean);
  return list.length > 0 ? list : undefined;
}

function declaredOptionsFromRequestOptions(
  c: ModelCapabilities,
  route: MediaRoute | null,
  specs: Record<string, RequestOptionSpec>,
): MediaOption[] {
  const out: MediaOption[] = [];
  const seen = new Set<string>();

  if (choosesItsReply(c)) {
    out.push(first("boolean", "reply_as_image"));
    seen.add("reply_as_image");
  }
  const hasSpokenReply =
    route === null && ["text", "audio"].every((mode) => c.modes.supported.includes(mode));
  if (hasSpokenReply) {
    out.push(first("boolean", "reply_aloud"));
    seen.add("reply_aloud");
  }
  if (route === null && !hasSpokenReply) {
    return out;
  }

  const allowedKeys = route === null ? CHAT_SPOKEN_KEYS : ROUTE_ALLOWED_KEYS[route];

  for (const [optName, spec] of Object.entries(specs)) {
    if (spec.kind === "object") continue;
    const hasExplicitNullApiField =
      ("api_field" in spec && spec.api_field === null) ||
      ("apiField" in spec && spec.apiField === null);
    if (hasExplicitNullApiField) continue;

    let key = (spec.api_field ?? spec.apiField ?? optName).trim();
    if (!key) continue;
    if (key === "audio") {
      if (route === "transcriptions") key = "file";
      else if (route === "speech") key = "input_audio";
    } else if (key === "video" && route === "images") {
      key = "input_video";
    }
    if (EXCLUDED_PANEL_KEYS.has(key) || !allowedKeys.has(key) || seen.has(key)) continue;
    seen.add(key);

    let choices = stringChoices(spec.choices);
    if (!choices && key === "voice" && c.controls.voices.items.length > 0) {
      choices = c.controls.voices.items.map((v) => v.id);
    }
    if (!choices && key === "language") {
      const langs =
        route === "transcriptions" ? c.controls.stt.languages : c.controls.speech.languages;
      if (langs.length > 0) choices = langs;
    }

    const kind = optionKindFromSpec(key, spec, choices);
    const ownDefault = key === "size" ? undefined : (spec.default ?? c.defaults[key]);
    let placeholder =
      typeof ownDefault === "number" || typeof ownDefault === "string"
        ? String(ownDefault)
        : undefined;
    if (key === "size") placeholder = announcedSize(c);
    if (!placeholder && key === "voice" && c.controls.voices.default) {
      placeholder = c.controls.voices.default;
    }

    const supported = spec.supported;
    out.push({
      key,
      kind,
      ...(choices ? { choices } : {}),
      ...(placeholder !== undefined ? { placeholder } : {}),
      ...(MULTI_FILE_KEYS.has(key) ? { many: true } : {}),
      main: supported && PRIMARY_OPTION_KEYS.has(key),
      supported,
      reason: supported ? null : (spec.reason ?? null),
      condition: supported ? (spec.condition ?? null) : null,
    });
  }

  return out;
}

/**
 * Graceful fallback for older engines (e.g. neurobrix 0.8.2) that do not yet publish
 * `request_options`: derives controls strictly from generic `inputs`, `modes`, `controls`,
 * and `defaults` without any hardcoded per-family option table.
 */
function fallbackCapabilityOptions(c: ModelCapabilities, route: MediaRoute | null): MediaOption[] {
  const out: MediaOption[] = [];
  const seen = new Set<string>();
  const add = (opt: MediaOption) => {
    if (seen.has(opt.key)) return;
    seen.add(opt.key);
    out.push({ ...opt, supported: true, reason: null });
  };

  if (choosesItsReply(c)) add(first("boolean", "reply_as_image"));

  if (route === null) {
    if (!["text", "audio"].every((mode) => c.modes.supported.includes(mode))) return out;
    const { speech, voices } = c.controls;
    add(first("boolean", "reply_aloud"));
    if (voices.supported) {
      add(
        first("text", "voice", {
          choices: voices.items.map((v) => v.id),
          placeholder: voices.default ?? undefined,
        }),
      );
    }
    if (voices.cloning || c.inputs.referenceAudio) add(first("audio", "reference_audio"));
    add(first("text", "language", { choices: speech.languages }));
    add(first("text", "task"));
    return out;
  }

  // Generic capability-driven inputs (no per-family table)
  if (route === "transcriptions") {
    add(first("audio", "file"));
  } else {
    if (c.inputs.image || c.modes.supported.includes("i2v")) {
      add(first("image", "input_image"));
    }
    if (c.modes.supported.includes("inpainting") || c.modes.supported.includes("v2v")) {
      add(first("image", "mask_image"));
    }
    if (c.inputs.video || c.modes.supported.includes("v2v")) {
      add(first("video", "input_video"));
    }
    if (c.inputs.audio) add(first("audio", "input_audio"));
    if (c.inputs.referenceAudio || c.controls.voices.cloning) {
      add(first("audio", "reference_audio", { many: true }));
      add(first("lines", "reference_text"));
    }
  }

  // Generic controls announced by the engine (graceful 0.8.2 fallback when request_options is absent)
  if (route === "images" || route === "videos") {
    const isUpscaler = c.family.toLowerCase() === "upscaler";
    if (isUpscaler) {
      add(first("number", "outscale"));
    } else {
      add(first("text", "size", { placeholder: announcedSize(c) }));
    }
    if (route === "videos" || c.controls.video.supported) {
      add(
        first("integer", "num_frames", {
          placeholder: c.controls.video.defaultNumFrames?.toString(),
        }),
      );
      add(first("integer", "fps", { placeholder: c.controls.video.defaultFps?.toString() }));
    }
    if (c.controls.strength.supported) add(first("number", "strength"));
    add(first("integer", "steps"));
    add(first("number", "guidance_scale"));
    add(first("integer", "seed"));
    if (!isUpscaler) {
      add({ key: "flow_shift", kind: "number" });
    }
  } else {
    if (c.controls.resolution.supported || announcedSize(c)) {
      add(first("text", "size", { placeholder: announcedSize(c) }));
    }
    if (c.controls.strength.supported) add(first("number", "strength"));
  }
  if (c.controls.voices.supported) {
    add(
      first("lines", "voice", {
        choices: c.controls.voices.items.map((v) => v.id),
        placeholder: c.controls.voices.default ?? undefined,
      }),
    );
  }
  if (route === "speech" || route === "transcriptions") {
    const langs =
      route === "transcriptions" ? c.controls.stt.languages : c.controls.speech.languages;
    add(first("text", "language", { choices: langs }));
    if (route === "speech") add(first("integer", "seed"));
  }
  if (c.controls.stt.tasks.length > 0) {
    add({ ...choice("task", ...c.controls.stt.tasks), main: true });
  }
  for (const opt of c.controls.speech.options) {
    if (opt === "speed") add(first("numberOrText", "speed"));
    else if (opt === "phonemes_only") add({ key: opt, kind: "boolean" });
    else if (opt === "exaggeration") add({ key: opt, kind: "number" });
    else add({ key: opt, kind: "text" });
  }

  // Any scalar default announced by the container in `defaults`
  for (const [key, val] of Object.entries(c.defaults)) {
    if (EXCLUDED_PANEL_KEYS.has(key) || seen.has(key)) continue;
    if (typeof val === "number") {
      add({
        key,
        kind: Number.isInteger(val) ? "integer" : "number",
        placeholder: String(val),
        main: PRIMARY_OPTION_KEYS.has(key),
      });
    } else if (typeof val === "string") {
      add({
        key,
        kind: "text",
        placeholder: val,
        main: PRIMARY_OPTION_KEYS.has(key),
      });
    } else if (typeof val === "boolean") {
      add({ key, kind: "boolean", main: PRIMARY_OPTION_KEYS.has(key) });
    }
  }

  return out;
}

/** The options of the reply `draft` asks for; none while the model's announcement is not known. */
export function mediaOptions(
  capabilities: ModelCapabilities | null,
  draft: OptionDraft = {},
): MediaOption[] {
  if (!capabilities) return [];
  const route = mediaRoute(capabilities, undefined, draft);
  const specs = getRequestOptions(capabilities);
  if (specs) {
    return declaredOptionsFromRequestOptions(capabilities, route, specs);
  }
  return fallbackCapabilityOptions(capabilities, route).map((option) => {
    const own = capabilities.defaults[option.key];
    const said = typeof own === "number" || typeof own === "string" ? String(own) : undefined;
    return { ...option, placeholder: option.placeholder ?? said };
  });
}

function filesOf(draft: OptionDraft, key: string): Attachment[] {
  const value = draft[key];
  return Array.isArray(value) ? value : [];
}

/** Whether the request may leave with no text: the model works from a file, and that file is given. */
export function goesWithoutText(
  capabilities: ModelCapabilities | null,
  attachments: Attachment[],
  draft: OptionDraft,
): boolean {
  if (!capabilities) return false;
  const given = (key: string) => filesOf(draft, key).length > 0;
  switch (mediaRoute(capabilities, undefined, draft)) {
    case null:
      return attachments.length > 0;
    case "transcriptions":
      return given("file");
    case "speech":
      return capabilities.inputs.audio && given("input_audio");
    case "images":
      return (
        capabilities.family.toLowerCase() === "upscaler" &&
        (given("input_image") || given("input_video"))
      );
    default:
      return false;
  }
}

function readNumber(option: MediaOption, text: string): number {
  const value = Number(text);
  if (!Number.isFinite(value) || (option.kind === "integer" && !Number.isInteger(value))) {
    throw new MediaInputError("invalid", option.key);
  }
  return value;
}

function readOption(option: MediaOption, draft: OptionDraft): unknown {
  const value = draft[option.key];
  if (isFileKind(option.kind)) {
    const urls = filesOf(draft, option.key).map((file) => file.dataUrl);
    if (urls.length === 0) return undefined;
    // `reference_images` is always a list; any other key takes one file as it is
    return urls.length > 1 || option.key === "reference_images" ? urls : urls[0];
  }
  const text = typeof value === "string" ? value.trim() : "";
  if (!text) return undefined;
  switch (option.kind) {
    case "integer":
    case "number":
      return readNumber(option, text);
    case "numberOrText":
      return Number.isFinite(Number(text)) ? Number(text) : text;
    case "boolean":
      return text === "true";
    case "lines": {
      const lines = text
        .split("\n")
        .map((line) => line.trim())
        .filter(Boolean);
      // one text is written on as many lines as the user likes; several recordings have one line each
      if (option.key === "reference_text" && filesOf(draft, "reference_audio").length < 2) {
        return text;
      }
      return lines.length > 1 ? lines : lines[0];
    }
    default:
      return text;
  }
}

const REQUIRED_KEYS: Record<MediaRoute, Record<string, string>> = {
  images: { image: "input_image", video: "input_video" },
  videos: { image: "input_image", video: "input_video" },
  speech: { audio: "input_audio" },
  transcriptions: { audio: "file" },
};

/** The body of the request, and the sound file of a transcription. */
export function buildMediaRequest(
  capabilities: ModelCapabilities | null,
  route: MediaRoute,
  prompt: string,
  draft: OptionDraft,
): { fields: Record<string, unknown>; file?: { name: string; dataUrl: string } } {
  if (capabilities?.family.toLowerCase() === "upscaler") {
    if (!filesOf(draft, "input_image").length && !filesOf(draft, "input_video").length) {
      throw new MediaInputError("missing", "input_image");
    }
  } else {
    // what a model that also talks announces is for the chat, any one of several; to draw, it needs words
    const required = familyRoute(capabilities?.family) ? capabilities?.inputs.required : ["text"];
    for (const input of required ?? []) {
      if (input === "text" && !prompt) throw new MediaInputError("missing", "text");
      const key = REQUIRED_KEYS[route][input];
      if (key && filesOf(draft, key).length === 0) throw new MediaInputError("missing", key);
    }
  }
  const [file] = filesOf(draft, "file");
  if (route === "transcriptions" && !file) throw new MediaInputError("missing", "file");

  const fields: Record<string, unknown> = {};
  if (prompt) fields[route === "speech" ? "input" : "prompt"] = prompt;
  for (const option of mediaOptions(capabilities, draft)) {
    // skip unsupported options, the sound file beside fields, and the route toggle itself
    if (option.supported === false || option.key === "file" || option.key === "reply_as_image") {
      continue;
    }
    const value = readOption(option, draft);
    if (value !== undefined) fields[option.key] = value;
  }
  return route === "transcriptions" && file
    ? { fields, file: { name: file.name, dataUrl: file.dataUrl } }
    : { fields };
}

/** What a chat request carries for its reply to be said aloud; nothing unless it is asked for. */
export function buildSpokenReply(
  capabilities: ModelCapabilities | null,
  draft: OptionDraft,
): Record<string, unknown> {
  const given: Record<string, unknown> = {};
  for (const option of mediaOptions(capabilities, draft)) {
    if (option.supported === false) continue;
    const value = readOption(option, draft);
    if (value !== undefined) given[option.key] = value;
  }
  const { reply_as_image: _reply, reply_aloud, voice, ...rest } = given;
  if (reply_aloud !== true) return {};
  return { modalities: ["text", "audio"], ...(voice ? { audio: { voice } } : {}), ...rest };
}

/** The files of `draft` the request carries, for the message that shows what was sent. */
export function sentFiles(
  capabilities: ModelCapabilities | null,
  draft: OptionDraft,
): Attachment[] {
  return mediaOptions(capabilities, draft)
    .filter((option) => option.supported !== false && isFileKind(option.kind))
    .flatMap((option) => filesOf(draft, option.key));
}

/** A picked file, read whole. */
export function readAttachment(file: File, kind: Attachment["kind"]): Promise<Attachment> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve({ kind, name: file.name, dataUrl: String(reader.result) });
    reader.onerror = () => reject(reader.error ?? new Error(`${file.name} cannot be read.`));
    reader.readAsDataURL(file);
  });
}

/** What a file of this type is: a picked one, or one the engine answers with. */
export function kindOfType(mime: string | undefined): Attachment["kind"] | null {
  const kind = mime?.split("/")[0];
  return kind === "image" || kind === "audio" || kind === "video" ? kind : null;
}

/** The name an answer's file is downloaded under: its own on disk. */
export function mediaFileName(id: string, path?: string, mime?: string): string {
  const onDisk = path?.split(/[\\/]/).pop();
  if (onDisk) return onDisk;
  return `neurobrix-${id}.${mime?.split("/")[1] ?? "bin"}`;
}

/** The translated label of an option, or the engine's own name for the finer ones. */
export function mediaLabel(labels: Partial<Record<string, string>>, key: string): string {
  return labels[key] ?? key;
}

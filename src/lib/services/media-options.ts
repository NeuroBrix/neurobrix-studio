/**
 * What the workspace lets the user give a served model, read from what the engine announces of it
 * (`/v1/capabilities`): the route its family answers on, the files it reads and the options of that
 * route. Every option bears the engine's own name; one left empty is not sent, so the model keeps
 * its own value.
 */
import type { Attachment, MediaRoute, ModelCapabilities } from "./studio.js";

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

function named(kind: OptionKind, ...keys: string[]): MediaOption[] {
  return keys.map((key) => ({ key, kind }));
}

function first(kind: OptionKind, key: string, more: Partial<MediaOption> = {}): MediaOption {
  return { key, kind, main: true, ...more };
}

function choice(key: string, ...choices: string[]): MediaOption {
  return { key, kind: "choice", choices };
}

const when = (told: boolean, ...options: MediaOption[]): MediaOption[] => (told ? options : []);

function announcedSize(c: ModelCapabilities): string | undefined {
  const { defaultWidth, defaultHeight } = c.controls.resolution;
  return defaultWidth && defaultHeight ? `${defaultWidth}x${defaultHeight}` : undefined;
}

function upscalerOptions(c: ModelCapabilities): MediaOption[] {
  return [
    first("image", "input_image"),
    ...when(c.inputs.video, first("video", "input_video"), first("number", "fps")),
    first("number", "outscale"),
    first("integer", "steps"),
    first("number", "guidance_scale"),
    first("integer", "seed"),
    choice("alpha_upsampler", "realesrgan", "bicubic"),
    choice("ext", "auto", "png", "jpg"),
    ...named(
      "integer",
      "tile",
      "tile_pad",
      "tile_overlap",
      "pre_pad",
      "patches_size",
      "padding",
      "pad_size",
    ),
    ...named("text", "scheduler"),
  ];
}

function imageOptions(c: ModelCapabilities): MediaOption[] {
  const edits = c.inputs.image;
  return [
    ...when(edits, first("image", "input_image")),
    ...when(c.modes.supported.includes("inpainting"), first("image", "mask_image")),
    ...when(edits, first("image", "reference_image")),
    // a model that also talks watches a video to speak of it, not to draw
    ...when(c.inputs.video && familyRoute(c.family) !== null, first("video", "input_video")),
    ...when(c.controls.strength.supported, first("number", "strength")),
    first("text", "size", { placeholder: announcedSize(c) }),
    first("integer", "steps"),
    first("number", "guidance_scale"),
    first("integer", "seed"),
    first("integer", "n"),
    ...when(
      edits,
      ...named("number", "image_guidance_scale"),
      ...named("text", "reference_guidance"),
    ),
    ...named("text", "scheduler", "style", "guidance_mode", "decoder", "interval_guidance"),
    ...named("number", "flow_shift", "pag_scale", "cfg_normalization", "cfg_truncation"),
    ...named("boolean", "translate_prompt"),
    ...named("lines", "lora_path"),
    ...named("number", "lora_scale"),
  ];
}

function videoOptions(c: ModelCapabilities): MediaOption[] {
  const fromImage = c.inputs.image || c.modes.supported.includes("i2v");
  const fromVideo = c.modes.supported.includes("v2v");
  const { defaultNumFrames, defaultFps } = c.controls.video;
  return [
    ...when(fromImage, first("image", "input_image"), first("image", "last_image")),
    ...when(fromVideo, first("video", "input_video"), first("image", "mask_image")),
    first("image", "reference_images", { many: true }),
    ...when(c.controls.strength.supported, first("number", "strength")),
    first("text", "size", { placeholder: announcedSize(c) }),
    first("integer", "num_frames", { placeholder: defaultNumFrames?.toString() }),
    first("integer", "fps", { placeholder: defaultFps?.toString() }),
    first("integer", "steps"),
    first("number", "guidance_scale"),
    first("integer", "seed"),
    first("integer", "n"),
    ...when(
      fromVideo,
      choice("input_video_at", "start", "end"),
      ...named("integer", "input_video_frames"),
    ),
    ...named("number", "guidance_scale_2", "image_guidance_scale", "control_scale", "flow_shift"),
    ...named("text", "scheduler"),
    choice("guidance_type", "classifier_free", "adaptive_projected", "skipped_attention"),
    choice("apg_mode", "hw", "thw", "t"),
    ...named("number", "stg_scale"),
    ...named("text", "stg_layers"),
    choice("step_spacing", "scheduler", "linear_quadratic"),
    ...named("numberOrText", "motion_score"),
    ...named("lines", "lora_path"),
    ...named("number", "lora_scale"),
  ];
}

function speechOptions(c: ModelCapabilities): MediaOption[] {
  const { speech, voices } = c.controls;
  const reads = (option: string) => speech.options.includes(option);
  return [
    ...when(
      voices.supported,
      first("lines", "voice", {
        choices: voices.items.map((voice) => voice.id),
        placeholder: voices.default ?? undefined,
      }),
    ),
    ...when(
      voices.cloning || c.inputs.referenceAudio,
      first("audio", "reference_audio", { many: true }),
      first("lines", "reference_text"),
    ),
    ...when(c.inputs.audio, first("audio", "input_audio")),
    first("text", "language", { choices: speech.languages }),
    ...when(reads("speed"), first("numberOrText", "speed")),
    first("integer", "seed"),
    ...when(reads("phonemes"), choice("input_type", "text", "phonemes")),
    ...when(reads("phonemes_only"), ...named("boolean", "phonemes_only")),
    ...when(speech.wordTimestamps.length > 0, ...named("boolean", "word_timestamps")),
    ...when(reads("split_pattern"), ...named("text", "split_pattern")),
    ...when(reads("tagger"), choice("tagger", ...speech.taggers)),
    ...when(reads("exaggeration"), ...named("number", "exaggeration")),
    ...when(reads("tts_model"), choice("tts_model", ...speech.speechModels)),
    ...when(reads("text_reading"), choice("text_reading", ...speech.textReadings)),
    ...when(voices.supported, ...named("boolean", "no_voice")),
    ...named("number", "temperature", "top_p"),
    ...named("integer", "top_k"),
    ...named("number", "min_p", "repetition_penalty"),
    ...named("integer", "max_tokens", "steps"),
    ...named("number", "guidance_scale"),
  ];
}

function transcriptionOptions(c: ModelCapabilities): MediaOption[] {
  const { stt } = c.controls;
  return [
    first("audio", "file"),
    first("text", "language", { choices: stt.languages }),
    ...when(stt.tasks.length > 0, { ...choice("task", ...stt.tasks), main: true }),
    {
      ...choice("response_format", "json", "text", "srt", "vtt", "tsv", "verbose_json"),
      main: true,
    },
    ...named("boolean", "word_timestamps", "highlight_words"),
    ...named("integer", "max_line_width", "max_line_count", "max_words_per_line"),
    ...named("number", "temperature"),
    ...named("text", "temperature_increment_on_fallback"),
    ...named("integer", "beam_size", "best_of"),
    ...named("number", "patience", "length_penalty"),
    ...named(
      "text",
      "compression_ratio_threshold",
      "logprob_threshold",
      "no_speech_threshold",
      "suppress_tokens",
      "clip_timestamps",
      "prepend_punctuations",
      "append_punctuations",
    ),
    ...named("boolean", "condition_on_previous_text", "carry_initial_prompt"),
    ...named("number", "hallucination_silence_threshold"),
    ...named("integer", "max_tokens"),
    choice("decoding_strategy", "greedy", "beam", "maes"),
    ...named("integer", "maes_num_steps", "maes_prefix_alpha", "maes_expansion_beta"),
    ...named("number", "maes_expansion_gamma", "softmax_temperature"),
    ...named("boolean", "score_norm"),
    ...named("text", "ngram_lm_model"),
    ...named("number", "ngram_lm_alpha"),
    ...named("integer", "segment_gap_threshold"),
  ];
}

/**
 * The options of a reply said aloud, for a chat model whose family answers in text and in sound.
 * The engine alone knows whether this very model speaks, and says so when it does not.
 */
function spokenReplyOptions(c: ModelCapabilities): MediaOption[] {
  if (!["text", "audio"].every((mode) => c.modes.supported.includes(mode))) return [];
  const { speech, voices } = c.controls;
  return [
    first("boolean", "reply_aloud"),
    ...when(
      voices.supported,
      first("text", "voice", {
        choices: voices.items.map((voice) => voice.id),
        placeholder: voices.default ?? undefined,
      }),
    ),
    ...when(voices.cloning || c.inputs.referenceAudio, first("audio", "reference_audio")),
    first("text", "language", { choices: speech.languages }),
    first("text", "task"),
  ];
}

/** The options of the reply `draft` asks for; none while the model's announcement is not known. */
export function mediaOptions(
  capabilities: ModelCapabilities | null,
  draft: OptionDraft = {},
): MediaOption[] {
  if (!capabilities) return [];
  const upscales = capabilities.family.toLowerCase() === "upscaler";
  const options = {
    images: upscales ? upscalerOptions : imageOptions,
    videos: videoOptions,
    speech: speechOptions,
    transcriptions: transcriptionOptions,
  };
  const route = mediaRoute(capabilities, undefined, draft);
  return [
    ...when(choosesItsReply(capabilities), first("boolean", "reply_as_image")),
    ...(route ? options[route] : spokenReplyOptions)(capabilities),
  ].map((option) => {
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
    // the sound file goes beside the fields, and the choice of an image is the route itself
    if (option.key === "file" || option.key === "reply_as_image") continue;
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
    .filter((option) => isFileKind(option.kind))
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

import { invoke, isTauri } from "@tauri-apps/api/core";
import * as v from "valibot";
import {
  parseSlowPlanConsentFromError,
  SlowPlanConsentRequiredError,
} from "./slow-plan-consent.js";

/** One voice as the engine lists it; older containers carry only `id`. */
export const voiceSchema = v.object({
  object: v.optional(v.literal("voice")),
  id: v.pipe(v.string(), v.minLength(1)),
  language: v.optional(v.nullable(v.string())),
  espeak: v.optional(v.nullable(v.string())),
  gender: v.optional(v.nullable(v.string())),
});

export type Voice = v.InferOutput<typeof voiceSchema>;

/** `GET /v1/audio/voices` (HTTP 200). */
export const voiceListSchema = v.object({
  object: v.literal("list"),
  default: v.nullable(v.pipe(v.string(), v.minLength(1))),
  data: v.array(voiceSchema),
});

export type VoiceList = v.InferOutput<typeof voiceListSchema>;

/** What the native `inference_list_voices` command returns. */
const voicesOutcomeSchema = v.variant("state", [
  v.object({ state: v.literal("listed"), list: v.unknown() }),
  v.object({ state: v.literal("none"), code: v.nullable(v.string()) }),
]);

/** A media file the engine produced, saved by the native side. */
export const speechMediaSchema = v.object({
  dataUrl: v.pipe(v.string(), v.startsWith("data:audio/")),
  savedPath: v.pipe(v.string(), v.minLength(1)),
  mimeType: v.pipe(v.string(), v.startsWith("audio/")),
});

export type SpeechMedia = v.InferOutput<typeof speechMediaSchema>;

function invalid(what: string, issues: [v.BaseIssue<unknown>, ...v.BaseIssue<unknown>[]]): Error {
  return new Error(
    `Invalid ${what} from the engine: ${v.summarize(issues)}. Update NeuroBrix Studio or the engine so both use the same contract.`,
  );
}

/**
 * Parse the native voice-list outcome. A 404 (no voices, or an engine without the route)
 * is `null`: the model offers no voice list. A listed answer must hold the contract.
 */
export function parseVoicesOutcome(raw: unknown): VoiceList | null {
  const outcome = v.safeParse(voicesOutcomeSchema, raw);
  if (!outcome.success) throw invalid("voice list outcome", outcome.issues);
  if (outcome.output.state === "none") return null;
  const list = v.safeParse(voiceListSchema, outcome.output.list);
  if (!list.success) throw invalid("voice list", list.issues);
  return list.output;
}

/** The served model's voices, or `null` when it offers no voice list. */
export async function listVoices(baseUrl: string): Promise<VoiceList | null> {
  if (!isTauri()) throw new Error("Native Tauri runtime required to read the model's voices.");
  const raw = await invoke<unknown>("inference_list_voices", { baseUrl });
  return parseVoicesOutcome(raw);
}

export interface SpeechRequest {
  baseUrl: string;
  model: string;
  input: string;
  voice?: string | null;
  seed?: number | null;
  acceptSlow?: boolean;
}

/** `POST /v1/audio/speech`: the WAV the engine produced, saved and returned as a data URL. */
export async function generateSpeech(request: SpeechRequest): Promise<SpeechMedia> {
  if (!isTauri()) throw new Error("Native Tauri runtime required for speech generation.");
  let raw: unknown;
  try {
    raw = await invoke<unknown>("inference_generate_speech", {
      request: {
        baseUrl: request.baseUrl,
        model: request.model,
        input: request.input,
        voice: request.voice ?? null,
        seed: request.seed ?? null,
        acceptSlow: request.acceptSlow ?? false,
      },
    });
  } catch (err: unknown) {
    const parsed = parseSlowPlanConsentFromError(err);
    if (parsed) throw new SlowPlanConsentRequiredError(parsed);
    throw err;
  }
  const media = v.safeParse(speechMediaSchema, raw);
  if (!media.success) throw invalid("speech result", media.issues);
  return media.output;
}

/**
 * A WebVTT captions track for generated speech: one cue holding the text the model spoke,
 * as a data URL. The cue spans the whole clip (the engine reports no word timings).
 */
export function speechCaptionsUrl(spokenText: string): string {
  // A cue's text may not hold "-->" nor a blank line (either would end or break the cue),
  // and "&", "<", ">" are WebVTT markup: they are escaped ("&" first) to be shown as typed.
  const cue = spokenText
    .replaceAll("-->", "->")
    .replace(/\n\s*\n/g, "\n")
    .trim()
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;");
  const vtt = `WEBVTT\n\n00:00:00.000 --> 99:59:59.999\n${cue}\n`;
  return `data:text/vtt;charset=utf-8,${encodeURIComponent(vtt)}`;
}

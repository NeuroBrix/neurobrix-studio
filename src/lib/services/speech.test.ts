import { beforeEach, describe, expect, test, vi } from "vitest";
import { type SlowPlanConsentPayload, SlowPlanConsentRequiredError } from "./slow-plan-consent.js";

const mockInvoke = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
  isTauri: () => true,
}));

import { generateSpeech, listVoices, parseVoicesOutcome, speechCaptionsUrl } from "./speech.js";

const BASE_URL = "http://127.0.0.1:8765/v1";

const WITH_DEFAULT = {
  object: "list",
  default: "voice_b",
  data: [
    { object: "voice", id: "voice_a", language: "lang_x", espeak: "x", gender: "gender_1" },
    { object: "voice", id: "voice_b", language: "lang_y", espeak: null, gender: null },
  ],
};

describe("voice list contract", () => {
  test("a listed answer keeps its default and the facts each voice carries", () => {
    const list = parseVoicesOutcome({ state: "listed", list: WITH_DEFAULT });
    expect(list?.default).toBe("voice_b");
    expect(list?.data.map((voice) => voice.id)).toEqual(["voice_a", "voice_b"]);
    expect(list?.data[0].language).toBe("lang_x");
  });

  test("entries of an older container carry only their id, and the default may be null", () => {
    const list = parseVoicesOutcome({
      state: "listed",
      list: { object: "list", default: null, data: [{ id: "voice_a" }, { id: "voice_b" }] },
    });
    expect(list?.default).toBeNull();
    expect(list?.data).toEqual([{ id: "voice_a" }, { id: "voice_b" }]);
  });

  test("a 404 (no voices, or an engine without the route) is no voice list", () => {
    expect(parseVoicesOutcome({ state: "none", code: "no_voices" })).toBeNull();
    expect(parseVoicesOutcome({ state: "none", code: "unknown_route" })).toBeNull();
    expect(parseVoicesOutcome({ state: "none", code: null })).toBeNull();
  });

  test("a list that breaks the contract is refused, never read as empty", () => {
    expect(() =>
      parseVoicesOutcome({ state: "listed", list: { object: "list", data: [{ id: "a" }] } }),
    ).toThrow(/Invalid voice list/);
    expect(() =>
      parseVoicesOutcome({
        state: "listed",
        list: { object: "list", default: null, data: [{ id: "" }] },
      }),
    ).toThrow(/Invalid voice list/);
    expect(() => parseVoicesOutcome({ state: "maybe" })).toThrow(/Invalid voice list outcome/);
  });
});

describe("speech service transport", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
  });

  test("listVoices asks the native side for the served model's voices", async () => {
    mockInvoke.mockResolvedValueOnce({ state: "listed", list: WITH_DEFAULT });
    const list = await listVoices(BASE_URL);
    expect(mockInvoke).toHaveBeenCalledWith("inference_list_voices", { baseUrl: BASE_URL });
    expect(list?.default).toBe("voice_b");
  });

  test("generateSpeech sends the chosen voice and validates the saved audio", async () => {
    const media = {
      dataUrl: "data:audio/wav;base64,UklGRg==",
      savedPath: "/outputs/speech_1.wav",
      mimeType: "audio/wav",
    };
    mockInvoke.mockResolvedValueOnce(media);
    await expect(
      generateSpeech({ baseUrl: BASE_URL, model: "org/speech", input: "Hi", voice: "voice_a" }),
    ).resolves.toEqual(media);
    expect(mockInvoke).toHaveBeenCalledWith("inference_generate_speech", {
      request: {
        baseUrl: BASE_URL,
        model: "org/speech",
        input: "Hi",
        voice: "voice_a",
        seed: null,
        acceptSlow: false,
      },
    });
  });

  test("a result that is not audio is a contract failure", async () => {
    mockInvoke.mockResolvedValueOnce({
      dataUrl: "data:image/png;base64,AA==",
      savedPath: "/outputs/x.png",
      mimeType: "image/png",
    });
    await expect(
      generateSpeech({ baseUrl: BASE_URL, model: "org/speech", input: "Hi" }),
    ).rejects.toThrow(/Invalid speech result/);
  });

  test("an HTTP 409 slow-plan answer becomes the consent error, other refusals stay as said", async () => {
    const payload: SlowPlanConsentPayload = {
      error: "slow_plan_consent_required",
      model: "org/speech",
      strategy: "cpu_offload",
      strategy_label: "CPU offload",
      estimate_s: null,
      estimate_display: null,
      estimate_rate: null,
      message: "This plan is slow.",
    };
    mockInvoke.mockRejectedValueOnce(
      `Engine returned HTTP 409 Conflict: ${JSON.stringify(payload)}`,
    );
    await expect(
      generateSpeech({ baseUrl: BASE_URL, model: "org/speech", input: "Hi" }),
    ).rejects.toBeInstanceOf(SlowPlanConsentRequiredError);

    const refusal = 'Engine returned HTTP 400 Bad Request: {"error":{"param":"voice"}}';
    mockInvoke.mockRejectedValueOnce(refusal);
    await expect(
      generateSpeech({ baseUrl: BASE_URL, model: "org/speech", input: "Hi" }),
    ).rejects.toBe(refusal);
  });
});

test("the captions track holds the spoken text in one cue", () => {
  const url = speechCaptionsUrl("Line one --> two\n\n\nthree");
  const vtt = decodeURIComponent(url.slice("data:text/vtt;charset=utf-8,".length));
  expect(vtt).toBe("WEBVTT\n\n00:00:00.000 --> 99:59:59.999\nLine one -&gt; two\nthree\n");
});

test("the captions cue escapes WebVTT markup so the text shows as typed", () => {
  const url = speechCaptionsUrl("a <b>bold</b> & <c.x>tag</c> &amp;");
  const vtt = decodeURIComponent(url.slice("data:text/vtt;charset=utf-8,".length));
  expect(vtt).toBe(
    "WEBVTT\n\n00:00:00.000 --> 99:59:59.999\na &lt;b&gt;bold&lt;/b&gt; &amp; &lt;c.x&gt;tag&lt;/c&gt; &amp;amp;\n",
  );
});

import { describe, expect, test } from "vitest";
import { announced, sample } from "./capabilities.fixture.js";
import {
  buildMediaRequest,
  buildSpokenReply,
  chatInputs,
  goesWithoutText,
  kindOfType,
  MediaInputError,
  mediaFileName,
  mediaOptions,
  mediaRoute,
  sentFiles,
} from "./media-options.js";

const keys = (capabilities: Parameters<typeof mediaOptions>[0]) =>
  mediaOptions(capabilities).map((option) => option.key);

const picture = sample("image", "a.png");
const other = sample("image", "b.png");
const sound = sample("audio", "a.wav");
const film = sample("video", "a.mp4");

describe("the route of the served model", () => {
  test.each([
    ["image", "images"],
    ["upscaler", "images"],
    ["video", "videos"],
    ["tts", "speech"],
    ["stt", "transcriptions"],
    ["llm", null],
    ["vlm", null],
    ["audio_llm", null],
  ])("%s answers on %s", (family, route) => {
    expect(mediaRoute(announced(family), undefined)).toBe(route);
  });

  test("the catalog's category stands in while the engine has said nothing", () => {
    expect(mediaRoute(null, "TTS")).toBe("speech");
    expect(mediaRoute(null, "LLM")).toBeNull();
    // what the engine says wins
    expect(mediaRoute(announced("video"), "IMAGE")).toBe("videos");
  });
});

describe("the files a chat message may carry", () => {
  test("those the engine announces, and none on a media route", () => {
    expect(chatInputs(null)).toEqual([]);
    expect(chatInputs(announced("llm"))).toEqual([]);
    expect(chatInputs(announced("vlm", { inputs: { image: true, video: true } }))).toEqual([
      "image",
      "video",
    ]);
    expect(chatInputs(announced("audio_llm", { inputs: { audio: true } }))).toEqual(["audio"]);
    expect(chatInputs(announced("image", { inputs: { image: true } }))).toEqual([]);
  });
});

const spec = (
  apiField: string,
  kind: string,
  more: Partial<{
    supported: boolean;
    reason: string | null;
    default: unknown;
    choices: unknown[] | null;
    modes: string[];
  }> = {},
) => ({
  cli_flag: `--${apiField.replaceAll("_", "-")}`,
  api_field: apiField,
  kind,
  supported: more.supported ?? true,
  conditional: false,
  condition: null,
  reason: more.reason ?? null,
  modes: more.modes ?? [],
  default: more.default ?? null,
  choices: more.choices ?? null,
});

describe("the options offered follow the announcement", () => {
  test("a video model offers the start image only when it reads one", () => {
    expect(keys(announced("video", { modes: ["t2v"] }))).not.toContain("input_image");
    expect(keys(announced("video", { modes: ["t2v"] }))).not.toContain("input_video");
    expect(keys(announced("video", { modes: ["i2v"] }))).toContain("input_image");
    expect(keys(announced("video", { inputs: { image: true } }))).toContain("input_image");
    expect(
      keys({
        ...announced("video", { modes: ["v2v"] }),
        request_options: {
          input_video: spec("input_video", "path"),
          input_video_at: spec("input_video_at", "str", { choices: ["start", "end"] }),
          input_video_frames: spec("input_video_frames", "int"),
        },
      }),
    ).toEqual(expect.arrayContaining(["input_video", "input_video_at", "input_video_frames"]));
  });

  test("an image model offers its input image and mask only when it reads them", () => {
    const plain = keys({
      ...announced("image"),
      request_options: {
        size: spec("size", "str"),
        steps: spec("steps", "int"),
        seed: spec("seed", "int"),
        n: spec("n", "int"),
        input_image: spec("input_image", "path", {
          supported: false,
          reason: "No supported mode reads --input-image.",
        }),
      },
    });
    expect(plain).toEqual(expect.arrayContaining(["size", "steps", "seed", "n"]));
    const plainSupported = mediaOptions({
      ...announced("image"),
      request_options: {
        size: spec("size", "str"),
        steps: spec("steps", "int"),
        input_image: spec("input_image", "path", {
          supported: false,
          reason: "No supported mode reads --input-image.",
        }),
      },
    })
      .filter((o) => o.supported !== false)
      .map((o) => o.key);
    expect(plainSupported).not.toContain("input_image");

    const editing = keys({
      ...announced("image", {
        modes: ["inpainting"],
        inputs: { image: true },
        controls: { strength: { supported: true } },
      }),
      request_options: {
        input_image: spec("input_image", "path"),
        reference_image: spec("reference_image", "path"),
        mask_image: spec("mask_image", "path"),
        strength: spec("strength", "float"),
      },
    });
    expect(editing).toEqual(
      expect.arrayContaining(["input_image", "reference_image", "mask_image", "strength"]),
    );
  });

  test("an upscaler offers its image, and its video only when it reads one", () => {
    expect(
      keys({
        ...announced("upscaler", { inputs: { image: true } }),
        request_options: {
          input_image: spec("input_image", "path"),
          outscale: spec("outscale", "float"),
          tile: spec("tile", "int"),
        },
      }),
    ).toEqual(expect.arrayContaining(["input_image", "outscale", "tile"]));
    expect(keys(announced("upscaler", { inputs: { image: true } }))).not.toContain("input_video");
    expect(keys(announced("upscaler", { inputs: { video: true } }))).toContain("input_video");
  });

  test("a speech model offers its own voices and only the options it reads", () => {
    const options = mediaOptions(
      announced("tts", {
        controls: {
          voices: {
            supported: true,
            default: "anna",
            items: [{ id: "anna", language: "en" }, { id: "leo" }],
            cloning: false,
          },
          speech: { options: ["speed"], languages: ["en", "fr"] },
        },
      }),
    );
    const by = Object.fromEntries(options.map((option) => [option.key, option]));
    expect(by.voice).toMatchObject({ choices: ["anna", "leo"], placeholder: "anna" });
    expect(by.language.choices).toEqual(["en", "fr"]);
    expect(by.speed).toBeDefined();
    expect(by.reference_audio).toBeUndefined();
    expect(by.exaggeration).toBeUndefined();
    expect(by.input_audio).toBeUndefined();
    const cloning = announced("tts", { inputs: { referenceAudio: true } });
    expect(keys(cloning)).toEqual(expect.arrayContaining(["reference_audio", "reference_text"]));
    expect(keys(cloning)).not.toContain("voice");
  });

  test("a transcription offers the languages and tasks announced", () => {
    const options = mediaOptions(
      announced("stt", {
        controls: { stt: { languages: ["fr"], tasks: ["transcribe", "translate"] } },
      }),
    );
    expect(options[0]).toMatchObject({ key: "file", kind: "audio", main: true });
    expect(options.find((option) => option.key === "task")?.choices).toEqual([
      "transcribe",
      "translate",
    ]);
    expect(keys(announced("stt"))).not.toContain("task");
  });

  test("an empty field shows the model's own value", () => {
    const options = mediaOptions(
      announced("video", {
        controls: {
          resolution: { supported: true, defaultWidth: 832, defaultHeight: 480 },
          video: { supported: true, defaultNumFrames: 81, defaultFps: 16 },
        },
        defaults: { steps: 50, scheduler: "unipc", lora_path: ["not", "shown"] },
      }),
    );
    const shown = Object.fromEntries(options.map((option) => [option.key, option.placeholder]));
    expect(shown).toMatchObject({
      size: "832x480",
      num_frames: "81",
      fps: "16",
      steps: "50",
      scheduler: "unipc",
    });
    expect(shown.lora_path).toBeUndefined();
  });

  test("nothing is offered before the announcement, nor for a chat model", () => {
    expect(mediaOptions(null)).toEqual([]);
    expect(mediaOptions(announced("vlm", { inputs: { image: true } }))).toEqual([]);
  });

  test("no option is offered twice", () => {
    const everything = {
      modes: ["i2v", "v2v", "inpainting"],
      inputs: { image: true, video: true, audio: true, referenceAudio: true },
      controls: {
        strength: { supported: true },
        voices: { supported: true, items: [], cloning: true },
        speech: {
          options: [
            "speed",
            "phonemes",
            "phonemes_only",
            "split_pattern",
            "tagger",
            "exaggeration",
            "tts_model",
            "text_reading",
          ],
          wordTimestamps: ["en"],
        },
      },
    };
    for (const family of ["image", "video", "upscaler", "tts", "stt"]) {
      const all = keys(announced(family, everything));
      expect(new Set(all).size, family).toBe(all.length);
    }
  });
});

describe("the request that leaves", () => {
  test("carries what the user set, under the engine's names and types, and nothing else", () => {
    const capabilities = {
      ...announced("video", { modes: ["i2v", "v2v"] }),
      request_options: {
        input_image: spec("input_image", "path"),
        reference_images: spec("reference_images", "path"),
        num_frames: spec("num_frames", "int"),
        guidance_scale: spec("guidance_scale", "float"),
        motion_score: spec("motion_score", "str"),
        input_video_at: spec("input_video_at", "str", { choices: ["start", "end"] }),
        fps: spec("fps", "int"),
      },
    };
    expect(
      buildMediaRequest(capabilities, "videos", "A fox", {
        input_image: [picture],
        reference_images: [other],
        num_frames: " 81 ",
        guidance_scale: "5.5",
        motion_score: "auto",
        input_video_at: "end",
        fps: "",
        not_an_option: "x",
      }),
    ).toEqual({
      fields: {
        prompt: "A fox",
        input_image: picture.dataUrl,
        // always a list for the engine
        reference_images: [other.dataUrl],
        num_frames: 81,
        guidance_scale: 5.5,
        motion_score: "auto",
        input_video_at: "end",
      },
    });
  });

  test("speech sends its text as input, one voice or one per speaker", () => {
    const capabilities = announced("tts", {
      inputs: { referenceAudio: true },
      controls: {
        voices: { supported: true, items: [{ id: "a" }], cloning: true },
        speech: { options: ["phonemes_only"] },
      },
    });
    const fields = (draft: Parameters<typeof buildMediaRequest>[3]) =>
      buildMediaRequest(capabilities, "speech", "Hello", draft).fields;
    expect(fields({ voice: "a", phonemes_only: "false" })).toEqual({
      input: "Hello",
      voice: "a",
      phonemes_only: false,
    });
    expect(fields({ voice: "a\n\n b \n" }).voice).toEqual(["a", "b"]);
    // one recording: its text is one text, on as many lines as written
    expect(fields({ reference_audio: [sound], reference_text: "One.\nTwo." })).toMatchObject({
      reference_audio: sound.dataUrl,
      reference_text: "One.\nTwo.",
    });
    const second = sample("audio", "b.wav");
    expect(
      fields({ reference_audio: [sound, second], reference_text: "One.\nTwo." }),
    ).toMatchObject({
      reference_audio: [sound.dataUrl, second.dataUrl],
      reference_text: ["One.", "Two."],
    });
  });

  test("a transcription sends its sound beside its options, with or without a text", () => {
    const capabilities = {
      ...announced("stt", { inputs: { required: ["audio"] } }),
      request_options: {
        file: spec("file", "path"),
        response_format: spec("response_format", "str", { choices: ["json", "text", "srt"] }),
      },
    };
    expect(
      buildMediaRequest(capabilities, "transcriptions", "", {
        file: [sound],
        response_format: "srt",
      }),
    ).toEqual({
      fields: { response_format: "srt" },
      file: { name: "a.wav", dataUrl: sound.dataUrl },
    });
    expect(
      buildMediaRequest(capabilities, "transcriptions", "Names: Zoé", { file: [sound] }).fields,
    ).toEqual({ prompt: "Names: Zoé" });
  });

  test.each([
    [
      "a video model that needs its start image",
      announced("video", { inputs: { image: true, required: ["text", "image"] } }),
      "videos",
      {},
      "missing",
      "input_image",
    ],
    ["a transcription with no sound", announced("stt"), "transcriptions", {}, "missing", "file"],
    [
      "an upscaler with nothing to enlarge",
      announced("upscaler", { inputs: { image: true } }),
      "images",
      {},
      "missing",
      "input_image",
    ],
    [
      "a number that is not one",
      {
        ...announced("image"),
        request_options: { guidance_scale: spec("guidance_scale", "float") },
      },
      "images",
      { guidance_scale: "high" },
      "invalid",
      "guidance_scale",
    ],
    [
      "a whole number that is not whole",
      {
        ...announced("image"),
        request_options: { steps: spec("steps", "int") },
      },
      "images",
      { steps: "2.5" },
      "invalid",
      "steps",
    ],
  ] as const)(
    "is refused before it leaves: %s",
    (_name, capabilities, route, draft, reason, key) => {
      let refused: unknown;
      try {
        buildMediaRequest(capabilities, route, "text", draft);
      } catch (err) {
        refused = err;
      }
      expect(refused).toBeInstanceOf(MediaInputError);
      expect(refused).toMatchObject({ reason, key });
    },
  );

  test("a model that needs a text is not sent a sound alone", () => {
    const capabilities = announced("tts", { inputs: { audio: true, required: ["text"] } });
    const draft = { input_audio: [sound] };
    expect(() => buildMediaRequest(capabilities, "speech", "", draft)).toThrowError(
      expect.objectContaining({ reason: "missing", key: "text" }),
    );
    expect(buildMediaRequest(capabilities, "speech", "Hello", draft).fields).toMatchObject({
      input: "Hello",
    });
  });

  test("an upscaler takes a video in place of the image", () => {
    const capabilities = announced("upscaler", { inputs: { image: true, video: true } });
    expect(buildMediaRequest(capabilities, "images", "", { input_video: [film] }).fields).toEqual({
      input_video: film.dataUrl,
    });
  });
});

describe("a reply said aloud", () => {
  const speaks = announced("multimodal", {
    modes: ["text", "image", "audio"],
    controls: {
      voices: { supported: true, items: [{ id: "Ethan" }], default: "Ethan", cloning: true },
    },
  });

  test("is offered by a family that answers in text and in sound, and by no other", () => {
    expect(keys(speaks)).toEqual([
      "reply_as_image",
      "reply_aloud",
      "voice",
      "reference_audio",
      "language",
      "task",
    ]);
    expect(mediaOptions(speaks)[2]).toMatchObject({ choices: ["Ethan"], placeholder: "Ethan" });
    expect(keys(announced("multimodal", { modes: ["text", "audio"] }))).toEqual([
      "reply_aloud",
      "language",
      "task",
    ]);
    expect(keys(announced("multimodal", { modes: ["image", "audio"] }))).not.toContain(
      "reply_aloud",
    );
    expect(keys(announced("llm", { modes: ["text"] }))).toEqual([]);
  });

  test("is asked for under the engine's names, and only when the user wants it", () => {
    expect(buildSpokenReply(null, { reply_aloud: "true" })).toEqual({});
    expect(buildSpokenReply(speaks, { voice: "Ethan" })).toEqual({});
    expect(buildSpokenReply(speaks, { reply_aloud: "false", voice: "Ethan" })).toEqual({});
    expect(buildSpokenReply(speaks, { reply_aloud: "true" })).toEqual({
      modalities: ["text", "audio"],
    });
    expect(
      buildSpokenReply(speaks, {
        reply_aloud: "true",
        voice: " Ethan ",
        reference_audio: [sound],
        language: "fr",
        task: "podcast",
      }),
    ).toEqual({
      modalities: ["text", "audio"],
      audio: { voice: "Ethan" },
      reference_audio: sound.dataUrl,
      language: "fr",
      task: "podcast",
    });
  });
});

describe("a reply drawn as an image", () => {
  const both = announced("multimodal", {
    modes: ["text", "image", "audio"],
    // the engine names every input of which the chat needs any one
    inputs: { image: true, video: true, required: ["text", "image", "video"] },
  });
  const drawn = { reply_as_image: "true" };

  test("is the user's choice for a model that also talks, and the only reply of one that does not", () => {
    expect(mediaRoute(both, undefined)).toBeNull();
    expect(mediaRoute(both, undefined, { reply_as_image: "false" })).toBeNull();
    expect(mediaRoute(both, undefined, drawn)).toBe("images");
    expect(mediaRoute(announced("multimodal", { modes: ["image"] }), undefined)).toBe("images");
    expect(mediaRoute(announced("vlm", { modes: ["text"] }), undefined, drawn)).toBeNull();
    expect(mediaRoute(announced("tts", { modes: ["image"] }), undefined, drawn)).toBe("speech");
    expect(mediaOptions(announced("vlm", { modes: ["text"] }))).toEqual([]);
    expect(
      mediaOptions({
        ...announced("image", { modes: ["text", "image"] }),
        request_options: { size: spec("size", "str") },
      })[0].key,
    ).toBe("size");
  });

  test("shows the image options in place of the chat's", () => {
    const bothDeclared = {
      ...both,
      request_options: {
        input_image: spec("input_image", "path"),
        reference_image: spec("reference_image", "path"),
        size: spec("size", "str"),
      },
    };
    const keys = mediaOptions(bothDeclared, drawn).map((option) => option.key);
    expect(keys.slice(0, 4)).toEqual(["reply_as_image", "input_image", "reference_image", "size"]);
    expect(keys).not.toContain("reply_aloud");
    expect(keys).not.toContain("input_video");
    expect(chatInputs(both)).toEqual(["image", "video"]);
    expect(chatInputs(both, drawn)).toEqual([]);
    expect(goesWithoutText(both, [picture], drawn)).toBe(false);
  });

  test("needs words alone, carries the picture it starts from, and never its own choice", () => {
    expect(buildMediaRequest(both, "images", "a cat", drawn)).toEqual({
      fields: { prompt: "a cat" },
    });
    const started = { ...drawn, input_image: [picture], reply_aloud: "true" };
    expect(buildMediaRequest(both, "images", "a cat", started)).toEqual({
      fields: { prompt: "a cat", input_image: picture.dataUrl },
    });
    expect(sentFiles(both, started)).toEqual([picture]);
    expect(() => buildMediaRequest(both, "images", "", drawn)).toThrow("missing: text");
    expect(buildSpokenReply(both, started)).toEqual({});
    expect(buildSpokenReply(both, { reply_as_image: "false", reply_aloud: "true" })).toEqual({
      modalities: ["text", "audio"],
    });
  });
});

describe("a send with no text", () => {
  const upscaler = announced("upscaler", { inputs: { image: true } });
  const vlm = announced("vlm", { inputs: { image: true } });
  const toSpeech = announced("tts", { inputs: { audio: true } });

  test("leaves only when the model works from a file that is given", () => {
    expect(goesWithoutText(null, [picture], {})).toBe(false);
    expect(goesWithoutText(vlm, [], {})).toBe(false);
    expect(goesWithoutText(vlm, [picture], {})).toBe(true);
    expect(goesWithoutText(announced("stt"), [], {})).toBe(false);
    expect(goesWithoutText(announced("stt"), [], { file: [sound] })).toBe(true);
    expect(goesWithoutText(upscaler, [], {})).toBe(false);
    expect(goesWithoutText(upscaler, [], { input_image: [picture] })).toBe(true);
    expect(goesWithoutText(announced("image"), [], { input_image: [picture] })).toBe(false);
    expect(goesWithoutText(announced("video"), [], { input_image: [picture] })).toBe(false);
    expect(goesWithoutText(toSpeech, [], { input_audio: [sound] })).toBe(true);
    expect(goesWithoutText(announced("tts"), [], { input_audio: [sound] })).toBe(false);
  });
});

test("the files shown as sent are those the request carries", () => {
  const capabilities = announced("video", { modes: ["i2v"] });
  expect(
    sentFiles(capabilities, { input_image: [picture], input_video: [film], fps: "8" }),
  ).toEqual([picture]);
});

test("a file's kind and the name it is saved under", () => {
  expect(kindOfType("audio/wav")).toBe("audio");
  expect(kindOfType("application/pdf")).toBeNull();
  expect(kindOfType(undefined)).toBeNull();
  expect(mediaFileName("m1", "/out/video_1.mp4", "video/mp4")).toBe("video_1.mp4");
  expect(mediaFileName("m1", "C:\\out\\s.wav")).toBe("s.wav");
  expect(mediaFileName("m1", undefined, "image/png")).toBe("neurobrix-m1.png");
});

describe("declarative request_options from /v1/capabilities (#4222)", () => {
  test("drives options directly from request_options, marks unsupported with reason, and omits unsupported from buildMediaRequest", () => {
    const caps = {
      ...announced("image", { modes: ["t2i"] }),
      request_options: {
        steps: {
          cli_flag: "--steps",
          api_field: "steps",
          kind: "int",
          supported: true,
          conditional: false,
          condition: null,
          reason: null,
          modes: ["t2i"],
          default: 28,
          choices: null,
        },
        strength: {
          cli_flag: "--strength",
          api_field: "strength",
          kind: "float",
          supported: false,
          conditional: false,
          condition: null,
          reason: "No supported mode of this container reads --strength.",
          modes: [],
          default: null,
          choices: null,
        },
      },
    };

    const opts = mediaOptions(caps);
    const byKey = Object.fromEntries(opts.map((o) => [o.key, o]));
    expect(byKey.steps).toMatchObject({
      key: "steps",
      kind: "integer",
      main: true,
      supported: true,
      placeholder: "28",
      reason: null,
    });
    expect(byKey.strength).toMatchObject({
      key: "strength",
      kind: "number",
      main: false,
      supported: false,
      reason: "No supported mode of this container reads --strength.",
    });

    // Unsupported options are never sent even if present in draft
    expect(
      buildMediaRequest(caps, "images", "a mountain", { steps: "30", strength: "0.7" }).fields,
    ).toEqual({
      prompt: "a mountain",
      steps: 30,
    });
  });
});

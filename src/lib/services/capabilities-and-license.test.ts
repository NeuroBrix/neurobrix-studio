import { describe, expect, it } from "vitest";
import { ar } from "#lib/i18n/locales/ar.js";
import { en } from "#lib/i18n/locales/en.js";
import { es } from "#lib/i18n/locales/es.js";
import { fr } from "#lib/i18n/locales/fr.js";
import { announced } from "./capabilities.fixture.js";
import {
  buildMediaRequest,
  formatLanguageOption,
  goesWithoutText,
  mediaOptions,
} from "./media-options.js";
import {
  checkCodeTabSupport,
  cleanNibuxStderrLine,
  DEFAULT_SETTINGS,
  filterHardwareProfiles,
  findRequestOptionStatus,
  findServeFlagStatus,
  formatNibuxLine,
  formatUserError,
  type ModelCapabilities,
  parseExtraServeTuning,
  parseNibuxStreamEvent,
  resolveWeightQuantCapabilities,
  updateExtraServeTuning,
} from "./studio.js";

describe("declarative capabilities request_options and serve_options", () => {
  it("resolves supported and unsupported serve_options flags with explicit reasons", () => {
    const caps: ModelCapabilities = {
      ...announced("image"),
      serve_options: {
        decode_session: {
          supported: false,
          reason: "Flow 'diffusion' has no autoregressive KV or recurrent decode session.",
          flags: [
            "--max-context",
            "--kv-quant",
            "--hicache-l2-mb",
            "--hicache-l3-dir",
            "--no-compact",
          ],
        },
        rope_scaling: {
          supported: false,
          reason: "Container declares no YaRN long-context RoPE scaling in runtime/defaults.json.",
          flags: ["--rope-factor"],
        },
        weight_quant: {
          supported: true,
          reason: null,
          flags: ["--quantize-weights", "--drop-original-weights"],
        },
      },
    };

    expect(findServeFlagStatus(caps, "--kv-quant")).toEqual({
      supported: false,
      reason: "Flow 'diffusion' has no autoregressive KV or recurrent decode session.",
    });
    expect(findServeFlagStatus(caps, "--rope-factor")).toEqual({
      supported: false,
      reason: "Container declares no YaRN long-context RoPE scaling in runtime/defaults.json.",
    });
    expect(findServeFlagStatus(caps, "--quantize-weights")).toEqual({
      supported: true,
      reason: null,
    });
    // Graceful fallback when serve_options is absent (older engine 0.8.2)
    expect(findServeFlagStatus(announced("llm"), "--kv-quant")).toEqual({
      supported: true,
      reason: null,
    });
  });

  it("resolves supported and unsupported request_options with explicit reasons", () => {
    const caps: ModelCapabilities = {
      ...announced("llm"),
      request_options: {
        guidance_scale: {
          cli_flag: "--guidance-scale",
          api_field: "guidance_scale",
          kind: "float",
          supported: false,
          conditional: false,
          condition: null,
          reason: "Family 'llm' does not declare --guidance-scale.",
          modes: [],
          default: null,
          choices: null,
        },
        top_p: {
          cli_flag: "--top-p",
          api_field: "top_p",
          kind: "float",
          supported: true,
          conditional: false,
          condition: null,
          reason: null,
          modes: ["text"],
          default: 0.8,
          choices: null,
        },
      },
    };

    expect(findRequestOptionStatus(caps, "guidance_scale")).toEqual({
      supported: false,
      reason: "Family 'llm' does not declare --guidance-scale.",
      defaultValue: null,
    });
    expect(findRequestOptionStatus(caps, "top_p")).toEqual({
      supported: true,
      reason: null,
      defaultValue: 0.8,
    });
  });

  it("parses and updates dedicated extra serve tuning flags while preserving other tokens", () => {
    const initial = "--verbose --rope-factor=4 --hicache-l2-mb 2048 --no-compact";
    expect(parseExtraServeTuning(initial)).toEqual({
      ropeFactor: 4,
      hicacheL2Mb: 2048,
      hicacheL3Dir: "",
      maxConcurrent: null,
      noCompact: true,
    });

    const updated = updateExtraServeTuning(initial, {
      hicacheL3Dir: "/tmp/kv",
      maxConcurrent: 2,
      noCompact: false,
    });
    expect(updated).toContain("--verbose");
    expect(updated).toContain("--rope-factor=4");
    expect(updated).toContain("--hicache-l2-mb=2048");
    expect(updated).toContain("--hicache-l3-dir=/tmp/kv");
    expect(updated).toContain("--max-concurrent=2");
    expect(updated).not.toContain("--no-compact");
  });

  it("formats nibux JSON stream events and raw JSON errors into readable lines", () => {
    expect(
      formatNibuxLine(JSON.stringify({ event: "call", tool: "read_file", args: { path: "a.ts" } })),
    ).toBe("> read_file(path=a.ts)");
    expect(
      formatNibuxLine(JSON.stringify({ outcome: "needs_consent", why: "Layer streaming on CPU" })),
    ).toBe("[consent required] Layer streaming on CPU");
    expect(formatNibuxLine("plain terminal output")).toBe("plain terminal output");

    expect(formatUserError('HTTP 400: {"error":{"message":"Image input not supported"}}')).toBe(
      "HTTP 400: Image input not supported",
    );
    expect(formatUserError('{"detail":"Invalid parameter"}')).toBe("Invalid parameter");
  });

  it("filters internal auto-generated hardware profiles and formats 1-letter speech language codes", () => {
    expect(
      filterHardwareProfiles(["default-ff6008b7", "_internal_test", "nvidia-v100-16g", "apple-m3"]),
    ).toEqual(["nvidia-v100-16g", "apple-m3"]);
    expect(formatLanguageOption("a")).toBe("American English (a)");
    expect(formatLanguageOption("f")).toBe("French (f)");
    expect(formatLanguageOption("j")).toBe("Japanese (j)");
  });

  it("preserves default settings constants for container default detection", () => {
    expect(DEFAULT_SETTINGS.topP).toBe(0.95);
    expect(DEFAULT_SETTINGS.temperature).toBe(0.7);
  });

  it("parses nibux stream-json events into readable chat/tool/plan events with zero raw JSON", () => {
    expect(
      parseNibuxStreamEvent(
        JSON.stringify({ event: "call", tool: "read", arguments: '{"path":"villes.txt"}' }),
      ),
    ).toEqual({
      kind: "call",
      tool: "read",
      title: "Read villes.txt",
      details: "path: villes.txt",
    });

    expect(
      parseNibuxStreamEvent(
        JSON.stringify({ event: "call", tool: "create", args: { path: "total.txt" } }),
      ),
    ).toMatchObject({ kind: "call", tool: "create", title: "Create total.txt" });

    expect(
      parseNibuxStreamEvent(
        JSON.stringify({
          event: "call",
          tool: "plan",
          arguments: JSON.stringify({
            items: [
              { text: "Read villes.txt", status: "done" },
              { text: "Write total.txt", status: "doing" },
              { text: "Verify output", status: "pending" },
            ],
          }),
        }),
      ),
    ).toEqual({
      kind: "plan",
      title: "Plan (1/3)",
      fromCall: true,
      steps: [
        { text: "Read villes.txt", status: "done" },
        { text: "Write total.txt", status: "in_progress" },
        { text: "Verify output", status: "pending" },
      ],
    });

    expect(
      parseNibuxStreamEvent(
        JSON.stringify({
          event: "decision",
          tool: "create",
          verdict: "ask",
          rule: null,
          note: "no human is here to answer (mode default)",
        }),
      ),
    ).toEqual({
      kind: "decision",
      tool: "create",
      verdict: "ask",
      reason: "no human is here to answer (mode default)",
    });

    expect(
      parseNibuxStreamEvent(JSON.stringify({ event: "warning", text: "Plaintext HTTP warning" })),
    ).toEqual({ kind: "warning", message: "Plaintext HTTP warning" });

    expect(
      parseNibuxStreamEvent(
        JSON.stringify({ event: "mcp", server: "git", refused: "not allowed in read-only" }),
      ),
    ).toEqual({ kind: "mcp", server: "git", message: "not allowed in read-only", ok: false });

    expect(
      parseNibuxStreamEvent(JSON.stringify({ event: "compacted", summary_tokens: 512 })),
    ).toEqual({ kind: "compacted", summaryTokens: 512 });

    expect(
      parseNibuxStreamEvent(
        JSON.stringify({
          event: "end",
          outcome: "done",
          answer: "Created total.txt with 5 cities.",
          session: "/tmp/nibux/session-1.jsonl",
        }),
      ),
    ).toEqual({
      kind: "end",
      outcome: "done",
      answer: "Created total.txt with 5 cities.",
      why: undefined,
      session: "/tmp/nibux/session-1.jsonl",
    });

    // Partial or internal JSON lines are ignored, never shown as raw JSON
    expect(parseNibuxStreamEvent('{"event":"call","tool":"read"')).toEqual({ kind: "ignore" });
    expect(parseNibuxStreamEvent('{"event":"usage","prompt_tokens":10}')).toEqual({
      kind: "ignore",
    });
    expect(cleanNibuxStderrLine('\u001b[31m{"error":"Timeout reached"}\u001b[0m')).toBe(
      "Timeout reached",
    );
  });

  it("handles real neurobrix 0.8.3 request_options (file_audio, file_video, height/width->size, api_field null, chat route, weight_quant branches)", () => {
    const mkSpec = (
      api_field: string | null,
      kind: string,
      supported: boolean,
      extra: Partial<NonNullable<ModelCapabilities["request_options"]>[string]> = {},
    ) => ({
      cli_flag: `--${api_field ?? "flag"}`,
      api_field,
      kind,
      supported,
      conditional: false,
      condition: null,
      reason: supported ? null : "Not declared by model.",
      modes: [],
      default: null,
      choices: null,
      ...extra,
    });

    // 1. STT with real file_audio ("audio" -> "file")
    const sttCaps: ModelCapabilities = {
      ...announced("stt", { inputs: { audio: true, required: ["audio"] } }),
      request_options: {
        audio: mkSpec("audio", "file_audio", true),
        language: mkSpec("language", "string", true),
        turns: mkSpec(null, "integer", false),
        extra_meta: mkSpec("extra_meta", "object", true),
      },
    };
    const sttOpts = mediaOptions(sttCaps);
    expect(sttOpts.find((o) => o.key === "file")).toMatchObject({ kind: "audio", supported: true });
    expect(sttOpts.some((o) => o.key === "turns" || o.key === "extra_meta")).toBe(false);
    const sttDraft = {
      file: [{ kind: "audio" as const, name: "clip.wav", dataUrl: "data:audio/wav;base64,AA==" }],
    };
    expect(goesWithoutText(sttCaps, [], sttDraft)).toBe(true);
    expect(buildMediaRequest(sttCaps, "transcriptions", "", sttDraft)).toMatchObject({
      file: { name: "clip.wav", dataUrl: "data:audio/wav;base64,AA==" },
    });

    // 2. Image with real height/width -> api_field "size" + kind "integer" must accept "1024x1024"
    const imgCaps: ModelCapabilities = {
      ...announced("image", {
        controls: { resolution: { supported: true, defaultWidth: 1024, defaultHeight: 1024 } },
      }),
      request_options: {
        height: mkSpec("size", "integer", true, { default: 1024 }),
        width: mkSpec("size", "integer", true, { default: 1024 }),
        steps: mkSpec("steps", "integer", true, { default: 20 }),
        turns: mkSpec(null, "integer", false),
      },
    };
    const imgOpts = mediaOptions(imgCaps);
    expect(imgOpts.find((o) => o.key === "size")).toMatchObject({
      kind: "text",
      placeholder: "1024x1024",
    });
    expect(
      buildMediaRequest(imgCaps, "images", "a cat", { size: "1024x1024", steps: "25" }).fields,
    ).toMatchObject({ prompt: "a cat", size: "1024x1024", steps: 25 });

    // 3. Video with file_video
    const vidCaps: ModelCapabilities = {
      ...announced("video", { inputs: { video: true } }),
      request_options: {
        video: mkSpec("video", "file_video", true),
        num_frames: mkSpec("num_frames", "integer", true, { default: 49 }),
      },
    };
    expect(mediaOptions(vidCaps).find((o) => o.key === "video")).toMatchObject({ kind: "video" });

    // 4. LLM Chat (route === null) must NOT flood MediaOptionsPanel with 89 dead fields
    const llmCaps: ModelCapabilities = {
      ...announced("llm"),
      request_options: {
        temperature: mkSpec("temperature", "number", true),
        top_p: mkSpec("top_p", "number", true),
        steps: mkSpec("steps", "integer", false),
        turns: mkSpec(null, "integer", true),
      },
    };
    expect(mediaOptions(llmCaps)).toEqual([]);

    // 5. serve_options.weight_quant with per-branch unavailable reasons
    const wqCaps: ModelCapabilities = {
      ...announced("llm"),
      serve_options: {
        weight_quant: {
          supported: true,
          reason: null,
          flags: ["--quantize-weights"],
          choices: ["none", "int8", "int4", "int4_hadamard"],
          unavailable: {},
          branches: {
            pytorch: {
              choices: ["none", "int8"],
              unavailable: {
                int4: "Requires cc >= 7.5 on PyTorch branch.",
                int4_hadamard: "Requires cc >= 7.5 on PyTorch branch.",
              },
            },
            triton: {
              choices: ["none", "int8", "int4", "int4_hadamard"],
              unavailable: {},
            },
          },
        },
      },
    };
    expect(resolveWeightQuantCapabilities(wqCaps, "compiled")).toEqual({
      supported: true,
      reason: null,
      allowedModes: ["none", "int8"],
      unavailable: {
        int4: "Requires cc >= 7.5 on PyTorch branch.",
        int4_hadamard: "Requires cc >= 7.5 on PyTorch branch.",
      },
    });
    expect(resolveWeightQuantCapabilities(wqCaps, "triton")).toEqual({
      supported: true,
      reason: null,
      allowedModes: ["none", "int8", "int4", "int4_hadamard"],
      unavailable: {},
    });
  });

  it("allows all tool-capable LLMs and frontier multimodal models in Code tab, greying out non-tool models", () => {
    const mkModel = (category: string, conversational: boolean) => ({
      slug: `org/${category.toLowerCase()}-model`,
      name: `${category} Model`,
      org: "org",
      category,
      family: category,
      description: "Test",
      license: "Apache-2.0",
      fileSizeBytes: 1_000_000,
      installed: true,
      conversational,
    });

    // General LLM, Code, Reasoning, VLM, Multimodal, Audio LLM are all accepted
    for (const cat of ["LLM", "CODE", "REASONING", "MEDICAL", "VLM", "MULTIMODAL", "AUDIO_LLM"]) {
      expect(checkCodeTabSupport(mkModel(cat, true), null).supported).toBe(true);
    }
    expect(checkCodeTabSupport(mkModel("VLM", true), announced("vlm")).supported).toBe(true);
    expect(checkCodeTabSupport(mkModel("LLM", true), announced("llm")).supported).toBe(true);

    // Pure media / non-chat models are refused
    for (const cat of ["IMAGE", "VIDEO", "TTS", "STT", "UPSCALER", "MUSIC"]) {
      expect(checkCodeTabSupport(mkModel(cat, false), null).supported).toBe(false);
    }
    expect(checkCodeTabSupport(mkModel("IMAGE", false), announced("image")).supported).toBe(false);
    expect(checkCodeTabSupport(mkModel("TTS", false), announced("tts")).supported).toBe(false);

    // Explicit tool_choice: [] from /v1/models or /v1/capabilities disables Code tab
    const noToolsCaps: ModelCapabilities = {
      ...announced("llm"),
      tool_choice: [],
    };
    expect(checkCodeTabSupport(mkModel("LLM", true), noToolsCaps).supported).toBe(false);
    // Pure completion model (conversational: false) is refused even when capabilities is present
    expect(checkCodeTabSupport(mkModel("LLM", false), announced("llm")).supported).toBe(false);
  });
});

describe("65-model catalog families and capability strings across all 4 locales", () => {
  const locales = [
    ["en", en],
    ["fr", fr],
    ["ar", ar],
    ["es", es],
  ] as const;

  it.each(locales)("says every word of the media options in %s", (_code, dict) => {
    const said = [...Object.values(dict.media).filter((word) => typeof word === "string")];
    for (const word of [...said, ...Object.values(dict.media.labels)]) {
      expect(word.trim()).not.toBe("");
    }
    expect(Object.keys(dict.media.labels)).toEqual(Object.keys(en.media.labels));
    expect(dict.media.missingInput).toContain("{option}");
    expect(dict.media.invalidValue).toContain("{option}");
    expect(dict.media.wrongFile).toContain("{name}");
  });

  it("has a label for every option shown first in declarative request_options", () => {
    const caps: ModelCapabilities = {
      ...announced("image", {
        modes: ["t2i", "inpainting"],
        inputs: { image: true },
        controls: { strength: { supported: true } },
      }),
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
          default: 20,
          choices: null,
        },
        guidance_scale: {
          cli_flag: "--guidance-scale",
          api_field: "guidance_scale",
          kind: "float",
          supported: true,
          conditional: false,
          condition: null,
          reason: null,
          modes: ["t2i"],
          default: 7.5,
          choices: null,
        },
        seed: {
          cli_flag: "--seed",
          api_field: "seed",
          kind: "int",
          supported: true,
          conditional: false,
          condition: null,
          reason: null,
          modes: ["t2i"],
          default: null,
          choices: null,
        },
      },
    };
    const shown = mediaOptions(caps).filter((o) => o.main);
    for (const opt of shown) {
      expect(Object.keys(en.media.labels)).toContain(opt.key);
    }
  });

  for (const [code, dict] of locales) {
    it(`defines all required Studio 0.1.6 keys and has zero em-dash (U+2014) in ${code}`, () => {
      expect(dict.families.REASONING.length).toBeGreaterThan(0);
      expect(dict.families.MEDICAL.length).toBeGreaterThan(0);
      expect(dict.families.SCIENTIFIC.length).toBeGreaterThan(0);
      expect(dict.families.MUSIC.length).toBeGreaterThan(0);
      expect(dict.specialties["image-editing"].length).toBeGreaterThan(0);
      expect(dict.specialties["video-to-video"].length).toBeGreaterThan(0);
      expect(dict.workspace.thinkingToggle.length).toBeGreaterThan(0);
      expect(dict.workspace.thinkingOn.length).toBeGreaterThan(0);
      expect(dict.workspace.thinkingOff.length).toBeGreaterThan(0);
      expect(dict.workspace.codeUnsupportedModel.length).toBeGreaterThan(0);
      expect(dict.workspace.codeNewSession.length).toBeGreaterThan(0);
      expect(dict.workspace.codeEmptyHint.length).toBeGreaterThan(0);
      expect(dict.workspace.negativePromptLabel.length).toBeGreaterThan(0);
      expect(dict.workspace.negativePromptPlaceholder.length).toBeGreaterThan(0);
      expect(dict.workspace.torchPreflightInstallPyTorch.length).toBeGreaterThan(0);
      expect(dict.engineStatus.checkAgain.length).toBeGreaterThan(0);
      expect(dict.appInfo.heading.length).toBeGreaterThan(0);
      expect(dict.errorPage.notFoundTitle.length).toBeGreaterThan(0);
      expect(dict.settings.restartRequiredBanner.length).toBeGreaterThan(0);
      expect(dict.settings.ropeFactorLabel.length).toBeGreaterThan(0);
      expect(dict.settings.studioUpdateBanner).toContain("{version}");
      // 1-click download label must not mention accepting a licence
      expect(dict.hubModal.confirmDownload.toLowerCase()).not.toContain("licen");
      // Spanish chunkedPrefillLabel is properly translated
      if (code === "es") {
        expect(dict.settings.chunkedPrefillLabel).not.toContain("Chunked Prefill");
      }
      // Zero U+2014 anywhere in locale strings
      expect(JSON.stringify(dict)).not.toContain("\u2014");
    });
  }
});

import { describe, expect, it } from "vitest";
import { ar } from "#lib/i18n/locales/ar.js";
import { en } from "#lib/i18n/locales/en.js";
import { es } from "#lib/i18n/locales/es.js";
import { fr } from "#lib/i18n/locales/fr.js";
import { announced } from "./capabilities.fixture.js";
import { formatLanguageOption, mediaOptions } from "./media-options.js";
import {
  DEFAULT_SETTINGS,
  filterHardwareProfiles,
  findRequestOptionStatus,
  findServeFlagStatus,
  formatNibuxLine,
  formatUserError,
  type ModelCapabilities,
  parseExtraServeTuning,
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

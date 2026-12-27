import { afterEach, describe, expect, it, vi } from "vitest";
import { ar } from "#lib/i18n/locales/ar.js";
import { en } from "#lib/i18n/locales/en.js";
import { es } from "#lib/i18n/locales/es.js";
import { fr } from "#lib/i18n/locales/fr.js";
import { announced } from "./capabilities.fixture.js";
import { mediaOptions } from "./media-options.js";
import {
  hasAcceptedFormGatedLicense,
  isFormGatedLicense,
  recordFormGatedLicenseAcceptance,
} from "./studio.js";

describe("2-tier license gate helpers", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("identifies form-gated upstream licenses and leaves permissive licenses open", () => {
    expect(isFormGatedLicense("llama3.1")).toBe(true);
    expect(isFormGatedLicense("Gemma Terms of Use")).toBe(true);
    expect(isFormGatedLicense("flux-1-dev-non-commercial-license")).toBe(true);
    expect(isFormGatedLicense("Health AI Developer Foundations (HAI-DEF)")).toBe(true);
    expect(isFormGatedLicense("Stability AI Community License")).toBe(true);

    expect(isFormGatedLicense("Apache-2.0")).toBe(false);
    expect(isFormGatedLicense("MIT")).toBe(false);
    expect(isFormGatedLicense(null)).toBe(false);
    expect(isFormGatedLicense(undefined)).toBe(false);
  });

  it("persists form-gated license acceptance per model slug and license in localStorage", () => {
    const store = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, val: string) => {
        store.set(k, val);
      },
      removeItem: (k: string) => {
        store.delete(k);
      },
    });
    const slug = "gemma-4-31b-it";
    const license = "Gemma Terms of Use";
    expect(hasAcceptedFormGatedLicense(slug, license)).toBe(false);
    recordFormGatedLicenseAcceptance(slug, license);
    expect(hasAcceptedFormGatedLicense(slug, license)).toBe(true);
    expect(hasAcceptedFormGatedLicense(slug, "Different License")).toBe(false);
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

  it("has a label for every option shown first", () => {
    const everything = {
      modes: ["i2v", "v2v", "inpainting", "text", "image", "audio"],
      inputs: { image: true, video: true, audio: true, referenceAudio: true },
      controls: {
        strength: { supported: true },
        voices: { supported: true, items: [], cloning: true },
        speech: { options: ["speed"] },
        stt: { tasks: ["translate"] },
      },
    };
    const shown = ["image", "video", "upscaler", "tts", "stt", "multimodal"].flatMap((family) =>
      mediaOptions(announced(family, everything)).filter((option) => option.main),
    );
    // the text is written in the prompt: its label only names it when it is missing
    expect(new Set(["text", ...shown.map((option) => option.key)])).toEqual(
      new Set(Object.keys(en.media.labels)),
    );
  });

  for (const [code, dict] of locales) {
    it(`defines REASONING, MEDICAL, SCIENTIFIC, MUSIC and new capability keys in ${code}`, () => {
      expect(dict.families.REASONING.length).toBeGreaterThan(0);
      expect(dict.families.MEDICAL.length).toBeGreaterThan(0);
      expect(dict.families.SCIENTIFIC.length).toBeGreaterThan(0);
      expect(dict.families.MUSIC.length).toBeGreaterThan(0);
      expect(dict.workspace.thinkingToggle.length).toBeGreaterThan(0);
      expect(dict.workspace.thinkingOn.length).toBeGreaterThan(0);
      expect(dict.workspace.thinkingOff.length).toBeGreaterThan(0);
      expect(dict.workspace.negativePromptLabel.length).toBeGreaterThan(0);
      expect(dict.workspace.negativePromptPlaceholder.length).toBeGreaterThan(0);
      expect(dict.hubModal.formGatedLicenseNotice.length).toBeGreaterThan(0);
      expect(dict.hubModal.formGatedLicenseCheckbox.length).toBeGreaterThan(0);
    });
  }
});

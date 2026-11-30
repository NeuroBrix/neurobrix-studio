import { describe, expect, it } from "vitest";
import { ar } from "./locales/ar.js";
import { en } from "./locales/en.js";
import { es } from "./locales/es.js";
import { fr } from "./locales/fr.js";
import { isRtlLocale, normalizeLocale } from "./types.js";

describe("i18n dictionaries", () => {
  it("provides matching top-level sections across en, fr, ar, and es", () => {
    const enKeys = Object.keys(en).sort();
    expect(Object.keys(fr).sort()).toEqual(enKeys);
    expect(Object.keys(ar).sort()).toEqual(enKeys);
    expect(Object.keys(es).sort()).toEqual(enKeys);
  });

  it("enables RTL exclusively for Arabic", () => {
    expect(isRtlLocale("ar")).toBe(true);
    expect(isRtlLocale("en")).toBe(false);
    expect(isRtlLocale("fr")).toBe(false);
    expect(isRtlLocale("es")).toBe(false);
  });

  it("normalizes unknown locales safely to English", () => {
    expect(normalizeLocale("fr-FR")).toBe("fr");
    expect(normalizeLocale("ar-DZ")).toBe("ar");
    expect(normalizeLocale("es-ES")).toBe("es");
    expect(normalizeLocale("de")).toBe("en");
    expect(normalizeLocale(undefined)).toBe("en");
  });
});

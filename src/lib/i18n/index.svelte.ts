import { ar } from "./locales/ar.js";
import { en } from "./locales/en.js";
import { es } from "./locales/es.js";
import { fr } from "./locales/fr.js";
import { isRtlLocale, type Locale, type Messages, normalizeLocale } from "./types.js";

const DICTIONARIES: Record<Locale, Messages> = { en, fr, ar, es };

export class I18nState {
  locale = $state<Locale>("en");
  dir = $derived<"ltr" | "rtl">(isRtlLocale(this.locale) ? "rtl" : "ltr");
  t = $derived<Messages>(DICTIONARIES[this.locale]);

  setLocale(next: string): void {
    const normalized = normalizeLocale(next);
    this.locale = normalized;
    if (typeof document !== "undefined") {
      document.documentElement.lang = normalized;
      document.documentElement.dir = isRtlLocale(normalized) ? "rtl" : "ltr";
    }
  }

  familyLabel(category: string): string {
    const key = category.toUpperCase();
    return Object.hasOwn(this.t.families, key)
      ? this.t.families[key as keyof Messages["families"]]
      : category;
  }

  specialtyLabel(slug: string): string {
    const key = slug.trim().toLowerCase();
    return Object.hasOwn(this.t.specialties, key)
      ? this.t.specialties[key as keyof Messages["specialties"]]
      : slug;
  }
}

export const i18n = new I18nState();
export type { Locale, Messages } from "./types.js";
export { isRtlLocale, LOCALE_LABELS, normalizeLocale, SUPPORTED_LOCALES } from "./types.js";

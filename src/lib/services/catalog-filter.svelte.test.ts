import { describe, expect, it } from "vitest";
import { I18nState } from "../i18n/index.svelte.js";
import { ar } from "../i18n/locales/ar.js";
import { en } from "../i18n/locales/en.js";
import { es } from "../i18n/locales/es.js";
import { fr } from "../i18n/locales/fr.js";
import {
  CANONICAL_SPECIALTIES,
  collectSpecialties,
  filterCatalogFamilies,
} from "./catalog-filter.js";
import type { CatalogModel, FamilyGroup } from "./studio.js";

function makeModel(overrides: Partial<CatalogModel>): CatalogModel {
  return {
    slug: "org/model",
    name: "model",
    org: "org",
    category: "LLM",
    family: "llm",
    description: "",
    license: "Apache-2.0",
    fileSizeBytes: 1024,
    installed: true,
    conversational: true,
    specialties: [],
    ...overrides,
  };
}

describe("catalog specialties i18n and filtering", () => {
  it("provides non-empty translations for all 14 canonical specialties in en, fr, es, and ar", () => {
    for (const [locale, dict] of [
      ["en", en],
      ["fr", fr],
      ["es", es],
      ["ar", ar],
    ] as const) {
      for (const slug of CANONICAL_SPECIALTIES) {
        const label = dict.specialties[slug];
        expect(label, `${locale}.specialties.${slug}`).toBeTruthy();
        expect(label.trim().length).toBeGreaterThan(0);
      }
    }
  });

  it("returns localized specialty labels and displays unknown or prototype-key values verbatim without throwing", () => {
    const state = new I18nState();
    state.setLocale("fr");
    expect(state.specialtyLabel("formal-math")).toBe("Maths formelles");
    expect(state.specialtyLabel("medical")).toBe("Médical");
    expect(state.specialtyLabel("quantum-sim")).toBe("quantum-sim");
    expect(state.specialtyLabel("constructor")).toBe("constructor");
    expect(state.specialtyLabel("__proto__")).toBe("__proto__");

    state.setLocale("ar");
    expect(state.specialtyLabel("medical")).toBe("طبي");
    expect(state.specialtyLabel("unknown-slug")).toBe("unknown-slug");
    expect(state.specialtyLabel("constructor")).toBe("constructor");
    expect(state.specialtyLabel("__proto__")).toBe("__proto__");
  });

  it("collects unique specialties in canonical order followed by unknown slugs alphabetically", () => {
    const families: FamilyGroup[] = [
      {
        id: "MULTIMODAL",
        models: [
          makeModel({
            slug: "google/medgemma-2-E4B-it",
            name: "medgemma-2-E4B-it",
            category: "MULTIMODAL",
            family: "multimodal",
            specialties: ["medical", "zeta-custom"],
          }),
          makeModel({
            slug: "deepseek-ai/Janus-Pro-7B",
            name: "Janus-Pro-7B",
            category: "MULTIMODAL",
            family: "multimodal",
            specialties: ["general", "text-to-image", "alpha-custom"],
          }),
        ],
      },
    ];
    expect(collectSpecialties(families)).toEqual([
      "general",
      "medical",
      "text-to-image",
      "alpha-custom",
      "zeta-custom",
    ]);
  });

  it("filters by specialty chip, raw specialty slug, and localized specialty label", () => {
    const families: FamilyGroup[] = [
      {
        id: "LLM",
        models: [
          makeModel({
            slug: "deepseek-ai/DeepSeek-Prover-V2-7B",
            name: "DeepSeek-Prover-V2-7B",
            specialties: ["formal-math"],
          }),
          makeModel({
            slug: "Qwen/Qwen2.5-Coder-7B-Instruct",
            name: "Qwen2.5-Coder-7B-Instruct",
            specialties: ["code"],
          }),
        ],
      },
      {
        id: "MULTIMODAL",
        models: [
          makeModel({
            slug: "google/medgemma-2-E4B-it",
            name: "medgemma-2-E4B-it",
            category: "MULTIMODAL",
            family: "multimodal",
            specialties: ["medical"],
          }),
        ],
      },
    ];

    const state = new I18nState();
    state.setLocale("fr");
    const label = (s: string) => state.specialtyLabel(s);

    // Filter by specialty chip
    const medOnly = filterCatalogFamilies(families, {
      query: "",
      selectedFamily: "ALL",
      selectedSpecialty: "medical",
      specialtyLabel: label,
    });
    expect(medOnly.map((g) => g.models.map((m) => m.name))).toEqual([["medgemma-2-E4B-it"]]);

    // Search by raw specialty slug
    const bySlug = filterCatalogFamilies(families, {
      query: "formal-math",
      selectedFamily: "ALL",
      selectedSpecialty: null,
      specialtyLabel: label,
    });
    expect(bySlug.map((g) => g.models.map((m) => m.name))).toEqual([["DeepSeek-Prover-V2-7B"]]);

    // Search by localized specialty label (French)
    const byFrLabel = filterCatalogFamilies(families, {
      query: "maths formelles",
      selectedFamily: "ALL",
      selectedSpecialty: null,
      specialtyLabel: label,
    });
    expect(byFrLabel.map((g) => g.models.map((m) => m.name))).toEqual([["DeepSeek-Prover-V2-7B"]]);

    // Prototype-key specialty ("constructor" / "__proto__") does not throw during search
    const protoFamilies: FamilyGroup[] = [
      {
        id: "LOCAL",
        models: [
          makeModel({
            slug: "custom/proto",
            name: "proto-model",
            specialties: ["constructor", "__proto__", "ALL"],
          }),
        ],
      },
    ];
    expect(
      filterCatalogFamilies(protoFamilies, {
        query: "nonexistent",
        selectedFamily: "ALL",
        selectedSpecialty: null,
        specialtyLabel: label,
      }),
    ).toEqual([]);
    expect(
      filterCatalogFamilies(protoFamilies, {
        query: "",
        selectedFamily: "ALL",
        selectedSpecialty: "ALL",
        specialtyLabel: label,
      }).map((g) => g.models.map((m) => m.name)),
    ).toEqual([["proto-model"]]);
  });
});

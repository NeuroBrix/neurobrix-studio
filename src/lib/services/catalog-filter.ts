import type { CatalogModel, FamilyGroup } from "./studio.js";

/** Canonical closed vocabulary for NeuroBrix container specialties. */
export const CANONICAL_SPECIALTIES = [
  "general",
  "code",
  "reasoning",
  "formal-math",
  "medical",
  "text-to-image",
  "image-editing",
  "text-to-video",
  "image-to-video",
  "video-to-video",
  "video-editing",
  "photo-restoration",
  "super-resolution",
  "voice-cloning",
  "voice-synthesis",
  "transcription",
] as const;

const CANONICAL_ORDER = new Map<string, number>(
  CANONICAL_SPECIALTIES.map((slug, idx) => [slug, idx]),
);

/** Collect unique non-empty specialties present across `families`, canonical order first then unknown slugs alphabetically. */
export function collectSpecialties(families: readonly FamilyGroup[]): string[] {
  const seen = new Set<string>();
  for (const family of families) {
    for (const model of family.models) {
      for (const raw of model.specialties ?? []) {
        const trimmed = raw.trim();
        if (trimmed) seen.add(trimmed);
      }
    }
  }
  return Array.from(seen).sort((a, b) => {
    const ia = CANONICAL_ORDER.get(a.toLowerCase());
    const ib = CANONICAL_ORDER.get(b.toLowerCase());
    if (ia !== undefined && ib !== undefined) return ia - ib;
    if (ia !== undefined) return -1;
    if (ib !== undefined) return 1;
    return a.localeCompare(b);
  });
}

export function matchesModelQuery(
  model: CatalogModel,
  familyId: string,
  query: string,
  specialtyLabel: (slug: string) => string,
): boolean {
  const tokens = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (tokens.length === 0) return true;
  const haystacks = [
    model.name.toLowerCase(),
    model.slug.toLowerCase(),
    model.org.toLowerCase(),
    familyId.toLowerCase(),
    ...(model.specialties ?? []).flatMap((spec) => [
      spec.toLowerCase(),
      specialtyLabel(spec).toLowerCase(),
    ]),
  ];
  return tokens.every((token) => haystacks.some((field) => field.includes(token)));
}

export function filterCatalogFamilies(
  families: readonly FamilyGroup[],
  options: {
    query: string;
    selectedFamily: string;
    selectedSpecialty: string | null;
    specialtyLabel: (slug: string) => string;
  },
): FamilyGroup[] {
  const { query, selectedFamily, selectedSpecialty, specialtyLabel } = options;
  return families
    .filter((f) => selectedFamily === "ALL" || f.id === selectedFamily)
    .map((f) => ({
      ...f,
      models: f.models.filter((m) => {
        if (
          selectedSpecialty !== null &&
          !(m.specialties ?? []).some(
            (s) => s.trim().toLowerCase() === selectedSpecialty.toLowerCase(),
          )
        ) {
          return false;
        }
        return matchesModelQuery(m, f.id, query, specialtyLabel);
      }),
    }))
    .filter((f) => f.models.length > 0);
}

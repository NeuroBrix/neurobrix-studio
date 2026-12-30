import { afterEach, describe, expect, it, vi } from "vitest";

const tauriMock = vi.hoisted(() => ({ invoke: vi.fn(), native: false }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {
    onmessage: ((event: unknown) => void) | null = null;
  },
  invoke: (...args: unknown[]) => tauriMock.invoke(...args),
  isTauri: () => tauriMock.native,
}));

import { I18nState } from "../i18n/index.svelte.js";
import { ar } from "../i18n/locales/ar.js";
import { en } from "../i18n/locales/en.js";
import { es } from "../i18n/locales/es.js";
import { fr } from "../i18n/locales/fr.js";
import { StudioState } from "../states/studio.svelte.js";
import {
  CANONICAL_SPECIALTIES,
  collectSpecialties,
  filterCatalogFamilies,
} from "./catalog-filter.js";
import {
  type CatalogModel,
  checkAndDownloadStudioUpdate,
  DEFAULT_SETTINGS,
  type FamilyGroup,
  type NibuxStreamEvent,
} from "./studio.js";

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
            slug: "Qwen/Qwen3-8B",
            name: "Qwen3-8B",
            specialties: ["general"],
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

    // Case-insensitive multi-word search ("QWEN coder" finds Qwen2.5-Coder-7B-Instruct)
    const multiWord = filterCatalogFamilies(families, {
      query: "  QWEN   coder  ",
      selectedFamily: "ALL",
      selectedSpecialty: null,
      specialtyLabel: label,
    });
    expect(multiWord.map((g) => g.models.map((m) => m.name))).toEqual([
      ["Qwen2.5-Coder-7B-Instruct"],
    ]);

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

describe("StudioState 0.1.6 contracts (Code exit 75 consent, container top_p default, studio update)", () => {
  afterEach(() => {
    tauriMock.native = false;
    tauriMock.invoke.mockReset();
  });

  it("opens slow-plan consent on Code needs_consent (exit 75) and retries nibux_run with acceptSlow=true", async () => {
    tauriMock.native = true;
    const nibuxCalls: Record<string, unknown>[] = [];
    tauriMock.invoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "nibux_run") {
        const req = args?.request as Record<string, unknown>;
        nibuxCalls.push(req);
        const ch = args?.onEvent as { onmessage: ((ev: NibuxStreamEvent) => void) | null };
        const taskId = String(req.taskId);
        if (!req.acceptSlow) {
          ch.onmessage?.({
            event: "needs_consent",
            task_id: taskId,
            reason: "Layer streaming on CPU",
          });
          ch.onmessage?.({ event: "exited", task_id: taskId, exit_code: 75 });
        } else {
          ch.onmessage?.({ event: "stdout", task_id: taskId, line: "Done!" });
          ch.onmessage?.({ event: "exited", task_id: taskId, exit_code: 0 });
        }
      }
      return undefined;
    });

    const state = new StudioState();
    const model = makeModel({ slug: "Qwen/Qwen2.5-Coder-7B-Instruct", installed: true });
    state.selectedModel = model;
    state.serveStatus = {
      state: "running_owned",
      model: model.slug,
      baseUrl: "http://127.0.0.1:8765/v1",
      port: 8765,
    };

    await state.launchNibux("Fix bug", { access: "read", workingDir: "/tmp/proj" });
    expect(nibuxCalls).toHaveLength(1);
    expect(nibuxCalls[0].acceptSlow).toBeUndefined();
    expect(state.pendingSlowPlanConsent).not.toBeNull();
    expect(state.pendingSlowPlanConsent?.payload.strategy_label).toBe("Layer streaming on CPU");

    await state.confirmSlowPlanConsent();
    expect(nibuxCalls).toHaveLength(2);
    expect(nibuxCalls[1].acceptSlow).toBe(true);
    expect(state.pendingSlowPlanConsent).toBeNull();
  });

  it("omits untouched default topP and temperature so container defaults (e.g. top_p=0.8) are respected", async () => {
    tauriMock.native = true;
    const chatRequests: Record<string, unknown>[] = [];
    tauriMock.invoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "inference_chat_stream") {
        chatRequests.push(args?.request as Record<string, unknown>);
        const ch = args?.onEvent as { onmessage: ((ev: unknown) => void) | null };
        ch.onmessage?.({ event: "delta", content: "hi" });
        ch.onmessage?.({ event: "done" });
      }
      if (cmd === "history_list") return [];
      return undefined;
    });

    const state = new StudioState();
    const model = makeModel({ slug: "org/llm", installed: true });
    state.selectedModel = model;
    state.serveStatus = {
      state: "running_owned",
      model: model.slug,
      baseUrl: "http://127.0.0.1:8765/v1",
      port: 8765,
    };

    // Untouched defaults: neither topP nor temperature should be sent
    await state.sendPrompt("Hello");
    expect(chatRequests).toHaveLength(1);
    expect("topP" in chatRequests[0]).toBe(false);
    expect("temperature" in chatRequests[0]).toBe(false);

    // Explicitly changed topP IS sent
    state.settings = { ...DEFAULT_SETTINGS, topP: 0.85 };
    await state.sendPrompt("Hello again");
    expect(chatRequests).toHaveLength(2);
    expect(chatRequests[1].topP).toBe(0.85);
    expect("temperature" in chatRequests[1]).toBe(false);
  });

  it("asks the native side to check and download a Studio update, never throwing", async () => {
    tauriMock.native = true;
    tauriMock.invoke.mockResolvedValueOnce({
      status: "ready_to_install",
      version: "0.1.7",
      notes: null,
    });
    expect(await checkAndDownloadStudioUpdate()).toEqual({
      status: "ready_to_install",
      version: "0.1.7",
      notes: null,
    });
    expect(tauriMock.invoke).toHaveBeenLastCalledWith("studio_check_and_download_update");

    tauriMock.invoke.mockResolvedValueOnce({
      status: "fallback_manual",
      version: "0.1.7",
      download_url: "https://neurobrix.org/studio",
      reason: "signature rejected",
    });
    expect(await checkAndDownloadStudioUpdate()).toMatchObject({ status: "fallback_manual" });

    tauriMock.invoke.mockResolvedValueOnce({ status: "installed_somehow" });
    expect(await checkAndDownloadStudioUpdate()).toBeNull();

    tauriMock.invoke.mockRejectedValueOnce(new Error("command not found"));
    expect(await checkAndDownloadStudioUpdate()).toBeNull();
  });
});

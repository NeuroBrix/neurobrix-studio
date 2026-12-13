import { beforeEach, describe, expect, test, vi } from "vitest";
import type { CatalogModel, ModelCatalog, ServeStatus } from "#lib/services/studio.js";

const mockFetchCatalog = vi.fn<() => Promise<ModelCatalog>>();
const mockGetServeStatus = vi.fn<() => Promise<ServeStatus>>();
const mockListHistory = vi.fn().mockResolvedValue([]);

vi.mock("#lib/services/studio.js", async (importOriginal) => {
  const actual = await importOriginal<typeof import("#lib/services/studio.js")>();
  return {
    ...actual,
    fetchCatalog: () => mockFetchCatalog(),
    getServeStatus: () => mockGetServeStatus(),
    listHistory: () => mockListHistory(),
  };
});

import { StudioState } from "./studio.svelte.js";

function model(slug: string, category: string, family: string, size: number | null): CatalogModel {
  return {
    slug,
    name: slug,
    org: "org",
    category,
    family,
    description: "",
    license: "Apache-2.0",
    fileSizeBytes: size,
    installed: true,
    conversational: category === "LLM",
  };
}

// The catalog lists the language family first; neither size is known to the hub listing.
const LLM = model("deepseek-moe-16b-chat", "LLM", "llm", null);
const IMAGE = model("Sana_1600M_1024px_MultiLing", "IMAGE", "image", null);

function catalog(): ModelCatalog {
  return {
    families: [
      { id: "LLM", models: [LLM] },
      { id: "IMAGE", models: [IMAGE] },
    ],
    totalModels: 2,
    hubReachable: true,
  };
}

describe("New session keeps the model", () => {
  beforeEach(() => {
    mockFetchCatalog.mockReset();
    mockFetchCatalog.mockResolvedValue(catalog());
  });

  test("a new session keeps the selected model, its mode and the running serve", () => {
    const state = new StudioState();
    state.selectedModel = IMAGE;
    state.workspaceMode = "chat";
    state.serveStatus = {
      state: "running_owned",
      model: IMAGE.slug,
      baseUrl: "http://127.0.0.1:8765/v1",
      port: 8765,
    };
    const before = state.activeConversationId;

    state.newConversation();

    expect(state.activeConversationId).not.toBe(before);
    expect(state.messages).toEqual([]);
    expect(state.selectedModel).toBe(IMAGE);
    expect(state.workspaceMode).toBe("chat");
    expect(state.serveStatus.state).toBe("running_owned");
  });

  test("the first pick after a catalog read follows the model the engine serves", async () => {
    const state = new StudioState();
    state.serveStatus = {
      state: "running_owned",
      model: IMAGE.slug,
      baseUrl: "http://127.0.0.1:8765/v1",
      port: 8765,
    };

    await state.refreshCatalog();

    expect(state.selectedModel?.slug).toBe(IMAGE.slug);
  });

  test("the first pick follows a model served by an engine Studio did not start", async () => {
    const state = new StudioState();
    state.serveStatus = {
      state: "running_external",
      models: [IMAGE.slug],
      baseUrl: "http://127.0.0.1:8765/v1",
      port: 8765,
    };

    await state.refreshCatalog();

    expect(state.selectedModel?.slug).toBe(IMAGE.slug);
  });

  test("with nothing served the pick stays the smallest installed model", async () => {
    const state = new StudioState();
    await state.refreshCatalog();
    expect(state.selectedModel?.slug).toBe(LLM.slug);
  });

  test("startup reads do not wait for the serve probe, only the catalog does", async () => {
    let answerProbe!: (status: ServeStatus) => void;
    mockGetServeStatus.mockImplementation(
      () =>
        new Promise<ServeStatus>((resolve) => {
          answerProbe = resolve;
        }),
    );
    mockListHistory.mockClear();
    const state = new StudioState();

    const started = state.init();
    await vi.waitFor(() => expect(mockListHistory).toHaveBeenCalled());
    // the probe is still unanswered: history started, the catalog has not been read
    expect(mockFetchCatalog).not.toHaveBeenCalled();

    answerProbe({
      state: "running_owned",
      model: IMAGE.slug,
      baseUrl: "http://127.0.0.1:8765/v1",
      port: 8765,
    });
    await started;

    expect(mockFetchCatalog).toHaveBeenCalledTimes(1);
    expect(state.selectedModel?.slug).toBe(IMAGE.slug);
  });
});

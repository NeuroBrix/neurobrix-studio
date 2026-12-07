import { beforeEach, describe, expect, test, vi } from "vitest";
import { render } from "vitest-browser-svelte";
import { i18n } from "#lib/i18n/index.svelte.js";
import { studio } from "#lib/states/studio.svelte.js";
import ModelsPage from "./+page.svelte";

describe("Models library page", () => {
  beforeEach(() => {
    i18n.setLocale("en");
    studio.catalog = {
      families: [
        {
          id: "llm",
          models: [
            {
              slug: "ibm-granite/granite-3.1-1b-a400m-instruct",
              name: "granite-3.1-1b-a400m-instruct",
              org: "ibm-granite",
              category: "llm",
              family: "llm",
              conversational: true,
              description: "IBM Granite 3.1 1B MoE instruct model.",
              license: "apache-2.0",
              fileSizeBytes: 2_600_000_000,
              installed: false,
            },
            {
              slug: "black-forest-labs/FLUX.1-schnell",
              name: "FLUX.1-schnell",
              org: "black-forest-labs",
              category: "image",
              family: "image",
              conversational: false,
              description: "Fast text-to-image model.",
              license: "apache-2.0",
              fileSizeBytes: 3_200_000_000,
              installed: false,
            },
            {
              slug: "openai/whisper-large-v3-turbo",
              name: "whisper-large-v3-turbo",
              org: "openai",
              category: "stt",
              family: "stt",
              conversational: false,
              description: "Speech-to-text transcription model.",
              license: "mit",
              fileSizeBytes: 1_600_000_000,
              installed: false,
            },
            {
              slug: "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
              name: "TinyLlama-1.1B-Chat-v1.0",
              org: "TinyLlama",
              category: "llm",
              family: "llm",
              conversational: true,
              description: "TinyLlama 1.1B chat model.",
              license: "apache-2.0",
              fileSizeBytes: 2_100_000_000,
              installed: true,
            },
          ],
        },
      ],
      totalModels: 4,
      hubReachable: true,
    };
  });

  test("shows name, description, run commands, download action, and NO status badge", async () => {
    const screen = await render(ModelsPage);

    await expect.element(screen.getByText("granite-3.1-1b-a400m-instruct")).toBeVisible();
    await expect.element(screen.getByText("IBM Granite 3.1 1B MoE instruct model.")).toBeVisible();
    await expect
      .element(
        screen.getByText(
          'neurobrix run --model ibm-granite/granite-3.1-1b-a400m-instruct --prompt "Hello!"',
        ),
      )
      .toBeVisible();
    await expect
      .element(
        screen.getByText("neurobrix serve --model ibm-granite/granite-3.1-1b-a400m-instruct"),
      )
      .toBeVisible();
    await expect
      .element(
        screen.getByText("neurobrix run --model openai/whisper-large-v3-turbo --input audio.wav"),
      )
      .toBeVisible();
    await expect.element(screen.getByRole("button", { name: "Download" }).first()).toBeVisible();

    // Owner rule: NO status badge (Local / Hub / Installed locally) in the model library.
    expect(screen.getByText("Local").query()).toBeNull();
    expect(screen.getByText("Hub").query()).toBeNull();
    expect(screen.getByText(/Installed locally/).query()).toBeNull();
  });

  test("opens download modal when clicking Download", async () => {
    const spy = vi.spyOn(studio, "openDownloadModal").mockImplementation(async () => {});
    const screen = await render(ModelsPage);
    await screen.getByRole("button", { name: "Download" }).first().click();
    expect(spy).toHaveBeenCalledTimes(1);
    spy.mockRestore();
  });
});

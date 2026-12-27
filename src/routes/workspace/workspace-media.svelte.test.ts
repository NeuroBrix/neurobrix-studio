import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { userEvent } from "vitest/browser";
import { render } from "vitest-browser-svelte";
import { i18n } from "#lib/i18n/index.svelte.js";
import { announced, sample } from "#lib/services/capabilities.fixture.js";
import type { ModelCapabilities } from "#lib/services/studio.js";
import { studio } from "#lib/states/studio.svelte.js";
import Workspace from "./+page.svelte";

function serve(category: string, capabilities: ModelCapabilities | null): void {
  studio.selectedModel = {
    slug: "org/model",
    name: "Model",
    org: "org",
    category,
    family: category.toLowerCase(),
    description: "",
    license: "Apache-2.0",
    fileSizeBytes: 1,
    installed: true,
    conversational: true,
  };
  studio.serveStatus = capabilities
    ? { state: "running_owned", model: "org/model", baseUrl: "", port: 8765, capabilities }
    : { state: "stopped", port: 8765 };
}

/** Picks a file as the browser does, without its driver, which reads files the same way. */
function pick(input: HTMLInputElement, name: string, type: string): void {
  const files = new DataTransfer();
  files.items.add(new File(["abc"], name, { type }));
  input.files = files.files;
  input.dispatchEvent(new Event("change", { bubbles: true }));
}

beforeEach(() => {
  i18n.setLocale("en");
  studio.newConversation();
  studio.mediaDraft = {};
  studio.inferenceError = null;
});

afterEach(() => {
  vi.restoreAllMocks();
  studio.selectedModel = null;
  studio.serveStatus = { state: "stopped", port: 8765 };
  studio.messages = [];
});

test("a chat model that reads images takes one, and the message can leave with it alone", async () => {
  const send = vi.spyOn(studio, "sendPrompt").mockResolvedValue(true);
  serve("VLM", announced("vlm", { inputs: { image: true } }));
  const screen = await render(Workspace);
  const button = screen.getByRole("button", { name: "Send" });
  await expect.element(button).toBeDisabled();
  const input = screen.getByTestId("attach-input");
  await expect.element(input).toHaveAttribute("accept", "image/*");
  await userEvent.upload(input, new File(["abc"], "cat.png", { type: "image/png" }));
  await expect.element(screen.getByText("cat.png")).toBeVisible();
  await button.click();
  expect(send).toHaveBeenCalledWith("");
  await screen.getByRole("button", { name: "Remove cat.png" }).click();
  expect(studio.attachments).toEqual([]);
});

test("a file still being read when a new conversation starts stays out of it", async () => {
  serve("VLM", announced("vlm", { inputs: { image: true } }));
  const screen = await render(Workspace);
  let read: () => void = () => undefined;
  const reading = vi.spyOn(FileReader.prototype, "readAsDataURL").mockImplementation(function (
    this: FileReader,
  ) {
    read = () => this.onload?.(new ProgressEvent("load") as ProgressEvent<FileReader>);
  });
  const input = screen.getByTestId("attach-input");
  pick(input.element() as HTMLInputElement, "cat.png", "image/png");
  await vi.waitFor(() => expect(reading).toHaveBeenCalledTimes(1));
  studio.newConversation();
  read();
  await new Promise((resolve) => setTimeout(resolve, 20));
  expect(studio.attachments).toEqual([]);
});

test("a file the model does not read is refused by its name", async () => {
  serve("VLM", announced("vlm", { inputs: { image: true } }));
  const screen = await render(Workspace);
  const input = screen.getByTestId("attach-input").element() as HTMLInputElement;
  const files = new DataTransfer();
  files.items.add(new File(["abc"], "song.wav", { type: "audio/wav" }));
  input.files = files.files;
  input.dispatchEvent(new Event("change", { bubbles: true }));
  await expect
    .element(screen.getByRole("alert"))
    .toHaveTextContent("This model does not take this file: song.wav.");
  expect(studio.attachments).toEqual([]);
});

test("a model that reads text alone offers no file and no options", async () => {
  serve("LLM", announced("llm"));
  const screen = await render(Workspace);
  await expect.element(screen.getByTestId("attach-input")).not.toBeInTheDocument();
  await expect.element(screen.getByTestId("media-options")).not.toBeInTheDocument();
});

test("a media model says to start it first, then shows what it takes", async () => {
  serve("STT", null);
  const screen = await render(Workspace);
  await expect.element(screen.getByTestId("media-start-hint")).toBeVisible();
  serve("STT", announced("stt"));
  await expect.element(screen.getByTestId("media-start-hint")).not.toBeInTheDocument();
  await userEvent.upload(
    screen.getByLabelText("Sound file", { exact: true }),
    new File(["abc"], "talk.wav", { type: "audio/wav" }),
  );
  await expect.element(screen.getByRole("button", { name: "Send" })).toBeEnabled();
});

test("a send refused for a missing input gives the text back", async () => {
  vi.spyOn(studio, "sendPrompt").mockResolvedValue(false);
  serve("VIDEO", announced("video", { inputs: { image: true, required: ["image"] } }));
  const screen = await render(Workspace);
  const prompt = screen.getByRole("textbox", { name: "Prompt" });
  await prompt.fill("It runs");
  await screen.getByRole("button", { name: "Send" }).click();
  await expect.element(prompt).toHaveValue("It runs");
});

test("a sound plays, a video plays, a picture shows, each saved under its own name", async () => {
  serve("LLM", announced("llm"));
  const answer = (id: string, mediaMime: string, mediaPath: string) => ({
    id,
    role: "assistant" as const,
    content: id,
    createdAt: 0,
    mediaDataUrl: `data:${mediaMime};base64,AA`,
    mediaMime,
    mediaPath,
  });
  studio.messages = [
    {
      id: "asked",
      role: "user",
      content: "",
      createdAt: 0,
      attachments: [sample("image", "mine.png")],
    },
    answer("said", "audio/wav", "/out/said.wav"),
    answer("film", "video/mp4", "/out/film.mp4"),
    answer("drawn", "image/png", "/out/drawn.png"),
  ];
  const { container } = await render(Workspace);
  expect(container.querySelector("audio[controls]")?.getAttribute("aria-label")).toBe("said");
  expect(container.querySelector("video[controls]")?.getAttribute("aria-label")).toBe("film");
  expect(
    [...container.querySelectorAll("article img")].map((img) => img.getAttribute("alt")),
  ).toEqual(["mine.png", "drawn"]);
  expect(
    [...container.querySelectorAll("a[download]")].map((a) => a.getAttribute("download")),
  ).toEqual(["said.wav", "film.mp4", "drawn.png"]);
});

test("a reply said aloud shows its text and its player, and the choice is offered", async () => {
  serve("VLM", announced("multimodal", { modes: ["text", "audio"] }));
  studio.messages = [
    {
      id: "said",
      role: "assistant",
      content: "It is a cat.",
      createdAt: 0,
      mediaDataUrl: "data:audio/wav;base64,AA",
      mediaMime: "audio/wav",
      mediaPath: "/out/speech_1.wav",
      spokenReply: true,
    },
  ];
  const screen = await render(Workspace);
  await expect.element(screen.getByText("It is a cat.")).toBeVisible();
  const player = screen.container.querySelector("audio[controls]");
  expect(player?.getAttribute("aria-label")).toBe("Spoken reply");
  await expect
    .element(screen.getByLabelText("Spoken reply", { exact: true }).first())
    .toBeVisible();
});

test("choosing an image as the reply opens its options and sets the chat's aside", async () => {
  serve(
    "VLM",
    announced("multimodal", {
      modes: ["text", "image"],
      inputs: { image: true },
      controls: { thinking: { supported: true } },
    }),
  );
  studio.attachments = [sample("image", "seen.png")];
  const screen = await render(Workspace);
  const input = () => screen.container.querySelector('[data-testid="attach-input"]');
  const toggle = () => screen.container.querySelector('[data-testid="thinking-toggle"]');
  await expect.element(screen.getByLabelText("Reply as an image", { exact: true })).toBeVisible();
  await expect.element(screen.getByText("seen.png")).toBeVisible();
  expect(input()).not.toBeNull();
  expect(toggle()).not.toBeNull();
  studio.setMediaOption("reply_as_image", "true");
  await expect.element(screen.getByLabelText("Size", { exact: true })).toBeVisible();
  await expect.element(screen.getByText("seen.png")).not.toBeInTheDocument();
  expect(input()).toBeNull();
  expect(toggle()).toBeNull();
  studio.setMediaOption("reply_as_image", "false");
  await expect.element(screen.getByText("seen.png")).toBeVisible();
});

import { beforeEach, expect, test, vi } from "vitest";
import { userEvent } from "vitest/browser";
import { render } from "vitest-browser-svelte";
import { i18n } from "#lib/i18n/index.svelte.js";
import { announced, sample } from "#lib/services/capabilities.fixture.js";
import { mediaOptions } from "#lib/services/media-options.js";
import MediaOptionsPanel from "./media-options-panel.svelte";

/** Picks a file as the browser does, without its driver, which reads files the same way. */
function pick(input: HTMLInputElement, name: string, type: string): void {
  const files = new DataTransfer();
  files.items.add(new File(["abc"], name, { type }));
  input.files = files.files;
  input.dispatchEvent(new Event("change", { bubbles: true }));
}

beforeEach(() => i18n.setLocale("en"));

const speech = mediaOptions(
  announced("tts", {
    inputs: { referenceAudio: true },
    controls: {
      voices: { supported: true, items: [{ id: "anna" }, { id: "leo" }], cloning: true },
    },
  }),
);

test("a speech model shows its voices, and every other option on demand", async () => {
  const onchange = vi.fn();
  const screen = await render(MediaOptionsPanel, {
    options: speech,
    owner: "org/model",
    draft: {},
    onchange,
    onerror: vi.fn(),
  });
  await expect.element(screen.getByText("anna, leo")).toBeVisible();
  await screen.getByLabelText("Voice", { exact: true }).fill("leo");
  expect(onchange).toHaveBeenLastCalledWith("voice", "leo");
  await expect.element(screen.getByLabelText("top_p")).not.toBeVisible();
  await screen.getByText("All other options").click();
  await screen.getByLabelText("top_p").fill("0.9");
  expect(onchange).toHaveBeenLastCalledWith("top_p", "0.9");
  await screen.getByLabelText("no_voice").selectOptions("true");
  expect(onchange).toHaveBeenLastCalledWith("no_voice", "true");
});

test("a picked file is read whole and added, and can be taken back", async () => {
  const onchange = vi.fn();
  const first = sample("audio", "first.wav");
  const screen = await render(MediaOptionsPanel, {
    options: speech,
    owner: "org/model",
    draft: { reference_audio: [first] },
    onchange,
    onerror: vi.fn(),
  });
  const input = screen.getByLabelText("Reference voice recording");
  await expect.element(input).toHaveAttribute("accept", "audio/*");
  await userEvent.upload(input, new File(["abc"], "second.wav", { type: "audio/wav" }));
  await vi.waitFor(() =>
    expect(onchange).toHaveBeenCalledWith("reference_audio", [
      first,
      { kind: "audio", name: "second.wav", dataUrl: "data:audio/wav;base64,YWJj" },
    ]),
  );
  await screen.getByRole("button", { name: "Remove first.wav" }).click();
  expect(onchange).toHaveBeenLastCalledWith("reference_audio", []);
});

test("an option that takes one file replaces it", async () => {
  const onchange = vi.fn();
  const screen = await render(MediaOptionsPanel, {
    options: mediaOptions(announced("upscaler", { inputs: { image: true } })),
    owner: "org/model",
    draft: { input_image: [sample("image", "old.png")] },
    onchange,
    onerror: vi.fn(),
  });
  await userEvent.upload(
    screen.getByLabelText("Input image"),
    new File(["abc"], "new.png", { type: "image/png" }),
  );
  await vi.waitFor(() =>
    expect(onchange).toHaveBeenCalledWith("input_image", [
      { kind: "image", name: "new.png", dataUrl: "data:image/png;base64,YWJj" },
    ]),
  );
});

test("a file still being read when the model changes is left to the model it was picked for", async () => {
  const onchange = vi.fn();
  const screen = await render(MediaOptionsPanel, {
    options: speech,
    owner: "org/model",
    draft: {},
    onchange,
    onerror: vi.fn(),
  });
  let read: () => void = () => undefined;
  const reading = vi.spyOn(FileReader.prototype, "readAsDataURL").mockImplementation(function (
    this: FileReader,
  ) {
    read = () => this.onload?.(new ProgressEvent("load") as ProgressEvent<FileReader>);
  });
  const input = screen.getByLabelText("Reference voice recording");
  pick(input.element() as HTMLInputElement, "a.wav", "audio/wav");
  await vi.waitFor(() => expect(reading).toHaveBeenCalledTimes(1));
  await screen.rerender({ owner: "org/other" });
  read();
  await new Promise((resolve) => setTimeout(resolve, 20));
  expect(onchange).not.toHaveBeenCalled();
  pick(input.element() as HTMLInputElement, "b.wav", "audio/wav");
  await vi.waitFor(() => expect(reading).toHaveBeenCalledTimes(2));
  read();
  await vi.waitFor(() => expect(onchange).toHaveBeenCalledTimes(1));
  reading.mockRestore();
});

import { beforeEach, expect, test, vi } from "vitest";
import { userEvent } from "vitest/browser";
import { render } from "vitest-browser-svelte";
import { i18n } from "#lib/i18n/index.svelte.js";
import { announced, sample } from "#lib/services/capabilities.fixture.js";
import { mediaOptions } from "#lib/services/media-options.js";
import MediaOptionsPanel from "./media-options-panel.svelte";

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

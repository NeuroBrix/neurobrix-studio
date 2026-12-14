import { expect, test, vi } from "vitest";
import { render } from "vitest-browser-svelte";
import type { VoiceList } from "#lib/services/speech.js";
import { VoiceSelection } from "#lib/states/voices.svelte.js";
import VoiceSelector from "./voice-selector.svelte";

const BASE_URL = "http://127.0.0.1:8765/v1";

async function loaded(voices: VoiceList | null): Promise<VoiceSelection> {
  const selection = new VoiceSelection(vi.fn(async () => voices));
  await selection.load(BASE_URL, "org/speech");
  return selection;
}

test("each voice shows its id, then its language and gender when the engine gives them", async () => {
  const selection = await loaded({
    object: "list",
    default: "voice_b",
    data: [
      { id: "voice_a", language: "lang_x", gender: "gender_1" },
      { id: "voice_b", language: null },
    ],
  });
  const screen = await render(VoiceSelector, { selection });
  const select = screen.getByRole("combobox", { name: "Voice" });
  await expect.element(select).toHaveValue("voice_b");
  await expect
    .element(screen.getByRole("option", { name: "voice_a (lang_x, gender_1)" }))
    .toBeInTheDocument();
  await expect
    .element(screen.getByRole("option", { name: "voice_b (default)" }))
    .toBeInTheDocument();

  await select.selectOptions("voice_a");
  expect(selection.selected).toBe("voice_a");
});

test("without a default the person is asked to choose until they do", async () => {
  const selection = await loaded({
    object: "list",
    default: null,
    data: [{ id: "voice_a" }, { id: "voice_b" }],
  });
  const screen = await render(VoiceSelector, { selection });
  const hint = screen.getByText(/choose a voice before sending/);
  await expect.element(hint).toBeVisible();
  await expect.element(screen.getByRole("combobox", { name: "Voice" })).toHaveValue("");

  await screen.getByRole("combobox", { name: "Voice" }).selectOptions("voice_b");
  await expect.element(hint).not.toBeInTheDocument();
});

test("a model without a voice list shows no selector", async () => {
  const selection = await loaded(null);
  const screen = await render(VoiceSelector, { selection });
  expect(screen.container.querySelector("select")).toBeNull();
});

test("a failed read shows the engine's words and retries on request", async () => {
  const read = vi
    .fn<(baseUrl: string) => Promise<VoiceList | null>>()
    .mockRejectedValueOnce(new Error("Engine returned HTTP 500: boom"))
    .mockResolvedValueOnce({ object: "list", default: "voice_a", data: [{ id: "voice_a" }] });
  const selection = new VoiceSelection(read);
  await selection.load(BASE_URL, "org/speech");
  const screen = await render(VoiceSelector, { selection });
  await expect.element(screen.getByRole("alert")).toBeVisible();
  await expect
    .element(screen.getByText("Engine returned HTTP 500: boom", { exact: false }))
    .toBeVisible();

  await screen.getByRole("button", { name: "Retry" }).click();
  await expect.element(screen.getByRole("combobox", { name: "Voice" })).toHaveValue("voice_a");
  expect(read).toHaveBeenCalledTimes(2);
});

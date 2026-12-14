import { expect, test, vi } from "vitest";
import type { VoiceList } from "#lib/services/speech.js";
import { VoiceSelection } from "./voices.svelte.js";

const BASE_URL = "http://127.0.0.1:8765/v1";

function list(defaultVoice: string | null, ids: string[]): VoiceList {
  return { object: "list", default: defaultVoice, data: ids.map((id) => ({ id })) };
}

test("the list's default is preselected and no choice is required", async () => {
  const selection = new VoiceSelection(vi.fn(async () => list("voice_b", ["voice_a", "voice_b"])));
  await selection.load(BASE_URL, "org/speech");
  expect(selection.selected).toBe("voice_b");
  expect(selection.offersVoices).toBe(true);
  expect(selection.choiceRequired).toBe(false);
});

test("several voices and no default: the person chooses, nothing is picked for them", async () => {
  const selection = new VoiceSelection(vi.fn(async () => list(null, ["voice_a", "voice_b"])));
  await selection.load(BASE_URL, "org/speech");
  expect(selection.selected).toBeNull();
  expect(selection.choiceRequired).toBe(true);
  selection.select("voice_unknown");
  expect(selection.selected).toBeNull();
  selection.select("voice_a");
  expect(selection.selected).toBe("voice_a");
  expect(selection.choiceRequired).toBe(false);
});

test("a model without a voice list requires no choice", async () => {
  const selection = new VoiceSelection(vi.fn(async () => null));
  await selection.load(BASE_URL, "org/speech");
  expect(selection.list).toBeNull();
  expect(selection.offersVoices).toBe(false);
  expect(selection.choiceRequired).toBe(false);
});

test("one read per model; a reload keeps a choice that is still listed", async () => {
  const read = vi.fn(async () => list(null, ["voice_a", "voice_b"]));
  const selection = new VoiceSelection(read);
  await Promise.all([
    selection.load(BASE_URL, "org/speech"),
    selection.load(BASE_URL, "org/speech"),
  ]);
  await selection.load(BASE_URL, "org/speech");
  expect(read).toHaveBeenCalledOnce();
  selection.select("voice_b");
  await selection.reload();
  expect(read).toHaveBeenCalledTimes(2);
  expect(selection.selected).toBe("voice_b");
});

test("a new model clears the previous list, and a late answer for it is ignored", async () => {
  const first = Promise.withResolvers<VoiceList | null>();
  const read = vi
    .fn<(baseUrl: string) => Promise<VoiceList | null>>()
    .mockReturnValueOnce(first.promise)
    .mockResolvedValueOnce(list("voice_c", ["voice_c"]));
  const selection = new VoiceSelection(read);
  const stale = selection.load(BASE_URL, "org/speech-one");
  await selection.load(BASE_URL, "org/speech-two");
  first.resolve(list("voice_a", ["voice_a"]));
  await stale;
  expect(selection.model).toBe("org/speech-two");
  expect(selection.selected).toBe("voice_c");
  expect(selection.list?.data.map((voice) => voice.id)).toEqual(["voice_c"]);
});

test("a failed read is shown and retried by the next load", async () => {
  const read = vi
    .fn<(baseUrl: string) => Promise<VoiceList | null>>()
    .mockRejectedValueOnce(new Error("Engine returned HTTP 500: boom"))
    .mockResolvedValueOnce(list("voice_a", ["voice_a"]));
  const selection = new VoiceSelection(read);
  await selection.load(BASE_URL, "org/speech");
  expect(selection.error).toBe("Engine returned HTTP 500: boom");
  expect(selection.isLoading).toBe(false);
  await selection.load(BASE_URL, "org/speech");
  expect(selection.error).toBeNull();
  expect(selection.selected).toBe("voice_a");
});

test("reset forgets the list, the choice and a read in flight", async () => {
  const pending = Promise.withResolvers<VoiceList | null>();
  const selection = new VoiceSelection(vi.fn(() => pending.promise));
  const loading = selection.load(BASE_URL, "org/speech");
  selection.reset();
  pending.resolve(list("voice_a", ["voice_a"]));
  await loading;
  expect(selection.list).toBeUndefined();
  expect(selection.selected).toBeNull();
  expect(selection.model).toBeNull();
  expect(selection.isLoading).toBe(false);
});

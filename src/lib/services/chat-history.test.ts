import { describe, expect, test } from "vitest";

import { adoptCompaction, chatPayload } from "./chat-history.js";
import type { Compaction, StoredMessage } from "./studio.js";

const msg = (id: string, role: StoredMessage["role"], content: string): StoredMessage => ({
  id,
  role,
  content,
  createdAt: 0,
});

/** What the engine announces: the head is opaque to Studio, which sends it as written. */
const announced = (replaces: number, head: string[]): Compaction => ({
  compactedMessages: replaces - 1,
  summary: "We spoke of Paris.",
  header: "[Compacted:]",
  replaces,
  messages: head.map((content) => ({ role: "user", content })),
});

const five = () => [
  msg("a", "user", "Hi"),
  msg("b", "assistant", "Hello"),
  msg("c", "user", "Paris?"),
  msg("d", "assistant", "Capital."),
  msg("e", "user", "And Rome?"),
];

describe("the history Studio sends, and the engine's compaction adopted", () => {
  test("the files of a message are resent with it, and an empty list is not said", () => {
    const file = { kind: "image" as const, name: "a.png", dataUrl: "data:image/png;base64,AA" };
    const history = [
      { ...msg("a", "user", "See"), attachments: [file] },
      { ...msg("b", "user", "And"), attachments: [] },
    ];
    expect(chatPayload(undefined, history).messages).toEqual([
      { role: "user", content: "See", attachments: [file] },
      { role: "user", content: "And" },
    ]);
  });

  test("strips unsupported attachment blocks when switching to a text-only or single-modality model", () => {
    const img = { kind: "image" as const, name: "a.png", dataUrl: "data:image/png;base64,AA" };
    const wav = { kind: "audio" as const, name: "b.wav", dataUrl: "data:audio/wav;base64,BB" };
    const history = [
      { ...msg("a", "user", "Describe this"), attachments: [img, wav] },
      msg("b", "assistant", "It is a cat."),
      msg("c", "user", "Follow up"),
    ];

    // Text-only LLM accepts no attachments: never send image/audio blocks that trigger HTTP 400
    expect(chatPayload(undefined, history, []).messages).toEqual([
      { role: "user", content: "Describe this" },
      { role: "assistant", content: "It is a cat." },
      { role: "user", content: "Follow up" },
    ]);

    // Vision-only VLM keeps image but strips audio
    expect(chatPayload(undefined, history, ["image"]).messages).toEqual([
      { role: "user", content: "Describe this", attachments: [img] },
      { role: "assistant", content: "It is a cat." },
      { role: "user", content: "Follow up" },
    ]);
  });

  test("without a compaction every message is sent, after the instructions", () => {
    const history = five().slice(0, 3);
    expect(chatPayload("Be brief.", history).messages).toEqual([
      { role: "system", content: "Be brief." },
      { role: "user", content: "Hi" },
      { role: "assistant", content: "Hello" },
      { role: "user", content: "Paris?" },
    ]);
  });

  test("after a compaction the next request sends the engine's head verbatim, then only what follows it", () => {
    const history = five();
    const sent = chatPayload("Be brief.", history);
    const adopted = adoptCompaction(history, sent, announced(3, ["HEAD standing for a, b and c"]));
    expect(adopted.map((m) => m.compaction !== undefined)).toEqual([
      false,
      false,
      true,
      false,
      false,
    ]);
    expect(adopted.map((m) => m.content)).toEqual(history.map((m) => m.content));

    const next = chatPayload("Be brief.", [
      ...adopted,
      msg("f", "assistant", "Its capital too."),
      msg("g", "user", "Thanks"),
    ]);
    expect(next.messages).toEqual([
      { role: "system", content: "Be brief." },
      { role: "user", content: "HEAD standing for a, b and c" },
      { role: "assistant", content: "Capital." },
      { role: "user", content: "And Rome?" },
      { role: "assistant", content: "Its capital too." },
      { role: "user", content: "Thanks" },
    ]);
  });

  test("a head that stands for every message sent, the current one included, is followed by the reply", () => {
    const history = five();
    const adopted = adoptCompaction(
      history,
      chatPayload(undefined, history),
      announced(5, ["HEAD for all five"]),
    );
    const next = chatPayload(undefined, [
      ...adopted,
      msg("f", "assistant", "Rome too."),
      msg("g", "user", "Thanks"),
    ]);
    expect(next.messages).toEqual([
      { role: "user", content: "HEAD for all five" },
      { role: "assistant", content: "Rome too." },
      { role: "user", content: "Thanks" },
    ]);
  });

  test("a second compaction counts over what the first one sent, its head included", () => {
    const history = five();
    const once = adoptCompaction(history, chatPayload(undefined, history), announced(2, ["H1"]));
    const sent = chatPayload(undefined, once); // H1, c, d, e
    const twice = adoptCompaction(once, sent, announced(3, ["H2"]));
    expect(chatPayload(undefined, twice).messages).toEqual([
      { role: "user", content: "H2" },
      { role: "user", content: "And Rome?" },
    ]);
  });

  test("a replaces that splits a head, or passes what was sent, is refused by name", () => {
    const history = five();
    const once = adoptCompaction(
      history,
      chatPayload(undefined, history),
      announced(2, ["H1a", "H1b"]),
    );
    const sent = chatPayload(undefined, once); // H1a, H1b, c, d, e
    expect(() => adoptCompaction(once, sent, announced(1, ["H2"]))).toThrow(/replaces 1 of the 5/);
    expect(() =>
      adoptCompaction(history, chatPayload(undefined, history), announced(6, ["H"])),
    ).toThrow(/replaces 6/);
  });
});

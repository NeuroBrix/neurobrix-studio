import { describe, expect, test } from "vitest";

import { engineLines } from "./engine-notes.js";
import type { StoredMessage } from "./studio.js";

const t = { cutAtContextEnd: "CUT", engineNoteLabel: "NOTE", compactionNote: "COMPACTED" };
const answer = (extra: Partial<StoredMessage>): StoredMessage => ({
  id: "a",
  role: "assistant",
  content: "Paris",
  createdAt: 0,
  ...extra,
});

describe("the lines a message shows for what the engine did", () => {
  test("a plain answer shows none", () => {
    expect(engineLines(answer({}), t)).toEqual([]);
  });

  test("an answer that ended at its bound is marked cut, with the engine's note behind it", () => {
    expect(
      engineLines(
        answer({ finishReason: "length", engineNote: "max_tokens 9000 is past the context" }),
        t,
      ),
    ).toEqual([{ label: "CUT", detail: "max_tokens 9000 is past the context" }]);
  });

  test("a note on an answer that finished on its own is shown as the engine's note", () => {
    expect(engineLines(answer({ finishReason: "stop", engineNote: "n" }), t)).toEqual([
      { label: "NOTE", detail: "n" },
    ]);
  });

  test("a compaction mark shows its line, the summary behind it", () => {
    const compaction = {
      compactedMessages: 2,
      summary: "S",
      header: "H",
      replaces: 3,
      messages: [],
    };
    expect(engineLines(answer({ role: "user", compaction }), t)).toEqual([
      { label: "COMPACTED", detail: "S" },
    ]);
  });
});

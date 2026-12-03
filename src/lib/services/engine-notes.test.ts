import { describe, expect, test } from "vitest";

import { engineLines } from "./engine-notes.js";
import type { StoredMessage } from "./studio.js";

const t = {
  cutAtContextEnd: "CUT AT CONTEXT",
  cutAtLengthLimit: "CUT AT LIMIT",
  engineNoteLabel: "NOTE",
  compactionNote: "COMPACTED",
};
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

  test("an answer the engine trimmed to the context end is marked so, with its note behind it", () => {
    expect(
      engineLines(
        answer({ finishReason: "length", engineNote: "max_tokens 9000 is past the context" }),
        t,
      ),
    ).toEqual([{ label: "CUT AT CONTEXT", detail: "max_tokens 9000 is past the context" }]);
  });

  test("an answer that reached the bound it was asked for, with no engine note, is marked cut at its limit", () => {
    expect(engineLines(answer({ finishReason: "length" }), t)).toEqual([{ label: "CUT AT LIMIT" }]);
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

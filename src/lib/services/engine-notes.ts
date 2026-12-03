/**
 * The discreet lines a message shows for what the engine did, in the order they read: the engine
 * informs, Studio shows it, never in silence. One display brick (`engine-note.svelte`) renders each.
 */
import type { StoredMessage } from "./studio.js";

export interface EngineLine {
  label: string;
  /** The engine's own words, readable on demand. */
  detail?: string;
}

/** The texts the lines are written in (the workspace's locale). */
export interface EngineLineTexts {
  cutAtContextEnd: string;
  cutAtLengthLimit: string;
  engineNoteLabel: string;
  compactionNote: string;
}

export function engineLines(msg: StoredMessage, t: EngineLineTexts): EngineLine[] {
  const lines: EngineLine[] = [];
  if (msg.finishReason === "length") {
    // the engine's note is there only when it trimmed the bound to the context end; without it the
    // answer reached the bound it was asked for (the user's max tokens)
    lines.push(
      msg.engineNote
        ? { label: t.cutAtContextEnd, detail: msg.engineNote }
        : { label: t.cutAtLengthLimit },
    );
  } else if (msg.engineNote) {
    lines.push({ label: t.engineNoteLabel, detail: msg.engineNote });
  }
  if (msg.compaction) {
    lines.push({ label: t.compactionNote, detail: msg.compaction.summary });
  }
  return lines;
}

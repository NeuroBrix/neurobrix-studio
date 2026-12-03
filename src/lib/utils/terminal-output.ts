/**
 * Terminal line-buffer semantics shared wherever Studio displays engine output
 * (model downloads, engine install/setup diagnostics, serve errors, and Code logs).
 *
 * Semantics:
 * - `\r\n` commits the current line and advances to a new line.
 * - Bare `\r` (not followed by `\n`) returns to column 0 of the active line so
 *   the next non-empty text replaces it in place (e.g. `tqdm` progress bars).
 * - A trailing bare `\r` keeps the current visible line until overwritten by
 *   subsequent text or committed by `\n`.
 */
export interface TerminalLogState {
  lines: string[];
  lineOpen: boolean;
  replaceOnNextWrite: boolean;
}

export function createTerminalLogState(): TerminalLogState {
  return {
    lines: [],
    lineOpen: false,
    replaceOnNextWrite: false,
  };
}

export function appendTerminalOutput(
  state: TerminalLogState,
  chunk: string,
  maxLines?: number,
): TerminalLogState {
  if (chunk.length === 0) {
    return state;
  }

  const lines = [...state.lines];
  let lineOpen = state.lineOpen;
  let replaceOnNextWrite = state.replaceOnNextWrite;

  let start = 0;
  for (let i = 0; i <= chunk.length; i++) {
    const ch = i < chunk.length ? chunk[i] : "";
    if (i < chunk.length && ch !== "\r" && ch !== "\n") {
      continue;
    }

    if (i > start) {
      const segment = chunk.slice(start, i);
      if (lineOpen && lines.length > 0) {
        if (replaceOnNextWrite) {
          lines[lines.length - 1] = segment;
        } else {
          lines[lines.length - 1] += segment;
        }
      } else {
        lines.push(segment);
        lineOpen = true;
      }
      replaceOnNextWrite = false;
    }

    if (ch === "\r") {
      replaceOnNextWrite = true;
    } else if (ch === "\n") {
      if (!lineOpen) {
        lines.push("");
      }
      lineOpen = false;
      replaceOnNextWrite = false;
    }

    start = i + 1;
  }

  const bounded =
    maxLines !== undefined && maxLines > 0 && lines.length > maxLines
      ? lines.slice(-maxLines)
      : lines;

  return {
    lines: bounded,
    lineOpen,
    replaceOnNextWrite,
  };
}

export function normalizeTerminalOutput(raw: string): string {
  return appendTerminalOutput(createTerminalLogState(), raw).lines.join("\n");
}

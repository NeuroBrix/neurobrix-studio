import { describe, expect, it } from "vitest";
import {
  appendTerminalOutput,
  createTerminalLogState,
  normalizeTerminalOutput,
} from "./terminal-output.js";

describe("terminal-output", () => {
  it("replaces a single line across multiple bare carriage returns (tqdm progress)", () => {
    const raw =
      "0%|          | 0.00/14.8G [00:00<?, ?B/s]\r" +
      "15%|█▌        | 2.22/14.8G [00:05<00:28, 440MB/s]\r" +
      "100%|██████████| 14.8G/14.8G [00:33<00:00, 448MB/s]";

    expect(normalizeTerminalOutput(raw)).toBe(
      "100%|██████████| 14.8G/14.8G [00:33<00:00, 448MB/s]",
    );
  });

  it("preserves Windows CRLF newlines while collapsing bare carriage returns", () => {
    const raw =
      "Downloading model...\r\n" +
      "0%| | 0.00/14.8G\r50%|█████| 7.40/14.8G\r100%|██████████| 14.8G/14.8G\r\n" +
      "Done.\r\n";

    expect(normalizeTerminalOutput(raw)).toBe(
      "Downloading model...\n100%|██████████| 14.8G/14.8G\nDone.",
    );
  });

  it("streams chunks with trailing bare CR across chunk boundaries without duplicating lines", () => {
    let state = createTerminalLogState();
    state = appendTerminalOutput(state, "0%| | 0.00/14.8G\r");
    expect(state.lines).toEqual(["0%| | 0.00/14.8G"]);

    state = appendTerminalOutput(state, "50%|█████ | 7.4G/14.8G\r");
    expect(state.lines).toEqual(["50%|█████ | 7.4G/14.8G"]);

    state = appendTerminalOutput(state, "100%|██████████| 14.8G/14.8G\nDone.\n");
    expect(state.lines).toEqual(["100%|██████████| 14.8G/14.8G", "Done."]);
  });

  it("streams tqdm chunks with leading bare CR across chunk boundaries", () => {
    let state = createTerminalLogState();
    state = appendTerminalOutput(state, "Downloading Qwen3...\n");
    expect(state.lines).toEqual(["Downloading Qwen3..."]);

    state = appendTerminalOutput(state, "\r  0%|          | 0.00/14.8G");
    expect(state.lines).toEqual(["Downloading Qwen3...", "  0%|          | 0.00/14.8G"]);

    state = appendTerminalOutput(state, "\r 50%|█████     | 7.40/14.8G");
    expect(state.lines).toEqual(["Downloading Qwen3...", " 50%|█████     | 7.40/14.8G"]);

    state = appendTerminalOutput(state, "\r100%|██████████| 14.8G/14.8G\n");
    expect(state.lines).toEqual(["Downloading Qwen3...", "100%|██████████| 14.8G/14.8G"]);

    state = appendTerminalOutput(state, "Verified.\n");
    expect(state.lines).toEqual([
      "Downloading Qwen3...",
      "100%|██████████| 14.8G/14.8G",
      "Verified.",
    ]);
  });

  it("handles CRLF split across chunk boundaries and preserves blank lines", () => {
    let state = createTerminalLogState();
    state = appendTerminalOutput(state, "line1\r");
    state = appendTerminalOutput(state, "\n\r\nline2\n");
    expect(state.lines).toEqual(["line1", "", "line2"]);
  });

  it("joins partial chunks on the same line when no CR or LF separates them", () => {
    let state = createTerminalLogState();
    state = appendTerminalOutput(state, "Downloading ");
    state = appendTerminalOutput(state, "model.nbx\n");
    expect(state.lines).toEqual(["Downloading model.nbx"]);
  });

  it("respects maxLines cap while keeping the active line replaceable", () => {
    let state = createTerminalLogState();
    state = appendTerminalOutput(state, "a\nb\nc\n0%\r", 2);
    expect(state.lines).toEqual(["c", "0%"]);

    state = appendTerminalOutput(state, "100%\n", 2);
    expect(state.lines).toEqual(["c", "100%"]);
  });
});

import { expect, test } from "vitest";
import { render } from "vitest-browser-svelte";
import CompactionNote from "./compaction-note.svelte";

test("the engine's compaction is one discreet line, its summary readable on demand", async () => {
  const screen = await render(CompactionNote, {
    compaction: {
      compactedMessages: 2,
      summary: "France: Paris.",
      header: "[Compacted:]",
      replaces: 3,
      messages: [{ role: "user", content: "ENGINE HEAD" }],
    },
  });
  await expect.element(screen.getByRole("note")).toBeVisible();
  await expect.element(screen.getByText(/Earlier messages were summarised/)).toBeVisible();
  await expect.element(screen.getByText("France: Paris.")).not.toBeVisible();
  await screen.getByText(/Earlier messages were summarised/).click();
  await expect.element(screen.getByText("France: Paris.")).toBeVisible();
  expect(screen.container.textContent).not.toContain("ENGINE HEAD");
});

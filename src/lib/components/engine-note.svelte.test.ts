import { expect, test } from "vitest";
import { render } from "vitest-browser-svelte";
import EngineNote from "./engine-note.svelte";

test("what the engine did is one discreet line, its own words readable on demand", async () => {
  const screen = await render(EngineNote, {
    label: "Earlier messages were summarised to keep the conversation going.",
    detail: "France: Paris.",
  });
  await expect.element(screen.getByRole("note")).toBeVisible();
  await expect.element(screen.getByText("France: Paris.")).not.toBeVisible();
  await screen.getByText(/Earlier messages were summarised/).click();
  await expect.element(screen.getByText("France: Paris.")).toBeVisible();
});

test("a line with nothing behind it is plain text", async () => {
  const screen = await render(EngineNote, {
    label: "This answer stopped at the end of the context.",
  });
  await expect
    .element(screen.getByRole("note"))
    .toHaveTextContent("This answer stopped at the end of the context.");
  expect(screen.container.querySelector("details")).toBeNull();
});

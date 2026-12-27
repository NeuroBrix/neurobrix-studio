import { expect, test, vi } from "vitest";
import { userEvent } from "vitest/browser";
import { render } from "vitest-browser-svelte";
import CodeAccessModal from "./code-access-modal.svelte";

const REQUEST = { prompt: "Fix the failing test", workingDir: "/tmp/demo-project" };

test("shows the task and its folder, and starts only once an answer is picked", async () => {
  const onaccept = vi.fn();
  const screen = await render(CodeAccessModal, { request: REQUEST, onaccept, oncancel: vi.fn() });

  await expect.element(screen.getByText(REQUEST.prompt)).toBeVisible();
  await expect.element(screen.getByText(REQUEST.workingDir)).toBeVisible();
  const run = screen.getByRole("button", { name: "Run the task" });
  await expect.element(run).toBeDisabled();
  for (const radio of screen.getByRole("radio").elements()) {
    expect((radio as HTMLInputElement).checked).toBe(false);
  }

  await screen.getByRole("radio", { name: /^Write files It/ }).click();
  await run.click();
  expect(onaccept).toHaveBeenCalledExactlyOnceWith("edits");
});

test("Escape closes the question without an answer", async () => {
  const onaccept = vi.fn();
  const oncancel = vi.fn();
  const screen = await render(CodeAccessModal, { request: REQUEST, onaccept, oncancel });
  await expect.element(screen.getByRole("dialog")).toBeVisible();
  await userEvent.keyboard("{Escape}");
  expect(oncancel).toHaveBeenCalledTimes(1);
  expect(onaccept).not.toHaveBeenCalled();
});

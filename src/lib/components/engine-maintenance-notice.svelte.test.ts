import { expect, test, vi } from "vitest";
import { render } from "vitest-browser-svelte";
import EngineMaintenanceNotice from "./engine-maintenance-notice.svelte";

test("progress is announced as busy and cannot be dismissed", async () => {
  const screen = await render(EngineMaintenanceNotice, {
    notice: { phase: "updating" },
    dismiss: () => {},
  });
  await expect.element(screen.getByRole("status")).toHaveAttribute("aria-busy", "true");
  expect(screen.container.querySelector("button")).toBeNull();
});

test("the engine's setup step is shown as busy progress with its own text", async () => {
  const screen = await render(EngineMaintenanceNotice, {
    notice: { phase: "settingUp" },
    dismiss: () => {},
  });
  await expect.element(screen.getByRole("status")).toHaveAttribute("aria-busy", "true");
  await expect.element(screen.getByText(/neurobrix setup/)).toBeVisible();
  expect(screen.container.querySelector("button")).toBeNull();
});

test("a failure is an alert with its diagnostics and can be dismissed", async () => {
  const dismiss = vi.fn();
  const screen = await render(EngineMaintenanceNotice, {
    notice: { phase: "failed", message: "pip could not install the engine.", diagnostics: "boom" },
    dismiss,
  });
  await expect.element(screen.getByRole("alert")).toBeVisible();
  await expect.element(screen.getByText("boom")).toBeVisible();
  await screen.getByRole("button").click();
  expect(dismiss).toHaveBeenCalledOnce();
});

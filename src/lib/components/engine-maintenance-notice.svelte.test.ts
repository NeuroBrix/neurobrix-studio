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
  expect(screen.container.querySelector("details")).toBeNull();
  await screen.getByRole("button").click();
  expect(dismiss).toHaveBeenCalledOnce();
});

test("a failure with a longer fullLog shows the concise tail error first and lets the user expand the full log", async () => {
  const fullLog =
    "Looking in indexes: https://pypi.org/simple\nRequirement already satisfied: torch\n\n--- stderr ---\nOSError: [WinError 126] vc_redist.x64.exe missing";
  const screen = await render(EngineMaintenanceNotice, {
    notice: {
      phase: "failed",
      message: "The engine was installed, but its setup (neurobrix setup) failed.",
      diagnostics: "OSError: [WinError 126] vc_redist.x64.exe missing",
      fullLog,
    },
    dismiss: () => {},
  });

  await expect.element(screen.getByRole("alert")).toBeVisible();
  await expect
    .element(screen.getByText("OSError: [WinError 126] vc_redist.x64.exe missing"))
    .toBeVisible();

  const details = screen.container.querySelector("details");
  expect(details).not.toBeNull();
  expect(details?.open).toBe(false);

  await screen.getByText("Show full log").click();
  expect(details?.open).toBe(true);
  await expect.element(screen.getByText(/Looking in indexes/)).toBeVisible();
});

test("full-log toggle is omitted when fullLog matches diagnostics", async () => {
  const screen = await render(EngineMaintenanceNotice, {
    notice: {
      phase: "failed",
      message: "pip could not install the engine.",
      diagnostics: "short error",
      fullLog: "short error",
    },
    dismiss: () => {},
  });
  await expect.element(screen.getByText("short error")).toBeVisible();
  expect(screen.container.querySelector("details")).toBeNull();
});

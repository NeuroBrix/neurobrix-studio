import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { render } from "vitest-browser-svelte";
import { i18n } from "#lib/i18n/index.svelte.js";
import SettingsOutputFolder from "./settings-output-folder.svelte";

const DEFAULT_FOLDER = "/home/someone/Downloads/NeuroBrix Studio";
const PICKED = "/media/disk/renders";

const check = vi.fn<(folder: string) => unknown>();
const pick = vi.fn<(options: unknown) => unknown>();

beforeEach(() => {
  i18n.setLocale("en");
  check.mockReset();
  pick.mockReset();
  check.mockImplementation((folder) => (folder === "" ? DEFAULT_FOLDER : folder));
  vi.stubGlobal("isTauri", true);
  mockIPC((command, payload) => {
    const args = payload as Record<string, unknown>;
    if (command === "output_folder_check") return check(args.folder as string);
    if (command === "plugin:dialog|open") return pick(args.options);
    throw new Error(`Unexpected native command: ${command}`);
  });
});

afterEach(() => {
  clearMocks();
  vi.unstubAllGlobals();
});

test("the field shows the default folder the native side resolved, and reset is off", async () => {
  const onChange = vi.fn(async () => {});
  const screen = await render(SettingsOutputFolder, { folder: "", onChange });
  await expect.element(screen.getByRole("textbox")).toHaveValue(DEFAULT_FOLDER);
  await expect.element(screen.getByText("(default)")).toBeVisible();
  await expect.element(screen.getByRole("button", { name: "Reset to default" })).toBeDisabled();
  expect(check).toHaveBeenCalledWith("");
});

test("a chosen folder is checked by the native side, then stored", async () => {
  pick.mockReturnValue(PICKED);
  const onChange = vi.fn(async () => {});
  const screen = await render(SettingsOutputFolder, { folder: "", onChange });
  await expect.element(screen.getByRole("textbox")).toHaveValue(DEFAULT_FOLDER);
  await screen.getByRole("button", { name: "Choose another folder" }).click();
  await vi.waitFor(() => expect(onChange).toHaveBeenCalledExactlyOnceWith(PICKED));
  expect(pick).toHaveBeenCalledWith(
    expect.objectContaining({ directory: true, multiple: false, defaultPath: DEFAULT_FOLDER }),
  );
  expect(check).toHaveBeenCalledWith(PICKED);
});

test("a folder that cannot be written is refused with the native words and not stored", async () => {
  const refusal = `The output folder is not writable: ${PICKED}: Permission denied (os error 13)`;
  pick.mockReturnValue(PICKED);
  check.mockImplementation((folder) => {
    if (folder === PICKED) throw refusal;
    return DEFAULT_FOLDER;
  });
  const onChange = vi.fn(async () => {});
  const screen = await render(SettingsOutputFolder, { folder: "", onChange });
  await screen.getByRole("button", { name: "Choose another folder" }).click();
  await expect.element(screen.getByRole("alert")).toHaveTextContent(refusal);
  expect(onChange).not.toHaveBeenCalled();
  await expect.element(screen.getByRole("textbox")).toHaveValue(DEFAULT_FOLDER);
});

test("a cancelled picker changes nothing", async () => {
  pick.mockReturnValue(null);
  const onChange = vi.fn(async () => {});
  const screen = await render(SettingsOutputFolder, { folder: "", onChange });
  await screen.getByRole("button", { name: "Choose another folder" }).click();
  await vi.waitFor(() => expect(pick).toHaveBeenCalledOnce());
  expect(onChange).not.toHaveBeenCalled();
  expect(check).not.toHaveBeenCalledWith(null);
});

test("a chosen folder is shown, and reset stores the default again", async () => {
  const onChange = vi.fn(async () => {});
  const screen = await render(SettingsOutputFolder, { folder: PICKED, onChange });
  await expect.element(screen.getByRole("textbox")).toHaveValue(PICKED);
  expect(screen.container.textContent).not.toContain("(default)");
  await screen.getByRole("button", { name: "Reset to default" }).click();
  await vi.waitFor(() => expect(onChange).toHaveBeenCalledExactlyOnceWith(""));
});

test("a stored folder that is gone or read-only is reported verbatim", async () => {
  const refusal = `The output folder cannot be created: ${PICKED}: Read-only file system (os error 30)`;
  check.mockImplementation(() => {
    throw refusal;
  });
  const screen = await render(SettingsOutputFolder, { folder: PICKED, onChange: async () => {} });
  await expect.element(screen.getByRole("alert")).toHaveTextContent(refusal);
});

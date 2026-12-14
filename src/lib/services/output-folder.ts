import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import * as v from "valibot";

const folderSchema = v.pipe(v.string(), v.minLength(1));

/** A native rejection (a plain string from a command) as an Error carrying its own words. */
function nativeError(cause: unknown): Error {
  return cause instanceof Error ? cause : new Error(String(cause), { cause });
}

/**
 * The folder generated images and speech are saved in for `folder` (empty = the default,
 * `NeuroBrix Studio` in the Downloads folder). The native side creates it and proves it
 * writable; a folder that cannot be created or written is refused with its reason.
 */
export async function checkOutputFolder(folder: string): Promise<string> {
  let response: unknown;
  try {
    response = await invoke<unknown>("output_folder_check", { folder });
  } catch (cause: unknown) {
    throw nativeError(cause);
  }
  const resolved = v.safeParse(folderSchema, response);
  if (!resolved.success) {
    throw new Error(`Invalid output folder from Studio: ${v.summarize(resolved.issues)}.`);
  }
  return resolved.output;
}

/** Ask the person for a folder (the OS folder picker); null when they cancel. */
export async function chooseOutputFolder(startAt: string | null): Promise<string | null> {
  try {
    const picked = await open({
      directory: true,
      multiple: false,
      ...(startAt ? { defaultPath: startAt } : {}),
    });
    return typeof picked === "string" && picked.length > 0 ? picked : null;
  } catch (cause: unknown) {
    throw nativeError(cause);
  }
}

/** Reveal a saved file in the OS file manager. */
export async function showInFolder(path: string): Promise<void> {
  try {
    await revealItemInDir(path);
  } catch (cause: unknown) {
    throw nativeError(cause);
  }
}

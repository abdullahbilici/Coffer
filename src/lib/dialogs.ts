import { open, save } from "@tauri-apps/plugin-dialog";
import { today } from "./dates";

/** Native folder picker; `null` when cancelled. */
export async function chooseFolder(defaultPath: string | null): Promise<string | null> {
  return open({ directory: true, defaultPath: defaultPath ?? undefined });
}

/** Native picker for a `.coffer` backup; `null` when cancelled. */
export async function chooseBackupFile(): Promise<string | null> {
  return open({ filters: [{ name: "Coffer backup", extensions: ["coffer"] }] });
}

/** Where to write a masked export; `null` when cancelled. */
export async function chooseMaskedExport(): Promise<string | null> {
  return save({
    defaultPath: `Coffer ${today()} masked.json`,
    filters: [{ name: "Masked Coffer export", extensions: ["json"] }],
  });
}

/** Native picker for an edited masked export; `null` when cancelled. */
export async function chooseMaskedFile(): Promise<string | null> {
  return open({ filters: [{ name: "Masked Coffer export", extensions: ["json"] }] });
}

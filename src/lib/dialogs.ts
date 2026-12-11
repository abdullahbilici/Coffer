import { open } from "@tauri-apps/plugin-dialog";

/** Native folder picker; `null` when cancelled. */
export async function chooseFolder(defaultPath: string | null): Promise<string | null> {
  return open({ directory: true, defaultPath: defaultPath ?? undefined });
}

/** Native picker for a `.coffer` backup, opening in `dir` if given; `null` when cancelled. */
export async function chooseBackupFile(dir: string | null = null): Promise<string | null> {
  return open({
    defaultPath: dir ?? undefined,
    filters: [{ name: "Coffer backup", extensions: ["coffer"] }],
  });
}

/** Where this build writes backups inside the chosen folder: debug builds use `Dev/`. */
export const backupFilesIn = (dir: string | null): string | null =>
  dir && import.meta.env.DEV ? `${dir}/Dev` : dir;

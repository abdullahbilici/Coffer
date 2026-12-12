/**
 * A secret handle as the change log and MCP results write it: `[s41]` (one stored secret),
 * `[n12.0]` (note 12, secret 0), `[p3.0]` (project overview), `[t4.0]` (todo), `[n12]` (a whole
 * secure note). Mirrors `handles.rs`. Backticks around one go too.
 */
const HANDLE = /`?\[([npt]\d+(?:\.\d+)?|s\d+)\]`?/g;

/**
 * Text as markup: every handle becomes a `` `!k!` `` secret marker, so `Markdown` renders it
 * as a masked chip. `handles[k]` is what to reveal for marker k.
 */
export function withSecretChips(text: string): { source: string; handles: string[] } {
  const handles: string[] = [];
  const source = text.replace(HANDLE, (_, handle: string) => {
    let index = handles.indexOf(handle);
    if (index < 0) index = handles.push(handle) - 1;
    return `\`!${index}!\``;
  });
  return { source, handles };
}

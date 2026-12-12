/** Where a `coffer://` link points (mirrors `links.rs`). */
export type LinkTarget =
  /** `secret`: a filled secret to point out; `empty`: an empty one to open for filling. */
  | { kind: "item"; id: number; secret: number | null; empty?: number }
  | { kind: "project"; id: number }
  | { kind: "folder"; id: number }
  | { kind: "todo"; id: number };

const SCHEME = "coffer://";

/**
 * `coffer://note/12`, `project/3`, `folder/7` or `secret/n12.0` (`n12` a whole secure note,
 * `p3.0` an overview's, `t4.0` a todo's); `null` for anything else.
 */
export function linkTarget(url: string): LinkTarget | null {
  if (!url.startsWith(SCHEME)) return null;
  const [kind, target, ...rest] = url.slice(SCHEME.length).split("/");
  if (rest.length > 0 || target === undefined) return null;
  const number = (text: string) => (/^\d+$/.test(text) ? Number(text) : null);
  if (kind === "note" || kind === "project" || kind === "folder") {
    const id = number(target);
    if (id === null) return null;
    return kind === "note" ? { kind: "item", id, secret: null } : { kind, id };
  }
  if (kind === "empty") {
    const empty = /^([npt])(\d+)\.(\d+)$/.exec(target);
    if (!empty) return null;
    const [, letter, idText, indexText] = empty;
    const id = Number(idText);
    if (letter === "n") return { kind: "item", id, secret: null, empty: Number(indexText) };
    return letter === "p" ? { kind: "project", id } : { kind: "todo", id };
  }
  if (kind !== "secret") return null;
  const match = /^([npt])(\d+)(?:\.(\d+))?$/.exec(target);
  if (!match) return null;
  const [, letter, idText, indexText] = match;
  const id = Number(idText);
  if (letter === "n") {
    return { kind: "item", id, secret: indexText === undefined ? null : Number(indexText) };
  }
  if (indexText === undefined) return null;
  return letter === "p" ? { kind: "project", id } : { kind: "todo", id };
}

/** A secret or note the owner pasted into search, e.g. from an answer that cited it. */
/**
 * A secret or note the owner pasted into search, e.g. from an answer that cited it: a note
 * (`itemId`) with the handle of one of its secrets, or a stored secret (`secretId`, `[s41]`)
 * whose note is found by asking the vault.
 */
export type PastedHandle =
  { itemId: number; handle: string | null } | { secretId: number; handle: string };

/**
 * `n68.0`, `[n68.0]`, `{{s:n68.0:3f9a1c2e}}`, `coffer://secret/n68.0` or `coffer://note/68`
 * (`n12` and `n12.3` for secure notes), and the same forms of a stored secret (`s41`,
 * `[s41]`, `[s42: empty]`, `{{s:s41:…}}`, `coffer://secret/s41`): what it names, with the
 * handle of its secret if it names one. `null` for anything else.
 */
export function pastedHandle(query: string): PastedHandle | null {
  const text = query.trim();
  const stored =
    /^(?:coffer:\/\/secret\/s(\d+)|\[s(\d+)(?:: empty)?\]|\{\{s:s(\d+):[0-9a-f]+\}\}|s(\d+))$/.exec(
      text,
    );
  if (stored) {
    const id = Number(stored[1] ?? stored[2] ?? stored[3] ?? stored[4]);
    return { secretId: id, handle: `s${id}` };
  }
  const link = linkTarget(text);
  if (link) {
    if (link.kind !== "item") return null;
    const handle = /^coffer:\/\/secret\/(n\d+(?:\.\d+)?)$/.exec(text)?.[1] ?? null;
    return { itemId: link.id, handle };
  }
  const bare =
    /^(?:\[(n\d+(?:\.\d+)?)\]|\{\{s:(n\d+(?:\.\d+)?):[0-9a-f]+\}\}|(n\d+(?:\.\d+)?))$/.exec(text);
  const handle = bare && (bare[1] ?? bare[2] ?? bare[3]);
  if (!handle) return null;
  return { itemId: Number(/\d+/.exec(handle)?.[0]), handle };
}

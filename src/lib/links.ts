/** Where a `coffer://` link points (mirrors `links.rs`). */
export type LinkTarget =
  | { kind: "item"; id: number; secret: number | null }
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

import { useMemo } from "react";
import {
  ArrowRight,
  Box,
  Folder,
  ListTodo,
  RotateCcw,
  StickyNote,
  Trash2,
  Wallet,
} from "lucide-react";
import type { LucideIcon } from "lucide-react";
import type { Copy, Run, VaultActions } from "../../app/actions";
import { useHandleChips } from "../../hooks/useHandleChips";
import type { Session } from "../../hooks/useSession";
import {
  api,
  type ChangeEntry,
  type ChangeSnap,
  type ChangeView,
  type TextRef,
  type Tree,
} from "../../lib/api";
import { withSecretChips } from "../../lib/handles";
import { cx } from "../../lib/cx";
import { Button } from "../ui/Button";
import { Breadcrumb, type Crumb } from "./Breadcrumb";
import { Markdown, type MarkdownChips } from "./Markdown";
import styles from "./ChangesView.module.css";

type Props = {
  change: ChangeView;
  tree: Tree;
  session: Session;
  run: Run;
  onCopy: Copy;
  actions: VaultActions;
};

const icons: Record<ChangeEntry["kind"], LucideIcon> = {
  project: Box,
  folder: Folder,
  item: StickyNote,
  todo: ListTodo,
  payment: Wallet,
};

/** A secure note's whole text, as its handle, when the preview shows its content. */
const wholeSecret = (entry: ChangeEntry) =>
  (entry.after ?? entry.before)?.secure && entry.state !== "changed" ? `[n${entry.id}]` : null;

/** Every text a change shows, each turned into markdown whose secrets are chip markers. */
function collect(change: ChangeView) {
  const texts: string[] = [];
  for (const entry of change.entries) {
    texts.push(entry.before?.text ?? "", entry.after?.text ?? "");
    for (const line of entry.lines) texts.push(line.text);
    texts.push(wholeSecret(entry) ?? "");
  }
  for (const move of change.secretMoves) texts.push(move.empty ? "`!!`" : `[${move.handle}]`);
  // One list of handles for the whole change, so every chip of a secret shares its state.
  const { source, handles } = withSecretChips(texts.join("\u0000"));
  const sources = source.split("\u0000");
  return { sources, handles };
}

/** What one change did: added, changed, moved or removed things, every place a link. */
export function ChangePreview({ change, tree, session, run, onCopy, actions }: Props) {
  const { sources, handles } = useMemo(() => collect(change), [change]);
  const chips = useHandleChips(handles, session, run, onCopy, (handle) =>
    api.revealChangeSecret(change.id, handle),
  );
  let next = 0;
  const take = () => sources[next++] ?? "";

  const exists = (kind: ChangeEntry["kind"] | TextRef["kind"], id: number) => {
    switch (kind) {
      case "project":
        return tree.projects.some((p) => p.id === id);
      case "folder":
        return tree.folders.some((f) => f.id === id);
      case "item":
        return tree.items.some((i) => i.id === id);
      case "todo":
        return tree.todos.some((t) => t.id === id);
      case "payment":
        return tree.payments.some((p) => p.id === id);
    }
  };

  const open = (kind: ChangeEntry["kind"] | TextRef["kind"], id: number) => {
    if (!exists(kind, id)) return undefined;
    switch (kind) {
      case "project":
        return () => actions.selectProject(id);
      case "folder":
        return () => actions.selectFolder(id);
      case "item":
        return () => {
          const item = tree.items.find((i) => i.id === id);
          if (item) actions.openItem(item);
        };
      case "todo":
        return actions.selectTodos;
      case "payment":
        return actions.selectPayments;
    }
  };

  const crumbs = (snap: ChangeSnap): Crumb[] =>
    snap.place.map((step) => ({
      key: `${step.kind}:${step.id}`,
      label: step.name,
      onClick: open(step.kind, step.id),
    }));

  const samePlace = (a: ChangeSnap, b: ChangeSnap) =>
    a.place.map((s) => `${s.kind}:${s.id}`).join("/") ===
    b.place.map((s) => `${s.kind}:${s.id}`).join("/");

  const restore = () => void actions.undoChange(change.id, false);
  const undone = change.undoneBy !== null;

  return (
    <div className={styles.details}>
      {change.entries.map((entry) => {
        const Icon = icons[entry.kind];
        const before = take();
        const after = take();
        const lines = entry.lines.map((line) => ({ ...line, source: take() }));
        const whole = take();
        const go = open(entry.kind, entry.id);
        const snap = entry.after ?? entry.before;
        const moved = entry.before && entry.after && !samePlace(entry.before, entry.after);
        return (
          <div key={`${entry.kind}:${entry.id}`} className={styles.entry}>
            <div className={styles.entryHead}>
              <Icon size={14} strokeWidth={1.75} />
              {go ? (
                <button type="button" className={styles.entryLink} onClick={go}>
                  {entry.title}
                </button>
              ) : (
                <span className={styles.entryTitle}>{entry.title}</span>
              )}
              {entry.state !== "changed" && (
                <span className={styles.badge}>
                  {entry.state === "created" ? "New" : "Removed"}
                </span>
              )}
            </div>

            {moved && entry.before && entry.after ? (
              <div className={styles.move}>
                <Breadcrumb crumbs={crumbs(entry.before)} variant="inline" />
                <ArrowRight size={12} strokeWidth={1.75} />
                <Breadcrumb crumbs={crumbs(entry.after)} variant="inline" />
              </div>
            ) : (
              snap && snap.place.length > 0 && <Breadcrumb crumbs={crumbs(snap)} variant="inline" />
            )}

            {entry.fields.map((field) => (
              <div key={field.label} className={styles.field}>
                <span className={styles.fieldLabel}>{field.label}</span>
                {field.before !== null && (
                  <span className={styles.before}>{field.before || "Empty"}</span>
                )}
                {field.before !== null && field.after !== null && (
                  <ArrowRight size={12} strokeWidth={1.75} />
                )}
                {field.after !== null && <span>{field.after || "Empty"}</span>}
              </div>
            ))}

            {entry.state === "changed" && lines.length > 0 && (
              <div className={styles.diff}>
                {lines.map((line, i) =>
                  line.op === "gap" ? (
                    <div key={i} className={cx(styles.line, styles.gap)}>
                      …
                    </div>
                  ) : (
                    <div key={i} className={cx(styles.line, styles[line.op])}>
                      <Prose source={line.source || " "} chips={chips} />
                    </div>
                  ),
                )}
              </div>
            )}

            {entry.state === "created" && after.trim() && (
              <div className={styles.content}>
                <Prose source={after} chips={chips} />
              </div>
            )}
            {entry.state === "changed" && moved && lines.length === 0 && after.trim() && (
              <div className={styles.content}>
                <Prose source={after} chips={chips} />
              </div>
            )}
            {entry.state === "removed" && (
              <>
                {before.trim() && (
                  <div className={cx(styles.content, styles.removed)}>
                    <Prose source={before} chips={chips} />
                  </div>
                )}
                {!undone && (
                  <div className={styles.entryActions}>
                    {change.inTrash && (
                      <Button size="sm" variant="ghost" icon={Trash2} onClick={actions.selectTrash}>
                        Trash
                      </Button>
                    )}
                    <Button size="sm" variant="secondary" icon={RotateCcw} onClick={restore}>
                      Restore
                    </Button>
                  </div>
                )}
              </>
            )}
            {whole && (
              <div className={styles.content}>
                <Prose source={whole} chips={chips} />
              </div>
            )}
          </div>
        );
      })}

      {change.secretMoves.map((move) => {
        const chip = take();
        const link = (ref: TextRef) => {
          const go = open(ref.kind, ref.id);
          return go ? (
            <button type="button" className={styles.entryLink} onClick={go}>
              {ref.title}
            </button>
          ) : (
            <span className={styles.entryTitle}>{ref.title}</span>
          );
        };
        return (
          <div key={move.handle} className={styles.secretMove}>
            <Prose source={chip} chips={chips} />
            {link(move.from)}
            <ArrowRight size={12} strokeWidth={1.75} />
            {link(move.to)}
          </div>
        );
      })}
    </div>
  );
}

function Prose({ source, chips }: { source: string; chips: MarkdownChips }) {
  return <Markdown source={source} chips={chips} size="md" />;
}

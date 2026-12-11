import { useEffect, useState } from "react";
import { ChevronRight, History, RotateCcw, Trash2 } from "lucide-react";
import type { Copy, Run, VaultActions } from "../../app/actions";
import type { Session } from "../../hooks/useSession";
import { api, type ChangeView, type Tree } from "../../lib/api";
import { cx } from "../../lib/cx";
import { Button } from "../ui/Button";
import { CONFIRM_DELETE } from "../ui/Menu";
import { ChangePreview } from "./ChangePreview";
import entryStyles from "./EntryList.module.css";
import styles from "./ChangesView.module.css";
import viewStyles from "./View.module.css";

type Props = {
  tree: Tree;
  session: Session;
  run: Run;
  onCopy: Copy;
  actions: VaultActions;
  /** The Trash: only deletes still in effect, to restore or let go. */
  trash?: boolean;
  /** The newest change shown here, so the sidebar counts only newer ones. */
  onSeen?: (id: number) => void;
};

const timeFormat = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit" });
const dayFormat = new Intl.DateTimeFormat("en-GB", {
  weekday: "long",
  day: "numeric",
  month: "long",
});

/** What `coffer --mcp` changed, newest first by day, each with its diff and one-click undo. */
export function ChangesView({ tree, session, run, onCopy, actions, trash = false, onSeen }: Props) {
  const [changes, setChanges] = useState<ChangeView[] | null>(null);
  const [open, setOpen] = useState<ReadonlySet<number>>(() => new Set());
  // Previews stay mounted once opened, so closing animates instead of vanishing.
  const [mounted, setMounted] = useState<ReadonlySet<number>>(() => new Set());
  const [confirming, setConfirming] = useState<string | null>(null);
  const newest = tree.changes.ids[0] ?? 0;
  const version = `${tree.changes.ids.join(",")}:${tree.changes.trash}`;

  useEffect(() => {
    let live = true;
    void run(async () => {
      const list = await api.listChanges();
      if (live) setChanges(list);
    });
    return () => {
      live = false;
    };
  }, [run, version]);

  useEffect(() => {
    if (!trash && newest > 0) onSeen?.(newest);
  }, [trash, newest, onSeen]);

  const shown = (changes ?? []).filter((c) => !trash || c.inTrash);
  const days = new Map<string, ChangeView[]>();
  for (const change of shown) {
    const day = dayFormat.format(new Date(change.at));
    days.set(day, [...(days.get(day) ?? []), change]);
  }

  const toggle = (id: number) => {
    setMounted((m) => new Set(m).add(id));
    setOpen((o) => {
      const next = new Set(o);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  };

  /** Runs `then` on a second click of the same button; the first arms it. */
  const confirmed = (key: string, then: () => void) => {
    if (confirming === key) {
      setConfirming(null);
      then();
    } else {
      setConfirming(key);
    }
  };

  const title = trash ? "Trash" : "Changes";
  const Icon = trash ? Trash2 : History;

  return (
    <div className={viewStyles.view}>
      <div className={viewStyles.dragbar} data-tauri-drag-region />
      <div className={viewStyles.inner}>
        <header className={viewStyles.header}>
          <div>
            <div className={viewStyles.eyebrow}>
              <Icon size={14} strokeWidth={1.75} />
              {shown.length} {shown.length === 1 ? "change" : "changes"}
            </div>
            <h1 className={viewStyles.title}>{title}</h1>
          </div>
          {shown.length > 0 && (
            <div className={viewStyles.actions}>
              <Button
                size="sm"
                variant={confirming === "all" ? "danger" : "ghost"}
                icon={Trash2}
                onMouseLeave={() => setConfirming(null)}
                onClick={() =>
                  confirmed(
                    "all",
                    () => void (trash ? actions.emptyTrash() : actions.clearChanges()),
                  )
                }
              >
                {confirming === "all" ? CONFIRM_DELETE : trash ? "Empty Trash" : "Clear history"}
              </Button>
            </div>
          )}
        </header>

        {changes !== null && shown.length === 0 && <p className={entryStyles.empty}>Empty</p>}
        {[...days].map(([day, list]) => (
          <section key={day} className={styles.day}>
            <h2 className={styles.dayTitle}>{day}</h2>
            <div className={entryStyles.list}>
              {list.map((change) => {
                const undone = change.undoneBy !== null;
                const expanded = open.has(change.id);
                const undoKey = `undo:${change.id}`;
                const forgetKey = `forget:${change.id}`;
                return (
                  <div key={change.id} className={cx(styles.change, undone && styles.undone)}>
                    <div
                      className={cx(entryStyles.row, styles.head)}
                      onClick={() => toggle(change.id)}
                    >
                      <ChevronRight
                        size={14}
                        strokeWidth={1.75}
                        className={cx(styles.chevron, expanded && styles.chevronOpen)}
                      />
                      <div className={entryStyles.text}>
                        <span className={styles.summary}>{change.summary}</span>
                        <span className={entryStyles.location}>
                          {[
                            `c${change.id}`,
                            timeFormat.format(new Date(change.at)),
                            change.client,
                            undone ? `undone by c${change.undoneBy}` : null,
                          ]
                            .filter(Boolean)
                            .join(" · ")}
                        </span>
                      </div>
                      <span className={styles.buttons} onClick={(e) => e.stopPropagation()}>
                        {!undone && (
                          <Button
                            size="sm"
                            variant={confirming === undoKey ? "primary" : "secondary"}
                            icon={RotateCcw}
                            onMouseLeave={() => confirming === undoKey && setConfirming(null)}
                            onClick={() =>
                              change.drifted
                                ? confirmed(undoKey, () => void actions.undoChange(change.id, true))
                                : void actions.undoChange(change.id, false)
                            }
                          >
                            {confirming === undoKey
                              ? "Confirm"
                              : change.drifted
                                ? `${trash ? "Restore" : "Undo"} anyway`
                                : trash
                                  ? "Restore"
                                  : "Undo"}
                          </Button>
                        )}
                        {trash && (
                          <Button
                            size="sm"
                            variant={confirming === forgetKey ? "danger" : "ghost"}
                            icon={Trash2}
                            onMouseLeave={() => confirming === forgetKey && setConfirming(null)}
                            onClick={() =>
                              confirmed(forgetKey, () => void actions.forgetChange(change.id))
                            }
                          >
                            {confirming === forgetKey ? CONFIRM_DELETE : "Delete now"}
                          </Button>
                        )}
                      </span>
                    </div>
                    <div className={cx(styles.expander, expanded && styles.expanderOpen)}>
                      <div className={styles.expanderInner}>
                        {mounted.has(change.id) && (
                          <ChangePreview
                            change={change}
                            tree={tree}
                            session={session}
                            run={run}
                            onCopy={onCopy}
                            actions={actions}
                          />
                        )}
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          </section>
        ))}
      </div>
    </div>
  );
}

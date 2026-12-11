import { useState } from "react";
import { Box, ListTodo, LockKeyholeOpen, type LucideIcon } from "lucide-react";
import type { Run, VaultActions } from "../../app/actions";
import type { Session } from "../../hooks/useSession";
import { api, type EmptySecret, type Tree } from "../../lib/api";
import { cx } from "../../lib/cx";
import { fillEmptySecret, isSecretValue } from "../../lib/markup";
import { motion } from "../../lib/motion";
import { pathLabel } from "../../lib/tree";
import { Collapse } from "../ui/Collapse";
import { itemIcon } from "../itemIcon";
import entryStyles from "./EntryList.module.css";
import styles from "./EmptySecretsView.module.css";
import viewStyles from "./View.module.css";

type Props = {
  tree: Tree;
  session: Session;
  run: Run;
  actions: VaultActions;
};

type Row = {
  key: string;
  empty: EmptySecret;
  icon: LucideIcon;
  path: string;
  open: () => void;
  /** The place's whole text as stored, secrets written out. */
  read: () => Promise<string>;
  save: (text: string) => Promise<void>;
};

const rowKey = (e: EmptySecret) => `${e.place}:${e.id}:${e.index}`;

/**
 * Every empty secret (`` `!!` ``) in notes, overviews and todos, each with a field to paste its
 * value into. A filled row closes and leaves the list.
 */
export function EmptySecretsView({ tree, session, run, actions }: Props) {
  const [leaving, setLeaving] = useState<ReadonlySet<string>>(() => new Set());

  const rows = tree.emptySecrets.flatMap((empty): Row[] => {
    const key = rowKey(empty);
    switch (empty.place) {
      case "item": {
        const item = tree.items.find((i) => i.id === empty.id);
        if (!item) return [];
        return [
          {
            key,
            empty,
            icon: itemIcon(item),
            path: `${pathLabel(tree, item.projectId, item.folderId)} / ${item.title}`,
            open: () => actions.openItem(item),
            read: async () => {
              const { body } = await api.getItem(item.id);
              return item.hasSecrets ? api.revealItem(item.id) : (body ?? "");
            },
            save: (text) => actions.saveNoteBody(item, text),
          },
        ];
      }
      case "project": {
        const project = tree.projects.find((p) => p.id === empty.id);
        if (!project) return [];
        return [
          {
            key,
            empty,
            icon: Box,
            path: project.name,
            open: () => actions.selectProject(project.id),
            read: async () => {
              const { readme, hasSecrets } = await api.getProject(project.id);
              return hasSecrets ? api.revealProjectReadme(project.id) : readme;
            },
            save: (text) => actions.saveOverview(project.id, text),
          },
        ];
      }
      case "todo": {
        const todo = tree.todos.find((t) => t.id === empty.id);
        if (!todo) return [];
        return [
          {
            key,
            empty,
            icon: ListTodo,
            path: `Todos / ${todo.title}`,
            open: actions.selectTodos,
            read: async () => (todo.hasSecrets ? api.revealTodo(todo.id) : todo.description),
            save: (text) => actions.saveTodoDescription(todo, text),
          },
        ];
      }
    }
  });

  const fill = (row: Row, value: string) =>
    run(async () => {
      const text = await session.withUnlock(row.read);
      const filled = fillEmptySecret(text, row.empty.index, value);
      if (filled === null) return;
      setLeaving((l) => new Set(l).add(row.key));
      await new Promise((resolve) => setTimeout(resolve, motion().baseMs));
      try {
        await row.save(filled);
      } finally {
        setLeaving((l) => new Set([...l].filter((k) => k !== row.key)));
      }
    });

  return (
    <div className={viewStyles.view}>
      <div className={viewStyles.dragbar} data-tauri-drag-region />
      <div className={viewStyles.inner}>
        <header className={viewStyles.header}>
          <div>
            <div className={viewStyles.eyebrow}>
              <LockKeyholeOpen size={14} strokeWidth={1.75} />
              {rows.length} {rows.length === 1 ? "secret" : "secrets"}
            </div>
            <h1 className={viewStyles.title}>Empty</h1>
          </div>
        </header>

        <div className={cx(entryStyles.list, styles.rows)}>
          {rows.map((row) => (
            <Collapse key={row.key} leaving={leaving.has(row.key)}>
              <div className={cx(entryStyles.row, styles.row)}>
                <span className={entryStyles.iconSlot}>
                  <row.icon size={16} strokeWidth={1.75} />
                </span>
                <div className={entryStyles.text}>
                  <button type="button" className={styles.path} onClick={row.open}>
                    {row.path}
                  </button>
                  {row.empty.label && (
                    <span className={entryStyles.location}>{row.empty.label}</span>
                  )}
                </div>
                <FillField onFill={(value) => fill(row, value)} />
              </div>
            </Collapse>
          ))}
        </div>
      </div>
    </div>
  );
}

/** A password field for one empty secret: Enter saves, Esc clears. */
function FillField({ onFill }: { onFill: (value: string) => Promise<void> }) {
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const invalid = value !== "" && !isSecretValue(value);
  return (
    <input
      className={cx(styles.field, invalid && styles.invalid)}
      type="password"
      aria-label="Secret"
      aria-invalid={invalid}
      autoComplete="off"
      spellCheck={false}
      value={value}
      disabled={busy}
      onChange={(e) => setValue(e.target.value)}
      onKeyDown={(e) => {
        if (e.key === "Escape" && value) {
          e.preventDefault();
          setValue("");
        } else if (e.key === "Enter") {
          e.preventDefault();
          if (busy || !isSecretValue(value)) return;
          setBusy(true);
          void onFill(value).finally(() => setBusy(false));
        }
      }}
    />
  );
}

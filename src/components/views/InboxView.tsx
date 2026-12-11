import { useState } from "react";
import { Box, Check, Folder, Inbox, type LucideIcon } from "lucide-react";
import type { VaultActions } from "../../app/actions";
import type { PinRef, Tree } from "../../lib/api";
import { cx } from "../../lib/cx";
import { motion } from "../../lib/motion";
import { pinKey } from "../../lib/pins";
import { pathLabel } from "../../lib/tree";
import { Button } from "../ui/Button";
import { Collapse } from "../ui/Collapse";
import { IconButton } from "../ui/IconButton";
import { itemIcon } from "../itemIcon";
import entryStyles from "./EntryList.module.css";
import styles from "./InboxView.module.css";
import viewStyles from "./View.module.css";

type Props = {
  tree: Tree;
  actions: VaultActions;
};

type Row = { entry: PinRef; icon: LucideIcon; title: string; where: string; open: () => void };

/**
 * What `coffer --mcp` created, until accepted here or moved. Accepted rows close, then leave
 * the Inbox; the projects, folders and notes stay where they are.
 */
export function InboxView({ tree, actions }: Props) {
  const [leaving, setLeaving] = useState<ReadonlySet<string>>(() => new Set());
  const rows = tree.inbox.flatMap((entry): Row[] => {
    switch (entry.kind) {
      case "project": {
        const project = tree.projects.find((p) => p.id === entry.id);
        if (!project) return [];
        const open = () => actions.selectProject(project.id);
        return [{ entry, icon: Box, title: project.name, where: "Project", open }];
      }
      case "folder": {
        const folder = tree.folders.find((f) => f.id === entry.id);
        if (!folder) return [];
        const where = pathLabel(tree, folder.projectId, folder.parentId);
        const open = () => actions.selectFolder(folder.id);
        return [{ entry, icon: Folder, title: folder.name, where, open }];
      }
      case "item": {
        const item = tree.items.find((i) => i.id === entry.id);
        if (!item) return [];
        const where = pathLabel(tree, item.projectId, item.folderId);
        const open = () => actions.openItem(item);
        return [{ entry, icon: itemIcon(item), title: item.title, where, open }];
      }
    }
  });

  const accept = (entries: PinRef[]) =>
    actions.guard(() => {
      const keys = entries.map(pinKey);
      setLeaving((l) => new Set([...l, ...keys]));
      setTimeout(() => {
        void actions
          .acceptInbox(entries)
          .finally(() => setLeaving((l) => new Set([...l].filter((k) => !keys.includes(k)))));
      }, motion().baseMs);
    });

  return (
    <div className={viewStyles.view}>
      <div className={viewStyles.dragbar} data-tauri-drag-region />
      <div className={viewStyles.inner}>
        <header className={viewStyles.header}>
          <div>
            <div className={viewStyles.eyebrow}>
              <Inbox size={14} strokeWidth={1.75} />
              {rows.length} {rows.length === 1 ? "item" : "items"}
            </div>
            <h1 className={viewStyles.title}>Inbox</h1>
          </div>
          {rows.length > 0 && (
            <div className={viewStyles.actions}>
              <Button size="sm" icon={Check} onClick={() => accept(rows.map((r) => r.entry))}>
                Accept all
              </Button>
            </div>
          )}
        </header>

        {rows.length === 0 ? (
          <p className={entryStyles.empty}>Empty</p>
        ) : (
          <div className={cx(entryStyles.list, styles.rows)}>
            {rows.map(({ entry, icon: Icon, title, where, open }) => (
              <Collapse key={pinKey(entry)} leaving={leaving.has(pinKey(entry))}>
                <div className={entryStyles.row} onClick={open}>
                  <span className={entryStyles.iconSlot}>
                    <Icon size={16} strokeWidth={1.75} />
                  </span>
                  <div className={entryStyles.text}>
                    <span className={entryStyles.title}>{title}</span>
                    <span className={entryStyles.location}>{where}</span>
                  </div>
                  <span onClick={(e) => e.stopPropagation()}>
                    <IconButton icon={Check} label="Accept" onClick={() => accept([entry])} />
                  </span>
                </div>
              </Collapse>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

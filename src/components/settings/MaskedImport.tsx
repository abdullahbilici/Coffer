import { useState } from "react";
import { Box, FileText, Folder, Import, type LucideIcon } from "lucide-react";
import type { Run } from "../../app/actions";
import type { Session } from "../../hooks/useSession";
import { api, type MaskedChange, type MaskedPreview } from "../../lib/api";
import { cx } from "../../lib/cx";
import { fileName } from "../../lib/paths";
import { Button } from "../ui/Button";
import settings from "./Settings.module.css";
import styles from "./MaskedImport.module.css";

/** Second-click label when an import deletes notes or drops secrets. */
const CONFIRM_IMPORT = "Confirm import";

/** Past this many, left-out entries start folded. */
const KEPT_SHOWN = 6;

const KIND_ICONS: Record<MaskedChange["kind"], LucideIcon> = {
  project: Box,
  folder: Folder,
  note: FileText,
};

const ACTION_LABELS: Record<MaskedChange["actions"][number], string> = {
  new: "New",
  move: "Move",
  rename: "Rename",
  edit: "Edit",
  delete: "Delete",
};

type Props = {
  path: string;
  preview: MaskedPreview;
  session: Session;
  run: Run;
  onApplied: () => Promise<void>;
  onCancel: () => void;
};

/** What an edited masked export would change, as a quiet list, and the button that applies it. */
export function MaskedImport({ path, preview, session, run, onApplied, onCancel }: Props) {
  const [armed, setArmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [keptOpen, setKeptOpen] = useState(false);
  const destructive =
    preview.droppedSecrets > 0 ||
    preview.lostNotes > 0 ||
    preview.changes.some((c) => c.actions.includes("delete"));
  const kept = keptOpen ? preview.kept : preview.kept.slice(0, KEPT_SHOWN);

  const apply = () =>
    run(async () => {
      if (destructive && !armed) {
        setArmed(true);
        return;
      }
      setBusy(true);
      try {
        await session.withUnlock(() => api.applyMaskedImport(path, preview.token));
        await onApplied();
      } finally {
        setBusy(false);
        setArmed(false);
      }
    });

  return (
    <div className={settings.form}>
      <span className={settings.fieldLabel}>{fileName(path)}</span>
      {preview.changes.length === 0 ? (
        <p className={styles.quiet}>No changes</p>
      ) : (
        <ul className={styles.list}>
          {preview.changes.map((change) => (
            <ChangeRow key={`${change.kind}:${change.path}:${change.from}`} change={change} />
          ))}
        </ul>
      )}
      {(preview.vaultChanged || preview.lostNotes > 0 || preview.droppedSecrets > 0) && (
        <ul className={styles.notes}>
          {preview.vaultChanged && <li>Vault changed since export</li>}
          {preview.lostNotes > 0 && (
            <li className={styles.danger}>{count(preview.lostNotes, "note")} deleted inside</li>
          )}
          {preview.droppedSecrets > 0 && (
            <li className={styles.danger}>{count(preview.droppedSecrets, "secret")} dropped</li>
          )}
        </ul>
      )}
      {preview.kept.length > 0 && (
        <div className={styles.kept}>
          <span className={settings.fieldLabel}>Not in file</span>
          <ul className={styles.keptList}>
            {kept.map((entry) => (
              <li key={entry}>{entry}</li>
            ))}
          </ul>
          {preview.kept.length > KEPT_SHOWN && (
            <button type="button" className={styles.more} onClick={() => setKeptOpen((o) => !o)}>
              {keptOpen ? "Fewer" : `${preview.kept.length - KEPT_SHOWN} more`}
            </button>
          )}
        </div>
      )}
      <div className={settings.actions}>
        <Button size="sm" variant="ghost" onClick={onCancel}>
          {preview.changes.length === 0 ? "Close" : "Cancel"}
        </Button>
        {preview.changes.length > 0 && (
          <Button
            size="sm"
            variant={armed ? "danger" : "primary"}
            icon={Import}
            disabled={busy}
            onClick={() => void apply()}
          >
            {armed ? CONFIRM_IMPORT : "Apply"}
          </Button>
        )}
      </div>
    </div>
  );
}

function ChangeRow({ change }: { change: MaskedChange }) {
  const Icon = KIND_ICONS[change.kind];
  const deleted = change.actions.includes("delete");
  return (
    <li className={styles.change}>
      <Icon size={14} strokeWidth={1.75} className={styles.icon} />
      <span className={styles.paths}>
        <span className={cx(styles.path, deleted && styles.deleted)}>{change.path}</span>
        {change.from && <span className={styles.from}>{change.from}</span>}
      </span>
      {change.actions.map((action) => (
        <span key={action} className={cx(styles.tag, action === "delete" && styles.danger)}>
          {ACTION_LABELS[action]}
        </span>
      ))}
    </li>
  );
}

const count = (n: number, noun: string) => `${n} ${noun}${n === 1 ? "" : "s"}`;

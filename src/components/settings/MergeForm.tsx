import { useState } from "react";
import { GitMerge } from "lucide-react";
import type { Run } from "../../app/actions";
import type { Session } from "../../hooks/useSession";
import { api, type MergeCandidate } from "../../lib/api";
import { fileName } from "../../lib/paths";
import { Button } from "../ui/Button";
import { Input } from "../ui/Input";
import settings from "./Settings.module.css";
import styles from "./MergeForm.module.css";

type Props = {
  /** A chosen `.coffer` file. */
  path: string;
  session: Session;
  run: Run;
  onMerged: () => Promise<void>;
  onCancel: () => void;
};

/**
 * Brings projects in from a backup without replacing anything: the backup's passphrase, the
 * projects to bring, then what that creates, and Apply.
 */
export function MergeForm({ path, session, run, onMerged, onCancel }: Props) {
  const [passphrase, setPassphrase] = useState("");
  const [projects, setProjects] = useState<MergeCandidate[] | null>(null);
  const [chosen, setChosen] = useState<ReadonlySet<number>>(() => new Set());
  const [lines, setLines] = useState<string[] | null>(null);
  const [busy, setBusy] = useState(false);

  const work = (action: () => Promise<void>) =>
    run(async () => {
      setBusy(true);
      try {
        await action();
      } finally {
        setBusy(false);
      }
    });

  const open = () =>
    work(async () => {
      setProjects(await session.withUnlock(() => api.mergeCandidates(path, passphrase)));
    });

  const ids = [...chosen];
  const preview = () =>
    work(async () => {
      setLines(await session.withUnlock(() => api.previewMerge(path, passphrase, ids)));
    });

  const apply = () =>
    work(async () => {
      await session.withUnlock(() => api.applyMerge(path, passphrase, ids));
      await onMerged();
    });

  const toggle = (id: number) => {
    setLines(null);
    setChosen((c) => {
      const next = new Set(c);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  };

  return (
    <form
      className={settings.form}
      onSubmit={(event) => {
        event.preventDefault();
        if (busy) return;
        if (projects === null) void open();
        else if (lines === null) void preview();
        else void apply();
      }}
    >
      <label className={settings.field}>
        <span className={settings.fieldLabel}>{fileName(path)}</span>
        <Input
          type="password"
          placeholder="Passphrase"
          autoFocus
          value={passphrase}
          disabled={projects !== null}
          onChange={(e) => setPassphrase(e.target.value)}
        />
      </label>
      {projects && (
        <ul className={styles.list}>
          {projects.map((project) => (
            <li key={project.id}>
              <label className={styles.project}>
                <input
                  type="checkbox"
                  className={styles.check}
                  checked={chosen.has(project.id)}
                  onChange={() => toggle(project.id)}
                />
                <span className={styles.name}>{project.name}</span>
                {project.exists && <span className={styles.tag}>Existing</span>}
                <span className={styles.count}>
                  {project.notes === 1 ? "1 note" : `${project.notes} notes`}
                </span>
              </label>
            </li>
          ))}
        </ul>
      )}
      {lines && (
        <ul className={styles.lines}>
          {lines.length === 0 ? <li>No changes</li> : lines.map((l) => <li key={l}>{l}</li>)}
        </ul>
      )}
      <div className={settings.actions}>
        <Button size="sm" variant="ghost" onClick={onCancel}>
          Cancel
        </Button>
        {projects === null ? (
          <Button type="submit" size="sm" variant="primary" disabled={!passphrase || busy}>
            Open
          </Button>
        ) : lines === null ? (
          <Button type="submit" size="sm" variant="primary" disabled={chosen.size === 0 || busy}>
            Preview
          </Button>
        ) : (
          <Button
            type="submit"
            size="sm"
            variant="primary"
            icon={GitMerge}
            disabled={lines.length === 0 || busy}
          >
            Apply
          </Button>
        )}
      </div>
    </form>
  );
}

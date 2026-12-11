import { useEffect, useState } from "react";
import type { Copy, Run } from "../../app/actions";
import type { Session } from "../../hooks/useSession";
import { api } from "../../lib/api";
import { Switch } from "../ui/Switch";
import { SettingRow } from "./SettingRow";
import styles from "./Settings.module.css";

type Props = {
  mcpAccess: boolean;
  onChange: (mcpAccess: boolean) => void;
  mcpCreate: boolean;
  onCreateChange: (mcpCreate: boolean) => void;
  session: Session;
  run: Run;
  onCopy: Copy;
};

/**
 * The MCP switches (access, and creating notes into the Inbox) and, while access is on, the
 * command that registers Coffer with Claude Code.
 */
export function IntegrationsSection(props: Props) {
  const { mcpAccess, onChange, mcpCreate, onCreateChange, session, run, onCopy } = props;
  const [command, setCommand] = useState<string | null>(null);

  useEffect(() => {
    void run(async () => setCommand(await api.mcpCommand()));
  }, [run]);

  const setAccess = (on: boolean) =>
    run(async () => {
      await session.withUnlock(() => api.setMcpAccess(on));
      onChange(on);
    });

  const setCreate = (on: boolean) =>
    run(async () => {
      await session.withUnlock(() => api.setMcpCreate(on));
      onCreateChange(on);
    });

  return (
    <>
      <SettingRow label="Allow MCP access">
        <Switch
          label="Allow MCP access"
          labelHidden
          checked={mcpAccess}
          onChange={(on) => void setAccess(on)}
        />
      </SettingRow>
      {mcpAccess && (
        <SettingRow label="Allow MCP to create notes">
          <Switch
            label="Allow MCP to create notes"
            labelHidden
            checked={mcpCreate}
            onChange={(on) => void setCreate(on)}
          />
        </SettingRow>
      )}
      {mcpAccess && command && (
        <div className={styles.form}>
          <div className={styles.field}>
            <span className={styles.fieldLabel}>Claude Code</span>
            <button
              type="button"
              className={styles.command}
              onClick={() => void run(() => onCopy(command))}
            >
              {command}
            </button>
          </div>
        </div>
      )}
    </>
  );
}

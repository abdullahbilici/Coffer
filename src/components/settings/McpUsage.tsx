import { useEffect, useState } from "react";
import { Trash2 } from "lucide-react";
import type { Run } from "../../app/actions";
import type { Session } from "../../hooks/useSession";
import { api, type McpUsage as Usage } from "../../lib/api";
import { cx } from "../../lib/cx";
import { Button } from "../ui/Button";
import { CONFIRM_DELETE } from "../ui/Menu";
import { Tabs } from "../ui/Tabs";
import styles from "./McpUsage.module.css";

type Props = { session: Session; run: Run };

type Period = "30" | "all";

const dateFormat = new Intl.DateTimeFormat("en-GB", {
  day: "numeric",
  month: "short",
  hour: "2-digit",
  minute: "2-digit",
});

/** Per tool: calls, errors and last use, so tools Claude never uses stand out. */
export function McpUsage({ session, run }: Props) {
  const [period, setPeriod] = useState<Period>("30");
  const [usage, setUsage] = useState<Usage | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [version, setVersion] = useState(0);

  useEffect(() => {
    void run(async () => setUsage(await api.mcpUsage(period === "30" ? 30 : null)));
  }, [run, period, version]);

  const clear = () =>
    run(async () => {
      await session.withUnlock(() => api.clearMcpUsage());
      setConfirming(false);
      setVersion((v) => v + 1);
    });

  if (!usage) return null;
  return (
    <div className={styles.root}>
      <div className={styles.head}>
        <span className={styles.title}>Usage</span>
        <Tabs
          label="Period"
          value={period}
          onChange={setPeriod}
          options={[
            { value: "30", label: "30 days" },
            { value: "all", label: "All" },
          ]}
        />
      </div>
      <table className={styles.table}>
        <thead>
          <tr>
            <th>Tool</th>
            <th className={styles.number}>Calls</th>
            <th className={styles.number}>Errors</th>
            <th className={styles.number}>Avg reply</th>
            <th>Last used</th>
          </tr>
        </thead>
        <tbody>
          {usage.tools.map((t) => (
            <tr key={t.tool} className={cx(t.calls === 0 && styles.unused)}>
              <td className={styles.tool}>{t.tool}</td>
              <td className={styles.number}>{t.calls}</td>
              <td
                className={styles.number}
                title={t.errorKinds.map(([kind, n]) => `${kind}: ${n}`).join("\n") || undefined}
              >
                {t.calls === 0 ? "" : `${Math.round((100 * t.errors) / t.calls)}%`}
              </td>
              <td className={styles.number}>{t.calls === 0 ? "" : t.avgChars.toLocaleString()}</td>
              <td>{t.lastAt === null ? "Never" : dateFormat.format(new Date(t.lastAt))}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <div className={styles.foot}>
        <span>
          {usage.calls} calls · {usage.sessions} {usage.sessions === 1 ? "session" : "sessions"}
          {usage.clients.length > 0 &&
            ` · ${usage.clients.map(([client, n]) => `${client} (${n})`).join(", ")}`}
        </span>
        {usage.calls > 0 && (
          <Button
            size="sm"
            variant={confirming ? "danger" : "ghost"}
            icon={Trash2}
            onMouseLeave={() => setConfirming(false)}
            onClick={() => (confirming ? void clear() : setConfirming(true))}
          >
            {confirming ? CONFIRM_DELETE : "Clear usage"}
          </Button>
        )}
      </div>
    </div>
  );
}

import { LockKeyhole } from "lucide-react";
import { cx } from "../../lib/cx";
import styles from "./Chips.module.css";

/** An empty secret (`` `!!` ``): a place for a value the owner still has to fill in. */
export function EmptySecretChip({ className }: { className?: string }) {
  return (
    <span className={cx(styles.empty, className)}>
      <LockKeyhole size={12} strokeWidth={1.75} />
      <span className={styles.masked}>empty</span>
    </span>
  );
}

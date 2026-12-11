import { useState } from "react";
import { LockKeyhole } from "lucide-react";
import { cx } from "../../lib/cx";
import { isSecretValue } from "../../lib/markup";
import styles from "./Chips.module.css";

type Props = {
  className?: string;
  /** Saves a value in this place; without it the chip only shows. */
  onFill?: (value: string) => Promise<void>;
};

/**
 * An empty secret (`` `!!` ``): a place for a value the owner still has to fill in. Clicked,
 * it becomes a password field: Enter saves, Esc or leaving it cancels.
 */
export function EmptySecretChip({ className, onFill }: Props) {
  const [editing, setEditing] = useState(false);
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);

  const close = () => {
    setEditing(false);
    setValue("");
  };

  if (editing && onFill) {
    const invalid = value !== "" && !isSecretValue(value);
    return (
      <input
        className={cx(styles.emptyField, invalid && styles.emptyInvalid, className)}
        type="password"
        aria-label="Secret"
        aria-invalid={invalid}
        autoComplete="off"
        spellCheck={false}
        autoFocus
        value={value}
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            close();
          } else if (e.key === "Enter") {
            e.preventDefault();
            if (busy || !isSecretValue(value)) return;
            setBusy(true);
            void onFill(value).finally(() => {
              setBusy(false);
              close();
            });
          }
        }}
        // Touch ID takes the focus while a save waits for it; that isn't leaving the field.
        onBlur={() => !busy && close()}
      />
    );
  }

  const content = (
    <>
      <LockKeyhole size={12} strokeWidth={1.75} />
      <span className={styles.masked}>empty</span>
    </>
  );
  return onFill ? (
    <button
      type="button"
      className={cx(styles.empty, styles.emptyButton, className)}
      onClick={() => setEditing(true)}
    >
      {content}
    </button>
  ) : (
    <span className={cx(styles.empty, className)}>{content}</span>
  );
}

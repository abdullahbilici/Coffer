import { useState } from "react";
import { PenLine } from "lucide-react";
import { cx } from "../../lib/cx";
import { isSecretValue } from "../../lib/markup";
import styles from "./Chips.module.css";

type Props = {
  className?: string;
  /** Saves a value in this place; without it the chip only shows. */
  onFill?: (value: string) => Promise<void>;
  /** Starts with its field open and focused, scrolled into view (a link to it). */
  open?: boolean;
};

/**
 * An empty secret (`` `!!` ``): a place for a value the owner still has to fill in. Looks like
 * a masked secret with a pen and "empty"; clicked, it becomes a password field in the same
 * place: Enter saves, Esc or leaving it cancels.
 */
export function EmptySecretChip({ className, onFill, open = false }: Props) {
  const [editing, setEditing] = useState(open);
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);

  const close = () => {
    setEditing(false);
    setValue("");
  };

  if (editing && onFill) {
    const invalid = value !== "" && !isSecretValue(value);
    return (
      <span className={cx(styles.secret, className)}>
        <input
          className={cx(styles.emptyField, invalid && styles.emptyInvalid)}
          type="password"
          aria-label="Secret"
          aria-invalid={invalid}
          autoComplete="off"
          spellCheck={false}
          autoFocus
          ref={(field) => {
            if (open) field?.scrollIntoView({ block: "center" });
          }}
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
      </span>
    );
  }

  // The masked secret's look, with a pen for the eye and nothing to copy yet.
  const content = (
    <>
      <PenLine size={14} strokeWidth={1.75} />
      <span className={styles.masked}>empty</span>
    </>
  );
  return (
    <span className={cx(styles.secret, className)}>
      {onFill ? (
        <button type="button" className={styles.toggle} onClick={() => setEditing(true)}>
          {content}
        </button>
      ) : (
        <span className={styles.toggle}>{content}</span>
      )}
    </span>
  );
}

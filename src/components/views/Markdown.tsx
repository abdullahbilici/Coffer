import { createContext, useContext, useEffect, useRef, type ReactNode } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { openUrl } from "@tauri-apps/plugin-opener";
import { COPY_TAG, EMPTY_TAG, SECRET_TAG, remarkMarkup } from "../../lib/remarkMarkup";
import { CopyChip } from "./CopyChip";
import { EmptySecretChip } from "./EmptySecretChip";
import { SecretChip } from "./SecretChip";
import { cx } from "../../lib/cx";
import styles from "./Markdown.module.css";

export type MarkdownChips = {
  /** Decrypted secret values in marker order, or `null` while not fetched. */
  secrets: string[] | null;
  shown: ReadonlySet<number>;
  onToggleSecret: (index: number) => void;
  onCopySecret: (index: number) => void;
  onCopyText: (text: string) => void;
  /** The secret chip under the pointer, or `null` once it leaves. */
  onHoverSecret?: (index: number | null) => void;
  /** A secret to point out (scrolled to and briefly ringed), e.g. from a link. */
  highlight?: number;
  /** Fills the n-th empty secret (`` `!!` ``) with a value; without it they only show. */
  onFillEmpty?: (index: number, value: string) => Promise<void>;
  /** An empty secret to open for filling at once, e.g. from a link. */
  openEmpty?: number;
};

// Chip state goes through context so `components` stays stable; recreating it would remount
// every chip (and replay its animation) on each render.
const ChipsContext = createContext<MarkdownChips | null>(null);

function useChips(): MarkdownChips {
  const chips = useContext(ChipsContext);
  if (!chips) throw new Error("Markdown chips rendered outside <Markdown>");
  return chips;
}

function Copyable({ children }: { children?: ReactNode }) {
  const chips = useChips();
  return (
    <CopyChip className={styles.chip} text={String(children ?? "")} onCopy={chips.onCopyText} />
  );
}

function Secret({ index }: { index: number }) {
  const chips = useChips();
  const highlighted = chips.highlight === index;
  const ring = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (highlighted) ring.current?.scrollIntoView({ block: "center" });
  }, [highlighted]);
  const secret = (
    <SecretChip
      className={styles.chip}
      value={chips.secrets?.[index] ?? null}
      shown={chips.shown.has(index)}
      onToggle={() => chips.onToggleSecret(index)}
      onCopy={() => chips.onCopySecret(index)}
    />
  );
  const chip = highlighted ? (
    <span ref={ring} className={styles.highlight}>
      {secret}
    </span>
  ) : (
    secret
  );
  const { onHoverSecret } = chips;
  if (!onHoverSecret) return chip;
  return (
    <span onMouseEnter={() => onHoverSecret(index)} onMouseLeave={() => onHoverSecret(null)}>
      {chip}
    </span>
  );
}

// Links open in the default browser instead of navigating the app window.
function Link({ href, children }: { href?: string; children?: ReactNode }) {
  return (
    <a
      href={href}
      onClick={(event) => {
        event.preventDefault();
        if (href) void openUrl(href);
      }}
    >
      {children}
    </a>
  );
}

function Empty({ index }: { index: number }) {
  const { onFillEmpty, openEmpty } = useChips();
  const fill = onFillEmpty && ((value: string) => onFillEmpty(index, value));
  return <EmptySecretChip className={styles.chip} onFill={fill} open={openEmpty === index} />;
}

const components = {
  a: Link,
  [COPY_TAG]: Copyable,
  [SECRET_TAG]: Secret,
  [EMPTY_TAG]: Empty,
} as Components;
const remarkPlugins = [remarkGfm, remarkMarkup];

/** Renders GitHub-flavoured markdown with Coffer chips. Raw HTML is not rendered. */
type Props = {
  source: string;
  chips: MarkdownChips;
  /** `md` for note bodies, `lg` for project overviews. */
  size?: "md" | "lg";
};

export function Markdown({ source, chips, size = "lg" }: Props) {
  return (
    <ChipsContext.Provider value={chips}>
      <div className={cx(styles.prose, styles[size])}>
        <ReactMarkdown remarkPlugins={remarkPlugins} components={components}>
          {source}
        </ReactMarkdown>
      </div>
    </ChipsContext.Provider>
  );
}

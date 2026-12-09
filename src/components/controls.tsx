import { tr } from "@/lib/i18n";
// Fluent (Windows 11) controls shared by every screen: keyboard focus and accessible names built in.
import { useLayoutEffect, useId, useRef } from "react";

type ButtonVariant = "standard" | "accent" | "subtle" | "danger";

const BUTTON: Record<ButtonVariant, string> = {
  danger: "border border-transparent bg-critical-solid font-semibold text-white enabled:hover:opacity-90",
  standard: "border border-border-strong bg-surface-2 font-medium text-ink enabled:hover:bg-surface-3 enabled:active:bg-surface",
  accent: "border border-transparent bg-accent-btn font-semibold text-on-accent enabled:hover:bg-accent-btn-hover enabled:active:scale-[0.985]",
  subtle: "border border-transparent text-ink-2 enabled:hover:bg-surface-2 enabled:hover:text-ink enabled:active:bg-surface-3",
};

function buttonClassOf(variant: ButtonVariant = "standard"): string {
  return `inline-flex min-h-8 min-w-8 items-center justify-center gap-1.5 max-w-full whitespace-normal rounded-[var(--radius-control)] px-3 text-[12px] transition-[background-color,color,transform] duration-150 disabled:cursor-default disabled:opacity-50 ${BUTTON[variant]}`;
}

export const selectClass =
  "min-h-8 min-w-8 max-w-full text-ellipsis rounded-[var(--radius-control)] border border-border-strong bg-surface-2 px-2 text-[12px] text-ink hover:bg-surface-3 disabled:opacity-50";

export function Button({
  variant = "standard",
  className = "",
  ...props
}: React.ComponentProps<"button"> & { variant?: ButtonVariant }) {
  return <button type="button" data-variant={variant} {...props} className={`${buttonClassOf(variant)} ${className}`} />;
}

/** Square icon-only button (footer, back, close). `label` is both the accessible name and the tooltip. */
export function IconButton({
  label,
  className = "",
  children,
  ...props
}: React.ComponentProps<"button"> & { label: string }) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      {...props}
      className={`inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-[var(--radius-control)] text-ink-2 transition-colors duration-100 enabled:hover:bg-surface-2 enabled:hover:text-ink enabled:active:bg-surface-3 disabled:cursor-default disabled:opacity-50 ${className}`}
    >
      {children}
    </button>
  );
}

/** Fluent toggle switch. */
export function Switch({
  checked,
  disabled = false,
  label,
  id,
  describedBy,
  onChange,
}: {
  checked: boolean;
  disabled?: boolean;
  label: string;
  id?: string;
  describedBy?: string;
  onChange: (v: boolean) => void;
}) {
  return (
    <button
      type="button"
      id={id}
      aria-describedby={describedBy}
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className="switch-hit inline-flex min-h-8 min-w-[38px] shrink-0 items-center justify-end disabled:opacity-50"
    >
      <span aria-hidden className="switch-track"><span className="switch-thumb" /></span>
    </button>
  );
}

/** Radio dot for list rows; the row itself carries role="radio". */
export function RadioDot({ checked }: { checked: boolean }) {
  return (
    <span
      aria-hidden
      className={`block h-4 w-4 shrink-0 rounded-full ${checked ? "border-[4px] border-accent bg-on-accent" : "border border-ink-3"}`}
    />
  );
}

const DIALOG_FOCUSABLE =
  'button:not(:disabled), [href], input:not(:disabled), select:not(:disabled), [tabindex]:not([tabindex="-1"])';

export function trapDialogTab(dialog: HTMLElement, shiftKey: boolean, activeElement: Element | null): HTMLElement | null {
  const focusables = dialog.querySelectorAll<HTMLElement>(DIALOG_FOCUSABLE);
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (!first || !last) return dialog;
  const outside = activeElement === dialog || (typeof dialog.contains === "function" && (!activeElement || !dialog.contains(activeElement)));
  if (shiftKey && (activeElement === first || outside)) return last;
  if (!shiftKey && (activeElement === last || outside)) return first;
  return null;
}

/**
 * Focus starts on the primary action or, for destructive changes, Cancel.
 * Tab stays inside, Escape cancels, and focus returns to the opener.
 */
export function ContentDialog({
  title,
  children,
  primary,
  onPrimary,
  secondary = tr("cancel"),
  onClose,
  busy = false,
  focusCancel = false,
}: {
  title: string;
  children: React.ReactNode;
  primary: string;
  onPrimary: () => void;
  secondary?: string;
  onClose: () => void;
  busy?: boolean;
  focusCancel?: boolean;
}) {
  const titleId = useId();
  const boxRef = useRef<HTMLDialogElement>(null);
  const primaryRef = useRef<HTMLButtonElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    const box = boxRef.current;
    if (!box) return;
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    box.showModal();
    (focusCancel ? cancelRef : primaryRef).current?.focus();
    return () => {
      box.close();
      const fallback = document.querySelector<HTMLElement>('[role="radio"][aria-checked="true"], [role="radio"][tabindex="0"]:not([aria-disabled="true"])')
        ?? document.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]');
      restoreDialogFocus(opener, fallback);
    };
  }, [focusCancel]);
  useLayoutEffect(() => {
    if (busy) boxRef.current?.focus();
    else if (document.activeElement === boxRef.current) (focusCancel ? cancelRef : primaryRef).current?.focus();
  }, [busy, focusCancel]);
  return (
    <dialog ref={boxRef} role="dialog" aria-modal="true" aria-labelledby={titleId} aria-busy={busy} tabIndex={-1}
      className="account-dialog dialog-in text-ink"
      onCancel={e => { e.preventDefault(); if (!busy) onClose(); }}
      onKeyDown={e => {
        if (e.key === "Escape") { e.preventDefault(); if (!busy) onClose(); }
        if (e.key !== "Tab") return;
        const target = trapDialogTab(e.currentTarget, e.shiftKey, document.activeElement);
        if (target) { e.preventDefault(); target.focus(); }
      }}
      onClick={e => {
        if (busy || e.target !== e.currentTarget) return;
        const rect = e.currentTarget.getBoundingClientRect();
        if (e.clientX < rect.left || e.clientX > rect.right || e.clientY < rect.top || e.clientY > rect.bottom) onClose();
      }}>
      <div className="min-h-0 overflow-y-auto px-4 pb-3 pt-4">
        <h2 id={titleId} className="mb-2 text-[14px] font-bold tracking-[-0.015em]">{title}</h2>
        <div className="text-[12px] text-ink-2">{children}</div>
      </div>
      <div className="grid shrink-0 grid-cols-2 gap-2 border-t border-border bg-surface-2 px-4 py-3">
        <Button ref={primaryRef} variant={focusCancel ? "danger" : "accent"} disabled={busy} onClick={onPrimary}>
          {busy ? <Spinner label={tr("working")} /> : null}{primary}
        </Button>
        <Button ref={cancelRef} disabled={busy} onClick={onClose}>{secondary}</Button>
      </div>
    </dialog>
  );
}

export function restoreDialogFocus(opener: HTMLElement | null, fallback: HTMLElement | null) {
  const target = opener?.isConnected && !opener.matches(":disabled") ? opener : fallback;
  target?.focus();
}

/** Controls share the first line with the label. Descriptions can use the full row. */
export function SettingRow({
  label,
  description,
  htmlFor,
  descriptionId,
  status,
  warn = false,
  children,
}: {
  label: React.ReactNode;
  description?: React.ReactNode;
  htmlFor?: string;
  descriptionId?: string;
  status?: React.ReactNode;
  warn?: boolean;
  children?: React.ReactNode;
}) {
  const Label = htmlFor ? "label" : "span";
  return (
    <div className="setting-row flex min-h-11 items-center gap-3 border-t border-border px-3 py-2 first:border-t-0">
      <div className="setting-copy min-w-0 flex-1">
        <div className="setting-title flex flex-wrap items-center gap-x-2">
          <Label htmlFor={htmlFor} className="text-[12.5px] font-medium text-ink">
            {label}
          </Label>
          {status}
        </div>
        {description ? (
          <p id={descriptionId} className={`mt-0.5 break-words text-[11px] leading-snug ${warn ? "text-critical" : "text-ink-3"}`}>
            {description}
          </p>
        ) : null}
      </div>
      <div className="ml-auto flex min-w-0 max-w-[55%] flex-wrap items-center justify-end gap-1">{children}</div>
    </div>
  );
}

/** Section heading above a group of cards (Fluent "subtitle"). */
export function SectionHeader({ title, aside }: { title: string; aside?: React.ReactNode }) {
  return (
    <h2 className="mx-0.5 mb-1.5 mt-3 flex min-w-0 items-baseline justify-between gap-2 text-[11px] font-semibold tracking-[0.01em] text-ink-3 first:mt-0">
      {title}
      {aside ? <span className="text-[11px] font-normal">{aside}</span> : null}
    </h2>
  );
}

export function Spinner({ label }: { label: string }) {
  return (
    <svg width="12" height="12" viewBox="0 0 16 16" role="img" aria-label={label} className="spin">
      <path d="M8 2a6 6 0 1 1-6 6" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
    </svg>
  );
}

/**
 * Single-select segmented control (WAI-ARIA radio group): one tab stop, arrow keys move and
 * select. `id` names the group so labels and scripts can address it.
 */
export function Segmented<T extends string | number>({
  id,
  labelledBy,
  describedBy,
  label,
  value,
  options,
  disabled = false,
  onChange,
}: {
  id?: string;
  labelledBy?: string;
  describedBy?: string;
  label?: string;
  value: T;
  options: readonly { value: T; label: string; title?: string }[];
  disabled?: boolean;
  onChange: (value: T) => void;
}) {
  const refs = useRef<(HTMLButtonElement | null)[]>([]);
  const index = options.findIndex(o => o.value === value);
  const move = (e: React.KeyboardEvent, i: number) => {
    const keys: Record<string, number> = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };
    const step = keys[e.key];
    const next = e.key === "Home" ? 0 : e.key === "End" ? options.length - 1 : step !== undefined ? (i + step + options.length) % options.length : -1;
    if (next < 0) return;
    e.preventDefault();
    const option = options[next];
    if (!option) return;
    refs.current[next]?.focus();
    if (option.value !== value) onChange(option.value);
  };
  return (
    <div id={id} role="radiogroup" aria-labelledby={labelledBy} aria-describedby={describedBy} aria-label={labelledBy ? undefined : label} aria-disabled={disabled || undefined} className="seg">
      {options.map((o, i) => (
        <button key={String(o.value)} ref={el => { refs.current[i] = el; }} type="button" role="radio" data-value={o.value}
          aria-checked={o.value === value} title={o.title} disabled={disabled}
          tabIndex={o.value === value || (index < 0 && i === 0) ? 0 : -1}
          onClick={() => { if (o.value !== value) onChange(o.value); }} onKeyDown={e => move(e, i)} className="seg-btn">
          {o.label}
        </button>
      ))}
    </div>
  );
}

export const Icons = {
  grid: (
    <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden>
      <rect x="4" y="4" width="6.5" height="6.5" rx="2" /><rect x="13.5" y="4" width="6.5" height="6.5" rx="2" />
      <rect x="4" y="13.5" width="6.5" height="6.5" rx="2" /><rect x="13.5" y="13.5" width="6.5" height="6.5" rx="2" />
    </svg>
  ),
  sync: (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
      <path d="M21 12a9 9 0 1 1-2.64-6.36" /><path d="M21 3v6h-6" />
    </svg>
  ),
  cog: (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1Z" />
    </svg>
  ),
  pin: (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
      <path d="M12 17v5" />
      <path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1Z" />
    </svg>
  ),
  close: (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
      <path d="M18 6 6 18" /><path d="m6 6 12 12" />
    </svg>
  ),
  chevronDown: (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden className="adv-chevron">
      <path d="m6 9 6 6 6-6" />
    </svg>
  ),
  swap: (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
      <path d="m16 3 4 4-4 4" /><path d="M20 7H4" /><path d="m8 21-4-4 4-4" /><path d="M4 17h16" />
    </svg>
  ),
  gear: (
    <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden>
      <path fill="currentColor" fillRule="evenodd" d="M7 1h2l.4 1.8 1.3.5 1.6-1 1.4 1.4-1 1.6.5 1.3L15 7v2l-1.8.4-.5 1.3 1 1.6-1.4 1.4-1.6-1-1.3.5L9 15H7l-.4-1.8-1.3-.5-1.6 1-1.4-1.4 1-1.6-.5-1.3L1 9V7l1.8-.4.5-1.3-1-1.6 1.4-1.4 1.6 1 1.3-.5L7 1ZM8 5.25a2.75 2.75 0 1 0 0 5.5 2.75 2.75 0 0 0 0-5.5Z" />
    </svg>
  ),
  refresh: (
    <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden>
      <path d="M13.25 8.5A5.25 5.25 0 1 1 12 4.6l1.25 1.15m0-3.5v3.5h-3.5" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  ),
  chevron: (
    <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" aria-hidden>
      <path d="m4.5 2.5 3.5 3.5-3.5 3.5" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  ),
  trash: (
    <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" aria-hidden>
      <path d="M2 3.5h10m-7 0V2.25c0-.4.35-.75.75-.75h2.5c.4 0 .75.35.75.75V3.5m-6 0 .6 8c.05.6.5 1 1.1 1h4.6c.6 0 1.05-.4 1.1-1l.6-8M5.75 6v4M8.25 6v4" strokeWidth="1.25" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  ),
  check: (
    <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" aria-hidden>
      <path d="m2.25 7 3 3 6.5-6.5" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  ),
};

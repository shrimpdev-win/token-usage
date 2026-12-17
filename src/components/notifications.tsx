import { tr, type MessageKey } from "@/lib/i18n";
// Notification center (sub page): every problem stacked as Fluent notification cards,
// grouped by whether it needs attention. Screens no longer show their own InfoBars.
import { useEffect, useRef, useState } from "react";
import { accountChangePending, type AppActions } from "@/lib/actions";
import { needsAttention, type Issue, type IssueSeverity } from "@/lib/issues";
import { Button, IconButton, SectionHeader, Spinner } from "./controls";
import { ProviderLogo } from "./provider-logo";

/** Footer bell; `filled` when something is critical, so it never relies on the badge color alone. */
export function BellIcon({ filled = false }: { filled?: boolean }) {
  return (
    <svg width="15" height="15" viewBox="0 0 24 24" aria-hidden>
      <path
        d="M6 16.5V11a6 6 0 1 1 12 0v5.5l1.5 2H4.5zM10 20.5a2 2 0 0 0 4 0"
        fill={filled ? "currentColor" : "none"}
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinejoin="round"
        strokeLinecap="round"
      />
    </svg>
  );
}

const GLYPH: Record<IssueSeverity, { box: string; dot: string; glyph: string; word: MessageKey }> = {
  critical: { box: "border-critical-solid/35", dot: "bg-critical-solid", glyph: "×", word: "urgent" },
  caution: { box: "border-warn-solid/35", dot: "bg-warn-solid", glyph: "!", word: "warning" },
  info: { box: "", dot: "bg-ink-3", glyph: "i", word: "info" },
};

const CloseGlyph = (
  <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden>
    <path d="M2 2l6 6M8 2 2 8" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" />
  </svg>
);

function Card({
  issue,
  actions,
  onDismiss,
}: {
  issue: Issue;
  actions: AppActions;
  onDismiss: (issue: Issue) => void;
}) {
  const g = GLYPH[issue.severity];
  const a = issue.action;
  const busy =
    a?.kind === "refresh"
      ? (actions.refreshingFor?.(a.provider) ?? actions.refreshing ?? actions.pending("refresh"))
      : a?.kind === "recover"
        ? accountChangePending(actions.pending, a.provider)
        : a?.kind === "login"
          ? actions.pending(`login:${a.provider}`)
          : a?.kind === "dismissNotice"
            ? actions.pending("notices")
            : false;
  const run = () => {
    if (!a) return;
    if (a.kind === "refresh") actions.refresh(a.provider);
    else if (a.kind === "recover") actions.recover(a.provider);
    else if (a.kind === "login") actions.openLoginTerminal(a.provider);
    else if (a.kind === "open") actions.navigate(a.route);
    else onDismiss(issue);
  };
  return (
    <li
      data-issue-id={issue.id}
      tabIndex={-1}
      aria-label={`${tr(g.word)}: ${issue.title}`}
      className={`card grid grid-cols-[18px_minmax(0,1fr)_auto] items-start gap-2.5 px-3 py-2.5 text-xs ${g.box}`}
    >
      <span
        aria-hidden
        className={`mt-px grid size-[18px] place-items-center rounded-full border border-transparent text-xs font-extrabold leading-none text-white ${g.dot}`}
      >
        {g.glyph}
      </span>
      <div className="min-w-0">
        <p className="flex min-w-0 items-start gap-1.5">
          {issue.provider ? <ProviderLogo provider={issue.provider} size={12} className="shrink-0" /> : null}
          <b className="min-w-0 break-words text-xs font-semibold leading-snug">{issue.title}</b>
          <span className="sr-only">, {tr(g.word)}</span>
        </p>
        {issue.message ? (
          <p className="num mt-0.5 break-words text-xs leading-snug text-ink-2">{issue.message}</p>
        ) : null}
        {a?.kind === "recover" && !issue.dismissable ? (
          <p className="mt-0.5 text-xs text-ink-3">{tr("autoDismiss")}</p>
        ) : null}
      </div>
      {issue.dismissable ? (
        <IconButton
          label={
            issue.dismiss?.kind === "alert"
              ? tr("dismissWorse", issue.title)
              : issue.dismiss?.kind === "state"
                ? tr("hideChanged", issue.title)
                : tr("dismiss", issue.title)
          }
          disabled={issue.dismiss?.kind === "notices" && actions.pending("notices")}
          onClick={() => onDismiss(issue)}
          className="h-8 w-8"
        >
          {CloseGlyph}
        </IconButton>
      ) : (
        <span />
      )}
      {/* The action gets its own row under the text, so it can use the dismiss column too. */}
      {a ? (
        <div className="col-span-2 col-start-2 -mt-1 flex min-w-0">
          <Button className="min-h-8 px-2.5" disabled={busy} onClick={run}>
            {busy ? <Spinner label={tr("working")} /> : null}
            {a.label}
          </Button>
        </div>
      ) : null}
    </li>
  );
}

export interface PendingFocus {
  removedIds: string[];
  next: string | null;
  awaitsNotices?: boolean;
}

/** Focus moves only after every dismissed item actually leaves the rendered list (async notices included). */
export function shouldRestoreFocus(pending: PendingFocus | null, issues: Issue[]): boolean {
  return !!pending && pending.removedIds.every((id) => !issues.some((i) => i.id === id));
}

export type FocusDisposition = "restore" | "wait" | "clear";

/** Dismissal is already committed when recorded. Only its opportunity for undo expires. */
export function createIssueUndo<T>(notify: (count: number) => void) {
  let batch: T[] = [];
  let expires = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const clear = () => {
    clearTimeout(timer);
    batch = [];
    expires = 0;
  };
  return {
    record(items: T[]) {
      if (!items.length) return;
      if (Date.now() >= expires) clear();
      batch.push(...items);
      expires = Date.now() + 5000;
      clearTimeout(timer);
      timer = setTimeout(() => {
        clear();
        notify(0);
      }, 5000);
      notify(batch.length);
    },
    forget(filter: (item: T) => boolean) {
      batch = batch.filter((item) => !filter(item));
      if (!batch.length) clear();
      notify(batch.length);
    },
    take() {
      const items = Date.now() < expires ? batch : [];
      clear();
      notify(0);
      return items;
    },
    dispose: clear,
  };
}

export function useIssueUndo<T>() {
  const [count, setCount] = useState(0);
  const [history] = useState(() => createIssueUndo<T>(setCount));
  useEffect(() => () => history.dispose(), [history]);
  return { history, count };
}

/**
 * Resolve pending post-dismissal focus: restore once removed, keep waiting only while
 * an async native `dismiss_notices` command is still in flight, otherwise disarm.
 */
export function focusDisposition(
  pending: PendingFocus | null,
  issues: Issue[],
  noticesPending: boolean,
  noticesError: string | null,
  noticesSettled = false,
): FocusDisposition {
  if (!pending) return "clear";
  if (shouldRestoreFocus(pending, issues)) return "restore";
  if (pending.awaitsNotices && noticesPending && !noticesError && !noticesSettled) return "wait";
  return "clear";
}

/**
 * Notification center body. `onDismiss` hides one issue (how depends on its kind);
 * `onClearAll` dismisses every dismissable one.
 */
export function Notifications({
  issues,
  actions,
  onDismiss,
  onClearAll,
  undoCount = 0,
  onUndo,
  hiddenCount = 0,
  onRestore,
}: {
  issues: Issue[];
  actions: AppActions;
  onDismiss: (issue: Issue) => void;
  onClearAll: () => void;
  undoCount?: number;
  onUndo?: () => void;
  hiddenCount?: number;
  onRestore?: () => void;
}) {
  const attention = issues.filter(needsAttention);
  const info = issues.filter((i) => !needsAttention(i));
  const dismissable = issues.some((i) => i.dismissable);
  const noticesPending = actions.pending("notices");
  const noticesError = actions.error("notices");
  const clearingNotices = noticesPending && issues.some((issue) => issue.dismiss?.kind === "notices");
  const listRef = useRef<HTMLDivElement>(null);
  const emptyRef = useRef<HTMLParagraphElement>(null);
  // After a dismissal, keep keyboard focus in the list instead of dropping it on <body>.
  const focusAfter = useRef<PendingFocus | null>(null);
  const wasNoticesPending = useRef(false);
  const [focusVersion, setFocusVersion] = useState(0);

  useEffect(() => {
    const noticesSettled = wasNoticesPending.current && !noticesPending;
    wasNoticesPending.current = noticesPending;
    const pending = focusAfter.current;
    const disposition = focusDisposition(pending, issues, noticesPending, noticesError, noticesSettled);
    if (disposition === "wait") return;
    focusAfter.current = null;
    if (disposition !== "restore" || !pending) return;
    const root = listRef.current;
    const escaped = pending.next
      ? typeof CSS !== "undefined" && typeof CSS.escape === "function"
        ? CSS.escape(pending.next)
        : pending.next
      : null;
    const card = escaped ? root?.querySelector<HTMLElement>(`[data-issue-id="${escaped}"]`) : null;
    const target =
      card?.querySelector<HTMLElement>("button:not(:disabled)") ??
      card ??
      root?.querySelector<HTMLElement>("[data-issue-id] button:not(:disabled)") ??
      emptyRef.current;
    target?.focus();
  }, [focusVersion, issues, noticesPending, noticesError]);

  const dismissOne = (issue: Issue) => {
    const i = issues.findIndex((x) => x.id === issue.id);
    const next = issues[i + 1] ?? issues[i - 1] ?? null;
    onDismiss(issue);
    focusAfter.current = {
      removedIds: [issue.id],
      next: next?.id ?? null,
      awaitsNotices: issue.dismiss?.kind === "notices",
    };
    setFocusVersion((v) => v + 1);
  };
  const clearAll = () => {
    const dismissables = issues.filter((i) => i.dismissable);
    const removedIds = dismissables.map((i) => i.id);
    onClearAll();
    focusAfter.current = {
      removedIds,
      next: issues.find((i) => !i.dismissable)?.id ?? null,
      awaitsNotices: dismissables.some((i) => i.dismiss?.kind === "notices"),
    };
    setFocusVersion((v) => v + 1);
  };

  const restoreControls = (
    <>
      {hiddenCount > 0 && onRestore && (
        <Button variant="subtle" className="self-center" onClick={onRestore}>
          {tr("restoreAlertCount", hiddenCount)}
        </Button>
      )}
      {undoCount > 0 && onUndo && (
        <div className="sticky bottom-0 mt-auto flex items-center justify-between gap-2 rounded-[9px] border border-border-strong bg-surface-3 p-2 text-xs shadow-lg">
          <span role="status">{tr("alertsHiddenNow", undoCount)}</span>
          <Button onClick={onUndo}>{tr("undoAlerts")}</Button>
        </div>
      )}
    </>
  );
  if (!issues.length) {
    return (
      <div ref={listRef} className="card mt-4 flex flex-col items-center gap-2.5 px-[18px] py-8 text-center">
        <span
          aria-hidden
          className="grid h-10 w-10 place-items-center rounded-xl border border-border bg-good-bg text-[16px] font-bold text-good"
        >
          ✓
        </span>
        <p ref={emptyRef} tabIndex={-1} className="text-sm font-semibold">
          {tr("noNotifications")}
        </p>
        <p className="text-xs text-ink-2">{tr("noNotificationsHelp")}</p>
        {restoreControls}
      </div>
    );
  }

  const clearButton = dismissable ? (
    <Button variant="subtle" className="min-h-8 px-2 text-xs" disabled={clearingNotices} onClick={clearAll}>
      {issues.every((issue) => issue.dismissable) ? tr("clearAll") : tr("clearAvailable")}
    </Button>
  ) : null;
  const group = (title: string, list: Issue[]) =>
    list.length ? (
      <section aria-label={tr("severityCount", title, list.length)}>
        <SectionHeader title={title} aside={tr("count", list.length)} />
        <ul className="flex flex-col gap-2">
          {list.map((issue) => (
            <Card key={issue.id} issue={issue} actions={actions} onDismiss={dismissOne} />
          ))}
        </ul>
      </section>
    ) : null;

  return (
    <div ref={listRef} className="flex flex-col gap-3">
      {clearButton && <div className="flex justify-end">{clearButton}</div>}
      {group(tr("needsAttention"), attention)}
      {group(tr("info"), info)}
      {restoreControls}
      <p ref={emptyRef} tabIndex={-1} className="sr-only">
        {tr("notificationList")}
      </p>
    </div>
  );
}

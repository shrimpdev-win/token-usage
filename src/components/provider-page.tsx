import { tr } from "@/lib/i18n";
import { useEffect, useId, useRef, useState } from "react";
import { accountChangePending, type AppActions } from "@/lib/actions";
import { fmtRelative, observationClock, remainingOf } from "@/lib/format";
import { copyTextWithFallback } from "@/lib/clipboard";
import { commandTitle } from "@/lib/issues";
import type { AppSettings, DisplayMetric, ExpectedLogin, Provider, ProviderStatus, SavedAccount, UsageWindow } from "@/lib/types";
import { canSwitchAccounts, LOGIN_HINT, lookupFeedback, missingPin, planName, quotaText, remainingRounded, severityOf, stateWord, summarize } from "@/lib/view";
import { resolveWindowId } from "@/lib/window-id";
import { groupPreviousLogins, isPreviousLogin, savedTimeLabel } from "@/lib/saved-logins";
import { Button, ContentDialog, IconButton, Icons, selectClass, SettingRow, Spinner, Switch } from "./controls";
import { BrandMark } from "./provider-logo";
import { isExpired, UsageRow } from "./usage-row";

export type Reading =
  | { kind: "value"; window: UsageWindow; remaining: number }
  /** Only expired values are known. */
  | { kind: "unknown"; window: UsageWindow }
  | { kind: "none" };

/** The most used trustworthy window among `windows` (lowest remaining). */
export function readingOf(windows: UsageWindow[], now: number): Reading {
  const live = windows.filter((w) => !isExpired(w, now));
  if (!live.length) return windows[0] ? { kind: "unknown", window: windows[0] } : { kind: "none" };
  const low = live.reduce((min, w) => (remainingOf(w.utilization) < remainingOf(min.utilization) ? w : min));
  const remaining = remainingRounded(low);
  return { kind: "value", window: low, remaining };
}

function showMaskedId(a: SavedAccount, accounts: SavedAccount[]) {
  return !a.email || accounts.some(other => other.id !== a.id && other.email?.toLowerCase() === a.email?.toLowerCase());
}

export function accountIdentity(a: SavedAccount, accounts: SavedAccount[] = [a]): string {
  const name = a.storageState === "unreadable" ? tr("unreadableAccount") : [a.alias, a.email].filter(Boolean).join(" / ") || tr("unnamedAccount");
  return [name, a.organization, showMaskedId(a, accounts) && a.maskedId && `#${a.maskedId}`].filter(Boolean).join(" · ");
}

function alignedHistory(current: UsageWindow[], saved: UsageWindow[]): UsageWindow[] {
  const resolved = saved.map(w => resolveWindowId(w.id, current));
  return saved.map((w, i) => {
    const id = resolved[i]!;
    return id !== w.id && resolved.indexOf(id) === resolved.lastIndexOf(id) ? { ...w, id } : w;
  });
}

export function comparisonWindows(current: UsageWindow[], saved: UsageWindow[]) {
  return [...current, ...saved.filter(w => !current.some(c => c.id === w.id))];
}

export function ComparisonValue({ w, now, fallback, metric = "remaining" }: { metric?: DisplayMetric; w: UsageWindow | undefined; now: number; fallback?: string | null }) {
  if (!w) return <span className="text-ink-3">{tr("noHistory")}</span>;
  const clock = observationClock(w.observedAt ?? fallback, now);
  if (isExpired(w, now)) return <span className="text-ink-3">{tr("checkNeeded")}{clock ? <small className="block">{tr("lastSeenAt", clock)}</small> : null}</span>;
  const old = w.source === "local" || w.freshness === "stale";
  return <span className="text-ink">{quotaText(w, metric)}
    {old ? <small className="block">{tr("previousValue")}{clock ? tr("asOfSuffix", clock) : ""}</small> : null}</span>;
}

export function commandSourceOf(s: ProviderStatus): ExpectedLogin {
  return s.commandSource ?? { home: s.home, activeAccountId: s.activeAccountId };
}

function currentAccountWindows(s: ProviderStatus, current?: SavedAccount) {
  return s.activeAccountId !== null && s.windows.length ? s.windows : (current?.windows ?? []);
}

export function ComparisonRows({ status: s, current, target, now, metric = "remaining" }: {
  status: ProviderStatus; current?: SavedAccount; target: SavedAccount; now: number; metric?: DisplayMetric;
}) {
  const currentWindows = currentAccountWindows(s, current);
  const targetWindows = alignedHistory(currentWindows, target.windows);
  const windows = comparisonWindows(currentWindows, targetWindows);
  const sides = [
    { title: tr("current"), name: s.authenticated ? (current ? accountIdentity(current, s.accounts) : s.account?.email ?? tr("checkAccount")) : tr("signedOut"),
      windows: s.authenticated ? currentWindows : [], observed: currentWindows === s.windows ? s.lastSuccessAt : current?.checkedAt },
    { title: tr(s.authenticated ? "afterSwitch" : "afterRestore"), name: accountIdentity(target, s.accounts), windows: targetWindows, observed: target.checkedAt },
  ];
  return <div data-account-comparison className="mt-3 grid min-w-0 grid-cols-1 gap-2">{sides.map(side =>
    <section key={side.title} className="min-w-0 rounded-[var(--radius-control)] border border-border px-3 py-2">
      <h3 className="font-semibold">{side.title}</h3>
      <p className="copyable wrap-anywhere text-ink">{side.name}</p>
      <dl className="num mt-1">{windows.map(w => <div className="grid grid-cols-[minmax(0,1fr)_minmax(0,0.8fr)] gap-2 border-t border-border py-1" key={w.id}>
        <dt className="wrap-anywhere">{w.label}</dt>
        <dd className="min-w-0 text-right"><ComparisonValue w={side.windows.find(item => item.id === w.id)} fallback={side.observed} now={now} metric={metric}/></dd>
      </div>)}</dl>
    </section>)}</div>;
}

interface SwitchConfirmation {
  id: string;
  expected: ExpectedLogin;
  submitted: boolean;
  restore?: boolean;
}

/** A push may report the target login before the switch command finishes. */
export function confirmationPhase(
  confirmation: SwitchConfirmation,
  source: ExpectedLogin,
  pending: boolean,
  failed: boolean,
) {
  if (confirmation.expected.home !== source.home) return "closed";
  if (confirmation.submitted && source.activeAccountId === confirmation.id) {
    return pending ? "pending" : failed ? "closed" : "complete";
  }
  if (confirmation.expected.activeAccountId !== source.activeAccountId) return "closed";
  if (!confirmation.submitted || failed) return "review";
  return pending ? "pending" : "closed";
}

export function isSwitchLookupFailed(s: ProviderStatus): boolean {
  return (!!s.error && !(s.error.code === "cli_unavailable" && s.windows.length > 0)) || s.fetchState === "backoff";
}

const WarningIcon = (
  <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden>
    <path d="M7 1.8 12.6 12H1.4zM7 5.6v3M7 10.2v.2" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" strokeLinejoin="round" />
  </svg>
);

/** Marks the login in use; the transparent border turns visible in high contrast. */
function CurrentBadge() {
  return <span className="badge accent">{tr("inUse")}</span>;
}

/** Show the leaf first, retaining one parent to distinguish similar CLI homes. */
export function folderLabel(masked: string) {
  const parts = masked.replace(/^\\\\\?\\/, "").split(/[\\/]+/).filter(Boolean);
  const leaf = parts.at(-1) ?? masked;
  return parts.length > 1 ? leaf + " (…\\" + parts.at(-2) + ")" : leaf;
}

function maskedPath(path: string) {
  return path.replace(/^\\\\\?\\/, "").replace(/^(?:[a-z]:)?[\\/]Users[\\/][^\\/]+/i, "~");
}

function SaveFeedback({ busy, failed }: { busy: boolean; failed: boolean }) {
  const [wasBusy, setWasBusy] = useState(busy);
  const [finished, setFinished] = useState(false);
  if (busy !== wasBusy) {
    setWasBusy(busy);
    setFinished(!busy && !failed);
  }
  useEffect(() => {
    if (!finished) return;
    const timer = setTimeout(() => setFinished(false), 2500);
    return () => clearTimeout(timer);
  }, [finished]);
  return <span role="status" className="text-xs text-ink-3">
    {busy ? <><Spinner label={tr("saving")}/> {tr("saving")}</> : finished && !failed ? "✓ " + tr("saved") : null}
  </span>;
}

const signIn = {
  claude: { command: "claude", guide: "https://code.claude.com/docs/en/quickstart" },
  codex: { command: "codex login", guide: "https://developers.openai.com/codex/cli/" },
  agy: { command: "agy", guide: "https://antigravity.google/docs/cli/getting-started" },
} as const;

function SignInActions({ provider, actions }: { provider: Provider; actions: AppActions }) {
  const [copyState, setCopyState] = useState<"copied" | "error" | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);
  const { command, guide } = signIn[provider];
  const copy = async () => {
    clearTimeout(timer.current);
    setCopyState(await copyTextWithFallback(command) ? "copied" : "error");
    timer.current = setTimeout(() => setCopyState(null), 2000);
  };
  return <>
    <code className="copyable">{command}</code>
    <div className="flex flex-wrap items-center gap-2">
      <Button onClick={copy}>{tr("copyLoginCmd")}</Button>
      <Button onClick={() => actions.openLoginTerminal(provider)} disabled={actions.pending(`login:${provider}`)}>{tr("loginTerminal")}</Button>
      <a className="inline-flex min-h-8 items-center text-accent underline" href={guide} target="_blank" rel="noreferrer">{tr("installGuide")}</a>
    </div>
    {copyState && <small role="status">{tr(copyState === "copied" ? "loginCmdCopied" : "copyLoginFailed")}</small>}
  </>;
}

export function SwitchResult({ lookupFailed, restored = false }: { lookupFailed: boolean; restored?: boolean }) {
  return (
    <p role="status" className="card flex items-center gap-2 p-3 text-xs">
      <span aria-hidden className={`inline-flex shrink-0 ${lookupFailed ? "text-serious" : "text-good"}`}>
        {lookupFailed ? WarningIcon : Icons.check}
      </span>
      <span className="min-w-0">{`${restored ? tr("restoreComplete") : tr("switchComplete")}${lookupFailed ? tr("lookupFailureSuffix") : ""}`}</span>
    </p>
  );
}

function InlineCommandError({
  errKey,
  message,
  onDismiss,
}: {
  errKey: string;
  message: string;
  onDismiss: (key: string) => void;
}) {
  const title = commandTitle(errKey);
  return (
    <div role="alert" data-error-key={errKey} className="flex items-start gap-2 rounded-[var(--radius-card)] border border-border bg-critical-bg px-3 py-2 text-xs text-ink">
      <div className="min-w-0 flex-1">
        <b className="font-semibold">{title}</b>
        <p className="copyable mt-0.5 break-words text-ink-2">{message}</p>
      </div>
      <IconButton label={tr("dismiss", title)} onClick={() => onDismiss(errKey)} className="-mr-1 -mt-1">
        <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden>
          <path d="M2 2l6 6M8 2 2 8" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" />
        </svg>
      </IconButton>
    </div>
  );
}

export function ProviderPage({
  status: s,
  now,
  saving,
  actions,
  settings,
  focusAccounts = false,
  refreshing,
}: {
  status: ProviderStatus;
  settings?: AppSettings;
  focusAccounts?: boolean;
  refreshing?: boolean;
  now: number;
  saving: boolean;
  actions: AppActions;
}) {
  const p: Provider = s.provider;
  const sum = summarize(s, settings);
  const switching = actions.pending(`switch:${p}`);
  const accountBusy = accountChangePending(actions.pending, p) || Boolean(s.checkingSavedAccounts);
  const accounts = s.accounts.map(a => ({ ...a, alias: a.alias ?? settings?.accountAliases?.[`${p}:${a.id}`] }));
  const current = accounts.find(a => a.current);
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set());
  const groupId = useId();
  const { individual, groups } = groupPreviousLogins(p, accounts, expanded);
  const metric = settings?.displayMetric ?? "remaining";
  const readoutOff = settings?.readoutMode === "off";
  const [editingAlias, setEditingAlias] = useState<{ id: string; draft: string } | null>(null);
  const [discardOpen, setDiscardOpen] = useState(false);
  const [confirmation, setConfirmation] = useState<SwitchConfirmation | null>(null);
  const [completed, setCompleted] = useState<(ExpectedLogin & { restored: boolean }) | null>(null);
  const source = commandSourceOf(s);
  const currentWindows = currentAccountWindows(s, current);
  const confirmTarget = accounts.find(a => a.id === confirmation?.id && a.storageState === "ok") ?? null;
  const switchError = confirmation?.submitted && !switching ? actions.error(`switch:${p}`) : null;
  const restoring = confirmation?.restore ?? (s.authState === "missing");
  const verb = tr(restoring ? "restore" : "switch");
  const sourceUnreadable = s.authState === "unreadable" || s.authState === "unidentified";
  const canSwitch = saving && canSwitchAccounts(s);
  const canSave = s.accountActions?.save !== false;
  const canRemove = (s.accountActions?.remove ?? !sourceUnreadable) && !s.recoveryPending && sum.state !== "missingPin";

  const phase = canSwitch && confirmation && confirmTarget
    ? confirmationPhase(confirmation, source, switching, !!switchError)
    : "closed";
  const dialogOpen = phase === "review" || phase === "pending";

  const lookup = s.error || s.fetchState === "backoff" ? lookupFeedback(s, now) : null;
  if (completed && (completed.home !== source.home || completed.activeAccountId !== source.activeAccountId)) setCompleted(null);
  if (confirmation && (phase === "complete" || phase === "closed")) {
    if (phase === "complete") setCompleted({ ...source, restored: confirmation.restore === true });
    setConfirmation(null);
  }

  const openConfirm = (target: SavedAccount) => {
    if (target.current || target.storageState !== "ok" || accountBusy || !canSwitch) return;
    setCompleted(null);
    setConfirmation({ id: target.id, expected: source, submitted: false, restore: restoring });
  };
  const doSwitch = () => {
    if (!confirmation || phase !== "review" || accountBusy) return;
    setConfirmation({ ...confirmation, submitted: true });
    actions.switchTo(p, confirmation.id, confirmation.expected);
  };

  const accountsRef = useRef<HTMLDivElement>(null);
  const wasSaving = useRef(saving);
  useEffect(() => {
    const turnedOn = saving && !wasSaving.current;
    wasSaving.current = saving;
    if (!focusAccounts && !turnedOn) return;
    accountsRef.current?.scrollIntoView({ block: "start" });
  }, [saving, focusAccounts]);

  const preferredId = s.taskbarWindow && resolveWindowId(s.taskbarWindow, s.windows);
  const pickedWindow = s.windows.find(w => w.id === preferredId)?.id;
  const lastCheck = s.lastSuccessAt ? tr("lastChecked", fmtRelative(s.lastSuccessAt, now)) : null;
  const commandErrors = (keys: string[]) =>
    keys
      .map((key) => ({ key, message: actions.error(key) }))
      .filter((entry): entry is { key: string; message: string } => !!entry.message);
  const recoverErrors = commandErrors([`recover:${p}`, `discard:${p}`]);
  const accountErrors = commandErrors([...(dialogOpen ? [] : [`switch:${p}`]), `remove:${p}`, `checkSaved:${p}`, ...(editingAlias ? [] : [`alias:${p}`]), "saving"]);
  const taskbarErrors = commandErrors([`taskbar:${p}`, `window:${p}`]);
  const pinErrors = commandErrors([`pin:${p}`, `folder:${p}`]);
  const hasTaskbar = s.authenticated || s.taskbarWindowMissing;
  const chosenHome = s.homes.find(h => h.pinned || h.id === s.pinnedHome) ?? s.homes.find(h => h.active);
  const homePath = missingPin(s) ? maskedPath(s.pinnedHome ?? "") : chosenHome?.masked ?? (s.home && maskedPath(s.home));
  const pendingTaskbar = actions.pending(`taskbar:${p}`) || actions.pending(`window:${p}`);
  const pendingFolder = actions.pending(`pin:${p}`) || actions.pending(`folder:${p}`);
  const checkingSaved = s.checkingSavedAccounts || actions.pending(`checkSaved:${p}`);
  const hasFolderChoice = s.homes.length > 1 || !!s.pinnedHome;
  // One compact refresh for this service, in the hero card; every notice relies on it.
  const refreshBusy = refreshing ?? (s.fetchState === "loading" || actions.pending("refresh") || actions.pending(`refresh:${p}`));
  const refreshButton = (
    <button type="button" className={`icon-btn${refreshBusy ? " busy" : ""}`} aria-label={tr("serviceRefresh")} title={tr("serviceRefresh")}
      aria-busy={refreshBusy} disabled={refreshBusy} onClick={() => actions.refresh(p)}>
      <span className={refreshBusy ? "spin inline-flex" : "inline-flex"}>{Icons.sync}</span>
    </button>
  );
  // The login / folder notices already explain why there is no lookup.
  const noticeCoversLookup = sum.state === "loggedOut" || sum.state === "authError" || sum.state === "notInstalled" || sum.state === "missingPin";
  const lookupNotice = lookup ? <p className="copyable min-w-0 flex-1 basis-[180px] break-words">{lookup.message}</p> : null;
  const identity = s.authenticated
    ? [current?.alias, s.account?.email ?? current?.email].filter(Boolean).join(" / ") || tr("checkAccount")
    : stateWord(sum.state) || s.label;
  const planText = s.authenticated && (s.account?.plan || current?.plan) ? planName((s.account?.plan ?? current?.plan)!) : null;
  const heroSub = [lastCheck, saving && accounts.length > 0 ? tr("accountsCount", accounts.length) : null].filter(Boolean).join(" · ");
  const showAdvanced = hasTaskbar || s.installed || sum.state === "missingPin";
  const advancedOpen = missingPin(s) || s.taskbarWindowMissing || taskbarErrors.length > 0 || pinErrors.length > 0;

  const renderAccount = (a: SavedAccount) => {
    const previous = isPreviousLogin(p, a);
    const identity = [accountIdentity(a, accounts), previous && savedTimeLabel(a.savedAt)].filter(Boolean).join(" · ");
    const unreadable = a.storageState === "unreadable";
    const reading = readingOf(a.current ? currentWindows : a.windows, now);
    const name = unreadable ? tr("unreadableAccount") : a.alias || a.email || tr("unnamedAccount");
    const staleClock = reading.kind === "value" && reading.window.freshness !== "fresh"
      ? observationClock(reading.window.observedAt ?? (a.current ? s.lastSuccessAt ?? a.checkedAt : a.checkedAt), now) : "";
    const detail = unreadable ? a.storageError ?? tr("damaged") : [
      a.alias && a.email, a.organization, showMaskedId(a, accounts) && a.maskedId && `#${a.maskedId}`,
      previous && savedTimeLabel(a.savedAt), a.checkedAt && tr("checkedAgo", fmtRelative(a.checkedAt, now)),
      reading.kind === "unknown" ? tr("outdated") : reading.kind === "value" && reading.window.freshness !== "fresh"
        ? tr("previousSuffix", staleClock ? tr("asOfSuffix", staleClock) : "") : null,
    ].filter(Boolean).join(" · ");
    const dot = reading.kind === "value" && reading.window.freshness === "fresh" ? severityOf(reading.remaining, settings) : "";
    const editing = editingAlias?.id === a.id;
    const aliasTooLong = editing && Array.from(editingAlias.draft.trim()).length > 64;
    const aliasKey = `alias:${p}`;
    const aliasPending = actions.pending(aliasKey);
    const aliasError = editing && (aliasTooLong ? tr("aliasLength") : actions.error(aliasKey));
    return <div key={a.id} role="listitem" className="relative flex flex-wrap items-center gap-x-2.5 gap-y-2 border-t border-border px-3 py-2.5 first:border-t-0">
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <div className="flex min-w-0 items-center gap-1.5">
          {!unreadable && <span aria-hidden className={`account-dot ${dot}`} />}
          {unreadable ? <strong className="text-warn">{name}</strong> :
            <button type="button" data-account-action="alias" className="min-h-7 min-w-0 truncate text-left text-[12.5px] font-semibold hover:underline" title={identity}
              aria-label={tr("accountAliasLabel", identity)} disabled={aliasPending} onClick={() => {
                if (actions.error(aliasKey)) actions.dismiss(aliasKey);
                setEditingAlias({ id: a.id, draft: a.alias ?? "" });
              }}>{name}</button>}
          {!unreadable && a.plan ? <span className="badge" title={planName(a.plan)}>{planName(a.plan)}</span> : null}
          {a.current && <CurrentBadge />}
        </div>
        {detail ? <small className="copyable num block text-[11px] text-ink-3 wrap-anywhere">{detail}</small> : null}
        {!unreadable && <span className="num wrap-anywhere text-[11px] text-ink-2" title={reading.kind === "value" ? tr("limitReading", reading.window.label, quotaText(reading.window, metric)) : undefined}>
          {reading.kind === "value" ? `${reading.window.label} · ${quotaText(reading.window, metric)}` : tr(reading.kind === "unknown" ? "checkNeeded" : "noHistory")}
        </span>}
      </div>
      {!a.current && canSwitch && !unreadable && <button type="button" data-account-action="switch" className="switch-btn" disabled={accountBusy}
        title={tr(restoring ? "restoreTarget" : "switchTarget", identity)} onClick={() => openConfirm(a)}>{verb}</button>}
      {!a.current && canRemove && <IconButton data-account-action="remove" label={tr("deleteSaved", identity)} disabled={accountBusy}
        onClick={() => actions.remove(p, a.id, identity, source)} className="enabled:hover:text-critical!">{Icons.trash}</IconButton>}
      {editing && <form className="flex w-full flex-wrap items-center gap-2" onSubmit={async event => {
        event.preventDefault();
        if (aliasTooLong || aliasPending) return;
        if (await actions.setAccountAlias(p, a.id, editingAlias.draft.trim() || null)) setEditingAlias(null);
      }}>
        <input type="text" aria-label={tr("accountAliasField")} disabled={aliasPending} aria-invalid={aliasTooLong || undefined}
          aria-describedby={aliasError ? `${groupId}-alias-error` : undefined} className="min-h-8 min-w-0 flex-1 rounded-[var(--radius-control)] border border-border-strong bg-surface-2 px-2"
          value={editingAlias.draft} onChange={event => setEditingAlias({ id: a.id, draft: event.target.value })}/>
        <Button type="submit" disabled={aliasTooLong || aliasPending}>{tr("aliasSave")}</Button>
        <Button disabled={aliasPending} onClick={() => setEditingAlias(null)}>{tr("cancel")}</Button>
        {aliasError && <p id={`${groupId}-alias-error`} role="alert" className="w-full text-xs text-critical">{aliasError}</p>}
      </form>}
    </div>;
  };

  return (
    <div className="flex shrink-0 flex-col">
      <div className="flex flex-col gap-[9px]">
        {/* 1. Hero: who is signed in, when it was checked, and this service's refresh. */}
        <section className="hero-card" aria-label={s.label}>
          <div className="hero-left">
            <BrandMark provider={p} large dim={!s.installed} />
            <div className="hero-info">
              <div className="hero-email-row">
                <span className="hero-email copyable" title={identity}>{identity}</span>
                {planText ? <span className="badge" title={planText}>{planText}</span> : null}
              </div>
              {heroSub ? <span className="hero-sub num">{heroSub}</span> : null}
            </div>
          </div>
          {refreshButton}
        </section>

        {sum.state === "missingPin" ? <div className="card flex flex-col items-start gap-2 p-3 text-xs">
          <p>{tr("pinMissingHelp")}</p>
          {homePath && <code className="copyable wrap-anywhere">{homePath}</code>}
          <Button variant="accent" disabled={accountBusy} onClick={() => actions.setHomePin(p, null)}>{tr("unpinHome")}</Button>
        </div> : !s.installed ? <div className="card flex flex-col items-start gap-2 p-3 text-xs">
          <p className="copyable">{stateWord("notInstalled")}. {tr(LOGIN_HINT[p])}</p>
          <SignInActions provider={p} actions={actions}/>
        </div> : null}

        {s.recoveryPending ? (
          <div className="card flex flex-col items-start gap-2 p-3 text-xs" role="status">
            <p>{tr("unfinishedSwitch")}</p>
            <Button data-account-action="recover" disabled={accountBusy} onClick={() => actions.recover(p)}>
              {actions.pending(`recover:${p}`) && <Spinner label={tr("working")}/>} {tr("recoverLogin")}
            </Button>
            {actions.error(`recover:${p}`) && <Button disabled={accountBusy} onClick={() => setDiscardOpen(true)}>{tr("discardRecoveryAction")}</Button>}
          </div>
        ) : null}
        {recoverErrors.map((e) => (
          <InlineCommandError key={e.key} errKey={e.key} message={e.message} onDismiss={actions.dismiss} />
        ))}

        {(sum.state === "loggedOut" || sum.state === "authError") ? (
          <div className="card flex flex-col items-start gap-2 p-3 text-xs">
            <div>
              <b>{sourceUnreadable ? tr("checkLogin") : tr("signedOutSentence")}</b>
              <p className="copyable mt-0.5">{s.authError ? `${s.authError} ${tr(LOGIN_HINT[p])}` : tr(LOGIN_HINT[p])}</p>
            </div>
            <SignInActions provider={p} actions={actions}/>
          </div>
        ) : null}
        {completed ? <SwitchResult lookupFailed={isSwitchLookupFailed(s)} restored={completed.restored} /> : null}

        {/* 2. Limits: one clean card per window, the first one larger. */}
        {s.authenticated ? (
          s.windows.length ? (
            <section className="quota-grid" aria-label={tr("providerUsage", s.label)}>
              {s.windows.map((w, i) => <UsageRow key={w.id} w={w} provider={p} now={now} fallbackAt={s.lastSuccessAt} metric={metric} thresholds={settings} meter primary={i === 0} />)}
            </section>
          ) : (
            <section className="card flex min-h-11 flex-wrap items-center gap-2 px-3 py-2.5 text-xs text-ink-2" aria-label={tr("providerUsage", s.label)}>
              {lookup ? lookupNotice : <>
                {s.fetchState === "loading" ? <Spinner label={tr("lookingUp")} /> : null}
                {s.fetchState === "loading" ? tr("checkingLimitsSentence") : tr("noLimits")}
              </>}
            </section>
          )
        ) : null}
        {lookup && (s.authenticated ? s.windows.length > 0 : !noticeCoversLookup) ? (
          <div className="card flex flex-wrap items-center gap-2 px-3 py-2.5 text-xs text-ink-2">{lookupNotice}</div>
        ) : null}
        {s.accountActions?.reason && sum.state !== "missingPin" ? <p className="card p-3 text-xs">{s.accountActions.reason}</p> : null}

        {s.installed && <>
        {/* 3. Accounts */}
        <div ref={accountsRef} className="section-head scroll-mt-3">
          <h2 className="section-label">{tr("account")}{saving ? <span className="font-normal"> · {tr("savedCount", s.accounts.length)}</span> : null}</h2>
          {saving && s.accounts.length >= 2 && <button type="button" className="ghost-btn" data-account-action="check-saved" disabled={checkingSaved || accountBusy} onClick={() => actions.checkSavedAccounts(p)}>
            {checkingSaved ? <Spinner label={tr("lookingUp")}/> : Icons.sync} {tr("checkAllSaved")}
          </button>}
        </div>
        {accountErrors.map((e) => (
          <InlineCommandError key={e.key} errKey={e.key} message={e.message} onDismiss={actions.dismiss} />
        ))}
        {s.storageError ? (
          <div className="card flex flex-col items-start gap-2 p-3 text-xs">
            <p className="copyable" role="status">{s.storageError}</p>
          </div>
        ) : null}
        {!saving && canSave ? (
          <div className="card flex flex-col gap-2 px-3 py-2.5">
            <p className="text-xs text-ink-2">{tr("saveLoginHelp")}</p>
            <Button data-account-action="enable-saving" variant="accent" className="self-start" disabled={actions.pending("saving")} onClick={() => actions.setSaving(true)}>
              {actions.pending("saving") ? <Spinner label={tr("enabling")} /> : null}
              {tr("enableSaving")}
            </Button>
          </div>
        ) : null}
        {saving && s.accounts.length > 0 ? (
          <div className="card account-list" role="list" aria-label={tr("providerAccounts", s.label)}>
            {individual.map(renderAccount)}
            {groups.map((group, index) => {
              const open = expanded.has(group.email);
              const id = `${groupId}-previous-${index}`;
              return (
                <div key={group.email} role="listitem" className="border-t border-border first:border-t-0">
                  <button type="button" aria-expanded={open} aria-controls={id}
                    className="flex w-full items-center gap-2 px-3 py-2 text-left text-xs text-ink-2 hover:bg-surface-2"
                    onClick={() => {
                      setExpanded(before => {
                        const next = new Set(before);
                        if (open) next.delete(group.email);
                        else next.add(group.email);
                        return next;
                      });
                    }}>
                    <span aria-hidden>{open ? "▾" : "▸"}</span>
                    <span className="min-w-0 wrap-anywhere" title={group.email}>{group.email}</span>
                    <span className="shrink-0">{tr("previousCount", group.accounts.length)}</span>
                  </button>
                  <div id={id} hidden={!open}>
                    {open && <>
                      <p className="px-3 py-1 text-xs text-ink-2">{tr("previousHelp")}</p>
                      <div role="list" aria-label={tr("previousFor", group.email)} className="border-t border-border">
                        {group.accounts.map(renderAccount)}
                      </div>
                    </>}
                  </div>
                </div>
              );
            })}
          </div>
        ) : null}

        {saving && canSave && <p className="px-1 text-[11px] text-ink-3">{tr("addAccountHint")}</p>}
        </>}

        {/* 4. Advanced: errors stay outside the fold; the controls stay mounted inside it. */}
        {[...taskbarErrors, ...pinErrors].map((e) => (
          <InlineCommandError key={e.key} errKey={e.key} message={e.message} onDismiss={actions.dismiss} />
        ))}
        {showAdvanced && <details className="card adv-details" open={advancedOpen}>
          <summary className="adv-summary">{tr("advancedSettings")}{Icons.chevronDown}</summary>
          <div className="adv-body">
            {hasTaskbar ? (
              <div className="adv-group">
                <p className="adv-label flex items-center justify-between gap-2">{tr("advancedWidget")}<SaveFeedback busy={pendingTaskbar} failed={taskbarErrors.length > 0} /></p>
                <div>
                  {readoutOff && <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-xs text-ink-2"><p>{tr("readoutDisabled")}</p>
                    <Button onClick={() => actions.navigate({name: "settings"})}>{tr("openSettings")}</Button></div>}
                  {s.authenticated ? (
                    <SettingRow label={tr("showOnTaskbar")}>
                      <Switch checked={s.taskbar} disabled={readoutOff || actions.pending(`taskbar:${p}`)} label={tr("providerOnTaskbar", s.label)} onChange={(v) => actions.setTaskbar(p, v)} />
                    </SettingRow>
                  ) : null}
                  {s.taskbarWindowMissing ? (
                    <div className="flex flex-col items-start gap-2 border-t border-border px-3 py-2 text-xs text-ink-2 first:border-t-0">
                      <p role="status">{tr("missingWindow")}</p>
                      <Button disabled={readoutOff || actions.pending(`window:${p}`)} onClick={() => actions.setTaskbarWindow(p, null)}>{tr("restoreAuto")}</Button>
                    </div>
                  ) : null}
                  {s.authenticated && s.taskbar && (s.windows.length > 1 || s.taskbarWindowMissing) ? (
                    <SettingRow label={tr("displayLimit")} htmlFor={`taskbar-window-${p}`}>
                      <select
                        id={`taskbar-window-${p}`}
                        value={pickedWindow ?? ""}
                        title={s.windows.find(w => w.id === pickedWindow)?.label ?? tr("mostUsed")}
                        disabled={readoutOff || actions.pending(`window:${p}`)}
                        onChange={(e) => actions.setTaskbarWindow(p, e.target.value || null)}
                        className={selectClass}
                      >
                        <option value="">{tr("mostUsed")}</option>
                        {s.windows.map((w) => (
                          <option key={w.id} value={w.id}>
                            {w.label}
                          </option>
                        ))}
                      </select>
                    </SettingRow>
                  ) : null}
                </div>
              </div>
            ) : null}
            {(s.installed || sum.state === "missingPin") && (
              <div className="adv-group flex flex-col items-stretch gap-2 px-3 pb-3 pt-2.5 text-xs">
                <label htmlFor={`cli-home-${p}`} className="flex items-center justify-between gap-2 text-[10.5px] font-semibold text-ink-3">
                  {tr(hasFolderChoice ? "dataFolder" : "chosenFolder")}<SaveFeedback busy={pendingFolder} failed={pinErrors.length > 0} />
                </label>
                <select id={`cli-home-${p}`} value={s.homes.find(h => h.pinned || h.id === s.pinnedHome)?.id ?? s.pinnedHome ?? ""}
                  disabled={accountBusy || pendingFolder} onChange={e => actions.setHomePin(p, e.target.value || null)} className={selectClass}>
                  <option value="">{tr("autoFolder")}</option>
                  {missingPin(s) && s.pinnedHome && <option value={s.pinnedHome}>{tr("pinnedDisconnected")}</option>}
                  {s.homes.map(h => <option key={h.id} value={h.id}>{folderLabel(h.masked)}</option>)}
                </select>
                {homePath && <p className="copyable wrap-anywhere text-[11px] text-ink-3">{homePath}</p>}
                <div className="flex flex-wrap gap-1.5">
                  <Button disabled={pendingFolder || accountBusy} onClick={() => actions.addCustomHome(p)}>{tr("addHomeFolder")}</Button>
                  {(s.customHomes ?? []).map(path => {
                    const known = s.homes.find(h => h.path.toLowerCase() === path.toLowerCase());
                    return <Button key={path} variant="subtle" disabled={pendingFolder || accountBusy}
                      onClick={() => actions.removeCustomHome(p, path)}>{tr("forgetHomeFolder", folderLabel(known?.masked ?? maskedPath(path)))}</Button>;
                  })}
                </div>
              </div>
            )}
            {s.installed && (
              <div className="adv-group">
                <p className="adv-label">{tr("advancedService")}</p>
                <div>
                  <SettingRow label={tr("servicePolling")}>
                    <Switch label={tr("servicePolling")} checked={s.pollingEnabled ?? !settings?.pollingDisabled?.includes(p)}
                      disabled={actions.pending(`options:${p}`)} onChange={pollingEnabled => actions.setProviderOptions(p, { pollingEnabled })}/>
                  </SettingRow>
                  <SettingRow label={tr("serviceMute")}>
                    <Switch label={tr("serviceMute")} checked={s.alertsMuted ?? settings?.mutedAlerts?.includes(p) ?? false}
                      disabled={actions.pending(`options:${p}`)} onChange={alertsMuted => actions.setProviderOptions(p, { alertsMuted })}/>
                  </SettingRow>
                </div>
              </div>
            )}
          </div>
        </details>}
        {commandErrors([`options:${p}`, `login:${p}`, `refresh:${p}`]).map(e =>
          <InlineCommandError key={e.key} errKey={e.key} message={e.message} onDismiss={actions.dismiss}/>)}
      </div>
      {s.recoveryPending && discardOpen && <ContentDialog title={tr("discardRecoveryPrompt")} primary={tr("discardRecoveryAction")}
        busy={actions.pending(`discard:${p}`)} focusCancel onClose={() => setDiscardOpen(false)}
        onPrimary={() => { actions.discardRecovery(p); setDiscardOpen(false); }}>
        {tr("discardRecoveryHelp")}
      </ContentDialog>}

      {/* 5. Confirm */}
      {dialogOpen && confirmTarget ? (
        <ContentDialog
          title={restoring ? tr("confirmRestore") : tr("confirmSwitch")}
          primary={switchError ? tr("retry") : verb}
          onPrimary={doSwitch}
          busy={accountBusy}
          focusCancel
          onClose={() => {
            if (!accountBusy) setConfirmation(null);
          }}
        >
          {s.cliRunning && <p role="status" className="mb-2 rounded border border-warn px-2 py-1 text-warn">{tr("cliRunningWarning", s.label)}</p>}
          {switchError ? (
            <p role="alert" className="mb-2 rounded-[var(--radius-control)] border border-border bg-critical-bg px-2.5 py-1.5 text-ink">
              <b className="font-semibold">{tr("actionFailed", verb)}</b> <span className="text-ink-2">{switchError}</span>
            </p>
          ) : null}
          <p className="wrap-anywhere">
            {tr("loginChange", s.label, accountIdentity(confirmTarget, accounts))} {p === "agy" ? tr("quitAgy") : tr("restartCli")} {s.authenticated ? tr("saveBeforeSwitch") : tr("restoreSaved")}
          </p>
          <ComparisonRows status={s} current={current} target={confirmTarget} now={now} metric={metric} />
        </ContentDialog>
      ) : null}
    </div>
  );
}

import { tr } from "@/lib/i18n";
import { useEffect, useRef, useState } from "react";
import { accountChangePending, type AppActions } from "@/lib/actions";
import { fmtRelative } from "@/lib/format";
import { commandTitle } from "@/lib/issues";
import type { AppSettings, ExpectedLogin, Provider, ProviderStatus, SavedAccount } from "@/lib/types";
import { canSwitchAccounts, LOGIN_HINT, lookupFeedback, asOfLabel, stateWord, summarize } from "@/lib/view";
import { ComparisonRows, currentAccountWindows } from "./account-comparison";
import { maskedPath, ProviderAdvanced } from "./provider-advanced";
import { SignInActions, LookupNotice } from "./provider-sign-in";
import { accountIdentity, accountPlan } from "@/lib/account-display";
import { SavedAccounts } from "./saved-accounts";
import { Button, ContentDialog, IconButton, Icons, Spinner } from "./controls";
import { BrandMark } from "./provider-logo";
import { isExpired, UsageRow } from "./usage-row";

export function commandSourceOf(s: ProviderStatus): ExpectedLogin {
  return s.commandSource ?? { home: s.home, activeAccountId: s.activeAccountId };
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
  return (
    (!!s.error && !(s.error.code === "cli_unavailable" && s.windows.length > 0)) || s.fetchState === "backoff"
  );
}

const WarningIcon = (
  <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden>
    <path
      d="M7 1.8 12.6 12H1.4zM7 5.6v3M7 10.2v.2"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.2"
      strokeLinecap="round"
      strokeLinejoin="round"
    />
  </svg>
);

export function SwitchResult({
  lookupFailed,
  restored = false,
}: {
  lookupFailed: boolean;
  restored?: boolean;
}) {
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
    <div
      role="alert"
      data-error-key={errKey}
      className="flex items-start gap-2 rounded-[var(--radius-card)] border border-border bg-critical-bg px-3 py-2 text-xs text-ink"
    >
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
  const accounts = s.accounts.map((a) => ({
    ...a,
    alias: a.alias ?? settings?.accountAliases?.[`${p}:${a.id}`],
  }));
  const current = accounts.find((a) => a.current);
  const metric = settings?.displayMetric ?? "remaining";
  const [discardOpen, setDiscardOpen] = useState(false);
  const [confirmation, setConfirmation] = useState<SwitchConfirmation | null>(null);
  const [completed, setCompleted] = useState<(ExpectedLogin & { restored: boolean }) | null>(null);
  const source = commandSourceOf(s);
  const currentWindows = currentAccountWindows(s, current);
  const confirmTarget = accounts.find((a) => a.id === confirmation?.id && a.storageState === "ok") ?? null;
  const switchError = confirmation?.submitted && !switching ? actions.error(`switch:${p}`) : null;
  const restoring = confirmation?.restore ?? s.authState === "missing";
  const verb = tr(restoring ? "restore" : "switch");
  const sourceUnreadable = s.authState === "unreadable" || s.authState === "unidentified";
  const canSwitch = saving && canSwitchAccounts(s);
  const canSave = s.accountActions?.save !== false;
  const canRemove =
    (s.accountActions?.remove ?? !sourceUnreadable) && !s.recoveryPending && sum.state !== "missingPin";

  const phase =
    canSwitch && confirmation && confirmTarget
      ? confirmationPhase(confirmation, source, switching, !!switchError)
      : "closed";
  const dialogOpen = phase === "review" || phase === "pending";

  const lookup = s.error || s.fetchState === "backoff" ? lookupFeedback(s, now) : null;
  if (completed && (completed.home !== source.home || completed.activeAccountId !== source.activeAccountId))
    setCompleted(null);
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

  const lastCheck = s.lastSuccessAt ? tr("lastChecked", fmtRelative(s.lastSuccessAt, now)) : null;
  const commandErrors = (keys: string[]) =>
    keys
      .map((key) => ({ key, message: actions.error(key) }))
      .filter((entry): entry is { key: string; message: string } => !!entry.message);
  const recoverErrors = commandErrors([`recover:${p}`, `discard:${p}`]);
  const accountErrors = commandErrors([
    ...(dialogOpen ? [] : [`switch:${p}`]),
    `remove:${p}`,
    `checkSaved:${p}`,
    "saving",
  ]);
  const taskbarErrors = commandErrors([`taskbar:${p}`, `window:${p}`]);
  const pinErrors = commandErrors([`pin:${p}`, `folder:${p}`]);
  const checkingSaved = s.checkingSavedAccounts || actions.pending(`checkSaved:${p}`);
  // One compact refresh for this service, in the hero card; every notice relies on it.
  const refreshBusy =
    refreshing ?? (s.fetchState === "loading" || actions.pending("refresh") || actions.pending(`refresh:${p}`));
  const refreshButton = (
    <button
      type="button"
      className={`icon-btn${refreshBusy ? " busy" : ""}`}
      aria-label={tr("serviceRefresh")}
      title={tr("serviceRefresh")}
      aria-busy={refreshBusy}
      disabled={refreshBusy}
      onClick={() => actions.refresh(p)}
    >
      <span className={refreshBusy ? "spin inline-flex" : "inline-flex"}>{Icons.sync}</span>
    </button>
  );
  // The login / folder notices already explain why there is no lookup.
  const noticeCoversLookup =
    sum.state === "loggedOut" ||
    sum.state === "authError" ||
    sum.state === "notInstalled" ||
    sum.state === "missingPin";
  const lookupNotice = lookup ? <LookupNotice status={s} actions={actions} feedback={lookup} /> : null;
  const identity = s.authenticated
    ? [current?.alias, s.account?.email ?? current?.email].filter(Boolean).join(" / ") || tr("checkAccount")
    : stateWord(sum.state) || s.label;
  const planText = s.authenticated ? accountPlan(s.account?.plan ?? current?.plan, s.label) : null;
  const sharedTime =
    s.windows.length > 1 && s.windows.every((w) => !isExpired(w, now)) ? asOfLabel(s, now) : null;
  const heroSub = lastCheck;

  return (
    <div className="flex shrink-0 flex-col">
      <div className="provider-content">
        {/* 1. Hero: who is signed in, when it was checked, and this service's refresh. */}
        <section className="hero-card" aria-label={s.label}>
          <div className="hero-left">
            <BrandMark provider={p} large dim={!s.installed} />
            <div className="hero-info">
              <div className="hero-email-row">
                <span className="hero-email copyable" title={identity}>
                  {identity}
                </span>
                {planText ? (
                  <span className="badge" title={planText}>
                    {planText}
                  </span>
                ) : null}
              </div>
              {heroSub ? <span className="hero-sub num">{heroSub}</span> : null}
            </div>
          </div>
          {refreshButton}
        </section>

        {sum.state === "missingPin" ? (
          <div className="card flex flex-col items-start gap-2 p-3 text-xs">
            <p>{tr("pinMissingHelp")}</p>
            {s.pinnedHome && <code className="copyable wrap-anywhere">{maskedPath(s.pinnedHome)}</code>}
            <Button variant="accent" disabled={accountBusy} onClick={() => actions.setHomePin(p, null)}>
              {tr("unpinHome")}
            </Button>
          </div>
        ) : !s.installed ? (
          <div className="card flex flex-col items-start gap-2 p-3 text-xs">
            <p className="copyable">
              {stateWord("notInstalled")}. {tr(LOGIN_HINT[p])}
            </p>
            <SignInActions provider={p} actions={actions} />
          </div>
        ) : null}

        {s.recoveryPending ? (
          <div className="card flex flex-col items-start gap-2 p-3 text-xs" role="status">
            <p>{tr("unfinishedSwitch")}</p>
            <Button data-account-action="recover" disabled={accountBusy} onClick={() => actions.recover(p)}>
              {actions.pending(`recover:${p}`) && <Spinner label={tr("working")} />} {tr("recoverLogin")}
            </Button>
            {actions.error(`recover:${p}`) && (
              <Button disabled={accountBusy} onClick={() => setDiscardOpen(true)}>
                {tr("discardRecoveryAction")}
              </Button>
            )}
          </div>
        ) : null}
        {recoverErrors.map((e) => (
          <InlineCommandError key={e.key} errKey={e.key} message={e.message} onDismiss={actions.dismiss} />
        ))}

        {sum.state === "loggedOut" || sum.state === "authError" ? (
          <div className="card flex flex-col items-start gap-2 p-3 text-xs">
            <div>
              <b>{sourceUnreadable ? tr("checkLogin") : tr("signedOutSentence")}</b>
              <p className="copyable mt-0.5">
                {s.authError ? `${s.authError} ${tr(LOGIN_HINT[p])}` : tr(LOGIN_HINT[p])}
              </p>
            </div>
            <SignInActions provider={p} actions={actions} />
          </div>
        ) : null}
        {completed ? (
          <SwitchResult lookupFailed={isSwitchLookupFailed(s)} restored={completed.restored} />
        ) : null}

        {/* Limits share a grid, metric scale and timestamp when the readings agree. */}
        {s.authenticated ? (
          s.windows.length ? (
            <section className="quota-grid" aria-label={tr("providerUsage", s.label)}>
              {s.windows.map((w) => (
                <UsageRow
                  key={w.id}
                  w={w}
                  provider={p}
                  now={now}
                  fallbackAt={s.lastSuccessAt}
                  metric={metric}
                  thresholds={settings}
                  meter
                  sharedNote={!!sharedTime}
                />
              ))}
              {sharedTime && <p className="quota-summary">{tr("lastReading", sharedTime)}</p>}
            </section>
          ) : (
            <section
              className={
                lookup ? "" : "card flex min-h-11 flex-wrap items-center gap-2 px-3 py-2.5 text-xs text-ink-2"
              }
              aria-label={tr("providerUsage", s.label)}
            >
              {lookup ? (
                lookupNotice
              ) : (
                <>
                  {s.fetchState === "loading" ? <Spinner label={tr("lookingUp")} /> : null}
                  {s.fetchState === "loading" ? tr("checkingLimitsSentence") : tr("noLimits")}
                </>
              )}
            </section>
          )
        ) : null}
        {lookup && (s.authenticated ? s.windows.length > 0 : !noticeCoversLookup) ? lookupNotice : null}
        {s.accountActions?.reason && sum.state !== "missingPin" ? (
          <p className="card p-3 text-xs">{s.accountActions.reason}</p>
        ) : null}

        {s.installed && (
          <>
            {/* 3. Accounts */}
            <div ref={accountsRef} className="section-head scroll-mt-3">
              <h2 className="section-label">
                {saving ? tr("accountCount", s.accounts.length) : tr("account")}
              </h2>
              {saving && s.accounts.length >= 2 && (
                <button
                  type="button"
                  className="ghost-btn"
                  data-account-action="check-saved"
                  disabled={checkingSaved || accountBusy}
                  onClick={() => actions.checkSavedAccounts(p)}
                >
                  {checkingSaved ? <Spinner label={tr("lookingUp")} /> : Icons.sync} {tr("checkAllSaved")}
                </button>
              )}
            </div>
            {accountErrors.map((e) => (
              <InlineCommandError key={e.key} errKey={e.key} message={e.message} onDismiss={actions.dismiss} />
            ))}
            {s.storageError ? (
              <div className="card flex flex-col items-start gap-2 p-3 text-xs">
                <p className="copyable" role="status">
                  {s.storageError}
                </p>
              </div>
            ) : null}
            {!saving && canSave ? (
              <div className="card flex flex-col gap-2 px-3 py-2.5">
                <p className="text-xs text-ink-2">{tr("saveLoginHelp")}</p>
                <Button
                  data-account-action="enable-saving"
                  variant="accent"
                  className="self-start"
                  disabled={actions.pending("saving")}
                  onClick={() => actions.setSaving(true)}
                >
                  {actions.pending("saving") ? <Spinner label={tr("enabling")} /> : null}
                  {tr("enableSaving")}
                </Button>
              </div>
            ) : null}
            {saving && s.accounts.length > 0 ? (
              <SavedAccounts
                accounts={accounts}
                actions={actions}
                accountBusy={accountBusy}
                canRemove={canRemove}
                canSwitch={canSwitch}
                currentWindows={currentWindows}
                now={now}
                onSwitch={openConfirm}
                restoring={restoring}
                settings={settings}
                source={source}
                status={s}
              />
            ) : null}

            {saving && canSave && <p className="px-1 text-xs text-ink-3">{tr("addAccountHint")}</p>}
          </>
        )}

        {/* 4. Advanced: errors stay outside the fold; the controls stay mounted inside it. */}
        {[...taskbarErrors, ...pinErrors].map((e) => (
          <InlineCommandError key={e.key} errKey={e.key} message={e.message} onDismiss={actions.dismiss} />
        ))}
        <ProviderAdvanced
          status={s}
          settings={settings}
          actions={actions}
          accountBusy={accountBusy}
          taskbarFailed={taskbarErrors.length > 0}
          folderFailed={pinErrors.length > 0}
        />
        {commandErrors([`options:${p}`, `login:${p}`, `refresh:${p}`]).map((e) => (
          <InlineCommandError key={e.key} errKey={e.key} message={e.message} onDismiss={actions.dismiss} />
        ))}
      </div>
      {s.recoveryPending && discardOpen && (
        <ContentDialog
          destructive
          title={tr("discardRecoveryPrompt")}
          primary={tr("discardRecoveryAction")}
          busy={actions.pending(`discard:${p}`)}
          focusCancel
          onClose={() => setDiscardOpen(false)}
          onPrimary={() => {
            actions.discardRecovery(p);
            setDiscardOpen(false);
          }}
        >
          {tr("discardRecoveryHelp")}
        </ContentDialog>
      )}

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
          {s.cliRunning && (
            <p role="status" className="mb-2 rounded border border-warn px-2 py-1 text-warn">
              {tr("cliRunningWarning", s.label)}
            </p>
          )}
          {switchError ? (
            <p
              role="alert"
              className="mb-2 rounded-[var(--radius-control)] border border-border bg-critical-bg px-2.5 py-1.5 text-ink"
            >
              <b className="font-semibold">{tr("actionFailed", verb)}</b>{" "}
              <span className="text-ink-2">{switchError}</span>
            </p>
          ) : null}
          <p className="wrap-anywhere">
            {tr("loginChange", s.label, accountIdentity(confirmTarget, accounts))}{" "}
            {p === "agy" ? tr("quitAgy") : tr("restartCli")}{" "}
            {s.authenticated ? tr("saveBeforeSwitch") : tr("restoreSaved")}
          </p>
          <ComparisonRows status={s} current={current} target={confirmTarget} now={now} metric={metric} />
        </ContentDialog>
      ) : null}
    </div>
  );
}

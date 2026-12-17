import { useId, useLayoutEffect, useRef, useState } from "react";
import type { AppActions } from "@/lib/actions";
import { accountIdentity, accountPlan, accountTimestamp, identityTag, readingOf } from "@/lib/account-display";
import { tr } from "@/lib/i18n";
import { groupPreviousLogins, isPreviousLogin, savedTimeLabel } from "@/lib/saved-logins";
import type { AppSettings, ExpectedLogin, ProviderStatus, SavedAccount, UsageWindow } from "@/lib/types";
import { quotaText, severityOf } from "@/lib/view";
import { Button, IconButton, Icons } from "./controls";

interface AccountListProps {
  accounts: SavedAccount[];
  actions: AppActions;
  accountBusy: boolean;
  canRemove: boolean;
  canSwitch: boolean;
  currentWindows: UsageWindow[];
  now: number;
  onSwitch: (a: SavedAccount) => void;
  restoring: boolean;
  settings?: AppSettings;
  source: ExpectedLogin;
  status: ProviderStatus;
}

const failureKey = { expired: "savedExpired", rate_limited: "savedThrottled", failed: "savedFailed" } as const;

function AccountRow({
  account,
  list,
  editing,
  onEdit,
}: {
  account: SavedAccount;
  list: AccountListProps;
  editing: boolean;
  onEdit: (id: string | null) => void;
}) {
  const {
    accounts,
    actions,
    accountBusy,
    canSwitch,
    canRemove,
    currentWindows,
    now,
    onSwitch,
    restoring,
    settings,
    source,
    status,
  } = list;
  const provider = status.provider;
  const previous = isPreviousLogin(provider, account) ? savedTimeLabel(account.savedAt) : null;
  const unreadable = account.storageState === "unreadable";
  const identity = [accountIdentity(account, accounts), previous].filter(Boolean).join(" · ");
  const name = unreadable ? tr("unreadableAccount") : account.alias || account.email || tr("unnamedAccount");
  const livePlan = account.current && status.activeAccountId === account.id ? status.account?.plan : null;
  const plan = accountPlan(livePlan ?? account.plan, status.label);
  const extra = [identityTag(account, accounts), account.alias && account.email, account.organization, previous]
    .filter(Boolean)
    .join(" · ");
  const windows = account.current ? currentWindows : account.windows;
  const reading = readingOf(windows, now);
  const observed = account.current && windows === status.windows ? status.lastSuccessAt : account.checkedAt;
  const time = accountTimestamp(reading, observed, now);
  const failure = !account.current && account.checkError ? tr(failureKey[account.checkError]) : null;
  const metric = settings?.displayMetric ?? "remaining";
  const value =
    reading.kind === "value"
      ? quotaText(reading.window, metric)
      : tr(reading.kind === "unknown" ? "checkNeeded" : "noHistory");
  const period = reading.kind === "value" ? reading.window.label : null;
  const tone =
    !failure && reading.kind === "value" && reading.window.freshness === "fresh"
      ? severityOf(reading.remaining, settings)
      : "";
  const aliasKey = "alias:" + provider;
  const aliasBusy = actions.pending(aliasKey);
  const editButton = useRef<HTMLButtonElement>(null);
  const restoreEditFocus = useRef(false);
  const closeEditor = () => {
    restoreEditFocus.current = true;
    onEdit(null);
  };
  useLayoutEffect(() => {
    if (editing || aliasBusy || !restoreEditFocus.current) return;
    restoreEditFocus.current = false;
    if (document.activeElement === document.body) editButton.current?.focus({ preventScroll: true });
  }, [editing, aliasBusy]);

  return (
    <div role="listitem" className="account-row" data-current={account.current}>
      <div className="account-info">
        <div className="account-ident">
          {unreadable ? (
            <strong className="text-warn">{name}</strong>
          ) : (
            <button
              ref={editButton}
              type="button"
              data-account-action="alias"
              className="account-name"
              title={identity}
              aria-label={tr("accountAliasLabel", identity)}
              aria-expanded={editing}
              disabled={aliasBusy}
              onClick={() => {
                if (actions.error(aliasKey)) actions.dismiss(aliasKey);
                onEdit(editing ? null : account.id);
              }}
            >
              {name}
            </button>
          )}
          {!unreadable && plan && (
            <span className="badge" title={plan}>
              {plan}
            </span>
          )}
        </div>
        {extra && (
          <span className="account-meta copyable" title={extra}>
            {extra}
          </span>
        )}
        {unreadable ? (
          <span className="text-xs text-warn wrap-anywhere">{account.storageError ?? tr("damaged")}</span>
        ) : (
          <div className="account-reading">
            <span
              className={`account-usage ${tone}`}
              title={period ? tr("limitReading", period, value) : value}
            >
              {value}
            </span>
            {period && (
              <span className="account-period" title={period}>
                {period}
              </span>
            )}
            {time.text && (
              <span className="account-detail" title={time.title ?? time.text}>
                {time.text}
              </span>
            )}
          </div>
        )}
        {failure && (
          <span role="status" className="text-xs text-warn">
            {failure}
          </span>
        )}
      </div>
      <div className="account-actions">
        {account.current ? (
          <span className="account-current">
            {Icons.check}
            {tr("inUse")}
          </span>
        ) : (
          <>
            {canSwitch && !unreadable && (
              <button
                type="button"
                data-account-action="switch"
                className="switch-btn"
                disabled={accountBusy}
                title={tr(restoring ? "restoreTarget" : "switchTarget", identity)}
                aria-label={tr(restoring ? "restoreTarget" : "switchTarget", identity)}
                onClick={() => onSwitch(account)}
              >
                {tr(restoring ? "restore" : "switch")}
              </button>
            )}
            {canRemove && (
              <IconButton
                data-account-action="remove"
                label={tr("deleteSaved", identity)}
                disabled={accountBusy}
                onClick={() => actions.remove(provider, account.id, identity, source)}
              >
                {Icons.trash}
              </IconButton>
            )}
          </>
        )}
      </div>
      {editing && !unreadable && (
        <AliasEditor
          alias={account.alias ?? ""}
          pending={aliasBusy}
          error={actions.error(aliasKey)}
          onClose={closeEditor}
          onSave={(value) => actions.setAccountAlias(provider, account.id, value)}
        />
      )}
    </div>
  );
}

function AliasEditor({
  alias,
  pending,
  error,
  onClose,
  onSave,
}: {
  alias: string;
  pending: boolean;
  error: string | null;
  onClose: () => void;
  onSave: (value: string | null) => Promise<boolean>;
}) {
  const [draft, setDraft] = useState(alias);
  const errorId = useId();
  const input = useRef<HTMLInputElement>(null);
  useLayoutEffect(() => {
    if (
      !pending &&
      error &&
      (document.activeElement === document.body || input.current?.form?.contains(document.activeElement))
    )
      input.current?.focus({ preventScroll: true });
  }, [pending, error]);
  const tooLong = Array.from(draft.trim()).length > 64;
  const message = tooLong ? tr("aliasLength") : error;
  return (
    <form
      className="account-editor"
      onSubmit={async (event) => {
        event.preventDefault();
        if (!tooLong && !pending && (await onSave(draft.trim() || null))) onClose();
      }}
      onKeyDown={(event) => {
        if (event.key === "Escape" && !event.nativeEvent.isComposing) {
          event.preventDefault();
          if (!pending) onClose();
        }
      }}
    >
      <input
        ref={input}
        autoFocus
        className="field"
        type="text"
        aria-label={tr("accountAliasField")}
        readOnly={pending}
        aria-invalid={tooLong || undefined}
        aria-describedby={message ? errorId : undefined}
        value={draft}
        onChange={(event) => setDraft(event.target.value)}
      />
      <Button type="submit" variant="accent" disabled={tooLong || pending}>
        {tr("aliasSave")}
      </Button>
      <Button disabled={pending} onClick={onClose}>
        {tr("cancel")}
      </Button>
      {message && (
        <p id={errorId} role="alert" className="w-full text-xs text-critical">
          {message}
        </p>
      )}
    </form>
  );
}

export function SavedAccounts(props: AccountListProps) {
  const { accounts, status, actions } = props;
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set());
  const [editing, setEditing] = useState<string | null>(null);
  const groupId = useId();
  const { individual, groups, visibleAccounts } = groupPreviousLogins(status.provider, accounts, expanded);
  const aliasError = actions.error("alias:" + status.provider);
  const row = (account: SavedAccount) => (
    <AccountRow
      key={account.id}
      account={account}
      list={props}
      editing={account.id === editing}
      onEdit={setEditing}
    />
  );

  return (
    <>
      {aliasError && !visibleAccounts.some((a) => a.id === editing) && (
        <div role="alert" className="flex items-center justify-between gap-2 text-xs text-critical">
          <span>{aliasError}</span>
          <IconButton
            label={tr("dismissSettingError")}
            onClick={() => actions.dismiss("alias:" + status.provider)}
          >
            {Icons.close}
          </IconButton>
        </div>
      )}
      <div className="card account-list" role="list" aria-label={tr("providerAccounts", status.label)}>
        {individual.filter((account) => account.current).map(row)}
        {individual.filter((account) => !account.current).map(row)}
        {groups.map((group, index) => {
          const open = expanded.has(group.email);
          const id = groupId + "-previous-" + index;
          return (
            <div role="listitem" key={group.email}>
              <button
                className="previous-toggle"
                type="button"
                aria-expanded={open}
                aria-controls={id}
                onClick={() => {
                  const next = new Set(expanded);
                  if (open) next.delete(group.email);
                  else next.add(group.email);
                  setExpanded(next);
                }}
              >
                {Icons.chevronDown}
                <span className="min-w-0 truncate" title={group.email}>
                  {group.email}
                </span>
                <span className="ml-auto shrink-0">{tr("previousCount", group.accounts.length)}</span>
              </button>
              <div id={id} hidden={!open}>
                {open && (
                  <>
                    <p className="px-3 pb-2 text-xs text-ink-2">{tr("previousHelp")}</p>
                    <div
                      role="list"
                      aria-label={tr("previousFor", group.email)}
                      className="border-t border-border"
                    >
                      {group.accounts.map(row)}
                    </div>
                  </>
                )}
              </div>
            </div>
          );
        })}
      </div>
    </>
  );
}

import { tr, type MessageKey } from "@/lib/i18n";
// Notification center model: every problem the flyout knows about, as one sorted list.
//
// Screens no longer show their own InfoBars; problems pile up here instead and the footer
// bell shows how many there are. Sources: low limits (alerts.ts, persistent dismissals with
// hysteresis), provider states (signed out, lookup failed, old values, unfinished switch…),
// failed commands, native notices and app-level problems.
//
// Dismissing a state issue hides it until it changes: the dismissal stores the issue's
// `signature` (what the problem is, never ticking text like retry clocks), and the issue
// shows again once its signature differs or it cleared and came back.
import { alertText, collectAlerts, severityWord, visibleAlerts, type Alert, type Dismissed } from "./alerts";
import type { Route } from "./actions";
import type { RestoredNotice } from "./alert-storage";
import { fmtRelative } from "./format";
import { awaitingAgyIdentity } from "./saved-logins";
import type { Provider, StatusData } from "./types";
import {
  canSwitchAccounts,
  LOGIN_HINT,
  SERVICE_NAME,
  lookupDisabled,
  lookupFeedback,
  stateWord,
  summarize,
} from "./view";

export type IssueSeverity = "critical" | "caution" | "info";

export type IssueAction =
  | { kind: "refresh"; label: string; provider?: Provider }
  | { kind: "recover"; label: string; provider: Provider }
  | { kind: "login"; label: string; provider: Provider }
  | { kind: "open"; label: string; route: Route }
  | { kind: "dismissNotice"; label: string };

/** How a dismissal is stored; absent = cannot be dismissed. */
export type IssueDismiss =
  | { kind: "alert"; alert: Alert }
  | { kind: "state" }
  | { kind: "command"; key: string }
  | { kind: "notices"; id: number }
  | { kind: "restored"; notice: RestoredNotice };

export interface Issue {
  /** Stable across snapshots: `limit:<key>`, `state:<provider>:<what>`, `command:<key>`, `notice:<i>`, `app:<what>`. */
  id: string;
  severity: IssueSeverity;
  provider?: Provider;
  title: string;
  message: string;
  action?: IssueAction;
  dismissable: boolean;
  dismiss?: IssueDismiss;
  /** What the problem is; a state dismissal holds while this stays the same. */
  signature: string;
  /** When it happened (ms); 0 = unknown. Orders issues of the same severity. */
  at: number;
}

/** id -> signature of state issues the user hid. */
export type HiddenIssues = Record<string, string>;

export interface IssueInput {
  data: StatusData;
  /** Failed commands with their failure time (status-store commandFailures). */
  failures: { key: string; error: string; at: number }[];
  /** Persistent limit-alert dismissals (already reconciled). */
  dismissedAlerts: Dismissed;
  hidden: HiddenIssues;
  restoredNotices?: RestoredNotice[];
  now: number;
}

const RANK: Record<IssueSeverity, number> = { critical: 0, caution: 1, info: 2 };

/** Readable command names, so a failure says which action it belongs to. */
export const COMMAND_LABELS: Record<string, MessageKey> = {
  displayMetric: "settingsMetric",
  theme: "interfaceTheme",
  thresholds: "alertsSetting",
  allowAgyCli: "allowAgyFallback",
  shortcut: "globalHotkey",
  overlayMonitor: "monitorLabel",
  updates: "checkUpdateVersion",
  leftovers: "deleteLeftovers",
  quit: "quitApplication",
  checkSaved: "checkAllSaved",
  discard: "discardRecoveryAction",
  alias: "accountAliasField",
  folder: "dataFolder",
  options: "settings",
  login: "loginTerminal",
  windowPinned: "pinWindow",
  close: "closeWindow",
  resetAlerts: "resetAlerts",
  overlayOpacity: "overlayOpacity",
  overlayPosition: "overlayPosition",
  language: "changeLanguage",
  refresh: "refresh",
  saving: "savingSetting",
  switch: "switchAccount",
  remove: "removeAccount",
  recover: "recoverLogin",
  taskbar: "taskbarDisplay",
  window: "taskbarLimit",
  pin: "pinFolder",
  interval: "refreshInterval",
  autostart: "autostartSetting",
  notifications: "alertsSetting",
  testNotification: "testNotification",
  widget: "readoutMode",
  notices: "dismissNotifications",
};

const SETTINGS_COMMANDS = new Set([
  "resetAlerts",
  "overlayOpacity",
  "overlayPosition",
  "language",
  "saving",
  "interval",
  "autostart",
  "notifications",
  "testNotification",
  "widget",
  "displayMetric",
  "theme",
  "thresholds",
  "allowAgyCli",
  "shortcut",
  "overlayMonitor",
  "updates",
  "leftovers",
  "quit",
]);
const PROVIDER_COMMANDS = new Set([
  "switch",
  "remove",
  "recover",
  "taskbar",
  "window",
  "pin",
  "checkSaved",
  "discard",
  "alias",
  "folder",
  "login",
  "options",
]);
const SEVERE_COMMANDS = new Set(["switch", "remove", "recover", "saving"]);
export const WIDGET_PROBLEMS = new Set([
  "no_space",
  "create_failed",
  "no_taskbar",
  "vertical",
  "unsupported",
  "overlay_failed",
]);

const PROVIDERS = new Set<string>(["claude", "codex", "agy"]);
const isProvider = (v: string | undefined): v is Provider => v != null && PROVIDERS.has(v);

/** "Claude 계정 전환 실패" / "새로고침 실패". */
export function commandTitle(key: string): string {
  const [cmd = key, target] = key.split(":");
  const label = tr(COMMAND_LABELS[cmd] ?? "action");
  return isProvider(target)
    ? tr("providerActionFailed", SERVICE_NAME[target], label)
    : tr("actionFailed", label);
}

const toMs = (iso: string | null | undefined) => {
  const t = iso ? Date.parse(iso) : NaN;
  return Number.isFinite(t) ? t : 0;
};

const open = (provider: Provider, label: string, section?: "accounts"): IssueAction => ({
  kind: "open",
  label,
  route: { name: "provider", provider, ...(section && { section }) },
});
const settingsAction = (): IssueAction => ({
  kind: "open",
  label: tr("openSettings"),
  route: { name: "settings" },
});

/** Every issue, hidden ones included (before `hidden` / limit dismissals are applied to states). */
export function rawIssues({ data, failures, dismissedAlerts, now, restoredNotices = [] }: IssueInput): Issue[] {
  const out: Issue[] = [];
  const snapshotAt = toMs(data.generatedAt);
  const summaries = new Map(data.providers.map((p) => [p.provider, summarize(p)]));

  // 1. Low limits.
  for (const a of visibleAlerts(collectAlerts(data.providers, data.settings), dismissedAlerts)) {
    const provider = a.key.split("\u001f")[0];
    const p = isProvider(provider) ? provider : undefined;
    const switchable = data.settings.accountSaving && p && (summaries.get(p)?.switchable ?? 0) > 0;
    out.push({
      id: `limit:${a.key}`,
      severity: a.severity === "critical" ? "critical" : "caution",
      provider: p,
      title: tr("limitIssueTitle", p ? SERVICE_NAME[p] : a.provider, a.label, severityWord(a)),
      message: alertText(a, now, data.settings.displayMetric),
      action: p && switchable ? open(p, tr("selectSwitch"), "accounts") : undefined,
      dismissable: true,
      dismiss: { kind: "alert", alert: a },
      signature: a.severity,
      at: snapshotAt,
    });
  }

  // 2. Provider states.
  const recoverFailed = new Set<string>();
  for (const p of data.providers) {
    const s = summaries.get(p.provider);
    if (!s) continue;
    const name = SERVICE_NAME[p.provider];
    // Same time for every snapshot issue, so their order never jumps between polls.
    const at = snapshotAt;
    const state = (what: string, issue: Omit<Issue, "id" | "provider" | "dismissable" | "dismiss" | "at">) =>
      out.push({
        id: `state:${p.provider}:${what}`,
        provider: p.provider,
        dismissable: true,
        dismiss: { kind: "state" },
        at,
        ...issue,
        signature: JSON.stringify([
          p.issueAccount ?? p.activeAccountId,
          p.issueHome ?? p.home ?? p.pinnedHome ?? null,
          issue.signature,
        ]),
      });

    if (
      p.resetAlertsPaused &&
      (!p.error || (!p.error.retryable && ["expired", "auth"].includes(p.error.code)))
    ) {
      state("reset-paused", {
        severity: "caution",
        title: tr("resetPausedTitle", name),
        message: tr("resetPausedMessage"),
        action: { kind: "login", provider: p.provider, label: tr("loginAgainTerminal") },
        signature: "reset-paused",
      });
    }
    if (p.recoveryPending) {
      const err = failures.find((f) => f.key === `recover:${p.provider}`)?.error ?? null;
      if (err) recoverFailed.add(`recover:${p.provider}`);
      out.push({
        id: `state:${p.provider}:recovery`,
        provider: p.provider,
        at,
        dismissable: false,
        severity: "critical",
        title: tr("switchUnfinished", name),
        message: err ? tr("recoveryFailed", err) : tr("recoverPrevious"),
        action: { kind: "recover", label: tr("recoverLogin"), provider: p.provider },
        signature: "recovery",
      });
    }
    switch (s.state) {
      case "missingPin":
        state("folder", {
          severity: "caution",
          title: tr("folderDisconnected", name),
          message: stateWord(s.state),
          action: open(p.provider, tr("folderSettings")),
          signature: "missingPin",
        });
        break;
      case "loggedOut": {
        const saved =
          data.settings.accountSaving && canSwitchAccounts(p)
            ? p.accounts.filter((a) => a.storageState === "ok").length
            : 0;
        state("auth", {
          severity: saved ? "caution" : "info",
          title: tr("providerSignedOut", name),
          message: saved ? tr("restoreAccounts", saved) : tr(LOGIN_HINT[p.provider]),
          action: saved ? open(p.provider, tr("selectRestore"), "accounts") : open(p.provider, tr("loginHow")),
          signature: `loggedOut\u001f${saved > 0}`,
        });
        break;
      }
      case "authError":
        state("auth", {
          severity: "critical",
          title: tr("providerLoginNeeded", name),
          message: p.authError || tr(LOGIN_HINT[p.provider]),
          action: open(p.provider, tr("loginHow")),
          signature: `authError\u001f${p.authState}\u001f${p.issueIds?.auth ?? ""}`,
        });
        break;
      case "error": {
        const feedback = lookupFeedback(p, now);
        state("fetch", {
          severity: "info",
          title: feedback.login
            ? tr("providerLoginNeeded", name)
            : lookupDisabled(p)
              ? tr("lookupOff", name)
              : feedback.waiting
                ? tr("providerPaused", name)
                : tr("providerLookupFailed", name),
          message: feedback.message,
          action: feedback.login
            ? open(p.provider, tr("loginHow"))
            : feedback.canRetry
              ? { kind: "refresh", label: tr("refresh"), provider: p.provider }
              : undefined,
          signature: JSON.stringify(["error", feedback.waiting, p.error?.code, p.issueIds?.fetch ?? null]),
        });
        break;
      }
      case "stale":
        state("fetch", {
          severity: "info",
          title: tr("providerPrevious", name),
          message: tr(
            "someStale",
            p.lastSuccessAt ? tr("lastCheckedSuffix", fmtRelative(p.lastSuccessAt, now)) : "",
          ),
          action: { kind: "refresh", label: tr("refresh"), provider: p.provider },
          signature: "stale",
        });
        break;
      default:
        break;
    }
    if (p.storageError) {
      const waiting = data.settings.accountSaving && awaitingAgyIdentity(p);
      state("storage", {
        severity: waiting ? "info" : "caution",
        title: waiting ? tr("savingDeferred", name) : tr("accountSaveError", name),
        message: p.storageError,
        action: waiting
          ? { kind: "refresh", label: tr("refreshAll") }
          : data.settings.accountSaving
            ? open(p.provider, tr("open"))
            : settingsAction(),
        signature: JSON.stringify([waiting, p.issueIds?.storage ?? null]),
      });
    }
    if (p.taskbarWindowMissing) {
      state("taskbar-window", {
        severity: "info",
        title: tr("taskbarLimitChanged", name),
        message: tr("limitChangedHelp"),
        action: open(p.provider, tr("chooseLimit")),
        signature: `missing-window\u001f${p.taskbarWindow ?? ""}`,
      });
    }
  }

  // 3. Failed commands.
  for (const f of failures) {
    if (recoverFailed.has(f.key)) continue;
    const [cmd = f.key, target] = f.key.split(":");
    const provider = isProvider(target) ? target : undefined;
    let action: IssueAction | undefined;
    if (cmd === "refresh")
      action = provider
        ? { kind: "refresh", provider, label: tr("serviceRefresh") }
        : { kind: "refresh", label: tr("refreshAll") };
    else if (provider && PROVIDER_COMMANDS.has(cmd)) action = open(provider, tr("open"));
    else if (SETTINGS_COMMANDS.has(cmd)) action = settingsAction();
    out.push({
      id: `command:${f.key}`,
      severity: SEVERE_COMMANDS.has(cmd) ? "critical" : "caution",
      provider,
      title: commandTitle(f.key),
      message: f.error,
      action,
      dismissable: true,
      dismiss: { kind: "command", key: f.key },
      signature: String(f.at),
      at: f.at,
    });
  }

  // 4. Native notices retain their individual dismissal IDs.
  data.notices.forEach((n, i) => {
    out.push({
      id: n.id === undefined ? `notice:legacy:${i}` : `notice:${n.id}`,
      severity: n.level === "error" ? "critical" : "info",
      title: n.level === "error" ? tr("appError") : tr("notice"),
      message: n.message,
      dismissable: n.id !== undefined,
      dismiss: n.id === undefined ? undefined : { kind: "notices", id: n.id },
      signature: String(n.id ?? i),
      at: snapshotAt,
    });
  });
  for (const notice of restoredNotices) {
    out.push({
      id: notice.id,
      severity: notice.level === "error" ? "critical" : "info",
      title: tr(notice.level === "error" ? "appError" : "notice"),
      message: notice.message,
      dismissable: true,
      dismiss: { kind: "restored", notice },
      signature: notice.id,
      at: notice.at,
    });
  }

  // 5. App-level problems.
  if (data.notificationError) {
    out.push({
      id: "app:notification",
      severity: "caution",
      title: tr("notificationFailed"),
      message: tr("allowNotifications", data.notificationError),
      action: settingsAction(),
      dismissable: true,
      dismiss: { kind: "state" },
      signature: data.notificationErrorId ?? "notification",
      at: snapshotAt,
    });
  }
  if (data.settings.readoutMode !== "off" && WIDGET_PROBLEMS.has(data.widget.code)) {
    out.push({
      id: "app:widget",
      severity: "info",
      title: tr(data.widget.code === "overlay_failed" ? "readoutProblem" : "taskbarProblem"),
      message: data.widget.message || (data.widget.code === "overlay_failed" ? "" : tr("taskbarFailed")),
      action: settingsAction(),
      dismissable: true,
      dismiss: { kind: "state" },
      signature: JSON.stringify([data.widget.code, data.widget.reason ?? null]),
      at: snapshotAt,
    });
  }
  return out;
}

const sortIssues = (issues: Issue[]) =>
  issues
    .map((issue, i) => ({ issue, i }))
    .sort((a, b) => RANK[a.issue.severity] - RANK[b.issue.severity] || b.issue.at - a.issue.at || a.i - b.i)
    .map((x) => x.issue);

/** Visible issues: most severe first, then newest. */
export function collectIssues(input: IssueInput, raw = rawIssues(input)): Issue[] {
  return sortIssues(raw.filter((i) => i.dismiss?.kind !== "state" || input.hidden[i.id] !== i.signature));
}

/** Hide state issues until they change. Other kinds are dismissed by their own store. */
export function hideIssues(hidden: HiddenIssues, issues: Issue[]): HiddenIssues {
  const next = { ...hidden };
  for (const i of issues) if (i.dismiss?.kind === "state") next[i.id] = i.signature;
  return next;
}

/**
 * Forget hidden entries whose issue changed or cleared, so it shows again next time.
 * Returns the same object when nothing changed.
 */
export function pruneHidden(hidden: HiddenIssues, input: IssueInput, raw?: Issue[]): HiddenIssues {
  const ids = Object.keys(hidden);
  if (!ids.length) return hidden;
  const live = new Map(
    (raw ?? rawIssues(input)).filter((i) => i.dismiss?.kind === "state").map((i) => [i.id, i.signature]),
  );
  const next: HiddenIssues = {};
  let changed = false;
  for (const id of ids) {
    if (live.get(id) === hidden[id]) next[id] = hidden[id] as string;
    else changed = true;
  }
  return changed ? next : hidden;
}

/** Issues that need attention (critical / caution) vs. informational ones. */
export const needsAttention = (i: Issue) => i.severity !== "info";

/** Bell badge: count and whether anything is critical. */
export function badgeOf(issues: Issue[]): { count: number; critical: boolean } {
  return {
    count: issues.filter(needsAttention).length,
    critical: issues.some((i) => i.severity === "critical"),
  };
}

/** Screen-reader name of the bell: "알림 3개, 긴급 1개" / "알림 없음". */
export function bellLabel(issues: Issue[]): string {
  if (!issues.length) return tr("noAlerts");
  const { count } = badgeOf(issues);
  return tr("bellAttentionCount", count, issues.length - count);
}

/**
 * Text to announce for issues that just appeared (critical / caution only, titles only, so
 * ticking messages never re-announce). `seen` = ids shown before.
 */
export const announcementKey = (i: Issue) => `${i.id}\u001e${i.severity}`;

export function newlyAppeared(issues: Issue[], seen: ReadonlySet<string>): string {
  const fresh = issues.filter((i) => needsAttention(i) && !seen.has(announcementKey(i)));
  return fresh.length ? tr("newAlerts", fresh.map((i) => i.title).join(", ")) : "";
}

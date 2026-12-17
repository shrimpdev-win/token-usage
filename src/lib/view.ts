import { getLocale, tr, type MessageKey } from "@/lib/i18n";
// View model shared by the Fluent screens: per-provider summary and row texts.
import { quotaSeverity, type AlertThresholds } from "./alerts";
import type { DisplayMetric, Provider, ProviderStatus, UsageWindow } from "./types";
import { floorRemaining, fmtClock, fmtMetric, fmtResetAt, observationClock, remainingOf } from "./format";
import { isExpired } from "./freshness";

export type ToneLevel = "critical" | "serious" | "warn" | "good";

export interface Tone {
  level: ToneLevel;
  /** Status word, so state never relies on color alone. */
  word: string;
  /** Shape cue: ■ 소진 임박, ▲ 부족, ◐ 보통, ● 여유. */
  symbol: string;
  /** Tailwind text color class; meters use it as currentColor. */
  text: string;
}

/** Tone is driven by what is LEFT, not by what was used. */
export function toneOf(remaining: number, thresholds?: AlertThresholds): Tone {
  const severity = quotaSeverity(remaining, thresholds);
  if (severity === "critical")
    return { level: "critical", word: tr("criticalQuota"), symbol: "■", text: "text-critical" };
  if (severity === "warn") return { level: "serious", word: tr("low"), symbol: "▲", text: "text-serious" };
  if (remaining <= 50) return { level: "warn", word: tr("moderateQuota"), symbol: "◐", text: "text-warn" };
  return { level: "good", word: tr("healthyQuota"), symbol: "●", text: "text-good" };
}

export const SERVICE_NAME: Record<Provider, string> = {
  claude: "Claude Code",
  codex: "Codex",
  agy: "Antigravity",
};

/** What to run in a terminal to sign in again. */
export const LOGIN_HINT: Record<Provider, MessageKey> = {
  claude: "claudeLogin",
  codex: "codexLogin",
  agy: "agyLogin",
};

const PLAN: Record<string, string> = {
  max: "Max",
  pro: "Pro",
  plus: "Plus",
  team: "Team",
  enterprise: "Enterprise",
  free: "Free",
};
export const planName = (p: string) => PLAN[p.toLowerCase()] ?? p;

/**
 * Overall state of one provider, in the order the user has to care about it:
 * signed out / unreadable login > lookup failed > values old > loading > numbers.
 */
export type ProviderState =
  "notInstalled" | "missingPin" | "readOnly" | "loggedOut" | "authError" | "error" | "stale" | "loading" | "ok";

export function missingPin(s: ProviderStatus): boolean {
  return !!s.pinnedHome && !s.homes.some((h) => h.pinned || h.id === s.pinnedHome);
}

export function canSwitchAccounts(s: ProviderStatus): boolean {
  return (
    s.accountActions?.switch !== false &&
    s.installed &&
    !missingPin(s) &&
    !s.recoveryPending &&
    (s.authState === "ok" || s.authState === "missing")
  );
}

export interface ProviderSummary {
  state: ProviderState;
  /** Most constraining window (lowest remaining), if any number is known. */
  lowest: UsageWindow | null;
  /** Rounded remaining % of `lowest`. */
  remaining: number | null;
  tone: Tone | null;
  /** Windows sorted by remaining, lowest first. */
  windows: UsageWindow[];
  /** Saved accounts this provider can switch to (readable, not current). */
  switchable: number;
}

/** Severity of a quota on the Command Rail palette (status dots, bars, badges). */
export type Severity = "good" | "warn" | "crit";

export function severityOf(remaining: number, thresholds?: AlertThresholds): Severity {
  const severity = quotaSeverity(remaining, thresholds);
  return severity === "critical" ? "crit" : severity === "warn" ? "warn" : "good";
}

/** The most used window whose value still applies (reset not passed); null when none does. */
export function primaryWindow(p: Pick<ProviderStatus, "windows">, now: number): UsageWindow | null {
  let low: UsageWindow | null = null;
  for (const w of p.windows) {
    if (!isExpired(w, now) && (!low || w.utilization > low.utilization)) low = w;
  }
  return low;
}

/**
 * Status dot of a service: critical when no trustworthy reading is possible (lookup or login
 * failure, disconnected folder, every value past its reset), else the lowest live window.
 */
export function serviceStatus(p: ProviderStatus, now: number, thresholds?: AlertThresholds): Severity | null {
  const state = summarize(p, thresholds).state;
  if (state === "error" && lookupDisabled(p)) return null;
  if (state === "error" || state === "authError" || state === "missingPin") return "crit";
  if (p.windows.length && p.windows.every((w) => isExpired(w, now))) return "crit";
  if (state === "loggedOut") return "warn";
  const w = primaryWindow(p, now);
  return w ? severityOf(remainingOf(w.utilization), thresholds) : null;
}

export function remainingRounded(w: UsageWindow): number {
  return floorRemaining(remainingOf(w.utilization));
}

export function summarize(s: ProviderStatus, thresholds?: AlertThresholds): ProviderSummary {
  const windows = [...s.windows].sort((a, b) => remainingOf(a.utilization) - remainingOf(b.utilization));
  const lowest = windows[0] ?? null;
  const remaining = lowest ? remainingRounded(lowest) : null;
  const switchable = canSwitchAccounts(s)
    ? s.accounts.filter((a) => !a.current && a.storageState === "ok").length
    : 0;
  const informationalOnly = s.error?.code === "cli_unavailable" && windows.length > 0;
  let state: ProviderState;
  if (missingPin(s)) state = "missingPin";
  else if (!s.installed) state = "notInstalled";
  else if (
    s.authState === "ephemeral" ||
    (s.authState === "missing" && s.accountActions?.switch === false && s.accountActions.save === false)
  )
    state = "readOnly";
  else if (s.authState === "missing") state = "loggedOut";
  else if (s.authState === "unreadable" || s.authState === "unidentified") state = "authError";
  else if ((s.error && !informationalOnly) || s.fetchState === "backoff") state = "error";
  else if (windows.some((w) => w.freshness !== "fresh")) state = "stale";
  else if (s.fetchState === "loading" && !windows.length) state = "loading";
  else state = "ok";
  return {
    state,
    lowest,
    remaining,
    tone: lowest ? toneOf(remainingOf(lowest.utilization), thresholds) : null,
    windows,
    switchable,
  };
}

/** Shared wording for the home card, tab label and provider details. */
export function stateWord(state: ProviderState): string {
  switch (state) {
    case "notInstalled":
      return tr("notInstalled");
    case "missingPin":
      return tr("pinMissing");
    case "readOnly":
      return tr("readOnly");
    case "loggedOut":
      return tr("signInNeeded");
    case "authError":
      return tr("checkLogin");
    case "error":
      return tr("lookupFailed");
    case "stale":
      return tr("previousValue");
    case "loading":
      return tr("checkingEllipsis");
    case "ok":
      return "";
  }
}

const DAY_MS = 86_400_000;
const startOfDay = (t: number) => {
  const d = new Date(t);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
};

/** Reset moment for tight spots: "17:46" today, "토 18:00" within a week, else "10. 30. 18:00"; "" when unknown. */
export function resetClock(iso: string | null, now: number): string {
  if (!iso) return "";
  const t = Date.parse(iso);
  if (!Number.isFinite(t)) return tr("unknownTime");
  const clock = fmtClock(iso);
  const days = Math.round((startOfDay(t) - startOfDay(now)) / DAY_MS);
  if (days === 0) return clock;
  if (days > 0 && days < 7)
    return `${new Date(t).toLocaleDateString(getLocale(), { weekday: "short" })} ${clock}`;
  return `${new Date(t).toLocaleDateString(getLocale(), { month: "numeric", day: "numeric" })} ${clock}`;
}

/** Secondary line of a service row: account email, else plan; null when neither is known. */
export function accountLine(p: ProviderStatus): string | null {
  if (p.account?.email) return p.account.email;
  return p.account?.plan ? planName(p.account.plan) : null;
}

/** Rounded percent USED of a window, clamped to 0-100 and coherent with remaining. */
export function usedOf(w: UsageWindow): number {
  return 100 - floorRemaining(remainingOf(w.utilization));
}

export function quotaText(w: Pick<UsageWindow, "utilization">, metric: DisplayMetric = "remaining"): string {
  return tr(metric === "used" ? "usedMetricLabel" : "remainingLabel", fmtMetric(w.utilization, metric));
}

/** Show when a displayed value was observed once it is old enough to refresh on open. */
export function readingClock(w: UsageWindow, fallback: string | null | undefined, now: number): string {
  const at = w.observedAt ?? fallback;
  if (w.freshness === "fresh" && now - Date.parse(at ?? "") < 5 * 60_000) return "";
  return observationClock(at, now);
}

/** "13:12 기준" when some value is not current, so an old number is never read as live; else null. */
export function asOfLabel(p: ProviderStatus, now = Date.now()): string | null {
  const old = p.windows.filter((w) => w.freshness !== "fresh");
  if (!old.length || old.length !== p.windows.length) return null;
  const times = old
    .map((w) => w.observedAt ?? p.lastSuccessAt)
    .filter((t): t is string => !!t && Number.isFinite(Date.parse(t)));
  if (times.length !== old.length || new Set(times).size !== 1) return null;
  return tr("asOf", observationClock(times[0], now));
}

/** Explain the absence of quota values on the home card. */
export function noValueText(state: ProviderState): string {
  return stateWord(state) || tr("noValue");
}

/** Screen-reader name of a service row: "Claude Code, a@b.com, 5시간 52% 사용 15:10 리셋, 7일 26% 사용. 상세 보기". */
export function serviceRowLabel(
  p: ProviderStatus,
  s: ProviderSummary,
  now: number,
  emptyText?: string,
  metric: DisplayMetric = "remaining",
): string {
  const parts = [p.label];
  const account = accountLine(p);
  if (account) parts.push(account);
  const asOf = asOfLabel(p, now);
  if (asOf) parts.push(asOf);
  if (p.windows.length && s.state !== "missingPin") {
    for (const w of p.windows) {
      if (isExpired(w, now)) {
        const observed = observationClock(w.observedAt ?? p.lastSuccessAt, now);
        parts.push(tr("expiredWindow", w.label, observed ? tr("lastObservation", observed) : ""));
        continue;
      }
      const clock = resetClock(w.resetsAt, now);
      const observed = asOf ? "" : readingClock(w, p.lastSuccessAt, now);
      const when = observed ? tr("asOfParenthesis", observed) : "";
      parts.push(
        tr(
          "windowUsageDetail",
          w.label,
          quotaText(w, metric),
          w.freshness === "stale" ? tr("staleSuffix", when) : when,
          clock ? tr("resetSuffix", clock) : "",
        ),
      );
    }
    // Previous readings stay on screen after a failed lookup: say why they are not current.
    if (emptyText && (s.state === "error" || s.state === "authError")) parts.push(emptyText);
  } else {
    parts.push(emptyText ?? ((s.state === "readOnly" && p.accountActions?.reason) || noValueText(s.state)));
  }
  return tr("viewDetails", parts.join(", "));
}

/** Lookups are switched off on purpose, so this is not a failure and retrying cannot help. */
export function lookupDisabled(p: ProviderStatus): boolean {
  return p.error?.code === "disabled" || p.error?.code === "live_disabled";
}

/** Keep the visible message focused. Provider pages have expandable sign-in steps. */
export function lookupFeedback(p: ProviderStatus, now: number) {
  const waiting = p.retryAt !== null && Date.parse(p.retryAt) > now;
  const login = p.error?.code === "expired" || p.error?.code === "auth";
  if (login && !waiting) {
    const message = p.error?.code === "expired" ? tr("signInExpired") : p.error?.message || tr("savedExpired");
    return { waiting, message, canRetry: true, login: true };
  }
  const parts = [p.error?.message ?? tr("lookupFailedHelp")];
  if (p.windows.length && p.windows.every((w) => isExpired(w, now))) parts.push(tr("expiredHelp"));
  else if (p.windows.some((w) => w.freshness === "stale")) parts.push(tr("staleHelp"));
  if (waiting) parts.push(tr("retryAfter", fmtResetAt(p.retryAt, now)));
  else if (p.error) {
    switch (p.error.code) {
      case "forbidden":
        parts.push(tr("checkPermissions"));
        break;
      case "unsupported":
        if (/API[ -]?(?:key|키|密钥|キー)/i.test(p.error.message)) parts.push(tr("subscriptionSignIn"));
        break;
    }
  }
  const noManualRetry =
    p.error?.code === "unsupported" ||
    lookupDisabled(p) ||
    (p.error?.code === "cli_unavailable" && p.windows.length > 0);
  return { waiting, message: parts.join(" · "), canRetry: !waiting && !noManualRetry, login: false };
}

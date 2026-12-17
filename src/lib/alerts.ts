import { tr } from "@/lib/i18n";
// Banner alerts: which limits are low right now, and which the user dismissed.
//
// Keys are provider + account + window, so dismissing one account's warning never hides
// another's. Only fresh readings alert. A dismissed warning shows again if it worsens to
// critical, and a dismissal is forgotten once that alert clears.
//
// `reconcile` adds hysteresis on top of `prune`: a dismissal survives small wobbles around
// the threshold (and stale/missing readings) and is only forgotten once the limit clearly
// recovers, e.g. after its window resets. That keeps one warning per reset window.
import { ALERT_REMAINING_CRITICAL, ALERT_REMAINING_WARN } from "@/config/alerts";
import { fmtMetric, fmtResetFull, remainingOf } from "./format";
import type { AppSettings, DisplayMetric, ProviderStatus } from "./types";
import { resolveWindowId } from "./window-id";

export type Severity = "warn" | "critical";

export interface Alert {
  key: string;
  provider: string;
  account: string | null;
  label: string;
  remaining: number;
  resetsAt: string | null;
  severity: Severity;
  cycleEnd?: number;
  observedAt?: number;
}

const RANK: Record<Severity, number> = { warn: 1, critical: 2 };

/** Points (percent remaining) a limit must recover past a threshold before it alerts again. */
export const ALERT_REARM_MARGIN = 5;

const keyOf = (provider: string, account: string, window: string) =>
  `${provider}\u001f${account}\u001f${window}`;

export type AlertThresholds = Pick<AppSettings, "warnPercent" | "criticalPercent">;
type AlertOptions = AlertThresholds & Pick<AppSettings, "mutedAlerts">;

/** Compare the unrounded remaining quota, regardless of the selected display metric. */
export function quotaSeverity(remaining: number, thresholds: AlertThresholds = {}): Severity | null {
  if (remaining <= (thresholds.criticalPercent ?? ALERT_REMAINING_CRITICAL)) return "critical";
  if (remaining <= (thresholds.warnPercent ?? ALERT_REMAINING_WARN)) return "warn";
  return null;
}

export function collectAlerts(providers: ProviderStatus[], settings: AlertOptions = {}): Alert[] {
  const out: Alert[] = [];
  for (const p of providers) {
    if (!p.activeAccountId || p.alertsMuted || settings.mutedAlerts?.includes(p.provider)) continue;
    for (const w of p.windows) {
      if (w.freshness !== "fresh") continue;
      const remaining = remainingOf(w.utilization);
      const severity = quotaSeverity(remaining, settings);
      if (severity === null) continue;
      out.push({
        key: keyOf(p.provider, p.issueAccount ?? p.activeAccountId, w.id),
        provider: p.label,
        account: p.account?.email ?? null,
        label: w.label,
        remaining,
        resetsAt: w.resetsAt,
        cycleEnd: w.cycleEnd ? Date.parse(w.cycleEnd) : undefined,
        observedAt: w.observedAt ? Date.parse(w.observedAt) : undefined,
        severity,
      });
    }
  }
  return out.sort((a, b) => a.remaining - b.remaining);
}

/** key -> the most severe level the user dismissed for it. */
type Dismissal = Severity | { level: Severity; end: number; observed?: number };
export type Dismissed = Record<string, Dismissal>;
const level = (d: Dismissal) => (typeof d === "string" ? d : d.level);

export function visibleAlerts(alerts: Alert[], dismissed: Dismissed): Alert[] {
  return alerts.filter((a) => {
    const d = dismissed[a.key];
    return !d || RANK[a.severity] > RANK[level(d)];
  });
}

export function dismiss(dismissed: Dismissed, alerts: Alert[]): Dismissed {
  const next = { ...dismissed };
  for (const a of alerts) {
    next[a.key] =
      a.cycleEnd !== undefined && Number.isFinite(a.cycleEnd)
        ? {
            level: a.severity,
            end: a.cycleEnd,
            observed: Number.isFinite(a.observedAt) ? a.observedAt : undefined,
          }
        : a.severity;
  }
  return next;
}

/** Forget dismissals whose alert has cleared, so a later drop shows again. */
export function prune(dismissed: Dismissed, alerts: Alert[]): Dismissed {
  const live = new Set(alerts.map((a) => a.key));
  const next: Dismissed = {};
  let changed = false;
  for (const [k, v] of Object.entries(dismissed)) {
    if (live.has(k)) next[k] = v;
    else changed = true;
  }
  return changed ? next : dismissed;
}

function mergeDismissal(a: Dismissal, b: Dismissal): Dismissal {
  const bestLevel: Severity = RANK[level(a)] >= RANK[level(b)] ? level(a) : level(b);
  if (typeof a === "string") return typeof b === "string" ? bestLevel : { ...b, level: bestLevel };
  if (typeof b === "string") return { ...a, level: bestLevel };
  const end = Math.max(a.end, b.end);
  const observed =
    a.observed !== undefined && b.observed !== undefined
      ? Math.max(a.observed, b.observed)
      : (a.observed ?? b.observed);
  return observed !== undefined ? { level: bestLevel, end, observed } : { level: bestLevel, end };
}

/**
 * Prune with hysteresis, against the full provider list (call on every status change).
 *
 * Per dismissed key: unknown (other account active, stale or missing reading) -> kept;
 * recovered past WARN + margin -> forgotten; a dismissed critical recovered past
 * CRITICAL + margin -> lowered to warn, so a new critical drop shows again.
 * Returns the same object when nothing changed.
 */
export function reconcile(
  dismissed: Dismissed,
  providers: ProviderStatus[],
  settings: AlertOptions = {},
  now = Date.now(),
): Dismissed {
  const warn = settings.warnPercent ?? ALERT_REMAINING_WARN;
  const critical = settings.criticalPercent ?? ALERT_REMAINING_CRITICAL;
  const current = new Map<string, ProviderStatus["windows"][number]>();
  for (const p of providers) {
    if (!p.activeAccountId) continue;
    for (const w of p.windows) {
      if (w.freshness === "fresh") current.set(keyOf(p.provider, p.issueAccount ?? p.activeAccountId, w.id), w);
    }
  }
  const merged = new Map<string, Dismissal>();
  let changed = false;
  for (const [original, v] of Object.entries(dismissed)) {
    if (typeof v === "object" && v.observed !== undefined && v.observed > now + 60_000) {
      changed = true;
      continue;
    }
    const [provider, account, ...suffix] = original.split("\u001f");
    const owner = providers.find(
      (p) => p.provider === provider && p.activeAccountId && (p.issueAccount ?? p.activeAccountId) === account,
    );
    const k =
      owner && account
        ? keyOf(owner.provider, account, resolveWindowId(suffix.join("\u001f"), owner.windows))
        : original;
    if (k !== original) changed = true;
    const existing = merged.get(k);
    merged.set(k, existing ? mergeDismissal(existing, v) : v);
  }
  const next: Dismissed = {};
  for (const [k, v] of merged.entries()) {
    const w = current.get(k);
    const r = w ? remainingOf(w.utilization) : undefined;
    let entry = v;
    const end = Date.parse(w?.cycleEnd ?? "");
    const observed = Date.parse(w?.observedAt ?? "");
    if (typeof v === "object" && v.observed !== undefined && observed < v.observed) {
      next[k] = v;
      continue;
    }
    if (Number.isFinite(observed) && end > observed) {
      if (typeof v === "object" && observed >= v.end && end > v.end + 60_000) {
        changed = true;
        continue;
      }
      if (typeof v === "string" || v.observed === undefined || observed > v.observed) {
        entry = { level: level(v), end: typeof v === "object" && observed >= v.end ? v.end : end, observed };
        changed = true;
      }
    }
    if (r !== undefined && r > warn + ALERT_REARM_MARGIN) {
      changed = true;
    } else if (r !== undefined && level(v) === "critical" && r > critical + ALERT_REARM_MARGIN) {
      next[k] = typeof entry === "string" ? "warn" : { ...entry, level: "warn" };
      changed = true;
    } else {
      next[k] = entry;
    }
  }
  return changed ? next : dismissed;
}

/** One-line alert copy: which limit, how much is left, and when it resets. */
export function alertText(a: Alert, now = Date.now(), metric: DisplayMetric = "remaining"): string {
  const who = a.account ? `${a.provider} (${a.account})` : a.provider;
  const reset = fmtResetFull(a.resetsAt, now);
  return tr(
    metric === "used" ? "alertQuotaUsed" : "alertQuota",
    who,
    a.label,
    fmtMetric(100 - a.remaining, metric),
    reset ? ` · ${reset}` : "",
  );
}

/** "소진" only when nothing is left; a low reading is "거의 소진", not exhausted. */
export function severityWord(a: Alert): string {
  if (a.remaining <= 0) return tr("depleted");
  return a.severity === "critical" ? tr("nearlyDepleted") : tr("low");
}

/** Read persisted dismissals, dropping anything that is not a known level. */
export function parseDismissed(raw: string | null): Dismissed {
  try {
    const v: unknown = JSON.parse(raw ?? "{}");
    if (!v || typeof v !== "object" || Array.isArray(v)) return {};
    return Object.fromEntries(
      Object.entries(v).filter(
        ([, s]) =>
          s === "warn" ||
          s === "critical" ||
          (s &&
            typeof s === "object" &&
            (s.level === "warn" || s.level === "critical") &&
            Number.isFinite(s.end) &&
            (s.observed === undefined || Number.isFinite(s.observed))),
      ),
    ) as Dismissed;
  } catch {
    return {};
  }
}

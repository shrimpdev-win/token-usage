import { tr } from "./i18n";
import { fmtRelative, observationClock, remainingOf } from "./format";
import { isExpired } from "./freshness";
import type { SavedAccount, UsageWindow } from "./types";
import { planName, remainingRounded } from "./view";

export type Reading =
  | { kind: "value"; window: UsageWindow; remaining: number }
  | { kind: "unknown"; window: UsageWindow }
  | { kind: "none" };

/** Find the tightest unexpired limit without sorting or copying saved history. */
export function readingOf(windows: UsageWindow[], now: number): Reading {
  let lowest: UsageWindow | undefined;
  for (const window of windows) {
    if (isExpired(window, now)) continue;
    if (!lowest || remainingOf(window.utilization) < remainingOf(lowest.utilization)) lowest = window;
  }
  if (lowest) return { kind: "value", window: lowest, remaining: remainingRounded(lowest) };
  return windows[0] ? { kind: "unknown", window: windows[0] } : { kind: "none" };
}

export function identityTag(a: SavedAccount, accounts: SavedAccount[]) {
  const duplicated =
    !a.email ||
    accounts.some((other) => other.id !== a.id && other.email?.toLowerCase() === a.email?.toLowerCase());
  return duplicated && a.maskedId ? "#" + a.maskedId : null;
}

export function accountIdentity(a: SavedAccount, accounts: SavedAccount[] = [a]): string {
  const name =
    a.storageState === "unreadable"
      ? tr("unreadableAccount")
      : [a.alias, a.email].filter(Boolean).join(" / ") || tr("unnamedAccount");
  return [name, a.organization, identityTag(a, accounts)].filter(Boolean).join(" · ");
}

/** Suppress provider names returned as a plan, e.g. "Antigravity". */
export function accountPlan(plan: string | null | undefined, label: string) {
  if (!plan || label.replace(/\s+CLI$/i, "").toLowerCase() === plan.trim().toLowerCase()) return null;
  return planName(plan);
}

export function accountTimestamp(reading: Reading, fallback: string | null, now: number) {
  const time = reading.kind === "none" ? fallback : (reading.window.observedAt ?? fallback);
  const previous =
    reading.kind === "value" && (reading.window.freshness !== "fresh" || reading.window.source === "local");
  const clock = observationClock(time, now);
  const relative = time && clock ? fmtRelative(time, now, true) : null;
  const text = previous
    ? relative
      ? tr("lastReading", relative)
      : tr("previousValue")
    : relative
      ? tr("checkedAgo", relative)
      : null;
  const title = clock ? (previous ? tr("previousSuffix", tr("asOfSuffix", clock)) : tr("asOf", clock)) : text;
  return { text, title };
}

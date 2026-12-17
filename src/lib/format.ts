import { getLocale, tr } from "@/lib/i18n";
import type { DisplayMetric } from "./types";
// Reuse formatters across quota cards and percentage menus. The active locale
// may change without a restart, and formatting must follow it immediately.
let formatters: ReturnType<typeof createFormatters> | undefined;
function createFormatters(locale: string) {
  return {
    locale,
    relative: new Intl.RelativeTimeFormat(locale),
    compactRelative: new Intl.RelativeTimeFormat(locale, { style: "narrow" }),
    percent: new Intl.NumberFormat(locale, { style: "percent", maximumFractionDigits: 0 }),
  };
}

function currentFormatters() {
  const locale = getLocale();
  if (formatters?.locale !== locale) formatters = createFormatters(locale);
  return formatters;
}

export function fmtPct(n: number, digits = 0): string {
  if (!digits) return currentFormatters().percent.format(n / 100);
  return new Intl.NumberFormat(getLocale(), {
    style: "percent",
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  }).format(n / 100);
}

export function fmtRelative(iso: string, now = Date.now(), compact = false): string {
  const t = Date.parse(iso);
  if (!Number.isFinite(t)) return "-";
  const diff = now - t;
  if (diff < -60_000) return fmtResetAt(iso, now);
  if (diff < 45_000) return tr("justNow");
  const relative = compact ? currentFormatters().compactRelative : currentFormatters().relative;
  if (diff < 59.5 * 60_000) return relative.format(-Math.round(diff / 60_000), "minute");
  if (diff < 23.5 * 3_600_000) return relative.format(-Math.round(diff / 3_600_000), "hour");
  if (diff < 6.5 * 86_400_000) return relative.format(-Math.round(diff / 86_400_000), "day");
  return new Date(t).toLocaleDateString(getLocale(), { month: "short", day: "numeric" });
}

export function duration(ms: number): string {
  const m = Math.ceil(ms / 60_000);
  if (m < 60) return tr("minutes", m);
  const h = Math.floor(m / 60);
  if (h < 24) return m % 60 ? tr("hoursMinutes", h, m % 60) : tr("hours", h);
  const d = Math.floor(h / 24);
  return h % 24 ? tr("daysHours", d, h % 24) : tr("days", d);
}

export type ResetInfo =
  | { kind: "none"; text: "" }
  | { kind: "invalid"; text: string }
  | { kind: "past"; text: string }
  | { kind: "future"; text: string };

/**
 * Reset time, told apart: none (no time given), invalid (unparseable), past (the
 * expected reset passed; the value needs a fresh lookup), future (countdown).
 */
export function fmtReset(iso: string | null | undefined, now = Date.now()): ResetInfo {
  if (!iso) return { kind: "none", text: "" };
  const t = Date.parse(iso);
  if (!Number.isFinite(t)) return { kind: "invalid", text: tr("unknownTime") };
  if (t <= now) return { kind: "past", text: tr("resetOverdue") };
  return { kind: "future", text: tr("untilReset", duration(t - now)) };
}

export function fmtClock(iso: string | null | undefined): string {
  if (!iso) return "-";
  const t = Date.parse(iso);
  if (!Number.isFinite(t)) return "-";
  return new Date(t).toLocaleTimeString(getLocale(), { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
}

/** Remaining percent from utilization, clamped to 0-100. */
export function remainingOf(utilization: number): number {
  return 100 - Math.max(0, Math.min(100, Number.isFinite(utilization) ? utilization : 100));
}

const DAY_MS = 86_400_000;

/** Calendar-day difference between two instants in local time (0 = same day). */
function dayDiff(t: number, now: number): number {
  const a = new Date(t);
  const b = new Date(now);
  return Math.round(
    (new Date(a.getFullYear(), a.getMonth(), a.getDate()).getTime() -
      new Date(b.getFullYear(), b.getMonth(), b.getDate()).getTime()) /
      DAY_MS,
  );
}

/** Absolute reset moment in Korean: "오늘 17:10", "내일 09:00", "10월 16일 (금) 13:00"; "" when unknown. */
export function fmtResetAt(iso: string | null | undefined, now = Date.now()): string {
  if (!iso) return "";
  const t = Date.parse(iso);
  if (!Number.isFinite(t)) return "";
  const clock = fmtClock(iso);
  const d = dayDiff(t, now);
  if (d === 0) return tr("todayAt", clock);
  if (d === 1) return tr("tomorrowAt", clock);
  const date = new Date(t).toLocaleDateString(getLocale(), {
    year: Math.abs(d) >= 365 ? "numeric" : undefined,
    month: "long",
    day: "numeric",
    weekday: "short",
  });
  return `${date} ${clock}`;
}

/** Full reset sentence for tooltips / screen readers: "리셋 오늘 17:10 (2시간 30분 후)". */
export function fmtResetFull(iso: string | null | undefined, now = Date.now()): string {
  const r = fmtReset(iso, now);
  if (r.kind !== "future") return r.text;
  return tr("resetFull", fmtResetAt(iso, now), duration(Date.parse(iso as string) - now));
}

// Percentages derived from fractions can fall just below an exact integer.
export const PERCENT_EPSILON = 1e-9;
export function floorRemaining(remaining: number): number {
  return Number.isFinite(remaining) ? Math.floor(Math.max(0, Math.min(100, remaining)) + PERCENT_EPSILON) : 0;
}

/** Use the same integer direction as the native taskbar. Thresholds use the original value. */
export function fmtRemaining(remaining: number): string {
  const whole = floorRemaining(remaining);
  return remaining > 0 && whole === 0 ? tr("underOne") : fmtPct(whole);
}

export function metricNumber(utilization: number, metric: DisplayMetric = "remaining"): number {
  const remaining = floorRemaining(remainingOf(utilization));
  return metric === "used" ? 100 - remaining : remaining;
}

export function fmtMetric(utilization: number, metric: DisplayMetric = "remaining"): string {
  return metric === "used" ? fmtPct(metricNumber(utilization, metric)) : fmtRemaining(remainingOf(utilization));
}

export function observationClock(iso: string | null | undefined, now: number): string {
  const at = iso ? Date.parse(iso) : NaN;
  if (!Number.isFinite(at)) return "";
  if (!dayDiff(at, now)) return fmtClock(iso);
  return `${new Date(at).toLocaleDateString(getLocale(), { year: "numeric", month: "numeric", day: "numeric" })} ${fmtClock(iso)}`;
}

import { tr } from "@/lib/i18n";
// One limit window as a quota card: label, reset, the value in the selected metric and one
// clean bar. Old or expired readings say so; nothing else (no markers, ticks or forecasts).
import { duration, fmtMetric, fmtResetFull, metricNumber, remainingOf } from "@/lib/format";
import { isExpired } from "@/lib/freshness";
import type { AlertThresholds } from "@/lib/alerts";
import type { DisplayMetric, Provider, UsageWindow } from "@/lib/types";
import { readingClock, quotaText, resetClock, severityOf, toneOf } from "@/lib/view";

export { isExpired } from "@/lib/freshness";

interface UsageRowProps {
  w: UsageWindow;
  provider: Provider;
  now: number;
  metric?: DisplayMetric;
  thresholds?: AlertThresholds;
  /** Exposed as a meter with full reset text (detail page); otherwise decorative. */
  meter?: boolean;
  /** When every stale window shares a timestamp, the group prints it once. */
  sharedNote?: boolean;
  fallbackAt?: string | null;
}

export function UsageRow({
  w,
  now,
  meter = false,
  sharedNote = false,
  fallbackAt,
  metric = "remaining",
  thresholds,
}: UsageRowProps) {
  const value = metricNumber(w.utilization, metric);
  const valueText = quotaText(w, metric);
  // Not current (a later lookup failed, read from disk, or reset passed): drawn dimmed.
  const expired = isExpired(w, now);
  const dim = w.freshness !== "fresh" || expired;
  const observed = readingClock(w, fallbackAt, now);
  const history = dim ? tr("previousSuffix", observed ? tr("asOfSuffix", observed) : "") : "";
  const clock = resetClock(w.resetsAt, now);
  const full = fmtResetFull(w.resetsAt, now);
  const remaining = remainingOf(w.utilization);
  const tone = toneOf(remaining, thresholds);
  const severity = severityOf(remaining, thresholds);
  const warning = !dim && (tone.level === "critical" || tone.level === "serious");
  const reset =
    clock && clock !== tr("unknownTime") && w.resetsAt
      ? meter
        ? tr("detailReset", clock, duration(Date.parse(w.resetsAt) - now))
        : tr("resetAtClock", clock)
      : clock;
  const note = expired ? (observed ? tr("lastSeenAt", observed) : "") : history;
  const a11y = !meter
    ? { "aria-hidden": true }
    : expired
      ? { "aria-label": [w.label, tr("checkNeeded"), full, note].filter(Boolean).join(", ") }
      : {
          role: "meter",
          "aria-label": w.label,
          "aria-valuemin": 0,
          "aria-valuemax": 100,
          "aria-valuenow": value,
          // A still-current value read a while ago keeps its time for screen readers only.
          "aria-valuetext": [valueText, history || (observed ? tr("asOf", observed) : ""), full]
            .filter(Boolean)
            .join(", "),
        };
  return (
    <div
      {...a11y}
      title={expired ? full : tr("limitReading", w.label, valueText)}
      className={`quota-card num${meter ? " usage-detail" : ""}`}
    >
      <div className="quota-top">
        <div className="quota-label-wrap">
          <span className="quota-name" title={w.label}>
            {w.label}
          </span>
          <span className="quota-reset" title={full || undefined}>
            {expired ? tr("resetPassed") : reset}
          </span>
          {note && (!sharedNote || expired) ? <small className="quota-note">{note}</small> : null}
        </div>
        {expired ? (
          <span className="quota-check">{tr("checkNeeded")}</span>
        ) : (
          <div className="quota-val">
            <span className={`quota-pct ${dim ? "text-ink-3" : warning ? tone.text : "text-ink"}`}>
              {warning ? <span aria-hidden>{tone.symbol} </span> : null}
              {fmtMetric(w.utilization, metric)}
            </span>
            <span className="quota-unit">{tr(metric === "used" ? "unitUsed" : "unitRemaining")}</span>
          </div>
        )}
      </div>
      {expired ? null : (
        <div className="bar-track">
          <span className={`fill bar-fill ${dim ? "stale" : severity}`} style={{ width: `${value}%` }} />
        </div>
      )}
    </div>
  );
}

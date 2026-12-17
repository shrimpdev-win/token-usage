import { tr } from "@/lib/i18n";
// Main flyout body: one full-width service strip per service with its most used window
// (big number, one clean bar, reset) and a summary of the others. A strip opens that
// service's detail; one without values shows a short inline status with a compact action.
// The shell renders the rail (services, notifications, settings, refresh) and the topbar.
import type { AppActions } from "@/lib/actions";
import { fmtMetric, metricNumber, remainingOf } from "@/lib/format";
import { isExpired } from "@/lib/freshness";
import { accountPlan } from "@/lib/account-display";
import type { AppSettings, DisplayMetric, ProviderStatus, StatusData } from "@/lib/types";
import {
  accountLine,
  asOfLabel,
  lookupDisabled,
  lookupFeedback,
  missingPin,
  noValueText,
  primaryWindow,
  resetClock,
  serviceRowLabel,
  severityOf,
  stateWord,
  summarize,
  type ProviderSummary,
} from "@/lib/view";
import { Button } from "./controls";
import { BrandMark } from "./provider-logo";

/** What to do next when a strip has no values to show. */
function emptyText(p: ProviderStatus, s: ProviderSummary, now: number, saving: boolean): string {
  if (s.state === "readOnly" && p.accountActions?.reason) return p.accountActions.reason;
  if (s.state === "notInstalled") return tr("installHow");
  if (s.state === "loggedOut") return saving && s.switchable > 0 ? tr("signInRestore") : tr("signInHow");
  if (s.state === "error") return lookupFeedback(p, now).message;
  return noValueText(s.state);
}

/** "48%" (or "<1%", never a misleading 0%) plus its unit word, in the selected metric. */
function metricParts(utilization: number, metric: DisplayMetric) {
  return { value: fmtMetric(utilization, metric), unit: tr(metric === "used" ? "unitUsed" : "unitRemaining") };
}

function ServiceStrip({
  p,
  now,
  settings,
  refreshing,
  actions,
}: {
  p: ProviderStatus;
  now: number;
  settings?: AppSettings;
  refreshing: boolean;
  actions: AppActions;
}) {
  const s = summarize(p, settings);
  const metric = settings?.displayMetric ?? "remaining";
  const account = accountLine(p);
  const plan = p.account?.email ? accountPlan(p.account.plan, p.label) : null;
  const primary = s.state === "missingPin" ? null : primaryWindow(p, now);
  const stale = !!primary && primary.freshness !== "fresh";
  const severity = primary && !stale ? severityOf(remainingOf(primary.utilization), settings) : null;
  // Expired windows are not current values: they never stand in as the secondary reading.
  const others = primary ? p.windows.filter((w) => w !== primary && !isExpired(w, now)) : [];
  const secondary = others[0];
  const empty = emptyText(p, s, now, settings?.accountSaving ?? true);
  const disabled = s.state === "error" && lookupDisabled(p);
  const blocked = (s.state === "error" && !disabled) || s.state === "authError";
  // No current value: explain why, with a compact next step where one exists.
  const inline = !primary
    ? p.windows.length && s.state !== "missingPin"
      ? { text: tr("checkNeeded"), tone: "neutral" }
      : {
          text: empty,
          tone: blocked || s.state === "missingPin" ? "" : s.state === "loggedOut" ? "caution" : "neutral",
        }
    : blocked || disabled
      ? { text: empty, tone: disabled ? "neutral" : "" }
      : null;
  const retry = s.state === "error" && lookupFeedback(p, now).canRetry;
  const asOf = asOfLabel(p, now);
  const reset = primary ? resetClock(primary.resetsAt, now) : "";
  const primaryMeta = primary
    ? [primary.label, reset && reset !== tr("unknownTime") ? tr("resetAtClock", reset) : reset, asOf]
        .filter(Boolean)
        .join(" · ")
    : "";
  const label = serviceRowLabel(p, s, now, empty, metric);
  const value = primary ? metricParts(primary.utilization, metric) : null;
  return (
    <li className={`service-strip${blocked || s.state === "missingPin" ? " is-error" : ""}`}>
      <button
        type="button"
        className="strip-main"
        data-nav={`provider:${p.provider}`}
        aria-label={label}
        onClick={() => actions.navigate({ name: "provider", provider: p.provider })}
      >
        <span aria-hidden className="strip-top">
          <span className="strip-id">
            <BrandMark provider={p.provider} large dim={s.state === "notInstalled"} />
            <span className="strip-meta">
              <span className="strip-name-row">
                <span className="strip-name" title={p.label}>
                  {p.label}
                </span>
                {plan && !stale && severity !== "warn" && severity !== "crit" ? (
                  <span className="badge" title={plan}>
                    {plan}
                  </span>
                ) : null}
                {severity === "crit" ? (
                  <span className="badge crit">{tr("badgeCrit")}</span>
                ) : severity === "warn" ? (
                  <span className="badge warn">{tr("badgeWarn")}</span>
                ) : null}
                {stale ? (
                  <span className="badge" title={stateWord("stale")}>
                    {tr("staleBadge")}
                  </span>
                ) : null}
              </span>
              {account ? (
                <span className="strip-email" title={account}>
                  {account}
                </span>
              ) : null}
            </span>
          </span>
          {value ? (
            <span className="strip-value num">
              <span className={`strip-pct ${stale ? "pct-dim" : `pct-${severity ?? "good"}`}`}>
                {value.value}
              </span>
              <span className="strip-unit">{value.unit}</span>
            </span>
          ) : null}
        </span>
        {primary ? (
          <>
            <span aria-hidden className="bar-track">
              <span
                className={`bar-fill ${stale ? "stale" : (severity ?? "good")}`}
                style={{ width: `${metricNumber(primary.utilization, metric)}%` }}
              />
            </span>
            <span aria-hidden className="strip-foot num">
              <span className="strip-primary-meta" title={primaryMeta}>
                {primaryMeta}
              </span>
              {secondary ? (
                <span className="strip-secondary-meta">
                  <span className="strip-sec-label" title={secondary.label}>
                    {secondary.label}
                  </span>
                  <span className="strip-sec-val">
                    {metricParts(secondary.utilization, metric).value}
                    {others.length > 1 ? ` · +${others.length - 1}` : ""}
                  </span>
                </span>
              ) : null}
            </span>
          </>
        ) : null}
      </button>
      {inline ? (
        <div className={`error-inline${inline.tone ? ` ${inline.tone}` : ""}`}>
          <span aria-hidden className="error-inline-text" title={inline.text}>
            {inline.text}
          </span>
          {retry ? (
            <button
              type="button"
              className="error-action"
              aria-label={`${p.label}: ${tr("serviceRefresh")}`}
              title={tr("serviceRefresh")}
              disabled={refreshing}
              onClick={() => actions.refresh(p.provider)}
            >
              {tr("retry")}
            </button>
          ) : null}
        </div>
      ) : null}
    </li>
  );
}

const STEPS = ["firstService", "firstLogin", "firstRefresh"] as const;

export function visibleProviders(data: StatusData) {
  const visible = data.providers.filter(
    (p) => !p.hidden && !data.settings?.hiddenProviders?.includes(p.provider),
  );
  return visible.length ? visible : data.providers.slice(0, 1);
}

export function Home({
  data,
  now,
  actions,
  refreshing = false,
}: {
  refreshing?: boolean;
  data: StatusData;
  now: number;
  actions: AppActions;
}) {
  const providers = visibleProviders(data);
  if (!providers.length) {
    return (
      <div className="card flex flex-col items-center gap-2 px-4 py-8 text-center">
        <p className="text-sm font-semibold">{tr("noServices")}</p>
        <p className="text-xs text-ink-2">
          {tr("noServicesHelp")} {tr("installHow")}
        </p>
        <Button disabled={refreshing} onClick={() => actions.refresh()}>
          {tr("checkAgain")}
        </Button>
      </div>
    );
  }
  return (
    <div className="home-list">
      {providers.every((p) => !p.authenticated && !missingPin(p)) ? (
        <div className="card flex flex-col gap-1.5 px-3 py-2.5 text-xs text-ink-2">
          <p>{tr("firstSteps")}</p>
          <ol className="list-decimal space-y-0.5 pl-5">
            {STEPS.map((step) => (
              <li key={step}>{tr(step)}</li>
            ))}
          </ol>
        </div>
      ) : null}
      <ul className="home-list">
        {providers.map((p) => (
          <ServiceStrip
            key={p.provider}
            p={p}
            now={now}
            settings={data.settings}
            refreshing={actions.refreshingFor?.(p.provider) ?? refreshing}
            actions={actions}
          />
        ))}
      </ul>
    </div>
  );
}

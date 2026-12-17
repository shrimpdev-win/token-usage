import { accountIdentity } from "@/lib/account-display";
import { observationClock } from "@/lib/format";
import { tr } from "@/lib/i18n";
import type { DisplayMetric, ProviderStatus, SavedAccount, UsageWindow } from "@/lib/types";
import { quotaText } from "@/lib/view";
import { resolveWindowId } from "@/lib/window-id";
import { isExpired } from "./usage-row";

function alignedHistory(current: UsageWindow[], saved: UsageWindow[]): UsageWindow[] {
  const resolved = saved.map((w) => resolveWindowId(w.id, current));
  return saved.map((w, i) => {
    const id = resolved[i]!;
    return id !== w.id && resolved.indexOf(id) === resolved.lastIndexOf(id) ? { ...w, id } : w;
  });
}

export function comparisonWindows(current: UsageWindow[], saved: UsageWindow[]) {
  return [...current, ...saved.filter((w) => !current.some((c) => c.id === w.id))];
}

export function ComparisonValue({
  w,
  now,
  fallback,
  metric = "remaining",
}: {
  metric?: DisplayMetric;
  w: UsageWindow | undefined;
  now: number;
  fallback?: string | null;
}) {
  if (!w) return <span className="text-ink-3">{tr("noHistory")}</span>;
  const clock = observationClock(w.observedAt ?? fallback, now);
  if (isExpired(w, now))
    return (
      <span className="text-ink-3">
        {tr("checkNeeded")}
        {clock ? <small className="block">{tr("lastSeenAt", clock)}</small> : null}
      </span>
    );
  const old = w.source === "local" || w.freshness === "stale";
  return (
    <span className="text-ink">
      {quotaText(w, metric)}
      {old ? (
        <small className="block">
          {tr("previousValue")}
          {clock ? tr("asOfSuffix", clock) : ""}
        </small>
      ) : null}
    </span>
  );
}

export function currentAccountWindows(s: ProviderStatus, current?: SavedAccount) {
  return s.activeAccountId !== null && s.windows.length ? s.windows : (current?.windows ?? []);
}

export function ComparisonRows({
  status: s,
  current,
  target,
  now,
  metric = "remaining",
}: {
  status: ProviderStatus;
  current?: SavedAccount;
  target: SavedAccount;
  now: number;
  metric?: DisplayMetric;
}) {
  const currentWindows = currentAccountWindows(s, current);
  const targetWindows = alignedHistory(currentWindows, target.windows);
  const windows = comparisonWindows(currentWindows, targetWindows);
  const sides = [
    {
      title: tr("current"),
      name: s.authenticated
        ? current
          ? accountIdentity(current, s.accounts)
          : (s.account?.email ?? tr("checkAccount"))
        : tr("signedOut"),
      windows: s.authenticated ? currentWindows : [],
      observed: currentWindows === s.windows ? s.lastSuccessAt : current?.checkedAt,
    },
    {
      title: tr(s.authenticated ? "afterSwitch" : "afterRestore"),
      name: accountIdentity(target, s.accounts),
      windows: targetWindows,
      observed: target.checkedAt,
    },
  ];
  return (
    <div data-account-comparison className="mt-3 grid min-w-0 grid-cols-1 gap-2">
      {sides.map((side) => (
        <section
          key={side.title}
          className="min-w-0 rounded-[var(--radius-control)] border border-border px-3 py-2"
        >
          <h3 className="font-semibold">{side.title}</h3>
          <p className="copyable wrap-anywhere text-ink">{side.name}</p>
          <dl className="num mt-1">
            {windows.map((w) => (
              <div
                className="grid grid-cols-[minmax(0,1fr)_minmax(0,0.8fr)] gap-2 border-t border-border py-1"
                key={w.id}
              >
                <dt className="wrap-anywhere">{w.label}</dt>
                <dd className="min-w-0 text-right">
                  <ComparisonValue
                    w={side.windows.find((item) => item.id === w.id)}
                    fallback={side.observed}
                    now={now}
                    metric={metric}
                  />
                </dd>
              </div>
            ))}
          </dl>
        </section>
      ))}
    </div>
  );
}

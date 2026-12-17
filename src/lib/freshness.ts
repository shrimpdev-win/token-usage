import type { Freshness, Provider, StatusData, UsageWindow } from "./types";

/** Re-evaluate time boundaries between native pushes (including wake from sleep). */
export function freshnessOf(w: UsageWindow, now: number, intervalSecs = 1800, fallbackAt?: string): Freshness {
  const reset = w.resetsAt ? Date.parse(w.resetsAt) : NaN;
  if (w.freshness === "expired" || (Number.isFinite(reset) && reset <= now)) return "expired";
  const at = Date.parse(w.observedAt ?? fallbackAt ?? "");
  if (
    w.freshness === "stale" ||
    w.source === "local" ||
    (Number.isFinite(at) && (now < at || now - at > Math.max(intervalSecs * 2_000, 120_000)))
  )
    return "stale";
  return "fresh";
}

export const isExpired = (w: UsageWindow, now: number) => freshnessOf(w, now) === "expired";

export function currentStatus(data: StatusData, now: number, accountProvider?: Provider | null): StatusData {
  return {
    ...data,
    providers: data.providers.map((p) => ({
      ...p,
      windows: p.windows.map((w) => ({
        ...w,
        freshness: freshnessOf(w, now, data.settings.intervalSecs, p.lastSuccessAt ?? data.generatedAt),
      })),
      accounts:
        accountProvider !== undefined && accountProvider !== p.provider
          ? p.accounts
          : p.accounts.map((a) => ({
              ...a,
              windows: a.windows.map((w) => ({
                ...w,
                source: "local",
                freshness: freshnessOf(
                  { ...w, source: "local" },
                  now,
                  data.settings.intervalSecs,
                  a.checkedAt ?? undefined,
                ),
              })),
            })),
    })),
  };
}

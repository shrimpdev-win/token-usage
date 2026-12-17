import { useState, useEffect, useRef } from "react";
import type { CommandQueue } from "./command-queue";
import { getStatus } from "./desktop";
import { refreshInProgress, refreshResult, type RefreshResult } from "./refresh";
import type { Provider, StatusData } from "./types";
import { isStale } from "./status-store";
import { useStatusSync } from "./use-status-sync";

const REFRESH_RESULT_MS = 2500;

export function useRefresh(
  data: StatusData,
  now: number,
  commands: CommandQueue,
  pending: (key: string) => boolean,
  error: (key: string) => string | null,
) {
  const { run, isRunning } = commands;
  const stale = isStale(data, now);
  useStatusSync(data, stale, run);
  const refreshingFor = (provider?: Provider) => {
    const busy =
      pending("refresh") ||
      (provider
        ? pending("refresh:" + provider)
        : data.providers.some((p) => pending("refresh:" + p.provider)));
    return refreshInProgress(data, stale, busy, now, provider);
  };
  const refreshing = refreshingFor();
  // A refresh the user asked for ends with a short result in the topbar.
  const [manualRefresh, setManualRefresh] = useState<{
    provider?: Provider;
    outcome?: StatusData["lastRefreshResult"];
  } | null>(null);
  const latestRefresh = useRef(0);
  const [result, setResult] = useState<RefreshResult | null>(null);
  useEffect(() => {
    if (!result) return;
    const t = setTimeout(() => setResult(null), REFRESH_RESULT_MS);
    return () => clearTimeout(t);
  }, [result]);
  const refresh = (provider?: Provider) => {
    const key = provider ? "refresh:" + provider : "refresh";
    if (refreshingFor(provider) || isRunning(key) || data.settings.onboardingCompleted === false) return;
    setResult(null);
    setManualRefresh(null);
    const request = ++latestRefresh.current;
    void run(key, async () => {
      let next: StatusData | undefined;
      try {
        next = await getStatus(true, provider);
        return next;
      } finally {
        if (request === latestRefresh.current) setManualRefresh({ provider, outcome: next?.lastRefreshResult });
      }
    });
  };
  if (manualRefresh && !refreshingFor(manualRefresh.provider)) {
    const { provider, outcome } = manualRefresh;
    setManualRefresh(null);
    setResult(
      refreshResult(
        { ...data, lastRefreshResult: outcome },
        error(provider ? "refresh:" + provider : "refresh"),
        provider,
        now,
      ),
    );
  }
  return { refresh, refreshing, refreshingFor, stale, result };
}

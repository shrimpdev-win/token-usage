import { tr } from "./i18n";
import type { Provider, ProviderStatus, StatusData } from "./types";
import { lookupDisabled, summarize } from "./view";

// Native requests are normally bounded to 12 s. Allow extra time for local CLI fallback,
// but never wait for a full polling interval to release a lost loading event.
export const LOADING_LIMIT_MS = 45_000;
export const RECHECK_MS = 15_000;
export interface RefreshResult {
  ok: boolean;
  text: string;
}

function inScope(p: ProviderStatus, data: StatusData, provider?: Provider) {
  if (provider) return p.provider === provider;
  return !p.hidden && !data.settings?.hiddenProviders?.includes(p.provider);
}

export function loadingAge(p: ProviderStatus, generatedAt: string, now: number): number | null {
  if (p.fetchState !== "loading") return null;
  const attempt = Date.parse(p.lastAttemptAt ?? generatedAt);
  const age = now - attempt;
  return !Number.isFinite(age) || age < 0 ? Number.POSITIVE_INFINITY : age;
}

export function refreshInProgress(
  data: StatusData,
  stale: boolean,
  pending: boolean,
  now = Date.now(),
  provider?: Provider,
): boolean {
  return (
    pending ||
    (!stale &&
      data.providers.some((p) => {
        if (!inScope(p, data, provider)) return false;
        const age = loadingAge(p, data.generatedAt, now);
        return age !== null && age < LOADING_LIMIT_MS;
      }))
  );
}

/** Use the result from this request, even if another service has since been refreshed. */
export function refreshResult(
  data: StatusData,
  error: string | null,
  provider?: Provider,
  now = Date.now(),
): RefreshResult {
  if (error) return { ok: false, text: tr("refreshFailed") };
  if (data.lastRefreshResult?.attempted === 0) {
    const reason = data.lastRefreshResult.skippedReason;
    const explanations = {
      in_flight: "refreshBusy",
      backoff: "refreshBackoff",
      onboarding: "refreshConsent",
      no_login: "refreshNoLogin",
      read_error: "refreshReadError",
    } as const;
    return {
      ok: false,
      text:
        reason && Object.hasOwn(explanations, reason)
          ? tr(explanations[reason as keyof typeof explanations])
          : reason || tr("refreshSkipped"),
    };
  }
  const targets = data.providers.filter((p) => inScope(p, data, provider));
  if (targets.some((p) => (loadingAge(p, data.generatedAt, now) ?? 0) >= LOADING_LIMIT_MS)) {
    return { ok: false, text: tr("refreshTimedOut") };
  }
  const failed = targets.filter((p) => summarize(p).state === "error" && !lookupDisabled(p)).length;
  if (!failed && targets.some(lookupDisabled) && targets.every((p) => lookupDisabled(p) || !p.authenticated)) {
    return { ok: false, text: tr("refreshSkipped") };
  }
  return failed ? { ok: false, text: tr("refreshFailures", failed) } : { ok: true, text: tr("refreshDone") };
}

export function footerText(
  clock: string,
  cadence: string,
  stale: boolean,
  refreshing: boolean,
  result: RefreshResult | null,
  manual = false,
): string {
  if (refreshing) return tr("checkingEllipsis");
  if (result) return result.ok ? `✓ ${result.text}` : result.text;
  if (manual) return tr("manualStatusAt", clock);
  return stale ? tr("delayedAt", clock) : tr("statusAt", clock, cadence);
}

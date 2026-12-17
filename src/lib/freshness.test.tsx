import { renderToStaticMarkup } from "react-dom/server";
import { beforeEach, describe, expect, it } from "vitest";
import { applyLocale } from "./i18n";
import { UsageRow } from "@/components/usage-row";
import { collectAlerts } from "./alerts";
import { currentStatus, freshnessOf } from "./freshness";
import { asOfLabel, serviceRowLabel, summarize } from "./view";
import type { ProviderStatus, StatusData, UsageWindow } from "./types";

beforeEach(() => applyLocale("ko"));

const now = Date.parse("2026-10-29T12:00:00Z");
const iso = (offset: number) => new Date(now + offset).toISOString();
const window = (over: Partial<UsageWindow> = {}): UsageWindow => ({
  id: "gemini-5h",
  label: "Gemini · 5시간",
  utilization: 97,
  source: "live",
  freshness: "fresh",
  resetsAt: iso(60_000),
  windowMinutes: 300,
  observedAt: iso(0),
  origin: "cli",
  ...over,
});
const provider = (windows: UsageWindow[]): ProviderStatus => ({
  provider: "agy",
  label: "Antigravity",
  installed: true,
  authenticated: true,
  authState: "ok",
  authError: null,
  activeAccountId: "a",
  account: null,
  windows,
  fetchState: "idle",
  lastAttemptAt: iso(0),
  lastSuccessAt: iso(0),
  retryAt: null,
  error: null,
  storageError: null,
  recoveryPending: false,
  home: null,
  homes: [],
  accounts: [],
  taskbar: true,
  taskbarWindow: null,
  taskbarWindowMissing: false,
});

describe("per-window freshness across native pushes", () => {
  it.each([60, 120, 300, 900, 1800, 3600])("ages each reading after two %i-second intervals", (interval) => {
    const cutoff = interval * 2000;
    expect(freshnessOf(window({ observedAt: iso(-cutoff) }), now, interval)).toBe("fresh");
    expect(freshnessOf(window({ observedAt: iso(-cutoff - 1) }), now, interval)).toBe("stale");
  });

  it("shows the observation time of a still-fresh half-hour-old value", () => {
    const w = window({ observedAt: iso(-1_800_000) });
    expect(freshnessOf(w, now)).toBe("fresh");
    const markup = renderToStaticMarkup(<UsageRow w={w} provider="agy" now={now} meter />);
    expect(markup).toContain("기준");
    expect(markup).not.toContain("이전 값");
    expect(serviceRowLabel(provider([w]), summarize(provider([w])), now)).toContain("기준");
    expect(renderToStaticMarkup(<UsageRow w={window()} provider="agy" now={now} />)).not.toContain("기준");
  });

  it("a newer RPC does not refresh an old CLI observation", () => {
    const old = window({ observedAt: iso(-180_000) });
    expect(freshnessOf(old, now, 60, iso(0))).toBe("stale");
    expect(freshnessOf(window(), now)).toBe("fresh");
    const data = {
      generatedAt: iso(0),
      settings: { intervalSecs: 60 },
      providers: [provider([old, window({ id: "rpc", origin: "api" })])],
    } as StatusData;
    const projected = currentStatus(data, now);
    expect(projected.providers[0]?.windows.map((w) => w.freshness)).toEqual(["stale", "fresh"]);
    expect(collectAlerts(projected.providers)).toHaveLength(1);
    const clock = new Date(iso(-180_000)).toLocaleTimeString("ko-KR", {
      hour: "2-digit",
      minute: "2-digit",
      hour12: false,
    });
    expect(asOfLabel(projected.providers[0]!, now)).toBeNull();
    expect(serviceRowLabel(projected.providers[0]!, summarize(projected.providers[0]!), now)).toContain(
      `${clock} 기준`,
    );
  });

  it("skips hidden account history while still aging visible quota windows", () => {
    const p = provider([window()]);
    const data = { generatedAt: iso(0), settings: { intervalSecs: 60 }, providers: [p] } as StatusData;
    expect(currentStatus(data, now, null).providers[0]?.accounts).toBe(p.accounts);
    expect(currentStatus(data, now, "agy").providers[0]?.accounts).not.toBe(p.accounts);
  });

  it("reset crossing hides the old value from sighted users and accessible names", () => {
    for (const w of [window({ resetsAt: iso(-1) }), window({ freshness: "expired", resetsAt: null })]) {
      const html = renderToStaticMarkup(<UsageRow w={w} provider="agy" now={now} meter />);
      expect(html).toContain("확인 필요");
      expect(html).not.toMatch(/97|role="meter"|aria-valuenow|class="fill/);
      const p = provider([w]);
      expect(serviceRowLabel(p, summarize(p), now)).toContain("확인 필요");
      expect(serviceRowLabel(p, summarize(p), now)).not.toContain("97");
    }
  });

  it("old values are identified in the meter and saved readings never become fresh", () => {
    const old = window({ freshness: "stale" });
    expect(renderToStaticMarkup(<UsageRow w={old} provider="agy" now={now} meter />)).toContain(
      "3% 남음, 이전 값",
    );
    expect(freshnessOf(window({ source: "local" }), now)).toBe("stale");
    expect(freshnessOf(window({ resetsAt: "bad" }), now)).toBe("fresh");
    expect(freshnessOf(window(), now + 60_000)).toBe("expired");
  });
});

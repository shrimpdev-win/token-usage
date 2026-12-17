// Alert hysteresis, alert copy and stale-snapshot detection.
import { footerText, refreshInProgress, refreshResult } from "./refresh";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { SettingsPanel, type SettingsActions } from "@/components/settings-panel";
import { createUndoWindow } from "@/components/settings-undo";
import { applyLocale } from "./i18n";
import { alertText, collectAlerts, dismiss, reconcile, visibleAlerts } from "./alerts";
import { isStale } from "./status-store";
import type { ProviderStatus, StatusData, UsageWindow } from "./types";

beforeEach(() => applyLocale("ko"));

describe("settings panel", () => {
  const settings: StatusData["settings"] = {
    intervalSecs: 60,
    resetAlerts: true,
    overlayOpacity: 85,
    notifications: false,
    readoutMode: "taskbar",
    language: "system",
    autostart: false,
    accountSaving: false,
  };
  const base: StatusData = {
    locale: "ko",
    revision: 1,
    generatedAt: "2026-01-01T00:00:00Z",
    settings,
    widget: { code: "shown", message: "" },
    notificationError: null,
    notices: [],
    providers: [],
  };
  const actions: SettingsActions = {
    pending: () => false,
    setInterval: vi.fn(),
    setResetAlerts: vi.fn(),
    setOverlayOpacity: vi.fn(),
    resetOverlayPosition: vi.fn(),
    setLanguage: vi.fn(),
    setAutostart: vi.fn(),
    setNotifications: vi.fn(),
    testNotification: vi.fn(),
    setReadoutMode: vi.fn(),
    setSaving: vi.fn(),
  };
  function render(overrides: Partial<StatusData>) {
    return renderToStaticMarkup(createElement(SettingsPanel, { data: { ...base, ...overrides }, actions }));
  }

  it("exposes monitor, opacity and position when a requested taskbar falls back to overlay", () => {
    const html = render({
      widget: { code: "shown", surface: "overlay", message: "" },
      monitors: [{ index: 3, name: "Display A", primary: true }],
    });
    for (const id of ["overlay-opacity", "overlay-monitor", "reset-overlay-position"])
      expect(html).toContain('id="' + id + '"');
    expect(html).toContain("Display A (기본)");
    expect(render({ widget: { code: "shown", surface: "taskbar", message: "" } })).not.toContain(
      'id="overlay-opacity"',
    );
  });

  it("keeps the final visible service and explains reset-only Windows notifications", () => {
    const html = render({ providers: [providerOf("fixture", [])] });
    expect(html).toMatch(/<button[^>]*id="show-claude"[^>]*disabled/);
    expect(html).toContain("한 개 이상의 서비스를 표시해야 합니다.");
    expect(html).toContain("알림 모양을 미리 봅니다.");
    expect(html).toContain('id="settings-language"');
    expect(html).toContain('<option value="0">수동</option>');
  });

  it("cancels a scheduled reset for five seconds and commits it once after the deadline", () => {
    vi.useFakeTimers();
    try {
      const window = createUndoWindow();
      const changed = vi.fn(),
        reset = vi.fn(),
        revert = vi.fn();
      const off = window.subscribe(changed);
      window.start(revert, reset);
      vi.advanceTimersByTime(4999);
      expect(window.active()).toBe(true);
      window.undo();
      vi.advanceTimersByTime(1);
      expect(reset).not.toHaveBeenCalled();
      expect(revert).toHaveBeenCalledOnce();
      window.start(revert, reset);
      vi.advanceTimersByTime(5000);
      expect(window.active()).toBe(false);
      expect(reset).toHaveBeenCalledOnce();
      off();
      window.undo();
      expect(revert).toHaveBeenCalledOnce();
      expect(changed).toHaveBeenCalledTimes(4);
    } finally {
      vi.useRealTimers();
    }
  });

  it.each([4999, 5000])("flush waits for one native reset when quitting at %d ms", async (elapsed) => {
    vi.useFakeTimers();
    try {
      const undo = createUndoWindow();
      const write = Promise.withResolvers<boolean>();
      const reset = vi.fn(() => write.promise);
      const quit = vi.fn();
      undo.start(vi.fn(), reset);
      vi.advanceTimersByTime(elapsed);
      const result = undo.flush();
      const leaving = result.then((ok) => {
        if (ok) quit();
      });
      expect(undo.flush()).toBe(result);
      vi.advanceTimersByTime(5000);
      expect(reset).toHaveBeenCalledOnce();
      expect(quit).not.toHaveBeenCalled();
      write.resolve(true);
      await leaving;
      expect(quit).toHaveBeenCalledOnce();
    } finally {
      vi.useRealTimers();
    }
  });

  it("preserves explicit reset failures and flushes canceled changes without writing", async () => {
    const undo = createUndoWindow();
    undo.start(vi.fn(), () => Promise.resolve(false));
    expect(await undo.flush()).toBe(false);
    const reset = vi.fn();
    undo.start(vi.fn(), reset);
    undo.undo();
    expect(await undo.flush()).toBe(true);
    expect(reset).not.toHaveBeenCalled();
  });
});

function windowOf(
  used: number,
  freshness: UsageWindow["freshness"] = "fresh",
  resetsAt: string | null = null,
): UsageWindow {
  return {
    id: "five_hour",
    label: "5시간",
    utilization: used,
    resetsAt,
    windowMinutes: 300,
    source: "live",
    freshness,
  };
}
function providerOf(account: string | null, windows: UsageWindow[]): ProviderStatus {
  return {
    provider: "claude",
    label: "Claude Code",
    installed: true,
    authenticated: true,
    authState: "ok",
    authError: null,
    activeAccountId: account,
    account: account ? { email: `${account}@x.com` } : null,
    windows,
    fetchState: "idle",
    lastAttemptAt: null,
    lastSuccessAt: null,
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
  };
}

describe("alert hysteresis", () => {
  const warnAt = (used: number) => [providerOf("a", [windowOf(used)])];
  const dismissedWarn = dismiss({}, collectAlerts(warnAt(85)));

  it("moves a dismissal only to a unique successor of the same account and respects exact IDs", () => {
    const old = windowOf(85);
    const successor = { ...old, id: "scope-a", legacyIds: [old.id] };
    const check = (windows: UsageWindow[], account = "a") => {
      const providers = [providerOf(account, windows)];
      return visibleAlerts(collectAlerts(providers), reconcile(dismissedWarn, providers)).map((a) =>
        a.key.split("\u001f").pop(),
      );
    };
    expect(check([successor])).toEqual([]);
    expect(check([successor], "b")).toEqual(["scope-a"]);
    expect(check([successor, { ...successor, id: "scope-b" }])).toEqual(["scope-a", "scope-b"]);
    expect(check([old, successor])).toEqual(["scope-a"]);
  });

  it("keeps a dismissal through small wobbles and stale readings", () => {
    expect(reconcile(dismissedWarn, warnAt(78))).toBe(dismissedWarn); // 22% left: within margin
    expect(reconcile(dismissedWarn, [providerOf("a", [windowOf(10, "stale")])])).toBe(dismissedWarn);
    expect(reconcile(dismissedWarn, [providerOf("b", [windowOf(10)])])).toBe(dismissedWarn); // other account active
    expect(visibleAlerts(collectAlerts(warnAt(81)), reconcile(dismissedWarn, warnAt(78)))).toHaveLength(0);
  });

  it("rearms only after crossing a confirmed absolute cycle", () => {
    const end = Date.parse("2026-01-01T12:00:00Z");
    const snapshot = (offset: number, observed: number, absolute = true) => [
      providerOf("a", [
        {
          ...windowOf(98),
          resetsAt: new Date(end + offset).toISOString(),
          cycleEnd: absolute ? new Date(end + offset).toISOString() : null,
          observedAt: new Date(end + observed).toISOString(),
        },
      ]),
    ];
    const hidden = dismiss({}, collectAlerts(snapshot(0, -5_000)));
    expect(
      visibleAlerts(collectAlerts(snapshot(10_000, 1)), reconcile(hidden, snapshot(10_000, 1))),
    ).toHaveLength(0);
    expect(reconcile(hidden, snapshot(300_000, 1, false))).toBe(hidden);
    const nextCycle = snapshot(300_000, 1);
    const provisional = nextCycle.map((p) => ({
      ...p,
      activeAccountId: null,
      commandSource: { home: "fixture", activeAccountId: "a" },
    }));
    expect(collectAlerts(provisional)).toEqual([]);
    expect(reconcile(hidden, provisional)).toBe(hidden);
    const rearmed = reconcile(hidden, nextCycle);
    expect(rearmed).toEqual({});
    expect(visibleAlerts(collectAlerts(nextCycle), rearmed)).toHaveLength(1);
  });

  it("tracks an extended cycle across its original end and ignores late observations", () => {
    const sample = (minute: number, end: number) => [
      providerOf("a", [
        {
          ...windowOf(98),
          observedAt: new Date(minute * 60000).toISOString(),
          cycleEnd: new Date(end * 60000).toISOString(),
        },
      ]),
    ];
    let hidden = dismiss({}, collectAlerts(sample(690, 720)));
    for (const reading of [sample(705, 780), sample(700, 720), sample(721, 780)]) {
      hidden = reconcile(hidden, reading);
      expect(visibleAlerts(collectAlerts(reading), hidden)).toHaveLength(0);
    }
    expect(reconcile(hidden, sample(781, 840))).toEqual({});
  });

  it("learns the first absolute cycle for legacy and newly dismissed warnings without repeating either", () => {
    const key = collectAlerts(warnAt(98))[0]!.key;
    const observed = (hour: number, end: number) => [
      providerOf("a", [
        {
          ...windowOf(98),
          observedAt: new Date(hour * 3600000).toISOString(),
          cycleEnd: new Date(end * 3600000).toISOString(),
        },
      ]),
    ];
    for (const old of [{ [key]: "critical" as const }, dismiss({}, collectAlerts(warnAt(98)))]) {
      const learned = reconcile(old, observed(11, 12));
      expect(visibleAlerts(collectAlerts(observed(11, 12)), learned)).toEqual([]);
      expect(reconcile(learned, observed(13, 14))).toEqual({});
    }
  });

  it("forgets it once the limit clearly recovers (e.g. after a reset)", () => {
    expect(reconcile(dismissedWarn, warnAt(10))).toEqual({});
  });

  it("re-arms critical after recovering into warn", () => {
    const dismissedCritical = dismiss({}, collectAlerts(warnAt(97)));
    const lowered = reconcile(dismissedCritical, warnAt(85));
    expect(Object.values(lowered)).toEqual(["warn"]);
    expect(visibleAlerts(collectAlerts(warnAt(97)), lowered)).toHaveLength(1);
    expect(reconcile(dismissedCritical, warnAt(93))).toBe(dismissedCritical); // 7% left: within margin
  });
});

describe("alert copy", () => {
  it("names the limit, what is left and when it resets", () => {
    const now = Date.parse("2026-10-13T12:00:00Z");
    const [a] = collectAlerts([providerOf("a", [windowOf(88, "fresh", "2026-10-13T14:30:00Z")])]);
    const text = alertText(a!, now);
    expect(text).toContain("Claude Code (a@x.com) · 5시간 한도 12% 남음");
    expect(text).toContain("2시간 30분 후");
    const [b] = collectAlerts([providerOf("a", [windowOf(88)])]);
    expect(alertText(b!, now)).toBe("Claude Code (a@x.com) · 5시간 한도 12% 남음");
  });
});

describe("stale snapshot", () => {
  const data = { generatedAt: "2026-10-13T12:00:00Z", settings: { intervalSecs: 60 } } as StatusData;
  const t = Date.parse(data.generatedAt);

  it("uses max(2 x interval, 120 s)", () => {
    expect(isStale(data, t + 119_000)).toBe(false);
    expect(isStale(data, t + 121_000)).toBe(true);
    expect(isStale({ ...data, settings: { ...data.settings, intervalSecs: 300 } }, t + 500_000)).toBe(false);
    expect(isStale({ ...data, generatedAt: "bad" }, t)).toBe(true);
  });
});

describe("dashboard footer text and manual refresh outcome", () => {
  it("prioritizes refreshing, manual refresh result, delayed state, and normal cadence", () => {
    expect(footerText("13:00", "1분마다", false, false, null)).toBe("상태 13:00 · 1분마다 자동 조회");
    expect(footerText("13:00", "1분마다", true, false, null)).toBe("상태 수신 지연 · 13:00 기준");
    expect(footerText("13:00", "1분마다", false, true, null)).toBe("확인 중…");
    expect(footerText("13:00", "1분마다", true, true, null)).toBe("확인 중…");
    expect(footerText("13:00", "1분마다", true, true, { ok: true, text: "새로고침 완료" })).toBe("확인 중…");
    expect(footerText("13:00", "1분마다", false, false, { ok: true, text: "새로고침 완료" })).toBe(
      "✓ 새로고침 완료",
    );
    expect(
      footerText("13:00", "1분마다", true, false, { ok: false, text: "새로고침 실패 · 알림에서 확인" }),
    ).toBe("새로고침 실패 · 알림에서 확인");
  });

  it("reports failures separately from skipped lookups and never calls a skipped batch successful", () => {
    const snap = (providers: ProviderStatus[]) => ({ providers }) as StatusData;
    expect(refreshResult(snap([providerOf("a", [windowOf(20)])]), null)).toEqual({
      ok: true,
      text: "새로고침 완료",
    });
    expect(refreshResult(snap([providerOf("a", [windowOf(20)])]), "IPC 오류")).toEqual({
      ok: false,
      text: "새로고침 실패 · 알림에서 확인",
    });
    expect(
      refreshResult(
        snap([
          {
            ...providerOf("a", []),
            error: { code: "network", message: "연결 실패", retryable: true, retryAfter: null },
          },
          {
            ...providerOf("b", []),
            error: { code: "disabled", message: "조회 꺼짐", retryable: false, retryAfter: null },
          },
          {
            ...providerOf("c", []),
            error: { code: "live_disabled", message: "실시간 조회 꺼짐", retryable: false, retryAfter: null },
          },
        ]),
        null,
      ),
    ).toEqual({ ok: false, text: "조회 실패 1개 · 알림에서 확인" });
    expect(
      refreshResult(
        snap([
          {
            ...providerOf("a", []),
            error: { code: "live_disabled", message: "실시간 조회 꺼짐", retryable: false, retryAfter: null },
          },
        ]),
        null,
      ),
    ).toEqual({ ok: false, text: "조회할 서비스가 없습니다." });
    expect(
      refreshResult(
        snap([
          providerOf("live", [windowOf(20)]),
          {
            ...providerOf("disabled", []),
            error: { code: "disabled", message: "조회 꺼짐", retryable: false, retryAfter: null },
          },
        ]),
        null,
      ),
    ).toEqual({ ok: true, text: "새로고침 완료" });
  });
});

it("labels snapshot time separately and surfaces a stalled loading snapshot", () => {
  const data = { providers: [{ ...providerOf("a", []), fetchState: "loading" }] } as StatusData;
  expect(footerText("13:00", "5분마다", false, false, null)).toBe("상태 13:00 · 5분마다 자동 조회");
  expect(footerText("13:00", "5분마다", true, refreshInProgress(data, true, false), null)).toContain(
    "수신 지연",
  );
  expect(refreshInProgress(data, true, true)).toBe(true);
});

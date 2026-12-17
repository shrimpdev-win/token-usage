// UI regression tests for the PRD criteria handled in TypeScript (R-05, R-07, R-11).
import { beforeEach, describe, expect, it, vi } from "vitest";
import { applyLocale } from "./i18n";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { invoke } from "@tauri-apps/api/core";
import { SettingsPanel } from "@/components/settings-panel";
import { commandSourceOf, ProviderPage } from "@/components/provider-page";
import { ComparisonRows } from "@/components/account-comparison";
vi.mock("@tauri-apps/api/core", () => ({ isTauri: () => true, invoke: vi.fn() }));
import { collectAlerts, dismiss, prune, visibleAlerts } from "./alerts";
import { fmtRemaining, fmtReset, remainingOf } from "./format";
import { decodeStatus } from "./status-contract";
import { getStatus, isStatus, removeAccount, setAccountSaving, switchAccount } from "./desktop";
import { commandErrors, isPending, reduce, type StoreState } from "./status-store";
import type { ProviderStatus, StatusData, UsageWindow } from "./types";

beforeEach(() => applyLocale("ko"));

function windowOf(used: number, freshness: UsageWindow["freshness"] = "fresh", id = "five_hour"): UsageWindow {
  return {
    id,
    label: "5시간",
    utilization: used,
    resetsAt: null,
    windowMinutes: 300,
    source: "live",
    freshness,
  };
}
function providerOf(account: string, windows: UsageWindow[]): ProviderStatus {
  return {
    provider: "claude",
    label: "Claude Code",
    installed: true,
    authenticated: true,
    authState: "ok",
    authError: null,
    activeAccountId: account,
    account: { email: `${account}@x.com` },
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
function status(revision: number, providers: ProviderStatus[] = []): StatusData {
  return {
    locale: "ko",
    appVersion: "0.2.0",
    revision,
    generatedAt: "2026-10-13T00:00:00Z",
    settings: {
      intervalSecs: 300,
      resetAlerts: false,
      overlayOpacity: 100,
      notifications: true,
      readoutMode: "taskbar",
      language: "system",
      autostart: false,
      accountSaving: false,
    },
    widget: { code: "shown", message: "" },
    notificationError: null,
    notices: [],
    providers,
  };
}

describe("account command IPC", () => {
  it("sends the confirmed home and source account for switch and deletion", async () => {
    for (const activeAccountId of [null, "fixture-source-account"]) {
      const expected = { home: "fixture-home", activeAccountId };
      vi.mocked(invoke).mockResolvedValue(
        status(1, [{ ...providerOf("fixture", []), activeAccountId: null, commandSource: expected }]),
      );
      const [p] = (await getStatus()).providers;
      if (!p) throw new Error("missing fixture provider");
      expect(p.issueHome).toBeTruthy();
      expect(p.issueHome).not.toBe(expected.home);
      const source = p.commandSource;
      if (!source) throw new Error("missing command source");
      expect(p.activeAccountId).toBeNull();
      await switchAccount(p.provider, "target", source);
      expect(invoke).toHaveBeenLastCalledWith("switch_account", { provider: "claude", id: "target", expected });
      await removeAccount(p.provider, "target", source);
      expect(invoke).toHaveBeenLastCalledWith("remove_account", { provider: "claude", id: "target", expected });
    }
  });

  it("normalizes both generations of settings and rejects conflicting or malformed native fields", () => {
    const canonical = status(2);
    const { accountSaving, intervalSecs, language, readoutMode, ...other } = canonical.settings;
    const oldSettings = { ...canonical.settings } as Partial<typeof canonical.settings>;
    delete oldSettings.resetAlerts;
    delete oldSettings.overlayOpacity;
    const oldStatus: Partial<StatusData> = { ...canonical };
    delete oldStatus.appVersion;
    expect(decodeStatus({ ...oldStatus, settings: oldSettings })).toEqual({
      ...oldStatus,
      settings: canonical.settings,
    });
    for (const patch of [{ resetAlerts: 1 }, { overlayOpacity: 75 }, { overlayOpacity: null }]) {
      expect(decodeStatus({ ...canonical, settings: { ...canonical.settings, ...patch } })).toBeNull();
    }
    for (const intervalSecs of [0, 60, 120, 300, 900, 1800, 3600]) {
      const settings = { ...canonical.settings, intervalSecs };
      expect(decodeStatus({ ...canonical, settings })?.settings.intervalSecs).toBe(intervalSecs);
    }
    expect(decodeStatus(canonical)).toEqual(canonical);
    expect(decodeStatus({ ...canonical, accountSaving, intervalSecs, language, readoutMode })).toEqual(
      canonical,
    );
    expect(
      decodeStatus({ ...canonical, settings: other, accountSaving, intervalSecs, language, readoutMode }),
    ).toEqual(canonical);
    expect(decodeStatus({ ...canonical, accountSaving: !accountSaving })).toBeNull();
    const legacy = { ...other, intervalSecs: 60, accountSaving, widget: false };
    expect(decodeStatus({ ...canonical, locale: undefined, settings: legacy })).toEqual({
      ...canonical,
      settings: { ...canonical.settings, readoutMode: "off", intervalSecs: 60 },
    });
    expect(decodeStatus({ ...canonical, locale: undefined })).toBeNull();
    expect(decodeStatus({ ...canonical, language: "ja" })).toBeNull();
    expect(decodeStatus({ ...canonical, readoutMode: "off" })).toBeNull();
    expect(isStatus({ ...canonical, intervalSecs: intervalSecs + 1 })).toBe(false);
    expect(
      decodeStatus({ ...canonical, providers: [{ ...providerOf("a", []), accountActions: { save: false } }] }),
    ).toBeNull();
  });

  it("accepts only the documented saved-account lookup errors, including legacy snapshots", () => {
    const saved = {
      id: "saved",
      current: false,
      email: "saved@example.com",
      maskedId: null,
      plan: null,
      organization: null,
      checkedAt: null,
      savedAt: null,
      windows: [],
      storageState: "ok" as const,
    };
    const snapshot = status(1, [{ ...providerOf("active", []), accounts: [saved] }]);
    const withError = (checkError: unknown) => ({
      ...snapshot,
      providers: [{ ...snapshot.providers[0], accounts: [{ ...saved, checkError }] }],
    });
    expect(decodeStatus(snapshot)).toEqual(snapshot);
    for (const code of [null, "expired", "rate_limited", "failed"]) {
      expect(decodeStatus(withError(code))).toEqual(withError(code));
    }
    for (const invalid of ["unknown", "429", { code: "expired" }, false]) {
      expect(decodeStatus(withError(invalid))).toBeNull();
    }
  });

  it("keeps provisional Claude quota out of saved comparisons and confirms switches with the local identity", async () => {
    const p = providerOf("a", [windowOf(99)]);
    p.activeAccountId = null;
    p.account = null;
    p.commandSource = { home: "fixture-home", activeAccountId: "a" };
    p.accounts = [
      {
        id: "a",
        current: true,
        email: "a@x",
        maskedId: null,
        plan: null,
        organization: null,
        checkedAt: null,
        savedAt: null,
        windows: [{ ...windowOf(10), id: "canonical", legacyIds: ["old"] }],
        storageState: "ok",
      },
    ];
    const noop = vi.fn();
    const actions = {
      pending: () => false,
      error: () => null,
      dismiss: noop,
      refresh: noop,
      switchTo: noop,
      checkSavedAccounts: noop,
      discardRecovery: noop,
      setAccountAlias: async () => true,
      setProviderOptions: noop,
      addCustomHome: noop,
      removeCustomHome: noop,
      openLoginTerminal: noop,
      remove: noop,
      recover: noop,
      setTaskbar: noop,
      setTaskbarWindow: noop,
      setHomePin: noop,
      setSaving: noop,
      navigate: noop,
    };
    const html = renderToStaticMarkup(
      createElement(ProviderPage, { status: p, now: 0, saving: true, actions }),
    );
    expect(html).toContain('aria-valuetext="1% 남음"');
    const savedList = html.slice(html.indexOf('role="list" aria-label="Claude Code 계정"'));
    expect(savedList).toContain('title="5시간 한도 · 90% 남음"');
    expect(savedList).not.toContain('title="5시간 한도 · 1% 남음"');
    const current = p.accounts[0]!;
    const target = { ...current, current: false, id: "b", windows: [{ ...windowOf(24), id: "old" }] };
    p.accounts.push(target);
    const rows = renderToStaticMarkup(createElement(ComparisonRows, { status: p, current, target, now: 0 }));
    expect(rows).toContain("90% 남음");
    expect(rows).toContain("76% 남음");
    expect(rows.match(/<section\b/g)).toHaveLength(2);
    expect(rows.match(/<dt\b/g)).toHaveLength(2);
    expect(rows).not.toContain("99%");
    vi.mocked(invoke).mockResolvedValue(status(1, [p]));
    await switchAccount(p.provider, target.id, commandSourceOf(p));
    expect(invoke).toHaveBeenLastCalledWith("switch_account", {
      provider: "claude",
      id: "b",
      expected: p.commandSource,
    });
    expect(collectAlerts([p])).toHaveLength(0);
    expect(isStatus(status(1, [p]))).toBe(true);
    for (const commandSource of [{}, null, { home: 42, activeAccountId: null }, { home: null }]) {
      expect(decodeStatus({ ...status(1), providers: [{ ...p, commandSource }] })).toBeNull();
    }
    expect(isStatus(status(1, [{ ...p, commandSource: { home: null, activeAccountId: null } }]))).toBe(true);
    expect(isStatus(status(1, [{ ...p, commandSource: undefined }]))).toBe(true);
  });

  it("offers cleanup while saving is off and accepts an unknown remaining count", async () => {
    const data = { ...status(1), accountSavingLeftover: 2 };
    const noop = () => {};
    const actions = {
      pending: () => false,
      setResetAlerts: noop,
      setOverlayOpacity: noop,
      resetOverlayPosition: noop,
      setLanguage: noop,
      setInterval: noop,
      setAutostart: noop,
      setNotifications: noop,
      testNotification: noop,
      setReadoutMode: noop,
      setSaving: noop,
    };
    expect(renderToStaticMarkup(createElement(SettingsPanel, { data, actions }))).toContain("남은 저장본 삭제");
    expect(
      renderToStaticMarkup(
        createElement(SettingsPanel, { data: { ...data, accountSavingLeftover: 0 }, actions }),
      ),
    ).not.toContain("남은 저장본 삭제");
    expect(isStatus({ ...data, accountSavingLeftover: null })).toBe(true);
    for (const count of [-1, 1.5, "2", Number.MAX_SAFE_INTEGER + 1]) {
      expect(decodeStatus({ ...data, accountSavingLeftover: count })).toBeNull();
    }
    const provider = providerOf("a", []);
    for (const pinnedHome of [null, "fixture-home", undefined]) {
      expect(isStatus({ ...data, providers: [{ ...provider, pinnedHome }] })).toBe(true);
    }
    expect(decodeStatus({ ...data, providers: [{ ...provider, pinnedHome: 3 }] })).toBeNull();
    expect(
      renderToStaticMarkup(
        createElement(SettingsPanel, { data: { ...data, accountSavingLeftover: null }, actions }),
      ),
    ).toContain("남은 저장본 삭제");
    vi.mocked(invoke).mockResolvedValue(data);
    await setAccountSaving(false);
    expect(invoke).toHaveBeenLastCalledWith("set_account_saving", { enabled: false });
  });
});

describe("status store (R-05)", () => {
  const start: StoreState = { data: status(5), commands: {} };

  it("a status push does not end a running command or drop its later failure", () => {
    let s = reduce(start, { type: "start", key: "switch:claude", requestId: 1 });
    s = reduce(s, { type: "push", data: status(6) });
    expect(isPending(s, "switch:claude")).toBe(true);
    s = reduce(s, { type: "fail", key: "switch:claude", requestId: 1, error: "실패" });
    expect(isPending(s, "switch:claude")).toBe(false);
    expect(commandErrors(s)).toEqual([{ key: "switch:claude", error: "실패" }]);
  });

  it("success of the same action clears its old error; unrelated pushes do not", () => {
    let s = reduce(start, { type: "start", key: "saving", requestId: 1 });
    s = reduce(s, { type: "fail", key: "saving", requestId: 1, error: "old" });
    s = reduce(s, { type: "push", data: status(9) });
    expect(commandErrors(s)).toHaveLength(1);
    s = reduce(s, { type: "start", key: "saving", requestId: 2 });
    s = reduce(s, { type: "done", key: "saving", requestId: 2, data: status(10) });
    expect(commandErrors(s)).toHaveLength(0);
  });

  it("an older revision never replaces a newer one, in any order", () => {
    let s = reduce(start, { type: "push", data: status(8) });
    s = reduce(s, { type: "push", data: status(7) });
    expect(s.data.revision).toBe(8);
    s = reduce(s, { type: "start", key: "x", requestId: 3 });
    s = reduce(s, { type: "done", key: "x", requestId: 3, data: status(6) });
    expect(s.data.revision).toBe(8);
  });

  it("late responses and dismissal cannot end a newer request with the same key", () => {
    let s = reduce(start, { type: "start", key: "refresh", requestId: 1 });
    s = reduce(s, { type: "start", key: "refresh", requestId: 2 });
    for (const action of [
      { type: "done", key: "refresh", requestId: 1, data: status(99) },
      { type: "fail", key: "refresh", requestId: 1, error: "old failure" },
      { type: "dismiss", key: "refresh" },
    ] as const) {
      s = reduce(s, action);
      expect(isPending(s, "refresh")).toBe(true);
      expect(s.data.revision).toBe(5);
    }
    s = reduce(s, { type: "fail", key: "refresh", requestId: 2, error: "current failure" });
    expect(commandErrors(s)).toEqual([{ key: "refresh", error: "current failure" }]);
  });
});

describe("alerts (R-07)", () => {
  it("only fresh values alert", () => {
    expect(collectAlerts([providerOf("a", [windowOf(99, "stale")])])).toHaveLength(0);
    expect(collectAlerts([providerOf("a", [windowOf(99, "expired")])])).toHaveLength(0);
    expect(collectAlerts([providerOf("a", [windowOf(99)])])).toHaveLength(1);
  });

  it("20% and 5% boundaries", () => {
    expect(collectAlerts([providerOf("a", [windowOf(79.9)])])).toHaveLength(0);
    expect(collectAlerts([providerOf("a", [windowOf(80)])])[0]?.severity).toBe("warn");
    expect(collectAlerts([providerOf("a", [windowOf(95)])])[0]?.severity).toBe("critical");
  });

  it("dismissing account A does not hide account B", () => {
    const a = collectAlerts([providerOf("a", [windowOf(97)])]);
    const b = collectAlerts([providerOf("b", [windowOf(97)])]);
    const dismissed = dismiss({}, a);
    expect(visibleAlerts(a, dismissed)).toHaveLength(0);
    expect(visibleAlerts(b, dismissed)).toHaveLength(1);
  });

  it("a dismissed warning shows again when it becomes critical, and after it clears", () => {
    const warn = collectAlerts([providerOf("a", [windowOf(85)])]);
    let dismissed = dismiss({}, warn);
    expect(visibleAlerts(warn, dismissed)).toHaveLength(0);
    const critical = collectAlerts([providerOf("a", [windowOf(97)])]);
    expect(visibleAlerts(critical, dismissed)).toHaveLength(1);
    dismissed = prune(dismissed, collectAlerts([providerOf("a", [windowOf(10)])]));
    expect(dismissed).toEqual({});
    expect(visibleAlerts(warn, dismissed)).toHaveLength(1);
  });
});

describe("numbers and reset times (R-11)", () => {
  it("formats agy RPC fractions at the same integer boundaries as the native tray", () => {
    for (const [fraction, expected] of [
      [0.41, "41%"],
      [0.4099, "40%"],
      [0.01, "1%"],
      [0.0099, "1% 미만"],
      [0, "0%"],
    ] as const) {
      expect(fmtRemaining(remainingOf((1 - fraction) * 100))).toBe(expected);
    }
  });

  it("text, bar and meter values agree; 0% is empty", () => {
    for (const [used, left] of [
      [100, 0],
      [99, 1],
      [95, 5],
      [80, 20],
      [0, 100],
      [120, 0],
      [-5, 100],
    ] as const) {
      expect(remainingOf(used)).toBe(left);
    }
    expect(remainingOf(Number.NaN)).toBe(0);
  });

  it("null, invalid, past and future resets are told apart", () => {
    const now = Date.parse("2026-10-13T12:00:00Z");
    expect(fmtReset(null, now).kind).toBe("none");
    expect(fmtReset("not a date", now)).toEqual({ kind: "invalid", text: "시간 확인 불가" });
    expect(fmtReset("2026-10-13T11:00:00Z", now)).toEqual({
      kind: "past",
      text: "예정 시각 경과, 재조회 필요",
    });
    expect(fmtReset("2026-10-13T14:30:00Z", now)).toEqual({ kind: "future", text: "리셋까지 2시간 30분" });
  });
});

describe("IPC contract", () => {
  it("rejects incomplete roots, invalid providers and malformed numeric fields without throwing", () => {
    const valid = providerOf("a", [windowOf(1)]);
    for (const payload of [
      { revision: 1, providers: [] },
      { ...status(1), providers: [null] },
      { ...status(1), providers: [{ ...valid, provider: "other" }] },
      status(1, [{ ...valid, windows: [windowOf(NaN)] }]),
      { ...status(1), widget: null },
    ]) {
      expect(decodeStatus(payload)).toBeNull();
    }
  });

  it("normalizes saved history from older native snapshots", () => {
    const p = providerOf("a", []),
      w = windowOf(80);
    const account = {
      id: "b",
      email: null,
      plan: null,
      organization: null,
      maskedId: null,
      savedAt: null,
      current: false,
      storageState: "ok",
      checkedAt: null,
      windows: [{ id: w.id, label: w.label, utilization: w.utilization, windowMinutes: null, resetsAt: null }],
    };
    for (const [legacyIds, expected] of [
      [{}, undefined],
      [42, undefined],
      [
        ["old", false, 3, "older"],
        ["old", "older"],
      ],
    ] as const) {
      const accountWithIds = { ...account, windows: [{ ...w, legacyIds }] };
      const decoded = decodeStatus({ ...status(1), providers: [{ ...p, accounts: [accountWithIds] }] });
      expect(decoded?.providers).toHaveLength(1);
      expect(decoded!.providers[0]!.accounts[0]!.windows[0]!.legacyIds).toEqual(expected);
    }
    const samples = [1740000000, 1740000000000, {}].map((observedAt) => ({ ...w, observedAt, origin: 123 }));
    const history = { ...account, windows: [...account.windows, ...samples] };
    const result = decodeStatus({
      ...status(1),
      providers: [
        { ...p, accounts: [history] },
        { ...p, provider: "codex" },
      ],
    });
    expect(result?.providers).toHaveLength(2);
    expect(result?.providers[0]?.accounts[0]?.windows.slice(1).map((row) => row.observedAt)).toEqual([
      "2025-02-19T21:20:00.000Z",
      "2025-02-19T21:20:00.000Z",
      null,
    ]);
    expect(result?.providers[0]?.accounts[0]?.windows[0]).toMatchObject({
      source: "local",
      freshness: "stale",
    });
  });

  it("rejects payloads that are not a status", () => {
    expect(isStatus(status(1, [providerOf("a", [windowOf(1)])]))).toBe(true);
    expect(isStatus({ providers: [] })).toBe(false);
    expect(isStatus({ revision: 1, providers: [{ provider: "claude" }] })).toBe(false);
    expect(isStatus(null)).toBe(false);
  });
});

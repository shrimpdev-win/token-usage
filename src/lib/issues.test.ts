// Notification center: which problems show, their order, and dismissal rules.
import { beforeEach, describe, expect, it, vi } from "vitest";
import { applyLocale } from "./i18n";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { Notifications, createIssueUndo } from "@/components/notifications";
import { SettingsPanel } from "@/components/settings-panel";
import { decodeStatus } from "./status-contract";
import { prepareStatus } from "./alert-storage";
import { dismiss } from "./alerts";
import { reduce } from "./status-store";
import {
  announcementKey,
  badgeOf,
  bellLabel,
  collectIssues,
  commandTitle,
  hideIssues,
  newlyAppeared,
  pruneHidden,
  type IssueInput,
} from "./issues";
import type { ProviderStatus, SavedAccount, StatusData, UsageWindow } from "./types";

beforeEach(() => applyLocale("ko"));

const NOW = Date.parse("2026-10-23T12:00:00Z");

const win = (id: string, utilization: number, freshness: UsageWindow["freshness"] = "fresh"): UsageWindow => ({
  id,
  label: id,
  utilization,
  resetsAt: null,
  windowMinutes: null,
  source: "live",
  freshness,
});

const acct = (id: string, over: Partial<SavedAccount> = {}): SavedAccount => ({
  id,
  email: `${id}@example.com`,
  plan: null,
  organization: null,
  maskedId: null,
  current: false,
  savedAt: null,
  windows: [],
  checkedAt: null,
  storageState: "ok",
  ...over,
});

const prov = (over: Partial<ProviderStatus> = {}): ProviderStatus => ({
  provider: "claude",
  label: "Claude Code",
  installed: true,
  authenticated: true,
  authState: "ok",
  authError: null,
  activeAccountId: "a",
  account: null,
  windows: [win("5h", 40)],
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
  ...over,
});

const data = (providers: ProviderStatus[], over: Partial<StatusData> = {}): StatusData => ({
  locale: "ko",
  appVersion: "0.2.0",
  revision: 1,
  generatedAt: new Date(NOW).toISOString(),
  settings: {
    intervalSecs: 300,
    resetAlerts: false,
    overlayOpacity: 100,
    notifications: true,
    readoutMode: "taskbar",
    language: "system",
    autostart: false,
    accountSaving: true,
  },
  widget: { code: "ok", message: "" },
  notificationError: null,
  notices: [],
  providers,
  ...over,
});

const input = (over: Partial<IssueInput> = {}): IssueInput => ({
  data: data([prov()]),
  failures: [],
  dismissedAlerts: {},
  hidden: {},
  now: NOW,
  ...over,
});

const err = { code: "network", message: "네트워크 오류", retryable: true, retryAfter: null };

describe("collectIssues", () => {
  it("links a missing taskbar selection to the provider, even with only one limit", () => {
    const issues = collectIssues(
      input({ data: data([prov({ taskbarWindowMissing: true, taskbarWindow: "removed" })]) }),
    );
    expect(issues).toEqual([
      expect.objectContaining({
        id: "state:claude:taskbar-window",
        action: { kind: "open", label: "표시 한도 선택", route: { name: "provider", provider: "claude" } },
      }),
    ]);
  });

  it("is empty when everything is fine", () => {
    expect(collectIssues(input())).toEqual([]);
  });

  it("reopens a hidden backoff once retry becomes available", () => {
    const d = data([prov({ error: err, retryAt: new Date(NOW + 1000).toISOString() })]);
    const hidden = hideIssues({}, collectIssues(input({ data: d })));
    expect(collectIssues(input({ data: d, hidden, now: NOW + 999 }))).toHaveLength(0);
    const issues = collectIssues(input({ data: d, hidden, now: NOW + 1000 }));
    expect(issues).toHaveLength(1);
    expect(issues[0]?.action?.kind).toBe("refresh");
  });

  it("keeps read-only quota alerts independent of account switching", () => {
    const accountActions = { save: false, switch: false, remove: false, reason: "읽기 전용" };
    const p = prov({ accountActions, accounts: [acct("saved")], windows: [win("5h", 99)] });
    const issues = collectIssues(input({ data: data([p]) }));
    expect(issues).toHaveLength(1);
    expect(issues[0]?.action).toBeUndefined();
    expect(
      collectIssues(input({ data: data([{ ...p, windows: [], authState: "missing", authenticated: false }]) })),
    ).toHaveLength(0);
  });

  it("links opaque Antigravity identity verification to refresh and clears the notice on confirmation", () => {
    const storageError = "Antigravity에서 계정 확인을 기다리고 있습니다.";
    const p = prov({
      provider: "agy",
      activeAccountId: null,
      commandSource: { home: "fixture", activeAccountId: "refresh:0123456789abcdef" },
      accountActions: { save: false, switch: false, remove: true, reason: null },
      storageError,
    });
    const first = collectIssues(input({ data: data([p]) }));
    expect(first).toEqual([
      expect.objectContaining({
        title: "Antigravity 로그인 저장 보류",
        severity: "info",
        message: storageError,
        action: { kind: "refresh", label: "전체 새로고침" },
      }),
    ]);
    expect(
      collectIssues(
        input({
          data: data([
            {
              ...p,
              activeAccountId: "google:fixture",
              commandSource: { home: "fixture", activeAccountId: "google:fixture" },
              storageError: null,
            },
          ]),
        }),
      ),
    ).toEqual([]);
  });

  it("reports history write errors for existing opaque logins, including older responses without action flags", () => {
    const p = prov({
      provider: "agy",
      activeAccountId: "refresh:0123456789abcdef",
      storageError: "로그인 이력을 저장하지 못했습니다.",
    });
    const waiting = collectIssues(
      input({
        data: data([{ ...p, accountActions: { save: false, switch: false, remove: true, reason: null } }]),
      }),
    );
    const hidden = hideIssues({}, waiting);
    for (const accountActions of [
      undefined,
      { save: true, switch: true, remove: true, reason: null },
      { save: false, switch: true, remove: true, reason: null },
      { save: true, switch: false, remove: true, reason: null },
    ]) {
      const issues = collectIssues(input({ data: data([{ ...p, accountActions }]), hidden }));
      expect(issues).toEqual([
        expect.objectContaining({
          title: "Antigravity 계정 저장 오류",
          message: p.storageError,
          severity: "caution",
          action: { kind: "open", label: "열기", route: { name: "provider", provider: "agy" } },
        }),
      ]);
    }
  });

  it("turns low limits into alerts with a switch action when another account is saved", () => {
    const issues = collectIssues(
      input({
        data: data([prov({ windows: [win("5h", 97)], accounts: [acct("a", { current: true }), acct("b")] })]),
      }),
    );
    expect(issues).toHaveLength(1);
    expect(issues[0]).toMatchObject({
      id: expect.stringMatching(/^limit:/),
      severity: "critical",
      provider: "claude",
      title: "Claude Code 5h 거의 소진",
    });
    expect(issues[0]?.action).toMatchObject({
      kind: "open",
      label: "전환할 계정 선택",
      route: { name: "provider", provider: "claude", section: "accounts" },
    });
  });

  it("offers reauthentication when reset notifications are paused", () => {
    const issues = collectIssues(input({ data: data([prov({ resetAlertsPaused: true })]) }));
    expect(issues).toEqual([
      expect.objectContaining({
        id: "state:claude:reset-paused",
        severity: "caution",
        action: expect.objectContaining({ kind: "login", provider: "claude" }),
      }),
    ]);
    const forbidden = prov({ resetAlertsPaused: true, error: { ...err, code: "forbidden", retryable: false } });
    expect(
      collectIssues(input({ data: data([forbidden]) })).some((issue) => issue.id.endsWith("reset-paused")),
    ).toBe(false);
  });

  it("expires only the undo entries after five seconds, including across a suspended timer", () => {
    vi.useFakeTimers();
    try {
      const changed = vi.fn();
      const undo = createIssueUndo<string>(changed);
      undo.record(["state"]);
      undo.record(["notice"]);
      vi.advanceTimersByTime(4999);
      undo.forget((entry) => entry === "notice");
      expect(undo.take()).toEqual(["state"]);
      undo.record(["expired"]);
      vi.advanceTimersByTime(5000);
      expect(changed).toHaveBeenLastCalledWith(0);
      expect(undo.take()).toEqual([]);
      undo.record(["asleep"]);
      vi.setSystemTime(Date.now() + 6000);
      expect(undo.take()).toEqual([]);
      undo.record(["closing"]);
      undo.dispose();
      expect(undo.take()).toEqual([]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("renders an undone native notice independently of later native IDs", () => {
    const restored = {
      id: "restored:first",
      sourceId: 1,
      message: "Earlier notice",
      level: "info" as const,
      at: NOW,
    };
    const issues = collectIssues(
      input({
        data: data([], { notices: [{ id: 1, message: "New notice", level: "error" }] }),
        restoredNotices: [restored],
      }),
    );
    expect(issues.map((i) => i.id)).toEqual(["notice:1", "restored:first"]);
    expect(issues[1]?.dismiss).toEqual({ kind: "restored", notice: restored });
  });

  it("restores a dismissed command failure without overwriting a later attempt", () => {
    const failure = { pending: false, requestId: 1, failedAt: NOW, error: "Earlier failure" };
    const hidden = reduce(
      { data: data([]), commands: { refresh: failure } },
      { type: "dismiss", key: "refresh" },
    );
    const restore = { type: "restoreFailure" as const, key: "refresh", failure };
    expect(reduce(hidden, restore).commands.refresh).toEqual(failure);
    const retried = reduce(hidden, { type: "start", key: "refresh", requestId: 2 });
    expect(reduce(retried, restore)).toBe(retried);
    const completed = reduce(retried, { type: "done", key: "refresh", requestId: 2 });
    expect(reduce(completed, restore)).toBe(completed);
  });

  it("routes storage errors to cleanup and keeps leftover logins out of switch and restore actions while saving is off", () => {
    const providers = [
      prov({ windows: [win("5h", 98)], accounts: [acct("other")] }),
      prov({
        provider: "codex",
        windows: [],
        authenticated: false,
        authState: "missing",
        accounts: [acct("old")],
        storageError: "삭제 실패",
      }),
    ];
    const issues = collectIssues(
      input({
        data: data(providers, {
          settings: { ...data([]).settings, accountSaving: false },
          accountSavingLeftover: null,
        }),
      }),
    );
    expect(issues.find((i) => i.id.startsWith("limit:"))?.action).toBeUndefined();
    expect(issues.find((i) => i.id === "state:codex:auth")).toMatchObject({
      message: "Codex 앱에서 로그인하거나 터미널에서 codex login을 실행하세요.",
      action: { kind: "open", label: "로그인 방법 보기", route: { name: "provider", provider: "codex" } },
    });
    expect(issues.find((i) => i.id === "state:codex:storage")?.action).toMatchObject({
      kind: "open",
      route: { name: "settings" },
    });
  });

  it("respects persistent limit dismissals until the alert worsens", () => {
    const d = data([prov({ windows: [win("5h", 85)] })]);
    const [warn] = collectIssues(input({ data: d }));
    expect(warn?.dismiss?.kind).toBe("alert");
    const dismissed = warn?.dismiss?.kind === "alert" ? dismiss({}, [warn.dismiss.alert]) : {};
    expect(collectIssues(input({ data: d, dismissedAlerts: dismissed }))).toEqual([]);
    const worse = data([prov({ windows: [win("5h", 97)] })]);
    expect(collectIssues(input({ data: worse, dismissedAlerts: dismissed }))).toHaveLength(1);
  });

  it("reports provider states with readable copy and actions", () => {
    const d = data([
      prov({ provider: "claude", authState: "missing", authenticated: false, accounts: [acct("x")] }),
      prov({ provider: "codex", label: "Codex", authState: "missing", authenticated: false }),
      prov({
        provider: "agy",
        label: "Antigravity",
        error: err,
        fetchState: "backoff",
        retryAt: "2026-10-23T12:05:00Z",
      }),
    ]);
    const issues = collectIssues(input({ data: d }));
    const byId = Object.fromEntries(issues.map((i) => [i.id, i]));
    expect(byId["state:claude:auth"]).toMatchObject({
      severity: "caution",
      title: "Claude Code 로그인 필요",
      message: "저장된 계정 1개 중 하나를 선택해 로그인을 복원할 수 있습니다.",
    });
    expect(byId["state:claude:auth"]?.action).toMatchObject({ kind: "open", label: "복원할 계정 선택" });
    expect(byId["state:codex:auth"]).toMatchObject({
      message: "Codex 앱에서 로그인하거나 터미널에서 codex login을 실행하세요.",
      action: { kind: "open", label: "로그인 방법 보기", route: { name: "provider", provider: "codex" } },
    });
    expect(byId["state:agy:fetch"]).toMatchObject({ severity: "info", title: "Antigravity 조회 대기 중" });
    expect(byId["state:agy:fetch"]?.message).toContain("네트워크 오류");
    expect(byId["state:agy:fetch"]?.message).toContain("다시 시도");
  });

  it("keeps recovery available after clear-all and a legacy session dismissal", () => {
    const base = input({
      data: data([prov({ recoveryPending: true })]),
      hidden: { "state:claude:recovery": "recovery\u001f" },
    });
    const issues = collectIssues(base);
    expect(issues[0]).toMatchObject({ dismissable: false, action: { kind: "recover" } });
    expect(hideIssues({}, issues)).toEqual({});
    expect(pruneHidden(base.hidden, base)).toEqual({});
  });

  it("offers sign-in help for auth errors and retries only the affected service outside backoff", () => {
    const find = (p: Partial<ProviderStatus>) => collectIssues(input({ data: data([prov(p)]) }))[0];
    expect(
      find({ error: err, retryAt: new Date(NOW + 86400000).toISOString(), fetchState: "backoff" }),
    ).toMatchObject({ action: undefined, message: expect.stringContaining("내일") });
    expect(find({ error: { ...err, retryable: false, code: "unsupported" } })?.action).toBeUndefined();
    expect(find({ error: { ...err, retryable: false, code: "disabled" } })).toMatchObject({
      title: "Claude Code 조회 꺼짐",
      action: undefined,
    });
    expect(find({ error: { ...err, retryable: false, code: "live_disabled" } })).toMatchObject({
      title: "Claude Code 조회 꺼짐",
      action: undefined,
    });
    for (const code of ["expired", "auth"]) {
      expect(find({ error: { ...err, retryable: false, code } })?.action).toMatchObject({
        kind: "open",
        label: "로그인 방법 보기",
        route: { name: "provider", provider: "claude" },
      });
    }
    const retry = { kind: "refresh", label: "새로고침", provider: "claude" };
    for (const code of ["forbidden", "timeout"]) {
      expect(find({ error: { ...err, retryable: false, code } })?.action).toEqual(retry);
    }
    expect(
      find({ error: { ...err, retryable: false, code: "cli_unavailable" }, windows: [win("3p-5h", 20)] }),
    ).toBeUndefined();
    expect(find({ error: err })?.action).toEqual(retry);
  });

  it("merges a failed recovery into the unfinished-switch issue", () => {
    const issues = collectIssues(
      input({
        data: data([prov({ recoveryPending: true })]),
        failures: [{ key: "recover:claude", error: "잠김", at: NOW }],
      }),
    );
    expect(issues).toHaveLength(1);
    expect(issues[0]).toMatchObject({ id: "state:claude:recovery", message: "복구 실패: 잠김" });
    expect(issues[0]?.action).toMatchObject({ kind: "recover", provider: "claude" });
  });

  it("opens the affected provider from a failed deletion and retries a failed refresh", () => {
    const issues = collectIssues(
      input({
        failures: [
          { key: "remove:agy", error: "삭제 실패", at: NOW },
          { key: "refresh", error: "조회 실패", at: NOW },
        ],
      }),
    );
    expect(issues.find((i) => i.id === "command:remove:agy")?.action).toEqual({
      kind: "open",
      label: "열기",
      route: { name: "provider", provider: "agy" },
    });
    expect(issues.find((i) => i.id === "command:refresh")?.action).toEqual({
      kind: "refresh",
      label: "전체 새로고침",
    });
  });

  it("lists failed commands with which action failed", () => {
    const issues = collectIssues(
      input({
        failures: [
          { key: "refresh", error: "시간 초과", at: NOW - 1000 },
          { key: "switch:codex", error: "파일 잠김", at: NOW },
        ],
      }),
    );
    expect(issues.map((i) => i.title)).toEqual(["Codex 계정 전환 실패", "새로고침 실패"]);
    expect(issues[0]?.dismiss).toEqual({ kind: "command", key: "switch:codex" });
    expect(issues[1]?.action?.kind).toBe("refresh");
  });

  it("keeps a native notice identity after another notice disappears", () => {
    const notice = { level: "info" as const, message: "같은 안내" };
    const get = (ids: number[]) =>
      collectIssues(input({ data: data([], { notices: ids.map((id) => ({ ...notice, id })) }) }));
    expect(get([1, 2])[1]).toEqual(get([2])[0]);
    expect(get([2])[0]?.dismiss).toEqual({ kind: "notices", id: 2 });
  });

  it("disables bulk dismissal until the pending single native deletion settles", async () => {
    let finish!: () => void;
    let pending = true;
    const request = new Promise<void>((resolve) => {
      finish = resolve;
    }).then(() => {
      pending = false;
    });
    const noop = () => {};
    const actions = {
      pending: (key: string) => key === "notices" && pending,
      error: () => null,
      dismiss: noop,
      refresh: noop,
      switchTo: noop,
      remove: noop,
      recover: noop,
      setTaskbar: noop,
      setTaskbarWindow: noop,
      checkSavedAccounts: noop,
      discardRecovery: noop,
      setProviderOptions: noop,
      setAccountAlias: async () => true,
      addCustomHome: noop,
      removeCustomHome: noop,
      openLoginTerminal: noop,
      setHomePin: noop,
      setSaving: noop,
      navigate: noop,
    };
    const render = (ids: number[]) => {
      const notices = ids.map((id) => ({ id, level: "error" as const, message: String(id) }));
      const issues = collectIssues(input({ data: data([prov({ windows: [win("5h", 98)] })], { notices }) }));
      return renderToStaticMarkup(
        createElement(Notifications, { issues, actions, onDismiss: noop, onClearAll: noop }),
      ).match(/<button\b[^>]*>모두 닫기<\/button>/)?.[0];
    };
    expect(render([1, 2])).toContain(' disabled=""');
    expect(render([])).not.toContain(' disabled=""');
    finish();
    await request;
    expect(render([2])).toBeDefined();
    expect(render([2])).not.toContain(' disabled=""');
  });

  it("includes notices, notification and widget problems", () => {
    const d = data([prov()], {
      notices: [{ level: "error", message: "저장 폴더 없음" }],
      notificationError: "권한 없음",
      widget: { code: "no_space", message: "공간 부족" },
    });
    const ids = collectIssues(input({ data: d })).map((i) => i.id);
    expect(ids).toEqual(["notice:legacy:0", "app:notification", "app:widget"]);
  });

  it("shows the native taskbar status without raising a readout problem on either side", () => {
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
    for (const reason of ["left", "tray"]) {
      for (const [code, message] of [
        ["shown", "작업표시줄에 표시 중입니다."],
        ["compact", "공간이 좁아 짧게 표시 중입니다."],
      ] as const) {
        const status = decodeStatus(
          data([prov()], {
            settings: { ...data([]).settings, readoutMode: "taskbar" },
            widget: { surface: "taskbar", code, reason, message },
          }),
        );
        expect(status?.widget).toEqual({ surface: "taskbar", code, reason, message });
        if (!status) throw new Error("missing taskbar snapshot");
        expect(collectIssues(input({ data: status }))).toEqual([]);
        const html = renderToStaticMarkup(createElement(SettingsPanel, { data: status, actions }));
        expect(html.match(/<p id="readout-status"[^>]*>[^<]*<\/p>/)?.[0]).toContain(
          `text-ink-3">${message}</p>`,
        );
      }
    }
  });

  it("sorts by severity, then newest", () => {
    const d = data([
      prov({ provider: "agy", label: "Antigravity", error: err }),
      prov({ authState: "unreadable", authenticated: false }),
    ]);
    const issues = collectIssues(input({ data: d, failures: [{ key: "interval", error: "x", at: NOW + 5 }] }));
    expect(issues.map((i) => i.severity)).toEqual(["critical", "caution", "info"]);
  });
});

describe("hiding state issues", () => {
  it("keeps a dismissed state hidden when the same Rust failures are republished in another language", () => {
    const snapshot = (detail: string) =>
      data(
        [
          prov({ authState: "unreadable", authError: detail, storageError: detail }),
          prov({ provider: "codex", error: { ...err, message: detail } }),
        ],
        { notificationError: detail },
      );
    const first = input({ data: snapshot("읽지 못했습니다") });
    const hidden = hideIssues({}, collectIssues(first));
    expect(Object.keys(hidden)).toHaveLength(4);
    applyLocale("en");
    const translated = input({ data: snapshot("Could not read"), hidden });
    expect(collectIssues(translated).map((i) => i.id)).toEqual([]);
    expect(pruneHidden(hidden, translated)).toBe(hidden);
  });

  const failing = (message: string, retryAt: string | null = null, cause = "connection-refused") =>
    data([
      prov({ error: { ...err, message }, retryAt, issueIds: { auth: null, fetch: cause, storage: null } }),
    ]);

  it("stays hidden while the problem is the same, even as its clock text ticks", () => {
    const base = input({ data: failing("네트워크 오류", "2026-10-23T12:01:00Z") });
    const hidden = hideIssues({}, collectIssues(base));
    expect(hidden).toEqual({ "state:claude:fetch": expect.any(String) });
    const later = input({ data: failing("네트워크 오류", "2026-10-23T12:09:00Z"), hidden });
    expect(collectIssues(later)).toEqual([]);
    expect(pruneHidden(hidden, later)).toBe(hidden);
  });

  it("shows again when the problem changes or clears and comes back", () => {
    const hidden = hideIssues({}, collectIssues(input({ data: failing("네트워크 오류") })));
    const changed = failing("권한 없음", null, "permission-denied");
    expect(collectIssues(input({ data: changed, hidden }))).toHaveLength(1);
    expect(pruneHidden(hidden, input({ data: changed }))).toEqual({});
    expect(pruneHidden(hidden, input({ data: data([prov()]) }))).toEqual({});
  });

  it("does not hide another account or CLI folder with the same error", () => {
    const one = input({ data: data([prov({ error: err, activeAccountId: "A", home: "one" })]) });
    const hidden = hideIssues({}, collectIssues(one));
    for (const [activeAccountId, home] of [
      ["B", "one"],
      ["A", "two"],
    ] as const) {
      expect(
        collectIssues(input({ data: data([prov({ error: err, activeAccountId, home })]), hidden })),
      ).toHaveLength(1);
    }
  });

  it("scopes a hidden error to the disconnected pinned home without storing its path", async () => {
    const snapshot = async (pinnedHome: string) =>
      prepareStatus(
        data([prov({ home: null, pinnedHome, authState: "unreadable", authError: "폴더 연결 끊김" })]),
      );
    const first = input({ data: await snapshot("fixture-home-1") });
    const hidden = hideIssues({}, collectIssues(first));
    expect(JSON.stringify(hidden)).not.toContain("fixture-home-1");
    expect(collectIssues({ ...first, hidden })).toHaveLength(0);
    expect(collectIssues(input({ data: await snapshot("fixture-home-2"), hidden }))).toHaveLength(1);
  });

  it("does not hide command errors or limit alerts", () => {
    const issues = collectIssues(input({ failures: [{ key: "refresh", error: "x", at: NOW }] }));
    expect(hideIssues({}, issues)).toEqual({});
  });
});

describe("badge and announcements", () => {
  it("counts and flags critical", () => {
    const issues = collectIssues(
      input({
        data: data([
          prov({ authState: "unreadable", authenticated: false }),
          prov({ provider: "agy", label: "Antigravity", error: err }),
        ]),
      }),
    );
    expect(badgeOf(issues)).toEqual({ count: 1, critical: true });
    expect(bellLabel(issues)).toBe("주의 필요 1건 (정보 1건)");
    expect(newlyAppeared(issues, new Set())).toBe("새 알림: Claude Code 로그인 확인 필요");
  });

  it("counts first-time login guidance without marking it critical", () => {
    const issues = collectIssues(
      input({
        data: data([
          prov({ authState: "missing", authenticated: false }),
          prov({ provider: "agy", label: "Antigravity", error: err }),
        ]),
      }),
    );
    expect(badgeOf(issues)).toEqual({ count: 0, critical: false });
    expect(bellLabel(issues)).toBe("주의 필요 0건 (정보 2건)");
    expect(bellLabel([])).toBe("알림 없음");
  });

  it("announces only new critical/caution issues, by title", () => {
    const issues = collectIssues(
      input({
        data: data([
          prov({ authState: "missing", authenticated: false }),
          prov({ provider: "agy", label: "Antigravity", error: err }),
        ]),
      }),
    );
    expect(newlyAppeared(issues, new Set())).toBe("");
    expect(newlyAppeared(issues, new Set(issues.map(announcementKey)))).toBe("");
  });

  it("announces escalation and recurrence without repeating an unchanged warning", () => {
    const at = (u: number) => collectIssues(input({ data: data([prov({ windows: [win("5h", u)] })]) }));
    const seen = new Set(at(80).map(announcementKey));
    expect(newlyAppeared(at(95), seen)).toContain("거의 소진");
    expect(newlyAppeared(at(80), seen)).toBe("");
    expect(newlyAppeared(at(80), new Set())).toContain("부족");
  });

  it("names commands", () => {
    expect(commandTitle("pin:agy")).toBe("Antigravity CLI 폴더 고정 실패");
    expect(commandTitle("mystery")).toBe("작업 실패");
  });
});

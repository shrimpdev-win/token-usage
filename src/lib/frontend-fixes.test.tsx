// Regression tests for frontend UI controls, accessibility, state, storage, and formatting fixes.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { applyLocale } from "./i18n";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { Icons, RadioDot, Switch, trapDialogTab } from "@/components/controls";
import { Dashboard, effectiveNow, nextAnnouncementState } from "@/components/dashboard";
import { footerText, refreshResult } from "./refresh";
import { Home } from "@/components/home";
import { BellIcon, focusDisposition, Notifications, shouldRestoreFocus } from "@/components/notifications";
import { isSwitchLookupFailed, ProviderPage, SwitchResult } from "@/components/provider-page";
import { nextFinishedState, SettingsPanel, type SettingsActions } from "@/components/settings-panel";
import { nextTabIndex, TabBar } from "@/components/tab-bar";
import { UsageRow } from "@/components/usage-row";
import type { AppActions } from "./actions";
import { DISMISSED_KEY, migrateDismissed } from "./alert-storage";
import { reconcile, type Dismissed } from "./alerts";
import { fmtRelative, fmtReset, fmtResetFull } from "./format";
import { collectIssues, WIDGET_PROBLEMS, type Issue } from "./issues";
import { decodeStatus } from "./status-contract";
import type { ProviderStatus, SavedAccount, StatusData, UsageWindow } from "./types";
import { resetClock } from "./view";

const NOW = Date.parse("2026-10-23T12:00:00Z");

const win = (id: string, utilization: number, extra: Partial<UsageWindow> = {}): UsageWindow => ({
  id,
  label: id,
  utilization,
  resetsAt: null,
  windowMinutes: 300,
  source: "live",
  freshness: "fresh",
  ...extra,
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
  provider: "codex",
  label: "Codex",
  installed: true,
  authenticated: true,
  authState: "ok",
  authError: null,
  activeAccountId: "a",
  account: { email: "a@example.com" },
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

const statusData = (providers: ProviderStatus[], over: Partial<StatusData> = {}): StatusData => ({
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
    accountSaving: false,
  },
  widget: { code: "shown", message: "" },
  notificationError: null,
  notices: [],
  providers,
  ...over,
});

const makeActions = (over: Partial<AppActions> = {}): AppActions => ({
  pending: () => false,
  error: () => null,
  dismiss: vi.fn(),
  refresh: vi.fn(),
  checkSavedAccounts: vi.fn(),
  discardRecovery: vi.fn(),
  setAccountAlias: vi.fn(),
  setProviderOptions: vi.fn(),
  addCustomHome: vi.fn(),
  removeCustomHome: vi.fn(),
  openLoginTerminal: vi.fn(),
  switchTo: vi.fn(),
  remove: vi.fn(),
  recover: vi.fn(),
  setTaskbar: vi.fn(),
  setTaskbarWindow: vi.fn(),
  setHomePin: vi.fn(),
  setSaving: vi.fn(),
  navigate: vi.fn(),
  ...over,
});

const makeSettingsActions = (over: Partial<SettingsActions> = {}): SettingsActions => ({
  dismiss: vi.fn(),
  pending: () => false,
  error: () => null,
  setInterval: vi.fn(),
  setAutostart: vi.fn(),
  setNotifications: vi.fn(),
  testNotification: vi.fn(),
  setReadoutMode: vi.fn(),
  setResetAlerts: vi.fn(),
  setOverlayOpacity: vi.fn(),
  resetOverlayPosition: vi.fn(),
  setLanguage: vi.fn(),
  setSaving: vi.fn(),
  ...over,
});

beforeEach(() => applyLocale("ko"));
afterEach(() => vi.unstubAllGlobals());

describe("controls, CSS, and index.html", () => {
  it("keeps Switch checked thumb root-font-size-safe and RadioDot center visible", () => {
    const swOn = renderToStaticMarkup(
      <Switch id="s1" describedBy="h1" checked label="토글" onChange={() => {}} />,
    );
    expect(swOn).toContain("switch-track");
    expect(swOn).toContain("min-h-8");
    expect(swOn).toContain("switch-thumb");
    expect(swOn).toContain('id="s1"');
    expect(swOn).toContain('aria-describedby="h1"');
    expect(swOn).toContain('aria-label="토글"');

    const dotOn = renderToStaticMarkup(<RadioDot checked />);
    expect(dotOn).toContain("border-[4px]");
    expect(dotOn).not.toContain("border-[5px]");
  });

  it("traps Tab and Shift+Tab across general focusables and dialog root", () => {
    const link = { id: "link" } as unknown as HTMLElement;
    const primary = { id: "primary" } as unknown as HTMLElement;
    const cancel = { id: "cancel" } as unknown as HTMLElement;
    const elements = [link, primary, cancel];
    const dialog = {
      querySelectorAll: (selector: string) => {
        expect(selector).toContain("[href]");
        expect(selector).toContain("input:not(:disabled)");
        expect(selector).toContain("select:not(:disabled)");
        expect(selector).toContain('[tabindex]:not([tabindex="-1"])');
        return elements;
      },
      contains: (node: Element | null) =>
        node === (dialog as unknown as Element) || elements.includes(node as unknown as HTMLElement),
    } as unknown as HTMLElement;

    expect(trapDialogTab(dialog, true, link)).toBe(cancel);
    expect(trapDialogTab(dialog, false, cancel)).toBe(link);
    expect(trapDialogTab(dialog, false, link)).toBeNull();
    expect(trapDialogTab(dialog, true, dialog)).toBe(cancel);
    expect(trapDialogTab(dialog, false, dialog)).toBe(link);

    const emptyDialog = { querySelectorAll: () => [], contains: () => true } as unknown as HTMLElement;
    expect(trapDialogTab(emptyDialog, false, emptyDialog)).toBe(emptyDialog);
    expect(trapDialogTab(emptyDialog, true, emptyDialog)).toBe(emptyDialog);
  });

  it("cleans dead CSS, restores forced-colors select, and aligns index theme-color", () => {
    const css = ["tokens", "controls", "provider", "shell", "select", "accessibility"]
      .map((name) => readFileSync(resolve("src/styles/" + name + ".css"), "utf8"))
      .join("\n");
    expect(css).not.toContain(".scrollbar-thin");
    expect(css).not.toContain("pulse-dot");
    expect(css).not.toContain(".live-dot");
    expect(css).not.toContain("--color-accent-strong");
    expect(css).not.toContain("--color-info-bg");
    expect(css).not.toContain("--radius-flyout");
    expect(css).toContain(".bar-fill.stale");
    expect(css).toMatch(
      /@media \(forced-colors: active\)[\s\S]*select\s*\{[\s\S]*appearance:\s*auto;[\s\S]*background-image:\s*none;[\s\S]*padding-right:\s*8px !important;/,
    );

    const html = readFileSync(resolve("index.html"), "utf8");
    const colors = css.match(/--color-bg: light-dark\((#[\da-f]+), (#[\da-f]+)\)/);
    expect(colors).toBeTruthy();
    expect(html).toContain(`content="${colors![1]}" media="(prefers-color-scheme: light)"`);
    expect(html).toContain(`content="${colors![2]}" media="(prefers-color-scheme: dark)"`);
  });
});

describe("provider-page fixes", () => {
  it("renders inline command errors with dismiss buttons for all provider command keys", () => {
    const errors: Record<string, string> = {
      "switch:codex": "전환 잠금",
      "remove:codex": "삭제 권한 없음",
      "recover:codex": "복구 실패 사유",
      saving: "저장 설정 쓰기 실패",
      "taskbar:codex": "작업표시줄 실패",
      "window:codex": "기준 저장 실패",
      "pin:codex": "폴더 고정 실패",
    };
    const html = renderToStaticMarkup(
      <ProviderPage
        status={prov({ authenticated: false, home: null, homes: [] })}
        now={NOW}
        saving={false}
        actions={makeActions({ error: (k) => errors[k] ?? null })}
      />,
    );
    for (const [key, msg] of Object.entries(errors)) {
      expect(html).toContain(`data-error-key="${key}"`);
      expect(html).toContain(msg);
    }
    expect(html.match(/닫기"/g)?.length).toBeGreaterThanOrEqual(Object.keys(errors).length);
  });

  it("prefers the case-insensitive pinned home id over raw pinnedHome and aligns fallback option with missingPin", () => {
    const html = renderToStaticMarkup(
      <ProviderPage
        status={prov({
          pinnedHome: "c:\\users\\me\\.codex",
          homes: [
            {
              id: "C:\\Users\\Me\\.codex",
              path: "C:\\Users\\Me\\.codex",
              masked: "~\\.codex",
              pinned: true,
              active: true,
            },
            { id: "D:\\alt\\.codex", path: "D:\\alt\\.codex", masked: "D:\\alt", pinned: false, active: false },
          ],
        })}
        now={NOW}
        saving={false}
        actions={makeActions()}
      />,
    );
    expect(html).toContain('<option value="C:\\Users\\Me\\.codex" selected="">');
    expect(html).not.toContain("고정 폴더 연결 끊김");

    // Matches missingPin(s): id === pinnedHome counts as connected even when pinned flag is false.
    const byId = renderToStaticMarkup(
      <ProviderPage
        status={prov({
          pinnedHome: "C:\\Users\\Me\\.codex",
          homes: [
            {
              id: "C:\\Users\\Me\\.codex",
              path: "C:\\Users\\Me\\.codex",
              masked: "~\\.codex",
              pinned: false,
              active: true,
            },
            { id: "D:\\alt\\.codex", path: "D:\\alt\\.codex", masked: "D:\\alt", pinned: false, active: false },
          ],
        })}
        now={NOW}
        saving={false}
        actions={makeActions()}
      />,
    );
    expect(byId).toContain('<option value="C:\\Users\\Me\\.codex" selected="">');
    expect(byId).not.toContain("고정 폴더 연결 끊김");

    // Actually disconnected pinnedHome renders and selects the fallback option.
    const disconnected = renderToStaticMarkup(
      <ProviderPage
        status={prov({
          pinnedHome: "Z:\\missing\\.codex",
          homes: [
            {
              id: "C:\\Users\\Me\\.codex",
              path: "C:\\Users\\Me\\.codex",
              masked: "~\\.codex",
              pinned: false,
              active: true,
            },
          ],
        })}
        now={NOW}
        saving={false}
        actions={makeActions()}
      />,
    );
    expect(disconnected).toContain(
      '<option value="Z:\\missing\\.codex" selected="">고정 폴더 연결 끊김</option>',
    );
  });

  it("excludes partial cli_unavailable with live windows from SwitchResult lookupFailed", () => {
    const cliErr = { code: "cli_unavailable", message: "agy 없음", retryable: false, retryAfter: null };
    expect(isSwitchLookupFailed(prov({ error: cliErr, windows: [win("3p-5h", 20)] }))).toBe(false);
    expect(isSwitchLookupFailed(prov({ error: cliErr, windows: [] }))).toBe(true);
    expect(
      isSwitchLookupFailed(prov({ error: cliErr, windows: [win("3p-5h", 20)], fetchState: "backoff" })),
    ).toBe(true);
    expect(
      isSwitchLookupFailed(
        prov({
          error: { code: "disabled", message: "비활성", retryable: false, retryAfter: null },
          windows: [],
        }),
      ),
    ).toBe(true);
    expect(isSwitchLookupFailed(prov({ error: null, fetchState: "idle" }))).toBe(false);
  });

  it("keeps role=listitem on direct children of role=list when switching is unavailable", () => {
    const a1 = acct("refresh:0123456789abcdef", {
      email: "u@x.com",
      maskedId: "m1",
      savedAt: "2026-10-01T00:00:00Z",
    });
    const a2 = acct("refresh:fedcba9876543210", {
      email: "u@x.com",
      maskedId: "m2",
      savedAt: "2026-10-02T00:00:00Z",
    });
    const html = renderToStaticMarkup(
      <ProviderPage
        status={prov({
          provider: "agy",
          label: "Antigravity",
          accountActions: { save: true, switch: false, remove: true, reason: "전환 불가" },
          accounts: [acct("google:active", { current: true }), a1, a2],
        })}
        now={NOW}
        saving
        actions={makeActions()}
      />,
    );
    expect(html).toContain('role="list" aria-label="Antigravity 계정"');
    expect(html).not.toContain('role="radio"');
    // Direct children: 1 individual account + 1 collapsed group => 2 listitems.
    expect(html.match(/role="listitem"/g)).toHaveLength(2);
    expect(html).toContain('<div role="listitem" class="account-row"');
    expect(html).toContain('<div role="listitem"><button class="previous-toggle"');
  });

  it("formats stale account detail with lastSuccessAt fallback and no trailing space, and avoids leading space when authError is null", () => {
    const t = new Date(2026, 9, 23, 10, 15).toISOString();
    const withFallback = renderToStaticMarkup(
      <ProviderPage
        status={prov({
          lastSuccessAt: t,
          windows: [win("5h", 40, { freshness: "stale" })],
          accounts: [acct("a", { current: true })],
        })}
        now={new Date(2026, 9, 23, 12, 0).getTime()}
        saving
        actions={makeActions()}
      />,
    );
    expect(withFallback).toContain("이전 값 · 10:15 기준");

    const noClock = renderToStaticMarkup(
      <ProviderPage
        status={prov({
          lastSuccessAt: null,
          windows: [win("5h", 40, { freshness: "stale" })],
          accounts: [acct("a", { current: true, checkedAt: null })],
        })}
        now={NOW}
        saving
        actions={makeActions()}
      />,
    );
    expect(noClock).toContain("이전 값</small>");
    expect(noClock).not.toContain("이전 값 </small>");

    const loggedOut = renderToStaticMarkup(
      <ProviderPage
        status={prov({ authenticated: false, authState: "missing", authError: null })}
        now={NOW}
        saving={false}
        actions={makeActions()}
      />,
    );
    expect(loggedOut).toMatch(/<p\b[^>]*>Codex 앱에서 로그인하거나/);
  });
});

describe("notifications fixes", () => {
  const issue = (id: string): Issue => ({
    id,
    severity: "info",
    title: id,
    message: "내용",
    action: { kind: "refresh", label: "새로고침" },
    dismissable: true,
    dismiss: { kind: "notices", id: 1 },
    signature: id,
    at: NOW,
  });

  it("defers focus restoration until dismissed IDs disappear and disarms on failed or settled dismiss_notices", () => {
    const a = issue("notice:1");
    const b = issue("notice:2");
    const pending = { removedIds: ["notice:1"], next: "notice:2", awaitsNotices: true };
    expect(shouldRestoreFocus(pending, [a, b])).toBe(false);
    expect(shouldRestoreFocus(pending, [b])).toBe(true);
    expect(shouldRestoreFocus(null, [b])).toBe(false);

    // Async native notice in flight -> wait; succeeds and disappears -> restore.
    expect(focusDisposition(pending, [a, b], true, null, false)).toBe("wait");
    expect(focusDisposition(pending, [b], false, null, true)).toBe("restore");
    // Async native notice fails (or settles without removing the notice) -> clear so a later poll cannot steal focus.
    expect(focusDisposition(pending, [a, b], false, "IPC 실패", true)).toBe("clear");
    expect(focusDisposition(pending, [a, b], true, "IPC 실패", false)).toBe("clear");
    expect(focusDisposition(pending, [a, b], false, null, true)).toBe("clear");

    const bulk = { removedIds: ["notice:1", "notice:2"], next: null, awaitsNotices: true };
    expect(shouldRestoreFocus(bulk, [b])).toBe(false);
    expect(shouldRestoreFocus(bulk, [])).toBe(true);
    expect(focusDisposition(bulk, [b], true, null, false)).toBe("wait");
    expect(focusDisposition(bulk, [b], false, "실패", true)).toBe("clear");
    expect(focusDisposition(bulk, [], false, null, true)).toBe("restore");
  });

  it("uses WCAG 24px (h-8 / min-h-8) targets for notification buttons", () => {
    const html = renderToStaticMarkup(
      <Notifications
        issues={[issue("notice:1")]}
        actions={makeActions()}
        onDismiss={() => {}}
        onClearAll={() => {}}
      />,
    );
    expect(html).not.toContain("min-h-7");
    expect(html).not.toContain("h-7 w-7");
    expect(html).toContain("min-h-8");
    expect(html).toContain("h-8 w-8");
  });
});

describe("settings-panel fixes", () => {
  it("resets flash sequence on repeated finishes and skips failed commands", () => {
    const first = nextFinishedState(
      "testNotification",
      () => false,
      () => null,
      null,
    );
    expect(first).toEqual({ key: "testNotification", seq: 1 });
    const second = nextFinishedState(
      "testNotification",
      () => false,
      () => null,
      first,
    );
    expect(second).toEqual({ key: "testNotification", seq: 2 });

    const failed = nextFinishedState(
      "testNotification",
      () => false,
      (k) => (k === "testNotification" ? "실패" : null),
      second,
    );
    expect(failed).toBeNull();
  });

  it("wires switch labels/descriptions, secondary saving cleanup row, shared WIDGET_PROBLEMS, and Korean copy", () => {
    const html = renderToStaticMarkup(
      <SettingsPanel
        data={statusData([], {
          widget: { code: "unsupported", message: "지원되지 않는 작업표시줄" },
          accountSavingLeftover: 0,
        })}
        actions={makeSettingsActions({
          pending: (k) => k === "testNotification",
          error: (k) => (k === "saving" ? "권한 없음" : null),
        })}
      />,
    );
    expect(html).not.toContain('aria-label="설정"');
    expect(html).toContain("요청 중…");
    expect(html).toContain("오류 닫기");
    expect(html).not.toContain("남은 저장본 삭제");
    expect(html).toContain("적용하지 못했습니다: 권한 없음");
    // All remaining switches have id + aria-describedby + aria-label
    const switches = html.match(/<button[^>]*role="switch"[^>]*>/g) ?? [];
    expect(switches).toHaveLength(5);
    expect(html).toMatch(
      /<div id="readout-mode" role="radiogroup" aria-labelledby="readout-mode-label" aria-describedby="readout-status"/,
    );
    for (const sw of switches) {
      expect(sw).toMatch(/\bid="/);
      expect(sw).toMatch(/\baria-describedby="/);
      expect(sw).toMatch(/\baria-label="/);
    }
    expect(WIDGET_PROBLEMS.has("unsupported")).toBe(true);
    expect(
      collectIssues({
        data: statusData([], { widget: { code: "unsupported", message: "미지원" } }),
        failures: [],
        dismissedAlerts: {},
        hidden: {},
        now: NOW,
      }),
    ).toEqual([expect.objectContaining({ id: "app:widget" })]);

    const dupTestErr = renderToStaticMarkup(
      <SettingsPanel
        data={statusData([])}
        actions={makeSettingsActions({
          error: (k) => (k === "testNotification" ? "알림을 표시하지 못했습니다: 권한 거부" : null),
        })}
      />,
    );
    expect(dupTestErr).toContain("알림을 표시하지 못했습니다: 권한 거부");
    expect(dupTestErr).not.toContain("적용하지 못했습니다: 알림을 표시하지 못했습니다");
  });
});

describe("dashboard, tab-bar, usage-row, and home fixes", () => {
  it("anchors effectiveNow to snapshot generatedAt and preserves announcements across info churn", () => {
    const snap = "2026-10-23T12:00:10.000Z";
    const snapMs = Date.parse(snap);
    expect(effectiveNow(snapMs - 10_000, snap)).toBe(snapMs);
    expect(effectiveNow(snapMs + 5_000, snap)).toBe(snapMs + 5_000);
    expect(effectiveNow(12345, "invalid")).toBe(12345);

    const crit: Issue = {
      id: "a",
      severity: "critical",
      title: "긴급 A",
      message: "",
      dismissable: true,
      signature: "a",
      at: NOW,
    };
    const info: Issue = {
      id: "i",
      severity: "info",
      title: "정보 I",
      message: "",
      dismissable: true,
      signature: "i",
      at: NOW,
    };
    const s1 = nextAnnouncementState([crit], "", "");
    expect(s1.announcement).toBe("새 알림: 긴급 A");
    // Info issue appearing/disappearing does not wipe the live announcement.
    const s2 = nextAnnouncementState([crit, info], s1.seenIds, s1.announcement);
    expect(s2.announcement).toBe("새 알림: 긴급 A");
    expect(s2.seenIds).toBe(s1.seenIds);
    // Clearing all attention issues clears the live announcement.
    const s3 = nextAnnouncementState([info], s2.seenIds, s2.announcement);
    expect(s3.announcement).toBe("");
    expect(s3.seenIds).toBe("");
    // Returning attention issue announces again.
    const s4 = nextAnnouncementState([crit], s3.seenIds, s3.announcement);
    expect(s4.announcement).toBe("새 알림: 긴급 A");
  });

  it("renders Dashboard connectionError banner with a type=button reconnect control", () => {
    const html = renderToStaticMarkup(
      <Dashboard initial={statusData([prov()])} connectionError="연결 끊김" reconnect={() => {}} />,
    );
    expect(html).toContain('role="alert"');
    expect(html).toContain("연결 끊김");
    expect(html).toContain('type="button"');
    expect(html).toContain("다시 연결");
  });

  it("moves through rail tabs with either arrow axis plus Home/End and uses concise missingPin label", () => {
    expect(nextTabIndex(6, 1, "ArrowRight")).toBe(2);
    expect(nextTabIndex(6, 1, "ArrowLeft")).toBe(0);
    expect(nextTabIndex(6, 1, "Home")).toBe(0);
    expect(nextTabIndex(6, 1, "End")).toBe(5);
    expect(nextTabIndex(6, 1, "ArrowUp")).toBe(0);
    expect(nextTabIndex(6, 1, "ArrowDown")).toBe(2);
    expect(nextTabIndex(6, 1, "PageDown")).toBe(1);

    const html = renderToStaticMarkup(
      <TabBar
        providers={[prov({ installed: false, pinnedHome: "C:\\gone", homes: [] })]}
        issues={[]}
        active={{ name: "home" }}
        onSelect={() => {}}
      />,
    );
    expect(html).toContain('aria-label="Codex (고정 폴더 연결 끊김)"');
    expect(html).toContain('title="Codex (고정 폴더 연결 끊김)"');
  });

  it("applies stale hatched fill class and expired row label title in UsageRow", () => {
    const staleHtml = renderToStaticMarkup(
      <UsageRow w={win("5h", 40, { freshness: "stale" })} provider="claude" now={NOW} meter />,
    );
    expect(staleHtml).toContain('class="fill bar-fill stale"');

    const freshHtml = renderToStaticMarkup(
      <UsageRow w={win("5h", 40, { freshness: "fresh" })} provider="claude" now={NOW} meter />,
    );
    expect(freshHtml).toContain('class="fill bar-fill good"');

    const expiredHtml = renderToStaticMarkup(
      <UsageRow
        w={win("5h", 40, { label: "매우 긴 한도 이름", freshness: "expired" })}
        provider="claude"
        now={NOW}
        meter
      />,
    );
    expect(expiredHtml).toContain('title="매우 긴 한도 이름"');
  });

  it("does not show first-run guidance on Home when a provider has a broken pinned folder", () => {
    const broken = prov({ installed: false, authenticated: false, pinnedHome: "C:\\gone", homes: [] });
    const html = renderToStaticMarkup(<Home data={statusData([broken])} now={NOW} actions={makeActions()} />);
    expect(html).not.toContain("사용할 서비스를 선택하면 로그인 방법을 볼 수 있습니다.");
  });
});

describe("contract, storage, alerts, and format fixes", () => {
  it("normalizes explicit null source and freshness in storedWindow during decodeStatus", () => {
    const base = statusData([
      prov({
        accounts: [
          acct("b", {
            windows: [
              {
                id: "5h",
                label: "5시간",
                utilization: 50,
                resetsAt: null,
                windowMinutes: 300,
                source: null,
                freshness: null,
              } as unknown as UsageWindow,
            ],
          }),
        ],
      }),
    ]);
    const decoded = decodeStatus(base);
    expect(decoded).not.toBeNull();
    expect(decoded?.providers[0]?.accounts[0]?.windows[0]).toMatchObject({
      source: "local",
      freshness: "stale",
    });
  });

  it("skips unknown providers in migrateDismissed so plaintext legacy storage is still deleted", async () => {
    const store = new Map([
      [
        "dismissedAlerts.v2",
        JSON.stringify({
          "unknown\u001fraw@example.com\u001f5h": "warn",
          "codex\u001fvalid@example.com\u001f5h": "critical",
        }),
      ],
    ]);
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => store.set(k, v),
      removeItem: (k: string) => store.delete(k),
    });
    await migrateDismissed();
    expect(store.has("dismissedAlerts.v2")).toBe(false);
    const saved = store.get(DISMISSED_KEY) ?? "";
    expect(saved).toContain("critical");
    expect(saved).not.toContain("unknown");
    expect(saved).not.toContain("example.com");
  });

  it("merges multiple legacyIds mapping to the same canonical key keeping highest severity and latest timestamps", () => {
    const successor = win("canonical", 97, { legacyIds: ["old1", "old2"] });
    const providers = [prov({ provider: "claude", activeAccountId: "a", windows: [successor] })];
    const k1 = "claude\u001fa\u001fold1";
    const k2 = "claude\u001fa\u001fold2";
    const canonicalKey = "claude\u001fa\u001fcanonical";

    const d1: Dismissed = {
      [k1]: { level: "critical", end: 1_000, observed: 900 },
      [k2]: { level: "warn", end: 2_000, observed: 1_500 },
    };
    const r1 = reconcile(d1, providers);
    expect(r1[canonicalKey]).toEqual({ level: "critical", end: 2_000, observed: 1_500 });

    // Order-independent when canonical key also existed with lower severity.
    const d2: Dismissed = {
      [canonicalKey]: { level: "warn", end: 2_000, observed: 1_500 },
      [k1]: { level: "critical", end: 1_000, observed: 900 },
    };
    const r2 = reconcile(d2, providers);
    expect(r2[canonicalKey]).toEqual({ level: "critical", end: 2_000, observed: 1_500 });

    // String + object dismissal merge preserves highest level and timestamps.
    const d3: Dismissed = {
      [k1]: "critical",
      [k2]: { level: "warn", end: 2_000, observed: 1_500 },
    };
    expect(reconcile(d3, providers)[canonicalKey]).toEqual({ level: "critical", end: 2_000, observed: 1_500 });
  });

  it("avoids 60분 전 / 24시간 전 / 7일 전 rounding boundaries and omits zero units in duration", () => {
    const ago = (ms: number) => fmtRelative(new Date(NOW - ms).toISOString(), NOW);
    expect(ago(59.5 * 60_000 - 1)).toBe("59분 전");
    expect(ago(59.5 * 60_000)).toBe("1시간 전");
    expect(ago(23.5 * 3_600_000 - 1)).toBe("23시간 전");
    expect(ago(23.5 * 3_600_000)).toBe("1일 전");
    expect(ago(6.5 * 86_400_000 - 1)).toBe("6일 전");
    expect(ago(6.5 * 86_400_000)).not.toContain("7일 전");

    expect(fmtReset(new Date(NOW + 2 * 3_600_000).toISOString(), NOW)).toEqual({
      kind: "future",
      text: "리셋까지 2시간",
    });
    expect(fmtReset(new Date(NOW + 48 * 3_600_000).toISOString(), NOW)).toEqual({
      kind: "future",
      text: "리셋까지 2일",
    });
    expect(fmtReset(new Date(NOW + (2 * 86_400_000 + 3 * 3_600_000)).toISOString(), NOW)).toEqual({
      kind: "future",
      text: "리셋까지 2일 3시간",
    });
    expect(fmtResetFull(new Date(NOW + 2 * 3_600_000).toISOString(), NOW)).toContain("(2시간 후)");
  });
});

describe("UI/UX polish regression tests", () => {
  const mkIssue = (id: string, severity: Issue["severity"], over: Partial<Issue> = {}): Issue => ({
    id,
    severity,
    title: id,
    message: "내용",
    dismissable: true,
    dismiss: { kind: "state" },
    signature: id,
    at: NOW,
    ...over,
  });

  it("renders closed 8-tooth Icons.gear (not sun rays) and chevron, trash, and check icons", () => {
    const gear = renderToStaticMarkup(Icons.gear);
    expect(gear).toContain('viewBox="0 0 16 16"');
    expect(gear).toContain('aria-hidden="true"');
    expect(gear).toContain('fill="currentColor"');
    expect(gear).toContain('fill-rule="evenodd"');
    expect(gear).toContain("L7 1ZM8 5.25");
    expect(gear).toContain('0-5.5Z"');
    expect(gear).not.toContain("<circle");
    expect(gear).not.toContain("<line");

    const chevron = renderToStaticMarkup(Icons.chevron);
    expect(chevron).toContain('viewBox="0 0 12 12"');
    expect(chevron).toContain('aria-hidden="true"');
    expect(chevron).toContain('d="m4.5 2.5 3.5 3.5-3.5 3.5"');

    const trash = renderToStaticMarkup(Icons.trash);
    expect(trash).toContain('viewBox="0 0 14 14"');
    expect(trash).toContain('aria-hidden="true"');
    expect(trash).toContain('stroke="currentColor"');
    expect(trash).toContain('d="M2 3.5h10');

    const check = renderToStaticMarkup(Icons.check);
    expect(check).toContain('viewBox="0 0 14 14"');
    expect(check).toContain('aria-hidden="true"');
    expect(check).toContain('d="m2.25 7 3 3 6.5-6.5"');
  });

  it("shows attention-only numeric badge vs subtle info-only dot, centered bell, and the selected rail tab", () => {
    const infoOnly = renderToStaticMarkup(
      <TabBar
        providers={[prov()]}
        issues={[mkIssue("i1", "info"), mkIssue("i2", "info")]}
        active={{ name: "home" }}
        onSelect={() => {}}
      />,
    );
    expect(infoOnly).toContain("tab-info-dot");
    expect(infoOnly).not.toContain("tab-badge");
    expect(infoOnly).toContain('aria-label="주의 필요 0건 (정보 2건)"');
    expect(infoOnly).toMatch(/id="tab-home"[^>]*aria-selected="true"[^>]*class="rail-btn ?"/);
    expect(infoOnly).toContain('d="M6 16.5V11a6 6 0 1 1 12 0v5.5l1.5 2H4.5zM10 20.5a2 2 0 0 0 4 0"');

    const mixed = renderToStaticMarkup(
      <TabBar
        providers={[prov()]}
        issues={[mkIssue("c1", "caution"), mkIssue("i1", "info"), mkIssue("i2", "info")]}
        active={{ name: "provider", provider: "codex" }}
        onSelect={() => {}}
      />,
    );
    expect(mixed).toMatch(
      /class="rail-btn util"><svg[\s\S]*?<span aria-hidden="true" class="rail-badge tab-badge num">1<\/span>/,
    );
    expect(mixed).not.toContain("tab-info-dot");
    expect(mixed).toMatch(/id="tab-provider-codex"[^>]*aria-selected="true"[^>]*class="rail-btn brand-codex/);

    const manyCritical = renderToStaticMarkup(
      <TabBar
        providers={[prov()]}
        issues={[
          mkIssue("x0", "critical"),
          ...Array.from({ length: 9 }, (_, i) => mkIssue(`c${i}`, "caution")),
        ]}
        active={{ name: "alerts" }}
        onSelect={() => {}}
      />,
    );
    expect(manyCritical).toMatch(
      /class="rail-btn util crit"><svg[\s\S]*?class="rail-badge tab-badge num">9\+<\/span>/,
    );
    expect(manyCritical).toContain('fill="currentColor"');

    const bell = renderToStaticMarkup(<BellIcon />);
    expect(bell).toContain('viewBox="0 0 24 24"');
    expect(bell).toContain('fill="none"');
    expect(bell).toContain("H4.5z");
  });

  it("renders fresh urgency markers, reset label formatting, and non-faded stale bars in UsageRow", () => {
    const seriousHtml = renderToStaticMarkup(<UsageRow w={win("5h", 80)} provider="claude" now={NOW} meter />);
    expect(seriousHtml).toContain(
      '<span aria-hidden="true">▲ </span>20%</span><span class="quota-unit">남음</span>',
    );
    expect(seriousHtml).toContain("text-serious");

    const criticalHtml = renderToStaticMarkup(<UsageRow w={win("5h", 95)} provider="claude" now={NOW} meter />);
    expect(criticalHtml).toContain(
      '<span aria-hidden="true">■ </span>5%</span><span class="quota-unit">남음</span>',
    );
    expect(criticalHtml).toContain("text-critical");

    const normalHtml = renderToStaticMarkup(<UsageRow w={win("5h", 50)} provider="claude" now={NOW} meter />);
    expect(normalHtml).toContain("50% 남음");
    expect(normalHtml).not.toContain("▲");
    expect(normalHtml).not.toContain("■");

    const staleLow = renderToStaticMarkup(
      <UsageRow w={win("5h", 96, { freshness: "stale" })} provider="claude" now={NOW} meter />,
    );
    expect(staleLow).toContain('class="fill bar-fill stale"');
    expect(staleLow).not.toContain("opacity-45");
    expect(staleLow).not.toContain("■");
    expect(staleLow).not.toContain("▲");
    expect(staleLow).toContain("text-ink-3");

    const resetIso = new Date(NOW + 2 * 3_600_000).toISOString();
    const expectedClock = resetClock(resetIso, NOW);
    const withReset = renderToStaticMarkup(
      <UsageRow w={win("5h", 40, { resetsAt: resetIso })} provider="claude" now={NOW} meter />,
    );
    expect(withReset).toContain(`리셋 ${expectedClock} (2시간 후)`);
    expect(
      renderToStaticMarkup(<UsageRow w={win("5h", 40, { resetsAt: resetIso })} provider="claude" now={NOW} />),
    ).toContain(`${expectedClock} 리셋`);

    const badReset = renderToStaticMarkup(
      <UsageRow w={win("5h", 40, { resetsAt: "not-a-date" })} provider="claude" now={NOW} meter />,
    );
    expect(badReset).toContain(">시간 확인 불가</span>");
    expect(badReset).not.toContain("시간 확인 불가 리셋");
    expect(badReset).toContain("usage-detail");

    const css = readFileSync(resolve("src/styles/provider.css"), "utf8");
    expect(css).toMatch(/@media \(max-width: 360px\) \{[\s\S]*\.service-strip \{/);
    expect(css).toMatch(/\.bar-fill\.stale \{\s*background: var\(--color-ink-3\);\s*\}/);
  });

  it("renders service strips with actionable subcopy and stepped first-run onboarding in Home", () => {
    const providers = [
      prov({ provider: "claude", label: "Claude Code", installed: false, authenticated: false, windows: [] }),
      prov({ provider: "codex", label: "Codex", authenticated: false, authState: "missing", windows: [] }),
      prov({
        provider: "agy",
        label: "Antigravity",
        windows: [],
        error: { code: "network", message: "네트워크 오류", retryable: true, retryAfter: null },
      }),
    ];
    const html = renderToStaticMarkup(<Home data={statusData(providers)} now={NOW} actions={makeActions()} />);
    expect(html.match(/<li class="service-strip[^"]*"/g)).toHaveLength(3);
    expect(html.match(/class="strip-main" data-nav="provider:/g)).toHaveLength(3);
    expect(html).toContain("설치 또는 로그인 필요 · 방법 보기");
    expect(html).toContain("로그인 필요 · 방법 보기");
    expect(html).toContain("네트워크 오류");
    expect(html).not.toContain("① 서비스 선택");

    const restorable = renderToStaticMarkup(
      <Home
        data={statusData(
          [prov({ authenticated: false, authState: "missing", windows: [], accounts: [acct("saved")] })],
          {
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
          },
        )}
        now={NOW}
        actions={makeActions()}
      />,
    );
    expect(restorable).toContain("로그인 필요 · 저장된 계정으로 복원");

    const firstRun = renderToStaticMarkup(
      <Home
        data={statusData(
          (["claude", "codex", "agy"] as const).map((provider) =>
            prov({ provider, installed: false, authenticated: false, windows: [] }),
          ),
        )}
        now={NOW}
        actions={makeActions()}
      />,
    );
    expect(firstRun).toContain("<li>서비스 선택</li>");
    expect(firstRun).toContain("<li>로그인</li>");
    expect(firstRun).toContain("<li>전체 새로고침</li>");
  });

  it("hides contextual switch bar until selection, uses trash/check icons, and auto-opens the advanced fold only when needed in ProviderPage", () => {
    const switchable = renderToStaticMarkup(
      <ProviderPage
        status={prov({ accounts: [acct("a", { current: true }), acct("b")] })}
        now={NOW}
        saving
        actions={makeActions()}
      />,
    );
    expect(switchable).toMatch(/^<div class="[^"]*shrink-0[^"]*">/);
    expect(switchable).toContain('data-account-action="switch"');
    expect(switchable).not.toContain("선택한 계정으로 전환");
    expect(switchable).not.toContain("선택 해제");
    expect(switchable).toContain('d="M2 3.5h10');

    const restorable = renderToStaticMarkup(
      <ProviderPage
        status={prov({ authenticated: false, authState: "missing", accounts: [acct("b")] })}
        now={NOW}
        saving
        actions={makeActions()}
      />,
    );
    expect(restorable).toContain('data-account-action="switch"');
    expect(restorable).not.toContain("저장된 계정으로 로그인 복원");

    expect(renderToStaticMarkup(<SwitchResult lookupFailed={false} />)).toContain('d="m2.25 7 3 3 6.5-6.5"');

    const singleHome = renderToStaticMarkup(
      <ProviderPage
        status={prov({
          home: "~\\.codex",
          homes: [
            { id: "h1", path: "C:\\Users\\Me\\.codex", masked: "~\\.codex", pinned: false, active: true },
          ],
        })}
        now={NOW}
        saving={false}
        actions={makeActions()}
      />,
    );
    expect(singleHome).toContain('<details class="card adv-details"><summary class="adv-summary">고급 설정');
    expect(singleHome).not.toContain("고급 · 데이터 폴더");
    expect(singleHome).toContain("자동 선택한 데이터 폴더");

    const multiHome = renderToStaticMarkup(
      <ProviderPage
        status={prov({
          home: "~\\.codex",
          homes: [
            { id: "h1", path: "C:\\Users\\Me\\.codex", masked: "~\\.codex", pinned: false, active: true },
            { id: "h2", path: "D:\\alt\\.codex", masked: "D:\\alt", pinned: false, active: false },
          ],
        })}
        now={NOW}
        saving={false}
        actions={makeActions()}
      />,
    );
    // A choice of folders alone is not a problem: the fold stays closed.
    expect(multiHome).toContain('<details class="card adv-details"><summary');

    const disconnectedPin = renderToStaticMarkup(
      <ProviderPage
        status={prov({
          pinnedHome: "Z:\\gone\\.codex",
          homes: [
            { id: "h1", path: "C:\\Users\\Me\\.codex", masked: "~\\.codex", pinned: false, active: true },
          ],
        })}
        now={NOW}
        saving={false}
        actions={makeActions()}
      />,
    );
    expect(disconnectedPin).toContain('<details class="card adv-details" open="">');
  });

  it("renders concise 1-line setting descriptions and collapsible storage details in SettingsPanel", () => {
    const offHtml = renderToStaticMarkup(
      <SettingsPanel data={statusData([])} actions={makeSettingsActions()} />,
    );
    for (const copy of [
      "짧을수록 자주 조회합니다.",
      "20%·5% 이하로 남거나 소진되면 알립니다.",
      "알림 모양을 미리 봅니다.",
      "서비스별 남은 한도를 작게 표시합니다.",
      "Windows 시작 후 트레이에서 실행합니다.",
      "켜면 저장한 계정으로 전환할 수 있습니다.",
      "이메일과 경로를 가리고 복사합니다.",
    ]) {
      expect(offHtml).toContain(copy);
    }
    expect(offHtml).toMatch(/<details[^>]*><summary[^>]*>저장 방식 자세히<\/summary>/);

    const onHtml = renderToStaticMarkup(
      <SettingsPanel
        data={statusData([], {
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
        })}
        actions={makeSettingsActions()}
      />,
    );
    expect(onHtml).toContain("이 PC에 암호화해 저장 중입니다. 끄면 삭제됩니다.");
  });

  it("aligns clear-all button in section header, marks non-dismissable recovery cards, and offers login guide actions in Notifications", () => {
    const mixedHtml = renderToStaticMarkup(
      <Notifications
        issues={[mkIssue("c1", "caution"), mkIssue("i1", "info")]}
        actions={makeActions()}
        onDismiss={() => {}}
        onClearAll={() => {}}
      />,
    );
    expect(mixedHtml).toMatch(/>모두 닫기<\/button>[\s\S]*?<h2[^>]*>주의 필요/);
    expect(mixedHtml.match(/>모두 닫기<\/button>/g)).toHaveLength(1);

    const infoOnlyHtml = renderToStaticMarkup(
      <Notifications
        issues={[mkIssue("i1", "info")]}
        actions={makeActions()}
        onDismiss={() => {}}
        onClearAll={() => {}}
      />,
    );
    expect(infoOnlyHtml).toMatch(/>모두 닫기<\/button>[\s\S]*?<h2[^>]*>정보/);

    const recoveryIssues = collectIssues({
      data: statusData([prov({ recoveryPending: true })]),
      failures: [],
      dismissedAlerts: {},
      hidden: {},
      now: NOW,
    });
    const recoveryOnlyHtml = renderToStaticMarkup(
      <Notifications
        issues={recoveryIssues}
        actions={makeActions()}
        onDismiss={() => {}}
        onClearAll={() => {}}
      />,
    );
    expect(recoveryOnlyHtml).toContain("해결하면 사라집니다");
    expect(recoveryOnlyHtml).toContain("전환 전 로그인으로 복구");
    expect(recoveryOnlyHtml).not.toContain("모두 닫기");

    const recoveryWithOther = renderToStaticMarkup(
      <Notifications
        issues={[...recoveryIssues, mkIssue("i1", "info")]}
        actions={makeActions()}
        onDismiss={() => {}}
        onClearAll={() => {}}
      />,
    );
    expect(recoveryWithOther).toContain("해결하면 사라집니다");
    expect(recoveryWithOther).toContain(">닫을 수 있는 알림 모두 닫기</button>");

    const loginIssues = collectIssues({
      data: statusData([
        prov({ provider: "codex", authenticated: false, authState: "missing", windows: [] }),
        prov({
          provider: "claude",
          label: "Claude Code",
          authenticated: false,
          authState: "unreadable",
          authError: "손상됨",
          windows: [],
        }),
      ]),
      failures: [],
      dismissedAlerts: {},
      hidden: {},
      now: NOW,
    });
    expect(loginIssues.find((i) => i.id === "state:codex:auth")?.action).toEqual({
      kind: "open",
      label: "로그인 방법 보기",
      route: { name: "provider", provider: "codex" },
    });
    expect(loginIssues.find((i) => i.id === "state:claude:auth")?.action).toEqual({
      kind: "open",
      label: "로그인 방법 보기",
      route: { name: "provider", provider: "claude" },
    });
    const loginHtml = renderToStaticMarkup(
      <Notifications issues={loginIssues} actions={makeActions()} onDismiss={() => {}} onClearAll={() => {}} />,
    );
    expect(loginHtml.match(/>로그인 방법 보기<\/button>/g)).toHaveLength(2);
  });
});

describe("first-run consent and the shared metric", () => {
  it("requires consent before showing service information on a new install", () => {
    const latest = statusData([prov()]);
    latest.settings.onboardingCompleted = false;
    const first = renderToStaticMarkup(<Dashboard initial={latest} />);
    expect(first).toMatch(/data-variant="accent"[^>]*>시작하기 \(1\)<\/button>/);
    expect(first).toContain('role="switch" aria-checked="true" data-service="codex"');
    expect(first).toContain("비공식 API");
    expect(first).not.toContain("data-tab=");
    delete latest.settings.onboardingCompleted;
    expect(renderToStaticMarkup(<Dashboard initial={latest} />)).toContain('data-tab="home"');
  });

  it("uses the configured metric for the home chip and bar", () => {
    const latest = statusData([prov({ windows: [win("5h", 23)] })]);
    for (const [mode, number, label] of [
      ["remaining", 77, "77% 남음"],
      ["used", 23, "사용 23%"],
    ] as const) {
      latest.settings.displayMetric = mode;
      const home = renderToStaticMarkup(<Home data={latest} now={NOW} actions={makeActions()} />);
      expect(home).toContain(label);
      expect(home).toContain(`width:${number}%`);
    }
  });

  it("opens a hidden service from an alert while keeping its home card and tab hidden", () => {
    const latest = statusData([prov(), prov({ provider: "claude", label: "Claude Code" })]);
    latest.settings.hiddenProviders = ["codex"];
    const detail = renderToStaticMarkup(
      <Dashboard
        initial={latest}
        requestedRoute={{ name: "provider", provider: "codex", section: "accounts" }}
      />,
    );
    expect(detail).toContain('role="region" aria-label="Codex"');
    expect(detail).not.toContain('data-tab="provider:codex"');
    const home = renderToStaticMarkup(<Home data={latest} now={NOW} actions={makeActions()} />);
    expect(home).not.toContain('data-nav="provider:codex"');
  });

  it("explains a skipped lookup and displays the manual cadence", () => {
    const latest = statusData([]);
    latest.lastRefreshResult = { attempted: 0, skippedReason: "no_login" };
    expect(refreshResult(latest, null)).toEqual({ ok: false, text: "조회할 로그인 계정이 없습니다." });
    latest.lastRefreshResult.skippedReason = "read_error";
    expect(refreshResult(latest, null)).toEqual({
      ok: false,
      text: "로그인 정보를 읽지 못해 조회할 수 없습니다.",
    });
    expect(footerText("12:34", "수동", false, false, null, true)).toBe("수동 조회 · 마지막 상태 12:34");
  });
});

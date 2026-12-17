// Command Rail redesign: removed readout clutter, pace forecasts and large refresh buttons stay
// gone; the rail, onboarding service picker and advanced fold behave as specified.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Dashboard } from "@/components/dashboard";
import { Home } from "@/components/home";
import { hiddenFor, initialSelection, Onboarding, startOptions } from "@/components/onboarding";
import { ProviderPage } from "@/components/provider-page";
import { nextTabIndex, TabBar } from "@/components/tab-bar";
import { UsageRow } from "@/components/usage-row";
import { applyLocale, messages } from "./i18n";
import type { AppActions } from "./actions";
import type { AppSettings, Provider, ProviderStatus, StatusData, UsageWindow } from "./types";
import { primaryWindow, serviceStatus } from "./view";

beforeEach(() => applyLocale("ko"));
afterEach(() => {
  vi.unstubAllGlobals();
  vi.doUnmock("@tauri-apps/api/core");
  vi.resetModules();
});

const NOW = Date.UTC(2026, 11, 9, 3, 0);
const iso = (minutes: number) => new Date(NOW + minutes * 60_000).toISOString();
const win = (id: string, utilization: number, over: Partial<UsageWindow> = {}): UsageWindow => ({
  id,
  label: id,
  utilization,
  resetsAt: iso(150),
  windowMinutes: 300,
  source: "live",
  freshness: "fresh",
  observedAt: iso(0),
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
  account: { email: "me@example.com", plan: "max" },
  windows: [win("5시간", 71), win("주간", 18), win("Sonnet 주간", 9)],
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
  ...over,
});
const settings = {
  intervalSecs: 300,
  resetAlerts: false,
  overlayOpacity: 100,
  notifications: true,
  readoutMode: "taskbar",
  language: "system",
  autostart: false,
  accountSaving: true,
  displayMetric: "remaining",
} as AppSettings;
const data = (providers: ProviderStatus[], extra: Partial<AppSettings> = {}): StatusData => ({
  locale: "ko",
  revision: 1,
  generatedAt: iso(0),
  settings: { ...settings, ...extra },
  widget: { code: "shown", message: "" },
  notificationError: null,
  notices: [],
  providers,
});
const actions: AppActions = {
  pending: () => false,
  error: () => null,
  dismiss: vi.fn(),
  refresh: vi.fn(),
  switchTo: vi.fn(),
  checkSavedAccounts: vi.fn(),
  discardRecovery: vi.fn(),
  setAccountAlias: vi.fn(),
  setProviderOptions: vi.fn(),
  addCustomHome: vi.fn(),
  removeCustomHome: vi.fn(),
  openLoginTerminal: vi.fn(),
  remove: vi.fn(),
  recover: vi.fn(),
  setTaskbar: vi.fn(),
  setTaskbarWindow: vi.fn(),
  setHomePin: vi.fn(),
  setSaving: vi.fn(),
  navigate: vi.fn(),
};
const detail = (over: Partial<ProviderStatus> = {}, extra: Partial<AppSettings> = {}) =>
  renderToStaticMarkup(
    <ProviderPage
      status={prov(over)}
      settings={{ ...settings, ...extra }}
      saving
      now={NOW}
      actions={actions}
    />,
  );

const CLUTTER = [
  "표시 기준",
  "readout-chip",
  "readout-marker",
  "◆",
  "pace-mark",
  "이 속도면",
  "기간 경과",
  "경 소진",
];

describe("removed readout clutter and pace forecasts", () => {
  it("renders zero readout chips, markers, legends, ticks or depletion forecasts on any screen", () => {
    const providers = [
      prov(),
      prov({ provider: "codex", label: "Codex", windows: [win("5시간", 26), win("주간", 32)] }),
    ];
    const screens = [
      renderToStaticMarkup(<Home data={data(providers)} now={NOW} actions={actions} />),
      detail(),
      detail({ taskbarWindow: "주간" }),
      renderToStaticMarkup(<UsageRow w={win("5시간", 71)} provider="claude" now={NOW} meter />),
      renderToStaticMarkup(<Dashboard initial={data(providers)} />),
    ];
    for (const html of screens) for (const text of CLUTTER) expect(html).not.toContain(text);
  });

  it("drops the readout and pace messages from every dictionary and keeps the ko copy free of 표시 기준", () => {
    for (const dict of Object.values(messages)) {
      for (const key of ["readoutLegend", "readoutBasis", "readoutDetail", "paceMark", "paceForecast"])
        expect(dict).not.toHaveProperty(key);
    }
    for (const value of Object.values(messages.ko)) {
      expect(value).not.toContain("표시 기준");
      expect(value).not.toContain("이 속도면");
    }
    const css = readFileSync(resolve("src/styles/provider.css"), "utf8");
    for (const selector of [".readout-chip", ".readout-marker", ".pace-mark"])
      expect(css).not.toContain(selector);
  });
});

describe("compact refresh buttons", () => {
  it("puts a 28px icon refresh in the provider hero instead of a large text button", () => {
    const html = detail({
      error: { code: "network", message: "연결 실패", retryable: true, retryAfter: null },
    });
    expect(html).toMatch(
      /<section class="hero-card"[\s\S]*?<button type="button" class="icon-btn" aria-label="이 서비스만 새로고침" title="이 서비스만 새로고침"/,
    );
    expect(html).not.toContain(">이 서비스만 새로고침</button>");
    expect(html.match(/aria-label="이 서비스만 새로고침"/g)).toHaveLength(1);
    const busy = renderToStaticMarkup(
      <ProviderPage status={prov()} settings={settings} saving now={NOW} actions={actions} refreshing />,
    );
    expect(busy).toMatch(
      /class="icon-btn busy" aria-label="이 서비스만 새로고침"[^>]*aria-busy="true" disabled=""/,
    );
    expect(busy).toContain('class="spin inline-flex"');
  });

  it("moves refresh-all into a rail icon button and removes the bottom footer", () => {
    const html = renderToStaticMarkup(<Dashboard initial={data([prov()])} />);
    expect(html).not.toContain("<footer");
    expect(html).toMatch(
      /<nav class="rail">[\s\S]*<button type="button" class="rail-btn util rail-refresh" aria-label="전체 새로고침" title="전체 새로고침 \(F5\)"/,
    );
    expect(html).toMatch(/<header class="topbar">[\s\S]*class="topbar-title"[^>]*>전체<\/h1>/);
    expect(html).toContain('class="mode-chip num" data-metric="remaining"');
    expect(html).toContain('aria-label="창 고정"');
    expect(html).toContain('aria-label="닫기"');
  });
});

describe("command rail", () => {
  it("orders tabs home, services, alerts, settings and moves with vertical and horizontal arrows", () => {
    const html = renderToStaticMarkup(
      <TabBar
        providers={[prov(), prov({ provider: "codex", label: "Codex" })]}
        issues={[]}
        active={{ name: "home" }}
        onSelect={() => {}}
        now={NOW}
      />,
    );
    expect(html.match(/data-tab="([^"]+)"/g)).toEqual([
      'data-tab="home"',
      'data-tab="provider:claude"',
      'data-tab="provider:codex"',
      'data-tab="alerts"',
      'data-tab="settings"',
    ]);
    expect(html).toContain('role="tablist" aria-label="화면" aria-orientation="vertical"');
    expect(nextTabIndex(5, 1, "ArrowDown")).toBe(2);
    expect(nextTabIndex(5, 1, "ArrowUp")).toBe(0);
    expect(nextTabIndex(5, 0, "ArrowUp")).toBe(4);
    expect(nextTabIndex(5, 4, "ArrowRight")).toBe(0);
    expect(nextTabIndex(5, 2, "Tab")).toBe(2);
  });

  it("keeps refresh-all in the rail's normal flow, scrolls a short rail and never truncates the topbar title first", () => {
    const css = readFileSync(resolve("src/styles/shell.css"), "utf8").replace(/\s+/g, " ");
    expect(css).not.toMatch(/\.rail-refresh \{[^}]*position: absolute/);
    expect(css).not.toContain("bottom: 88px");
    expect(css).toContain(".rail-tabs, .rail-group.rail-bottom { display: contents; }");
    expect(css).toMatch(/\.rail \{[^}]*overflow-y: auto;[^}]*scrollbar-width: none;/);
    expect(css).toMatch(/\.rail-btn\.util \{ width: 34px; height: 34px;/);
    expect(css).toMatch(/\.topbar-title \{\s*flex: 0 0 auto;/);
    expect(css).toMatch(/\.topbar-sync \{\s*flex: 1 1 auto;\s*min-width: 0;/);
    const html = renderToStaticMarkup(
      <TabBar
        providers={[prov()]}
        issues={[]}
        active={{ name: "home" }}
        onSelect={() => {}}
        onRefresh={() => {}}
      />,
    );
    expect(html).not.toContain("rail-slot");
    expect(html).toMatch(/<\/div><\/div><button type="button" class="rail-btn util rail-refresh"/);
  });

  it("marks each service with a status dot from its lowest live window or its failure", () => {
    expect(serviceStatus(prov(), NOW, settings)).toBe("good");
    expect(serviceStatus(prov({ windows: [win("5시간", 96)] }), NOW, settings)).toBe("crit");
    expect(serviceStatus(prov({ windows: [win("5시간", 85)] }), NOW, settings)).toBe("warn");
    expect(serviceStatus(prov({ windows: [win("5시간", 20)] }), NOW, settings)).toBe("good");
    expect(
      serviceStatus(
        prov({
          windows: [win("5시간", 20)],
          error: { code: "network", message: "x", retryable: true, retryAfter: null },
        }),
        NOW,
      ),
    ).toBe("crit");
    expect(serviceStatus(prov({ windows: [win("5시간", 20, { resetsAt: iso(-1) })] }), NOW)).toBe("crit");
    expect(
      serviceStatus(prov({ windows: [], installed: false, authenticated: false, authState: "missing" }), NOW),
    ).toBeNull();
    const html = renderToStaticMarkup(
      <TabBar
        providers={[prov({ windows: [win("5시간", 85)] })]}
        issues={[]}
        active={{ name: "provider", provider: "claude" }}
        onSelect={() => {}}
        now={NOW}
        thresholds={settings}
      />,
    );
    expect(html).toMatch(
      /data-tab="provider:claude" aria-selected="true"[^>]*class="rail-btn brand-claude">[\s\S]*?<span aria-hidden="true" class="rail-dot warn">/,
    );
  });
});

describe("home service strips", () => {
  it("shows the most used live window big, a clean bar, and a summary of the rest", () => {
    const html = renderToStaticMarkup(<Home data={data([prov()])} now={NOW} actions={actions} />);
    expect(html).toContain('class="service-strip"');
    expect(html).toContain('data-nav="provider:claude"');
    expect(primaryWindow(prov(), NOW)?.id).toBe("5시간");
    expect(html).toMatch(/class="strip-pct pct-good">29%<\/span><span class="strip-unit">남음<\/span>/);
    expect(html).toContain('class="bar-fill good" style="width:29%"');
    expect(html).toContain('<span class="badge" title="Max">Max</span>');
    expect(html).toMatch(
      /class="strip-sec-label" title="주간">주간<\/span><span class="strip-sec-val">82% · \+1<\/span>/,
    );
    const low = renderToStaticMarkup(
      <Home data={data([prov({ windows: [win("5시간", 96)] })])} now={NOW} actions={actions} />,
    );
    expect(low).toContain('<span class="badge crit">임박</span>');
    expect(low).toContain('class="bar-fill crit"');
    const used = renderToStaticMarkup(
      <Home
        data={data([prov({ windows: [win("5시간", 81)] })], { displayMetric: "used" })}
        now={NOW}
        actions={actions}
      />,
    );
    expect(used).toContain('<span class="badge warn">주의</span>');
    expect(used).toMatch(/class="strip-pct pct-warn">81%<\/span><span class="strip-unit">사용<\/span>/);
  });

  it("explains a blocked service inline with a compact action outside the open button", () => {
    const html = renderToStaticMarkup(
      <Home
        data={data([
          prov({
            windows: [],
            error: { code: "network", message: "연결 실패", retryable: true, retryAfter: null },
          }),
        ])}
        now={NOW}
        actions={actions}
      />,
    );
    expect(html).toContain('class="service-strip is-error"');
    expect(html).toMatch(
      /<\/button><div class="error-inline"><span aria-hidden="true" class="error-inline-text" title="연결 실패[^"]*">/,
    );
    expect(html).toContain('class="error-action" aria-label="Claude Code: 이 서비스만 새로고침"');
  });
});

describe("cross-review regressions", () => {
  it("shows a sliver of remaining quota as 1% 미만, never 0%, on Home and Detail", () => {
    const sliver = prov({ windows: [win("5시간", 99.6)] });
    const home = renderToStaticMarkup(<Home data={data([sliver])} now={NOW} actions={actions} />);
    expect(home).toMatch(/class="strip-pct pct-crit">1% 미만<\/span>/);
    expect(home).not.toMatch(/strip-pct[^"]*">0%</);
    const page = renderToStaticMarkup(
      <ProviderPage status={sliver} settings={settings} saving now={NOW} actions={actions} />,
    );
    expect(page).toMatch(/class="quota-pct [^"]*"><span aria-hidden="true">■ <\/span>1% 미만<\/span>/);
    expect(page).not.toMatch(/quota-pct[^>]*>(<span[^>]*>[^<]*<\/span>)?0%</);
    expect(page).toContain('aria-valuetext="1% 미만 남음');
    // Used mode stays an exact complement.
    const used = renderToStaticMarkup(
      <Home data={data([sliver], { displayMetric: "used" })} now={NOW} actions={actions} />,
    );
    expect(used).toMatch(/class="strip-pct pct-crit">100%<\/span>/);
  });

  it("never offers an expired secondary window as a current Home reading", () => {
    const html = renderToStaticMarkup(
      <Home
        data={data([
          prov({ windows: [win("5시간", 40), win("주간", 1, { resetsAt: iso(-5), freshness: "fresh" })] }),
        ])}
        now={NOW}
        actions={actions}
      />,
    );
    expect(html).toContain('class="strip-pct pct-good">60%');
    expect(html).not.toContain("strip-secondary-meta");
    expect(html).not.toContain("99%");
    const withLive = renderToStaticMarkup(
      <Home
        data={data([
          prov({ windows: [win("5시간", 40), win("주간", 1, { resetsAt: iso(-5) }), win("월간", 20)] }),
        ])}
        now={NOW}
        actions={actions}
      />,
    );
    expect(withLive).toMatch(/title="월간">월간<\/span><span class="strip-sec-val">80%<\/span>/);
  });

  it("reads a failed lookup's reason out with the previous readings it keeps on screen", () => {
    const failed = prov({
      windows: [win("5시간", 30, { freshness: "stale" })],
      error: { code: "network", message: "네트워크 연결 실패", retryable: true, retryAfter: null },
    });
    const html = renderToStaticMarkup(<Home data={data([failed])} now={NOW} actions={actions} />);
    const label = html.match(/class="strip-main" data-nav="provider:claude" aria-label="([^"]*)"/)?.[1] ?? "";
    expect(label).toContain("70% 남음");
    expect(label).toContain("네트워크 연결 실패");
    expect(html).toMatch(
      /class="error-inline"><span aria-hidden="true" class="error-inline-text" title="네트워크 연결 실패/,
    );
  });
});

describe("provider detail", () => {
  it("renders equally sized quota cards with notes only for stale or expired values", () => {
    const html = detail({ windows: [win("5시간", 71), win("주간", 18, { freshness: "stale" })] });
    expect(html).toMatch(
      /<section class="quota-grid"[^>]*><div role="meter"[^>]*class="quota-card num usage-detail">/,
    );
    expect(html.match(/class="bar-track"/g)).toHaveLength(2);
    expect(html.match(/class="quota-note"/g)).toHaveLength(1);
    expect(html).toContain('class="fill bar-fill stale"');
  });

  it("keeps the widget limit selector in a collapsed advanced fold that opens only when needed", () => {
    const closed = detail();
    expect(closed).toMatch(/<details class="card adv-details"><summary class="adv-summary">고급 설정/);
    expect(closed).toMatch(
      /<details[\s\S]*id="taskbar-window-claude"[\s\S]*id="cli-home-claude"[\s\S]*이 서비스 자동 조회[\s\S]*이 서비스 알림 끄기[\s\S]*<\/details>/,
    );
    expect(closed).toContain("위젯에 표시할 한도");
    for (const over of [
      { taskbarWindowMissing: true },
      { pinnedHome: "Z:\\gone", homes: [] },
    ] as Partial<ProviderStatus>[]) {
      expect(detail(over)).toContain('<details class="card adv-details" open="">');
    }
    const failing = renderToStaticMarkup(
      <ProviderPage
        status={prov()}
        settings={settings}
        saving
        now={NOW}
        actions={{ ...actions, error: (key) => (key === "window:claude" ? "저장 실패" : null) }}
      />,
    );
    expect(failing).toContain('<details class="card adv-details" open="">');
  });
});

describe("onboarding service picker", () => {
  const providers = [
    prov(),
    prov({ provider: "codex", label: "Codex", installed: false, account: null }),
    prov({ provider: "agy", label: "Antigravity", account: null }),
  ];
  const choices = {
    notifications: false,
    resetAlerts: false,
    accountSaving: true,
    allowAgyCli: true,
    intervalSecs: 1800,
  };

  it("starts with installed services and submits the unselected ones as hiddenProviders", () => {
    const selected = initialSelection(providers, settings);
    expect(selected).toEqual(["claude", "agy"]);
    expect(startOptions(choices, ["claude", "codex", "agy"], selected)).toEqual({
      ...choices,
      hiddenProviders: ["codex"],
    });
    expect(hiddenFor(["claude", "codex", "agy"], ["claude", "codex", "agy"])).toEqual([]);
    expect(
      initialSelection(
        providers.map((p) => ({ ...p, installed: false })),
        { ...settings, hiddenProviders: ["claude", "codex", "agy"] },
      ),
    ).toEqual(["claude", "codex", "agy"]);
  });

  it("renders a toggle row per service, the count on the CTA and the consent note", () => {
    const html = renderToStaticMarkup(
      <Onboarding
        settings={settings}
        providers={providers}
        busy={false}
        error={null}
        onStart={() => {}}
        onClose={() => {}}
      />,
    );
    expect(html.match(/role="switch" aria-checked="(true|false)" data-service="(claude|codex|agy)"/g)).toEqual([
      'role="switch" aria-checked="true" data-service="claude"',
      'role="switch" aria-checked="false" data-service="codex"',
      'role="switch" aria-checked="true" data-service="agy"',
    ]);
    expect(html).toContain("표시할 AI 선택");
    expect(html).toContain("me@example.com");
    expect(html).toContain("이 PC에서 찾지 못함");
    expect(html).toMatch(/data-variant="accent"[^>]*>시작하기 \(2\)<\/button>/);
    expect(html).toContain("비공식 API");
    expect(html).toMatch(/<details class="card[^"]*"><summary class="adv-summary">시작 옵션 및 자세히/);
    expect(html).toContain('id="onboard-interval"');
  });

  it("passes hiddenProviders through the complete_onboarding IPC payload", async () => {
    const invoke = vi.fn().mockResolvedValue(null);
    vi.doMock("@tauri-apps/api/core", () => ({ invoke, isTauri: () => true }));
    const api = await import("./desktop");
    const options = startOptions(choices, ["claude", "codex", "agy"], ["agy"]);
    await expect(api.completeOnboarding(options)).rejects.toThrow();
    expect(invoke).toHaveBeenCalledWith("complete_onboarding", {
      ...choices,
      hiddenProviders: ["claude", "codex"],
    });
  });
});

it("never leaves the topbar title or metric chip on screens that do not use them", () => {
  const latest = data([prov()]);
  const alerts = renderToStaticMarkup(<Dashboard initial={latest} requestedRoute={{ name: "alerts" }} />);
  expect(alerts).toMatch(/class="topbar-title"[^>]*>알림<\/h1>/);
  expect(alerts).not.toContain("mode-chip");
  const service = renderToStaticMarkup(
    <Dashboard initial={latest} requestedRoute={{ name: "provider", provider: "claude" as Provider }} />,
  );
  expect(service).toMatch(/class="topbar-title"[^>]*>Claude Code<\/h1>/);
  expect(service).toContain("mode-chip");
});

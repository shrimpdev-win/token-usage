import { renderToStaticMarkup } from "react-dom/server";
import { beforeEach, expect, it, vi } from "vitest";
import { applyLocale, tr } from "./i18n";
import { collectAlerts } from "./alerts";
import { ContentDialog } from "@/components/controls";
import { Home } from "@/components/home";
import { ProviderPage, SwitchResult } from "@/components/provider-page";
import { accountIdentity } from "./account-display";
import { ComparisonValue } from "@/components/account-comparison";
import type { AppActions } from "./actions";
import type {
  AppSettings,
  DisplayMetric,
  ProviderStatus,
  SavedAccount,
  StatusData,
  UsageWindow,
} from "./types";
import { groupPreviousLogins, savedTimeLabel } from "./saved-logins";

beforeEach(() => applyLocale("ko"));

const base: ProviderStatus = {
  provider: "codex",
  label: "Codex",
  installed: true,
  authenticated: true,
  authState: "ok",
  authError: null,
  activeAccountId: "a",
  account: null,
  windows: [],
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
const render = (over: Partial<ProviderStatus>, saving = false, settings?: Partial<AppSettings>) =>
  renderToStaticMarkup(
    <ProviderPage
      status={{ ...base, ...over }}
      saving={saving}
      settings={settings as AppSettings}
      actions={actions}
      now={Date.UTC(2026, 0, 1)}
    />,
  );

it("folds only matching legacy Antigravity logins and keeps each original row available when opened", () => {
  const saved = (id: string, maskedId: string, current = false): SavedAccount => ({
    id,
    maskedId,
    email: "user@example.com",
    current,
    plan: null,
    organization: null,
    savedAt: "2025-10-01T04:06:07Z",
    windows: [],
    checkedAt: null,
    storageState: "ok",
  });
  const a = saved("refresh:0123456789abcdef", "tag001");
  const b = { ...saved("refresh:fedcba9876543210", "tag002"), savedAt: "2025-10-02T05:08:09Z" };
  const current = saved("refresh:aaaaaaaaaaaaaaaa", "active", true);
  const subjectA = saved("google:one", "one");
  const subjectB = saved("google:two", "two");
  const emailKey = saved("email:user@example.com", "email");
  const unnamed = { ...saved("refresh:bbbbbbbbbbbbbbbb", "noemail"), email: null };
  const unreadable = { ...saved("file:damaged", "bad"), storageState: "unreadable" as const };
  const accounts = [a, current, subjectA, b, emailKey, subjectB, unnamed, unreadable];
  const closed = groupPreviousLogins("agy", accounts, new Set());
  expect(closed.groups).toEqual([{ email: "user@example.com", accounts: [a, b] }]);
  expect(closed.visibleAccounts).toEqual([current, subjectA, emailKey, subjectB, unnamed, unreadable]);
  const open = groupPreviousLogins("agy", accounts, new Set(["user@example.com"]));
  expect(open.visibleAccounts).toEqual([...closed.visibleAccounts, a, b]);
  expect(groupPreviousLogins("codex", accounts, new Set()).visibleAccounts).toEqual(accounts);
  expect(groupPreviousLogins("agy", [a], new Set()).groups).toEqual([]);
  const provider = { provider: "agy" as const, label: "Antigravity", accounts };
  const html = render(provider, true);
  expect(html).toContain('aria-expanded="false"');
  expect(html).toContain("이전 저장본 2개");
  expect(html).not.toContain("tag001");
  expect(html).not.toContain("tag002");
  expect(html.match(/role="listitem"/g)).toHaveLength(closed.visibleAccounts.length + 1);
  for (const a of [open.visibleAccounts.at(-2)!, open.visibleAccounts.at(-1)!]) {
    const row = render({ ...provider, accounts: [a] }, true);
    expect(row).toContain(`${savedTimeLabel(a.savedAt)} 저장된 로그인 삭제`);
    expect(row).not.toContain(`#${a.maskedId}`);
    expect(row).not.toContain(a.id);
  }
});

it("shows the backend explanation and refresh action while an opaque login is pending verification", () => {
  const reason = "현재 Google 계정을 확인한 뒤 로그인 정보를 저장합니다.";
  const source = { home: null, activeAccountId: "refresh:0123456789abcdef" };
  const html = render(
    {
      provider: "agy",
      activeAccountId: null,
      commandSource: source,
      accountActions: { save: false, switch: false, remove: true, reason: null },
      storageError: reason,
    },
    true,
  );
  expect(html).toContain(reason);
  expect(html).toContain("이 서비스만 새로고침");
  expect(html).not.toContain("로그인하면 자동으로 저장됩니다.");
  const error = "로그인 이력을 저장하지 못했습니다.";
  const writable = render(
    {
      provider: "agy",
      commandSource: source,
      accountActions: { save: true, switch: true, remove: true, reason: null },
      storageError: error,
    },
    true,
  );
  expect(writable).toContain(error);
  expect(writable).toContain("이 서비스만 새로고침");
});

it("offers a direct automatic fallback even when taskbar display is off", () => {
  expect(render({ taskbar: false, taskbarWindow: "gone", taskbarWindowMissing: true })).toContain(
    "자동 기준으로 복원",
  );
  expect(render({})).not.toContain("자동 기준으로 복원");
});

it("shows storage restrictions without offering forbidden account actions or prompting an ephemeral login", () => {
  const accountActions = {
    save: false,
    switch: false,
    remove: false,
    reason: "현재 로그인 저장소는 읽기 전용입니다.",
  };
  const account: SavedAccount = {
    id: "saved",
    email: null,
    plan: null,
    organization: null,
    maskedId: null,
    current: false,
    savedAt: null,
    windows: [],
    checkedAt: null,
    storageState: "ok",
  };
  for (const saving of [true, false]) {
    for (const authState of ["ok", "missing", "ephemeral"] as const) {
      const html = render(
        { accountActions, accounts: [account], authState, authenticated: authState === "ok" },
        saving,
      );
      expect(html).toContain(accountActions.reason);
      for (const text of [
        "로그인 저장 켜기",
        "전환할 계정을 선택하세요",
        "선택한 계정으로 전환",
        "저장된 로그인 삭제",
        "로그인 후 전체 새로고침",
        'role="radio"',
      ])
        expect(html).not.toContain(text);
    }
  }
  const switchable = render({ accounts: [account] }, true);
  expect(switchable).toContain('role="list"');
  expect(switchable).toContain(">전환</button>");
  expect(switchable).not.toContain("선택한 계정으로 전환");
  for (const authState of ["unreadable", "ephemeral"] as const) {
    const removable = render(
      {
        accountActions: { ...accountActions, remove: true },
        authenticated: false,
        authState,
        accounts: [account],
      },
      true,
    );
    expect(removable).toContain('data-account-action="remove"');
    expect(removable).not.toContain('data-account-action="switch"');
  }
});

it("guides first-time users and identifies a disconnected pinned folder on home and details", () => {
  const providers = (["claude", "codex", "agy"] as const).map((provider) => ({
    ...base,
    provider,
    installed: false,
    authenticated: false,
  }));
  const home = renderToStaticMarkup(<Home data={{ providers } as StatusData} now={0} actions={actions} />);
  expect(home).toContain("사용할 서비스를 선택하면 로그인 방법을 볼 수 있습니다.");
  expect(home.match(/data-nav="provider:/g)).toHaveLength(3);
  const disconnected = { installed: false, pinnedHome: "fixture", authState: "unreadable" as const };
  expect(render(disconnected)).toContain("고정한 CLI 폴더를 찾지 못했습니다");
  expect(render(disconnected)).not.toContain("codex login");
});

it("distinguishes used percentage from remaining at the rounding boundary and after reset", () => {
  const w: UsageWindow = {
    id: "w",
    label: "5시간",
    utilization: 80,
    resetsAt: null,
    source: "live",
    freshness: "fresh",
    windowMinutes: 300,
  };
  expect(render({ windows: [w] })).toContain("20% 남음");
  expect(render({ windows: [{ ...w, utilization: 99.5 }] })).toContain("1% 미만 남음");
  const exhausted = render({ windows: [{ ...w, utilization: 100 }] });
  expect(exhausted).toContain("0% 남음");
  expect(exhausted).not.toContain("올림 표시");
  const expired = { ...w, freshness: "expired" as const, observedAt: "2025-12-01T12:00:00Z" };
  const html = render({
    windows: [expired],
    lastSuccessAt: expired.observedAt,
    error: { code: "network", message: "조회 실패", retryable: true, retryAfter: null },
  });
  expect(html).toContain("리셋 시각이 지나 사용률을 다시 확인해야 합니다");
  expect(html).toContain("마지막 확인 · ");
  expect(html).not.toContain("값 표시 중");
  expect(html).not.toContain('role="meter"');
});

it("distinguishes organizations and unreadable backups in confirmations", () => {
  const a: SavedAccount = {
    id: "a",
    email: "same@example.com",
    plan: null,
    organization: "조직 A",
    maskedId: "a12345",
    current: false,
    savedAt: null,
    windows: [],
    checkedAt: null,
    storageState: "ok",
  };
  expect(accountIdentity(a)).toBe("same@example.com · 조직 A");
  const b = { ...a, id: "b", organization: "조직 B", maskedId: "b12345" };
  expect(accountIdentity(b, [a, b])).toContain("#b12345");
  expect(accountIdentity(a, [a, b])).toContain("#a12345");
  expect(
    render({ accounts: [{ ...b, email: null, organization: null, storageState: "unreadable" }] }, true),
  ).toContain("열 수 없는 저장 계정 · #b12345 저장된 로그인 삭제");
});

it("explains missing logins and damaged files on the provider page even with saving off", () => {
  expect(render({ authenticated: false, authState: "missing" })).toContain("codex login");
  expect(render({ authenticated: false, authState: "unreadable", authError: "파일 손상" })).toContain(
    "파일 손상",
  );
  const missingDir = render({ installed: false });
  expect(missingDir).toContain("데이터 폴더를 찾지 못했습니다");
  expect(missingDir).toContain("Codex 앱");
});

it("keeps manual refresh available for expired and auth errors with desktop-aware hints", () => {
  for (const code of ["expired", "auth"]) {
    const html = render({
      provider: "claude",
      label: "Claude Code",
      error: { code, message: "로그인 토큰이 만료되었습니다.", retryable: false, retryAfter: null },
    });
    expect(html).toContain("한도 조회에는 Claude Code 로그인이 필요합니다.");
    expect(html).toContain("이 서비스만 새로고침");
  }
});

it("offers error-specific next actions for subscription and permission errors", () => {
  const html = (code: string, message: string) =>
    render({ error: { code, message, retryable: false, retryAfter: null } });
  expect(html("unsupported", "API 키 로그인은 구독 한도 조회를 지원하지 않습니다.")).toContain(
    "구독 계정으로 로그인하세요.",
  );
  expect(html("forbidden", "한도 권한 없음")).toContain("이 계정의 조회 권한을 확인하세요.");
  expect(html("forbidden", "한도 권한 없음")).not.toContain("codex login");
});

it("shows a network failure and identifies the scope of its retry", () => {
  const html = render({ error: { code: "network", message: "연결 실패", retryable: true, retryAfter: null } });
  expect(html).toContain("연결 실패");
  expect(html).toContain("이 서비스만 새로고침");
});

it("keeps long comparison content in its scroll area and actions in the dialog footer", () => {
  const html = renderToStaticMarkup(
    <ContentDialog title="계정 비교" primary="전환" onPrimary={vi.fn()} onClose={vi.fn()}>
      {Array.from({ length: 20 }, (_, i) => (
        <p key={i}>한도 {i + 1}</p>
      ))}
    </ContentDialog>,
  );
  expect(html).toMatch(
    /overflow-y-auto[^]*한도 20<\/p><\/div><\/div><div class="[^"]*shrink-0[^"]*"[^]*전환<\/button>[^]*취소<\/button>/,
  );
});

it("announces local switch success independently of the following quota lookup", () => {
  const complete = renderToStaticMarkup(<SwitchResult lookupFailed={false} />);
  expect(complete).toContain("계정 전환 완료");
  expect(complete).not.toContain("실패");
  expect(renderToStaticMarkup(<SwitchResult lookupFailed />)).toContain("계정 전환 완료 · 한도 확인 실패");
});

it("uses the same agy rounding on home, detail and saved comparison values", () => {
  for (const [fraction, used] of [
    [0.41, 59],
    [0.42, 58],
    [0.58, 42],
    [0.4099, 60],
  ] as const) {
    const w: UsageWindow = {
      id: "weekly",
      label: "주간",
      source: "live",
      freshness: "fresh",
      windowMinutes: null,
      resetsAt: null,
      utilization: (1 - fraction) * 100,
    };
    const provider = { ...base, windows: [w] };
    const data = { providers: [provider] } as StatusData;
    for (const metric of ["remaining", "used"] as DisplayMetric[]) {
      const settings = { displayMetric: metric } as AppSettings;
      for (const html of [
        renderToStaticMarkup(<Home data={{ ...data, settings }} now={0} actions={actions} />),
        render(provider, false, settings),
        renderToStaticMarkup(<ComparisonValue w={{ ...w, source: "local" }} now={0} metric={metric} />),
      ])
        expect(html).toContain(metric === "remaining" ? `${100 - used}% 남음` : `사용 ${used}%`);
    }
  }
});

it("disables per-service readout controls when the global readout is off", () => {
  const html = render({ taskbarWindowMissing: true }, false, { readoutMode: "off" });
  expect(html).toContain("설정에서 잔량 표시가 꺼져 있습니다.");
  expect(html).toContain("설정 열기");
  expect(html).toMatch(/role="switch"[^>]*잔량 표시에 포함[^>]*disabled=""/);
  expect(html).toMatch(/<select[^>]*id="taskbar-window-codex"[^>]*disabled=""/);
  expect(html).toMatch(/<button[^>]*disabled=""[^>]*>자동 기준으로 복원/);
});

it.each(["remaining", "used"] as const)(
  "uses the selected thresholds for chips, meters and alerts in %s mode",
  (displayMetric) => {
    const settings = { warnPercent: 40, criticalPercent: 12, displayMetric } as AppSettings;
    for (const [remaining, severity, symbol, color] of [
      [40.1, undefined, "", "good"],
      [40, "warn", "▲", "warn"],
      [12, "critical", "■", "crit"],
    ] as const) {
      const w: UsageWindow = {
        id: "week",
        label: "7일",
        utilization: 100 - remaining,
        resetsAt: null,
        source: "live",
        freshness: "fresh",
        windowMinutes: null,
      };
      const provider = { ...base, windows: [w] };
      const home = renderToStaticMarkup(
        <Home data={{ providers: [provider], settings } as StatusData} now={0} actions={actions} />,
      );
      const detail = render(provider, false, settings);
      expect(collectAlerts([provider], settings)[0]?.severity).toBe(severity);
      expect(home).toContain(`strip-pct pct-${color}`);
      expect(home).toContain(`bar-fill ${color}`);
      if (symbol) expect(detail).toContain(`<span aria-hidden="true">${symbol} </span>`);
      else expect(detail).not.toMatch(/[▲■]/);
    }
  },
);

it.each([
  ["ko", /잔량|남음/],
  ["en", /remaining|left/i],
  ["ja", /残量|残り/],
  ["zh", /剩余/],
] as const)(
  "describes the selected window without implying remaining quota in %s used mode",
  (locale, remainingWords) => {
    applyLocale(locale);
    const settings = { displayMetric: "used" } as AppSettings;
    const w: UsageWindow = {
      id: "weekly",
      label: "7d",
      utilization: 72,
      resetsAt: null,
      source: "live",
      freshness: "fresh",
      windowMinutes: null,
    };
    const provider = { ...base, windows: [w] };
    const home = renderToStaticMarkup(
      <Home data={{ providers: [provider], settings } as StatusData} now={0} actions={actions} />,
    );
    const label = home.match(/class="strip-main" data-nav="[^"]*" aria-label="([^"]*)"/)?.[1];
    expect(label).toContain(tr("usedMetricLabel", "72%"));
    expect(label?.replace(provider.label, "")).not.toMatch(remainingWords);
    expect(home).toContain(`<span class="strip-unit">${tr("unitUsed")}</span>`);
    const detail = render(provider, false, settings);
    expect(detail).toContain(`<span class="quota-unit">${tr("unitUsed")}</span>`);
    expect(tr("metricChipUsed")).not.toMatch(remainingWords);
  },
);

it("shows installation actions with no account or folder management for an uninstalled CLI", () => {
  const html = render({ installed: false, authenticated: false, authState: "missing" });
  expect(html).toContain("명령어 복사");
  expect(html).toContain("터미널에서 로그인");
  expect(html).toContain('href="https://developers.openai.com/codex/cli/"');
  expect(html).not.toContain("로그인 저장 켜기");
  expect(html).not.toContain("고급 · 데이터 폴더");
});

it("shows period and direction in the meter and uses elapsed time on the selected scale", () => {
  const w: UsageWindow = {
    id: "5h",
    label: "5시간",
    utilization: 27,
    resetsAt: null,
    source: "live",
    freshness: "fresh",
    windowMinutes: 300,
  };
  for (const [metric, value] of [
    ["used", 27],
    ["remaining", 73],
  ] as const) {
    const html = render({ windows: [w] }, false, { displayMetric: metric });
    expect(html).toContain(`aria-valuenow="${value}"`);
    expect(html).toContain(`width:${value}%`);
    expect(html).toContain(metric === "remaining" ? "73% 남음" : "사용 27%");
    expect(html).not.toContain("기간 경과");
    expect(html).not.toContain("pace-mark");
  }
});

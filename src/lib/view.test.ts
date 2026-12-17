// View model: provider state priority and remaining-capacity tone thresholds.
import { beforeEach, describe, expect, it } from "vitest";
import { applyLocale, tr } from "./i18n";
import { fmtMetric, fmtRelative, fmtResetAt, metricNumber } from "./format";
import type { ProviderStatus, SavedAccount, UsageWindow } from "./types";
import {
  LOGIN_HINT,
  lookupFeedback,
  remainingRounded,
  accountLine,
  asOfLabel,
  noValueText,
  resetClock,
  serviceRowLabel,
  stateWord,
  summarize,
  toneOf,
  usedOf,
} from "./view";

beforeEach(() => applyLocale("ko"));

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

const status = (over: Partial<ProviderStatus> = {}): ProviderStatus => ({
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

const err = { code: "network", message: "네트워크 오류", retryable: true, retryAfter: null };

describe("toneOf", () => {
  it("uses remaining thresholds 5 / 20 / 50 (inclusive)", () => {
    expect(toneOf(0).level).toBe("critical");
    expect(toneOf(5).level).toBe("critical");
    expect(toneOf(6).level).toBe("serious");
    expect(toneOf(20).level).toBe("serious");
    expect(toneOf(21).level).toBe("warn");
    expect(toneOf(50).level).toBe("warn");
    expect(toneOf(51).level).toBe("good");
    expect(toneOf(100).level).toBe("good");
  });

  it("pairs every level with a word and a shape", () => {
    expect(toneOf(3)).toMatchObject({ word: "소진 임박", symbol: "■" });
    expect(toneOf(18)).toMatchObject({ word: "부족", symbol: "▲" });
    expect(toneOf(40)).toMatchObject({ word: "보통", symbol: "◐" });
    expect(toneOf(90)).toMatchObject({ word: "여유", symbol: "●" });
  });
});

describe("summarize state priority", () => {
  const worst: Partial<ProviderStatus> = {
    installed: false,
    authState: "missing",
    error: err,
    fetchState: "loading",
    windows: [win("5h", 40, "stale")],
  };

  it("notInstalled beats everything", () => {
    expect(summarize(status(worst)).state).toBe("notInstalled");
  });

  it("loggedOut > authError > error > stale > loading > ok", () => {
    expect(summarize(status({ ...worst, installed: true })).state).toBe("loggedOut");
    expect(summarize(status({ ...worst, installed: true, authState: "unreadable" })).state).toBe("authError");
    expect(summarize(status({ ...worst, installed: true, authState: "ok" })).state).toBe("error");
    expect(summarize(status({ fetchState: "backoff" })).state).toBe("error");
    expect(
      summarize(status({ windows: [win("5h", 40), win("7d", 10, "expired")], fetchState: "loading" })).state,
    ).toBe("stale");
    expect(summarize(status({ windows: [], fetchState: "loading" })).state).toBe("loading");
    expect(summarize(status({ windows: [win("5h", 40)], fetchState: "loading" })).state).toBe("ok");
    expect(summarize(status()).state).toBe("ok");
  });

  it("an unidentified login needs attention even when saving is off", () => {
    expect(summarize(status({ authState: "unidentified" })).state).toBe("authError");
  });

  it("keeps rpc windows visible on cli_unavailable instead of marking the card as error", () => {
    const partial = { code: "cli_unavailable", message: "agy 없음", retryable: false, retryAfter: null };
    expect(summarize(status({ provider: "agy", error: partial, windows: [win("3p-5h", 20)] })).state).toBe(
      "ok",
    );
    expect(summarize(status({ provider: "agy", error: partial, windows: [] })).state).toBe("error");
  });
});

describe("summarize values", () => {
  it("picks the lowest remaining window and sorts the rest", () => {
    const s = summarize(status({ windows: [win("7d", 29), win("5h", 82.4), win("opus", 0)] }));
    expect(s.windows.map((w) => w.id)).toEqual(["5h", "7d", "opus"]);
    expect(s.lowest?.id).toBe("5h");
    expect(s.remaining).toBe(17);
    expect(s.tone?.level).toBe("serious");
  });

  it("has no tone without numbers", () => {
    const s = summarize(status({ windows: [] }));
    expect(s).toMatchObject({ lowest: null, remaining: null, tone: null });
  });

  it("counts readable, non-current saved accounts as switchable", () => {
    const s = summarize(
      status({
        accounts: [
          acct("a", { current: true }),
          acct("b"),
          acct("c", { storageState: "unreadable" }),
          acct("d"),
        ],
      }),
    );
    expect(s.switchable).toBe(2);
  });

  it("names every non-ok state", () => {
    expect(stateWord("notInstalled")).toBe("데이터 폴더를 찾지 못했습니다");
    expect(stateWord("loggedOut")).toBe("로그인 필요");
    expect(stateWord("stale")).toBe("이전 값");
    expect(stateWord("ok")).toBe("");
    expect(tr(LOGIN_HINT.claude)).toContain("Claude 데스크톱 앱 로그인은 읽을 수 없습니다");
  });

  it("enables manual retry for every auto-poll-halting error except unsupported, disabled, and partial cli_unavailable", () => {
    const nonRetryable = (code: string) => ({ code, message: code, retryable: false, retryAfter: null });
    expect(lookupFeedback(status({ error: nonRetryable("forbidden") }), NOW).canRetry).toBe(true);
    expect(lookupFeedback(status({ error: nonRetryable("timeout") }), NOW).canRetry).toBe(true);
    expect(lookupFeedback(status({ error: nonRetryable("auth") }), NOW).canRetry).toBe(true);
    expect(lookupFeedback(status({ error: nonRetryable("expired") }), NOW).canRetry).toBe(true);
    expect(lookupFeedback(status({ error: nonRetryable("unsupported") }), NOW).canRetry).toBe(false);
    expect(lookupFeedback(status({ error: nonRetryable("disabled") }), NOW).canRetry).toBe(false);
    expect(
      lookupFeedback(status({ error: nonRetryable("cli_unavailable"), windows: [win("3p-5h", 10)] }), NOW)
        .canRetry,
    ).toBe(false);
    expect(lookupFeedback(status({ error: nonRetryable("cli_unavailable"), windows: [] }), NOW).canRetry).toBe(
      true,
    );
  });
});

const at = (y: number, mo: number, d: number, h: number, mi = 0) => new Date(y, mo - 1, d, h, mi).getTime();
const iso = (t: number) => new Date(t).toISOString();
const NOW = at(2026, 10, 23, 16, 42); // Fri

describe("reset texts", () => {
  it("shows absolute times for future observations and the year for distant resets", () => {
    expect(fmtRelative(iso(NOW + 60_000), NOW)).toBe(tr("justNow"));
    expect(fmtRelative(iso(NOW + 120_000), NOW)).toBe(fmtResetAt(iso(NOW + 120_000), NOW));
    expect(fmtResetAt(iso(at(2027, 11, 23, 9)), NOW)).toContain("2027");
  });
  it("resetClock: today clock, weekday within a week, date beyond", () => {
    expect(resetClock(iso(at(2026, 10, 23, 17, 46)), NOW)).toBe("17:46");
    expect(resetClock(iso(at(2026, 10, 24, 18, 0)), NOW)).toMatch(/^토 18:00$/);
    expect(resetClock(iso(at(2026, 11, 5, 9, 0)), NOW)).toMatch(/11.*5.*09:00$/);
    expect(resetClock(null, NOW)).toBe("");
    expect(resetClock("nope", NOW)).toBe("시간 확인 불가");
  });
});

describe("row helpers", () => {
  it("usedOf rounds up positive utilization and clamps both ends", () => {
    expect(usedOf(win("a", 52.4))).toBe(53);
    const exact = win("a", 59.00000000000001);
    expect(usedOf(exact)).toBe(59);
    expect(remainingRounded(exact)).toBe(41);
    expect(usedOf(win("a", Number.EPSILON))).toBe(0);
    expect(usedOf(win("a", 5e-10))).toBe(0);
    expect(usedOf(win("a", 1e-6))).toBe(1);
    for (const u of [0, Number.EPSILON, 5e-10, 1e-9, 1e-9 + 1e-15, 1e-6, 0.5, 52.4, 99.5, 100]) {
      expect(usedOf(win("a", u)) + remainingRounded(win("a", u))).toBe(100);
    }
    expect(usedOf(win("a", 0))).toBe(0);
    expect(usedOf(win("a", 140))).toBe(100);
    expect(usedOf(win("a", -3))).toBe(0);
  });

  it("asOfLabel marks old values with the last good lookup time", () => {
    const t = iso(at(2026, 10, 23, 13, 12));
    expect(asOfLabel(status({ windows: [win("5h", 40, "stale")], lastSuccessAt: t }), NOW)).toBe("13:12 기준");
    expect(asOfLabel(status({ windows: [win("5h", 40)], lastSuccessAt: t }))).toBeNull();
    expect(asOfLabel(status({ windows: [win("5h", 40, "stale")] }))).toBeNull();
  });

  it("noValueText names why nothing is listed", () => {
    expect(noValueText("loggedOut")).toBe("로그인 필요");
    expect(noValueText("ok")).toBe("값 없음");
  });

  it("accountLine shows email, else plan", () => {
    expect(accountLine(status({ account: { email: "a@b.com", plan: "max" } }))).toBe("a@b.com");
    expect(accountLine(status({ account: { plan: "max" } }))).toBe("Max");
    expect(accountLine(status())).toBeNull();
  });

  it("serviceRowLabel uses one metric for every window", () => {
    const ok = status({
      account: { email: "a@b.com" },
      windows: [{ ...win("5시간", 52), resetsAt: iso(at(2026, 10, 23, 17, 46)) }, win("7일", 26)],
    });
    expect(serviceRowLabel(ok, summarize(ok), NOW)).toBe(
      "Claude Code, a@b.com, 5시간 한도 · 48% 남음 17:46 리셋, 7일 한도 · 74% 남음. 상세 보기",
    );
    const used = serviceRowLabel(ok, summarize(ok), NOW, undefined, "used");
    expect(used).toContain("사용 52%");
    expect(used).toContain("사용 26%");
    expect(used).not.toContain("남음");
    expect(fmtMetric(99.7)).toBe(tr("underOne"));
    expect(metricNumber(42.3, "used") + metricNumber(42.3)).toBe(100);
    const out = status({ authState: "missing", windows: [] });
    expect(serviceRowLabel(out, summarize(out), NOW)).toBe("Claude Code, 로그인 필요. 상세 보기");
    const old = status({ windows: [win("5시간", 35, "stale")], lastSuccessAt: iso(at(2026, 10, 23, 13, 12)) });
    expect(serviceRowLabel(old, summarize(old), NOW)).toBe(
      "Claude Code, 13:12 기준, 5시간 한도 · 65% 남음, 이전 값. 상세 보기",
    );
    expect(serviceRowLabel(ok, summarize(ok), NOW)).not.toContain("표시 기준");
  });
});

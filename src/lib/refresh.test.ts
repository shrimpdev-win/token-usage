import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { checkSavedAccounts, getStatus } from "./desktop";
import { applyLocale } from "./i18n";
import { LOADING_LIMIT_MS, loadingAge, refreshInProgress, refreshResult } from "./refresh";
import type { ProviderStatus, StatusData } from "./types";
import { subscribeResume } from "./use-status-sync";

vi.mock("@tauri-apps/api/core", () => ({
  isTauri: () => true,
  invoke: () => new Promise(() => {}),
}));

const now = Date.parse("2026-10-03T14:00:00Z");
const iso = (elapsed: number) => new Date(now - elapsed).toISOString();
const busy = { provider: "claude", fetchState: "loading", lastAttemptAt: iso(2000) } as ProviderStatus;
const snapshot = (overrides: Partial<ProviderStatus>, intervalSecs = 0) =>
  ({
    generatedAt: iso(0),
    settings: { intervalSecs },
    providers: [
      { ...busy, ...overrides },
      { provider: "codex", fetchState: "idle" },
    ],
  }) as StatusData;

beforeEach(() => applyLocale("ko"));
afterEach(() => vi.useRealTimers());

it("blocks duplicate work for the same provider without freezing every service", () => {
  const data = snapshot({});
  expect(refreshInProgress(data, false, false, now, "claude")).toBe(true);
  expect(refreshInProgress(data, false, false, now, "codex")).toBe(false);
  expect(refreshInProgress(data, false, true, now, "codex")).toBe(true);
  expect(refreshInProgress(data, false, false, now)).toBe(true);
  expect(refreshInProgress(snapshot({ hidden: true }), false, false, now)).toBe(false);
});

it.each([0, 60, 1800, 3600])("expires a lost update even if more snapshots arrive, interval %i", (interval) => {
  const stuck = snapshot({ lastAttemptAt: iso(LOADING_LIMIT_MS) }, interval);
  expect(refreshInProgress(stuck, false, false, now)).toBe(false);
  expect(refreshInProgress(stuck, false, false, now - 1)).toBe(true);
  expect(refreshResult(stuck, null, "claude", now)).toEqual({
    ok: false,
    text: expect.stringContaining("초과"),
  });
});

it("rejects impossible timestamps and handles missing attempt times", () => {
  expect(loadingAge({ ...busy, lastAttemptAt: null }, iso(500), now)).toBe(500);
  expect(loadingAge({ ...busy, lastAttemptAt: "bad" }, iso(0), now)).toBe(Infinity);
  expect(loadingAge({ ...busy, lastAttemptAt: iso(-2000) }, iso(0), now)).toBe(Infinity);
  expect(loadingAge({ ...busy, fetchState: "idle" }, iso(100), now)).toBeNull();
});

it("coalesces activation events, respects hidden windows and detaches both listeners", () => {
  vi.useFakeTimers({ now });
  const win = new EventTarget(),
    doc = Object.assign(new EventTarget(), { visibilityState: "hidden" });
  const sync = vi.fn();
  const stop = subscribeResume(sync, win as Window, doc as unknown as Document);
  win.dispatchEvent(new Event("focus"));
  expect(sync).not.toHaveBeenCalled();
  doc.visibilityState = "visible";
  doc.dispatchEvent(new Event("visibilitychange"));
  win.dispatchEvent(new Event("focus"));
  expect(sync).toHaveBeenCalledOnce();
  vi.advanceTimersByTime(1000);
  win.dispatchEvent(new Event("focus"));
  expect(sync).toHaveBeenCalledTimes(2);
  stop();
  vi.advanceTimersByTime(1000);
  doc.dispatchEvent(new Event("visibilitychange"));
  win.dispatchEvent(new Event("focus"));
  expect(sync).toHaveBeenCalledTimes(2);
});

it.each([
  ["initial status", () => getStatus(false)],
  ["manual refresh", () => getStatus(true)],
  ["saved accounts", () => checkSavedAccounts("agy")],
] as const)("releases an IPC read that never answered for %s", async (_label, read) => {
  vi.useFakeTimers();
  const outcome = expect(read()).rejects.toThrow("초과");
  await vi.advanceTimersByTimeAsync(30_000);
  await outcome;
  expect(vi.getTimerCount()).toBe(0);
});

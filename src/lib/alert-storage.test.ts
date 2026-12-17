import { afterEach, expect, it, vi } from "vitest";
import {
  countDismissedAlerts,
  DISMISSED_KEY,
  loadHiddenIssues,
  loadRestoredNotices,
  migrateDismissed,
  readStorage,
  restoreDismissedAlerts,
  saveDismissed,
  saveHiddenIssues,
  saveRestoredNotices,
  writeStorage,
} from "./alert-storage";
import { collectAlerts, reconcile } from "./alerts";
import type { ProviderStatus } from "./types";

afterEach(() => vi.unstubAllGlobals());
it("writes hidden state synchronously and keeps notices explicitly restored after a restart", async () => {
  const disk = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => disk.get(k) ?? null,
    setItem: (k: string, v: string) => disk.set(k, v),
  });
  vi.stubGlobal("sessionStorage", { getItem: () => '{"state:codex:auth":"old-state"}' });
  expect(loadHiddenIssues()).toEqual({ "state:codex:auth": "old-state" });
  saveHiddenIssues({ "app:widget": "no-space" });
  const notice = {
    id: "restored:sample",
    sourceId: 2,
    message: "Restored message",
    level: "error" as const,
    at: 2000,
  };
  saveRestoredNotices([notice]);
  vi.resetModules();
  const restarted = await import("./alert-storage");
  expect(restarted.loadHiddenIssues()).toEqual({ "app:widget": "no-space" });
  expect(restarted.loadRestoredNotices()).toEqual([notice]);
  saveRestoredNotices([]);
  expect(loadRestoredNotices()).toEqual([]);
  saveHiddenIssues({});
  expect(loadHiddenIssues()).toEqual({});
});
it("clears stored dismissals and rebases a future observation after a clock rollback", () => {
  const key = "codex\u001fuser\u001f5h";
  const now = 1_800_000;
  const future = { [key]: { level: "warn" as const, end: now + 120_000, observed: now + 60_001 } };
  saveDismissed(future);
  expect(countDismissedAlerts()).toBe(1);
  expect(reconcile(future, [], {}, now)).toEqual({});
  expect(reconcile(future, [], {}, now + 1)).toBe(future);
  expect(restoreDismissedAlerts()).toEqual({});
  expect(countDismissedAlerts()).toBe(0);
});

it("uses the configured remaining thresholds and skips a muted provider", () => {
  const p = {
    provider: "codex",
    label: "Codex",
    activeAccountId: "current",
    windows: [
      { id: "5h", label: "5h", freshness: "fresh", utilization: 89 },
      { id: "7d", label: "7d", freshness: "fresh", utilization: 60 },
    ],
  } as ProviderStatus;
  const settings = { warnPercent: 40, criticalPercent: 15 };
  expect(collectAlerts([p], settings).map((a) => a.severity)).toEqual(["critical", "warn"]);
  expect(collectAlerts([p], { ...settings, mutedAlerts: ["codex"] })).toEqual([]);
  expect(collectAlerts([{ ...p, alertsMuted: true }], settings)).toEqual([]);
});
it("migrates old dismissals without retaining a raw email or losing its level", async () => {
  const store = new Map([
    ["dismissedAlerts.v2", JSON.stringify({ ["codex\u001faccount:demo@example.com\u001f5h"]: "critical" })],
  ]);
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => store.get(k),
    setItem: (k: string, v: string) => store.set(k, v),
    removeItem: (k: string) => store.delete(k),
  });
  await migrateDismissed();
  expect(store.has("dismissedAlerts.v2")).toBe(false);
  const saved = store.get(DISMISSED_KEY);
  expect(saved).toContain("sha256-");
  expect(saved).toContain("critical");
  expect(saved).not.toContain("example.com");
  saveDismissed({ "codex\u001fraw@example.com\u001fw": "warn" });
  expect(store.get(DISMISSED_KEY)).toBe("{}");
});
it("treats storage denial and quota exhaustion as nonfatal", () => {
  const fail = () => {
    throw new Error("unavailable");
  };
  vi.stubGlobal("sessionStorage", { getItem: fail, setItem: fail });
  expect(readStorage("sessionStorage", "key")).toBeNull();
  expect(() => writeStorage("sessionStorage", "key", "{}")).not.toThrow();
});
it.each(["quota", "digest"])(
  "preserves the session and retries migration after a %s failure and restart",
  async (failure) => {
    const legacy = "dismissedAlerts.v2";
    const oldKey = "codex\u001fuser@example.com\u001f5h";
    const store = new Map([[legacy, JSON.stringify({ [oldKey]: "critical" })]]);
    let readOnly = failure === "quota";
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, value: string) => {
        if (readOnly) throw Error("quota");
        store.set(k, value);
      },
      removeItem: (k: string) => store.delete(k),
    });
    if (failure === "digest")
      vi.stubGlobal("crypto", {
        subtle: {
          digest: async () => {
            throw Error("unavailable");
          },
        },
      });
    vi.resetModules();
    const first = await import("./alert-storage");
    await first.migrateDismissed();
    expect(Object.values(first.readDismissed())).toEqual(["critical"]);
    expect(Object.keys(first.readDismissed())[0]).toContain(failure === "digest" ? "session-" : "sha256-");
    expect(store.has(legacy)).toBe(true);
    expect(store.get(DISMISSED_KEY) ?? "").not.toContain("example.com");

    readOnly = false;
    if (failure === "digest") vi.stubGlobal("crypto", (await import("node:crypto")).webcrypto);
    vi.resetModules();
    const restarted = await import("./alert-storage");
    await restarted.migrateDismissed();
    expect(store.has(legacy)).toBe(false);
    expect(store.get(DISMISSED_KEY)).toMatch(/sha256-[0-9a-f]{64}/);
    expect(Object.values(restarted.readDismissed())).toEqual(["critical"]);
  },
);

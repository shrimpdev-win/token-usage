import { parseDismissed, type Dismissed } from "./alerts";
import type { StatusData } from "./types";

export const DISMISSED_KEY = "dismissedAlerts.v3";
const LEGACY = "dismissedAlerts.v2";
type Area = "localStorage" | "sessionStorage";

export function readStorage(area: Area, key: string): string | null {
  try {
    return globalThis[area].getItem(key);
  } catch {
    return null;
  }
}
export function writeStorage(area: Area, key: string, value: string): void {
  try {
    globalThis[area].setItem(key, value);
  } catch {
    /* Dismissals still work in memory. */
  }
}

const HIDDEN_ISSUES = "hiddenIssues.v1";
export function loadHiddenIssues(): Record<string, string> {
  try {
    const value: unknown = JSON.parse(
      readStorage("localStorage", HIDDEN_ISSUES) ?? readStorage("sessionStorage", HIDDEN_ISSUES) ?? "{}",
    );
    if (!value || typeof value !== "object" || Array.isArray(value)) return {};
    return Object.fromEntries(Object.entries(value).filter(([, signature]) => typeof signature === "string"));
  } catch {
    return {};
  }
}
export function saveHiddenIssues(hidden: Record<string, string>) {
  writeStorage("localStorage", HIDDEN_ISSUES, JSON.stringify(hidden));
}

// Only notices explicitly restored by the user need a local copy. Native notice IDs restart at one.
export interface RestoredNotice {
  id: string;
  sourceId: number;
  level: "error" | "info";
  message: string;
  at: number;
}
const RESTORED_NOTICES = "restoredNotices.v1";
export function loadRestoredNotices(): RestoredNotice[] {
  try {
    const rows: unknown = JSON.parse(readStorage("localStorage", RESTORED_NOTICES) ?? "[]");
    if (!Array.isArray(rows)) return [];
    return rows.filter(
      (row) =>
        row &&
        typeof row.id === "string" &&
        row.id.startsWith("restored:") &&
        Number.isSafeInteger(row.sourceId) &&
        Number.isFinite(row.at) &&
        typeof row.message === "string" &&
        (row.level === "error" || row.level === "info"),
    );
  } catch {
    return [];
  }
}
export function saveRestoredNotices(rows: RestoredNotice[]) {
  writeStorage("localStorage", RESTORED_NOTICES, JSON.stringify(rows));
}

const ids = new Map<string, Promise<string>>();
let sessionId = 0;
function privateId(value: string): Promise<string> {
  const cached = ids.get(value);
  if (cached) return cached;
  const result = (async () => {
    try {
      const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(value));
      return "sha256-" + Array.from(new Uint8Array(bytes), (b) => b.toString(16).padStart(2, "0")).join("");
    } catch {
      return "session-" + ++sessionId;
    }
  })();
  if (ids.size >= 128) ids.delete(ids.keys().next().value!);
  ids.set(value, result);
  return result;
}

const KNOWN_PROVIDERS = ["claude", "codex", "agy"];
const persistent = (key: string) => {
  const [provider, account, ...window] = key.split("\u001f");
  return (
    !!provider &&
    KNOWN_PROVIDERS.includes(provider) &&
    /^sha256-[0-9a-f]{64}$/.test(account ?? "") &&
    window.length > 0
  );
};
let sessionDismissed: Dismissed | undefined;
let pendingLegacy: string | undefined;

export function readDismissed(): Dismissed {
  return sessionDismissed ?? parseDismissed(readStorage("localStorage", DISMISSED_KEY));
}

export function countDismissedAlerts(dismissed = readDismissed()): number {
  return Object.keys(dismissed).length;
}

export function restoreDismissedAlerts(): Dismissed {
  const restored: Dismissed = {};
  saveDismissed(restored);
  return restored;
}

export function saveDismissed(d: Dismissed): void {
  sessionDismissed = d;
  const serialized = JSON.stringify(Object.fromEntries(Object.entries(d).filter(([k]) => persistent(k))));
  try {
    const storage = globalThis.localStorage;
    storage.setItem(DISMISSED_KEY, serialized);
    if (
      pendingLegacy &&
      storage.getItem(DISMISSED_KEY) === serialized &&
      storage.getItem(LEGACY) === pendingLegacy
    ) {
      storage.removeItem(LEGACY);
      pendingLegacy = undefined;
    }
  } catch {
    /* Keep both the session state and the legacy copy for retry. */
  }
}

export async function migrateDismissed(): Promise<void> {
  const legacy = readStorage("localStorage", LEGACY);
  if (!legacy) return;
  const saved = { ...readDismissed() };
  let durable = true;
  for (const [key, level] of Object.entries(parseDismissed(legacy))) {
    const [provider, account, ...window] = key.split("\u001f");
    if (!provider || !KNOWN_PROVIDERS.includes(provider) || !account || !window.length) continue;
    const newKey = [provider, await privateId(account), ...window].join("\u001f");
    saved[newKey] ??= level;
    if (!persistent(newKey)) durable = false;
  }
  // A session-only ID cannot be recovered on restart. Retry its hash at next launch.
  pendingLegacy = durable ? legacy : undefined;
  saveDismissed(saved);
}

let migration: Promise<void> | undefined;
/** Derive local UI keys before publishing this revision, without persisting account IDs or paths. */
export async function prepareStatus(data: StatusData): Promise<StatusData> {
  await (migration ??= migrateDismissed());
  const providers = await Promise.all(
    data.providers.map(async (p) => {
      const [account, home] = await Promise.all(
        [
          p.activeAccountId ?? p.commandSource?.activeAccountId,
          p.commandSource?.home ?? p.home ?? p.pinnedHome,
        ].map((v) => (v ? privateId(v) : null)),
      );
      return { ...p, issueAccount: account ?? null, issueHome: home ?? null };
    }),
  );
  return { ...data, providers };
}

import { useEffect, useRef } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { getStatus } from "./desktop";
import { LOADING_LIMIT_MS, RECHECK_MS } from "./refresh";
import type { StatusData } from "./types";

type Sync = (key: string, task: () => Promise<StatusData>) => Promise<boolean>;

/** Visibility and focus can arrive in either order in WebView2. Read the local snapshot
 * once, without triggering another provider request or changing the refresh schedule. */
export function subscribeResume(sync: () => void, win: Window, doc: Document) {
  let lastRead = -Infinity;
  function resume() {
    if (doc.visibilityState === "hidden") return;
    const now = Date.now();
    if (now >= lastRead && now - lastRead < 750) return;
    lastRead = now;
    sync();
  }
  doc.addEventListener("visibilitychange", resume);
  win.addEventListener("focus", resume);
  return () => {
    doc.removeEventListener("visibilitychange", resume);
    win.removeEventListener("focus", resume);
  };
}

export function useStatusSync(data: StatusData, stale: boolean, run: Sync) {
  const enabled = data.settings.onboardingCompleted !== false;
  const checkingAccounts = data.providers.some((p) => p.checkingSavedAccounts);
  const loading = data.providers
    .filter((p) => p.fetchState === "loading" || p.checkingSavedAccounts)
    .map((p) => [p.provider, p.lastAttemptAt, p.checkingSavedAccounts].join(":"))
    .join("|");
  const previousStale = useRef(false);

  useEffect(() => {
    if (!enabled || !isTauri()) return;
    const sync = () => void run("sync", () => getStatus(false));
    return subscribeResume(sync, window, document);
  }, [enabled, run]);

  // Polling off is valid. While a job is outstanding, recover a missed completion
  // push with bounded local reads. Other events must not keep restarting the timers.
  useEffect(() => {
    if (!enabled || !loading || !isTauri()) return;
    const check = () => {
      if (document.visibilityState !== "hidden") void run("sync", () => getStatus(false));
    };
    const early = setTimeout(check, RECHECK_MS);
    // A large batch can outlive both single-request timers. Only while it is
    // active, keep reading the local snapshot in case the last push is lost.
    const late = checkingAccounts ? setInterval(check, LOADING_LIMIT_MS) : setTimeout(check, LOADING_LIMIT_MS);
    return () => {
      clearTimeout(early);
      if (checkingAccounts) clearInterval(late);
      else clearTimeout(late);
    };
  }, [enabled, loading, checkingAccounts, run]);

  useEffect(() => {
    if (enabled && stale && !previousStale.current && isTauri() && document.visibilityState !== "hidden") {
      void run("sync", () => getStatus(false));
    }
    previousStale.current = stale;
  }, [enabled, stale, run]);
}

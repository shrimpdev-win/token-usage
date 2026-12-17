import { useMemo, useSyncExternalStore } from "react";

/** Read the clock at each tick and immediately on wake; keep the snapshot stable between ticks. */
export function createClock(intervalMs: number) {
  let now = Date.now();
  return {
    snapshot: () => now,
    subscribe(notify: () => void) {
      let timer: ReturnType<typeof setInterval> | undefined;
      const tick = () => {
        now = Date.now();
        notify();
      };
      const visibility = () => {
        clearInterval(timer);
        if (document.visibilityState !== "hidden") {
          tick();
          timer = setInterval(tick, intervalMs);
        }
      };
      visibility();
      document.addEventListener("visibilitychange", visibility);
      return () => {
        clearInterval(timer);
        document.removeEventListener("visibilitychange", visibility);
      };
    },
  };
}

export function useNow(intervalMs: number, serverNow: number): number {
  const clock = useMemo(() => createClock(intervalMs), [intervalMs]);
  return useSyncExternalStore(clock.subscribe, clock.snapshot, () => serverNow);
}

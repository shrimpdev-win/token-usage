import { afterEach, expect, it, vi } from "vitest";
import { createClock } from "./use-now";

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});
it("keeps a stable snapshot, stops hidden ticks and reads the actual clock on wake", () => {
  vi.useFakeTimers();
  const doc = Object.assign(new EventTarget(), { visibilityState: "visible" });
  vi.stubGlobal("document", doc);
  const clock = createClock(15000),
    notify = vi.fn();
  const stop = clock.subscribe(notify),
    before = clock.snapshot();
  vi.advanceTimersByTime(1000);
  expect(clock.snapshot()).toBe(before);
  doc.visibilityState = "hidden";
  doc.dispatchEvent(new Event("visibilitychange"));
  vi.advanceTimersByTime(60000);
  expect(clock.snapshot()).toBe(before);
  doc.visibilityState = "visible";
  doc.dispatchEvent(new Event("visibilitychange"));
  expect(clock.snapshot()).toBe(Date.now());
  stop();
  expect(vi.getTimerCount()).toBe(0);
});

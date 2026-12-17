// Provider detail page logic: expiry, per-account readings, confirmations and folders.
import { describe, expect, it, vi } from "vitest";
import { comparisonWindows } from "@/components/account-comparison";
import { confirmationPhase } from "@/components/provider-page";
import { folderLabel } from "@/components/provider-advanced";
import { readingOf } from "./account-display";
import { restoreDialogFocus } from "@/components/controls";
import { isExpired } from "@/components/usage-row";
import type { UsageWindow } from "./types";

const local = (d: number, h: number, m = 0) => new Date(2026, 9, d, h, m).toISOString();
const now = Date.parse(local(13, 12));
const win = (id: string, utilization: number, extra: Partial<UsageWindow> = {}): UsageWindow => ({
  id,
  label: id,
  utilization,
  resetsAt: local(13, 17),
  windowMinutes: null,
  source: "live",
  freshness: "fresh",
  ...extra,
});

describe("provider page", () => {
  it("treats passed resets and expired freshness as needing a check", () => {
    expect(isExpired(win("a", 10), now)).toBe(false);
    expect(isExpired(win("a", 10, { resetsAt: local(13, 11) }), now)).toBe(true);
    expect(isExpired(win("a", 10, { freshness: "expired" }), now)).toBe(true);
  });

  it("reads the most used trustworthy window", () => {
    const r = readingOf([win("5h", 82), win("7d", 29), win("old", 99, { freshness: "expired" })], now);
    expect(r.kind).toBe("value");
    if (r.kind === "value") {
      expect(r.window.id).toBe("5h");
      expect(r.remaining).toBe(18);
    }
    expect(readingOf([win("old", 1, { freshness: "expired" })], now).kind).toBe("unknown");
    expect(readingOf([], now).kind).toBe("none");
  });

  it("invalidates a confirmation when its home or source login changes, including a logged-out restore", () => {
    const expected = { home: "fixture-home", activeAccountId: null };
    const request = { id: "target", expected, submitted: false };
    expect(confirmationPhase(request, expected, false, false)).toBe("review");
    expect(confirmationPhase(request, { ...expected, home: "other-home" }, false, false)).toBe("closed");
    expect(confirmationPhase(request, { ...expected, activeAccountId: "target" }, false, false)).toBe("closed");
  });

  it("waits for the submitted command after a target push and only confirms success in the same home", () => {
    const expected = { home: "fixture-home", activeAccountId: "original" };
    const request = { id: "target", expected, submitted: true };
    const target = { ...expected, activeAccountId: request.id };
    expect(confirmationPhase(request, target, true, false)).toBe("pending");
    expect(confirmationPhase(request, target, false, false)).toBe("complete");
    expect(confirmationPhase(request, { ...target, home: "other-home" }, false, false)).toBe("closed");
    expect(confirmationPhase(request, target, false, true)).toBe("closed");
    expect(confirmationPhase(request, expected, false, true)).toBe("review");
  });

  it("puts the final folder first and keeps its parent for disambiguation", () => {
    expect(folderLabel("~\\claude-profiles\\personal-default\\")).toBe("personal-default (…\\claude-profiles)");
    expect(folderLabel("personal-default")).toBe("personal-default");
  });
});

it("restores dialog focus to a usable opener or the current account", () => {
  const focus = vi.fn(),
    fallback = { focus: vi.fn() } as unknown as HTMLElement;
  for (const [isConnected, disabled] of [
    [false, false],
    [true, true],
    [true, false],
  ]) {
    restoreDialogFocus({ isConnected, matches: () => disabled, focus } as unknown as HTMLElement, fallback);
  }
  expect(focus).toHaveBeenCalledTimes(1);
  expect(fallback.focus).toHaveBeenCalledTimes(2);
});

it("compares the union of stable window IDs even when display labels match", () => {
  const a = win("a", 20, { label: "5시간" }),
    b = win("b", 80, { label: "5시간" });
  expect(comparisonWindows([a], [b, a]).map((w) => w.id)).toEqual(["a", "b"]);
});

// App shell helpers: page fit, footer cadence.
import { nextTabIndex, revealTab, shouldFocusTab } from "@/components/tab-bar";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { applyLocale } from "./i18n";
import { everyText } from "./use-fit";

beforeEach(() => applyLocale("ko"));

describe("everyText", () => {
  it("reads the refresh interval", () => {
    expect(everyText(30)).toBe("30초마다");
    expect(everyText(60)).toBe("1분마다");
    expect(everyText(900)).toBe("15분마다");
    expect(everyText(1800)).toBe("30분마다");
    expect(everyText(3600)).toBe("1시간마다");
    expect(everyText(300)).toBe("5분마다");
  });
});

describe("frameHeightOf", async () => {
  const { frameHeightOf, FRAME_MIN, FRAME_MAX } = await import("./use-fit");
  it("follows the list height within the bounds and the screen", () => {
    expect(FRAME_MIN).toBe(320);
    expect(frameHeightOf(440)).toBe(440);
    expect(frameHeightOf(540)).toBe(540);
    expect(frameHeightOf(100)).toBe(FRAME_MIN);
    expect(frameHeightOf(2000)).toBe(FRAME_MAX);
    expect(frameHeightOf(560, 500)).toBe(500);
    expect(frameHeightOf(560, 100)).toBe(100);
  });
});

it("moves keyboard focus from an old tab or removed control, preserving pointer navigation", () => {
  expect(shouldFocusTab(true, true, false)).toBe(true);
  expect(shouldFocusTab(true, false, true)).toBe(true);
  expect(shouldFocusTab(true, false, false)).toBe(false);
  expect(shouldFocusTab(false, true, false)).toBe(false);
});

it("scrolls the next keyboard tab into view after focusing it, even if the browser only reveals its edge", () => {
  const tabs = Array.from({ length: 6 }, () => ({ focus: vi.fn(), scrollIntoView: vi.fn() }));
  const agyIndex = nextTabIndex(tabs.length, 2, "ArrowRight");
  revealTab(tabs[agyIndex], true);
  expect(tabs[3]!.scrollIntoView).toHaveBeenCalledWith({ block: "nearest", inline: "nearest" });
  expect(tabs[3]!.focus).toHaveBeenCalledBefore(tabs[3]!.scrollIntoView);
  expect(tabs[2]!.scrollIntoView).not.toHaveBeenCalled();
});

it("reveals a programmatically selected tab while keeping focus on the invoking control", () => {
  const selected = { focus: vi.fn(), scrollIntoView: vi.fn() };
  revealTab(selected);
  expect(selected.scrollIntoView).toHaveBeenCalledWith({ block: "nearest", inline: "nearest" });
  expect(selected.focus).not.toHaveBeenCalled();
});

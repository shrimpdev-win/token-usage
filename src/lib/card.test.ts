// Provider card formatting: absolute + relative reset time (local time zone).
import { beforeEach, describe, expect, it } from "vitest";
import { applyLocale } from "./i18n";
import { fmtRemaining, fmtResetAt, fmtResetFull, observationClock } from "./format";

beforeEach(() => applyLocale("ko"));

const local = (d: number, h: number, m = 0) => new Date(2026, 9, d, h, m).toISOString();

describe("reset time", () => {
  const now = Date.parse(local(13, 12));

  it("names the day and clock", () => {
    expect(fmtResetAt(local(13, 17, 10), now)).toBe("오늘 17:10");
    expect(fmtResetAt(local(14, 9), now)).toBe("내일 09:00");
    expect(fmtResetAt(local(16, 13), now)).toBe("10월 16일 (금) 13:00");
    expect(fmtResetAt(null, now)).toBe("");
    expect(fmtResetAt("bad", now)).toBe("");
  });

  it("combines absolute and countdown", () => {
    expect(fmtResetFull(local(13, 14, 30), now)).toBe("리셋 오늘 14:30 (2시간 30분 후)");
    expect(fmtResetFull(local(13, 11), now)).toBe("예정 시각 경과, 재조회 필요");
    expect(fmtResetFull(null, now)).toBe("");
  });
});

it("formats the native remaining-percent fixtures and tolerates floating-point subtraction", () => {
  expect([0, 0.5, 1, 4.5, 20.9, 100].map(fmtRemaining)).toEqual(["0%", "1% 미만", "1%", "4%", "20%", "100%"]);
  expect(fmtRemaining(40.99999999999999)).toBe("41%");
  expect(fmtRemaining(40.99999999)).toBe("40%");
  expect(fmtRemaining(1 - Number.EPSILON)).toBe("1%");
});

it("dates older samples across midnight", () => {
  expect(observationClock(local(13, 23, 59), Date.parse(local(14, 0)))).toContain("2026");
  expect(observationClock(local(14, 0), Date.parse(local(14, 1)))).toBe("00:00");
});

import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import ts from "typescript";
import { expect, it } from "vitest";
import {
  applyLocale,
  captureError,
  errorText,
  FlyoutError,
  messages,
  resolveLocale,
  tr,
  type Locale,
  type MessageKey,
} from "./i18n";
import { fmtClock, fmtPct, fmtRelative, fmtRemaining, fmtReset, fmtResetAt } from "./format";
import { commandTitle } from "./issues";
import { resetClock } from "./view";

it.each([
  ["ko-KR", "ko"],
  ["zh-Hant-TW", "zh"],
  ["ZH-cn", "zh"],
  ["ja-JP", "ja"],
  ["en-GB", "en"],
  ["fr-FR", "en"],
  ["kok-IN", "en"],
])("maps %s to %s", (tag, locale) => {
  expect(resolveLocale(tag)).toBe(locale);
});

it("provides every message and its arguments in every language", () => {
  const keys = Object.keys(messages.en) as MessageKey[];
  const slots = (s: string) => [...new Set(s.match(/\{\d+\}/g))].sort();
  for (const dict of Object.values(messages)) {
    expect(Object.keys(dict).sort()).toEqual([...keys].sort());
    for (const key of keys) {
      expect(dict[key].trim()).not.toBe("");
      expect(slots(dict[key])).toEqual(slots(messages.en[key]));
    }
  }
});

it.each([
  ["en", "1 minute ago", "today at 12:00", "<1%", "Fri", "Language change failed", "Resets in 5 min"],
  ["ko", "1분 전", "오늘 12:00", "1% 미만", "금", "언어 변경 실패", "리셋까지 5분"],
  ["zh", "1分钟前", "今天 12:00", "<1%", "周五", "更改语言失败", "距重置还有 5 分钟"],
  ["ja", "1 分前", "今日 12:00", "1%未満", "金", "言語の変更に失敗しました", "リセットまで 5分"],
] as const)(
  "formats values and resolves command labels in %s",
  (locale: Locale, ago, today, small, weekday, failure, reset) => {
    applyLocale(locale);
    const now = new Date(2026, 9, 13, 12).getTime();
    const iso = (t: number) => new Date(t).toISOString();
    expect(fmtRelative(iso(now - 60000), now)).toBe(ago);
    expect(fmtClock(iso(now))).toBe("12:00");
    expect(fmtResetAt(iso(now), now)).toBe(today);
    expect(resetClock(iso(now + 3 * 86400000), now)).toContain(weekday);
    expect(fmtReset(iso(now + 300000), now).text).toBe(reset);
    expect(fmtRemaining(0.99)).toBe(small);
    expect(fmtRemaining(8.99)).toBe("8%");
    expect(fmtPct(1.25, 2)).toBe("1.25%");
    expect(commandTitle("language")).toBe(failure);
    expect(tr("loginChange", "Codex", "$&")).toContain("$&");
  },
);

it("preserves plural units, grouped counts, and pending local error details across switches", () => {
  applyLocale("en");
  expect(fmtRelative(new Date(0).toISOString(), 120_000)).toBe("2 minutes ago");
  expect(tr("count", 1200)).toBe("1,200");
  const local = captureError(new FlyoutError("invalidStatus"));
  const native = captureError(new Error("Example detail"));
  applyLocale("ja");
  expect(errorText(local)).toBe(messages.ja.invalidStatus);
  expect(errorText(native)).toBe("Example detail");
});

it("keeps Korean UI literals in the dictionaries", () => {
  const hits: string[] = [];
  function scan(dir: string) {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name);
      if (entry.isDirectory()) {
        if (path !== join("src", "lib", "i18n")) scan(path);
      } else if (/\.tsx?$/.test(path) && !path.includes(".test.")) {
        const file = ts.createSourceFile(path, readFileSync(path, "utf8"), ts.ScriptTarget.Latest, true);
        function inspect(node: ts.Node) {
          if (
            (ts.isStringLiteralLike(node) || ts.isTemplateLiteralToken(node) || ts.isJsxText(node)) &&
            /\p{Script=Hangul}/u.test(node.text)
          ) {
            hits.push(path + ":" + (file.getLineAndCharacterOfPosition(node.getStart(file)).line + 1));
          }
          ts.forEachChild(node, inspect);
        }
        inspect(file);
      }
    }
  }
  scan("src");
  expect(hits).toEqual([]);
});

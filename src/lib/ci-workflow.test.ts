import { readFileSync } from "node:fs";
import { posix } from "node:path";
import { expect, it } from "vitest";

const workflow = readFileSync(".github/workflows/ci.yml", "utf8");

it("requires the committed Cargo lockfile for both Rust test profiles", () => {
  const tests = Array.from(workflow.matchAll(/^\s*run: (cargo test\b[^\r\n]*)/gm), (match) => match[1]!);
  for (const release of [false, true]) {
    const profile = tests.filter((command) => command.split(/\s+/).includes("--release") === release);
    expect(profile).not.toHaveLength(0);
    for (const command of profile) expect(command.split(/\s+/)).toContain("--locked");
  }
});

it("collects desktop, DPI and high contrast PNGs only from smoke runs", () => {
  const upload = workflow.split("name: desktop-smoke-diagnostics")[1]?.split("if-no-files-found:")[0] ?? "";
  const pattern = upload.match(/^\s*path: (\S+)/m)?.[1];
  expect(pattern).toBeDefined();
  expect(upload).toContain("include-hidden-files: true");
  for (const name of [
    "tauri-desktop.png",
    "settings-380-dpr1.png",
    "settings-380-dpr2.png",
    "settings-forced-colors.png",
  ]) {
    expect(posix.matchesGlob(".cache/shots/session-manager-smoke-fixture/" + name, pattern!)).toBe(true);
  }
  expect(posix.matchesGlob(".cache/shots/other/settings-forced-colors.png", pattern!)).toBe(false);
  expect(posix.matchesGlob(".cache/shots/session-manager-smoke-fixture/config.json", pattern!)).toBe(false);
});

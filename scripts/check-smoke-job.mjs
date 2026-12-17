import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import test from "node:test";

const idle = "setInterval(() => {}, 1000)";
const app = `
  const { spawn } = require("node:child_process");
  const fs = require("node:fs");
  const child = spawn(process.execPath, ["-e", ${JSON.stringify(idle)}], { stdio: "ignore" });
  fs.writeFileSync(process.env.PIDS, JSON.stringify([process.pid, child.pid]));
  if (process.env.APP_EXITS === "1") process.exit(0);
`;
const owner = `
  const child = require("node:child_process").spawn(process.env.SUPERVISOR,
    [process.execPath, "-e", ${JSON.stringify(app)}], { stdio: ["pipe", "ignore", "inherit"] });
  child.on("exit", code => process.exit(code ?? 1));
`;

async function until(check) {
  for (let i = 0; i < 200; i++) {
    const value = await check();
    if (value) return value;
    await delay(50);
  }
  assert.fail("Timed out waiting for smoke process lifecycle");
}
function alive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    if (e.code === "ESRCH") return false;
    throw e;
  }
}

for (const first of ["app", "runner"]) {
  test(
    first + " exits first without leaving descendants or stopping an unrelated process",
    { skip: process.platform !== "win32" },
    async () => {
      const dir = await mkdtemp(join(tmpdir(), "smoke-job-test-"));
      const pids = join(dir, "pids.json");
      const supervisor =
        process.env.SMOKE_JOB_RUNNER || resolve("src-tauri/target/debug/examples/smoke_job.exe");
      const control = spawn(process.execPath, ["-e", idle], { stdio: "ignore" });
      const runner = spawn(process.execPath, ["-e", owner], {
        stdio: ["ignore", "ignore", "inherit"],
        env: { ...process.env, PIDS: pids, SUPERVISOR: supervisor, APP_EXITS: first === "app" ? "1" : "0" },
      });
      try {
        const owned = await until(async () => {
          try {
            return JSON.parse(await readFile(pids, "utf8"));
          } catch {
            return false;
          }
        });
        if (first === "runner") {
          assert.ok(owned.every(alive));
          runner.kill();
        }
        await until(() => !alive(runner.pid) && owned.every((pid) => !alive(pid)));
        assert.ok(alive(control.pid));
      } finally {
        runner.kill();
        control.kill();
        await rm(dir, { recursive: true, force: true, maxRetries: 5 });
      }
    },
  );
}

import { expect, it, vi } from "vitest";
import { createCommandQueue } from "./command-queue";
import type { Action } from "./status-store";

function pending() {
  let release!: () => void;
  const promise = new Promise<void>((resolve) => {
    release = resolve;
  });
  return { promise, release };
}

it("rejects duplicate clicks in the same frame while other providers run independently", async () => {
  const { run, isRunning } = createCommandQueue(vi.fn());
  const wait = pending();
  const first = run("refresh:codex", () => wait.promise);
  const duplicate = vi.fn(async () => {});
  expect(isRunning("refresh:codex")).toBe(true);
  expect(await run("refresh:codex", duplicate)).toBe(false);
  expect(duplicate).not.toHaveBeenCalled();
  expect(await run("refresh:agy", async () => {})).toBe(true);
  wait.release();
  expect(await first).toBe(true);
  expect(isRunning("refresh:codex")).toBe(false);
});

it("preserves other fields while applying only the latest queued setting for each field", async () => {
  const actions: Action[] = [];
  const { run, setting } = createCommandQueue((action) => actions.push(action));
  const wait = pending();
  const first = run("options:agy", () => wait.promise);
  const values: string[] = [];
  const save = (value: string) => async () => {
    values.push(value);
  };
  setting("options:agy", save("polling off"), "polling");
  setting("options:agy", save("muted"), "mute");
  setting("options:agy", save("polling on"), "polling");
  expect(values).toEqual([]);
  wait.release();
  expect(await first).toBe(true);
  expect(values).toEqual(["polling on", "muted"]);
  expect(actions.map((action) => action.type)).toEqual(["start", "done", "start", "done", "start", "done"]);
});

it("delivers the latest setting and clears the lock even after the first command fails", async () => {
  const actions: Action[] = [];
  const { run, setting, isRunning } = createCommandQueue((action) => actions.push(action));
  const failed = run("theme", async () => {
    throw Error("fixture");
  });
  const latest = vi.fn(async () => {});
  setting("theme", latest);
  expect(await failed).toBe(false);
  expect(latest).toHaveBeenCalledOnce();
  expect(actions.map((action) => action.type)).toEqual(["start", "fail", "start", "done"]);
  expect(isRunning("theme")).toBe(false);
});

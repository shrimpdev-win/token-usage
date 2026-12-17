import { captureError } from "./i18n";
import type { Action } from "./status-store";
import type { StatusData } from "./types";

type Task = () => Promise<StatusData | void>;
export type CommandQueue = ReturnType<typeof createCommandQueue>;

/** Keep writes to the same native resource ordered, without blocking unrelated services.
 * A queued setting keeps the latest choice per field. Button presses are never replayed. */
export function createCommandQueue(dispatch: (action: Action) => void) {
  let sequence = 0;
  const active = new Map<string, Map<string, Task>>();

  async function run(key: string, task: Task, field?: string) {
    const existing = active.get(key);
    if (existing) {
      if (field) existing.set(field, task);
      return false;
    }
    const deferred = new Map<string, Task>();
    active.set(key, deferred);
    let next: Task | undefined = task;
    let succeeded = true;
    try {
      while (next) {
        const requestId = ++sequence;
        dispatch({ type: "start", key, requestId });
        try {
          const result = await next();
          dispatch({ type: "done", key, requestId, data: result || undefined });
        } catch (error) {
          succeeded = false;
          dispatch({ type: "fail", key, requestId, error: captureError(error) });
        }
        const entry = deferred.entries().next().value;
        next = entry?.[1];
        if (entry) deferred.delete(entry[0]);
      }
      return succeeded;
    } finally {
      active.delete(key);
    }
  }

  return {
    run,
    isRunning: (key: string) => active.has(key),
    setting: (key: string, task: Task, field = key) => void run(key, task, field),
  };
}

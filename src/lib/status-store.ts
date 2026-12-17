import { errorText, type ErrorDetail } from "@/lib/i18n";
// UI state: the latest status snapshot plus the state of each user command.
//
// Status pushes (every refresh) and command results are separate: a push never clears a
// command's progress or error, and an older snapshot never replaces a newer one.
import type { StatusData } from "./types";

export interface CommandState {
  requestId: number;
  pending: boolean;
  error: ErrorDetail | null;
  /** When the last failure happened (ms), so the notification center can order by recency. */
  failedAt?: number;
}

export interface StoreState {
  data: StatusData;
  commands: Record<string, CommandState>;
}

export type Action =
  | { type: "push"; data: StatusData }
  | { type: "start"; key: string; requestId: number }
  | { type: "done"; key: string; requestId: number; data?: StatusData }
  | { type: "fail"; key: string; requestId: number; error: ErrorDetail; at?: number }
  | { type: "dismiss"; key: string }
  | { type: "restoreFailure"; key: string; failure: CommandState };

function newer(current: StatusData, next: StatusData): StatusData {
  return next.revision >= current.revision ? next : current;
}

export function reduce(state: StoreState, action: Action): StoreState {
  switch (action.type) {
    case "push":
      return { ...state, data: newer(state.data, action.data) };
    case "start":
      return {
        ...state,
        commands: {
          ...state.commands,
          [action.key]: { requestId: action.requestId, pending: true, error: null },
        },
      };
    case "done":
      if (state.commands[action.key]?.requestId !== action.requestId) return state;
      return {
        data: action.data ? newer(state.data, action.data) : state.data,
        commands: {
          ...state.commands,
          [action.key]: { requestId: action.requestId, pending: false, error: null },
        },
      };
    case "fail":
      if (state.commands[action.key]?.requestId !== action.requestId) return state;
      return {
        ...state,
        commands: {
          ...state.commands,
          [action.key]: {
            requestId: action.requestId,
            pending: false,
            error: action.error,
            failedAt: action.at ?? Date.now(),
          },
        },
      };
    case "dismiss": {
      if (state.commands[action.key]?.pending) return state;
      const commands = { ...state.commands };
      delete commands[action.key];
      return { ...state, commands };
    }
    case "restoreFailure":
      return state.commands[action.key] || !action.failure.error
        ? state
        : {
            ...state,
            commands: { ...state.commands, [action.key]: action.failure },
          };
  }
}

export function isPending(state: StoreState, key: string): boolean {
  return state.commands[key]?.pending ?? false;
}

/** Command errors, newest key order, for display. */
export function commandErrors(state: StoreState): { key: string; error: string }[] {
  return commandFailures(state).map(({ key, error }) => ({ key, error }));
}

/** Command errors with the time they failed (ms), for the notification center. */
export function commandFailures(state: StoreState): { key: string; error: string; at: number }[] {
  return Object.entries(state.commands).flatMap(([key, c]) =>
    c.error ? [{ key, error: errorText(c.error), at: c.failedAt ?? 0 }] : [],
  );
}

/** The error of one command, or null. */
export function commandError(state: StoreState, key: string): string | null {
  const detail = state.commands[key]?.error;
  return detail ? errorText(detail) : null;
}

/**
 * The snapshot is old: no push for max(2 x refresh interval, 120 s), the same rule the
 * native side uses for per-window freshness. Signals a stalled poll loop or a sleeping PC.
 */
export function isStale(data: StatusData, now: number): boolean {
  if (data.settings.intervalSecs === 0) return false;
  const at = Date.parse(data.generatedAt);
  if (!Number.isFinite(at)) return true;
  return now - at > Math.max(data.settings.intervalSecs * 2_000, 120_000);
}

import type { StatusData } from "./types";

type Guard = (v: unknown) => boolean;
const object = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v);
const string: Guard = (v) => typeof v === "string";
const number: Guard = (v) => typeof v === "number" && Number.isFinite(v);
const bool: Guard = (v) => typeof v === "boolean";
const optional =
  (test: Guard): Guard =>
  (v) =>
    v === undefined || test(v);
const nullable =
  (test: Guard): Guard =>
  (v) =>
    v === null || test(v);
const list =
  (test: Guard): Guard =>
  (v) =>
    Array.isArray(v) && v.every(test);
const oneOf =
  (...values: string[]): Guard =>
  (v) =>
    typeof v === "string" && values.includes(v);
const fields =
  (shape: Record<string, Guard>): Guard =>
  (v) =>
    object(v) && Object.entries(shape).every(([k, test]) => test(v[k]));
const textOrNull = nullable(string);
const pct: Guard = (v) => typeof v === "number" && Number.isFinite(v) && v >= 0 && v <= 100;
const counter: Guard = (v) => typeof v === "number" && Number.isSafeInteger(v) && v >= 0;

const windowFields = {
  id: string,
  legacyIds: optional(list(string)),
  label: string,
  utilization: pct,
  resetsAt: textOrNull,
  cycleEnd: optional(textOrNull),
  windowMinutes: nullable(number),
  observedAt: optional(textOrNull),
  origin: optional(oneOf("api", "cli")),
};
const window = fields({
  ...windowFields,
  source: oneOf("live", "local"),
  freshness: oneOf("fresh", "stale", "expired"),
});
const account = fields({
  alias: optional(textOrNull),
  id: string,
  email: textOrNull,
  plan: textOrNull,
  organization: textOrNull,
  maskedId: textOrNull,
  current: bool,
  savedAt: textOrNull,
  windows: list(window),
  checkedAt: textOrNull,
  storageState: oneOf("ok", "unreadable"),
  storageError: optional(string),
  checkError: optional(nullable(oneOf("expired", "rate_limited", "failed"))),
});
const providerId = oneOf("claude", "codex", "agy");
const provider = fields({
  checkingSavedAccounts: optional(bool),
  resetAlertsPaused: optional(bool),
  cliRunning: optional(bool),
  pollingEnabled: optional(bool),
  alertsMuted: optional(bool),
  hidden: optional(bool),
  customHomes: optional(list(string)),
  provider: oneOf("claude", "codex", "agy"),
  label: string,
  installed: bool,
  authenticated: bool,
  activeAccountId: textOrNull,
  commandSource: optional(fields({ home: textOrNull, activeAccountId: textOrNull })),
  issueIds: optional(fields({ auth: textOrNull, fetch: textOrNull, storage: textOrNull })),
  accountActions: optional(fields({ save: bool, switch: bool, remove: bool, reason: textOrNull })),
  authState: oneOf("ok", "missing", "unreadable", "unidentified", "ephemeral"),
  authError: textOrNull,
  account: nullable(
    fields({
      email: optional(string),
      plan: optional(string),
      organization: optional(string),
      tier: optional(string),
    }),
  ),
  windows: list(window),
  accounts: list(account),
  fetchState: oneOf("idle", "loading", "backoff"),
  lastAttemptAt: textOrNull,
  lastSuccessAt: textOrNull,
  retryAt: textOrNull,
  error: nullable(fields({ code: string, message: string, retryable: bool, retryAfter: nullable(number) })),
  storageError: textOrNull,
  recoveryPending: bool,
  home: textOrNull,
  pinnedHome: optional(textOrNull),
  homes: list(fields({ id: string, path: string, masked: string, pinned: bool, active: bool })),
  taskbar: bool,
  taskbarWindow: textOrNull,
  taskbarWindowMissing: bool,
});
const interval: Guard = (v) => typeof v === "number" && [0, 60, 120, 300, 900, 1800, 3600].includes(v);
const status = fields({
  windowPinned: optional(bool),
  monitors: optional(list(fields({ index: counter, name: string, primary: bool }))),
  lastRefreshResult: optional(nullable(fields({ attempted: counter, skippedReason: textOrNull }))),
  updateInfo: optional(
    nullable(
      fields({
        current: string,
        latest: textOrNull,
        url: textOrNull,
        checkedAt: textOrNull,
        available: bool,
        error: textOrNull,
      }),
    ),
  ),
  revision: counter,
  generatedAt: (v) => typeof v === "string" && Number.isFinite(Date.parse(v)),
  accountSavingLeftover: optional(nullable(counter)),
  appVersion: (v) => v === undefined || (typeof v === "string" && v.length > 0),
  locale: oneOf("en", "ko", "zh", "ja"),
  settings: fields({
    onboardingCompleted: optional(bool),
    displayMetric: optional(oneOf("remaining", "used")),
    theme: optional(oneOf("system", "light", "dark")),
    warnPercent: optional(pct),
    criticalPercent: optional(pct),
    allowAgyCli: optional(bool),
    globalShortcut: optional(textOrNull),
    hiddenProviders: optional(list(providerId)),
    pollingDisabled: optional(list(providerId)),
    mutedAlerts: optional(list(providerId)),
    overlayMonitor: optional(nullable(counter)),
    accountAliases: optional((v) => object(v) && Object.values(v).every(string)),
    resetAlerts: bool,
    overlayOpacity: (v) => typeof v === "number" && [100, 85, 70, 55].includes(v),
    intervalSecs: interval,
    notifications: bool,
    readoutMode: oneOf("overlay", "taskbar", "off"),
    language: oneOf("system", "en", "ko", "zh", "ja"),
    autostart: bool,
    accountSaving: bool,
  }),
  notificationErrorId: optional(textOrNull),
  widget: fields({
    code: string,
    message: string,
    surface: optional(oneOf("taskbar", "overlay", "none")),
    reason: optional(textOrNull),
  }),
  notificationError: textOrNull,
  notices: list(fields({ id: optional(counter), level: oneOf("info", "error"), message: string })),
  providers: list(provider),
});

export const isStatus = (v: unknown): v is StatusData =>
  object(v) &&
  object(v.settings) &&
  status(v) &&
  (v.language === undefined || v.language === v.settings.language) &&
  (v.readoutMode === undefined || v.readoutMode === v.settings.readoutMode) &&
  (v.intervalSecs === undefined || v.intervalSecs === v.settings.intervalSecs) &&
  (v.accountSaving === undefined || v.accountSaving === v.settings.accountSaving);

function storedTime(value: unknown) {
  if (typeof value === "string") return value;
  if (typeof value !== "number" || !Number.isSafeInteger(value)) return null;
  const time = new Date(value < 1e12 ? value * 1000 : value);
  return Number.isFinite(time.getTime()) ? time.toISOString() : null;
}

function storedWindow(w: unknown) {
  if (!object(w)) return w;
  return {
    ...w,
    legacyIds: Array.isArray(w.legacyIds) ? w.legacyIds.filter((id) => typeof id === "string") : undefined,
    source: w.source === "live" || w.source === "local" ? w.source : "local",
    freshness:
      w.freshness === "fresh" || w.freshness === "stale" || w.freshness === "expired" ? w.freshness : "stale",
    windowMinutes:
      typeof w.windowMinutes === "number" && Number.isFinite(w.windowMinutes) ? w.windowMinutes : null,
    origin: w.origin === "api" || w.origin === "cli" ? w.origin : undefined,
    resetsAt: storedTime(w.resetsAt),
    cycleEnd: storedTime(w.cycleEnd),
    observedAt: storedTime(w.observedAt),
  };
}

/** Earlier native versions send saved history before display freshness is added. */
export function decodeStatus(v: unknown): StatusData | null {
  if (!object(v) || !object(v.settings) || !Array.isArray(v.providers)) return null;
  const { intervalSecs, accountSaving, language, readoutMode, ...rest } = v;
  const { widget, ...nested } = v.settings;
  const legacyWidget = typeof widget === "boolean";
  const settings = {
    resetAlerts: false,
    overlayOpacity: 100,
    intervalSecs,
    accountSaving,
    language,
    readoutMode,
    ...nested,
  };
  if (
    (intervalSecs !== undefined && intervalSecs !== settings.intervalSecs) ||
    (readoutMode !== undefined && readoutMode !== settings.readoutMode) ||
    (language !== undefined && language !== settings.language) ||
    (accountSaving !== undefined && accountSaving !== settings.accountSaving)
  )
    return null;
  // Before locale and mode were published, native messages were Korean.
  const legacy = legacyWidget && settings.language === undefined && settings.readoutMode === undefined;
  if (legacyWidget && settings.readoutMode === undefined) settings.readoutMode = widget ? "taskbar" : "off";
  if (legacy) {
    settings.language = "system";
    if (counter(settings.intervalSecs) && settings.intervalSecs !== 0 && !interval(settings.intervalSecs))
      settings.intervalSecs = 300;
  }
  const canonical = { ...rest, locale: legacy && rest.locale === undefined ? "ko" : rest.locale, settings };
  if (isStatus(canonical)) return canonical;
  const normalized = {
    ...canonical,
    providers: v.providers.map((p) => {
      if (!object(p) || !Array.isArray(p.accounts)) return p;
      return {
        ...p,
        windows: Array.isArray(p.windows)
          ? p.windows.map((w) => (object(w) && w.source === "local" ? storedWindow(w) : w))
          : p.windows,
        accounts: p.accounts.map((a) => {
          if (!object(a) || !Array.isArray(a.windows)) return a;
          return { ...a, windows: a.windows.map(storedWindow) };
        }),
      };
    }),
  };
  return isStatus(normalized) ? normalized : null;
}

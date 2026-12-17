import type { Language, Locale } from "./i18n";

// Native Rust command response contract used by the desktop UI.
// Kept in step with src-tauri/src/backend.rs (see the status contract test).

export type Provider = "claude" | "codex" | "agy";

/** fresh: current. stale: old/failed/disk reading. expired: reset passed. */
export type Freshness = "fresh" | "stale" | "expired";

export interface UsageWindow {
  id: string;
  legacyIds?: string[];
  label: string;
  /** 0-100 */
  utilization: number;
  resetsAt: string | null;
  /** Absolute reset from the provider, never a relative countdown estimate. */
  cycleEnd?: string | null;
  windowMinutes: number | null;
  /** "local" = last reading saved on disk, not re-checked this run. */
  source: "live" | "local";
  freshness: Freshness;
  /** Original observation time; absent only in older saved records. Cache reuse preserves it. */
  observedAt?: string | null;
  origin?: "api" | "cli";
}

export interface ProviderAccount {
  email?: string;
  plan?: string;
  organization?: string;
  tier?: string;
}

/** Saved login snapshot. Credentials stay in the native process. */
export interface SavedAccount {
  alias?: string | null;
  /** Failure of the most recent explicit lookup of this saved login. */
  checkError?: "expired" | "rate_limited" | "failed" | null;
  id: string;
  email: string | null;
  plan: string | null;
  organization: string | null;
  /** Short non-secret id that tells same-email accounts apart. */
  maskedId: string | null;
  current: boolean;
  savedAt: string | null;
  /** Last known limits, recorded while this account was active. */
  windows: UsageWindow[];
  checkedAt: string | null;
  storageState: "ok" | "unreadable";
  storageError?: string;
}

export interface ProviderError {
  code: string;
  message: string;
  retryable: boolean;
  retryAfter: number | null;
}

export interface ExpectedLogin {
  home: string | null;
  activeAccountId: string | null;
}

export interface CliHome {
  id: string;
  path: string;
  masked: string;
  active: boolean;
  pinned: boolean;
}

export interface ProviderStatus extends ProviderOptions {
  checkingSavedAccounts?: boolean;
  resetAlertsPaused?: boolean;
  cliRunning?: boolean;
  customHomes?: string[];
  /** Locally derived notification keys, added after decoding IPC. */
  issueAccount?: string | null;
  issueHome?: string | null;
  /** Native cause identities remain stable when a status is translated. */
  issueIds?: { auth: string | null; fetch: string | null; storage: string | null };
  provider: Provider;
  label: string;
  /** CLI data folder exists on this PC. */
  installed: boolean;
  /** A readable login is present. */
  authenticated: boolean;
  /** ok | missing (logged out) | unreadable (corrupt / being written) | unidentified */
  authState: "ok" | "missing" | "unreadable" | "unidentified" | "ephemeral";
  authError: string | null;
  /** Account to which the displayed quota can be attributed. */
  activeAccountId: string | null;
  /** Local CLI identity used to confirm account changes, including while quota verification is pending. */
  commandSource?: ExpectedLogin;
  accountActions?: { save: boolean; switch: boolean; remove: boolean; reason: string | null };
  account: ProviderAccount | null;
  windows: UsageWindow[];
  fetchState: "idle" | "loading" | "backoff";
  lastAttemptAt: string | null;
  lastSuccessAt: string | null;
  retryAt: string | null;
  error: ProviderError | null;
  storageError: string | null;
  /** A switch did not finish; its original login can be restored. */
  recoveryPending: boolean;
  home: string | null;
  homes: CliHome[];
  pinnedHome?: string | null;
  accounts: SavedAccount[];
  /** Shown in the taskbar readout. */
  taskbar: boolean;
  /** Window id the taskbar shows; null = the lowest remaining. */
  taskbarWindow: string | null;
  /** The saved choice no longer exists; the lowest is shown instead. */
  taskbarWindowMissing: boolean;
}

export interface Notice {
  id?: number;
  level: "info" | "error";
  message: string;
}

export type ReadoutMode = "overlay" | "taskbar" | "off";

export type OverlayOpacity = 100 | 85 | 70 | 55;

export type DisplayMetric = "remaining" | "used";
export type ThemeMode = "system" | "light" | "dark";
export interface ProviderOptions {
  hidden?: boolean;
  pollingEnabled?: boolean;
  alertsMuted?: boolean;
}
export interface OnboardingOptions {
  notifications: boolean;
  resetAlerts: boolean;
  accountSaving: boolean;
  allowAgyCli: boolean;
  intervalSecs: number;
  /** Services left unselected at first run; omitted keeps the stored choice. */
  hiddenProviders?: Provider[];
}
export interface AppSettings {
  onboardingCompleted?: boolean;
  displayMetric?: DisplayMetric;
  theme?: ThemeMode;
  warnPercent?: number;
  criticalPercent?: number;
  allowAgyCli?: boolean;
  globalShortcut?: string | null;
  hiddenProviders?: Provider[];
  pollingDisabled?: Provider[];
  mutedAlerts?: Provider[];
  overlayMonitor?: number | null;
  accountAliases?: Record<string, string>;
  resetAlerts: boolean;
  overlayOpacity: OverlayOpacity;
  intervalSecs: number;
  notifications: boolean;
  language: Language;
  readoutMode: ReadoutMode;
  autostart: boolean;
  accountSaving: boolean;
}

export interface UpdateInfo {
  current: string;
  latest: string | null;
  url: string | null;
  checkedAt: string | null;
  available: boolean;
  error: string | null;
}
export interface MonitorInfo {
  index: number;
  name: string;
  primary: boolean;
}
export interface StatusData {
  updateInfo?: UpdateInfo | null;
  monitors?: MonitorInfo[];
  windowPinned?: boolean;
  lastRefreshResult?: { attempted: number; skippedReason: string | null } | null;
  appVersion?: string;
  locale: Locale;
  /** Increases with every snapshot; older ones are ignored. */
  revision: number;
  generatedAt: string;
  settings: AppSettings;
  widget: { code: string; message: string; surface?: "taskbar" | "overlay" | "none"; reason?: string | null };
  notificationError: string | null;
  notificationErrorId?: string | null;
  notices: Notice[];
  /** null when the number of remaining saved logins is unknown. */
  accountSavingLeftover?: number | null;
  providers: ProviderStatus[];
}

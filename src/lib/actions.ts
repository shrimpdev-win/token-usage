// Contract between the Fluent shell (dashboard.tsx) and its screens.
import type { Language } from "./i18n";
import type {
  ExpectedLogin,
  Provider,
  ProviderOptions,
  DisplayMetric,
  ThemeMode,
  OverlayOpacity,
  ReadoutMode,
} from "./types";

/** Which screen the flyout shows. */
export type Route =
  | { name: "home" }
  | { name: "provider"; provider: Provider; section?: "accounts" }
  | { name: "settings" }
  | { name: "alerts" };

/**
 * Every user command, keyed for progress/error tracking: `switch:claude`, `remove:codex`,
 * `recover:agy`, `taskbar:<p>`, `window:<p>`, `pin:<p>`, `refresh`, `saving`, `notices`.
 */
export interface AppActions {
  refreshing?: boolean;
  refreshingFor?: (provider?: Provider) => boolean;
  pending: (key: string) => boolean;
  /** Last failure of a command key, or null. */
  error: (key: string) => string | null;
  dismiss: (key: string) => void;
  refresh: (provider?: Provider) => void;
  checkSavedAccounts: (provider: Provider) => void;
  discardRecovery: (provider: Provider) => void;
  setAccountAlias: (provider: Provider, id: string, alias: string | null) => Promise<boolean>;
  setProviderOptions: (provider: Provider, options: ProviderOptions) => void;
  addCustomHome: (provider: Provider, path?: string) => void;
  removeCustomHome: (provider: Provider, path: string) => void;
  openLoginTerminal: (provider: Provider) => void;
  switchTo: (provider: Provider, id: string, expected: ExpectedLogin) => void;
  /** Asks for confirmation itself. */
  remove: (provider: Provider, id: string, name: string, expected: ExpectedLogin) => void;
  recover: (provider: Provider) => void;
  setTaskbar: (provider: Provider, visible: boolean) => void;
  setTaskbarWindow: (provider: Provider, window: string | null) => void;
  setHomePin: (provider: Provider, home: string | null) => void;
  /** Turning it off asks for confirmation itself. */
  setSaving: (enabled: boolean) => void;
  navigate: (route: Route) => void;
}

export interface SettingsActions {
  pending: (key: string) => boolean;
  error?: (key: string) => string | null;
  dismiss?: (key: string) => void;
  setResetAlerts: (enabled: boolean) => void;
  setOverlayOpacity: (percent: OverlayOpacity) => void;
  resetOverlayPosition: () => Promise<boolean> | void;
  setLanguage: (language: Language) => void;
  setInterval: (secs: number) => void;
  setAutostart: (enabled: boolean) => void;
  setNotifications: (enabled: boolean) => void;
  testNotification: () => void;
  setReadoutMode: (mode: ReadoutMode) => void;
  setSaving: (enabled: boolean) => void;
  setDisplayMetric?: (metric: DisplayMetric) => void;
  setTheme?: (theme: ThemeMode) => void;
  setAlertThresholds?: (warn: number, critical: number) => void;
  setAllowAgyCli?: (enabled: boolean) => void;
  setProviderOptions?: (provider: Provider, options: ProviderOptions) => void;
  setGlobalShortcut?: (shortcut: string | null) => void;
  setOverlayMonitor?: (monitor: number | null) => void;
  checkForUpdates?: () => void;
  clearLeftoverAccounts?: () => void;
  quitApp?: () => void;
}

/** Native account mutations share one lock per provider. */
export function accountChangePending(pending: AppActions["pending"], provider: Provider) {
  return ["switch", "remove", "pin", "recover", "discard", "alias", "folder", "checkSaved"].some((command) =>
    pending(`${command}:${provider}`),
  );
}

export function isRoute(value: unknown): value is Route {
  if (!value || typeof value !== "object" || !("name" in value)) return false;
  if (value.name === "provider")
    return "provider" in value && ["claude", "codex", "agy"].some((p) => p === value.provider);
  return value.name === "home" || value.name === "settings" || value.name === "alerts";
}

import { FlyoutError, type Language } from "@/lib/i18n";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { prepareStatus } from "./alert-storage";
import { decodeStatus } from "./status-contract";
export { isStatus } from "./status-contract";
import type {
  DisplayMetric,
  ExpectedLogin,
  OnboardingOptions,
  ProviderOptions,
  ThemeMode,
  OverlayOpacity,
  Provider,
  ReadoutMode,
  StatusData,
} from "./types";

export const setLanguage = (language: Language) => call("set_language", { language });

async function call(command: string, args: Record<string, unknown> = {}): Promise<StatusData> {
  if (!isTauri()) throw new FlyoutError("desktopRequired");
  const result = decodeStatus(await invoke<unknown>(command, args));
  if (!result) throw new FlyoutError("invalidResponse");
  return prepareStatus(result);
}

/** A lost IPC reply must never leave refresh or startup disabled. The native job is
 * independent: a late status push is still accepted by revision. Do not time out writes. */
async function readStatus(
  command: "get_status" | "check_saved_accounts",
  args: Record<string, unknown>,
): Promise<StatusData> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      call(command, args),
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new FlyoutError("refreshTimedOut")), 30_000);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}
export const getStatus = (force = false, provider?: Provider) => readStatus("get_status", { force, provider });
// This command acknowledges the start. The batch itself may take longer and
// reports completion independently through checkingSavedAccounts.
export const checkSavedAccounts = (provider: Provider) => readStatus("check_saved_accounts", { provider });
export const switchAccount = (provider: Provider, id: string, expected: ExpectedLogin) =>
  call("switch_account", { provider, id, expected });
export const recoverSwitch = (provider: Provider) => call("recover_switch", { provider });
export const removeAccount = (provider: Provider, id: string, expected: ExpectedLogin) =>
  call("remove_account", { provider, id, expected });
/** Turning it off deletes every saved login. */
export const setAccountSaving = (enabled: boolean) => call("set_account_saving", { enabled });
export const setTaskbar = (provider: Provider, visible: boolean) => call("set_taskbar", { provider, visible });
/** `window` null = follow the lowest remaining window. */
export const setTaskbarWindow = (provider: Provider, window: string | null) =>
  call("set_taskbar_window", { provider, window });
/** A null home delegates folder selection to the native provider. */
export const setHomePin = (provider: Provider, home: string | null) => call("set_home_pin", { provider, home });
export const setIntervalSecs = (secs: number) => call("set_interval", { secs });
export const setAutostart = (enabled: boolean) => call("set_autostart", { enabled });
export const setOverlayOpacity = (percent: OverlayOpacity) => call("set_overlay_opacity", { percent });
export const resetOverlayPosition = () => call("reset_overlay_position");
export const setResetAlerts = (enabled: boolean) => call("set_reset_alerts", { enabled });
export const setNotifications = (enabled: boolean) => call("set_notifications", { enabled });
export const testNotification = () => call("test_notification");
export const setReadoutMode = (mode: ReadoutMode) => call("set_readout_mode", { mode });
export const dismissNotices = (ids: number[]) => call("dismiss_notices", { ids });

export const discardRecovery = (provider: Provider) => call("discard_recovery", { provider });
export const completeOnboarding = (options: OnboardingOptions) => call("complete_onboarding", { ...options });
export const setDisplayMetric = (metric: DisplayMetric) => call("set_display_metric", { metric });
export const setTheme = (theme: ThemeMode) => call("set_theme", { theme });
export const setAlertThresholds = (warnPercent: number, criticalPercent: number) =>
  call("set_alert_thresholds", { warnPercent, criticalPercent });
export const setAllowAgyCli = (enabled: boolean) => call("set_allow_agy_cli", { enabled });
export const setProviderOptions = (provider: Provider, options: ProviderOptions) =>
  call("set_provider_options", { provider, ...options });
export const setAccountAlias = (provider: Provider, id: string, alias: string | null) =>
  call("set_account_alias", { provider, id, alias });
export const addCustomHome = (provider: Provider, path?: string) => call("add_custom_home", { provider, path });
export const removeCustomHome = (provider: Provider, path: string) =>
  call("remove_custom_home", { provider, path });
export const setGlobalShortcut = (shortcut: string | null) => call("set_global_shortcut", { shortcut });
export const setOverlayMonitor = (monitor: number | null) => call("set_overlay_monitor", { monitor });
export const setWindowPinned = (pinned: boolean) => call("set_window_pinned", { pinned });
export const checkForUpdates = () => call("check_for_updates");
export const clearLeftoverAccounts = () => call("clear_leftover_accounts");

function nativeAction(command: string, args: Record<string, unknown> = {}): Promise<void> {
  if (!isTauri()) return Promise.reject(new FlyoutError("desktopRequired"));
  return invoke<void>(command, args);
}
export const setDialogOpen = (open: boolean) => nativeAction("set_dialog_open", { open });
export const openLoginTerminal = (provider: Provider) => nativeAction("open_login_terminal", { provider });
export const quitApp = () => nativeAction("quit_app");
export const hideWindow = () => nativeAction("hide_window");

/** Masked diagnostics text (no tokens, emails masked). */
export function getDiagnostics(): Promise<string> {
  if (!isTauri()) return Promise.reject(new FlyoutError("desktopRequired"));
  return invoke<string>("get_diagnostics");
}

function defaultStatusSubscription(handler: (s: StatusData) => void, handlerInvalid: () => void) {
  return listen<unknown>("status", (event) => {
    const data = decodeStatus(event.payload);
    if (data) void prepareStatus(data).then(handler, handlerInvalid);
    else handlerInvalid();
  });
}

/** Register before reading. A late initial snapshot is merged by revision with pushes. */
export function watchStatus(
  receive: (data: StatusData) => void,
  failed: (reason: unknown) => void,
  subscribe = defaultStatusSubscription,
  read = getStatus,
): () => void {
  let active = true;
  let off: (() => void | Promise<void>) | undefined;
  let revision = -1;
  const accept = (data: StatusData) => {
    if (active && data.revision >= revision) {
      revision = data.revision;
      receive(data);
    }
  };
  const stop = () => {
    if (off)
      void Promise.resolve()
        .then(off)
        .catch(() => {});
  };
  void (async () => {
    try {
      if (subscribe === defaultStatusSubscription && !isTauri()) throw new FlyoutError("desktopRequired");
      off = await subscribe(accept, () => {
        if (active) failed(new FlyoutError("invalidStatus"));
      });
    } catch (e) {
      if (active) failed(e);
      return;
    }
    if (!active) {
      stop();
      return;
    }
    try {
      accept(await read(false));
    } catch (e) {
      if (active && revision < 0) failed(e);
    }
  })();
  return () => {
    active = false;
    stop();
  };
}

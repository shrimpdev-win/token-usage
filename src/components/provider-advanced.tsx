import { useEffect, useState } from "react";
import type { AppActions } from "@/lib/actions";
import { tr } from "@/lib/i18n";
import type { AppSettings, ProviderStatus } from "@/lib/types";
import { missingPin } from "@/lib/view";
import { resolveWindowId } from "@/lib/window-id";
import { Button, Icons, SettingRow, Spinner, Switch } from "./controls";

/** Show the leaf first, retaining one parent to distinguish similar CLI homes. */
export function folderLabel(masked: string) {
  const parts = masked
    .replace(/^\\\\\?\\/, "")
    .split(/[\\/]+/)
    .filter(Boolean);
  const leaf = parts.at(-1) ?? masked;
  return parts.length > 1 ? leaf + " (…\\" + parts.at(-2) + ")" : leaf;
}

export function maskedPath(path: string) {
  return path.replace(/^\\\\\?\\/, "").replace(/^(?:[a-z]:)?[\\/]Users[\\/][^\\/]+/i, "~");
}

function SaveFeedback({ busy, failed }: { busy: boolean; failed: boolean }) {
  const [wasBusy, setWasBusy] = useState(busy);
  const [finished, setFinished] = useState(false);
  if (busy !== wasBusy) {
    setWasBusy(busy);
    setFinished(!busy && !failed);
  }
  useEffect(() => {
    if (!finished) return;
    const timer = setTimeout(() => setFinished(false), 2500);
    return () => clearTimeout(timer);
  }, [finished]);
  return (
    <span role="status" className="text-xs text-ink-3">
      {busy ? (
        <>
          <Spinner label={tr("saving")} /> {tr("saving")}
        </>
      ) : finished && !failed ? (
        "✓ " + tr("saved")
      ) : null}
    </span>
  );
}

export function ProviderAdvanced({
  status: s,
  settings,
  actions,
  accountBusy,
  taskbarFailed,
  folderFailed,
}: {
  status: ProviderStatus;
  settings?: AppSettings;
  actions: AppActions;
  accountBusy: boolean;
  taskbarFailed: boolean;
  folderFailed: boolean;
}) {
  const p = s.provider;
  const disconnected = missingPin(s);
  const hasTaskbar = s.authenticated || s.taskbarWindowMissing;
  if (!hasTaskbar && !s.installed && !disconnected) return null;
  const advancedOpen = disconnected || s.taskbarWindowMissing || taskbarFailed || folderFailed;
  const readoutOff = settings?.readoutMode === "off";
  const preferredId = s.taskbarWindow && resolveWindowId(s.taskbarWindow, s.windows);
  const pickedWindow = s.windows.find((w) => w.id === preferredId)?.id;
  const pinnedHome = s.homes.find((h) => h.pinned || h.id === s.pinnedHome);
  const chosenHome = pinnedHome ?? s.homes.find((h) => h.active);
  const homePath = disconnected
    ? maskedPath(s.pinnedHome ?? "")
    : (chosenHome?.masked ?? (s.home && maskedPath(s.home)));
  const pendingTaskbar = actions.pending(`taskbar:${p}`) || actions.pending(`window:${p}`);
  const pendingFolder = actions.pending(`pin:${p}`) || actions.pending(`folder:${p}`);
  const hasFolderChoice = s.homes.length > 1 || !!s.pinnedHome;
  return (
    <details className="card adv-details" open={advancedOpen}>
      <summary className="adv-summary">
        {tr("advancedSettings")}
        {Icons.chevronDown}
      </summary>
      <div className="adv-body">
        {hasTaskbar ? (
          <div className="adv-group">
            <p className="adv-label flex items-center justify-between gap-2">
              {tr("advancedWidget")}
              <SaveFeedback busy={pendingTaskbar} failed={taskbarFailed} />
            </p>
            <div>
              {readoutOff && (
                <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-xs text-ink-2">
                  <p>{tr("readoutDisabled")}</p>
                  <Button onClick={() => actions.navigate({ name: "settings" })}>{tr("openSettings")}</Button>
                </div>
              )}
              {s.authenticated ? (
                <SettingRow label={tr("showOnTaskbar")}>
                  <Switch
                    checked={s.taskbar}
                    disabled={readoutOff || actions.pending(`taskbar:${p}`)}
                    label={tr("providerOnTaskbar", s.label)}
                    onChange={(v) => actions.setTaskbar(p, v)}
                  />
                </SettingRow>
              ) : null}
              {s.taskbarWindowMissing ? (
                <div className="flex flex-col items-start gap-2 border-t border-border px-3 py-2 text-xs text-ink-2 first:border-t-0">
                  <p role="status">{tr("missingWindow")}</p>
                  <Button
                    disabled={readoutOff || actions.pending(`window:${p}`)}
                    onClick={() => actions.setTaskbarWindow(p, null)}
                  >
                    {tr("restoreAuto")}
                  </Button>
                </div>
              ) : null}
              {s.authenticated && s.taskbar && (s.windows.length > 1 || s.taskbarWindowMissing) ? (
                <SettingRow label={tr("displayLimit")} htmlFor={`taskbar-window-${p}`}>
                  <select
                    id={`taskbar-window-${p}`}
                    value={pickedWindow ?? ""}
                    title={s.windows.find((w) => w.id === pickedWindow)?.label ?? tr("mostUsed")}
                    disabled={readoutOff || actions.pending(`window:${p}`)}
                    onChange={(e) => actions.setTaskbarWindow(p, e.target.value || null)}
                  >
                    <option value="">{tr("mostUsed")}</option>
                    {s.windows.map((w) => (
                      <option key={w.id} value={w.id}>
                        {w.label}
                      </option>
                    ))}
                  </select>
                </SettingRow>
              ) : null}
            </div>
          </div>
        ) : null}
        {(s.installed || disconnected) && (
          <div className="adv-group flex flex-col items-stretch gap-2 px-3 pb-3 pt-2.5 text-xs">
            <label
              htmlFor={`cli-home-${p}`}
              className="flex items-center justify-between gap-2 text-xs font-semibold text-ink-3"
            >
              {tr(hasFolderChoice ? "dataFolder" : "chosenFolder")}
              <SaveFeedback busy={pendingFolder} failed={folderFailed} />
            </label>
            <select
              id={`cli-home-${p}`}
              value={pinnedHome?.id ?? s.pinnedHome ?? ""}
              title={pinnedHome?.masked ?? tr(disconnected ? "pinnedDisconnected" : "autoFolder")}
              disabled={accountBusy || pendingFolder}
              onChange={(e) => actions.setHomePin(p, e.target.value || null)}
            >
              <option value="">{tr("autoFolder")}</option>
              {disconnected && s.pinnedHome && <option value={s.pinnedHome}>{tr("pinnedDisconnected")}</option>}
              {s.homes.map((h) => (
                <option key={h.id} value={h.id}>
                  {folderLabel(h.masked)}
                </option>
              ))}
            </select>
            {homePath && <p className="copyable wrap-anywhere text-xs text-ink-3">{homePath}</p>}
            <div className="flex flex-wrap gap-1.5">
              <Button disabled={pendingFolder || accountBusy} onClick={() => actions.addCustomHome(p)}>
                {tr("addHomeFolder")}
              </Button>
              {(s.customHomes ?? []).map((path) => {
                const known = s.homes.find((h) => h.path.toLowerCase() === path.toLowerCase());
                return (
                  <Button
                    key={path}
                    variant="subtle"
                    disabled={pendingFolder || accountBusy}
                    onClick={() => actions.removeCustomHome(p, path)}
                  >
                    {tr("forgetHomeFolder", folderLabel(known?.masked ?? maskedPath(path)))}
                  </Button>
                );
              })}
            </div>
          </div>
        )}
        {s.installed && (
          <div className="adv-group">
            <p className="adv-label">{tr("advancedService")}</p>
            <div>
              <SettingRow label={tr("servicePolling")}>
                <Switch
                  label={tr("servicePolling")}
                  checked={s.pollingEnabled ?? !settings?.pollingDisabled?.includes(p)}
                  disabled={actions.pending(`options:${p}`)}
                  onChange={(pollingEnabled) => actions.setProviderOptions(p, { pollingEnabled })}
                />
              </SettingRow>
              <SettingRow label={tr("serviceMute")}>
                <Switch
                  label={tr("serviceMute")}
                  checked={s.alertsMuted ?? settings?.mutedAlerts?.includes(p) ?? false}
                  disabled={actions.pending(`options:${p}`)}
                  onChange={(alertsMuted) => actions.setProviderOptions(p, { alertsMuted })}
                />
              </SettingRow>
            </div>
          </div>
        )}
      </div>
    </details>
  );
}

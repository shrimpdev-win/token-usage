import { useEffect, useState, useSyncExternalStore, type ReactNode } from "react";
import {
  captureError,
  errorText,
  languages,
  messages,
  tr,
  type ErrorDetail,
  type Language,
  type MessageKey,
} from "@/lib/i18n";
import { WIDGET_PROBLEMS } from "@/lib/issues";
import { copyTextWithFallback } from "@/lib/clipboard";
import { getDiagnostics } from "@/lib/desktop";
import { fmtPct } from "@/lib/format";
import type { DisplayMetric, OverlayOpacity, ReadoutMode, StatusData, ThemeMode } from "@/lib/types";
import { Button, ContentDialog, IconButton, SectionHeader, Segmented, SettingRow, Switch } from "./controls";
import { BrandMark } from "./provider-logo";
import { createUndoWindow } from "./settings-undo";
import { IntervalSelect } from "./interval-select";

import type { SettingsActions } from "@/lib/actions";
export type { SettingsActions } from "@/lib/actions";

const languageUndo = createUndoWindow();
const positionUndo = createUndoWindow();

export interface FinishedFlash {
  key: string;
  seq: number;
}

export function nextFinishedState(
  seen: string,
  pending: (key: string) => boolean,
  error: ((key: string) => string | null) | undefined,
  prev: FinishedFlash | null,
): FinishedFlash | null {
  const ended = seen.split("|").filter((key) => key && !pending(key));
  const completed = ended.filter((key) => !error?.(key)).at(-1);
  if (completed) return { key: completed, seq: (prev?.seq ?? 0) + 1 };
  return prev && ended.includes(prev.key) ? null : prev;
}

/** Each field owns its timer, including two commands that complete in the same snapshot. */
function useJustFinished(command: string, actions: SettingsActions, persistent = false) {
  const pending = actions.pending(command);
  const [seen, setSeen] = useState(pending);
  const [finished, setFinished] = useState<FinishedFlash | null>(null);
  if (seen !== pending) {
    setSeen(pending);
    setFinished(pending ? null : nextFinishedState(command, actions.pending, actions.error, finished));
  }
  useEffect(() => {
    if (!finished || persistent) return;
    const timer = setTimeout(() => setFinished(null), 2500);
    return () => clearTimeout(timer);
  }, [finished, persistent]);
  return finished !== null && !pending && !actions.error?.(command);
}

function Feedback({ actions, command }: { actions: SettingsActions; command: string }) {
  const test = command === "testNotification";
  const finished = useJustFinished(command, actions, test);
  const error = actions.error?.(command);
  return (
    <>
      <span role="status" className="text-xs font-normal">
        {actions.pending(command)
          ? tr(test ? "requesting" : "saving")
          : error
            ? tr("failed")
            : finished
              ? "✓ " + tr(test ? "requested" : command === "overlayPosition" ? "resetApplied" : "saved")
              : null}
      </span>
      {error && actions.dismiss && (
        <IconButton label={tr("dismissSettingError")} onClick={() => actions.dismiss?.(command)}>
          ×
        </IconButton>
      )}
    </>
  );
}

function Section({ title, aside, children }: { title: string; aside?: string; children: ReactNode }) {
  return (
    <section aria-label={title} className="settings-section">
      <SectionHeader title={title} aside={aside} />
      <div className="card settings-group">{children}</div>
    </section>
  );
}

function ShortcutEditor({
  shortcut,
  save,
}: {
  shortcut: string | null;
  save?: SettingsActions["setGlobalShortcut"];
}) {
  const [draft, setDraft] = useState(shortcut ?? "");
  return (
    <form
      className="shortcut-editor"
      onSubmit={(event) => {
        event.preventDefault();
        save?.(draft.trim() || null);
      }}
    >
      <input
        id="global-shortcut"
        autoComplete="off"
        spellCheck={false}
        value={draft}
        placeholder="Ctrl+Alt+U"
        aria-describedby="global-shortcut-help"
        className="field"
        onChange={(event) => setDraft(event.target.value)}
      />
      <Button type="submit" disabled={draft.trim() === (shortcut ?? "")}>
        {tr("saveShortcut")}
      </Button>
    </form>
  );
}

function percentOptions(min: number, max: number) {
  return Array.from({ length: max - min + 1 }, (_, index) => (
    <option key={min + index} value={min + index}>
      {fmtPct(min + index)}
    </option>
  ));
}

type Confirm = "saving" | "leftovers";

export function SettingsPanel({ data, actions }: { data: StatusData; actions: SettingsActions }) {
  const s = data.settings;
  const [thresholdDraft, setThresholdDraft] = useState<[number, number] | null>(null);
  const [warn, critical]: [number, number] =
    actions.pending("thresholds") && thresholdDraft
      ? thresholdDraft
      : [s.warnPercent ?? 20, s.criticalPercent ?? 5];
  function setThresholds(warning: number, urgent: number) {
    setThresholdDraft([warning, urgent]);
    actions.setAlertThresholds?.(warning, urgent);
  }
  const [diagnostics, setDiagnostics] = useState<string | null>(null);
  const [copy, setCopy] = useState<{
    busy: boolean;
    ok: boolean;
    key: MessageKey;
    reason?: ErrorDetail;
  } | null>(null);
  const [confirm, setConfirm] = useState<Confirm | null>(null);
  const [submitted, setSubmitted] = useState(false);
  const [flushingBeforeQuit, setFlushingBeforeQuit] = useState(false);
  const [quitResetFailed, setQuitResetFailed] = useState(false);
  const testSent = useJustFinished("testNotification", actions, true);
  const [dismissedNativeError, setDismissedNativeError] = useState<string | null>(null);
  const [dismissedUpdate, setDismissedUpdate] = useState<string | null>(null);
  const undoLanguage = useSyncExternalStore(languageUndo.subscribe, languageUndo.active, languageUndo.active);
  const undoPosition = useSyncExternalStore(positionUndo.subscribe, positionUndo.active, positionUndo.active);

  useEffect(() => {
    if (!copy || copy.busy || !copy.ok) return;
    const timer = setTimeout(() => setCopy(null), 2000);
    return () => clearTimeout(timer);
  }, [copy]);
  if (confirm && submitted && !actions.pending(confirm)) {
    setSubmitted(false);
    if (!actions.error?.(confirm)) setConfirm(null);
  }
  async function copyDiagnostics() {
    setCopy({ busy: true, ok: true, key: "collectingDiagnostics" });
    try {
      const text = await getDiagnostics();
      setDiagnostics(text);
      if (!(await copyTextWithFallback(text))) throw new Error(tr("copyUnavailable"));
      setCopy({ busy: false, ok: true, key: "diagnosticsCopied" });
    } catch (error) {
      setCopy({ busy: false, ok: false, key: "diagnosticsFailed", reason: captureError(error) });
    }
  }

  function errorHelp(key: string) {
    const error = actions.error?.(key);
    return error ? tr("applyFailed", error) : null;
  }
  function feedback(key: string) {
    return <Feedback actions={actions} command={key} />;
  }
  function field(key: string, id: string, label: string, control: ReactNode, help?: string) {
    const error = errorHelp(key);
    return (
      <SettingRow
        key={id}
        label={label}
        htmlFor={id}
        descriptionId={id + "-help"}
        status={feedback(key)}
        warn={!!error}
        description={error ?? help}
      >
        {control}
      </SettingRow>
    );
  }
  /** Inline segmented control; it moves below its label when the row is too narrow. */
  function segment<T extends string | number>(
    key: string,
    id: string,
    label: string,
    value: T,
    options: readonly { value: T; label: string; title?: string }[],
    change: (value: T) => void,
    describedBy?: string,
  ) {
    const error = errorHelp(key);
    return (
      <div key={id} className="setting-row seg-row">
        <div className="setting-copy min-w-0">
          <div className="setting-title">
            <span id={id + "-label"}>{label}</span>
            {feedback(key)}
          </div>
          {error ? (
            <p id={id + "-help"} className="mt-0.5 break-words text-xs leading-snug text-critical">
              {error}
            </p>
          ) : null}
        </div>
        <Segmented
          id={id}
          labelledBy={id + "-label"}
          value={value}
          options={options}
          onChange={change}
          describedBy={[describedBy, error ? id + "-help" : ""].filter(Boolean).join(" ") || undefined}
        />
      </div>
    );
  }
  function toggle(
    key: string,
    id: string,
    title: string,
    checked: boolean,
    change: (checked: boolean) => void,
    help?: string,
    disabled = actions.pending(key),
  ) {
    return field(
      key,
      id,
      title,
      <Switch
        id={id}
        describedBy={help || errorHelp(key) ? id + "-help" : undefined}
        label={title}
        checked={checked}
        disabled={disabled}
        onChange={change}
      />,
      help,
    );
  }
  const hidden = new Set(
    data.providers.filter((p) => s.hiddenProviders?.includes(p.provider) || p.hidden).map((p) => p.provider),
  );
  const visibleCount = data.providers.length - hidden.size;
  const visibilityPending = data.providers.some((p) => actions.pending("options:" + p.provider));
  const hasRecovery = data.providers.some((p) => p.recoveryPending);
  const leftovers =
    !s.accountSaving && (data.accountSavingLeftover === null || (data.accountSavingLeftover ?? 0) > 0);
  const nativeErrorId = data.notificationErrorId ?? data.notificationError;
  const nativeError = dismissedNativeError === nativeErrorId ? null : data.notificationError;
  const alertError = actions.error?.("testNotification") ?? nativeError;
  const alertHelp = alertError
    ? Object.values(messages).some((m) => alertError.startsWith(m.notificationFailurePrefix))
      ? alertError
      : tr("notificationFailure", alertError)
    : null;
  const info = data.updateInfo;
  const updateSignature = info?.error ? JSON.stringify([info.checkedAt, info.error]) : null;
  const updateFailure = updateSignature !== dismissedUpdate ? info?.error : null;
  return (
    <div className="flex flex-col">
      <p className="sr-only">{tr("settingsSubtitle")}</p>
      {data.providers.length > 0 && (
        <Section
          title={tr("visibleServices")}
          aside={tr("servicesOnCount", visibleCount, data.providers.length)}
        >
          {data.providers.map((p) => {
            const key = "options:" + p.provider,
              id = "show-" + p.provider;
            const shown = !hidden.has(p.provider);
            const last = shown && visibleCount <= 1;
            const error = errorHelp(key);
            const help = error ?? (last ? tr("keepService") : undefined);
            return (
              <SettingRow
                key={id}
                htmlFor={id}
                descriptionId={id + "-help"}
                warn={!!error}
                description={help}
                label={
                  <span className="inline-flex items-center gap-2 align-middle">
                    <BrandMark provider={p.provider} dim={!shown} />
                    {p.label}
                  </span>
                }
                status={feedback(key)}
              >
                <Switch
                  id={id}
                  describedBy={help ? id + "-help" : undefined}
                  label={tr("showService", p.label)}
                  checked={shown}
                  disabled={visibilityPending || last}
                  onChange={(enabled) => {
                    if (enabled || !last) actions.setProviderOptions?.(p.provider, { hidden: !enabled });
                  }}
                />
              </SettingRow>
            );
          })}
        </Section>
      )}
      <Section title={tr("displayAndBehavior")}>
        {segment(
          "displayMetric",
          "display-metric",
          tr("settingsMetric"),
          s.displayMetric ?? "remaining",
          [
            { value: "remaining", label: tr("metricChipRemaining"), title: tr("metricRemaining") },
            { value: "used", label: tr("metricChipUsed"), title: tr("metricUsed") },
          ] as const,
          (v) => actions.setDisplayMetric?.(v as DisplayMetric),
        )}
        {field(
          "language",
          "settings-language",
          tr("language"),
          <select
            id="settings-language"
            value={s.language}
            onChange={(e) => {
              languageUndo.start(() => actions.setLanguage(s.language));
              actions.setLanguage(e.target.value as Language);
            }}
          >
            {languages.map((lang) => (
              <option key={lang} value={lang} lang={lang === "system" ? undefined : lang}>
                {lang === "system" ? tr("systemDefault") : messages[lang].nativeName}
              </option>
            ))}
          </select>,
        )}
        {segment(
          "theme",
          "theme",
          tr("interfaceTheme"),
          s.theme ?? "system",
          [
            { value: "system", label: tr("themeSystemShort"), title: tr("systemDefault") },
            { value: "dark", label: tr("themeDark") },
            { value: "light", label: tr("themeLight") },
          ] as const,
          (v) => actions.setTheme?.(v as ThemeMode),
        )}
        {segment(
          "widget",
          "readout-mode",
          tr("readoutMode"),
          s.readoutMode,
          [
            { value: "overlay", label: tr("readoutOverlayShort"), title: tr("readoutOverlay") },
            { value: "taskbar", label: tr("readoutTaskbarShort"), title: tr("readoutTaskbar") },
            { value: "off", label: tr("readoutOff") },
          ] as const,
          (v) => actions.setReadoutMode(v as ReadoutMode),
          "readout-status",
        )}
        <p
          id="readout-status"
          aria-live="polite"
          className={`px-3 pb-2 text-xs leading-snug ${errorHelp("widget") || WIDGET_PROBLEMS.has(data.widget.code) ? "text-critical" : "text-ink-3"}`}
        >
          {errorHelp("widget") ?? (data.widget.message || tr("taskbarHelp"))}
        </p>
        <p className="px-3 pb-2 text-xs text-ink-3">{tr("readoutMenuHint")}</p>
        {(s.readoutMode === "overlay" || data.widget.surface === "overlay") && (
          <>
            {segment(
              "overlayOpacity",
              "overlay-opacity",
              tr("overlayOpacity"),
              s.overlayOpacity,
              ([100, 85, 70, 55] as const).map((v) => ({ value: v, label: fmtPct(v) })),
              (v) => actions.setOverlayOpacity(v as OverlayOpacity),
            )}
            {field(
              "overlayMonitor",
              "overlay-monitor",
              tr("monitorLabel"),
              <select
                id="overlay-monitor"
                value={s.overlayMonitor ?? ""}
                title={(() => {
                  const m = data.monitors?.find((m) => m.index === s.overlayMonitor);
                  return m ? (m.primary ? tr("monitorPrimary", m.name) : m.name) : tr("monitorAuto");
                })()}
                onChange={(e) =>
                  actions.setOverlayMonitor?.(e.target.value === "" ? null : Number(e.target.value))
                }
              >
                <option value="">{tr("monitorAuto")}</option>
                {data.monitors?.map((m) => (
                  <option key={m.index} value={m.index}>
                    {m.primary ? tr("monitorPrimary", m.name) : m.name}
                  </option>
                ))}
              </select>,
            )}
            {field(
              "overlayPosition",
              "reset-overlay-position",
              tr("overlayPosition"),
              <Button
                id="reset-overlay-position"
                disabled={undoPosition || actions.pending("overlayPosition")}
                onClick={() => positionUndo.start(() => {}, actions.resetOverlayPosition)}
              >
                {tr("resetPosition")}
              </Button>,
              tr("overlayDrag"),
            )}
          </>
        )}
        {field(
          "shortcut",
          "global-shortcut",
          tr("globalHotkey"),
          <ShortcutEditor
            key={s.globalShortcut ?? ""}
            shortcut={s.globalShortcut ?? null}
            save={actions.setGlobalShortcut}
          />,
          tr("shortcutHint"),
        )}
        {toggle(
          "autostart",
          "settings-autostart",
          tr("autostart"),
          s.autostart,
          actions.setAutostart,
          tr("autostartHelp"),
        )}
      </Section>
      <Section title={tr("popupAlerts")}>
        {toggle(
          "notifications",
          "limit-alerts",
          tr("limitAlerts"),
          s.notifications,
          actions.setNotifications,
          tr("limitAlertsHelp", warn, critical),
        )}
        {field(
          "thresholds",
          "warn-percent",
          tr("warningThreshold"),
          <select
            id="warn-percent"
            value={warn}
            onChange={(e) => setThresholds(Number(e.target.value), critical)}
          >
            {percentOptions(Math.max(5, critical + 1), 50)}
          </select>,
        )}
        {field(
          "thresholds",
          "critical-percent",
          tr("criticalThreshold"),
          <select
            id="critical-percent"
            value={critical}
            onChange={(e) => setThresholds(warn, Number(e.target.value))}
          >
            {percentOptions(1, Math.min(30, warn - 1))}
          </select>,
        )}
        {toggle(
          "resetAlerts",
          "reset-alerts",
          tr("resetAlerts"),
          s.resetAlerts,
          actions.setResetAlerts,
          tr("resetAlertThresholdHelp", warn),
        )}
        <SettingRow
          label={tr("testNotification")}
          status={feedback("testNotification")}
          warn={!!alertHelp}
          description={
            alertHelp ??
            (testSent ? tr("testSent") : tr(s.notifications || s.resetAlerts ? "testPreview" : "testWhileOff"))
          }
        >
          {nativeError && !actions.error?.("testNotification") && (
            <IconButton
              label={tr("dismissSettingError")}
              onClick={() => setDismissedNativeError(nativeErrorId)}
            >
              ×
            </IconButton>
          )}
          <Button
            id="test-notification"
            disabled={actions.pending("testNotification")}
            onClick={() => {
              setDismissedNativeError(nativeErrorId);
              actions.testNotification();
            }}
          >
            {tr("send")}
          </Button>
        </SettingRow>
      </Section>
      <Section title={tr("account")}>
        {toggle(
          "saving",
          "account-saving",
          tr("saveSignIns"),
          s.accountSaving,
          (enabled) => (enabled ? actions.setSaving(true) : setConfirm("saving")),
          tr(s.accountSaving ? "savingOnHelp" : "savingOffHelp"),
        )}
        {leftovers && (
          <SettingRow
            label={tr("deleteLeftovers")}
            status={feedback("leftovers")}
            warn={!!errorHelp("leftovers")}
            description={errorHelp("leftovers")}
          >
            <Button disabled={actions.pending("leftovers")} onClick={() => setConfirm("leftovers")}>
              {tr("deleteAction")}
              {data.accountSavingLeftover ? tr("leftoverCount", data.accountSavingLeftover) : ""}
            </Button>
          </SettingRow>
        )}
        <details className="border-t border-border text-xs text-ink-2">
          <summary className="cursor-pointer px-3 py-2">{tr("storageDetails")}</summary>
          <div className="px-3 pb-2">
            <p>{tr("storageSwitchHelp")}</p>
            <p className="mt-1">{tr("storedEncrypted")}</p>
            {hasRecovery && <p className="mt-1">{tr("recoveryRetained")}</p>}
          </div>
        </details>
      </Section>
      <Section title={tr("limitChecks")}>
        {field(
          "interval",
          "settings-interval",
          tr("refreshInterval"),
          <IntervalSelect
            id="settings-interval"
            describedBy="settings-interval-help"
            value={s.intervalSecs}
            onChange={actions.setInterval}
          />,
          tr(s.notifications || s.resetAlerts ? "intervalHelp" : "intervalRequestsHelp"),
        )}
        {toggle(
          "allowAgyCli",
          "allow-agy-cli",
          tr("allowAgyFallback"),
          s.allowAgyCli ?? true,
          (value) => actions.setAllowAgyCli?.(value),
          tr("agyFallbackHelp"),
        )}
      </Section>
      <Section title={tr("troubleshooting")}>
        <SettingRow label={tr("diagnostics")} description={tr("diagnosticsHelp")}>
          <Button id="copy-diagnostics" disabled={copy?.busy} onClick={() => void copyDiagnostics()}>
            {tr("copy")}
          </Button>
        </SettingRow>
        {copy && (
          <div
            className={`flex items-center justify-between gap-2 border-t border-border px-3 py-2 text-xs ${copy.ok ? "text-ink-2" : "text-critical"}`}
          >
            <span role="status">{tr(copy.key, errorText(copy.reason ?? ""))}</span>
            {!copy.ok && (
              <IconButton label={tr("dismissSettingError")} onClick={() => setCopy(null)}>
                ×
              </IconButton>
            )}
          </div>
        )}
        {diagnostics && (
          <details className="border-t border-border text-xs text-ink-2">
            <summary className="cursor-pointer px-3 py-2">{tr("viewDiagnostics")}</summary>
            <pre className="copyable mx-3 mb-2 max-h-64 overflow-y-auto whitespace-pre-wrap wrap-anywhere rounded bg-surface-2 p-2 font-mono text-xs">
              {diagnostics}
            </pre>
          </details>
        )}
      </Section>
      <Section title={tr("about")}>
        <SettingRow
          label={
            <>
              {tr("version")} {data.appVersion ?? tr("unavailable")}
            </>
          }
          status={feedback("updates")}
          warn={!!(errorHelp("updates") ?? updateFailure)}
          description={
            errorHelp("updates") ??
            updateFailure ??
            (info?.latest && !info.error
              ? tr(info.available ? "newVersion" : "currentVersion", info.latest)
              : null)
          }
        >
          {updateFailure && !errorHelp("updates") && (
            <IconButton label={tr("dismissSettingError")} onClick={() => setDismissedUpdate(updateSignature)}>
              ×
            </IconButton>
          )}
          <Button
            disabled={actions.pending("updates")}
            onClick={() => {
              setDismissedUpdate(null);
              actions.checkForUpdates?.();
            }}
          >
            {tr("checkUpdateVersion")}
          </Button>
        </SettingRow>

        <div className="border-t border-border px-3 py-2 text-xs">
          <p className="font-medium">{tr("shortcuts")}</p>
          <dl className="mt-1 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-ink-2">
            <dt>F5 / Ctrl+R</dt>
            <dd>{tr("refreshAll")}</dd>
            <dt>Ctrl+1…{visibleCount + 3}</dt>
            <dd>{tr("nthTab")}</dd>
            <dt>Ctrl+,</dt>
            <dd>{tr("settings")}</dd>
            <dt>Esc</dt>
            <dd>{tr("backShortcut")}</dd>
          </dl>
        </div>
        <div className="border-t border-border px-3 py-2">
          <Button
            id="quit-app"
            disabled={flushingBeforeQuit || actions.pending("quit")}
            onClick={async () => {
              setFlushingBeforeQuit(true);
              const resetSaved = await positionUndo.flush();
              setQuitResetFailed(!resetSaved);
              setFlushingBeforeQuit(false);
              if (resetSaved) actions.quitApp?.();
            }}
          >
            {tr("quitApplication")}
          </Button>
          {quitResetFailed && errorHelp("overlayPosition") && (
            <p role="alert" className="text-xs text-critical">
              {tr("overlayPosition")} · {errorHelp("overlayPosition")}
            </p>
          )}
          {feedback("quit")}
          {errorHelp("quit") && (
            <p role="alert" className="text-xs text-critical">
              {errorHelp("quit")}
            </p>
          )}
        </div>
      </Section>
      {(undoPosition || (undoLanguage && !actions.error?.("language"))) && (
        <div className="sticky bottom-0 z-10 mt-2 rounded border border-border bg-surface px-3 text-xs shadow">
          {undoPosition && (
            <div className="flex items-center justify-between gap-2">
              <span role="status">{tr("positionScheduled")}</span>
              <Button id="undo-position" onClick={positionUndo.undo}>
                {tr("settingsUndo")}
              </Button>
            </div>
          )}
          {undoLanguage && !actions.error?.("language") && (
            <div className="flex items-center justify-between gap-2">
              <span role="status">{tr("languageChanged")}</span>
              <Button id="undo-language" onClick={languageUndo.undo}>
                {tr("settingsUndo")}
              </Button>
            </div>
          )}
        </div>
      )}
      {confirm && (
        <ContentDialog
          destructive
          focusCancel
          title={tr(confirm === "saving" ? "disableSavingTitle" : "deleteLeftoversConfirm")}
          primary={tr(confirm === "saving" ? "turnOffSaving" : "deleteLeftovers")}
          busy={actions.pending(confirm)}
          onClose={() => setConfirm(null)}
          onPrimary={() => {
            setSubmitted(true);
            if (confirm === "saving") actions.setSaving(false);
            else actions.clearLeftoverAccounts?.();
          }}
        >
          <p>{tr("disableSavingBody")}</p>
          {hasRecovery && <p className="mt-2">{tr("recoveryRetained")}</p>}
          {errorHelp(confirm) && (
            <p role="alert" className="mt-2 text-critical">
              {errorHelp(confirm)}
            </p>
          )}
        </ContentDialog>
      )}
    </div>
  );
}

import { applyLocale, captureError, errorText, getLocale, subscribeLocale, tr, type ErrorDetail } from "@/lib/i18n";
import { useCallback, useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState, useSyncExternalStore } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { accountChangePending, type AppActions, type Route } from "@/lib/actions";
import { countDismissedAlerts, restoreDismissedAlerts, readDismissed, saveDismissed, loadHiddenIssues, saveHiddenIssues, loadRestoredNotices, saveRestoredNotices, type RestoredNotice } from "@/lib/alert-storage";
import { collectAlerts, dismiss as dismissAlerts, reconcile, type Dismissed } from "@/lib/alerts";
import * as api from "@/lib/desktop";
import { fmtClock, fmtMetric } from "@/lib/format";
import { currentStatus } from "@/lib/freshness";
import { announcementKey, collectIssues, hideIssues, needsAttention, newlyAppeared, pruneHidden, rawIssues, type HiddenIssues, type Issue, type IssueInput } from "@/lib/issues";
import { commandError, commandFailures, isPending, isStale, reduce, type CommandState } from "@/lib/status-store";
import type { ExpectedLogin, Provider, StatusData } from "@/lib/types";
import { DESIGN_HEIGHT, DESIGN_WIDTH, everyText, frameHeightOf, useFitToWindow } from "@/lib/use-fit";
import { useNow } from "@/lib/use-now";
import { lookupDisabled, summarize } from "@/lib/view";
import { Button, ContentDialog } from "./controls";
import { DesktopInput } from "./desktop-input";
import { Home, visibleProviders } from "./home";
import { Notifications, useIssueUndo } from "./notifications";
import { commandSourceOf, ProviderPage } from "./provider-page";
import { SettingsPanel, type SettingsActions } from "./settings-panel";
import { PANEL_ID, TabBar, Topbar, shouldFocusTab, tabDomId, tabKeyOf } from "./tab-bar";

import { Onboarding } from "./onboarding";

const BASE_TITLE = "Token Usage";
type Confirmation = { kind: "disableSaving" } | { kind: "remove"; provider: Provider; id: string; name: string; expected: ExpectedLogin };
type UndoEntry =
  | { kind: "alert"; key: string; previous?: Dismissed[string] }
  | { kind: "state"; key: string; signature: string }
  | { kind: "command"; key: string; failure: CommandState }
  | { kind: "notice"; notice: RestoredNotice };

const REFRESH_RESULT_MS = 2500;

export interface RefreshResult {
  ok: boolean;
  text: string;
}

/** Outcome of a refresh the user asked for, shown briefly in the topbar. */
export function refreshResult(data: StatusData, error: string | null, provider?: Provider): RefreshResult {
  if (error) return { ok: false, text: tr("refreshFailed") };
  if (data.lastRefreshResult?.attempted === 0) {
    const reason = data.lastRefreshResult.skippedReason;
    const explanations = { in_flight: "refreshBusy", backoff: "refreshBackoff", onboarding: "refreshConsent", no_login: "refreshNoLogin", read_error: "refreshReadError" } as const;
    return { ok: false, text: reason && Object.hasOwn(explanations, reason)
      ? tr(explanations[reason as keyof typeof explanations]) : reason || tr("refreshSkipped") };
  }
  const failed = data.providers.filter((p) => (!provider || p.provider === provider) && summarize(p).state === "error" && !lookupDisabled(p)).length;
  return failed ? { ok: false, text: tr("refreshFailures", failed) } : { ok: true, text: tr("refreshDone") };
}

/** Topbar sync line, most immediate first: in progress, just finished, delayed, normal. */
export function footerText(clock: string, cadence: string, stale: boolean, refreshing: boolean, result: RefreshResult | null, manual = false): string {
  if (refreshing) return tr("checkingEllipsis");
  if (result) return result.ok ? `✓ ${result.text}` : result.text;
  if (manual) return tr("manualStatusAt", clock);
  return stale ? tr("delayedAt", clock) : tr("statusAt", clock, cadence);
}

/** A stale "loading" push cannot establish that the provider is still checking. */
export function refreshInProgress(data: StatusData, stale: boolean, pending: boolean): boolean {
  return pending || (!stale && data.providers.some(p => p.fetchState === "loading"));
}

export function effectiveNow(tickNow: number, generatedAt: string): number {
  const snapNow = Date.parse(generatedAt);
  return Number.isFinite(snapNow) ? Math.max(tickNow, snapNow) : tickNow;
}

export function nextAnnouncementState(
  issues: Issue[],
  seenIds: string,
  announcement: string,
): { seenIds: string; announcement: string } {
  const attentionIssues = issues.filter(needsAttention);
  const issueIds = [...new Set(attentionIssues.map(announcementKey))].sort().join("\n");
  if (seenIds === issueIds) return { seenIds, announcement };
  const text = newlyAppeared(attentionIssues, new Set(seenIds ? seenIds.split("\n") : []));
  const nextAnnouncement = text || (attentionIssues.length ? announcement : "");
  return { seenIds: issueIds, announcement: nextAnnouncement };
}

export function Dashboard({ initial, requestedRoute, connectionError, reconnect }: { requestedRoute?: Route | null; initial: StatusData; connectionError?: ErrorDetail | null; reconnect?: () => void }) {
  const [state, dispatch] = useReducer(reduce, { data: initial, commands: {} });
  const [route, setRoute] = useState<Route>(requestedRoute ?? { name: "home" });
  const [history, setHistory] = useState<Route[]>([]);
  const [lastRequest, setLastRequest] = useState(requestedRoute);
  if (requestedRoute !== lastRequest) {
    setLastRequest(requestedRoute);
    if (requestedRoute && tabKeyOf(requestedRoute) !== tabKeyOf(route)) {
      setHistory([...history, route]);
      setRoute(requestedRoute);
    }
  }
  const [confirmation, setConfirmation] = useState<Confirmation | null>(null);
  const latest = initial.revision > state.data.revision ? initial : state.data;
  // Keep countdowns fresh between native pushes without lagging behind newly pushed snapshots.
  const tickNow = useNow(15_000, Date.parse(initial.generatedAt));
  const now = effectiveNow(tickNow, latest.generatedAt);
  const renderedLocale = useSyncExternalStore(subscribeLocale, getLocale, getLocale);
  useLayoutEffect(() => { applyLocale(latest.locale); }, [latest.locale]);
  useLayoutEffect(() => { document.documentElement.dataset.theme = latest.settings.theme ?? "system"; }, [latest.settings.theme]);
  const accountProvider = route.name === "provider" ? route.provider : null;
  const data = useMemo(() => currentStatus(latest, now, accountProvider), [latest, now, accountProvider]);
  // One frame for every tab, as tall as the 전체 list (measured below).
  const [frameHeight, setFrameHeight] = useState(DESIGN_HEIGHT);
  const fitRef = useFitToWindow<HTMLElement>(frameHeight);
  const tabsRef = useRef<HTMLDivElement>(null);

  // A provider that disappeared from the snapshot sends the flyout back home.
  const visible = visibleProviders(data);
  const providerStatus = route.name === "provider" ? data.providers.find((p) => p.provider === route.provider) : undefined;
  const hiddenDetail = !!providerStatus && !visible.includes(providerStatus);
  const screen: Route = route.name === "provider" && !providerStatus ? { name: "home" } : route;
  const onboarding = data.settings.onboardingCompleted === false;
  const onSub = screen.name !== "home";
  const lost = route.name === "provider" && !providerStatus;
  if (lost) setRoute({ name: "home" });
  if (confirmation?.kind === "remove") {
    const source = providerStatus && commandSourceOf(providerStatus);
    if (providerStatus?.accountActions?.remove === false || providerStatus?.recoveryPending || !data.settings.accountSaving || providerStatus?.provider !== confirmation.provider ||
        !providerStatus.accounts.some(a => a.id === confirmation.id && !a.current) ||
        source?.home !== confirmation.expected.home || source?.activeAccountId !== confirmation.expected.activeAccountId) {
      setConfirmation(null);
    }
  }

  const navigate = useCallback((next: Route) => {
    if (tabKeyOf(next) !== tabKeyOf(route)) setHistory(prev => [...prev, route].slice(-50));
    setRoute(next);
  }, [route]);
  const back = useCallback(() => {
    setRoute(history.at(-1) ?? { name: "home" });
    setHistory(prev => prev.slice(0, -1));
  }, [history]);

  const panelRef = useRef<HTMLDivElement>(null);
  const homeRef = useRef<HTMLDivElement>(null);
  // Whether the last input was the keyboard: only then does focus follow a screen change
  // (a mouse click must not leave a keyboard focus ring on the tab).
  const keyboard = useRef(false);
  useEffect(() => {
    const onKey = () => (keyboard.current = true);
    const onPointer = () => (keyboard.current = false);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("pointerdown", onPointer, true);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("pointerdown", onPointer, true);
    };
  }, []);

  // The frame height follows the 전체 tab: banner + topbar + canvas padding + list. The rail
  // is a fixed column beside it, so there is no footer to add. Measured in screen pixels and
  // divided by the page width, so the page zoom cancels out. Other tabs keep the last height
  // and scroll inside it.
  const onHome = screen.name === "home";
  useLayoutEffect(() => {
    const [main, panel, home] = [fitRef.current, panelRef.current, homeRef.current];
    if (!onHome || !main || !panel || !home) return;
    const measure = () => {
      const width = main.getBoundingClientRect().width;
      if (!width) return;
      const list = home.getBoundingClientRect();
      const panelRect = panel.getBoundingClientRect();
      const topChrome = panelRect.top - main.getBoundingClientRect().top;
      const padTop = list.top - panelRect.top + panel.scrollTop;
      const padBottom = parseFloat(getComputedStyle(panel).paddingBottom) || 0;
      const px = topChrome + padTop + list.height + padBottom;
      const next = frameHeightOf((px / width) * DESIGN_WIDTH, window.screen.availHeight - 48);
      setFrameHeight((prev) => (Math.abs(prev - next) > 1 ? next : prev));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(home);
    return () => observer.disconnect();
  }, [onHome, fitRef, connectionError, onboarding]);

  // Restore each tab’s scroll offset. When the element that changed the screen went away with it
  // (a list card, a notification button, Esc inside a page), keyboard focus moves to the tab.
  const screenKey = tabKeyOf(screen);
  const focusAccounts = screen.name === "provider" && screen.section === "accounts";
  const shown = useRef(screenKey);
  const scrollPositions = useRef(new Map<string, number>());
  useLayoutEffect(() => {
    if (shown.current === screenKey) return;
    shown.current = screenKey;
    if (!focusAccounts) panelRef.current?.scrollTo({ top: scrollPositions.current.get(screenKey) ?? 0 });
    const a = document.activeElement;
    if (!shouldFocusTab(keyboard.current, !!a && !!tabsRef.current?.contains(a), !a || a === document.body || !a.isConnected)) return;
    tabsRef.current?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')?.focus();
  }, [screenKey, onboarding, focusAccounts]);

  // Scroll-edge shadows: marked only where more content is off-screen.
  useLayoutEffect(() => {
    const panel = panelRef.current;
    if (!panel) return;
    const set = (name: string, on: boolean) => (on ? panel.setAttribute(name, "true") : panel.removeAttribute(name));
    const mark = () => {
      scrollPositions.current.set(screenKey, panel.scrollTop);
      set("data-scroll-top", panel.scrollTop > 1);
      set("data-scroll-bottom", panel.scrollTop + panel.clientHeight < panel.scrollHeight - 1);
    };
    mark();
    panel.addEventListener("scroll", mark, { passive: true });
    const observer = new ResizeObserver(mark);
    observer.observe(panel);
    for (const child of panel.children) observer.observe(child);
    return () => {
      panel.removeEventListener("scroll", mark);
      observer.disconnect();
    };
  }, [screenKey, onboarding]);

  // Esc: sub page -> previous screen (unless a dialog took it); home -> hide the flyout.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      if (onSub) back();
      else if (isTauri()) void api.hideWindow().catch(() => {});
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onSub, back]);

  /** Run a command under `key`: its progress and error belong to it alone. */
  const commandSequence = useRef(0);
  const runningCommands = useRef(new Set<string>());
  type Task = () => Promise<StatusData | void>;
  const queued = useRef(new Map<string, Map<string, Task>>());
  const run = useCallback(async (key: string, task: Task, coalesce?: string) => {
    if (runningCommands.current.has(key)) {
      if (coalesce) {
        const queue = queued.current.get(key) ?? new Map<string, Task>();
        queue.set(coalesce, task);
        queued.current.set(key, queue);
      }
      return false;
    }
    runningCommands.current.add(key);
    let next: Task | undefined = task;
    let succeeded = true;
    try {
      while (next) {
        const requestId = ++commandSequence.current;
        dispatch({ type: "start", key, requestId });
        try {
          const result = await next();
          dispatch({ type: "done", key, requestId, data: result || undefined });
        } catch (e) {
          succeeded = false;
          dispatch({ type: "fail", key, requestId, error: captureError(e) });
        }
        const queue = queued.current.get(key);
        const entry = queue?.entries().next().value;
        next = entry?.[1];
        if (entry) queue?.delete(entry[0]);
      }
    } finally {
      queued.current.delete(key);
      runningCommands.current.delete(key);
    }
    return succeeded;
  }, []);
  const setting = (key: string, task: Task, field = key) => void run(key, task, field);

  // The native side pushes every refresh; also refresh when the window comes back.
  useEffect(() => {
    const visible = () => {
      if (document.visibilityState === "visible") void run("sync", () => api.getStatus(false));
    };
    document.addEventListener("visibilitychange", visible);
    return () => {
      document.removeEventListener("visibilitychange", visible);
    };
  }, [run]);

  // --- Notification center -------------------------------------------------------------
  // Limit alerts: dismissals persist and are only forgotten once the limit clearly recovered.
  const [dismissedAlerts, setDismissedAlerts] = useState<Dismissed>(readDismissed);
  const reconciled = reconcile(dismissedAlerts, data.providers, data.settings, now);
  if (reconciled !== dismissedAlerts) setDismissedAlerts(reconciled);
  useLayoutEffect(() => {
    saveDismissed(dismissedAlerts);
  }, [dismissedAlerts]);

  // State issues hidden until they change (or clear and come back).
  const [hidden, setHidden] = useState<HiddenIssues>(loadHiddenIssues);
  const [restoredNotices, setRestoredNotices] = useState(loadRestoredNotices);
  const restoredRef = useRef(restoredNotices);
  const [pendingNotices, setPendingNotices] = useState<number[]>([]);
  const undo = useIssueUndo<UndoEntry>();
  const issueInput: IssueInput = { data, failures: commandFailures(state), dismissedAlerts: reconciled, hidden, restoredNotices, now };
  const raw = rawIssues(issueInput);
  const pruned = pruneHidden(hidden, issueInput, raw);
  if (pruned !== hidden) setHidden(pruned);
  useLayoutEffect(() => { saveHiddenIssues(hidden); }, [hidden]);
  const issues = collectIssues({ ...issueInput, hidden: pruned }, raw)
    .filter(i => i.dismiss?.kind !== "notices" || !pendingNotices.includes(i.dismiss.id));

  // Announce only attention issues that newly appear (titles, not ticking text).
  const [seenIds, setSeenIds] = useState("");
  const [announcement, setAnnouncement] = useState("");
  const [announcementLocale, setAnnouncementLocale] = useState(renderedLocale);
  const nextNotice = nextAnnouncementState(issues, seenIds, announcement);
  if (announcementLocale !== renderedLocale) {
    setAnnouncementLocale(renderedLocale);
    setAnnouncement("");
    setSeenIds(nextNotice.seenIds);
  } else if (nextNotice.seenIds !== seenIds) {
    setSeenIds(nextNotice.seenIds);
    if (nextNotice.announcement !== announcement) setAnnouncement(nextNotice.announcement);
  }

  // Window title flags the worst low limit, whether or not its alert was dismissed.
  const worst = collectAlerts(data.providers, data.settings)[0];
  const title = worst ? tr("metricTitle", worst.severity === "critical" ? "🔴" : "⚠️", tr(data.settings.displayMetric === "used" ? "usedMetricLabel" : "remainingLabel", fmtMetric(100 - worst.remaining, data.settings.displayMetric)), BASE_TITLE) : BASE_TITLE;
  useEffect(() => {
    document.title = title;
    return () => {
      document.title = BASE_TITLE;
    };
  }, [title]);

  const pending = (key: string) => isPending(state, key);
  const error = (key: string) => commandError(state, key);
  const stale = isStale(data, now);
  const refreshing = refreshInProgress(data, stale, pending("refresh") || data.providers.some(p => pending(`refresh:${p.provider}`)));
  // A refresh the user asked for ends with a short result in the topbar.
  const [manualRefresh, setManualRefresh] = useState<Provider | "all" | null>(null);
  const [result, setResult] = useState<RefreshResult | null>(null);
  useEffect(() => {
    if (!result) return;
    const t = setTimeout(() => setResult(null), REFRESH_RESULT_MS);
    return () => clearTimeout(t);
  }, [result]);
  const refresh = (provider?: Provider) => {
    const busy = Array.from(runningCommands.current).some(key => key === "refresh" || key.startsWith("refresh:"));
    if (refreshing || busy || data.settings.onboardingCompleted === false) return;
    setResult(null);
    setManualRefresh(provider ?? "all");
    void run(provider ? `refresh:${provider}` : "refresh", () => api.getStatus(true, provider));
  };
  const setSaving = (enabled: boolean) => {
    if (!enabled) setConfirmation({ kind: "disableSaving" });
    else void run("saving", () => api.setAccountSaving(enabled));
  };
  const confirmChange = () => {
    setConfirmation(null);
    if (confirmation?.kind === "remove") {
      const { provider, id, expected } = confirmation;
      void run(`remove:${provider}`, () => api.removeAccount(provider, id, expected));
    } else if (confirmation?.kind === "disableSaving") {
      void run("saving", () => api.setAccountSaving(false));
    }
  };
  const actions: AppActions = {
    refreshing,
    pending,
    error,
    dismiss: (key) => dispatch({ type: "dismiss", key }),
    refresh,
    switchTo: (p: Provider, id, expected) => void run(`switch:${p}`, () => api.switchAccount(p, id, expected)),
    remove: (provider, id, name, expected) => setConfirmation({ kind: "remove", provider, id, name, expected }),
    recover: (p) => void run(`recover:${p}`, () => api.recoverSwitch(p)),
    setTaskbar: (p, v) => void run(`taskbar:${p}`, () => api.setTaskbar(p, v)),
    setTaskbarWindow: (p, w) => void run(`window:${p}`, () => api.setTaskbarWindow(p, w)),
    setHomePin: (p, h) => void run(`pin:${p}`, () => api.setHomePin(p, h)),
    setSaving,
    checkSavedAccounts: p => void run(`checkSaved:${p}`, () => api.checkSavedAccounts(p)),
    discardRecovery: p => void run(`discard:${p}`, () => api.discardRecovery(p)),
    setAccountAlias: (p, id, alias) => run(`alias:${p}`, () => api.setAccountAlias(p, id, alias)),
    setProviderOptions: (p, options) => setting(`options:${p}`, () => api.setProviderOptions(p, options), Object.keys(options).sort().join(",")),
    addCustomHome: (p, path) => void run(`folder:${p}`, () => api.addCustomHome(p, path)),
    removeCustomHome: (p, path) => void run(`folder:${p}`, () => api.removeCustomHome(p, path)),
    openLoginTerminal: p => void run(`login:${p}`, () => api.openLoginTerminal(p)),
    navigate,
  };
  const settingsActions: SettingsActions = {
    pending,
    error,
    setResetAlerts: enabled => setting("resetAlerts", () => api.setResetAlerts(enabled)),
    setOverlayOpacity: percent => setting("overlayOpacity", () => api.setOverlayOpacity(percent)),
    resetOverlayPosition: () => run("overlayPosition", api.resetOverlayPosition),
    setLanguage: (language) => setting("language", () => api.setLanguage(language)),
    setInterval: (secs) => setting("interval", () => api.setIntervalSecs(secs)),
    setAutostart: (v) => setting("autostart", () => api.setAutostart(v)),
    setNotifications: (v) => setting("notifications", () => api.setNotifications(v)),
    testNotification: () => setting("testNotification", () => api.testNotification()),
    setReadoutMode: (mode) => setting("widget", () => api.setReadoutMode(mode)),
    dismiss: actions.dismiss,
    setSaving: enabled => void run("saving", () => api.setAccountSaving(enabled)),
    setDisplayMetric: v => setting("displayMetric", () => api.setDisplayMetric(v)),
    setTheme: v => setting("theme", () => api.setTheme(v)),
    setAlertThresholds: (w,c) => setting("thresholds", () => api.setAlertThresholds(w,c)),
    setAllowAgyCli: enabled => setting("allowAgyCli", () => api.setAllowAgyCli(enabled)),
    setProviderOptions: actions.setProviderOptions,
    setGlobalShortcut: shortcut => setting("shortcut", () => api.setGlobalShortcut(shortcut)),
    setOverlayMonitor: monitor => setting("overlayMonitor", () => api.setOverlayMonitor(monitor)),
    checkForUpdates: () => void run("updates", api.checkForUpdates),
    clearLeftoverAccounts: () => void run("leftovers", api.clearLeftoverAccounts),
    quitApp: () => void run("quit", api.quitApp),
  };

  function changeRestored(change: (current: RestoredNotice[]) => RestoredNotice[]) {
    const next = change(restoredRef.current);
    restoredRef.current = next;
    saveRestoredNotices(next);
    setRestoredNotices(next);
  }

  /** Apply all owner changes now; keep only enough state to reverse this occurrence. */
  function dismissIssues(list: Issue[]) {
    const entries: UndoEntry[] = [];
    const native: RestoredNotice[] = [];
    const alerts = list.flatMap(i => i.dismiss?.kind === "alert" ? [i.dismiss.alert] : []);
    if (alerts.length) {
      for (const alert of alerts) entries.push({ kind: "alert", key: alert.key, previous: reconciled[alert.key] });
      const next = dismissAlerts(reconciled, alerts);
      saveDismissed(next);
      setDismissedAlerts(next);
    }
    const localIds = new Set<string>();
    for (const issue of list) {
      const d = issue.dismiss;
      if (d?.kind === "state") entries.push({ kind: "state", key: issue.id, signature: issue.signature });
      if (d?.kind === "command" && state.commands[d.key]?.error) {
        entries.push({ kind: "command", key: d.key, failure: state.commands[d.key]! });
        dispatch({ type: "dismiss", key: d.key });
      }
      if (d?.kind === "restored") {
        entries.push({ kind: "notice", notice: d.notice });
        localIds.add(d.notice.id);
      }
      if (d?.kind === "notices" && !runningCommands.current.has("notices")) {
        const notice: RestoredNotice = { id: "restored:" + crypto.randomUUID(), sourceId: d.id,
          message: issue.message, level: issue.severity === "critical" ? "error" : "info", at: issue.at };
        native.push(notice);
        entries.push({ kind: "notice", notice });
      }
    }
    if (entries.some(e => e.kind === "state")) {
      const next = hideIssues(pruned, list);
      saveHiddenIssues(next);
      setHidden(next);
    }
    if (localIds.size) changeRestored(current => current.filter(n => !localIds.has(n.id)));
    undo.history.record(entries);
    if (native.length) {
      const ids = native.map(n => n.sourceId);
      setPendingNotices(ids);
      void run("notices", () => api.dismissNotices(ids)).then(success => {
        if (!success) {
          const failed = new Set(native.map(n => n.id));
          undo.history.forget(e => e.kind === "notice" && failed.has(e.notice.id));
          changeRestored(current => current.filter(n => !failed.has(n.id)));
        }
        setPendingNotices([]);
      });
    }
  }

  function undoDismissal() {
    const entries = undo.history.take().reverse();
    const nextAlerts = { ...reconciled };
    const nextHidden = { ...pruned };
    const notices: RestoredNotice[] = [];
    for (const entry of entries) {
      if (entry.kind === "alert" && nextAlerts[entry.key]) {
        if (entry.previous) nextAlerts[entry.key] = entry.previous;
        else delete nextAlerts[entry.key];
      }
      if (entry.kind === "state" && nextHidden[entry.key] === entry.signature) delete nextHidden[entry.key];
      if (entry.kind === "command") dispatch({ type: "restoreFailure", key: entry.key, failure: entry.failure });
      if (entry.kind === "notice") notices.push(entry.notice);
    }
    if (!entries.length) return;
    saveDismissed(nextAlerts); setDismissedAlerts(nextAlerts);
    saveHiddenIssues(nextHidden); setHidden(nextHidden);
    if (notices.length) changeRestored(current => Array.from(new Map([...current, ...notices].map(n => [n.id, n])).values()));
  }

  const clock = fmtClock(data.generatedAt);
  if (manualRefresh && !refreshing) {
    const provider = manualRefresh === "all" ? undefined : manualRefresh;
    setManualRefresh(null);
    setResult(refreshResult(data, error(provider ? `refresh:${provider}` : "refresh"), provider));
  }
  const syncTone = refreshing ? "" : result ? (result.ok ? "ok" : "warn") : stale ? "warn" : "";
  const metric = data.settings.displayMetric ?? "remaining";
  const screenTitle = screen.name === "provider" ? providerStatus?.label ?? tr("overview")
    : screen.name === "alerts" ? tr("notifications") : screen.name === "settings" ? tr("settings") : tr("overview");
  const showMetric = screen.name === "home" || screen.name === "provider";

  const holdOpen = onboarding || data.providers.some(p => accountChangePending(pending, p.provider)) || pending("saving") || pending("leftovers");
  useEffect(() => {
    if (!isTauri()) return;
    let last: boolean | undefined;
    const sync = () => {
      const open = holdOpen || !!document.querySelector("dialog[open]");
      if (last !== open) { last = open; void api.setDialogOpen(open).catch(() => {}); }
    };
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["open"] });
    return () => { observer.disconnect(); };
  }, [holdOpen]);
  useEffect(() => () => { if (isTauri()) void api.setDialogOpen(false).catch(() => {}); }, []);
  if (onboarding) return <Onboarding settings={data.settings} providers={data.providers} busy={pending("onboarding")} error={error("onboarding")}
    onStart={opts => void run("onboarding", () => api.completeOnboarding(opts))} onClose={() => void api.hideWindow().catch(() => {})} />;
  return (
    <main ref={fitRef} className="flyout mx-auto flex min-w-0 flex-col overflow-hidden bg-bg text-ink">
      {connectionError ? (
        <div role="alert" className="flex shrink-0 items-center justify-between gap-2 border-b border-border bg-critical-bg px-3 py-1.5 text-[11.5px] text-ink">
          <span className="min-w-0 flex-1 break-words">{errorText(connectionError)}</span>
          {reconnect ? (
            <Button className="shrink-0" onClick={reconnect}>
              {tr("reconnect")}
            </Button>
          ) : null}
        </div>
      ) : null}
      <DesktopInput refresh={refresh} />
      <div className="app-shell">
        <TabBar ref={tabsRef} providers={visible} issues={issues} active={screen} onSelect={navigate} now={now} thresholds={data.settings}
          refreshing={refreshing} onRefresh={() => refresh()} />
        <div className="main-pane">
          <Topbar
            title={screenTitle}
            sync={footerText(clock, everyText(data.settings.intervalSecs), stale, refreshing, result, data.settings.intervalSecs === 0)}
            syncTitle={tr("statusGenerated", clock)}
            syncTone={syncTone}
            status={refreshing ? tr("checkingLimits") : result ? result.text : stale ? tr("statusDelayed") : ""}
            metric={showMetric ? metric : undefined}
            metricBusy={pending("displayMetric")}
            onMetric={() => settingsActions.setDisplayMetric?.(metric === "used" ? "remaining" : "used")}
            pinned={!!data.windowPinned}
            onPin={() => setting("windowPinned", () => api.setWindowPinned(!data.windowPinned))}
            onClose={() => void run("close", api.hideWindow)}
          />
          {/* The only scroller; every tab shares the frame measured from the 전체 list. */}
          <div
            ref={panelRef}
            id={PANEL_ID}
            role={hiddenDetail ? "region" : "tabpanel"}
            aria-label={hiddenDetail ? providerStatus?.label : undefined}
            aria-labelledby={hiddenDetail ? undefined : tabDomId(screenKey)}
            className="canvas panel-scroll"
          >
            <div key={screenKey} className="canvas-inner">
              {screen.name === "provider" && providerStatus ? (
                <ProviderPage key={providerStatus.provider} status={providerStatus} settings={data.settings} focusAccounts={focusAccounts} refreshing={refreshing} now={now} saving={data.settings.accountSaving} actions={actions} />
              ) : screen.name === "settings" ? (
                <SettingsPanel data={data} actions={settingsActions} />
              ) : screen.name === "alerts" ? (
                <Notifications issues={issues} actions={actions} onDismiss={i => dismissIssues([i])} onClearAll={() => dismissIssues(issues.filter(i => i.dismissable))}
                  onUndo={undoDismissal} undoCount={undo.count} hiddenCount={countDismissedAlerts(reconciled) + Object.keys(pruned).length}
                  onRestore={() => { setDismissedAlerts(restoreDismissedAlerts()); saveHiddenIssues({}); setHidden({}); undo.history.forget(e => e.kind === "alert" || e.kind === "state"); }} />
              ) : (
                <div ref={homeRef} className="shrink-0">
                  <Home refreshing={refreshing} data={data} now={now} actions={actions} />
                </div>
              )}
            </div>
          </div>
        </div>
      </div>

      {/* New problems, announced once (the bell badge stays silent). */}
      <span role="status" aria-live="polite" className="sr-only">
        {announcement}
      </span>

      {confirmation ? (
        <ContentDialog
          title={tr(confirmation.kind === "remove" ? "deleteSavedSignIn" : "disableSavingTitle")}
          primary={tr(confirmation.kind === "remove" ? "deleteAction" : "turnOffSaving")}
          focusCancel onPrimary={confirmChange} onClose={() => setConfirmation(null)}
        >
          <p className="break-words">{confirmation.kind === "remove" ? tr("deleteConfirm", confirmation.name) : tr("disableSavingBody")}</p>
        </ContentDialog>
      ) : null}
    </main>
  );
}

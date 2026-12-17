/* global window, navigator, location */
// Injected only into the standalone layout test's loopback page. All data is invented.
export function installFixture() {
  let lang = "ko",
    scenario = "rich",
    revision = 0,
    callback = 0;
  const callbacks = new Map();
  const listeners = new Map();
  const emit = (event, payload) => {
    for (const [handler, name] of listeners)
      if (name === event) callbacks.get(handler)?.({ event, id: handler, payload });
  };
  let refreshes = 0;
  let copied = "",
    positionResets = 0;
  const resetsAtQuit = [];
  const displayDefaults = {
    onboardingCompleted: true,
    displayMetric: "remaining",
    theme: "system",
    resetAlerts: false,
    overlayOpacity: 100,
    readoutMode: "overlay",
    allowAgyCli: true,
    warnPercent: 20,
    criticalPercent: 5,
    globalShortcut: null,
    overlayMonitor: null,
    hiddenProviders: [],
    pollingDisabled: [],
    mutedAlerts: [],
    accountAliases: {},
  };
  let display = { ...displayDefaults };
  let windowPinned = false,
    updateInfo = null,
    lastRefreshResult = null,
    clearedLeftovers = false;
  const dismissedNotices = new Set();
  const overrides = new Map();
  const savedReadings = new Map();
  const removedAccounts = new Set();
  let nextAction = "success",
    release;
  const activeAccounts = new Map();
  const wait = () =>
    new Promise((resolve) => {
      release = resolve;
    });
  let now = Date.now();
  let savedCheckedAt = new Date(now - 60000).toISOString();
  const time = (delta) => new Date(now + delta).toISOString();
  function provider(id, i) {
    const switched = activeAccounts.has(id);
    const accountId = activeAccounts.get(id) ?? "saved-0";
    const homes = ["personal-default", "work-account-2", "shared-testing-profile"].map((name, n) => {
      const path = "C:\\Users\\someone-with-a-long-name\\AppData\\Roaming\\" + id + "-profiles\\" + name;
      return {
        id: path,
        path,
        masked: path.replace("someone-with-a-long-name", "s••••e"),
        active: n === 0,
        pinned: i === 0 && n === 0,
      };
    });
    const windows = [
      "Premium models with extended context",
      "ExperimentalModelWithExtendedContextWindowForEnterpriseResearchV3",
      "Weekly engineering workspace limit",
      "Advanced reasoning models for research teams",
    ].map((label, n) => ({
      id: "window-" + n,
      label,
      utilization: [87, 99, 38, 97][n],
      windowMinutes: n ? 10080 : 300,
      resetsAt: time(n === 2 ? -9000 : 5400000),
      observedAt: time(n === 0 || n === 3 ? 0 : -240000),
      source: n === 1 || n === 2 ? "local" : "live",
      freshness: ["fresh", "stale", "expired", "fresh"][n],
    }));
    const accounts = Array.from({ length: 6 }, (_, n) => ({
      id: "saved-" + n,
      email: "billing-administrator-" + n + "@engineering.department.example.test",
      organization: "International Research and Engineering Operations Division",
      plan: "Pro",
      maskedId: "fixture-" + n,
      current: "saved-" + n === accountId,
      checkedAt: savedCheckedAt,
      savedAt: time(-600000),
      storageState: n === 5 ? "unreadable" : "ok",
      alias: display.accountAliases[id + ":saved-" + n] ?? null,
      windows:
        n === 3
          ? []
          : n === 4
            ? [windows[2]]
            : n === 1
              ? [windows[0], windows[2], { ...windows[1], id: "other-model" }]
              : windows,
    }));
    const p = {
      provider: id,
      label: ["Claude Code", "Codex CLI", "Antigravity CLI"][i],
      installed: true,
      authenticated: true,
      authState: "ok",
      authError: null,
      activeAccountId: accountId,
      account: {
        email: accounts.find((a) => a.current)?.email,
        plan: "EnterpriseResearchAndEngineeringExtendedContextWorkspacePlanTier03",
      },
      windows,
      accounts,
      fetchState: "idle",
      lastAttemptAt: time(0),
      lastSuccessAt: time(-60000),
      retryAt: null,
      error: null,
      storageError: null,
      recoveryPending: false,
      homes,
      home: homes[0].path,
      pinnedHome: i === 0 ? homes[0].id : null,
      taskbar: true,
      taskbarWindow: i === 1 ? windows[1].id : null,
      taskbarWindowMissing: i === 2,
      resetAlertsPaused: scenario === "errors" && i === 1,
      checkingSavedAccounts: false,
      cliRunning: scenario === "rich",
      pollingEnabled: !display.pollingDisabled.includes(id),
      alertsMuted: display.mutedAlerts.includes(id),
      hidden: display.hiddenProviders.includes(id),
      customHomes: [],
    };
    if (scenario === "errors" || (switched && scenario === "restore"))
      p.error = { code: "network", message: "The fixture lookup failed.", retryable: true, retryAfter: null };
    if (scenario === "errors") {
      if (i === 0)
        Object.assign(p, {
          installed: false,
          authenticated: false,
          authState: "missing",
          account: null,
          windows: [],
          accounts: [],
          homes: [],
          pinnedHome: null,
        });
      if (i === 1)
        Object.assign(p, {
          authenticated: false,
          authState: "unreadable",
          authError: "Fixture sign-in could not be read.",
          storageError: "Fixture storage error.",
          recoveryPending: true,
          windows: [],
          accounts: [],
        });
      if (i === 2)
        Object.assign(p, { fetchState: "backoff", retryAt: time(90000), taskbar: false, windows: [] });
    }
    if (scenario === "loading")
      Object.assign(p, { windows: [], fetchState: "loading", lastSuccessAt: null, accounts: [] });
    if (scenario === "auto-long")
      Object.assign(p, {
        taskbarWindow: null,
        home: homes[0].path + "\\archive\\enterprise-research-account-profile-with-extended-name",
      });
    if (scenario === "restore" && !switched)
      Object.assign(p, {
        authenticated: false,
        authState: "missing",
        activeAccountId: null,
        account: null,
        windows: [],
        accounts: accounts.map((a) => ({ ...a, current: false })),
      });
    if (scenario === "clean")
      Object.assign(p, { windows: [{ ...windows[0], utilization: 1 }], taskbarWindowMissing: false });
    if (scenario === "unknown")
      Object.assign(p, {
        authState: "unidentified",
        authenticated: false,
        home: null,
        account: null,
        windows: [],
        accounts: [],
        pinnedHome: homes[2].path,
        homes: [homes[1]],
      });
    if (scenario === "quiet" || scenario === "only-recovery")
      Object.assign(p, {
        windows: [{ ...windows[0], utilization: 1 }],
        taskbarWindowMissing: false,
        recoveryPending: scenario === "only-recovery" && i === 1,
      });
    if (["typical", "accounts", "reauth", "other-loading", "stuck"].includes(scenario)) {
      const names = {
        en: ["5 hours", "Weekly"],
        ko: ["5시간", "주간"],
        ja: ["5時間", "週間"],
        zh: ["5 小时", "每周"],
      }[lang];
      p.label = ["Claude Code", "Codex", "Antigravity"][i];
      p.account = { email: "name@example.com", plan: "Pro" };
      p.windows = windows.slice(0, 2).map((w, n) => ({
        ...w,
        label: names[n],
        source: "live",
        freshness: "fresh",
        observedAt: time(0),
        utilization: n ? 18 : [71, 26, 82][i],
        resetsAt: time((n ? 4320 : 180) * 60000),
      }));
      p.accounts = accounts.slice(0, 2).map((a, n) => ({
        ...a,
        email: n ? "work@example.com" : p.account.email,
        organization: "",
        windows: p.windows,
        savedAt: time(-600000),
      }));
      p.taskbarWindow = null;
      p.taskbarWindowMissing = false;
      if (scenario === "other-loading" && i === 1) p.fetchState = "loading";
      if (scenario === "stuck" && i === 0) {
        p.fetchState = "loading";
        p.lastAttemptAt = time(-90000);
      }
      if (scenario === "reauth" && i === 0) {
        p.error = { code: "expired", message: "Session expired", retryable: false, retryAfter: null };
        p.lastSuccessAt = time(-5 * 86400000);
        p.account = { email: "studio@example.com", plan: "Max" };
        p.windows = p.windows.map((w, n) => ({
          ...w,
          label: [names[1], names[1] + " · Fable"][n],
          utilization: [73, 59][n],
          observedAt: p.lastSuccessAt,
          freshness: "stale",
          resetsAt: time(86400000),
        }));
        p.accounts = [{ ...p.accounts[0], ...p.account, windows: p.windows }];
      }
      if (scenario === "accounts" && i === 2) {
        p.account = { email: "seoul.design@example.com", plan: "Antigravity" };
        p.accounts = ["archive.work", "seoul.design", "mina.park", "team.studio", "projects"].map(
          (prefix, n) => {
            const checkedAt = time(-[6, 0, 4, 6, 3][n] * 86400000);
            return {
              ...p.accounts[0],
              id: "saved-" + n,
              current: n === 1,
              checkedAt,
              email: prefix + "@example.com",
              plan: "Antigravity",
              checkError: n === 4 ? "expired" : null,
              windows: [
                {
                  ...p.windows[0],
                  observedAt: checkedAt,
                  label: (n === 3 ? "Claude · GPT-OSS" : "Gemini") + " · " + names[1],
                  utilization: [0, 100, 1, 0, 22][n],
                  source: n === 1 ? "live" : "local",
                  freshness: n === 1 ? "fresh" : "stale",
                },
              ],
            };
          },
        );
        p.activeAccountId = "saved-1";
        p.windows = p.accounts[1].windows;
      }
      p.homes = [homes[0]];
      p.pinnedHome = null;
    }
    Object.assign(p, overrides.get(id));
    p.accounts = p.accounts
      .filter((a) => !removedAccounts.has(id + ":" + a.id))
      .map((a) => ({ ...a, ...savedReadings.get(id + ":" + a.id) }));
    return p;
  }
  function snapshot() {
    now = Date.now();
    const saving = !["off", "unknown"].includes(scenario),
      errors = scenario === "errors";
    const interval = scenario === "stuck" ? 0 : errors ? 300 : 1800;
    const text = {
      ko: "화면 위에 표시 중입니다.",
      en: "Showing in the on-screen overlay.",
      zh: "正在悬浮窗中显示。",
      ja: "オーバーレイに表示しています。",
    };
    return {
      appVersion: "0.4.0",
      revision: ++revision,
      generatedAt: time(errors ? -3600000 : 0),
      locale: lang,
      accountSavingLeftover: clearedLeftovers ? 0 : scenario === "unknown" ? null : saving ? 0 : 2,
      settings: {
        intervalSecs: interval,
        notifications: false,
        language: lang,
        autostart: false,
        accountSaving: saving,
        ...display,
      },
      windowPinned,
      updateInfo,
      lastRefreshResult,
      monitors: [
        { index: 0, name: "Primary display", primary: true },
        { index: 1, name: "Second display", primary: false },
      ],
      widget: {
        code: errors ? "overlay_failed" : "overlay",
        surface: errors || display.readoutMode === "off" ? "none" : "overlay",
        reason: null,
        message: errors ? "Fixture readout failure." : text[lang],
      },
      notificationError: errors ? "Fixture notification error." : null,
      notices: (scenario === "quiet"
        ? [{ id: 9, level: "info", message: "Completed a synthetic refresh." }]
        : [
              "clean",
              "empty",
              "only-recovery",
              "typical",
              "reauth",
              "accounts",
              "stuck",
              "other-loading",
            ].includes(scenario)
          ? []
          : [
              { id: 9, level: "info", message: "Completed a synthetic refresh." },
              { id: 10, level: "error", message: "Fixture operation failed." },
            ]
      ).filter((n) => !dismissedNotices.has(n.id)),
      providers: scenario === "empty" ? [] : ["claude", "codex", "agy"].map(provider),
    };
  }
  const push = () => {
    const data = snapshot();
    emit("status", data);
    return data;
  };
  window.fixture = {
    set(state, language = lang) {
      scenario = state;
      savedCheckedAt = new Date(Date.now() - 60000).toISOString();
      lang = language;
      activeAccounts.clear();
      display = { ...displayDefaults };
      clearedLeftovers = false;
      updateInfo = null;
      lastRefreshResult = null;
      windowPinned = false;
      overrides.clear();
      savedReadings.clear();
      removedAccounts.clear();
      dismissedNotices.clear();
      if (state === "onboarding") display.onboardingCompleted = false;
      if (state === "fallback") display.readoutMode = "taskbar";
      if (state === "readout-off") display.readoutMode = "off";
      return push();
    },
    navigate: (route) => emit("navigate", route),
    refreshCount: () => refreshes,
    positionResets: () => positionResets,
    resetsAtQuit: () => [...resetsAtQuit],
    copied: () => copied,
    next(value) {
      nextAction = value;
    },
    finish() {
      release?.();
    },
    disconnected() {
      emit("status", {});
    },
  };
  Object.defineProperty(navigator, "clipboard", {
    value: {
      writeText: async (text) => {
        copied = text;
      },
    },
    configurable: true,
  });
  if (location.hash === "#error")
    Object.defineProperty(navigator, "language", { value: "en-US", configurable: true });
  window.isTauri = true;
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  window.__TAURI_INTERNALS__ = {
    transformCallback(fn) {
      callbacks.set(++callback, fn);
      return callback;
    },
    async invoke(cmd, args = {}) {
      if (cmd === "set_account_alias") await new Promise((resolve) => setTimeout(resolve, 60));
      if (cmd === "plugin:event|listen") {
        listeners.set(args.handler, args.event);
        return args.handler;
      }
      if (cmd === "plugin:event|unlisten") {
        listeners.delete(args.eventId);
        return;
      }
      if (cmd === "quit_app") {
        resetsAtQuit.push(positionResets);
        return;
      }
      if (["set_window_aspect", "set_dialog_open", "hide_window", "open_login_terminal"].includes(cmd)) return;
      if (cmd === "check_saved_accounts") {
        const service = snapshot().providers.find((p) => p.provider === args.provider);
        if (!service) throw Error("Unknown fixture provider: " + args.provider);
        const inactive = service.accounts.filter((a) => !a.current && a.storageState === "ok");
        if (!inactive.length || service.checkingSavedAccounts) return snapshot();
        const setChecking = (checkingSavedAccounts) =>
          overrides.set(args.provider, { ...overrides.get(args.provider), checkingSavedAccounts });
        setChecking(true);
        const initial = push();
        window.setTimeout(() => {
          const checkedAt = new Date().toISOString();
          for (const [index, account] of inactive.entries()) {
            savedReadings.set(service.provider + ":" + account.id, {
              checkedAt,
              windows: [
                {
                  ...service.windows[0],
                  id: "fixture-saved-limit",
                  label: "Weekly",
                  windowMinutes: 10080,
                  resetsAt: time(86400000),
                  utilization: 32 + index,
                  observedAt: checkedAt,
                  source: "local",
                  freshness: "fresh",
                },
              ],
            });
          }
          setChecking(false);
          push();
        }, 0);
        return initial;
      }
      if (cmd === "get_status" && args.force) {
        refreshes++;
        lastRefreshResult = { attempted: args.provider ? 1 : 3, skippedReason: null };
      }
      if (cmd === "get_status" && !args.force) {
        const boot = location.hash.slice(1);
        if (boot === "loading") await wait();
        if (boot === "error")
          throw Error(
            "Unable to open C:\\Users\\fixture\\AppData\\Roaming\\profiles\\" +
              "0123456789abcdef".repeat(8) +
              ".json",
          );
        return snapshot();
      }
      const action = nextAction;
      nextAction = "success";
      if (action.startsWith("wait")) await wait();
      if (action.endsWith("failure")) throw Error("The requested fixture command failed.");
      if (cmd === "get_diagnostics") return "Fixture diagnostics\n" + "synthetic-identifier-".repeat(10);
      const providerOption = (key, value) =>
        overrides.set(args.provider, { ...overrides.get(args.provider), [key]: value });
      switch (cmd) {
        case "get_status":
        case "test_notification":
          break;
        case "switch_account":
          activeAccounts.set(args.provider, args.id);
          break;
        case "remove_account":
          removedAccounts.add(args.provider + ":" + args.id);
          break;
        case "set_taskbar":
          providerOption("taskbar", args.visible);
          break;
        case "set_taskbar_window":
          providerOption("taskbarWindow", args.window);
          break;
        case "set_home_pin":
          providerOption("pinnedHome", args.home);
          break;
        case "discard_recovery":
        case "recover_switch":
          providerOption("recoveryPending", false);
          break;
        case "set_provider_options": {
          for (const [arg, setting, inverse] of [
            ["hidden", "hiddenProviders", false],
            ["pollingEnabled", "pollingDisabled", true],
            ["alertsMuted", "mutedAlerts", false],
          ]) {
            if (typeof args[arg] !== "boolean") continue;
            display[setting] = display[setting].filter((id) => id !== args.provider);
            if (args[arg] !== inverse) display[setting].push(args.provider);
          }
          break;
        }
        case "set_account_alias": {
          const key = args.provider + ":" + args.id;
          const aliases = { ...display.accountAliases };
          const value = args.alias?.trim();
          if (value && Array.from(value).length > 64) throw Error("Nickname exceeds 64 characters.");
          if (value) aliases[key] = value;
          else delete aliases[key];
          display.accountAliases = aliases;
          break;
        }
        case "set_account_saving": {
          display.accountSaving = args.enabled;
          if (!args.enabled) clearedLeftovers = true;
          break;
        }
        case "clear_leftover_accounts":
          clearedLeftovers = true;
          break;
        case "add_custom_home":
        case "remove_custom_home": {
          const custom = new Set(overrides.get(args.provider)?.customHomes ?? []);
          if (cmd === "add_custom_home") custom.add(args.path ?? "C:\\Fixture\\profiles\\added");
          else custom.delete(args.path);
          providerOption("customHomes", [...custom]);
          break;
        }
        case "set_autostart":
          display.autostart = args.enabled;
          break;
        case "set_interval":
          display.intervalSecs = args.secs;
          break;
        case "set_notifications":
          display.notifications = args.enabled;
          break;
        case "set_alert_thresholds":
          Object.assign(display, { warnPercent: args.warnPercent, criticalPercent: args.criticalPercent });
          break;
        case "set_allow_agy_cli":
          display.allowAgyCli = args.enabled;
          break;
        case "set_display_metric":
          display.displayMetric = args.metric;
          break;
        case "set_theme":
          display.theme = args.theme;
          break;
        case "set_overlay_monitor":
          display.overlayMonitor = args.monitor;
          break;
        case "set_global_shortcut":
          display.globalShortcut = args.shortcut;
          break;
        case "set_window_pinned":
          windowPinned = args.pinned;
          break;
        case "complete_onboarding": {
          const { hiddenProviders, ...choices } = args;
          Object.assign(display, choices, { onboardingCompleted: true });
          if (Array.isArray(hiddenProviders)) display.hiddenProviders = [...hiddenProviders];
          break;
        }
        case "dismiss_notices":
          args.ids.forEach((id) => dismissedNotices.add(id));
          break;
        case "check_for_updates":
          updateInfo = {
            current: "0.4.0",
            latest: "0.4.0",
            available: false,
            error: null,
            url: null,
            checkedAt: time(0),
          };
          break;
        case "set_reset_alerts":
          display.resetAlerts = args.enabled;
          break;
        case "set_overlay_opacity":
          display.overlayOpacity = args.percent;
          break;
        case "set_readout_mode":
          display.readoutMode = args.mode;
          break;
        case "reset_overlay_position":
          positionResets++;
          break;
        case "set_language":
          lang = args.language;
          break;
        default:
          throw Error("Unsupported fixture IPC: " + cmd);
      }
      return push();
    },
  };
}

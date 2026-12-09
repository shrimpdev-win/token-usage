use crate::i18n::{Message as M, Text as T};
pub mod accounts;
pub mod agy;
pub mod aspect;
pub mod backend;
pub mod clock;
pub mod codex_store;
pub mod flyout;
pub mod http;
pub mod icons;
pub mod i18n;
pub mod live;
pub mod monitor;
pub mod paths;
pub mod process;
pub mod provider;
pub mod secure;
pub mod taskbar;
mod readout;
use readout::{Mode as ReadoutMode, Position};

use backend::Refresh;
use i18n::Language;
use provider::Provider;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        mpsc::{self, RecvTimeoutError, Sender},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::{
    menu::{CheckMenuItem, Menu, MenuItem, MenuItemKind, PredefinedMenuItem, Submenu},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    window::{ProgressBarState, ProgressBarStatus},
    AppHandle, Emitter, Manager, Wry,
};
use tauri_plugin_notification::NotificationExt;

/// Tracks local operations which can change settings, saved logins or the recovery
/// journal. Network requests run outside this gate so they cannot hold up quit.
#[derive(Default)]
struct LocalWork {
    state: Mutex<(bool, usize)>,
    idle: std::sync::Condvar,
}
struct Operation<'a>(&'a LocalWork);
impl LocalWork {
    fn enter(&self) -> Option<Operation<'_>> {
        let mut state = lock(&self.state);
        if state.0 { return None; }
        state.1 += 1;
        Some(Operation(self))
    }
    fn close(&self) -> bool {
        let mut state = lock(&self.state);
        !std::mem::replace(&mut state.0, true)
    }
    fn wait_idle(&self) {
        drop(self.idle.wait_while(lock(&self.state), |s| s.1 > 0).unwrap_or_else(|e| e.into_inner()));
    }
}
impl Drop for Operation<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.1 -= 1;
        if state.1 == 0 { self.0.idle.notify_all(); }
    }
}
static LOCAL_WORK: std::sync::LazyLock<LocalWork> = std::sync::LazyLock::new(LocalWork::default);

#[test]
fn quit_waits_for_local_work_and_rejects_new_commands() {
    let work = LocalWork::default();
    let active = work.enter().unwrap();
    assert!(work.close());
    assert!(work.enter().is_none());
    std::thread::scope(|s| {
        let waiter = s.spawn(|| work.wait_idle());
        assert!(!waiter.is_finished());
        drop(active);
        waiter.join().unwrap();
    });
}

/// Passed by the login autostart entry: start in the tray without showing the window.
const HIDDEN_ARG: &str = "--hidden";
const TRAY_ID: &str = "main";
const DEFAULT_INTERVAL_SECS: u64 = 1800;
const INTERVALS: [(u64, T); 7] = [
    (0, T::ManualInterval), (60, T::OneMinute), (120, T::TwoMinutes),
    (300, T::FiveMinutes), (900, T::FifteenMinutes), (DEFAULT_INTERVAL_SECS, T::ThirtyMinutes), (3600, T::OneHour),
];

fn supported_interval(secs: u64) -> bool {
    INTERVALS.iter().any(|(value, _)| *value == secs)
}

/// User settings (roaming `settings.json`). Shared by the app window and the tray menu.
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase", default)]
struct Settings {
    language: Language,
    interval_secs: u64,
    taskbar_hidden: BTreeSet<String>,
    taskbar_window: BTreeMap<String, String>,
    /// None: never chosen (installs from before the setting keep saved logins).
    save_accounts: Option<bool>,
    notifications: bool,
    reset_alerts: bool,
    overlay_opacity: u8,
    #[serde(rename = "readoutMode", alias = "readout_mode")]
    readout_mode: ReadoutMode,
    overlay_position: Option<Position>,
    home_pins: BTreeMap<String, String>,
    onboarding_completed: Option<bool>,
    display_metric: String,
    theme: String,
    warn_percent: u8,
    critical_percent: u8,
    allow_agy_cli: bool,
    global_shortcut: Option<String>,
    hidden_providers: BTreeSet<String>,
    polling_disabled: BTreeSet<String>,
    muted_alerts: BTreeSet<String>,
    overlay_monitor: Option<usize>,
    account_aliases: BTreeMap<String, String>,
    custom_homes: BTreeMap<String, Vec<String>>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::System,
            interval_secs: DEFAULT_INTERVAL_SECS,
            taskbar_hidden: BTreeSet::new(),
            taskbar_window: BTreeMap::new(),
            save_accounts: None,
            notifications: false,
            reset_alerts: false,
            overlay_opacity: 100,
            readout_mode: ReadoutMode::Taskbar,
            overlay_position: None,
            home_pins: BTreeMap::new(),
            onboarding_completed: None,
            display_metric: "remaining".into(),
            theme: "system".into(),
            warn_percent: 20,
            critical_percent: 5,
            allow_agy_cli: true,
            global_shortcut: None,
            hidden_providers: Default::default(),
            polling_disabled: Default::default(),
            muted_alerts: Default::default(),
            overlay_monitor: None,
            account_aliases: Default::default(),
            custom_homes: Default::default(),
        }
    }
}

impl Settings {
    fn deliver_limit_alerts(&self, monitor: &Mutex<monitor::Monitor>, providers: &Value,
        send: impl FnMut(monitor::Alert) -> Result<(), String>) -> Option<Vec<String>> {
        lock(monitor).observe_with_alerts_at(providers, accounts::now_ms(), &chrono::Local,
            monitor::AlertPreferences { low: self.notifications, reset: self.reset_alerts,
                warn_percent: self.warn_percent.into(), critical_percent: self.critical_percent.into(), muted_providers: self.muted_alerts.clone() }, send)
    }
}

#[test]
fn quota_delivery_requires_an_explicit_opt_in() {
    let monitor = Mutex::new(monitor::Monitor::default());
    let providers = json!([{"provider":"codex","activeAccountId":"test","windows":[
        {"id":"short","freshness":"fresh","utilization":81},
        {"id":"weekly","freshness":"fresh","utilization":96}
    ]}]);
    for settings in [Settings::default(), parse_settings(b"{}").unwrap(),
        parse_settings(br#"{"notifications":false}"#).unwrap()] {
        assert!(settings.deliver_limit_alerts(&monitor, &providers, |_| panic!("unexpected Windows notification")).is_none());
    }
    let enabled = parse_settings(br#"{"notifications":true}"#).unwrap();
    let mut sent = 0;
    enabled.deliver_limit_alerts(&monitor, &providers, |_| { sent += 1; Ok(()) });
    assert_eq!(sent, 2);
}

/// In a smoke instance the OS adapters are never called.
struct DesktopEffects {
    simulated_autostart: Option<Mutex<bool>>,
}
impl DesktopEffects {
    fn new(fixture: bool) -> Self { Self { simulated_autostart: fixture.then(|| Mutex::new(false)) } }

    fn autostart(&self, os: impl FnOnce() -> Result<bool, M>) -> Result<bool, M> {
        match &self.simulated_autostart { Some(value) => Ok(*lock(value)), None => os() }
    }
    fn set_autostart(&self, enabled: bool, os: impl FnOnce() -> Result<(), M>) -> Result<(), M> {
        match &self.simulated_autostart {
            Some(value) => { *lock(value) = enabled; Ok(()) }
            None => os(),
        }
    }
    fn notify(&self, os: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        if self.simulated_autostart.is_some() { Ok(()) } else { os() }
    }
}

#[test]
fn fixture_autostart_and_notifications_never_call_windows() {
    let effects = DesktopEffects::new(true);
    assert!(!effects.autostart(|| panic!("OS read")).unwrap());
    effects.set_autostart(true, || panic!("OS write")).unwrap();
    assert!(effects.autostart(|| panic!("OS read")).unwrap());
    effects.notify(|| panic!("OS notification")).unwrap();
}

type WindowMigration = (String, String, String);

#[derive(Default)]
struct WindowMigrationTracker {
    failed: BTreeSet<WindowMigration>,
}

impl WindowMigrationTracker {
    fn pending(&self, migrations: &[WindowMigration]) -> Vec<WindowMigration> {
        migrations.iter().filter(|m| !self.failed.contains(*m)).cloned().collect()
    }

    fn record_failure(&mut self, migrations: impl IntoIterator<Item = WindowMigration>) {
        self.failed.extend(migrations);
    }

    fn on_settings_changed(&mut self) {
        self.failed.clear();
    }
}

struct App {
    backend: Mutex<backend::Backend>,
    monitor: Mutex<monitor::Monitor>,
    published_revision: Mutex<u64>,
    settings: Mutex<Settings>,
    settings_path: PathBuf,
    monitor_path: PathBuf,
    monitor_dirty: Mutex<bool>,
    update_info: Mutex<Option<Value>>,
    last_refresh: Mutex<Option<Value>>,
    backup_notice: Mutex<Option<PathBuf>>,
    shortcut: Mutex<Option<RegisteredShortcut>>,
    /// Serializes changes that also affect the backend or OS widget.
    settings_lock: Mutex<()>,
    failed_window_migrations: Mutex<WindowMigrationTracker>,
    account_changes: AccountChanges,
    wake: Sender<PollWake>,
    next_reset: Mutex<Option<i64>>,
    language_lock: std::sync::RwLock<()>,
    last_notification_error: Mutex<Option<String>>,
    known_autostart: Mutex<AutostartCache>,
    /// Test instances: no taskbar readout, no OS notifications.
    fixture: bool,
    desktop: DesktopEffects,
    menu: Menu<Wry>,
    quick_accounts: Mutex<Vec<QuickAccount>>,
    interval_items: Vec<(u64, CheckMenuItem<Wry>)>,
    mode_items: Vec<(ReadoutMode, CheckMenuItem<Wry>)>,
}
type Shared = Arc<App>;

fn next_reset(providers: &[Value]) -> Option<i64> {
    providers.iter().flat_map(|p| p["windows"].as_array().into_iter().flatten())
        .filter(|w| w["freshness"] != "expired")
        .filter_map(|w| accounts::timestamp(&w["resetsAt"])).min()
}

#[test]
fn next_display_deadline_uses_the_earliest_unexpired_window() {
    let p = json!({"windows":[{"resetsAt":10,"freshness":"expired"},{"resetsAt":30,"freshness":"fresh"}]});
    let q = json!({"windows":[{"resetsAt":20,"freshness":"stale"},{"resetsAt":null,"freshness":"fresh"}]});
    assert_eq!(next_reset(&[p, q]), Some(20_000));
    assert_eq!(next_reset(&[json!({"windows":[]})]), None);
}

#[derive(Default)]
struct AccountChanges([Mutex<()>; 3]);
impl AccountChanges {
    fn start(&self, p: Provider) -> Result<std::sync::MutexGuard<'_, ()>, String> {
        let index = match p { Provider::Claude => 0, Provider::Codex => 1, Provider::Agy => 2 };
        match self.0[index].try_lock() {
            Ok(g) => Ok(g),
            Err(std::sync::TryLockError::Poisoned(e)) => Ok(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => Err(T::AccountBusy.get().into()),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // A panic elsewhere must not leave the app permanently unusable.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn settings(app: &AppHandle) -> Settings {
    lock(&app.state::<Shared>().settings).clone()
}

fn should_fetch_profile(live_usage: bool, job: &live::Job, usage_succeeded: bool) -> bool {
    live_usage
        && job.token.is_some()
        && (job.want_profile || job.want_email)
        && (!job.expired || (job.provider == Provider::Claude && usage_succeeded))
}

fn spawn_profile(app: &AppHandle, state: &Shared, http: &Arc<dyn http::Http>, userinfo: Option<String>, job: &live::Job, ticket: &backend::Ticket) {
    if !lock(&state.backend).start_profile(ticket) {
        return;
    }
    let (app, state, http, profile_job, profile_ticket) = (app.clone(), state.clone(), http.clone(), job.clone(), ticket.clone());
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match (profile_job.provider, userinfo.as_deref()) {
            (Provider::Agy, Some(url)) => agy::fetch_email(http.as_ref(), url, &profile_job),
            _ => live::fetch_profile(http.as_ref(), &profile_job),
        }))
            .unwrap_or_else(|_| Err(live::FetchError::new("internal", T::ProfileInterrupted, true)));
        let Some(_operation) = LOCAL_WORK.enter() else { return };
        let applied = lock(&state.backend).finish_profile(profile_ticket, result);
        if applied {
            publish(&app);
        }
    });
}

#[test]
fn expired_tokens_wait_for_usage_success_before_fetching_profile() {
    let mut job = live::Job {
        provider: Provider::Claude, token: Some("t".into()), account_id: None, expired: true,
        want_profile: true, agy_project: None, want_email: false,
    };
    assert!(!should_fetch_profile(true, &job, false));
    assert!(should_fetch_profile(true, &job, true));
    assert!(!should_fetch_profile(false, &job, true));
    job.expired = false;
    assert!(should_fetch_profile(true, &job, false));

    // Expired agy token must NOT trigger Google userinfo even after `agy -p /usage` succeeds.
    let mut agy_job = live::Job {
        provider: Provider::Agy, token: Some("expired-agy".into()), account_id: None, expired: true,
        want_profile: false, agy_project: None, want_email: true,
    };
    assert!(!should_fetch_profile(true, &agy_job, false));
    assert!(!should_fetch_profile(true, &agy_job, true));
    agy_job.expired = false;
    assert!(should_fetch_profile(true, &agy_job, true));
}

/// Look up one provider in the background. Concurrent requests for the same provider are
/// merged by the backend into one follow-up; the result is published as soon as it lands.
fn trigger(app: &AppHandle, provider: Provider, cause: Refresh) {
    let Some(state) = app.try_state::<Shared>() else { return };
    if provider == Provider::Codex { prepare_codex_read(&state); }
    let job = lock(&state.backend).begin_for(provider, cause);
    if let Some(work) = job {
        publish(app);
        run_job(app, work);
    }
}

fn run_job(app: &AppHandle, initial: (live::Job, backend::Ticket)) {
    let state = app.state::<Shared>().inner().clone();
    let app = app.clone();
    std::thread::spawn(move || {
        let mut work = initial;
        loop {
            let Some(operation) = LOCAL_WORK.enter() else { return };
            let (job, ticket) = work;
            let provider = ticket.provider;
            let (http, config) = {
                let b = lock(&state.backend);
                (b.http.clone(), b.config.clone())
            };
            // Binding an opaque credential to its Google subject changes its account key.
            // Finish the quota ticket before starting that identity transition.
            let profile_after_usage = job.expired || ticket.opaque_agy();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if !profile_after_usage && should_fetch_profile(config.live_usage, &job, false) {
                    spawn_profile(&app, &state, &http, config.userinfo_url.clone(), &job, &ticket);
                }
                drop(operation);
                live::fetch_guarded(http.as_ref(), &config, &job, config.clock.now_ms())
            })).unwrap_or_else(|_| Err(live::FetchError::new("internal", T::QuotaInterrupted, true)));
            let Some(_operation) = LOCAL_WORK.enter() else { return };
            let succeeded = result.is_ok();
            let again = lock(&state.backend).finish(ticket.clone(), result);
            publish(&app);
            if profile_after_usage && should_fetch_profile(config.live_usage, &job, succeeded) {
                spawn_profile(&app, &state, &http, config.userinfo_url.clone(), &job, &ticket);
            }
            let _ = state.wake.send(PollWake::Replan);
            let Some(force) = again else { return };
            let Some(next) = lock(&state.backend).begin_for(provider, Refresh::Requested(force)) else { return };
            publish(&app);
            work = next;
        }
    });
}

const SAVED_CHECK_CONCURRENCY: usize = 4;

fn fetch_saved_job(
    http: &dyn http::Http,
    config: &paths::Config,
    key: String,
    job: live::Job,
) -> (String, Result<live::Fetched, live::FetchError>) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        live::fetch_guarded(http, config, &job, config.clock.now_ms())
    }))
    .unwrap_or_else(|_| Err(live::FetchError::new("internal", T::QuotaInterrupted, true)));
    (key, result)
}

fn run_saved_accounts_check(
    app: &AppHandle,
    provider: Provider,
    http: Arc<dyn http::Http>,
    config: paths::Config,
    saved_jobs: Vec<(String, live::Job)>,
) -> bool {
    let state = app.state::<Shared>().inner().clone();
    let app = app.clone();
    std::thread::Builder::new()
        .name("saved-check".into())
        .spawn(move || {
            struct Guard {
                app: AppHandle,
                state: Shared,
                provider: Provider,
                finished: bool,
            }
            impl Drop for Guard {
                fn drop(&mut self) {
                    if !self.finished {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            if let Some(_operation) = LOCAL_WORK.enter() {
                                lock(&self.state.backend).finish_saved_accounts_check(self.provider, Vec::new());
                                publish(&self.app);
                            }
                        }));
                    }
                }
            }

            let mut guard = Guard {
                app: app.clone(),
                state: state.clone(),
                provider,
                finished: false,
            };
            let results = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut results = Vec::with_capacity(saved_jobs.len());
                let mut iter = saved_jobs.into_iter();
                loop {
                    let chunk: Vec<_> = iter.by_ref().take(SAVED_CHECK_CONCURRENCY).collect();
                    if chunk.is_empty() {
                        break;
                    }
                    let mut chunk_iter = chunk.into_iter();
                    if chunk_iter.len() == 1 {
                        if let Some((key, job)) = chunk_iter.next() {
                            results.push(fetch_saved_job(http.as_ref(), &config, key, job));
                        }
                    } else {
                        let chunk_results: Vec<_> = std::thread::scope(|s| {
                            let handles: Vec<_> = chunk_iter
                                .map(|(key, job)| {
                                    let (http, config) = (&http, &config);
                                    s.spawn(move || fetch_saved_job(http.as_ref(), config, key, job))
                                })
                                .collect();
                            handles.into_iter().filter_map(|h| h.join().ok()).collect()
                        });
                        results.extend(chunk_results);
                    }
                }
                results
            }))
            .unwrap_or_default();

            let Some(_operation) = LOCAL_WORK.enter() else {
                guard.finished = true;
                return;
            };
            guard.finished = true;
            lock(&state.backend).finish_saved_accounts_check(provider, results);
            publish(&app);
        })
        .is_ok()
}

fn refresh_all(app: &AppHandle, cause: Refresh) {
    if app.try_state::<Shared>().is_some() { refresh(app, &Provider::ALL, cause); }
}

fn record_manual_refresh(last: &mut Option<Value>, attempted: usize, skipped: Option<&str>) {
    if skipped == Some("in_flight") && last.as_ref().is_some_and(|r| r["attempted"].as_u64().is_some_and(|n| n > 0)) {
        return;
    }
    *last = Some(json!({"attempted": attempted, "skippedReason": skipped}));
}

fn refresh(app: &AppHandle, providers: &[Provider], cause: Refresh) -> Value {
    let state = app.state::<Shared>();
    if providers.contains(&Provider::Codex) { prepare_codex_read(&state); }
    let jobs = {
        let mut backend = lock(&state.backend);
        let jobs: Vec<_> = providers.iter().filter_map(|&p| backend.begin_for(p, cause)).collect();
        if matches!(cause, Refresh::Requested(true)) {
            let skipped = jobs.is_empty().then(|| backend.skip_reason(providers));
            record_manual_refresh(&mut lock(&state.last_refresh), jobs.len(), skipped);
        }
        jobs
    };
    let status = publish(app);
    for job in jobs { run_job(app, job); }
    status
}

fn show(app: &AppHandle) {
    flyout::show(app);
    native_refresh(app, Refresh::Open);
}

/// Tray icon / taskbar readout click: open the flyout, or close it if open.
fn toggle(app: &AppHandle, source: flyout::Anchor) {
    let handle = app.clone();
    flyout::toggle(app, source, move || native_refresh(&handle, Refresh::Open));
}

fn remaining(window: &Value) -> Option<f64> {
    window["utilization"].as_f64().map(|u| 100.0 - u.clamp(0.0, 100.0))
}

fn lowest_window(windows: &[Value]) -> Option<&Value> {
    windows.iter().filter(|w| w["freshness"] != "expired")
        .min_by(|a, b| remaining(a).unwrap_or(101.0).total_cmp(&remaining(b).unwrap_or(101.0)))
        .or_else(|| windows.first())
}

#[test]
fn automatic_readout_ignores_expired_windows_when_possible() {
    let windows = [json!({"id":"old","freshness":"expired","utilization":100}), json!({"id":"week","freshness":"fresh","utilization":82})];
    assert_eq!(lowest_window(&windows).unwrap()["id"], "week");
    assert_eq!(lowest_window(&windows[..1]).unwrap()["id"], "old");
    assert_eq!(readout(&json!({"windows":windows,"taskbarWindow":"old"})).unwrap()["id"], "old");
}

/// The window shown in the taskbar: the picked one if it still exists, else the lowest.
fn readout(p: &Value) -> Option<&Value> {
    let windows = p["windows"].as_array()?;
    p["taskbarWindow"].as_str().and_then(|id| live::window_for_id(windows, id)).or_else(|| lowest_window(windows))
}

fn displayed_percent(w: &Value, used: bool) -> Option<f64> {
    remaining(w).map(|r| if used { 100.0 - (r + 1e-9).floor() } else { r })
}

fn describe(w: &Value, used: bool) -> String {
    match (w["freshness"].as_str(), displayed_percent(w, used)) {
        (Some("expired"), _) => T::CheckNeeded.get().into(),
        (Some("stale"), Some(r)) => M::previous_value(monitor::remaining_text(r)).to_string(),
        (_, Some(r)) => monitor::remaining_text(r),
        _ => "–".into(),
    }
}

fn tray_tooltip(providers: &[Value], used: bool) -> String {
    let mut lines = vec!["Token Usage".to_string()];
    let mut short = lines.clone();
    let mut previous = false;
    let mut extras = Vec::new();
    for p in providers.iter().filter(|p| p["taskbar"] != false && p["hidden"] != true &&
        (p["authenticated"] == true || provider_error(p).is_some())) {
        let Some(service) = p["provider"].as_str().and_then(Provider::parse) else { continue };
        let lowest = p["windows"].as_array().and_then(|w| lowest_window(w));
        let value = lowest.map(|w| describe(w, used));
        let brief = match service { Provider::Claude => "Claude", Provider::Codex => "Codex", Provider::Agy => "Antigravity" };
        if provider_error(p).is_some() {
            let warning = format!("{brief} · {}", T::CheckNeeded.get());
            lines.push(warning.clone());
            short.push(warning);
            continue;
        }
        let stale = lowest.filter(|w| w["freshness"] == "stale").and_then(|w| displayed_percent(w, used));
        let short_value = if let Some(amount) = stale {
            previous = true;
            format!("{}*", monitor::remaining_text(amount))
        } else {
            value.as_deref().unwrap_or("–").to_owned()
        };
        let line = format!("{brief} {short_value}");
        short.push(if taskbar::fits_tooltip_line(&line) { line } else { format!("{brief}\n{short_value}") });
        lines.push(match value {
            Some(value) if used => format!("{} · {} {value}", service.label(), T::UsedShort.get()),
            Some(value) => M::lowest_quota(service.label(), value).to_string(),
            None => M::no_quota(service.label()).to_string(),
        });
        if let (Some(shown), Some(lowest)) = (readout(p), lowest) {
            if shown["id"] != lowest["id"] {
                extras.push((lines.len() - 1, shown));
            }
        }
    }
    // NOTIFYICONDATAW has room for 127 UTF-16 units plus NUL. Keep all services
    // visible and add selected-window details only when the complete phrase fits.
    let size = |lines: &[String]| lines.iter().map(|s| s.encode_utf16().count()).sum::<usize>() + lines.len() - 1;
    if size(&lines) > 127 || lines.iter().skip(1).any(|line| !taskbar::fits_tooltip_line(line)) {
        short.insert(1, if used { T::UsedShort } else { T::LowestRemaining }.get().into());
        if previous { short.push(format!("* {}", T::PreviousReading.get())); }
        lines = short;
        // The heading shifts service rows by one.
        for (row, _) in &mut extras { *row += 1; }
    }
    for (i, shown) in extras {
        let label = M::shown_quota(shown["label"].as_str().unwrap_or_default(), "").to_string();
        let label = label.trim_start_matches(" · ").trim_end();
        let value = describe(shown, used);
        let detail = format!("{label} {value}");
        if size(&lines) + 1 + detail.encode_utf16().count() > 127 { continue; }
        if taskbar::fits_tooltip_line(&detail) { lines[i].push_str(&format!("\n{detail}")); }
        else if taskbar::fits_tooltip_line(label) && taskbar::fits_tooltip_line(&value) {
            lines[i].push_str(&format!("\n{label}\n{value}"));
        }
    }
    if lines.len() == 1 && !providers.iter().any(|p| p["authenticated"] == true) {
        lines.push(T::ClickToSignIn.get().into());
    }
    lines.join("\n")
}

#[test]
fn tooltip_keeps_all_services_and_complete_utf16_strings() {
    for locale in [i18n::Locale::Ko, i18n::Locale::En, i18n::Locale::Zh, i18n::Locale::Ja] {
        i18n::with_locale(locale, || {
            let providers = Provider::ALL.map(|p| json!({"provider":p.id(), "authenticated":true,
                "taskbarWindow":"week", "windows":[{"id":"first","utilization":99.4,"freshness":"stale"},
                {"id":"week","label":"😀".repeat(70),"utilization":20}]}));
            let tooltip = tray_tooltip(&providers, false);
            assert!(tooltip.contains("Claude") && tooltip.contains("Codex"));
            assert!(tooltip.contains("agy") || tooltip.contains("Antigravity"));
            assert!(tooltip.encode_utf16().count() <= 127);
            assert!(!tooltip.contains('😀'));
        });
    }
}

/// Tray tooltip (lowest per service, plus the taskbar's choice when different) and the
/// taskbar readout.
fn provider_error(p: &Value) -> Option<&str> {
    p["authError"].as_str().or_else(|| p["error"]["message"].as_str())
        .or_else(|| (p["authState"] == "unreadable" || p["recoveryPending"] == true || p["error"].is_object()).then(|| T::CheckNeeded.get()))
}

fn widget_tooltip(provider: Provider, p: &Value, shown: Option<&Value>, used: bool) -> String {
    let name = provider.label();
    let status = if let Some(error) = provider_error(p) {
        paths::mask_text(error)
    } else if let Some(window) = shown {
        if window["freshness"] == "expired" {
            T::CheckNeeded.get().into()
        } else if let Some(percent) = displayed_percent(window, used) {
            let value = monitor::remaining_text(percent);
            if window["freshness"] == "stale" {
                M::previous_value(if used { M::quota_used(value) } else { value.into() })
            }
            else if used { M::quota_used(value) }
            else { M::quota_left(value) }.to_string()
        } else { return M::no_quota(name).to_string(); }
    } else { return M::no_quota(name).to_string(); };
    format!("{name} · {status}")
}

#[test]
fn widget_tooltip_only_shows_percentage_or_status_in_each_locale() {
    for locale in [i18n::Locale::Ko, i18n::Locale::En, i18n::Locale::Zh, i18n::Locale::Ja] {
        i18n::with_locale(locale, || {
            for provider in Provider::ALL {
                let name = provider.label();
                for used in [false, true] {
                    let fresh = if used { M::quota_used("71%") } else { M::quota_left("29%") };
                    let stale = if used { M::previous_value(M::quota_used("71%")) } else { M::previous_value("29%") };
                    for (state, expected) in [("fresh", fresh), ("stale", stale), ("expired", T::CheckNeeded.into())] {
                        let w = json!({"label":"5h","resetsAt":"2026-12-09T14:00:00.00000014Z","freshness":state,"utilization":71});
                        assert_eq!(widget_tooltip(provider, &Value::Null, Some(&w), used), format!("{name} · {expected}"));
                        let error = "denied for user@example.com";
                        let tip = widget_tooltip(provider, &json!({"error":{"message":error}}), Some(&w), used);
                        assert_eq!(tip, format!("{name} · {}", paths::mask_text(error)));
                        assert!(!tip.contains("user@example.com"));
                    }
                    let no_value = json!({"label":"5h","resetsAt":"2026-12-09T14:00:00.00000014Z"});
                    for shown in [Some(&no_value), None] {
                        assert_eq!(widget_tooltip(provider, &Value::Null, shown, used), M::no_quota(name).to_string());
                    }
                }
            }
        });
    }
}

fn update_readouts(app: &AppHandle, providers: &[Value], used: bool) {
    let mut items = vec![];
    for p in providers.iter().filter(|p| p["hidden"] != true && (p["authenticated"] == true || provider_error(p).is_some())) {
        let Some(provider) = p["provider"].as_str().and_then(Provider::parse) else {
            continue;
        };
        let shown = readout(p);
        if p["taskbar"].as_bool().unwrap_or(true) {
            let tooltip = widget_tooltip(provider, p, shown, used);
            items.push(taskbar::Item { provider, has_error: provider_error(p).is_some(), tooltip, remaining: shown.and_then(remaining), freshness: shown.and_then(|w| w["freshness"].as_str()).unwrap_or("fresh").to_string() });
        }
    }
    taskbar::set(items);
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        // Windows truncates tray tooltips at 127 characters.
        let _ = tray.set_tooltip(Some(tray_tooltip(providers, used)));
    }
}

/// No progress bar on the taskbar button: the readout and the alerts already show what is
/// left, and a bar tinted by the lowest of all limits read as a permanent red error.
fn clear_taskbar_button(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_progress_bar(ProgressBarState { status: Some(ProgressBarStatus::None), progress: None });
    }
}

#[derive(Default)]
struct AutostartCache {
    value: bool,
    command_generation: u64,
}

impl AutostartCache {
    fn apply_publication(&mut self, accepted: bool, generation: u64, observed: Option<bool>) -> bool {
        if accepted && generation == self.command_generation {
            if let Some(value) = observed { self.value = value; }
        }
        self.value
    }

    fn after_command(&mut self, observed: Option<bool>) -> bool {
        self.command_generation += 1;
        if let Some(value) = observed { self.value = value; }
        self.value
    }
}

#[test]
fn rejected_and_pre_command_publications_cannot_rewind_autostart() {
    let mut known = AutostartCache::default();
    let mut revision = 0;
    assert!(known.apply_publication(accept_revision(&mut revision, 2), 0, Some(true)));
    assert!(known.apply_publication(accept_revision(&mut revision, 1), 0, Some(false)));
    assert!(known.apply_publication(accept_revision(&mut revision, 3), 0, None));
    assert!(!known.after_command(Some(false)));
    assert!(!known.apply_publication(accept_revision(&mut revision, 4), 0, Some(true)));
    assert!(!known.apply_publication(accept_revision(&mut revision, 5), 1, None));
}

fn accept_revision(applied: &mut u64, incoming: u64) -> bool {
    if incoming <= *applied { return false; }
    *applied = incoming;
    true
}

#[test]
fn older_publications_cannot_change_native_readouts() {
    let mut applied = 0;
    assert!(accept_revision(&mut applied, 2));
    assert!(!accept_revision(&mut applied, 1));
    assert!(!accept_revision(&mut applied, 2));
}

fn apply_settings_to_status(status: &mut Value, s: &Settings) -> Vec<WindowMigration> {
    let saving = status.as_object_mut().and_then(|fields| fields.remove("accountSaving"));
    status["appVersion"] = json!(env!("CARGO_PKG_VERSION"));
    status["locale"] = json!(i18n::current());
    status["settings"] = json!({
        "intervalSecs": s.interval_secs,
        "notifications": s.notifications,
        "resetAlerts": s.reset_alerts,
        "overlayOpacity": s.overlay_opacity,
        "readoutMode": s.readout_mode,
        "language": s.language,
        "accountSaving": saving,
        "onboardingCompleted": s.onboarding_completed,
        "displayMetric": s.display_metric,
        "theme": s.theme,
        "warnPercent": s.warn_percent,
        "criticalPercent": s.critical_percent,
        "allowAgyCli": s.allow_agy_cli,
        "globalShortcut": s.global_shortcut,
        "hiddenProviders": s.hidden_providers,
        "pollingDisabled": s.polling_disabled,
        "mutedAlerts": s.muted_alerts,
        "overlayMonitor": s.overlay_monitor,
        "accountAliases": s.account_aliases,
    });
    let mut migrations = Vec::new();
    for p in status["providers"].as_array_mut().into_iter().flatten() {
        let id = p["provider"].as_str().unwrap_or_default().to_string();
        p["taskbar"] = json!(!s.taskbar_hidden.contains(&id));
        p["hidden"] = json!(s.hidden_providers.contains(&id));
        p["alertsMuted"] = json!(s.muted_alerts.contains(&id));
        p["pollingEnabled"] = json!(!s.polling_disabled.contains(&id));
        p["customHomes"] = json!(s.custom_homes.get(&id).cloned().unwrap_or_default());
        for account in p["accounts"].as_array_mut().into_iter().flatten() {
            if let Some(key) = account["id"].as_str() {
                account["alias"] = json!(s.account_aliases.get(&format!("{id}:{key}")));
            }
        }
        let key = p["activeAccountId"].as_str().map(|a| format!("{id}:{a}"))
            .filter(|key| s.taskbar_window.contains_key(key)).unwrap_or(id);
        let pick = s.taskbar_window.get(&key).filter(|window| !window.is_empty());
        let windows = p["windows"].as_array().map(Vec::as_slice).unwrap_or_default();
        let resolved = pick.and_then(|old| live::window_for_id(windows, old)).and_then(|w| w["id"].as_str()).map(str::to_owned);
        let missing = pick.is_some() && !windows.is_empty() && resolved.is_none();
        if let (Some(old), Some(new)) = (pick, &resolved) {
            if old != new { migrations.push((key, old.clone(), new.clone())); }
        }
        p["taskbarWindowMissing"] = json!(missing);
        p["taskbarWindow"] = json!(resolved.as_ref().or(pick));
    }
    migrations
}

fn notification_status(status: &mut Value, detail: Option<&str>) {
    status["notificationError"] = json!(detail);
    status["notificationErrorId"] = json!(detail.map(i18n::issue_id));
}

/// Do the expensive first read before a snapshot takes the shared backend lock.
/// Normal login selection revalidates the home and cache contents on consumption.
fn prepare_codex_read(state: &App) {
    let (mut config, pin) = {
        let backend = lock(&state.backend);
        if !backend.remote_enabled { return; }
        (backend.config.clone(), backend.pins.get(&Provider::Codex).cloned())
    };
    config.rediscover();
    if !config.codex.iter().any(|h| codex_store::secrets_file_path(h).is_file()) { return; }
    // Ranking multiple candidates is already part of an unpinned active login read.
    if let Some(home) = accounts::active_home(&config, Provider::Codex, pin.as_deref()) {
        if codex_store::secrets_file_path(&home).is_file() {
            codex_store::prewarm(std::slice::from_ref(&home), &config);
        }
    }
}

/// Build the current state, push it everywhere, and return it.
fn publish(app: &AppHandle) -> Value {
    let state = app.state::<Shared>().inner().clone();
    prepare_codex_read(&state);
    let _language = state.language_lock.read().unwrap_or_else(|e| e.into_inner());
    let (mut status, generation, observed) = {
        let known = lock(&state.known_autostart);
        let result = autostart_enabled(app);
        let mut backend = lock(&state.backend);
        if let Some(path) = lock(&state.backup_notice).take() { backend.notice(M::settings_backup_saved(paths::masked(&path))); }
        backend.update_autostart_error(result.as_ref().err().cloned());
        (backend.snapshot(), known.command_generation, result)
    };
    let s = settings(app);
    let mut applied = lock(&state.published_revision);
    let accepted = accept_revision(&mut applied, status["revision"].as_u64().unwrap_or_default());
    let migrations = apply_settings_to_status(&mut status, &s);
    status["widget"] = json!(taskbar::state(s.readout_mode));
    notification_status(&mut status, lock(&state.last_notification_error).as_deref());
    {
        let mut cache = lock(&state.known_autostart);
        let previous = cache.value;
        let checked = cache.apply_publication(accepted, generation, observed.ok());
        if accepted && previous != checked {
            if let Some(MenuItemKind::Check(item)) = state.menu.get("autostart") { let _ = item.set_checked(checked); }
        }
        status["settings"]["autostart"] = json!(checked);
    }
    if !accepted {
        return status;
    }
    if !migrations.is_empty() {
        let pending = lock(&state.failed_window_migrations).pending(&migrations);
        if !pending.is_empty() {
            let result = update_settings(app, |current| {
                for (provider, old, new) in &pending {
                    if current.taskbar_window.get(provider) == Some(old) {
                        current.taskbar_window.insert(provider.clone(), new.clone());
                    }
                }
            });
            if result.is_err() {
                lock(&state.failed_window_migrations).record_failure(pending);
            }
            let mut fresh = {
                let mut backend = lock(&state.backend);
                backend.set_setting_error("window-migration", result.as_ref().err().cloned());
                backend.snapshot()
            };
            let _ = accept_revision(&mut applied, fresh["revision"].as_u64().unwrap_or_default());
            let updated_settings = settings(app);
            let _ = apply_settings_to_status(&mut fresh, &updated_settings);
            fresh["widget"] = status["widget"].clone();
            fresh["notificationErrorId"] = status["notificationErrorId"].clone();
            fresh["notificationError"] = status["notificationError"].clone();
            fresh["settings"]["autostart"] = status["settings"]["autostart"].clone();
            status = fresh;
        }
    }
    status["monitors"] = json!(taskbar::list_monitors());
    status["windowPinned"] = json!(flyout::is_pinned());
    status["updateInfo"] = json!(*lock(&state.update_info));
    status["lastRefreshResult"] = json!(*lock(&state.last_refresh));
    let providers = status["providers"].as_array().cloned().unwrap_or_default();
    if !state.fixture {
        let before = lock(&state.monitor).clone();
        let errors = s.deliver_limit_alerts(&state.monitor, &status["providers"], |alert| {
            // Windows plugin 2.6.0 reports preparation errors here, but discards errors
            // from the later OS send. The same limitation applies to the test notification.
            send_notification(app, &alert.title, &alert.body)
        });
        persist_monitor(&lock(&state.monitor), &before, &mut lock(&state.monitor_dirty), &state.monitor_path);
        if let Some(errors) = errors {
            let message = (!errors.is_empty()).then(|| errors.join("\n"));
            notification_status(&mut status, message.as_deref());
            *lock(&state.last_notification_error) = message;
        }
    }
    if let Err(e) = sync_quick_menu(app, &state, &providers) { lock(&state.backend).set_setting_error("quick-menu", Some(e.to_string().into())); }
    update_readouts(app, &providers, s.display_metric == "used");
    let reset = next_reset(&providers);
    let mut deadline = lock(&state.next_reset);
    if *deadline != reset {
        *deadline = reset;
        let _ = state.wake.send(PollWake::Replan);
    }
    clear_taskbar_button(app);
    let _ = app.emit("status", &status);
    status
}

fn persist_monitor(monitor: &monitor::Monitor, previous: &monitor::Monitor, dirty: &mut bool, path: &std::path::Path) {
    if *dirty || monitor != previous {
        *dirty = monitor.save(path).is_err();
    }
}

async fn blocking<R: Send + 'static>(f: impl FnOnce() -> Result<R, String> + Send + 'static) -> Result<R, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _operation = LOCAL_WORK.enter().ok_or(T::Quitting.get())?;
        f()
    }).await.map_err(|_| T::OperationInterrupted.get().to_string())?
}

fn parse(provider: &str) -> Result<Provider, String> {
    Provider::parse(provider).ok_or_else(|| T::InvalidProvider.get().to_string())
}

fn parse_settings(bytes: &[u8]) -> Result<Settings, M> {
    let mut value: Value = serde_json::from_slice(bytes).map_err(|_| T::SettingsDamaged)?;
    if !value.is_object() { return Err(T::SettingsNotObject.into()); }
    if value.get("schemaVersion").is_some_and(|v| v.as_u64() != Some(1)) {
        return Err(T::SettingsVersion.into());
    }
    if value.get("intervalSecs").is_some_and(|v| !v.as_u64().is_some_and(supported_interval)) {
        value["intervalSecs"] = json!(DEFAULT_INTERVAL_SECS);
    }
    // An unknown language from a newer app must not invalidate unrelated preferences.
    if value.get("language").is_some_and(|v| serde_json::from_value::<Language>(v.clone()).is_err()) {
        value["language"] = json!(Language::System);
    }
    if let Some(legacy) = value.as_object_mut().unwrap().remove("readout_mode") {
        value.as_object_mut().unwrap().entry("readoutMode").or_insert(legacy);
    }
    if !matches!(value["readoutMode"].as_str(), Some("overlay" | "taskbar" | "off")) {
        value["readoutMode"] = json!(if value["widget"] == false { ReadoutMode::Off } else { ReadoutMode::Taskbar });
    }
    if value.get("overlayOpacity").is_some_and(|v| !v.as_u64().and_then(|n| u8::try_from(n).ok()).is_some_and(readout::valid_opacity)) {
        value["overlayOpacity"] = json!(100);
    }
    let mut settings: Settings = serde_json::from_value(value).map_err(|_| T::SettingsFormat)?;
    if !matches!(settings.theme.as_str(), "system" | "dark" | "light") { settings.theme = "system".into(); }
    if !matches!(settings.display_metric.as_str(), "used" | "remaining") { settings.display_metric = "remaining".into(); }
    if !valid_thresholds(settings.warn_percent, settings.critical_percent) {
        (settings.warn_percent, settings.critical_percent) = (20, 5);
    }
    for providers in [&mut settings.hidden_providers, &mut settings.polling_disabled, &mut settings.muted_alerts] {
        providers.retain(|id| Provider::parse(id).is_some());
    }
    Ok(settings)
}

const SETTINGS_LIMIT: u64 = 1024 * 1024;

fn load_settings(path: &std::path::Path) -> (Settings, Option<M>) {
    let result = match accounts::read_bounded(path, SETTINGS_LIMIT) {
        Ok(Some(bytes)) => parse_settings(&bytes),
        Ok(None) => return (Settings::default(), None),
        Err(e) => Err(M::read_settings(e)),
    };
    match result {
        Ok(s) => (s, None),
        Err(e) => (Settings { save_accounts: Some(false), ..Settings::default() },
            Some(M::preserved_settings(e))),
    }
}

#[cfg(windows)]
fn wide_path(path: &std::path::Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn restore_moved_settings(backup: &std::path::Path, original: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let src_w = wide_path(backup);
        let dst_w = wide_path(original);
        if unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), 0) } != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(backup, original)
    }
}

// Keep the unreadable original until it can be safely copied or moved. A later edited
// configuration may then replace it without losing the original bytes.
// Returns `Ok(Some(backup))` when a >SETTINGS_LIMIT file was moved out of the way so
// `persist_settings` can roll it back if writing the replacement fails.
fn preserve_invalid_settings(path: &std::path::Path) -> std::io::Result<Option<(PathBuf, bool)>> {
    use std::io::{Read, Seek};
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        options.share_mode(FILE_SHARE_READ);
    }
    let mut source = match options.open(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let size = source.metadata()?.len();
    let mut large = size > SETTINGS_LIMIT;
    if !large {
        let mut bytes = Vec::new();
        (&mut source).take(SETTINGS_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 <= SETTINGS_LIMIT && parse_settings(&bytes).is_ok() {
            return Ok(None);
        }
        if bytes.len() as u64 > SETTINGS_LIMIT {
            large = true;
        } else {
            source.rewind()?;
        }
    }
    if source.metadata()?.permissions().readonly() {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, M::from(T::SettingsReadOnly)));
    }
    if large {
        // Drop the shared read handle before moving so Windows does not reject MoveFileExW.
        drop(source);
        #[cfg(windows)]
        {
            use windows_sys::Win32::{
                Foundation::{GetLastError, ERROR_ALREADY_EXISTS},
                Storage::FileSystem::MoveFileExW,
            };
            let src_w = wide_path(path);
            for seq in 0u32..1000 {
                let backup = path.with_extension(format!("invalid-{seq}.json"));
                let dst_w = wide_path(&backup);
                if unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), 0) } != 0 {
                    return Ok(Some((backup, true)));
                }
                let code = unsafe { GetLastError() };
                if code == ERROR_ALREADY_EXISTS {
                    continue;
                }
                return Err(std::io::Error::from_raw_os_error(code as i32));
            }
        }
        #[cfg(not(windows))]
        {
            for seq in 0u32..1000 {
                let backup = path.with_extension(format!("invalid-{seq}.json"));
                match std::fs::hard_link(path, &backup) {
                    Ok(()) => {
                        std::fs::remove_file(path)?;
                        return Ok(Some((backup, true)));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                }
            }
        }
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, M::from(T::NoBackupName)));
    }
    for seq in 0u32..1000 {
        let backup = path.with_extension(format!("invalid-{seq}.json"));
        let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).open(&backup) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            other => other?,
        };
        let copied = std::io::copy(&mut source, &mut file).and_then(|count| {
            if count != size {
                return Err(std::io::Error::other(M::from(T::SettingsSizeChanged)));
            }
            file.sync_all()
        });
        if let Err(e) = copied {
            drop(file);
            let _ = std::fs::remove_file(&backup);
            return Err(e);
        }
        return Ok(Some((backup, false)));
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, M::from(T::NoBackupName)))
}

fn persist_settings_with(
    settings: &Mutex<Settings>,
    path: &std::path::Path,
    change: impl FnOnce(&mut Settings),
    write: impl FnOnce(&std::path::Path, &[u8]) -> std::io::Result<()>,
) -> Result<Option<PathBuf>, M> {
    let mut current = lock(settings);
    let mut next = current.clone();
    change(&mut next);
    let body = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
    let moved_backup = preserve_invalid_settings(path).map_err(M::backup_settings)?;
    if let Err(e) = write(path, &body) {
        if let Some((backup, true)) = moved_backup {
            if let Err(rollback) = restore_moved_settings(&backup, path) {
                return Err(M::save_settings_rollback(e, rollback));
            }
        }
        return Err(M::save_settings(e));
    }
    *current = next;
    Ok(moved_backup.map(|(path, _)| path))
}

fn persist_settings(settings: &Mutex<Settings>, path: &std::path::Path, change: impl FnOnce(&mut Settings)) -> Result<Option<PathBuf>, M> {
    persist_settings_with(settings, path, change, accounts::write_atomic)
}

/// Change a setting and persist it; on a write failure the in-memory value is restored.
fn update_settings(app: &AppHandle, change: impl FnOnce(&mut Settings)) -> Result<(), M> {
    let state = app.state::<Shared>();
    let result = persist_settings(&state.settings, &state.settings_path, change);
    if let Some(backup) = result? { *lock(&state.backup_notice) = Some(backup); }
    lock(&state.failed_window_migrations).on_settings_changed();
    Ok(())
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn explicit_automatic_window_overrides_the_service_fallback_after_restart() {
        let prefs = parse_settings(br#"{"taskbarWindow":{"codex":"week","codex:account-a":""}}"#).unwrap();
        for (account, selected) in [("account-a", Value::Null), ("account-b", json!("week"))] {
            let mut status = json!({"providers":[{"provider":"codex", "activeAccountId":account, "windows":[{"id":"week"}]}]});
            assert!(apply_settings_to_status(&mut status, &prefs).is_empty());
            assert_eq!(status["providers"][0]["taskbarWindow"], selected);
            assert_eq!(status["providers"][0]["taskbarWindowMissing"], false);
        }
    }

    #[test]
    fn aliases_accept_up_to_sixty_four_unicode_scalars() {
        for letter in ["a", "한", "😀"] {
            assert!(valid_alias(&letter.repeat(64)));
            assert!(!valid_alias(&letter.repeat(65)));
        }
        assert!(!valid_alias("one\ntwo"));
    }

    #[test]
    fn duplicate_refresh_preserves_the_started_request() {
        let mut last = None;
        record_manual_refresh(&mut last, 2, None);
        record_manual_refresh(&mut last, 0, Some("in_flight"));
        assert_eq!(last, Some(json!({"attempted":2,"skippedReason":null})));
        record_manual_refresh(&mut last, 0, Some("read_error"));
        assert_eq!(last.unwrap()["skippedReason"], "read_error");
    }

    #[test]
    fn tooltip_rounds_used_consistently_and_distinguishes_hidden_from_logged_out() {
        assert_eq!(describe(&json!({"utilization":71.4}), true), "72%");
        let hidden = json!({"provider":"codex", "taskbar":false, "authenticated":true});
        assert_eq!(tray_tooltip(&[hidden], false), "Token Usage");
        assert!(tray_tooltip(&[], false).contains(T::ClickToSignIn.get()));
    }

    #[test]
    fn failed_monitor_save_retries_without_a_new_observation() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("blocked");
        let path = parent.join("monitor-state.json");
        std::fs::write(&parent, b"busy").unwrap();
        let monitor = monitor::Monitor::default();
        let mut dirty = true;
        persist_monitor(&monitor, &monitor, &mut dirty, &path);
        assert!(dirty);
        std::fs::remove_file(&parent).unwrap();
        std::fs::create_dir(&parent).unwrap();
        persist_monitor(&monitor, &monitor, &mut dirty, &path);
        assert!(!dirty);
        assert!(path.is_file());
    }

    #[test]
    fn releases_compare_semantic_versions_and_reject_unsafe_links() {
        let (latest, _, available) = parse_release(br#"{"version":"v0.10.0","url":"https://shrimpdev.win/update"}"#).unwrap();
        assert_eq!(latest, "0.10.0");
        assert!(available);
        for body in [r#"{"version":"latest"}"#, r#"{"version":"1.0.0","url":"file:///etc"}"#,
            r#"{"version":"1.0.0","url":"https://shrimpdev.win.example.invalid"}"#] {
            assert!(parse_release(body.as_bytes()).is_err());
        }
    }

    #[test]
    fn masks_nested_diagnostics_and_unicode_prefixes() {
        let mut report = json!({"notificationError":[r"D:\Users\Some Name\notes", "주소가：비밀@example.org."],
            "nested":{"path":r"C:\USERS\Another\folder", "number":1}});
        mask_diagnostics(&mut report);
        let encoded = report.to_string();
        for personal in ["Some Name", "Another", "비밀@example.org"] { assert!(!encoded.contains(personal)); }
        assert_eq!(report["nested"]["number"], 1);
    }

    #[test]
    fn quoted_startup_keeps_the_entire_executable_path_as_one_argument() {
        let exe = std::path::Path::new(r"C:\Program Files\Token Usage\token-usage.exe");
        assert_eq!(quoted_startup_command(exe), std::ffi::OsStr::new(r#""C:\Program Files\Token Usage\token-usage.exe" --hidden"#));
    }

    #[test]
    fn shortcut_parser_rejects_ambiguous_or_unmodified_keys() {
        for bad in ["U", "Ctrl+", "Ctrl+Ctrl+U", "Nope+U", "Alt+F25"] {
            assert!(Shortcut::parse(bad).is_err());
        }
        assert!(Shortcut::parse("Ctrl+Alt+U").is_ok());
        assert!(Shortcut::parse("Shift+F12").is_ok());
    }

    #[test]
    fn installed_settings_round_trip_and_publish_without_duplicate_preferences() {
        let source = br#"{"language":"system","intervalSecs":1800,"taskbarHidden":[],"taskbarWindow":{"agy":"gemini-weekly","claude":"weekly_all"},"saveAccounts":null,"notifications":false,"readout_mode":"overlay","overlayPosition":{"x":1646,"y":49},"homePins":{}}"#;
        let settings = parse_settings(source).unwrap();
        let mut expected = serde_json::to_value(Settings::default()).unwrap();
        let old: Value = serde_json::from_slice(source).unwrap();
        for (key, value) in old.as_object().unwrap() {
            expected[if key == "readout_mode" { "readoutMode" } else { key }] = value.clone();
        }
        expected["resetAlerts"] = json!(false);
        expected["overlayOpacity"] = json!(100);
        assert_eq!(serde_json::to_value(&settings).unwrap(), expected);
        let mut status = json!({"accountSaving":true, "revision":1, "providers":[]});
        apply_settings_to_status(&mut status, &settings);
        assert_eq!(status["settings"]["readoutMode"], "overlay");
        assert_eq!(status["settings"]["accountSaving"], true);
        assert_eq!(status["settings"]["displayMetric"], "remaining");
        assert_eq!(status["settings"]["theme"], "system");
        assert_eq!(status["appVersion"], env!("CARGO_PKG_VERSION"));
        for field in ["intervalSecs", "readoutMode", "language", "accountSaving"] {
            assert!(status.get(field).is_none());
        }
        assert_eq!(status["locale"], json!(i18n::current()));
    }

    #[test]
    fn overlay_opacity_accepts_only_the_four_menu_choices() {
        for percent in 0..=u8::MAX {
            let valid = [55, 70, 85, 100].contains(&percent);
            assert_eq!(readout::valid_opacity(percent), valid);
            let source = json!({"overlayOpacity":percent,"resetAlerts":true}).to_string();
            let settings = parse_settings(source.as_bytes()).unwrap();
            assert_eq!(settings.overlay_opacity, if valid { percent } else { 100 });
            assert!(settings.reset_alerts);
        }
    }

    #[test]
    fn language_migration_and_validation_preserve_existing_preferences() {
        for input in [r#"{"widget":false}"#, r#"{"widget":false,"language":"unknown"}"#,
            r#"{"widget":false,"language":42}"#] {
            let settings = parse_settings(input.as_bytes()).unwrap();
            assert_eq!(settings.language, Language::System);
            assert_eq!(settings.readout_mode, ReadoutMode::Off);
        }
        for code in ["system", "en", "ko", "zh", "ja"] {
            let language = parse_language(code).unwrap();
            let settings = Settings { language, ..Settings::default() };
            let bytes = serde_json::to_vec(&settings).unwrap();
            assert_eq!(parse_settings(&bytes).unwrap().language, language);
            assert_eq!(json!(language), code);
        }
        for code in ["", "EN", "fr", "zh-CN"] { assert!(parse_language(code).is_err()); }
    }

    #[test]
    fn readout_migrates_legacy_settings_without_losing_other_preferences() {
        for (body, mode) in [
            ("{}", ReadoutMode::Taskbar),
            (r#"{"widget":true}"#, ReadoutMode::Taskbar),
            (r#"{"widget":false}"#, ReadoutMode::Off),
            (r#"{"widget":false,"readout_mode":"overlay"}"#, ReadoutMode::Overlay),
            (r#"{"widget":false,"readout_mode":"future"}"#, ReadoutMode::Off),
            (r#"{"readout_mode":123}"#, ReadoutMode::Taskbar),
        ] {
            let mut value: Value = serde_json::from_str(body).unwrap();
            value["notifications"] = json!(false);
            value["language"] = json!("ja");
            value["overlayPosition"] = json!({ "x": -12, "y": 34 });
            let settings = parse_settings(value.to_string().as_bytes()).unwrap();
            assert_eq!(settings.readout_mode, mode);
            assert!(!settings.notifications);
            let saved = serde_json::to_value(settings).unwrap();
            assert_eq!(saved["readoutMode"], json!(mode));
            assert_eq!(saved["language"], value["language"]);
            assert_eq!(saved["overlayPosition"], value["overlayPosition"]);
        }
    }

    #[test]
    fn account_commands_are_exclusive_per_service_until_publication_finishes() {
        let changes = AccountChanges::default();
        let pending = changes.start(Provider::Codex).unwrap();
        assert!(changes.start(Provider::Codex).is_err());
        assert!(changes.start(Provider::Claude).is_ok());
        drop(pending);
        assert!(changes.start(Provider::Codex).is_ok());
    }

    #[test]
    fn r1_04_array_settings_keep_saving_off_and_skip_migration() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        let old = tmp.path().join("accounts/codex/old.json");
        let data = tmp.path().join("local");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        let legacy = br#"{"key":"a:","savedAt":"2025-01-01T00:00:00Z","fingerprint":"f","files":{"auth.json":"{\"tokens\":{\"account_id\":\"a\",\"access_token\":\"fixture\"}}"}}"#;
        std::fs::write(&old, legacy).unwrap();
        std::fs::write(&path, "[]").unwrap();
        let cfg = paths::Config {
            data: data.clone(), claude: vec![], codex: vec![], agy: vec![], default_claude_home: None,
            agy_target: "r1-array-settings-fixture".into(), agy_running: || Ok(false), agy_cli: None,
            cloud_code_hosts: vec![], userinfo_url: None, live_usage: false, custom_homes: Default::default(), allow_agy_cli: true, auto_discover: false,
            login_settle_ms: 0, clock: Arc::new(clock::SystemClock),
        };
        let (settings, notice) = load_settings(&path);
        let mut backend = backend::Backend::new(cfg, Arc::new(http::Reqwest::new()));
        backend.initialize_saving(tmp.path(), settings.save_accounts, notice.as_ref());
        assert!(!backend.saving);
        assert!(notice.is_some() && !backend.snapshot()["notices"].as_array().unwrap().is_empty());
        assert_eq!(std::fs::read(&old).unwrap(), legacy);
        assert!(!data.join("accounts").exists());
        assert_eq!(std::fs::read(&path).unwrap(), b"[]");
        persist_settings(&Mutex::new(settings), &path, |s| s.readout_mode = ReadoutMode::Off).unwrap();
        assert_eq!(std::fs::read(path.with_extension("invalid-0.json")).unwrap(), b"[]");
    }

    #[test]
    fn invalid_settings_start_with_saving_off_and_keep_original_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        for bytes in ["", "{", r#"{"schemaVersion":99}"#, r#"{"notifications":7}"#] {
            std::fs::write(&path, bytes).unwrap();
            let (s, notice) = load_settings(&path);
            assert!(notice.is_some());
            assert_eq!(s.save_accounts, Some(false));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bytes);
            persist_settings(&Mutex::new(s), &path, |s| s.readout_mode = ReadoutMode::Off).unwrap();
            assert!(std::fs::read_dir(tmp.path()).unwrap().flatten().any(|p| p.path() != path && std::fs::read_to_string(p.path()).unwrap() == bytes));
        }
        let bad = tmp.path().join("locked-directory");
        std::fs::create_dir(&bad).unwrap();
        assert!(load_settings(&bad).1.is_some());
        assert!(persist_settings(&Mutex::new(Settings::default()), &bad, |_| {}).is_err());
    }

    #[test]
    fn r1_07_large_invalid_settings_are_backed_up_before_replacement() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        let bytes = vec![b'x'; 1024 * 1024 + 513];
        std::fs::write(&path, &bytes).unwrap();
        let (settings, notice) = load_settings(&path);
        assert!(notice.is_some());
        let settings = Mutex::new(settings);
        persist_settings(&settings, &path, |s| s.interval_secs = 900).unwrap();
        assert_eq!(std::fs::read(path.with_extension("invalid-0.json")).unwrap(), bytes);
        let (saved, notice) = load_settings(&path);
        assert!(notice.is_none());
        assert_eq!((saved.interval_secs, saved.save_accounts), (900, Some(false)));

        // The settings basename fits NTFS, but the longer backup name cannot be created.
        let long = tmp.path().join(format!("{}.json", "s".repeat(243)));
        std::fs::write(&long, &bytes).unwrap();
        assert!(persist_settings(&settings, &long, |s| s.interval_secs = 3600).is_err());
        assert!(std::fs::read(&long).unwrap() == bytes);
        assert_eq!(lock(&settings).interval_secs, 900);
    }

    #[test]
    fn saved_interval_migration_preserves_supported_values_and_other_settings() {
        assert_eq!(Settings::default().interval_secs, 1800);
        assert_eq!(parse_settings(b"{}").unwrap().interval_secs, 1800);
        for raw in [json!(30), json!(77), json!(-1), json!("300"), Value::Null] {
            assert!(!raw.as_u64().is_some_and(supported_interval));
            let loaded = parse_settings(&serde_json::to_vec(&json!({"intervalSecs":raw,"notifications":false})).unwrap()).unwrap();
            assert_eq!(loaded.interval_secs, DEFAULT_INTERVAL_SECS);
            assert!(!loaded.notifications);
        }
        for secs in [0, 60, 120, 300, 900, 1800, 3600] {
            assert!(supported_interval(secs));
            assert_eq!(parse_settings(&serde_json::to_vec(&json!({"intervalSecs":secs})).unwrap()).unwrap().interval_secs, secs);
        }
    }

    #[test]
    fn failed_settings_write_never_changes_memory_or_previous_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        let settings = Mutex::new(Settings::default());
        persist_settings(&settings, &path, |s| s.interval_secs = 900).unwrap();
        let before = std::fs::read(&path).unwrap();
        let impossible = path.join("cannot-create.json");
        assert!(persist_settings(&settings, &impossible, |s| s.interval_secs = 300).is_err());
        assert_eq!(lock(&settings).interval_secs, 900);
        assert_eq!(std::fs::read(path).unwrap(), before);
    }

    #[test]
    fn concurrent_settings_changes_survive_restart_together() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        let settings = Mutex::new(Settings::default());
        let barrier = std::sync::Barrier::new(3);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                persist_settings(&settings, &path, |s| s.notifications = false).unwrap();
            });
            scope.spawn(|| {
                barrier.wait();
                persist_settings(&settings, &path, |s| s.readout_mode = ReadoutMode::Off).unwrap();
            });
            barrier.wait();
        });
        let reopened: Settings = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert!(!reopened.notifications && reopened.readout_mode == ReadoutMode::Off);
        let current = lock(&settings);
        assert!(!current.notifications && current.readout_mode == ReadoutMode::Off);
    }

    #[test]
    fn failed_window_migrations_are_not_retried_until_settings_change() {
        let mut tracker = WindowMigrationTracker::default();
        let m1 = ("claude".to_string(), "old".to_string(), "new".to_string());
        let m2 = ("codex".to_string(), "a".to_string(), "b".to_string());
        assert_eq!(tracker.pending(std::slice::from_ref(&m1)), vec![m1.clone()]);
        tracker.record_failure([m1.clone()]);
        assert!(tracker.pending(std::slice::from_ref(&m1)).is_empty());
        assert_eq!(tracker.pending(&[m1.clone(), m2.clone()]), vec![m2.clone()]);
        tracker.on_settings_changed();
        assert_eq!(tracker.pending(std::slice::from_ref(&m1)), vec![m1]);
    }

    #[test]
    fn aspect_max_height_rejects_non_finite_and_clamps_to_i32_max() {
        assert_eq!(clamp_aspect_max_height(f64::NAN, 1.0, Some(900)), None);
        assert_eq!(clamp_aspect_max_height(f64::INFINITY, 1.0, Some(900)), None);
        assert_eq!(clamp_aspect_max_height(f64::NEG_INFINITY, 1.0, None), None);
        assert_eq!(clamp_aspect_max_height(1e20, 1.5, None), Some(i32::MAX as u32));
        assert_eq!(clamp_aspect_max_height(0.0, 1.5, Some(u32::MAX)), Some(i32::MAX as u32));
        assert_eq!(clamp_aspect_max_height(0.0, 1.5, Some(800)), Some(800));
        assert_eq!(clamp_aspect_max_height(500.0, 1.5, Some(900)), Some(750));
        assert_eq!(clamp_aspect_max_height(800.0, 1.5, Some(900)), Some(900));
    }

    #[test]
    fn readonly_large_invalid_settings_are_not_moved_or_modified() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        let bytes = vec![b'x'; 1024 * 1024 + 513];
        std::fs::write(&path, &bytes).unwrap();
        let original_perms = std::fs::metadata(&path).unwrap().permissions();
        let mut perms = original_perms.clone();
        perms.set_readonly(true);
        std::fs::set_permissions(&path, perms).unwrap();

        let (loaded, notice) = load_settings(&path);
        assert!(notice.is_some());
        let settings = Mutex::new(loaded);
        let result = persist_settings(&settings, &path, |s| s.interval_secs = 30);

        // Restore original permissions before assertions so tempdir cleanup always succeeds.
        std::fs::set_permissions(&path, original_perms).unwrap();

        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(!path.with_extension("invalid-0.json").exists());
        assert_eq!(lock(&settings).interval_secs, DEFAULT_INTERVAL_SECS);
    }

    #[test]
    fn failed_replacement_rolls_back_moved_large_invalid_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        let existing_backup = path.with_extension("invalid-0.json");
        std::fs::write(&existing_backup, b"earlier-backup").unwrap();
        let bytes = vec![b'y'; 1024 * 1024 + 513];
        std::fs::write(&path, &bytes).unwrap();

        let (loaded, notice) = load_settings(&path);
        assert!(notice.is_some());
        let settings = Mutex::new(loaded);
        let result = persist_settings_with(&settings, &path, |s| s.interval_secs = 30, |_, _| {
            Err(std::io::Error::other("simulated write failure"))
        });

        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::read(&existing_backup).unwrap(), b"earlier-backup");
        assert!(!path.with_extension("invalid-1.json").exists());
        assert_eq!(lock(&settings).interval_secs, DEFAULT_INTERVAL_SECS);
    }
}

fn valid_thresholds(warn: u8, critical: u8) -> bool {
    (5..=50).contains(&warn) && (1..=30).contains(&critical) && critical < warn
}

fn apply_appearance(s: &Settings) {
    taskbar::set_display_metric(s.display_metric == "used");
    taskbar::set_theme_override(match s.theme.as_str() {
        "light" => Some(true), "dark" => Some(false), _ => None,
    });
    taskbar::set_overlay_monitor(s.overlay_monitor);
}

async fn edit_preferences(app: AppHandle, change: impl FnOnce(&mut Settings) + Send + 'static) -> Result<Value, String> {
    edit_preferences_if(app, |_| Ok(()), change).await
}

async fn edit_preferences_if(app: AppHandle, validate: impl FnOnce(&Settings) -> Result<(), M> + Send + 'static,
    change: impl FnOnce(&mut Settings) + Send + 'static) -> Result<Value, String> {
    blocking(move || {
        let state = app.state::<Shared>();
        let _transaction = lock(&state.settings_lock);
        validate(&lock(&state.settings))?;
        update_settings(&app, change)?;
        let prefs = settings(&app);
        {
            let mut backend = lock(&state.backend);
            backend.config.allow_agy_cli = prefs.allow_agy_cli;
            backend.polling_disabled = prefs.polling_disabled.iter().filter_map(|s| Provider::parse(s)).collect();
        }
        apply_appearance(&prefs);
        let _ = state.wake.send(PollWake::Replan);
        Ok(publish(&app))
    }).await
}

fn parse_hidden_providers(hidden: Option<Vec<String>>) -> Result<Option<BTreeSet<String>>, M> {
    let Some(ids) = hidden else { return Ok(None) };
    let mut set = BTreeSet::new();
    for id in ids {
        Provider::parse(&id).ok_or(T::InvalidProvider)?;
        set.insert(id);
    }
    if set.len() == Provider::ALL.len() { return Err(T::InvalidItem.into()); }
    Ok(Some(set))
}

#[test]
fn onboarding_validates_optional_hidden_providers() {
    let parse_ids = |ids: &[&str]| parse_hidden_providers(Some(ids.iter().map(|s| s.to_string()).collect()));
    assert_eq!(parse_hidden_providers(None), Ok(None));
    assert_eq!(parse_ids(&[]), Ok(Some(BTreeSet::new())));
    assert_eq!(parse_ids(&["agy", "claude", "agy"]), Ok(Some(BTreeSet::from(["agy".into(), "claude".into()]))));
    assert_eq!(parse_ids(&["other"]), Err(T::InvalidProvider.into()));
    assert_eq!(parse_ids(&["claude", "codex", "agy"]), Err(T::InvalidItem.into()));
}

#[tauri::command]
async fn complete_onboarding(notifications: bool, reset_alerts: bool, account_saving: bool, allow_agy_cli: bool,
    interval_secs: u64, hidden_providers: Option<Vec<String>>, app: AppHandle) -> Result<Value, String> {
    if !supported_interval(interval_secs) { return Err(T::InvalidInterval.get().into()); }
    let hidden = parse_hidden_providers(hidden_providers).map_err(|_| T::InvalidItem.get())?;
    blocking(move || {
        let state = app.state::<Shared>();
        let _transaction = lock(&state.settings_lock);
        if settings(&app).onboarding_completed == Some(true) { return Ok(publish(&app)); }
        update_settings(&app, |s| {
            s.notifications = notifications;
            s.reset_alerts = reset_alerts;
            s.save_accounts = Some(account_saving);
            s.allow_agy_cli = allow_agy_cli;
            s.interval_secs = interval_secs;
            if let Some(hidden) = hidden { s.hidden_providers = hidden; }
            s.onboarding_completed = Some(true);
        })?;
        {
            let mut backend = lock(&state.backend);
            backend.remote_enabled = true;
            backend.config.allow_agy_cli = allow_agy_cli;
            backend.saving = account_saving;
            backend.interval_secs = interval_secs;
        }
        for (secs, item) in &state.interval_items { let _ = item.set_checked(*secs == interval_secs); }
        let hidden = settings(&app).hidden_providers;
        let visible: Vec<_> = Provider::ALL.into_iter().filter(|p| !hidden.contains(p.id())).collect();
        drop(_transaction);
        publish(&app);
        let status = refresh(&app, &visible, Refresh::Requested(true));
        let _ = state.wake.send(PollWake::Replan);
        Ok(status)
    }).await
}

#[tauri::command]
async fn set_display_metric(metric: String, app: AppHandle) -> Result<Value, String> {
    if !matches!(metric.as_str(), "remaining" | "used") { return Err(T::InvalidMetric.get().into()); }
    edit_preferences(app, move |s| s.display_metric = metric).await
}

#[tauri::command]
async fn set_theme(theme: String, app: AppHandle) -> Result<Value, String> {
    if !matches!(theme.as_str(), "system" | "light" | "dark") { return Err(T::InvalidTheme.get().into()); }
    edit_preferences(app, move |s| s.theme = theme).await
}

#[tauri::command]
async fn set_alert_thresholds(warn_percent: u8, critical_percent: u8, app: AppHandle) -> Result<Value, String> {
    if !valid_thresholds(warn_percent, critical_percent) { return Err(T::InvalidThreshold.get().into()); }
    edit_preferences(app, move |s| { s.warn_percent = warn_percent; s.critical_percent = critical_percent; }).await
}

#[tauri::command]
async fn set_allow_agy_cli(enabled: bool, app: AppHandle) -> Result<Value, String> {
    edit_preferences(app, move |s| s.allow_agy_cli = enabled).await
}

fn validate_visibility(s: &Settings, provider: Provider, hidden: Option<bool>) -> Result<(), M> {
    if hidden == Some(true) && !Provider::ALL.iter().any(|&p| p != provider && !s.hidden_providers.contains(p.id())) {
        return Err(T::InvalidItem.into());
    }
    Ok(())
}

#[test]
fn provider_options_keep_at_least_one_known_service_visible() {
    let mut s = Settings::default();
    for provider in [Provider::Claude, Provider::Codex] {
        assert_eq!(validate_visibility(&s, provider, Some(true)), Ok(()));
        s.hidden_providers.insert(provider.id().into());
    }
    assert_eq!(validate_visibility(&s, Provider::Codex, Some(true)), Ok(()));
    assert_eq!(validate_visibility(&s, Provider::Agy, Some(true)), Err(T::InvalidItem.into()));
    assert_eq!(validate_visibility(&s, Provider::Agy, None), Ok(()));
    assert_eq!(validate_visibility(&s, Provider::Claude, Some(false)), Ok(()));
}

#[tauri::command]
async fn set_provider_options(provider: String, hidden: Option<bool>, polling_enabled: Option<bool>, alerts_muted: Option<bool>, app: AppHandle) -> Result<Value, String> {
    let p = parse(&provider)?;
    edit_preferences_if(app, move |s| validate_visibility(s, p, hidden), move |s| {
        for (set, selected) in [(&mut s.hidden_providers, hidden), (&mut s.polling_disabled, polling_enabled.map(|v| !v)), (&mut s.muted_alerts, alerts_muted)] {
            match selected {
                Some(true) => { set.insert(p.id().to_string()); }
                Some(false) => { set.remove(p.id()); }
                None => {}
            }
        }
    }).await
}

fn valid_alias(alias: &str) -> bool {
    alias.len() <= 256 && alias.chars().count() <= 64 && !alias.chars().any(char::is_control)
}

#[tauri::command]
async fn set_account_alias(provider: String, id: String, alias: Option<String>, app: AppHandle) -> Result<Value, String> {
    let provider = parse(&provider)?;
    if id.is_empty() || id.len() > 512 || alias.as_deref().is_some_and(|a| !valid_alias(a)) {
        return Err(T::InvalidItem.get().into());
    }
    edit_preferences(app, move |s| {
        let key = format!("{}:{id}", provider.id());
        match alias.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            Some(alias) => { s.account_aliases.insert(key, alias.into()); }
            None => { s.account_aliases.remove(&key); }
        }
    }).await
}

fn choose_folder(app: &AppHandle) -> Result<Option<PathBuf>, String> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{
        System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED},
        UI::Shell::{SHBrowseForFolderW, SHGetPathFromIDListEx, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW},
    };
    let owner = app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map_or(std::ptr::null_mut(), |h| h.0);
    unsafe {
        if CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) < 0 { return Err(T::InvalidFolder.get().into()); }
        let mut info: BROWSEINFOW = std::mem::zeroed();
        let mut display = [0u16; 260];
        info.hwndOwner = owner;
        info.pszDisplayName = display.as_mut_ptr();
        info.ulFlags = BIF_NEWDIALOGSTYLE | BIF_RETURNONLYFSDIRS;
        let item = SHBrowseForFolderW(&info);
        let result = if item.is_null() { Ok(None) } else {
            let mut buf = vec![0u16; 32768];
            let ok = SHGetPathFromIDListEx(item, buf.as_mut_ptr(), buf.len() as u32, 0);
            CoTaskMemFree(item.cast());
            let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
            if ok == 0 { Err(T::InvalidFolder.get().into()) }
            else { Ok(Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..len])))) }
        };
        CoUninitialize();
        result
    }
}

fn configure_homes(backend: &mut backend::Backend, settings: &Settings) {
    backend.config.custom_homes = settings.custom_homes.iter().filter_map(|(key, paths)| {
        Some((Provider::parse(key)?, paths.iter().map(PathBuf::from).collect()))
    }).collect();
    backend.config.rediscover();
}

#[tauri::command]
async fn add_custom_home(provider: String, path: Option<String>, app: AppHandle) -> Result<Value, String> {
    let provider = parse(&provider)?;
    blocking(move || {
        let dir = match path {
            Some(value) => PathBuf::from(value),
            None => match choose_folder(&app)? { Some(dir) => dir, None => return Ok(publish(&app)) },
        };
        if !dir.is_absolute() || !dir.is_dir() { return Err(T::InvalidFolder.get().into()); }
        let dir = std::fs::canonicalize(dir).map_err(|_| T::InvalidFolder.get())?;
        let path = paths::display(&dir);
        let state = app.state::<Shared>();
        let _transaction = lock(&state.settings_lock);
        update_settings(&app, |s| {
            let homes = s.custom_homes.entry(provider.id().to_string()).or_default();
            if !homes.iter().any(|h| paths::same_display(h, &path)) { homes.push(path); }
        })?;
        configure_homes(&mut lock(&state.backend), &settings(&app));
        Ok(publish(&app))
    }).await
}

#[tauri::command]
async fn remove_custom_home(provider: String, path: String, app: AppHandle) -> Result<Value, String> {
    let provider = parse(&provider)?;
    blocking(move || {
        let state = app.state::<Shared>();
        let _transaction = lock(&state.settings_lock);
        update_settings(&app, |s| {
            if let Some(items) = s.custom_homes.get_mut(provider.id()) { items.retain(|p| !paths::same_display(p, &path)); }
            if s.home_pins.get(provider.id()).is_some_and(|p| paths::same_display(p, &path)) { s.home_pins.remove(provider.id()); }
        })?;
        let prefs = settings(&app);
        {
            let mut backend = lock(&state.backend);
            configure_homes(&mut backend, &prefs);
            if !prefs.home_pins.contains_key(provider.id()) { backend.pins.remove(&provider); }
        }
        Ok(publish(&app))
    }).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Shortcut { modifiers: u32, key: u32 }

impl Shortcut {
    fn parse(text: &str) -> Result<Self, String> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN};
        let mut parts = text.split('+').map(str::trim);
        let key = parts.next_back().unwrap_or("").to_ascii_uppercase();
        let mut modifiers = 0;
        for part in parts {
            let bit = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => MOD_CONTROL, "alt" => MOD_ALT, "shift" => MOD_SHIFT, "win" => MOD_WIN,
                _ => return Err(T::InvalidShortcut.get().into()),
            };
            if modifiers & bit != 0 { return Err(T::InvalidShortcut.get().into()); }
            modifiers |= bit;
        }
        let vk = if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() { u32::from(key.as_bytes()[0]) }
            else if let Some(n) = key.strip_prefix('F').and_then(|k| k.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)) { 0x70 + n - 1 }
            else { return Err(T::InvalidShortcut.get().into()); };
        if modifiers == 0 { return Err(T::InvalidShortcut.get().into()); }
        Ok(Self { modifiers, key: vk })
    }
}

struct RegisteredShortcut {
    shortcut: Shortcut,
    thread: u32,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl RegisteredShortcut {
    fn start(app: &AppHandle, shortcut: Shortcut) -> Result<Self, String> {
        use windows_sys::Win32::{System::Threading::GetCurrentThreadId,
            UI::{Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT},
            WindowsAndMessaging::{GetMessageW, PeekMessageW, PM_NOREMOVE, WM_HOTKEY}}};
        if app.state::<Shared>().fixture { return Ok(Self { shortcut, thread: 0, worker: None }); }
        let (tx, rx) = mpsc::sync_channel(1);
        let app = app.clone();
        let worker = std::thread::Builder::new().name("global-shortcut".into()).spawn(move || unsafe {
            let hwnd = std::ptr::null_mut();
            let mut msg = std::mem::zeroed();
            PeekMessageW(&mut msg, hwnd, 0, 0, PM_NOREMOVE);
            if RegisterHotKey(hwnd, 1, shortcut.modifiers | MOD_NOREPEAT, shortcut.key) == 0 { return; }
            if tx.send(GetCurrentThreadId()).is_ok() {
                drop(tx);
                while GetMessageW(&mut msg, hwnd, 0, 0) > 0 {
                    if msg.message == WM_HOTKEY && msg.wParam == 1 {
                        let handle = app.clone();
                        let _ = app.run_on_main_thread(move || toggle(&handle, flyout::Anchor::Tray));
                    }
                }
            }
            UnregisterHotKey(hwnd, 1);
        }).map_err(|_| T::InvalidShortcut.get())?;
        let thread = rx.recv().map_err(|_| T::InvalidShortcut.get())?;
        Ok(Self { shortcut, thread, worker: Some(worker) })
    }
}

impl Drop for RegisteredShortcut {
    fn drop(&mut self) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
        if self.thread != 0 && unsafe { PostThreadMessageW(self.thread, WM_QUIT, 0, 0) } != 0 {
            if let Some(worker) = self.worker.take() { let _ = worker.join(); }
        }
    }
}

#[tauri::command]
async fn set_global_shortcut(shortcut: Option<String>, app: AppHandle) -> Result<Value, String> {
    let keys = shortcut.as_deref().map(Shortcut::parse).transpose()?;
    blocking(move || {
        let state = app.state::<Shared>();
        let _transaction = lock(&state.settings_lock);
        let mut active = lock(&state.shortcut);
        let changed = active.as_ref().map(|r| r.shortcut) != keys;
        let replacement = if changed { keys.map(|keys| RegisteredShortcut::start(&app, keys)).transpose()? } else { None };
        update_settings(&app, |s| s.global_shortcut = shortcut)?;
        if changed { *active = replacement; }
        drop(active);
        Ok(publish(&app))
    }).await
}

#[tauri::command]
async fn set_overlay_monitor(monitor: Option<usize>, app: AppHandle) -> Result<Value, String> {
    if monitor.is_some_and(|index| !taskbar::list_monitors().iter().any(|m| m.index == index)) { return Err(T::InvalidItem.get().into()); }
    edit_preferences(app, move |s| s.overlay_monitor = monitor).await
}

#[tauri::command]
async fn set_window_pinned(pinned: bool, app: AppHandle) -> Result<Value, String> {
    blocking(move || { flyout::set_pinned(pinned); Ok(publish(&app)) }).await
}

#[tauri::command]
fn set_dialog_open(open: bool) { flyout::set_dialog_open(open); }

#[tauri::command]
async fn discard_recovery(provider: String, app: AppHandle) -> Result<Value, String> {
    let provider = parse(&provider)?;
    blocking(move || {
        let state = app.state::<Shared>();
        let _change = state.account_changes.start(provider)?;
        lock(&state.backend).discard_recovery(provider)?;
        Ok(publish(&app))
    }).await
}

#[tauri::command]
async fn clear_leftover_accounts(app: AppHandle) -> Result<Value, String> {
    blocking(move || {
        let state = app.state::<Shared>();
        let _transaction = lock(&state.settings_lock);
        let mut backend = lock(&state.backend);
        if backend.saving { return Err(T::InvalidItem.get().into()); }
        let result = backend.clear_accounts();
        drop(backend);
        let status = publish(&app);
        result?;
        Ok(status)
    }).await
}

#[tauri::command]
fn quit_app(app: AppHandle) { quit(&app); }

#[tauri::command]
async fn open_login_terminal(provider: String, app: AppHandle) -> Result<(), String> {
    let cmd = match parse(&provider)? { Provider::Claude => "claude", Provider::Codex => "codex login", Provider::Agy => "agy" };
    blocking(move || {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE;
        if app.state::<Shared>().fixture { return Ok(()); }
        let root = std::env::var_os("SystemRoot").ok_or(T::OpenTerminalFailed.get())?;
        std::process::Command::new(PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
            .args(["-NoLogo", "-NoProfile", "-NoExit", "-Command", cmd])
            .current_dir(dirs::home_dir().ok_or(T::OpenTerminalFailed.get())?)
            .creation_flags(CREATE_NEW_CONSOLE).spawn().map(|_| ()).map_err(|_| T::OpenTerminalFailed.get().into())
    }).await
}

const UPDATE_FEED: &str = "https://shrimpdev.win/downloads/token-usage/latest.json";

fn latest_release(endpoint: &str) -> Result<(String, String, bool), String> {
    use std::io::Read;
    let err = || T::UpdateCheckFailed.get().to_owned();
    let client = reqwest::blocking::Client::builder().timeout(http::TIMEOUT)
        .redirect(reqwest::redirect::Policy::none()).build().map_err(|_| err())?;
    let endpoint = paths::allowed_override_url(endpoint).ok_or_else(err)?;
    let response = client.get(endpoint).send().and_then(|r| r.error_for_status()).map_err(|_| err())?;
    if !response.status().is_success() { return Err(err()); }
    let mut bytes = Vec::new();
    response.take(65537).read_to_end(&mut bytes).map_err(|_| err())?;
    if bytes.len() > 65536 { return Err(err()); }
    parse_release(&bytes)
}

fn parse_release(bytes: &[u8]) -> Result<(String, String, bool), String> {
    let err = || T::UpdateCheckFailed.get().to_owned();
    let feed: Value = serde_json::from_slice(bytes).map_err(|_| err())?;
    let version = feed["version"].as_str().or(feed["latest"].as_str()).or(feed["tag_name"].as_str()).ok_or_else(err)?;
    let latest = semver::Version::parse(version.trim_start_matches('v')).map_err(|_| err())?;
    let current = semver::Version::parse(env!("CARGO_PKG_VERSION")).map_err(|_| err())?;
    let link = feed["url"].as_str().or(feed["html_url"].as_str()).unwrap_or("https://shrimpdev.win");
    let url = reqwest::Url::parse(link).map_err(|_| err())?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some()
        || !matches!(url.host_str(), Some("shrimpdev.win" | "github.com")) { return Err(err()); }
    Ok((latest.to_string(), url.into(), latest > current))
}

#[tauri::command]
async fn check_for_updates(app: AppHandle) -> Result<Value, String> {
    blocking(move || {
        let endpoint = paths::dev_env("TOKEN_USAGE_UPDATE_URL").unwrap_or_else(|| UPDATE_FEED.into());
        let result = latest_release(&endpoint);
        let mut info = json!({"current":env!("CARGO_PKG_VERSION"), "latest":null, "url":null, "error":null,
            "available":false, "checkedAt":accounts::iso(accounts::now_ms())});
        match result {
            Ok((version, url, newer)) => { info["latest"] = json!(version); info["url"] = json!(url); info["available"] = json!(newer); }
            Err(error) => info["error"] = json!(error),
        }
        *lock(&app.state::<Shared>().update_info) = Some(info);
        Ok(publish(&app))
    }).await
}

#[tauri::command]
async fn get_status(force: bool, provider: Option<String>, app: AppHandle) -> Result<Value, String> {
    blocking(move || {
        let provider = provider.as_deref().map(parse).transpose()?;
        if force {
            return Ok(refresh(&app, provider.as_ref().map_or(&Provider::ALL[..], std::slice::from_ref), Refresh::Requested(true)));
        }
        Ok(publish(&app))
    })
    .await
}

#[tauri::command]
async fn check_saved_accounts(provider: String, app: AppHandle) -> Result<Value, String> {
    let provider = parse(&provider)?;
    blocking(move || {
        let state = app.state::<Shared>();
        if provider == Provider::Codex { prepare_codex_read(&state); }
        let (active_work, saved_jobs, saved_context) = {
            let mut backend = lock(&state.backend);
            let active_work = backend.begin_current_saved_check(provider);
            let skip_key = active_work
                .as_ref()
                .map(|(_, ticket)| ticket.account().to_owned())
                .or_else(|| backend.active_in_flight_key(provider).map(str::to_owned));
            let saved_jobs = backend.begin_saved_accounts_check_except(provider, skip_key.as_deref());
            let saved_context = (!saved_jobs.is_empty()).then(|| (backend.http.clone(), backend.config.clone()));
            (active_work, saved_jobs, saved_context)
        };
        let mut status = publish(&app);
        if let Some(job) = active_work { run_job(&app, job); }
        if let Some((http, config)) = saved_context {
            if !run_saved_accounts_check(&app, provider, http, config, saved_jobs) {
                lock(&state.backend).finish_saved_accounts_check(provider, Vec::new());
                status = publish(&app);
            }
        }
        Ok(status)
    }).await
}

/// Switch accounts. Returns as soon as the local switch is done; the new account's limits
/// arrive with the next pushed status.
#[tauri::command]
async fn switch_account(provider: String, id: String, expected: accounts::ExpectedLogin, app: AppHandle) -> Result<Value, String> {
    let provider = parse(&provider)?;
    blocking(move || {
        let state = app.state::<Shared>();
        let _change = state.account_changes.start(provider)?;
        let result = lock(&state.backend).switch_from(provider, &id, Some(&expected));
        let status = publish(&app);
        result.map_err(|e| e.message)?;
        trigger(&app, provider, Refresh::Requested(true));
        Ok(status)
    })
    .await
}

#[tauri::command]
async fn recover_switch(provider: String, app: AppHandle) -> Result<Value, String> {
    let provider = parse(&provider)?;
    blocking(move || {
        let state = app.state::<Shared>();
        let _change = state.account_changes.start(provider)?;
        let result = lock(&state.backend).recover(provider);
        let status = publish(&app);
        result?;
        trigger(&app, provider, Refresh::Requested(true));
        Ok(status)
    })
    .await
}

#[tauri::command]
async fn remove_account(provider: String, id: String, expected: accounts::ExpectedLogin, app: AppHandle) -> Result<Value, String> {
    let provider = parse(&provider)?;
    blocking(move || {
        let state = app.state::<Shared>();
        let _change = state.account_changes.start(provider)?;
        let result = lock(&state.backend).remove_from(provider, &id, Some(&expected));
        let status = publish(&app);
        result?;
        Ok(status)
    })
    .await
}

/// Opt in or out of saving logins. Off: stop saving at once, persist the choice, then
/// delete what was saved. Each failure is reported, never shown as success.
#[tauri::command]
async fn set_account_saving(enabled: bool, app: AppHandle) -> Result<Value, String> {
    blocking(move || {
        let state = app.state::<Shared>().inner().clone();
        let _transaction = lock(&state.settings_lock);
        if enabled {
            if !lock(&state.backend).remote_enabled { return Err(T::InvalidItem.get().into()); }
            update_settings(&app, |s| s.save_accounts = Some(true))?;
            lock(&state.backend).saving = true;
        } else {
            lock(&state.backend).saving = false;
            codex_store::clear_secrets_cache();
            let persisted = update_settings(&app, |s| s.save_accounts = Some(false));
            let cleared = lock(&state.backend).clear_accounts();
            let status = publish(&app);
            codex_store::clear_secrets_cache();
            match (persisted, cleared) {
                (Err(e), Err(delete)) => return Err(M::restart_saving_cleanup(e, delete).to_string()),
                (Err(e), Ok(())) => return Err(M::restart_saving(e).to_string()),
                (_, Err(e)) => return Err(M::saving_off_cleanup(e).to_string()),
                _ => return Ok(status),
            }
        }
        let status = publish(&app);
        if enabled && status["providers"].as_array().into_iter().flatten().any(|p|
            p["provider"] == "agy" && p["commandSource"]["activeAccountId"].as_str().is_some_and(|id| id.starts_with("refresh:"))) {
            trigger(&app, Provider::Agy, Refresh::Requested(true));
        }
        Ok(status)
    })
    .await
}

#[tauri::command]
async fn set_taskbar(provider: String, visible: bool, app: AppHandle) -> Result<Value, String> {
    let provider = parse(&provider)?;
    blocking(move || {
        update_settings(&app, |s| {
            if visible {
                s.taskbar_hidden.remove(provider.id());
            } else {
                s.taskbar_hidden.insert(provider.id().to_string());
            }
        })?;
        Ok(publish(&app))
    })
    .await
}

/// `window` None = follow the lowest remaining window.
#[tauri::command]
async fn set_taskbar_window(provider: String, window: Option<String>, app: AppHandle) -> Result<Value, String> {
    let provider = parse(&provider)?;
    if window.as_ref().is_some_and(|w| w.len() > 200) {
        return Err(T::InvalidItem.get().into());
    }
    blocking(move || {
        let state = app.state::<Shared>();
        let _change = state.account_changes.start(provider)?;
        let snapshot = lock(&state.backend).snapshot();
        let account = snapshot["providers"].as_array().into_iter().flatten().find(|p| p["provider"] == provider.id())
            .and_then(|p| p["activeAccountId"].as_str()).map(|id| format!("{}:{id}", provider.id()));
        update_settings(&app, |s| {
            if let Some(id) = &window {
                s.taskbar_window.insert(provider.id().into(), id.clone());
            } else {
                s.taskbar_window.remove(provider.id());
            }
            if let Some(key) = account {
                s.taskbar_window.insert(key, window.unwrap_or_default());
            }
        })?;
        lock(&app.state::<Shared>().backend).set_setting_error("window-migration", None);
        Ok(publish(&app))
    })
    .await
}

/// Use one CLI folder when several exist (None: the most recently written one).
#[tauri::command]
async fn set_home_pin(provider: String, home: Option<String>, app: AppHandle) -> Result<Value, String> {
    let provider = parse(&provider)?;
    blocking(move || {
        let state = app.state::<Shared>().inner().clone();
        let _change = state.account_changes.start(provider)?;
        let _transaction = lock(&state.settings_lock);
        {
            let mut backend = lock(&state.backend);
            let before = backend.pins.clone();
            backend.set_pin(provider, home.as_deref())?;
            update_settings(&app, |s| s.home_pins = backend.pins.iter().map(|(p, h)| (p.id().to_string(), paths::display(h))).collect()).inspect_err(|_| backend.pins = before)?;
        }
        trigger(&app, provider, Refresh::Requested(true));
        Ok(publish(&app))
    })
    .await
}

fn change_setting(app: &AppHandle, key: &str, from_tray: bool, apply: impl FnOnce() -> Result<(), M>) -> Result<(), M> {
    let state = app.state::<Shared>();
    let _transaction = lock(&state.settings_lock);
    let result = apply();
    if result.is_ok() || from_tray {
        lock(&state.backend).set_setting_error(key, result.as_ref().err().cloned());
    }
    result
}

fn apply_interval(app: &AppHandle, secs: u64) -> Result<(), M> {
    if !supported_interval(secs) {
        return Err(T::InvalidInterval.into());
    }
    let state = app.state::<Shared>();
    let result = update_settings(app, |s| s.interval_secs = secs);
    let actual = lock(&state.settings).interval_secs;
    for (s, item) in &state.interval_items {
        let _ = item.set_checked(*s == actual);
    }
    result?;
    lock(&state.backend).interval_secs = secs;
    let _ = state.wake.send(PollWake::Replan);
    Ok(())
}

#[tauri::command]
async fn set_interval(secs: u64, app: AppHandle) -> Result<Value, String> {
    blocking(move || {
        change_setting(&app, "interval", false, || apply_interval(&app, secs))?;
        Ok(publish(&app))
    })
    .await
}

const STARTUP_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
const APPROVAL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

fn startup_registered() -> std::io::Result<bool> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let root = RegKey::predef(HKEY_CURRENT_USER);
    let command = root.open_subkey(STARTUP_KEY).and_then(|k| k.get_value::<String,_>("Token Usage"));
    match command {
        Ok(command) if !command.is_empty() => {
            let approval = root.open_subkey(APPROVAL_KEY).and_then(|k| k.get_raw_value("Token Usage"));
            Ok(!approval.is_ok_and(|value| matches!(value.bytes.first(), Some(3 | 7))))
        }
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn quoted_startup_command(exe: &std::path::Path) -> std::ffi::OsString {
    let mut command = std::ffi::OsString::from("\"");
    command.push(exe);
    command.push("\" --hidden");
    command
}

fn migrate_startup_command() -> std::io::Result<()> {
    use winreg::{enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE}, RegKey};
    let root = RegKey::predef(HKEY_CURRENT_USER);
    let key = match root.open_subkey_with_flags(STARTUP_KEY, KEY_READ | KEY_SET_VALUE) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        key => key?,
    };
    let previous: std::ffi::OsString = match key.get_value("Token Usage") {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        value => value?,
    };
    let exe = std::env::current_exe()?;
    let prior_exe = exe.with_file_name("session-manager.exe");
    let unquoted = |path: &std::path::Path| {
        let mut value = path.as_os_str().to_owned();
        value.push(" --hidden");
        value
    };
    if previous == unquoted(&exe) || previous == unquoted(&prior_exe) || previous == quoted_startup_command(&prior_exe) {
        key.set_value("Token Usage", &quoted_startup_command(&exe))?;
    }
    Ok(())
}

fn write_startup_registration(enabled: bool) -> std::io::Result<()> {
    use winreg::{enums::{HKEY_CURRENT_USER, KEY_SET_VALUE}, RegKey};
    let root = RegKey::predef(HKEY_CURRENT_USER);
    let remove = |path: &str| {
        match root.open_subkey_with_flags(path, KEY_SET_VALUE).and_then(|k| k.delete_value("Token Usage")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    };
    if enabled {
        let quoted = quoted_startup_command(&std::env::current_exe()?);
        root.create_subkey(STARTUP_KEY)?.0.set_value("Token Usage", &quoted)?;
    } else {
        remove(STARTUP_KEY)?;
    }
    remove(APPROVAL_KEY)
}

fn send_notification(app: &AppHandle, title: &str, body: &str) -> Result<(), String> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let root = RegKey::predef(HKEY_CURRENT_USER);
    for (path, value) in [
        (r"SOFTWARE\Microsoft\Windows\CurrentVersion\PushNotifications", "ToastEnabled"),
        (r"SOFTWARE\Microsoft\Windows\CurrentVersion\Notifications\Settings\kr.argos.tokenusage", "Enabled"),
    ] {
        if root.open_subkey(path).and_then(|k| k.get_value::<u32,_>(value)).ok() == Some(0) {
            return Err(T::NotificationsDisabledOs.get().into());
        }
    }
    app.notification().builder().title(title).body(body).show().map_err(|e| e.to_string())
}

fn autostart_enabled(app: &AppHandle) -> Result<bool, M> {
    let state = app.state::<Shared>();
    state.desktop.autostart(|| startup_registered().map_err(M::read_autostart))
}

fn apply_autostart(app: &AppHandle, enabled: bool) -> Result<(), M> {
    let state = app.state::<Shared>();
    let mut cache = lock(&state.known_autostart);
    let result = state.desktop.set_autostart(enabled, || {
        write_startup_registration(enabled).map_err(M::change_autostart)
    });
    let actual = autostart_enabled(app);
    let checked = cache.after_command(actual.as_ref().ok().copied().or_else(|| result.is_ok().then_some(enabled)));
    if let Some(MenuItemKind::Check(item)) = state.menu.get("autostart") { let _ = item.set_checked(checked); }
    result.and(actual.map(|_| ()))
}

#[tauri::command]
async fn set_autostart(enabled: bool, app: AppHandle) -> Result<Value, String> {
    blocking(move || {
        change_setting(&app, "autostart", false, || apply_autostart(&app, enabled))?;
        Ok(publish(&app))
    })
    .await
}

fn translate_menu(state: &App) -> tauri::Result<()> {
    for (id, label) in [("open", T::Open), ("settings", T::SettingsMenu), ("refresh", T::Refresh), ("quit", T::Quit)] {
        if let Some(MenuItemKind::MenuItem(item)) = state.menu.get(id) { item.set_text(label.get())?; }
    }
    if let Some(MenuItemKind::Submenu(item)) = state.menu.get("quick-switch") { item.set_text(T::QuickSwitchMenu.get())?; }
    if let Some(MenuItemKind::Submenu(item)) = state.menu.get("period") { item.set_text(T::RefreshInterval.get())?; }
    if let Some(MenuItemKind::Check(item)) = state.menu.get("autostart") { item.set_text(T::Autostart.get())?; }
    if let Some(MenuItemKind::Submenu(item)) = state.menu.get("readout-mode") { item.set_text(T::ReadoutMenu.get())?; }
    for (mode, item) in &state.mode_items { item.set_text(mode.label().get())?; }
    for ((_, item), (_, label)) in state.interval_items.iter().zip(INTERVALS) { item.set_text(label.get())?; }
    Ok(())
}

fn parse_language(value: &str) -> Result<Language, String> {
    serde_json::from_value(json!(value)).map_err(|_| T::InvalidLanguage.get().into())
}

#[tauri::command]
async fn set_language(language: String, app: AppHandle) -> Result<Value, String> {
    let language = parse_language(&language)?;
    blocking(move || {
        let state = app.state::<Shared>();
        let menu = {
            let _language = state.language_lock.write().unwrap_or_else(|e| e.into_inner());
            update_settings(&app, |s| s.language = language)?;
            i18n::activate(language.resolve());
            taskbar::refresh_language();
            translate_menu(&state)
        };
        let status = publish(&app);
        menu.map_err(|e| e.to_string())?;
        Ok(status)
    }).await
}

#[tauri::command]
async fn set_notifications(enabled: bool, app: AppHandle) -> Result<Value, String> {
    blocking(move || {
        update_settings(&app, |s| s.notifications = enabled)?;
        Ok(publish(&app))
    })
    .await
}

#[tauri::command]
async fn test_notification(app: AppHandle) -> Result<Value, String> {
    blocking(move || {
        let locale = i18n::current();
        let result = app.state::<Shared>().desktop.notify(|| send_notification(&app, T::TestNotification.at(locale), T::TestNotificationBody.at(locale)));
        *lock(&app.state::<Shared>().last_notification_error) = result.as_ref().err().map(|e| e.to_string());
        let status = publish(&app);
        result.map_err(|e| M::notification_failed(e).to_string())?;
        Ok(status)
    })
    .await
}

#[tauri::command]
async fn set_readout_mode(mode: Value, app: AppHandle) -> Result<Value, String> {
    let mode = serde_json::from_value(mode).map_err(|_| T::InvalidReadoutMode.get())?;
    blocking(move || {
        apply_readout_mode(&app, mode, false)?;
        Ok(publish(&app))
    }).await
}

fn apply_readout_mode(app: &AppHandle, mode: ReadoutMode, native_menu: bool) -> Result<(), M> {
    change_setting(app, "readout-mode", native_menu, || {
        let result = update_settings(app, |s| s.readout_mode = mode);
        let state = app.state::<Shared>();
        let current = lock(&state.settings).readout_mode;
        for (choice, item) in &state.mode_items { let _ = item.set_checked(*choice == current); }
        if result.is_ok() { taskbar::set_mode(current); }
        result
    })
}

#[tauri::command]
async fn set_reset_alerts(enabled: bool, app: AppHandle) -> Result<Value, String> {
    blocking(move || {
        update_settings(&app, |s| s.reset_alerts = enabled)?;
        Ok(publish(&app))
    }).await
}

#[tauri::command]
async fn set_overlay_opacity(percent: u8, app: AppHandle) -> Result<Value, String> {
    if !readout::valid_opacity(percent) { return Err(T::InvalidOpacity.get().into()); }
    blocking(move || {
        change_setting(&app, "overlay-opacity", false, || {
            update_settings(&app, |s| s.overlay_opacity = percent)?;
            taskbar::set_opacity(percent);
            Ok(())
        })?;
        Ok(publish(&app))
    }).await
}

fn reset_overlay(app: &AppHandle, native_menu: bool) -> Result<(), M> {
    change_setting(app, "overlay-position", native_menu, || {
        update_settings(app, |s| s.overlay_position = None)?;
        taskbar::reset_position();
        Ok(())
    })
}

#[tauri::command]
async fn reset_overlay_position(app: AppHandle) -> Result<Value, String> {
    blocking(move || {
        reset_overlay(&app, false)?;
        Ok(publish(&app))
    }).await
}

fn clamp_aspect_max_height(max_height: f64, scale: f64, fit: Option<u32>) -> Option<u32> {
    if !max_height.is_finite() || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let mut max = (max_height * scale).clamp(0.0, i32::MAX as f64) as u32;
    if let Some(fit) = fit {
        let fit = fit.min(i32::MAX as u32);
        max = if max == 0 { fit } else { max.min(fit) };
    }
    Some(max.min(i32::MAX as u32))
}

/// Page proportions from the UI (client height ÷ width) and the tallest the window may be,
/// both in the window's own (logical) pixels. The width stays fixed; the height follows the
/// ratio, capped by `max_height` and by the work area, and the flyout is re-anchored.
#[tauri::command]
fn set_window_aspect(ratio: f64, max_height: f64, window: tauri::WebviewWindow) {
    let scale = window.scale_factor().unwrap_or(1.0);
    let Some(max) = clamp_aspect_max_height(max_height, scale, flyout::max_height(&window)) else {
        return;
    };
    if aspect::set(ratio, max) && window.is_visible().unwrap_or(false) {
        flyout::position(&window);
    }
}

/// Close the flyout (Esc, a close button in the UI).
#[tauri::command]
fn hide_window(app: AppHandle) {
    flyout::hide(&app);
}

#[tauri::command]
async fn dismiss_notices(ids: Option<Vec<u64>>, app: AppHandle) -> Result<Value, String> {
    blocking(move || {
        lock(&app.state::<Shared>().backend).dismiss_notices(ids.as_deref());
        Ok(publish(&app))
    })
    .await
}

/// Diagnostics for support: versions, per-service state, storage, notifications, widget.
/// Emails and the profile path are masked; no tokens, files or request headers.
#[tauri::command]
async fn get_diagnostics(app: AppHandle) -> Result<String, String> {
    blocking(move || {
        let state = app.state::<Shared>().inner().clone();
        let _language = state.language_lock.read().unwrap_or_else(|e| e.into_inner());
        let services = lock(&state.backend).diagnostics();
        let s = settings(&app);
        let w = taskbar::state(s.readout_mode);
        let mut report = json!({
            "app": app.package_info().version.to_string(),
            "appVersion": env!("CARGO_PKG_VERSION"),
            "windowsBuild": taskbar::windows_build(),
            "settings": { "language": s.language, "locale": i18n::current(), "intervalSecs": s.interval_secs, "notifications": s.notifications,
                "readoutMode": s.readout_mode, "resetAlerts": s.reset_alerts, "overlayOpacity": s.overlay_opacity,
                "autostart": autostart_enabled(&app).ok(), "homePinned": s.home_pins.keys().collect::<Vec<_>>() },
            "notificationError": *lock(&state.last_notification_error),
            "widget": w,
            "services": services,
        });
        mask_diagnostics(&mut report);
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())
    })
    .await
}

fn mask_diagnostics(value: &mut Value) {
    match value {
        Value::String(text) => *text = paths::mask_text(text),
        Value::Array(values) => values.iter_mut().for_each(mask_diagnostics),
        Value::Object(fields) => fields.values_mut().for_each(mask_diagnostics),
        _ => {}
    }
}

type IntervalItems = Vec<(u64, CheckMenuItem<Wry>)>;
struct TrayMenu {
    menu: Menu<Wry>,
    intervals: IntervalItems,
    modes: Vec<(ReadoutMode, CheckMenuItem<Wry>)>,
    autostart: bool,
}

fn build_menu(app: &AppHandle, settings: &Settings, desktop: &DesktopEffects) -> tauri::Result<TrayMenu> {
    let open = MenuItem::with_id(app, "open", T::Open.get(), true, None::<&str>)?;
    let quick = Submenu::with_id(app, "quick-switch", T::QuickSwitchMenu.get(), false)?;
    let preferences = MenuItem::with_id(app, "settings", T::SettingsMenu.get(), true, None::<&str>)?;
    let reload = MenuItem::with_id(app, "refresh", T::Refresh.get(), true, None::<&str>)?;
    let items: IntervalItems = INTERVALS
        .iter()
        .map(|(secs, label)| CheckMenuItem::with_id(app, format!("interval-{secs}"), label.get(), true, *secs == settings.interval_secs, None::<&str>).map(|i| (*secs, i)))
        .collect::<tauri::Result<_>>()?;
    let refs: Vec<&dyn tauri::menu::IsMenuItem<Wry>> = items.iter().map(|(_, i)| i as _).collect();
    let period = Submenu::with_id_and_items(app, "period", T::RefreshInterval.get(), true, &refs)?;
    let modes = ReadoutMode::ALL.into_iter().map(|mode| {
        CheckMenuItem::with_id(app, mode.menu_id(), mode.label().get(), true, mode == settings.readout_mode, None::<&str>).map(|item| (mode, item))
    }).collect::<tauri::Result<Vec<_>>>()?;
    let refs: Vec<&dyn tauri::menu::IsMenuItem<Wry>> = modes.iter().map(|(_, item)| item as _).collect();
    let readout = Submenu::with_id_and_items(app, "readout-mode", T::ReadoutMenu.get(), true, &refs)?;
    let enabled = desktop.autostart(|| startup_registered().map_err(M::read_autostart)).unwrap_or(false);
    let autostart = CheckMenuItem::with_id(app, "autostart", T::Autostart.get(), true, enabled, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", T::Quit.get(), true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &reload, &preferences, &quick, &readout, &period, &autostart, &separator, &quit])?;
    Ok(TrayMenu { menu, intervals: items, modes, autostart: enabled })
}

#[derive(Clone, PartialEq, Eq)]
struct QuickAccount {
    action: String,
    label: String,
    provider: Provider,
    id: String,
    enabled: bool,
    home: Option<String>,
    current: Option<String>,
}

fn sync_quick_menu(app: &AppHandle, state: &App, providers: &[Value]) -> tauri::Result<()> {
    let mut choices = Vec::new();
    for p in providers {
        let Some(provider) = p["provider"].as_str().and_then(Provider::parse) else { continue };
        let Some(accounts) = p["accounts"].as_array().filter(|a| a.len() >= 2) else { continue };
        for account in accounts {
            let Some(id) = account["id"].as_str() else { continue };
            let name = ["alias", "email", "maskedId"].iter().find_map(|k| account[*k].as_str()).unwrap_or("…");
            choices.push(QuickAccount {
                action: format!("quick-switch:{}:{id}", provider.id()),
                label: format!("{} · {}", provider.label(), name.replace('&', "&&")),
                provider, id: id.into(),
                home: p["commandSource"]["home"].as_str().map(str::to_owned),
                current: p["commandSource"]["activeAccountId"].as_str().map(str::to_owned),
                enabled: p["accountActions"]["switch"] == true && p["recoveryPending"] != true
                    && account["current"] != true && account["storageState"] == "ok",
            });
        }
    }
    let mut cache = lock(&state.quick_accounts);
    if *cache == choices { return Ok(()); }
    let Some(MenuItemKind::Submenu(menu)) = state.menu.get("quick-switch") else { return Ok(()) };
    for _ in menu.items()? { menu.remove_at(0)?; }
    for row in &choices {
        menu.append(&MenuItem::with_id(app, &row.action, &row.label, row.enabled, None::<&str>)?)?;
    }
    menu.set_enabled(!choices.is_empty())?;
    *cache = choices;
    Ok(())
}

fn native_refresh(app: &AppHandle, cause: Refresh) {
    let app = app.clone();
    std::thread::spawn(move || {
        let Some(_operation) = LOCAL_WORK.enter() else { return };
        refresh_all(&app, cause);
    });
}

fn on_menu(app: &AppHandle, id: &str) {
    match id {
        "open" => show(app),
        "settings" => flyout::show_at(app, flyout::Anchor::Tray, true),
        "reset-position" => { let _ = reset_overlay(app, true); publish(app); }
        "refresh" => native_refresh(app, Refresh::Requested(true)),
        "autostart" => {
            let app = app.clone();
            // Off the menu thread: publishing may wait for the backend.
            std::thread::spawn(move || {
                let Some(_operation) = LOCAL_WORK.enter() else { return };
                let _ = change_setting(&app, "autostart", true, || {
                    let enabled = autostart_enabled(&app).inspect_err(|_| {
                        let state = app.state::<Shared>();
                        let cache = lock(&state.known_autostart);
                        if let Some(MenuItemKind::Check(item)) = state.menu.get("autostart") { let _ = item.set_checked(cache.value); }
                    })?;
                    apply_autostart(&app, !enabled)
                });
                publish(&app);
            });
        }
        action if action.starts_with("quick-switch:") => {
            let app = app.clone();
            let action = action.to_owned();
            tauri::async_runtime::spawn(async move {
                let choice = lock(&app.state::<Shared>().quick_accounts).iter().find(|c| c.enabled && c.action == action).cloned();
                if let Some(row) = choice {
                    let expected = accounts::ExpectedLogin { home: row.home, active_account_id: row.current };
                    if let Err(e) = switch_account(row.provider.id().into(), row.id, expected, app.clone()).await {
                        lock(&app.state::<Shared>().backend).notice(e.into());
                        publish(&app);
                    }
                }
            });
        }
        "quit" => quit(app),
        other => {
            if let Some(mode) = ReadoutMode::ALL.into_iter().find(|m| m.menu_id() == other) {
                let app = app.clone();
                std::thread::spawn(move || {
                    let Some(_operation) = LOCAL_WORK.enter() else { return };
                    let _ = apply_readout_mode(&app, mode, true);
                    publish(&app);
                });
            } else if let Some(secs) = other.strip_prefix("interval-").and_then(|s| s.parse().ok()) {
                let app = app.clone();
                // Off the menu thread: settings I/O and publishing may take a moment.
                std::thread::spawn(move || {
                    let Some(_operation) = LOCAL_WORK.enter() else { return };
                    let _ = change_setting(&app, "interval", true, || apply_interval(&app, secs));
                    publish(&app);
                });
            }
        }
    }
}

fn quit(app: &AppHandle) {
    if !LOCAL_WORK.close() { return; }
    let _ = app.state::<Shared>().wake.send(PollWake::Quit);
    let app = app.clone();
    std::thread::spawn(move || {
        LOCAL_WORK.wait_idle();
        codex_store::clear_secrets_cache();
        taskbar::stop();
        app.exit(0);
    });
}

#[cfg(debug_assertions)]
#[tauri::command]
async fn smoke_tray_quit(app: AppHandle) -> Result<(), String> {
    use std::time::Instant;
    if !app.state::<Shared>().fixture || app.config().identifier != "kr.argos.tokenusage.smoketest" {
        return Err(T::SmokeOnly.get().into());
    }
    blocking(move || {
        let state = app.state::<Shared>();
        let dir = state.settings_path.parent().ok_or(T::SmokePathMissing.get())?;
        on_menu(&app, "quit");
        std::fs::write(dir.join("quit-started"), b"").map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(15);
        while !dir.join("finish-work").exists() {
            if Instant::now() >= deadline { return Err(T::SmokeQuitTimeout.get().into()); }
            std::thread::sleep(Duration::from_millis(25));
        }
        accounts::write_atomic(&dir.join("work-finished"), b"done").map_err(|e| e.to_string())
    }).await
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PollWake { Replan, Widget, Resume, Quit }

fn poll(app: AppHandle, wake: mpsc::Receiver<PollWake>) {
    std::thread::spawn(move || {
        let mut event = None;
        let mut stale_at = None;
        loop {
            let Some(operation) = LOCAL_WORK.enter() else { return };
            let state = app.state::<Shared>();
            let now = lock(&state.backend).config.clock.now_ms();
            let reset = *lock(&state.next_reset);
            if event != Some(PollWake::Replan) || reset.is_some_and(|t| t <= now) || stale_at.is_some_and(|t| t <= now) { publish(&app); }
            // Check local CLI account changes at least once a minute, even with no logins.
            let mut wait_ms = 60_000;
            let schedule = {
                let backend = lock(&state.backend);
                stale_at = backend.next_stale_at();
                if let Some(deadline) = stale_at { wait_ms = wait_ms.min(deadline.saturating_sub(now).max(1)); }
                Provider::ALL.map(|provider| (provider, backend.schedule(provider), backend.auto_poll_enabled(provider)))
            };
            for (provider, (due, expiry), resume_enabled) in schedule {
                if event == Some(PollWake::Resume) && resume_enabled {
                    trigger(&app, provider, Refresh::Requested(true));
                } else if due == Some(0) {
                    trigger(&app, provider, Refresh::Scheduled);
                }
                for delay in [due, expiry].into_iter().flatten().filter(|ms| *ms > 0) {
                    wait_ms = wait_ms.min(delay);
                }
            }
            let reset = *lock(&state.next_reset);
            if let Some(reset) = reset {
                let now = lock(&state.backend).config.clock.now_ms();
                wait_ms = wait_ms.min(reset.saturating_sub(now).max(0));
            }
            drop(operation);
            event = match wake.recv_timeout(Duration::from_millis(wait_ms as u64)) {
                Ok(mut reason) => {
                    for queued in wake.try_iter() {
                        reason = reason.max(queued);
                    }
                    if reason == PollWake::Quit { return; }
                    Some(reason)
                }
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
        }
    });
}

fn visible_launch(args: impl IntoIterator<Item = String>) -> bool {
    !args.into_iter().any(|arg| arg == HIDDEN_ARG)
}

#[test]
fn hidden_launch_does_not_open_an_existing_window() {
    assert!(!visible_launch(["app".into(), "--hidden".into()]));
    assert!(visible_launch(["app".into()]));
}

fn smoke_launch_matches(expected: Option<&str>, identifier: &str, fixture: bool) -> bool {
    expected.is_none_or(|expected| fixture && identifier == expected)
}

#[test]
fn smoke_launch_requires_the_compiled_identifier_and_fixture_on_every_start() {
    let smoke = "kr.argos.tokenusage.smoketest";
    assert!(smoke_launch_matches(Some(smoke), smoke, true));
    assert!(!smoke_launch_matches(Some(smoke), smoke, false));
    assert!(!smoke_launch_matches(Some(smoke), "kr.argos.tokenusage", true));
    assert!(smoke_launch_matches(None, "kr.argos.tokenusage", false));
}

pub fn run() {
    let context = tauri::generate_context!();
    let fixture = paths::dev_env("TOKEN_USAGE_FIXTURE").as_deref() == Some("1");
    let expected = paths::dev_env("TOKEN_USAGE_EXPECTED_IDENTIFIER");
    assert!(smoke_launch_matches(expected.as_deref(), &context.config().identifier, fixture), "{}", T::SmokeMismatch.get());
    if !fixture {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            taskbar::restore();
            default_hook(info);
        }));
    }
    tauri::Builder::default()
        // Must be first: a second launch focuses the running instance instead.
        .plugin(tauri_plugin_single_instance::init(|app, args, _| { if visible_launch(args) { show(app); } }))
        .plugin(tauri_plugin_notification::init())
        .setup(move |app| {
            // The test override must cover settings and the legacy-migration source too,
            // or a test instance would read (and migrate) the real profile.
            let roaming = match paths::dev_env("USAGE_DATA_DIR") {
                Some(dir) => PathBuf::from(dir),
                None => app.path().app_data_dir()?,
            };
            // Saved logins live in the local (non-roaming) profile; settings may roam.
            let config = paths::Config::discover(app.path().app_local_data_dir()?);
            let settings_path = roaming.join("settings.json");
            let (mut settings, load_error) = load_settings(&settings_path);
            i18n::activate(settings.language.resolve());
            let mut backend = backend::Backend::new(config, Arc::new(http::Reqwest::new()));
            let monitor_path = backend.config.data.join("monitor-state.json");
            let existing = settings_path.is_file() || backend.saved_count().unwrap_or(0) > 0
                || accounts::Store::new(&roaming).count().unwrap_or(0) > 0;
            let consent = fixture || settings.onboarding_completed.unwrap_or(existing);
            settings.onboarding_completed = Some(consent);
            backend.remote_enabled = consent;
            configure_homes(&mut backend, &settings);
            backend.config.allow_agy_cli = settings.allow_agy_cli;
            backend.polling_disabled = settings.polling_disabled.iter().filter_map(|p| Provider::parse(p)).collect();
            if consent { backend.recover_interrupted(); }
            if consent { backend.initialize_saving(&roaming, settings.save_accounts, load_error.as_ref()); }
            backend.interval_secs = settings.interval_secs;
            for (p, h) in &settings.home_pins {
                if let Some(p) = Provider::parse(p) {
                    backend.pins.insert(p, PathBuf::from(h));
                }
            }
            if !fixture {
                if let Err(e) = migrate_startup_command() { backend.notice(M::change_autostart(e)); }
            }
            let desktop = DesktopEffects::new(fixture);
            let tray_menu = build_menu(app.handle(), &settings, &desktop)?;
            let (tx, rx) = mpsc::channel();
            let mode = settings.readout_mode;
            let opacity = settings.overlay_opacity;
            let position = settings.overlay_position;
            app.manage::<Shared>(Arc::new(App {
                backend: Mutex::new(backend),
                monitor: Mutex::new(monitor::Monitor::load(&monitor_path)),
                monitor_path, monitor_dirty: Default::default(), shortcut: Default::default(), update_info: Default::default(), last_refresh: Default::default(), backup_notice: Default::default(),
                published_revision: Mutex::new(0),
                settings: Mutex::new(settings),
                settings_path,
                settings_lock: Mutex::new(()),
                failed_window_migrations: Mutex::new(WindowMigrationTracker::default()),
                account_changes: AccountChanges::default(),
                wake: tx.clone(),
                next_reset: Mutex::new(None),
                language_lock: Default::default(),
                last_notification_error: Mutex::new(None),
                known_autostart: Mutex::new(AutostartCache { value: tray_menu.autostart, ..Default::default() }),
                fixture,
                desktop,
                menu: tray_menu.menu,
                quick_accounts: Default::default(),
                interval_items: tray_menu.intervals,
                mode_items: tray_menu.modes,
            }));
            if let Some(binding) = self::settings(app.handle()).global_shortcut {
                let state = app.state::<Shared>();
                match Shortcut::parse(&binding).and_then(|keys| RegisteredShortcut::start(app.handle(), keys)) {
                    Ok(binding) => *lock(&state.shortcut) = Some(binding),
                    Err(_) => lock(&state.backend).notice(T::InvalidShortcut.into()),
                }
            }
            app.on_menu_event(|app, event| on_menu(app, event.id().as_ref()));
            let mut tray =
                TrayIconBuilder::with_id(TRAY_ID).tooltip("Token Usage").menu(&app.state::<Shared>().menu).show_menu_on_left_click(false).on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        toggle(tray.app_handle(), flyout::Anchor::Tray);
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            // Opt-in visual QA for the separately identified debug app. Normal smoke has no native readout.
            let visual_fixture = fixture && app.config().identifier == "kr.argos.tokenusage.readouttest"
                && paths::dev_env("TOKEN_USAGE_VISUAL_READOUT").as_deref() == Some("1");
            if !fixture || visual_fixture {
                let prefs = self::settings(app.handle());
                apply_appearance(&prefs);
                taskbar::set_mode(mode);
                taskbar::set_opacity(opacity);
                let handle = app.handle().clone();
                let overlay = handle.clone();
                let save = handle.clone();
                let widget_events = tx.clone();
                let menu_handle = handle.clone();
                taskbar::on_context_action(move |id, anchor| {
                    let Some(_operation) = LOCAL_WORK.enter() else { return };
                    match id {
                        "open" | "settings" => {
                            flyout::show_at(&menu_handle, anchor, id == "settings");
                            native_refresh(&menu_handle, Refresh::Open);
                        }
                        "reset-position" => { let _ = reset_overlay(&menu_handle, true); publish(&menu_handle); }
                        other => on_menu(&menu_handle, other),
                    }
                });
                taskbar::start(position,
                    move |bounds| toggle(&handle, bounds.map_or(flyout::Anchor::Tray, flyout::Anchor::Widget)),
                    move || toggle(&overlay, taskbar::overlay_bounds().map_or(flyout::Anchor::Tray, flyout::Anchor::Overlay)),
                    move |p| {
                        let Some(_operation) = LOCAL_WORK.enter() else { return };
                        let state = save.state::<Shared>();
                        let _transaction = lock(&state.settings_lock);
                        if taskbar::position_reset_pending() { return; }
                        let result = update_settings(&save, |s| s.overlay_position = Some(p));
                        lock(&state.backend).set_setting_error("overlay-position", result.err());
                        let _ = state.wake.send(PollWake::Widget);
                    },
                    move || { let _ = widget_events.send(PollWake::Widget); });
                if !fixture && taskbar::uses_narrow_mode() { taskbar::spawn_watchdog(); }
            }
            if let Some(window) = app.get_webview_window("main") {
                #[cfg(windows)]
                window.with_webview(|webview| unsafe {
                    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3;
                    use windows_core::Interface;
                    // Let the app handle F5 and Ctrl+R while preserving text editing shortcuts.
                    if let Ok(settings) = webview.controller().CoreWebView2().and_then(|w| w.Settings())
                        .and_then(|s| s.cast::<ICoreWebView2Settings3>()) {
                        let _ = settings.SetAreBrowserAcceleratorKeysEnabled(false);
                    }
                })?;
                if let Ok(theme) = window.theme() {
                    taskbar::set_light_theme(theme == tauri::Theme::Light);
                }
                if let Ok(hwnd) = window.hwnd() {
                    aspect::attach(hwnd.0 as isize, tx);
                }
            }
            flyout::set_auto_hide(!fixture);
            if !consent || visible_launch(std::env::args()) {
                flyout::show(app.handle());
            }
            poll(app.handle().clone(), rx);
            Ok(())
        })
        .on_window_event(|window, event| {
            match event {
                tauri::WindowEvent::ThemeChanged(theme) if window.label() == "main" => {
                    taskbar::set_light_theme(*theme == tauri::Theme::Light);
                }
                // Closing hides to the tray; quit from the tray menu.
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    let _ = window.hide();
                }
                // A flyout: clicking anywhere else closes it.
                tauri::WindowEvent::Focused(false) if window.label() == "main" => {
                    if let Some(w) = window.app_handle().get_webview_window("main") {
                        flyout::on_blur(&w);
                    }
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_status, check_saved_accounts, complete_onboarding, set_display_metric, set_theme, set_alert_thresholds, set_allow_agy_cli,
            set_provider_options, set_account_alias, set_global_shortcut, add_custom_home, remove_custom_home, set_overlay_monitor, set_window_pinned, set_dialog_open,
            discard_recovery, open_login_terminal, check_for_updates, clear_leftover_accounts, quit_app,
            switch_account,
            recover_switch,
            remove_account,
            set_account_saving,
            set_taskbar,
            set_taskbar_window,
            set_home_pin,
            set_interval,
            set_autostart,
            set_language,
            set_notifications,
            test_notification,
            set_readout_mode,
            set_reset_alerts,
            set_overlay_opacity,
            reset_overlay_position,
            dismiss_notices,
            set_window_aspect,
            hide_window,
            get_diagnostics,
            #[cfg(debug_assertions)]
            smoke_tray_quit,
        ])
        .build(context)
        .unwrap_or_else(|error| panic!("{}: {error}", T::StartupFailed.get()))
        .run(|app, event| {
            if let tauri::RunEvent::ExitRequested { code: None, ref api, .. } = event {
                api.prevent_exit();
                quit(app);
            }
            // Give the task button area back however the app ends.
            if let tauri::RunEvent::Exit = event {
                taskbar::stop();
            }
        });
}

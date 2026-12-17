//! Native Windows quota readout. Windows 10 can reserve space in a horizontal
//! task list. On Windows 11 the XAML and HWND hit regions must agree that a
//! gap is safe. If no gap is confirmed, the interactive overlay takes over.
use crate::{
    i18n::Text as T,
    provider::Provider,
    readout::{Display, Mode, Position},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub provider: Provider,
    /// Remaining percent of the chosen window; None when there is no limit data.
    pub remaining: Option<f64>,
    /// "fresh" | "stale" | "expired" (see backend::freshness).
    pub freshness: String,
    pub has_error: bool,
    pub tooltip: String,
}

/// Keep an enabled, installed service clickable during a temporary sign-out.
/// A previous account's windows are not evidence for the next login.
pub(crate) fn provider_items(providers: &[serde_json::Value], used: bool) -> Vec<Item> {
    providers
        .iter()
        .filter_map(|p| {
            if p["hidden"] == true || p["taskbar"] == false {
                return None;
            }
            let provider = Provider::parse(p["provider"].as_str()?)?;
            let authenticated = p["authenticated"] == true;
            let has_error = crate::provider_error(p).is_some();
            if !authenticated && !has_error && p["installed"] != true {
                return None;
            }
            let shown = if authenticated { crate::readout(p) } else { None };
            Some(Item {
                provider,
                remaining: shown.and_then(crate::remaining),
                freshness: shown
                    .and_then(|w| w["freshness"].as_str())
                    .unwrap_or("fresh")
                    .to_owned(),
                has_error,
                tooltip: crate::widget_tooltip(provider, p, shown, used),
            })
        })
        .collect()
}

#[test]
fn temporary_sign_out_keeps_a_placeholder_without_reusing_an_old_account_quota() {
    let mut status = serde_json::json!({
        "provider": "claude", "installed": true, "authenticated": false, "taskbar": true,
        "windows": [{"id":"week", "utilization":9, "freshness":"fresh"}]
    });
    for used in [false, true] {
        let items = provider_items(std::slice::from_ref(&status), used);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].remaining, None);
        assert_eq!(items[0].text_for_metric(used), "–");
        assert!(!items[0].tooltip.contains('%'));
        assert_eq!(
            crate::readout::display(Mode::Off, items.is_empty(), "shown", false, true).code,
            "off"
        );
    }
    status["authenticated"] = true.into();
    let restored = provider_items(&[status], false);
    assert_eq!(restored[0].text_for_metric(false), "91%");
}

#[test]
fn hidden_disabled_or_absent_services_do_not_acquire_placeholder_slots() {
    use serde_json::json;
    let items = provider_items(
        &[
            json!({"provider":"claude", "installed":true, "hidden":true, "taskbar":true}),
            json!({"provider":"codex", "installed":true, "authenticated":true, "taskbar":false}),
            json!({"provider":"agy", "installed":false, "authenticated":false, "taskbar":true}),
            json!({"provider":"unknown", "installed":true, "authenticated":true, "taskbar":true}),
        ],
        false,
    );
    assert!(items.is_empty());
    assert_eq!(
        crate::readout::display(Mode::Taskbar, true, "shown", false, true).code,
        "empty"
    );
}

static USED_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static ALERT_THRESHOLDS: std::sync::Mutex<(u8, u8)> = std::sync::Mutex::new((
    crate::monitor::REMAINING_WARN as u8,
    crate::monitor::REMAINING_CRITICAL as u8,
));

pub(crate) fn set_alert_thresholds(warn: u8, critical: u8) {
    let mut previous = crate::lock(&ALERT_THRESHOLDS);
    if *previous != (warn, critical) {
        *previous = (warn, critical);
        drop(previous);
        #[cfg(windows)]
        imp::refresh();
    }
}

pub fn set_display_metric(used_mode: bool) {
    if USED_MODE.swap(used_mode, std::sync::atomic::Ordering::Relaxed) != used_mode {
        #[cfg(windows)]
        imp::refresh();
    }
}

#[derive(Clone, Debug, serde::Serialize, PartialEq, Eq)]
pub struct MonitorInfo {
    pub index: usize,
    pub name: String,
    pub primary: bool,
}

impl Item {
    fn text_for_metric(&self, used: bool) -> String {
        if self.freshness == "expired" {
            return "!".into();
        }
        let value = match self.remaining {
            Some(r) => metric_text(r, used),
            None => "–".into(),
        };
        if self.has_error {
            format!("{value} !")
        } else {
            value
        }
    }
}

/// Format from the remaining quota so that 79.6% left and 21% used are complementary.
pub(crate) fn metric_text(remaining: f64, used: bool) -> String {
    let remaining = remaining.clamp(0.0, 100.0);
    let whole = (remaining + 1e-9).floor() as u8;
    if used {
        format!("{}%", 100 - whole)
    } else if whole == 0 && remaining > 0.0 {
        "<1%".into()
    } else {
        format!("{whole}%")
    }
}

#[test]
fn readout_and_tooltip_round_fractional_quotas_identically() {
    for (used, utilization, expected) in [
        (true, 20.4, "21%"),
        (true, 0.4, "1%"),
        (true, 99.6, "100%"),
        (false, 99.6, "<1%"),
        (false, 20.4, "79%"),
        (true, 0.0, "0%"),
        (false, 100.0, "0%"),
    ] {
        let item = Item {
            provider: Provider::Codex,
            remaining: Some(100.0 - utilization),
            freshness: "fresh".into(),
            has_error: false,
            tooltip: String::new(),
        };
        let window = serde_json::json!({ "freshness": "fresh", "utilization": utilization });
        assert_eq!(item.text_for_metric(used), expected);
        assert_eq!(
            crate::describe(&window, used),
            if expected == "<1%" {
                T::BelowOne.get()
            } else {
                expected
            }
        );
    }
}

/// Why the readout is (not) showing, for the diagnostics screen.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct State {
    pub code: &'static str,
    pub surface: &'static str,
    pub reason: Option<&'static str>,
    pub message: &'static str,
}

impl From<Display> for State {
    fn from(d: Display) -> Self {
        let message = match (d.code, d.reason) {
            ("overlay", Some("no_space")) => T::OverlayNoSpace.get(),
            ("overlay", Some("vertical")) => T::OverlayVertical.get(),
            ("overlay", Some("no_taskbar")) => T::OverlayNoTaskbar.get(),
            ("overlay", Some("create_failed")) => T::OverlayCreateFailed.get(),
            _ => state_message(d.code),
        };
        Self {
            code: d.code,
            surface: d.surface,
            reason: d.reason,
            message,
        }
    }
}

pub fn state_message(code: &str) -> &'static str {
    match code {
        "off" => T::ReadoutOff.get(),
        "overlay" => T::OverlayShown.get(),
        "fullscreen" => T::OverlayFullscreen.get(),
        "overlay_failed" => T::OverlayFailed.get(),
        "fixture" => T::ReadoutFixture.get(),
        "starting" => T::WidgetStarting.get(),
        "shown" => T::WidgetShown.get(),
        "compact" => T::WidgetCompact.get(),
        "empty" => T::WidgetEmpty.get(),
        _ => T::WidgetUnsupported.get(),
    }
}

#[test]
fn language_changes_localize_readout_states_and_preserve_fallback_reasons() {
    use crate::i18n::{with_locale, Locale};
    for locale in [Locale::Ko, Locale::En, Locale::Zh, Locale::Ja] {
        with_locale(locale, || {
            let stale = Item {
                provider: Provider::Codex,
                remaining: Some(42.),
                freshness: "stale".into(),
                has_error: false,
                tooltip: String::new(),
            };
            assert_eq!(stale.text_for_metric(false), "42%");
            let mut error = Item {
                has_error: true,
                ..stale
            };
            assert_eq!(error.text_for_metric(true), "58% !");
            error.remaining = None;
            assert_eq!(error.text_for_metric(false), "– !");
            error.freshness = "expired".into();
            assert_eq!(error.text_for_metric(false), "!");
            for (code, key) in [
                ("off", T::ReadoutOff),
                ("fullscreen", T::OverlayFullscreen),
                ("overlay_failed", T::OverlayFailed),
                ("fixture", T::ReadoutFixture),
            ] {
                let state = State::from(Display::hidden(code));
                assert_eq!(
                    (state.code, state.surface, state.reason, state.message),
                    (code, "none", None, key.at(locale))
                );
            }
            for (reason, key) in [
                (None, T::OverlayShown),
                (Some("no_space"), T::OverlayNoSpace),
                (Some("vertical"), T::OverlayVertical),
                (Some("no_taskbar"), T::OverlayNoTaskbar),
                (Some("create_failed"), T::OverlayCreateFailed),
            ] {
                let state = State::from(Display {
                    code: "overlay",
                    surface: "overlay",
                    reason,
                });
                assert_eq!(
                    (state.code, state.surface, state.reason, state.message),
                    ("overlay", "overlay", reason, key.at(locale))
                );
            }
        });
    }
}

#[derive(Default, Clone, Copy)]
struct ReadoutRoom {
    right: i32,
    available: i32,
    /// Width usable when expanding again after a space-driven downgrade.
    expansion: i32,
}

fn beside_room(bar_width: i32, anchor: i32, occupied: i32, gap: i32) -> ReadoutRoom {
    let bar = bar_width.max(0);
    let right = (anchor.clamp(0, bar) - gap).max(0);
    let left = occupied.saturating_add(gap);
    let space = right - left.clamp(0, right);
    ReadoutRoom {
        right,
        available: space.min(bar / 4),
        expansion: (space - gap).max(0).min(bar / 4),
    }
}

impl ReadoutRoom {
    fn fit(&self, measure: impl Fn(bool) -> i32, previous: &str) -> (i32, bool, &'static str) {
        let full = measure(false);
        let full_room = if matches!(previous, "compact" | "no_space") {
            self.expansion
        } else {
            self.available
        };
        if full <= full_room {
            return (full, false, "shown");
        }
        let short = measure(true);
        let short_room = if previous == "no_space" {
            self.expansion
        } else {
            self.available
        };
        if short <= short_room {
            (short, true, "compact")
        } else {
            (0, false, "no_space")
        }
    }
}

#[test]
fn beside_layout_stays_left_of_tray_and_inside_bar() {
    for (bar, anchor, gap, expected) in [
        (600, 100, 4, 4..96),
        (1920, 1600, 8, 1112..1592),
        (250, -30, 4, 0..0),
        (600, 3, 4, 0..0),
    ] {
        let room = beside_room(bar, anchor, 0, gap);
        assert_eq!(room.right - room.available..room.right, expected);
        assert!(room.expansion <= room.available);
    }
}

#[test]
fn beside_layout_never_covers_task_buttons() {
    // A full 1366 px taskbar: buttons end 13 px before the tray, so nothing fits.
    let full_bar = beside_room(1366, 992, 979, 4);
    assert_eq!(full_bar.fit(|_| 80, "shown").2, "no_space");
    for edge in [1000, 1300, 1500, 1700] {
        let room = beside_room(1920, 1600, edge, 8);
        for full in 1..=500 {
            let (width, _, _) = room.fit(|compact| if compact { (full + 1) / 2 } else { full }, "shown");
            if width > 0 {
                assert!(room.right - width >= edge + 8);
                assert!(room.right <= 1600 - 8);
                assert!(width <= 1920 / 4);
            }
        }
    }
}

#[test]
fn readout_shrinks_immediately_and_waits_for_room_to_expand() {
    let measure = |compact| if compact { 80 } else { 120 };
    let mut state = "starting";
    for (space, expected) in [
        (120, (120, false, "shown")),
        (119, (80, true, "compact")),
        (79, (0, false, "no_space")),
        (80, (0, false, "no_space")),
        (83, (0, false, "no_space")),
        (84, (80, true, "compact")),
        (80, (80, true, "compact")),
        (120, (80, true, "compact")),
        (124, (120, false, "shown")),
    ] {
        let room = beside_room(1000, 800, 800 - 8 - space, 4);
        let result = room.fit(measure, state);
        assert_eq!(result, expected);
        state = result.2;
    }
    // Once the buttons move well away, the quarter-bar cap can still be filled exactly.
    assert_eq!(
        beside_room(480, 400, 100, 4).fit(measure, "compact"),
        (120, false, "shown")
    );
}

fn redraw_needed(visible: bool, data_changed: bool, mode_changed: bool, appearance_changed: bool) -> bool {
    visible && (data_changed || mode_changed || appearance_changed)
}

fn repaint_resized_height(previous: u32, current: u32) -> bool {
    current > 0 && previous != current
}

#[test]
fn height_only_resize_repaints_once() {
    assert!(repaint_resized_height(40, 80));
    assert!(!repaint_resized_height(80, 80));
    assert!(repaint_resized_height(80, 40));
    assert!(!repaint_resized_height(40, 0));
}

#[test]
fn unchanged_layout_ticks_skip_redraw() {
    assert!(!redraw_needed(false, true, true, true));
    assert!(!redraw_needed(true, false, false, false));
    assert!(redraw_needed(true, false, false, true));
    assert!(redraw_needed(true, true, false, false));
    assert!(redraw_needed(true, false, true, false));
}

/// Command-line flag for the helper that restores the taskbar when the app is gone.
pub const WATCHDOG_ARG: &str = "--taskbar-watchdog";

/// Start a small helper process that waits for this app to exit, however it exits
/// (quit, crash, killed from Task Manager), and then gives the task list its width back.
pub fn spawn_watchdog() {
    let Ok(exe) = std::env::current_exe() else { return };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(WATCHDOG_ARG).arg(std::process::id().to_string());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No window, and not killed together with the app's process group.
        cmd.creation_flags(0x0800_0000 | 0x0000_0200); // CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
    }
    let _ = cmd.spawn();
}

#[cfg(windows)]
pub(crate) use imp::{fits_tooltip_line, overlay_bounds};
#[cfg(windows)]
pub use imp::{
    list_monitors, refresh_language, restore, set, set_light_theme, set_mode, set_overlay_monitor,
    set_theme_override, start, state, stop, uses_narrow_mode, watch, windows_build,
};
#[cfg(windows)]
pub(crate) use imp::{on_context_action, position_reset_pending, reset_position, set_opacity};
#[cfg(not(windows))]
pub(crate) fn on_context_action(_: impl Fn(&'static str, crate::flyout::Anchor) + Send + Sync + 'static) {}
#[cfg(not(windows))]
pub(crate) fn set_opacity(_: u8) {}
#[cfg(not(windows))]
pub(crate) fn reset_position() {}
#[cfg(not(windows))]
pub(crate) fn position_reset_pending() -> bool {
    false
}
#[cfg(not(windows))]
pub(crate) fn fits_tooltip_line(_: &str) -> bool {
    true
}

#[cfg(not(windows))]
pub fn list_monitors() -> Vec<MonitorInfo> {
    Vec::new()
}
#[cfg(not(windows))]
pub fn set_overlay_monitor(_: Option<usize>) {}
#[cfg(not(windows))]
pub fn set_theme_override(_: Option<bool>) {}
#[cfg(not(windows))]
pub fn refresh_language() {}
#[cfg(not(windows))]
pub(crate) fn overlay_bounds() -> Option<crate::flyout::Rect> {
    None
}

#[cfg(not(windows))]
pub fn start(
    _position: Option<Position>,
    _on_widget_click: impl Fn(Option<crate::flyout::Rect>) + Send + Sync + 'static,
    _on_overlay_click: impl Fn() + Send + Sync + 'static,
    _on_move: impl Fn(Position) + Send + Sync + 'static,
    _changed: impl Fn() + Send + Sync + 'static,
) {
}
#[cfg(not(windows))]
pub fn set(_items: Vec<Item>) {}
#[cfg(not(windows))]
pub fn stop() {}
#[cfg(not(windows))]
pub fn restore() {}
#[cfg(not(windows))]
pub fn set_mode(_mode: Mode) {}
#[cfg(not(windows))]
pub fn set_light_theme(_light: bool) {}
#[cfg(not(windows))]
pub fn watch(_pid: u32) {}
#[cfg(not(windows))]
pub fn windows_build() -> u32 {
    0
}
#[cfg(not(windows))]
pub fn uses_narrow_mode() -> bool {
    false
}
#[cfg(not(windows))]
pub fn state(mode: Mode) -> State {
    Display::hidden(if mode == Mode::Off { "off" } else { "unsupported" }).into()
}

#[cfg(windows)]
mod imp {
    use super::{Display, Item, Mode, Position, ReadoutRoom};
    use std::{
        collections::HashMap,
        ptr::{null, null_mut},
        rc::Rc,
        sync::{
            atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering},
            Mutex, OnceLock,
        },
    };
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{
            HiDpi::{
                GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            },
            Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture},
            WindowsAndMessaging::*,
        },
    };

    // Off-gray keys close to the dark/light Windows taskbar tone so antialiased edges blend
    // cleanly without matching solid grays or sampling occluded windows via GetPixel.
    const DARK_KEY: u32 = 0x001E_1F20;
    const LIGHT_KEY: u32 = 0x00F3_F2F1;

    /// Color key (drawn as transparent). Tracks the taskbar theme so antialiased text edges
    /// blend instead of leaving a dark or light halo.
    static KEY: AtomicU32 = AtomicU32::new(DARK_KEY);
    use palette::Palette;
    use placement::{History, Measurement, Placement};

    const WM_REFRESH: u32 = WM_APP + 1;
    const WM_GEOMETRY: u32 = WM_APP + 2;
    const BACKUP_INTERVAL_MS: u32 = 500;
    static GEOMETRY_QUEUED: AtomicBool = AtomicBool::new(false);
    // A message can be lost to a full thread queue or a nested native loop.
    // A pending refresh must still win over an unchanged backup-timer sample.
    static REFRESH_PENDING: AtomicBool = AtomicBool::new(false);
    const PAD: i32 = 3; // Outside the first and last service slots, at 96 DPI.

    static ITEMS: Mutex<Vec<Item>> = Mutex::new(Vec::new());
    static HWND_SELF: AtomicIsize = AtomicIsize::new(0);
    static STOPPED: AtomicBool = AtomicBool::new(false);
    static ON_CLICK: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
    type WidgetClick = Box<dyn Fn(Option<crate::flyout::Rect>) + Send + Sync>;
    static ON_WIDGET_CLICK: OnceLock<WidgetClick> = OnceLock::new();
    /// One font per DPI, reused for the life of the app (GDI handles are limited).
    static FONT: Mutex<(u32, isize)> = Mutex::new((0, 0));
    type IconKey = (crate::provider::Provider, i32, bool);
    type IconPixels = Rc<[[u8; 4]]>;
    static MODE: Mutex<Mode> = Mutex::new(Mode::Taskbar);
    static THEME_OVERRIDE: Mutex<Option<bool>> = Mutex::new(None);
    static LIGHT_THEME: AtomicBool = AtomicBool::new(false);
    static THREAD: AtomicU32 = AtomicU32::new(0);
    static WORKER: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);
    static STATE: Mutex<Display> = Mutex::new(Display::hidden("fixture"));
    static ON_CHANGE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
    static CLIENT_HEIGHT: AtomicU32 = AtomicU32::new(0);
    static LAYOUT_DPI: AtomicU32 = AtomicU32::new(0);
    static COMPACT: AtomicBool = AtomicBool::new(false);
    pub fn state(mode: Mode) -> super::State {
        let current = *crate::lock(&STATE);
        if current.code == "fixture" && mode == Mode::Off {
            Display::hidden("off")
        } else {
            current
        }
        .into()
    }

    fn post(message: u32) {
        let tid = THREAD.load(Ordering::Acquire);
        if tid == 0 || (message == WM_GEOMETRY && GEOMETRY_QUEUED.swap(true, Ordering::AcqRel)) {
            return;
        }
        if unsafe { PostThreadMessageW(tid, message, 0, 0) } == 0 && message == WM_GEOMETRY {
            GEOMETRY_QUEUED.store(false, Ordering::Release);
        }
    }

    pub(super) fn refresh() {
        REFRESH_PENDING.store(true, Ordering::Release);
        post(WM_REFRESH);
    }

    pub(crate) use context_menu::on_context_action;

    pub(crate) fn set_opacity(percent: u8) {
        overlay::OPACITY.store(percent, Ordering::Release);
        refresh();
    }

    pub(crate) fn position_reset_pending() -> bool {
        overlay::RESET_POSITION.load(Ordering::Acquire)
    }

    pub(crate) fn reset_position() {
        overlay::RESET_POSITION.store(true, Ordering::Release);
        refresh();
    }

    pub fn set_mode(mode: Mode) {
        *crate::lock(&MODE) = mode;
        refresh();
    }
    pub fn refresh_language() {
        refresh();
    }

    pub fn list_monitors() -> Vec<super::MonitorInfo> {
        overlay::list_monitors()
    }
    pub fn set_overlay_monitor(index: Option<usize>) {
        let mut selected = crate::lock(&overlay::MONITOR);
        if *selected != index {
            *selected = index;
            refresh();
        }
    }
    pub fn set_theme_override(light: Option<bool>) {
        let mut selected = crate::lock(&THEME_OVERRIDE);
        if *selected != light {
            *selected = light;
            refresh();
        }
    }

    pub fn set_light_theme(light: bool) {
        if LIGHT_THEME.swap(light, Ordering::Relaxed) != light {
            refresh();
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    fn rgb(c: [u8; 3]) -> u32 {
        c[0] as u32 | (c[1] as u32) << 8 | (c[2] as u32) << 16
    }
    fn hwnd() -> HWND {
        HWND_SELF.load(Ordering::Acquire) as HWND
    }

    pub(crate) fn overlay_bounds() -> Option<crate::flyout::Rect> {
        screen_bounds(overlay::hwnd())
    }

    fn screen_bounds(h: HWND) -> Option<crate::flyout::Rect> {
        unsafe {
            let mut r = std::mem::zeroed();
            if !visible_readout(h) || GetWindowRect(h, &mut r) == 0 {
                return None;
            }
            Some(crate::flyout::Rect {
                x: r.left,
                y: r.top,
                w: r.right - r.left,
                h: r.bottom - r.top,
            })
        }
    }

    pub fn start(
        position: Option<Position>,
        on_widget_click: impl Fn(Option<crate::flyout::Rect>) + Send + Sync + 'static,
        on_overlay_click: impl Fn() + Send + Sync + 'static,
        on_move: impl Fn(Position) + Send + Sync + 'static,
        changed: impl Fn() + Send + Sync + 'static,
    ) {
        let _ = ON_WIDGET_CLICK.set(Box::new(on_widget_click));
        let _ = ON_CLICK.set(Box::new(on_overlay_click));
        let _ = ON_CHANGE.set(Box::new(changed));
        let _ = overlay::ON_MOVE.set(Box::new(on_move));
        *crate::lock(&STATE) = Display::hidden("starting");
        *crate::lock(&WORKER) = Some(std::thread::spawn(move || unsafe {
            overlay::POSITION.set(position);
            run();
        }));
    }

    pub fn set(items: Vec<Item>) {
        let mut current = crate::lock(&ITEMS);
        if *current == items {
            return;
        }
        *current = items;
        drop(current);
        refresh();
    }

    /// Helper process: block until `pid` exits, then undo the narrowing (if that process
    /// already did, this changes nothing).
    pub fn watch(pid: u32) {
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::Threading::{OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE},
        };
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if process.is_null() {
                return;
            }
            WaitForSingleObject(process, INFINITE);
            CloseHandle(process);
            restore_tasks();
        }
    }

    /// Undo the task list narrowing; safe from any thread (used by the panic hook).
    pub fn restore() {
        unsafe {
            let popup = overlay::hwnd();
            if !popup.is_null() {
                ShowWindowAsync(popup, SW_HIDE);
            }
            if !hwnd().is_null() {
                restore_tasks();
            }
        }
    }

    /// Give the task button list its space back before the app exits.
    pub fn stop() {
        STOPPED.store(true, Ordering::Release);
        refresh();
        if let Some(worker) = crate::lock(&WORKER).take() {
            let _ = worker.join();
        }
    }

    /// Windows build number (0 if unknown).
    pub fn windows_build() -> u32 {
        use windows_sys::Win32::System::SystemInformation::{GetVersionExW, OSVERSIONINFOW};
        let mut v: OSVERSIONINFOW = unsafe { std::mem::zeroed() };
        v.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
        // Accurate because app.manifest declares Windows 10/11 support.
        if unsafe { GetVersionExW(&mut v) } != 0 && v.dwMajorVersion >= 10 {
            v.dwBuildNumber
        } else {
            0
        }
    }

    /// True when Windows 10 task-list narrowing mode can be active (and needs the watchdog).
    pub fn uses_narrow_mode() -> bool {
        windows_build() < 22000 && crate::paths::dev_env("TASKBAR_MODE").as_deref() != Some("beside")
    }

    enum Bars {
        /// Windows 10: narrow `tasks` inside `rebar`.
        Narrow {
            taskbar: HWND,
            tasks: HWND,
            bounds: Option<(RECT, RECT)>,
        },
        /// Windows 11: sit left of the notification area (`notify` may be missing).
        /// Some Win11 shells expose the visible app button span in `tasks`.
        Beside {
            taskbar: HWND,
            notify: HWND,
            tasks: HWND,
            win11: bool,
        },
    }
    impl Bars {
        fn taskbar(&self) -> HWND {
            match self {
                Bars::Narrow { taskbar, .. } | Bars::Beside { taskbar, .. } => *taskbar,
            }
        }
    }
    unsafe fn bars() -> Option<Bars> {
        // Prefer the live shell after an Explorer restart. A still-visible former
        // parent must not keep this thread attached to the old taskbar.
        let mut taskbar = FindWindowW(windows_sys::core::w!("Shell_TrayWnd"), null());
        if taskbar.is_null() {
            let child = hwnd();
            if !child.is_null()
                && GetWindowThreadProcessId(child, null_mut()) == THREAD.load(Ordering::Acquire)
            {
                taskbar = GetParent(child);
            }
        }
        if taskbar.is_null() || IsWindowVisible(taskbar) == 0 {
            return None;
        }
        let rebar = FindWindowExW(taskbar, null_mut(), wide("ReBarWindow32").as_ptr(), null());
        let tasks = if rebar.is_null() {
            null_mut()
        } else {
            FindWindowExW(rebar, null_mut(), wide("MSTaskSwWClass").as_ptr(), null())
        };
        static NATIVE_WIN11: OnceLock<bool> = OnceLock::new();
        let win11 = *NATIVE_WIN11.get_or_init(|| windows_build() >= 22000);
        static FORCE_BESIDE: OnceLock<bool> = OnceLock::new();
        let forced =
            *FORCE_BESIDE.get_or_init(|| crate::paths::dev_env("TASKBAR_MODE").as_deref() == Some("beside"));
        if !win11 && !forced && !tasks.is_null() {
            let bounds = rect_in(taskbar, rebar)
                .zip(rect_in(rebar, tasks))
                .and_then(|(r, t)| narrow_bounds(r, t));
            return Some(Bars::Narrow {
                taskbar,
                tasks,
                bounds,
            });
        }
        let notify = FindWindowExW(taskbar, null_mut(), wide("TrayNotifyWnd").as_ptr(), null());
        // On Windows 10 that window spans the whole allotment, not the buttons.
        let tasks = if win11 { tasks } else { null_mut() };
        Some(Bars::Beside {
            taskbar,
            notify,
            tasks,
            win11,
        })
    }

    // Both layout and restoration use this same validated snapshot before resizing Explorer.
    fn narrow_bounds(rebar: RECT, tasks: RECT) -> Option<(RECT, RECT)> {
        let span = rebar.right.saturating_sub(rebar.left);
        (rebar.bottom > rebar.top
            && (0..span).contains(&tasks.left)
            && tasks.right > tasks.left
            && tasks.bottom > tasks.top)
            .then_some((rebar, tasks))
    }

    // The readout thread recreates its HWND after Explorer restarts. Each HWND starts fresh.
    thread_local! {
        static PLACEMENT: std::cell::RefCell<History> = std::cell::RefCell::default();
        static PAINT_FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static COLUMNS: std::cell::RefCell<Option<MeasuredColumns>> = const { std::cell::RefCell::new(None) };
        static ICON_CACHE: std::cell::RefCell<HashMap<IconKey, IconPixels>> = std::cell::RefCell::default();
        static LOCATION_HOOK: std::cell::Cell<windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK>
            = const { std::cell::Cell::new(null_mut()) };
    }

    struct MeasuredColumns {
        dpi: u32,
        used: bool,
        items: Vec<Item>,
        slots: [Rc<[Slot]>; 2],
    }

    unsafe fn visible_readout(h: HWND) -> bool {
        let (mut key, mut alpha, mut flags) = (0, 0, 0);
        !h.is_null()
            && IsWindowVisible(h) != 0
            && (GetLayeredWindowAttributes(h, &mut key, &mut alpha, &mut flags) == 0
                || flags & LWA_ALPHA == 0
                || alpha != 0)
    }

    fn interactive_child_style(style: u32) -> bool {
        style & (WS_EX_LAYERED | WS_EX_TRANSPARENT) == WS_EX_LAYERED
    }

    #[test]
    fn broken_layer_styles_are_recreated_even_at_unchanged_coordinates() {
        let normal = WS_EX_LAYERED | WS_EX_TOOLWINDOW;
        assert!(interactive_child_style(normal));
        assert!(!interactive_child_style(normal | WS_EX_TRANSPARENT));
        assert!(!interactive_child_style(normal & !WS_EX_LAYERED));
    }

    unsafe fn widget_alpha(h: HWND, alpha: u8) -> bool {
        SetLayeredWindowAttributes(h, KEY.load(Ordering::Relaxed), alpha, LWA_ALPHA | LWA_COLORKEY) != 0
    }

    // Explorer moves Start/the task list when apps open or close. Recheck on that move
    // as well as on the recovery timer, without querying a XAML provider in the callback.
    unsafe extern "system" fn shell_moved(
        _: windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK,
        event: u32,
        changed: HWND,
        object: i32,
        child: i32,
        _: u32,
        _: u32,
    ) {
        if !matches!(
            event,
            EVENT_OBJECT_LOCATIONCHANGE | EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE | EVENT_OBJECT_DESTROY
        ) || object != OBJID_WINDOW
            || child != 0
            || changed.is_null()
        {
            return;
        }
        let h = hwnd();
        let bar = GetParent(h);
        if event == EVENT_OBJECT_DESTROY {
            post(WM_GEOMETRY);
            return;
        }
        if bar.is_null() || GetAncestor(changed, GA_ROOT) != bar {
            return;
        }
        let mut name = [0; 32];
        let len = GetClassNameW(changed, name.as_mut_ptr(), name.len() as i32);
        if matches!(
            String::from_utf16_lossy(&name[..len as usize]).as_str(),
            "Start" | "MSTaskSwWClass" | "TrayNotifyWnd" | "Shell_TrayWnd"
        ) {
            post(WM_GEOMETRY);
        }
    }

    #[test]
    fn narrow_layout_and_restore_skip_invalid_explorer_bounds() {
        let rebar = RECT {
            left: 0,
            top: 0,
            right: 1000,
            bottom: 40,
        };
        let tasks = RECT { right: 800, ..rebar };
        let failed = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        assert!(narrow_bounds(rebar, tasks).is_some());
        assert!(narrow_bounds(failed, tasks).is_none());
        assert!(narrow_bounds(rebar, failed).is_none());
        assert!(narrow_bounds(
            rebar,
            RECT {
                left: 1000,
                right: 1200,
                ..tasks
            }
        )
        .is_none());
    }

    #[test]
    fn registry_theme_detection_and_keys_are_distinct() {
        assert_ne!(theme_key(true), theme_key(false));
        // Read-only registry probe must link and return without panicking.
        let _ = unsafe { detect_light_theme() };
    }

    /// Window rect in the parent's client coordinates.
    unsafe fn rect_in(parent: HWND, child: HWND) -> Option<RECT> {
        use windows_sys::Win32::Foundation::{GetLastError, SetLastError, ERROR_SUCCESS};
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(child, &mut r) == 0 {
            return None;
        }
        let mut pts = [
            POINT { x: r.left, y: r.top },
            POINT {
                x: r.right,
                y: r.bottom,
            },
        ];
        // A zero displacement is valid. On failure the points may still be in
        // screen coordinates and must not be mistaken for a client rectangle.
        SetLastError(ERROR_SUCCESS);
        if MapWindowPoints(null_mut(), parent, pts.as_mut_ptr(), 2) == 0 && GetLastError() != ERROR_SUCCESS {
            return None;
        }
        Some(RECT {
            left: pts[0].x,
            top: pts[0].y,
            right: pts[1].x,
            bottom: pts[1].y,
        })
    }

    struct WindowDc {
        hwnd: HWND,
        dc: HDC,
    }
    impl WindowDc {
        unsafe fn get(hwnd: HWND) -> Option<Self> {
            let dc = GetDC(hwnd);
            if dc.is_null() {
                None
            } else {
                Some(Self { hwnd, dc })
            }
        }
    }
    impl Drop for WindowDc {
        fn drop(&mut self) {
            unsafe { ReleaseDC(self.hwnd, self.dc) };
        }
    }

    struct PaintDc {
        hwnd: HWND,
        dc: HDC,
        ps: PAINTSTRUCT,
    }
    impl PaintDc {
        unsafe fn begin(hwnd: HWND) -> Option<Self> {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            if dc.is_null() {
                None
            } else {
                Some(Self { hwnd, dc, ps })
            }
        }
    }
    impl Drop for PaintDc {
        fn drop(&mut self) {
            unsafe { EndPaint(self.hwnd, &self.ps) };
        }
    }

    struct SelectedObject {
        dc: HDC,
        previous: HGDIOBJ,
    }
    impl SelectedObject {
        unsafe fn select(dc: HDC, obj: HGDIOBJ) -> Option<Self> {
            if obj.is_null() {
                return None;
            }
            let previous = SelectObject(dc, obj);
            if previous.is_null() {
                None
            } else {
                Some(Self { dc, previous })
            }
        }
    }
    impl Drop for SelectedObject {
        fn drop(&mut self) {
            unsafe { SelectObject(self.dc, self.previous) };
        }
    }

    fn scale_dpi(dpi: u32, px: i32) -> i32 {
        px * dpi.max(96) as i32 / 96
    }

    #[cfg(test)]
    thread_local! {
        static TEST_DPI: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    }

    fn window_dpi(h: HWND) -> u32 {
        #[cfg(test)]
        if let Some(dpi) = TEST_DPI.get() {
            return dpi;
        }
        unsafe { GetDpiForWindow(h) }
    }

    fn scale(h: HWND, px: i32) -> i32 {
        scale_dpi(window_dpi(h), px)
    }

    /// Cached; callers must not delete it and must restore the DC's previous font.
    unsafe fn font(h: HWND) -> HFONT {
        let dpi = window_dpi(h).max(96);
        let mut cached = FONT.lock().unwrap_or_else(|e| e.into_inner());
        if cached.0 != dpi || cached.1 == 0 {
            if cached.1 != 0 {
                DeleteObject(cached.1 as HFONT);
            }
            let face = wide("Segoe UI Semibold");
            let f = CreateFontW(
                -scale_dpi(dpi, 12),
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                ANTIALIASED_QUALITY as u32,
                0,
                face.as_ptr(),
            );
            *cached = (dpi, f as isize);
        }
        cached.1 as HFONT
    }

    unsafe fn clear_font() {
        let mut cached = FONT.lock().unwrap_or_else(|e| e.into_inner());
        if cached.1 != 0 {
            DeleteObject(cached.1 as HFONT);
        }
        *cached = (0, 0);
    }

    fn reset_ui_state() {
        PLACEMENT.set(History::default());
        PAINT_FAILED.set(false);
        CLIENT_HEIGHT.store(0, Ordering::Relaxed);
        LAYOUT_DPI.store(0, Ordering::Relaxed);
        COMPACT.store(false, Ordering::Relaxed);
    }

    unsafe fn text_width(dc: HDC, font: HFONT, s: &str) -> i32 {
        let w: Vec<u16> = s.encode_utf16().collect();
        let mut size = SIZE { cx: 0, cy: 0 };
        let _selected = SelectedObject::select(dc, font);
        GetTextExtentPoint32W(dc, w.as_ptr(), w.len() as i32, &mut size);
        size.cx
    }
    /// The notification overflow panel on Windows 11 wraps tooltips at 100 logical pixels.
    pub(crate) fn fits_tooltip_line(s: &str) -> bool {
        unsafe {
            let mut metrics: NONCLIENTMETRICSW = std::mem::zeroed();
            metrics.cbSize = std::mem::size_of_val(&metrics) as u32;
            if SystemParametersInfoW(
                SPI_GETNONCLIENTMETRICS,
                metrics.cbSize,
                (&mut metrics as *mut NONCLIENTMETRICSW).cast(),
                0,
            ) == 0
            {
                return false;
            }
            let font = CreateFontIndirectW(&metrics.lfStatusFont);
            if font.is_null() {
                return false;
            }
            let dc = GetDC(null_mut());
            let fits =
                !dc.is_null() && text_width(dc, font, s) * 96 <= 100 * GetDeviceCaps(dc, LOGPIXELSX as i32);
            ReleaseDC(null_mut(), dc);
            DeleteObject(font);
            fits
        }
    }
    #[derive(PartialEq)]
    struct TooltipColumn {
        left: i32,
        right: i32,
        bottom: i32,
        text: Vec<u16>,
    }

    struct Tooltip {
        window: HWND,
        columns: Vec<TooltipColumn>,
    }

    thread_local! {
        static TOOLTIPS: std::cell::RefCell<HashMap<HWND, Tooltip>> = std::cell::RefCell::default();
    }

    unsafe fn remove_tooltips(owner: HWND) {
        if let Some(tip) = TOOLTIPS.with_borrow_mut(|tips| tips.remove(&owner)) {
            DestroyWindow(tip.window);
        }
    }

    unsafe fn sync_tooltips(owner: HWND, floating: bool) {
        let items = crate::lock(&ITEMS).clone();
        let compact = !floating && COMPACT.load(Ordering::Relaxed);
        let Some(slots) = columns(owner, &items, compact, used_mode()) else {
            return;
        };
        let mut rect: RECT = std::mem::zeroed();
        if GetClientRect(owner, &mut rect) == 0 {
            return;
        }
        let regions = items
            .iter()
            .zip(slots.iter())
            .enumerate()
            .map(|(i, (item, slot))| TooltipColumn {
                left: if i == 0 { 0 } else { slot.left },
                right: if i + 1 == items.len() {
                    rect.right
                } else {
                    slot.right
                },
                bottom: rect.bottom,
                text: wide(&item.tooltip),
            })
            .collect();
        install_tooltips(owner, regions);
    }

    unsafe fn install_tooltips(owner: HWND, mut regions: Vec<TooltipColumn>) {
        use windows_sys::Win32::UI::Controls::*;
        if TOOLTIPS.with_borrow(|tips| tips.get(&owner).is_some_and(|t| t.columns == regions)) {
            return;
        }
        remove_tooltips(owner);
        if regions.is_empty() {
            return;
        }
        let init = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_BAR_CLASSES,
        };
        if InitCommonControlsEx(&init) == 0 {
            return;
        }
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            TOOLTIPS_CLASSW,
            null(),
            WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX,
            0,
            0,
            0,
            0,
            owner,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if window.is_null() {
            return;
        }
        SendMessageW(window, TTM_SETMAXTIPWIDTH, 0, scale(owner, 360) as LPARAM);
        for (i, region) in regions.iter_mut().enumerate() {
            let mut tool: TTTOOLINFOW = std::mem::zeroed();
            // The tooltip class accepts the V2 layout with either activation context.
            tool.cbSize = std::mem::offset_of!(TTTOOLINFOW, lpReserved) as u32;
            tool.hwnd = owner;
            tool.uId = i + 1;
            tool.uFlags = TTF_SUBCLASS;
            tool.rect = RECT {
                left: region.left,
                top: 0,
                right: region.right,
                bottom: region.bottom,
            };
            tool.lpszText = region.text.as_mut_ptr();
            if SendMessageW(window, TTM_ADDTOOLW, 0, &tool as *const _ as LPARAM) == 0 {
                DestroyWindow(window);
                return;
            }
        }
        TOOLTIPS.with_borrow_mut(|tips| {
            tips.insert(
                owner,
                Tooltip {
                    window,
                    columns: regions,
                },
            )
        });
    }

    #[cfg(test)]
    fn save_frame(name: &str, width: i32, height: i32, pixels: &[[u8; 4]]) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.cache/shots/taskbar");
        std::fs::create_dir_all(&dir).unwrap();
        let mut pixmap = tiny_skia::Pixmap::new(width as u32, height as u32).unwrap();
        for (target, &[b, g, r, a]) in pixmap.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(pixels) {
            *target = [r, g, b, a];
        }
        pixmap.save_png(dir.join(format!("{name}.png"))).unwrap();
    }

    #[test]
    fn native_tooltips_keep_one_hit_target_per_service() {
        use windows_sys::Win32::UI::Controls::{TTHITTESTINFOW, TTM_GETTOOLCOUNT, TTM_HITTESTW};
        unsafe {
            let owner = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                windows_sys::core::w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                198,
                34,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!owner.is_null());
            let items = std::array::from_fn::<_, 3, _>(|i| {
                let provider = crate::provider::Provider::ALL[i];
                let remaining = [76.0, 18.0, 4.0][i];
                Item {
                    provider,
                    remaining: Some(remaining),
                    freshness: "fresh".into(),
                    has_error: false,
                    tooltip: format!("{} · {remaining}% left", provider.label()),
                }
            });
            *crate::lock(&ITEMS) = items.to_vec();
            // Exercise the actual GDI rasterizer and tooltip hit areas at each
            // scaling setting without changing the user's display configuration.
            for dpi in [96, 144, 192] {
                TEST_DPI.set(Some(dpi));
                for (floating, compact) in [(false, false), (false, true), (true, false)] {
                    COMPACT.store(compact, Ordering::Relaxed);
                    let slots = columns(owner, &items, compact, false).unwrap();
                    assert!(Rc::ptr_eq(
                        &slots,
                        &columns(owner, &items, compact, false).unwrap()
                    ));
                    assert!(!Rc::ptr_eq(
                        &slots,
                        &columns(owner, &items, compact, true).unwrap()
                    ));
                    let slots = columns(owner, &items, compact, false).unwrap();
                    let width = capsule_width(owner, &slots);
                    let height = scale(
                        owner,
                        if floating {
                            34
                        } else if compact {
                            30
                        } else {
                            48
                        },
                    );
                    MoveWindow(owner, 0, 0, width, height, 0);
                    sync_tooltips(owner, floating);
                    let tip = TOOLTIPS.with_borrow(|tips| tips[&owner].window);
                    assert_eq!(SendMessageW(tip, TTM_GETTOOLCOUNT, 0, 0), 3);
                    for (index, slot) in slots.iter().enumerate() {
                        TOOLTIPS.with_borrow(|tips| {
                            assert_eq!(tips[&owner].columns[index].text, wide(&items[index].tooltip))
                        });
                        let left = if index == 0 { 0 } else { slot.left };
                        let right = if index == 2 { width } else { slot.right };
                        for x in [left, right - 1] {
                            let mut hit: TTHITTESTINFOW = std::mem::zeroed();
                            hit.hwnd = owner;
                            hit.pt = POINT { x, y: height / 2 };
                            hit.ti.cbSize = std::mem::offset_of!(
                                windows_sys::Win32::UI::Controls::TTTOOLINFOW,
                                lpReserved
                            ) as u32;
                            assert_ne!(
                                SendMessageW(tip, TTM_HITTESTW, 0, &mut hit as *mut _ as LPARAM),
                                0
                            );
                            assert_eq!(hit.ti.uId, index + 1);
                        }
                    }
                    sync_tooltips(owner, floating);
                    assert_eq!(TOOLTIPS.with_borrow(|tips| tips[&owner].window), tip);
                    let reference = WindowDc::get(owner).unwrap();
                    let size = SIZE {
                        cx: width,
                        cy: height,
                    };
                    for (theme, palette) in [
                        ("light", Palette::LIGHT),
                        ("dark", Palette::DARK),
                        ("contrast", Palette::forced([0; 3], [255, 255, 0])),
                    ] {
                        for opacity in [55, 70, 85, 100] {
                            overlay::OPACITY.store(opacity, Ordering::Release);
                            assert!(overlay::render_frame(
                                owner,
                                reference.dc,
                                size,
                                floating,
                                palette,
                                |_, bits| {
                                    let pixels = bits.as_chunks::<4>().0;
                                    let pixel = |x: i32, y: i32| pixels[(y * width + x) as usize];
                                    assert_eq!(pixel(0, 0)[3], 0);
                                    // Native hit testing ignores color-keyed pixels. Gaps between
                                    // service slots must accept clicks as well as the glyphs.
                                    for x in 0..width {
                                        let mut p = pixel(x, height / 2);
                                        assert!(p[3] > 0, "click-through gap at {x}");
                                        if !floating {
                                            let key = theme_key(palette.light);
                                            flatten_on_key(&mut p, key);
                                            assert_ne!(rgb([p[2], p[1], p[0]]), key);
                                        }
                                    }
                                    let divider = pixel(slots[1].left, height / 2);
                                    let expected = ((255 * u16::from(palette.opacity(floating, opacity))
                                        + 50)
                                        / 100) as u8;
                                    assert_eq!(divider[3], expected);
                                    for (color, slot) in
                                        [palette.good, palette.warn_fill, palette.critical_fill]
                                            .into_iter()
                                            .zip(slots.iter())
                                    {
                                        assert!((0..height).any(|y| pixel(slot.stack_x, y)[3] == 255));
                                        let [r, g, b] = color;
                                        assert!((0..height).any(|y| pixel(slot.stack_x, y) == [b, g, r, 255]));
                                    }
                                    if opacity == 100
                                        && std::env::var("TOKEN_USAGE_CAPTURE_READOUT").as_deref() == Ok("1")
                                    {
                                        let mode = if floating {
                                            "overlay"
                                        } else if compact {
                                            "compact"
                                        } else {
                                            "taskbar"
                                        };
                                        let suffix = match dpi {
                                            96 => "",
                                            144 => "@1.5x",
                                            _ => "@2x",
                                        };
                                        save_frame(&format!("{mode}-{theme}{suffix}"), width, height, pixels);
                                    }
                                    true
                                }
                            ));
                        }
                    }
                }
            }
            TEST_DPI.set(None);
            crate::lock(&ITEMS).clear();
            remove_tooltips(owner);
            DestroyWindow(owner);
        }
    }

    struct Slot {
        left: i32,
        right: i32,
        icon_x: i32,
        icon_size: i32,
        stack_x: i32,
        stack_width: i32,
        text_x: i32,
        text: Vec<u16>,
    }

    impl Slot {
        fn new(dpi: u32, left: i32, compact: bool, text: Vec<u16>, measured: i32) -> Self {
            let px = |n| scale_dpi(dpi, n);
            let icon_size = px(if compact { 14 } else { 15 });
            let gap = px(if compact { 3 } else { 6 });
            let stack_width = measured.max(px(if compact { 23 } else { 28 }));
            let content = icon_size + gap + stack_width;
            let width = px(if compact { 51 } else { 64 }).max(content + 2 * px(if compact { 4 } else { 7 }));
            let icon_x = left + (width - content) / 2;
            let stack_x = icon_x + icon_size + gap;
            let text_x = stack_x + (stack_width - measured) / 2;
            Self {
                left,
                right: left + width,
                icon_x,
                icon_size,
                stack_x,
                stack_width,
                text_x,
                text,
            }
        }
    }

    fn used_mode() -> bool {
        super::USED_MODE.load(Ordering::Relaxed)
    }

    // Layout, painting, tooltips and drag updates share the same GDI measurement.
    // Measure each string once even when considering both full and compact slots.
    unsafe fn columns(h: HWND, items: &[Item], compact: bool, used: bool) -> Option<Rc<[Slot]>> {
        let dpi = window_dpi(h);
        if dpi == 0 {
            return None;
        }
        let index = usize::from(compact);
        if let Some(cached) = COLUMNS.with_borrow(|cache| {
            cache
                .as_ref()
                .filter(|m| m.dpi == dpi && m.used == used && m.items == items)
                .map(|m| Rc::clone(&m.slots[index]))
        }) {
            return Some(cached);
        }
        let dc = WindowDc::get(h)?;
        let f = font(h);
        if f.is_null() {
            return None;
        }
        let labels = items
            .iter()
            .map(|item| {
                let label = item.text_for_metric(used);
                let measured = text_width(dc.dc, f, &label);
                (measured > 0).then(|| (wide(&label), measured))
            })
            .collect::<Option<Vec<_>>>()?;
        let slots: [Rc<[Slot]>; 2] = [false, true].map(|small| {
            let mut left = scale_dpi(dpi, PAD);
            labels
                .iter()
                .map(|(label, measured)| {
                    let slot = Slot::new(dpi, left, small, label.clone(), *measured);
                    left = slot.right;
                    slot
                })
                .collect()
        });
        let selected = Rc::clone(&slots[index]);
        COLUMNS.set(Some(MeasuredColumns {
            dpi,
            used,
            items: items.to_vec(),
            slots,
        }));
        Some(selected)
    }

    fn capsule_width(h: HWND, slots: &[Slot]) -> i32 {
        slots.last().map_or(0, |s| s.right + scale(h, PAD))
    }

    fn icon_pixels(provider: crate::provider::Provider, size: i32, light: bool) -> IconPixels {
        ICON_CACHE.with_borrow_mut(|cache| {
            Rc::clone(
                cache
                    .entry((provider, size, light))
                    .or_insert_with(|| crate::icons::render(provider, size as u32, light).into()),
            )
        })
    }

    fn theme_key(light: bool) -> u32 {
        if light {
            LIGHT_KEY
        } else {
            DARK_KEY
        }
    }

    /// Detect light vs dark taskbar theme via Windows registry without GPU-stalling GetPixel.
    unsafe fn detect_light_theme() -> Option<bool> {
        use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
        let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        let value = wide("SystemUsesLightTheme");
        let mut data: u32 = 0;
        let mut size: u32 = std::mem::size_of::<u32>() as u32;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        );
        if status == 0 && size == std::mem::size_of::<u32>() as u32 {
            Some(data != 0)
        } else {
            None
        }
    }

    unsafe fn refresh_theme() -> bool {
        let Some(light) = detect_light_theme() else {
            return false;
        };
        let key = theme_key(light);
        KEY.swap(key, Ordering::Relaxed) != key
    }

    /// Position the readout; on Windows 10 also narrow the task list to make room.
    unsafe fn layout(
        h: HWND,
        b: Bars,
        data_changed: bool,
        previous: &str,
    ) -> (&'static str, Option<&'static str>) {
        let items = crate::lock(&ITEMS).clone();
        let mut bar: RECT = std::mem::zeroed();
        if GetClientRect(b.taskbar(), &mut bar) == 0 {
            return ("no_taskbar", None);
        }
        let vertical = bar.bottom - bar.top > bar.right - bar.left;
        let used = used_mode();
        let total = |compact: bool| {
            let slots = columns(h, &items, compact, used)?;
            Some(capsule_width(h, &slots))
        };
        let dpi = window_dpi(h);
        let (Some(full), Some(compact)) = (total(false), total(true)) else {
            return ("create_failed", None);
        };
        let widths = [full, compact];
        let pick = if vertical || items.is_empty() {
            Placement::hidden(if vertical { "vertical" } else { "empty" })
        } else {
            match &b {
                Bars::Narrow { bounds, .. } => {
                    let (right, span) = bounds
                        .as_ref()
                        .map_or((0, 0), |(r, t)| (r.right, (r.right - r.left) - t.left));
                    Placement::narrow(right, span - scale(h, 220), widths, previous)
                }
                Bars::Beside {
                    taskbar,
                    notify,
                    tasks,
                    win11: true,
                } => {
                    let sample = Measurement::read(*taskbar, *tasks, *notify);
                    let side = crate::lock(&STATE)
                        .reason
                        .filter(|s| matches!(*s, "left" | "tray"));
                    PLACEMENT
                        .with_borrow_mut(|history| history.place(sample, bar, dpi, widths, previous, side))
                }
                // No XAML access or verifiable task list on this legacy shell.
                Bars::Beside { .. } => Placement::hidden("no_space"),
            }
        };
        let Placement {
            right,
            width,
            code,
            side,
        } = pick;
        let compact = code == "compact";
        let compact_changed = width > 0 && COMPACT.swap(compact, Ordering::Relaxed) != compact;
        let was_visible = visible_readout(h);
        let theme_changed = width > 0 && refresh_theme();
        // Do not expose a new child until the first frame was successfully drawn.
        if width > 0 && (theme_changed || !was_visible) && !widget_alpha(h, if was_visible { 255 } else { 0 })
        {
            restore_tasks();
            return ("create_failed", None);
        }
        let place = |right: i32, top: i32, height: i32| {
            if width == 0 {
                return true;
            }
            let current = rect_in(b.taskbar(), h);
            let same = current.is_some_and(|r| {
                r.left == right - width && r.right == right && r.top == top && r.bottom == top + height
            });
            let visible = IsWindowVisible(h) != 0;
            if visible && same && GetTopWindow(b.taskbar()) == h {
                return true;
            }
            let mut flags = SWP_NOACTIVATE | SWP_DEFERERASE;
            if same {
                flags |= SWP_NOMOVE | SWP_NOSIZE;
            }
            if !visible {
                flags |= SWP_SHOWWINDOW;
            }
            SetWindowPos(h, HWND_TOP, right - width, top, width, height, flags) != 0
                && rect_in(b.taskbar(), h).is_some_and(|r| {
                    r.left == right - width && r.right == right && r.top == top && r.bottom == top + height
                })
        };
        let placed = match b {
            Bars::Narrow {
                tasks,
                bounds: Some((r, t)),
                ..
            } => {
                // Explorer can re-expand or constrain the list on its own layout passes.
                // Confirm that it actually yielded the requested space before drawing.
                let want = (r.right - r.left) - t.left - width;
                !STOPPED.load(Ordering::Acquire)
                    && want > 0
                    && (t.right - t.left == want
                        || MoveWindow(tasks, t.left, t.top, want, t.bottom - t.top, 1) != 0)
                    && (width == 0
                        || rect_in(b.taskbar(), tasks).is_some_and(|actual| actual.right <= r.right - width))
                    && place(r.right, r.top, r.bottom - r.top)
            }
            Bars::Narrow { bounds: None, .. } => false,
            Bars::Beside { .. } => place(right, bar.top, bar.bottom - bar.top),
        };
        let dpi_changed = LAYOUT_DPI.swap(dpi, Ordering::Relaxed) != dpi;
        let redraw = super::redraw_needed(
            width > 0,
            data_changed,
            compact_changed || !was_visible,
            dpi_changed || theme_changed || PAINT_FAILED.get(),
        );
        let ready = placed
            && (!redraw || repaint(h))
            && (width == 0 || (was_visible || widget_alpha(h, 255)) && visible_readout(h));
        if !ready {
            restore_tasks();
            if width > 0 {
                return ("create_failed", None);
            }
        }
        (code, side)
    }

    /// Windows 10 only: give the task list its full width back.
    unsafe fn restore_tasks() {
        if let Some(Bars::Narrow {
            tasks,
            bounds: Some((r, t)),
            ..
        }) = bars()
        {
            let want = (r.right - r.left) - t.left;
            if want > 0 && t.right - t.left != want {
                MoveWindow(tasks, t.left, t.top, want, t.bottom - t.top, 1);
            }
        }
    }

    fn is_light(c: u32) -> bool {
        let (r, g, b) = (
            (c & 0xFF) as f64,
            ((c >> 8) & 0xFF) as f64,
            ((c >> 16) & 0xFF) as f64,
        );
        0.299 * r + 0.587 * g + 0.114 * b > 140.0
    }

    unsafe fn draw(h: HWND, target: HDC, rc: RECT, key: u32) -> bool {
        let size = SIZE {
            cx: rc.right,
            cy: rc.bottom,
        };
        overlay::render_frame(
            h,
            target,
            size,
            false,
            Palette::current(is_light(key)),
            |dc, bits| {
                for pixel in bits.as_chunks_mut::<4>().0 {
                    flatten_on_key(pixel, key);
                }
                BitBlt(target, 0, 0, size.cx, size.cy, dc, 0, 0, SRCCOPY) != 0
            },
        )
    }

    // Fully transparent pixels become the key. Preserve even faint glyph/icon coverage.
    fn flatten_on_key(pixel: &mut [u8; 4], key: u32) {
        let [r, g, b, _] = key.to_le_bytes();
        let alpha = u32::from(pixel[3]);
        for (out, bg) in pixel[..3].iter_mut().zip([b, g, r]) {
            *out = (u32::from(*out) + (u32::from(bg) * (255 - alpha) + 127) / 255).min(255) as u8;
        }
        if alpha > 0 && matches!(rgb([pixel[2], pixel[1], pixel[0]]), DARK_KEY | LIGHT_KEY) {
            pixel[0] ^= 1;
        }
    }

    #[test]
    fn only_uncovered_taskbar_pixels_use_the_transparency_key() {
        for key in [DARK_KEY, LIGHT_KEY] {
            for foreground in [DARK_KEY, LIGHT_KEY] {
                let [r, g, b, _] = foreground.to_le_bytes();
                for alpha in 0..=255u8 {
                    let [b, g, r] = [b, g, r].map(|v| ((u16::from(v) * u16::from(alpha) + 127) / 255) as u8);
                    let mut pixel = [b, g, r, alpha];
                    flatten_on_key(&mut pixel, key);
                    let result = rgb([pixel[2], pixel[1], pixel[0]]);
                    if alpha == 0 {
                        assert_eq!(result, key);
                    } else {
                        assert!(!matches!(result, DARK_KEY | LIGHT_KEY));
                    }
                }
            }
        }
    }

    unsafe fn paint(h: HWND) -> bool {
        let Some(paint) = PaintDc::begin(h) else {
            return false;
        };
        let mut rc = std::mem::zeroed();
        GetClientRect(h, &mut rc) != 0 && draw(h, paint.dc, rc, KEY.load(Ordering::Relaxed))
    }

    unsafe fn repaint(h: HWND) -> bool {
        PAINT_FAILED.set(true);
        InvalidateRect(h, null(), 0) != 0 && UpdateWindow(h) != 0 && !PAINT_FAILED.get()
    }

    unsafe fn detach_child(h: HWND) {
        if HWND_SELF
            .compare_exchange(h as isize, 0, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            reset_ui_state();
            let hook = LOCATION_HOOK.replace(null_mut());
            if !hook.is_null() {
                windows_sys::Win32::UI::Accessibility::UnhookWinEvent(hook);
            }
        }
    }

    // An intentional retirement must not post another immediate WM_REFRESH.
    // Failed children are retried by the timer instead of spinning on WM_DESTROY.
    unsafe fn retire_child(h: HWND) {
        detach_child(h);
        DestroyWindow(h);
        restore_tasks();
    }

    unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        // A panic must not unwind across the Win32 boundary (that aborts the app).
        std::panic::catch_unwind(|| handle(h, msg, w, l)).unwrap_or_else(|_| DefWindowProcW(h, msg, w, l))
    }

    unsafe fn handle(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match msg {
            WM_PAINT => {
                PAINT_FAILED.set(!paint(h));
                0
            }
            WM_SIZE => {
                let height = (l as u32) >> 16;
                if super::repaint_resized_height(CLIENT_HEIGHT.swap(height, Ordering::Relaxed), height) {
                    InvalidateRect(h, null(), 1);
                }
                0
            }
            WM_ERASEBKGND => 1,
            WM_SETTINGCHANGE
            | WM_SYSCOLORCHANGE
            | WM_THEMECHANGED
            | WM_DISPLAYCHANGE
            | WM_DPICHANGED
            | WM_DPICHANGED_AFTERPARENT => {
                refresh();
                0
            }
            WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                context_menu::open(h, false, msg, l);
                0
            }
            WM_LBUTTONDOWN => {
                SetCapture(h);
                0
            }
            WM_LBUTTONUP => {
                if GetCapture() == h {
                    ReleaseCapture();
                }
                let (x, y) = (l as i16 as i32, (l >> 16) as i16 as i32);
                let mut client = std::mem::zeroed();
                if !visible_readout(h)
                    || GetClientRect(h, &mut client) == 0
                    || !(0..client.right).contains(&x)
                    || !(0..client.bottom).contains(&y)
                {
                    return 0;
                }
                // Off this thread: Explorer shares our input queue, so never block here.
                if let Some(f) = ON_WIDGET_CLICK.get() {
                    let bounds = screen_bounds(h);
                    std::thread::spawn(move || f(bounds));
                }
                0
            }
            WM_ENDSESSION => {
                if w != 0 {
                    restore_tasks();
                }
                0
            }
            WM_CLOSE => {
                DestroyWindow(h);
                0
            }
            WM_DESTROY => {
                remove_tooltips(h);
                if hwnd() == h {
                    detach_child(h);
                    // Explorer can destroy the child without sending WM_CLOSE.
                    restore_tasks();
                    refresh();
                }
                0
            }
            _ => DefWindowProcW(h, msg, w, l),
        }
    }

    unsafe fn create_child(parent: HWND) -> HWND {
        let instance = GetModuleHandleW(null());
        let class = wide("TokenUsageTaskbarReadout");
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(proc);
        wc.hInstance = instance;
        wc.lpszClassName = class.as_ptr();
        wc.hCursor = LoadCursorW(null_mut(), IDC_HAND);
        RegisterClassW(&wc);
        let h = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW,
            class.as_ptr(),
            wide("Token Usage").as_ptr(),
            WS_CHILD | WS_CLIPSIBLINGS,
            0,
            0,
            0,
            0,
            parent,
            null_mut(),
            instance,
            null(),
        );
        if !h.is_null() {
            if SetLayeredWindowAttributes(h, KEY.load(Ordering::Relaxed), 0, LWA_COLORKEY) == 0 {
                DestroyWindow(h);
                return null_mut();
            }
            HWND_SELF.store(h as isize, Ordering::Relaxed);
            {
                let mut pid = 0;
                GetWindowThreadProcessId(parent, &mut pid);
                if pid != 0 {
                    LOCATION_HOOK.set(windows_sys::Win32::UI::Accessibility::SetWinEventHook(
                        EVENT_OBJECT_DESTROY,
                        EVENT_OBJECT_LOCATIONCHANGE,
                        null_mut(),
                        Some(shell_moved),
                        pid,
                        0,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                    ));
                }
            }
            reset_ui_state();
        }
        h
    }

    unsafe fn update(data_changed: bool, previous: &'static str) -> &'static str {
        overlay::apply_position_reset();
        let mode = *crate::lock(&MODE);
        let empty = crate::lock(&ITEMS).is_empty();
        let mut child = hwnd();
        if !child.is_null() && GetWindowThreadProcessId(child, null_mut()) != GetCurrentThreadId() {
            // An Explorer restart can invalidate (or recycle) a child handle before
            // WM_DESTROY is observed. Do not send a close to a foreign window.
            detach_child(child);
            child = null_mut();
        }
        let bar = (mode == Mode::Taskbar && !empty).then(|| bars()).flatten();
        if !child.is_null()
            && (!interactive_child_style(GetWindowLongW(child, GWL_EXSTYLE) as u32)
                || bar.as_ref().is_some_and(|b| b.taskbar() != GetParent(child)))
        {
            retire_child(child);
            child = null_mut();
        }
        let (native, side) = if let Some(bar) = bar {
            let new = child.is_null();
            if new {
                child = create_child(bar.taskbar());
            }
            if child.is_null() {
                ("create_failed", None)
            } else {
                layout(child, bar, data_changed || new, previous)
            }
        } else {
            ("no_taskbar", None)
        };
        let mut d = crate::readout::display(mode, empty, native, false, true);
        if d.surface == "taskbar" {
            d.reason = side;
        }
        if d.surface == "overlay" {
            let (ready, fullscreen) = overlay::show(data_changed);
            d = crate::readout::display(mode, empty, native, fullscreen, ready);
        } else if d.surface != "taskbar" || visible_readout(overlay::hwnd()) {
            overlay::hide();
        }
        if d.surface != "taskbar" && !child.is_null() {
            if mode != Mode::Taskbar || empty || matches!(native, "no_taskbar" | "create_failed") {
                retire_child(child);
            } else if IsWindowVisible(child) != 0 {
                ShowWindow(child, SW_HIDE);
            }
        }
        match d.surface {
            "taskbar" => sync_tooltips(child, false),
            "overlay" => sync_tooltips(overlay::hwnd(), true),
            _ => {}
        }
        let mut state = crate::lock(&STATE);
        if *state != d {
            *state = d;
            drop(state);
            if let Some(f) = ON_CHANGE.get() {
                f();
            }
        }
        native
    }

    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    struct WindowSample {
        handle: HWND,
        bounds: Option<[i32; 4]>,
        visible: bool,
    }

    impl WindowSample {
        unsafe fn read(h: HWND) -> Self {
            if h.is_null() {
                return Self::default();
            }
            let mut rect = std::mem::zeroed();
            let bounds =
                (GetWindowRect(h, &mut rect) != 0).then_some([rect.left, rect.top, rect.right, rect.bottom]);
            Self {
                handle: h,
                bounds,
                visible: IsWindowVisible(h) != 0,
            }
        }
    }

    #[derive(Default, PartialEq)]
    struct LayoutSample {
        parent: WindowSample,
        child: WindowSample,
        task_list: [WindowSample; 2],
        measurement: Option<Measurement>,
        top_child: HWND,
        interactive: bool,
        overlay: Option<overlay::Sample>,
    }

    impl LayoutSample {
        fn needs_repair(&self, state: Display, previous: &str, pending: bool, paint_failed: bool) -> bool {
            if pending || previous == "create_failed" || state.code == "overlay_failed" {
                return true;
            }
            match state.surface {
                "taskbar" => !self.interactive || paint_failed || self.child.handle != self.top_child,
                "overlay" => !self.overlay.is_some_and(overlay::Sample::interactive),
                _ => false,
            }
        }
    }

    #[test]
    fn unchanged_shell_geometry_cannot_hide_a_lost_surface_or_an_unfinished_promotion() {
        let taskbar = Display {
            code: "shown",
            surface: "taskbar",
            reason: Some("tray"),
        };
        let overlay = Display {
            code: "overlay",
            surface: "overlay",
            reason: None,
        };
        let mut sample = LayoutSample::default();
        assert!(sample.needs_repair(taskbar, "shown", false, false));
        assert!(sample.needs_repair(overlay, "no_space", false, false));
        assert!(!sample.needs_repair(Display::hidden("fullscreen"), "no_space", false, false));
        assert!(sample.needs_repair(Display::hidden("overlay_failed"), "no_space", false, false));
        sample.interactive = true;
        assert!(sample.needs_repair(taskbar, "shown", true, false));
        assert!(sample.needs_repair(taskbar, "shown", false, true));
        assert!(!sample.needs_repair(taskbar, "shown", false, false));
        sample.top_child = std::ptr::dangling_mut();
        assert!(sample.needs_repair(taskbar, "shown", false, false));
    }

    unsafe fn sample_layout() -> LayoutSample {
        let mut sample = LayoutSample::default();
        if crate::lock(&ITEMS).is_empty() {
            return sample;
        }
        let mode = *crate::lock(&MODE);
        if mode == Mode::Taskbar {
            if let Some(bar) = bars() {
                let parent = bar.taskbar();
                sample.parent = WindowSample::read(parent);
                sample.child = WindowSample::read(hwnd());
                sample.interactive = visible_readout(hwnd())
                    && interactive_child_style(GetWindowLongW(hwnd(), GWL_EXSTYLE) as u32);
                sample.top_child = GetTopWindow(parent);
                match bar {
                    Bars::Narrow { tasks, .. } => {
                        sample.task_list = [WindowSample::read(GetParent(tasks)), WindowSample::read(tasks)];
                    }
                    Bars::Beside {
                        tasks,
                        notify,
                        win11: true,
                        ..
                    } => {
                        sample.measurement = Some(Measurement::read(parent, tasks, notify));
                    }
                    Bars::Beside { .. } => {}
                }
            }
        }
        if mode == Mode::Overlay || (mode == Mode::Taskbar && crate::lock(&STATE).surface != "taskbar") {
            sample.overlay = overlay::sample();
        }
        sample
    }

    // A thread timer survives Explorer destroying its child and also retries failed window creation.
    unsafe fn run() {
        let mut msg: MSG = std::mem::zeroed();
        PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
        THREAD.store(GetCurrentThreadId(), Ordering::Release);
        REFRESH_PENDING.store(false, Ordering::Release);
        let mut timer = 0;
        // Paint both native windows in the same language as their last measured layout.
        let mut locale = crate::i18n::current();
        let mut previous = crate::i18n::with_locale(locale, || update(true, "starting"));
        let mut last_sample = None;
        while !STOPPED.load(Ordering::Acquire) {
            let active = *crate::lock(&MODE) != Mode::Off;
            if active && timer == 0 {
                timer = SetTimer(null_mut(), 0, BACKUP_INTERVAL_MS, None);
            }
            if !active && timer != 0 {
                KillTimer(null_mut(), timer);
                timer = 0;
            }
            if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 || STOPPED.load(Ordering::Acquire) {
                break;
            }
            let timer_tick = msg.message == WM_TIMER && msg.wParam == timer;
            if msg.hwnd.is_null() && (matches!(msg.message, WM_REFRESH | WM_GEOMETRY) || timer_tick) {
                let dirty = REFRESH_PENDING.swap(false, Ordering::AcqRel);
                if msg.message == WM_REFRESH && !dirty {
                    continue;
                }
                if msg.message == WM_GEOMETRY || timer_tick {
                    GEOMETRY_QUEUED.store(false, Ordering::Release);
                }
                if timer_tick {
                    let sample = sample_layout();
                    let pending = PLACEMENT.with_borrow(|history| history.pending);
                    let retry =
                        sample.needs_repair(*crate::lock(&STATE), previous, pending, PAINT_FAILED.get());
                    let changed = last_sample.as_ref() != Some(&sample);
                    last_sample = Some(sample);
                    if !dirty && !changed && !retry {
                        continue;
                    }
                } else {
                    // A shell event may briefly take A -> B before the next timer
                    // sees A again. Its comparison point must reflect the last layout.
                    last_sample = None;
                }
                locale = crate::i18n::current();
                previous = crate::i18n::with_locale(locale, || update(dirty, previous));
            } else {
                TranslateMessage(&msg);
                crate::i18n::with_locale(locale, || DispatchMessageW(&msg));
            }
        }
        THREAD.store(0, Ordering::Release);
        if timer != 0 {
            KillTimer(null_mut(), timer);
        }
        if !hwnd().is_null() {
            DestroyWindow(hwnd());
        }
        if !overlay::hwnd().is_null() {
            DestroyWindow(overlay::hwnd());
        }
        clear_font();
    }

    mod context_menu;
    mod overlay;
    mod palette;
    mod placement;
    mod widgets;
}

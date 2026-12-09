use crate::i18n::Text as T;
// Weather-style readout docked inside the Windows taskbar as a layered child window of
// Shell_TrayWnd (the technique TrafficMonitor uses). Horizontal taskbars only.
// - Windows 10: the task button list (MSTaskSwWClass) is narrowed to make room.
// - Windows 11: the taskbar is XAML with no task list window to narrow, so the readout
//   uses the tray gap or the space between Widgets and a centered Start button.

use crate::{provider::Provider, readout::{Display, Mode, Position}};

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

static USED_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_display_metric(used_mode: bool) {
    if USED_MODE.swap(used_mode, std::sync::atomic::Ordering::Relaxed) != used_mode {
        refresh_language();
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
        if self.freshness == "expired" { return "!".into(); }
        let value = match self.remaining {
            Some(r) => metric_text(r, used),
            None => "–".into(),
        };
        if self.has_error { format!("{value} !") } else { value }
    }
}

/// Format from the remaining quota so that 79.6% left and 21% used are complementary.
pub(crate) fn metric_text(remaining: f64, used: bool) -> String {
    let remaining = remaining.clamp(0.0, 100.0);
    let whole = (remaining + 1e-9).floor() as u8;
    if used { format!("{}%", 100 - whole) }
    else if whole == 0 && remaining > 0.0 { "<1%".into() }
    else { format!("{whole}%") }
}

#[test]
fn readout_and_tooltip_round_fractional_quotas_identically() {
    for (used, utilization, expected) in [(true, 20.4, "21%"), (true, 0.4, "1%"), (true, 99.6, "100%"),
        (false, 99.6, "<1%"), (false, 20.4, "79%"), (true, 0.0, "0%"), (false, 100.0, "0%")] {
        let item = Item { provider: Provider::Codex, remaining: Some(100.0 - utilization), freshness: "fresh".into(),
            has_error: false, tooltip: String::new() };
        let window = serde_json::json!({ "freshness": "fresh", "utilization": utilization });
        assert_eq!(item.text_for_metric(used), expected);
        assert_eq!(crate::describe(&window, used), if expected == "<1%" { T::BelowOne.get() } else { expected });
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
        Self { code: d.code, surface: d.surface, reason: d.reason, message }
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
            let stale = Item { provider: Provider::Codex, remaining: Some(42.), freshness: "stale".into(), has_error: false, tooltip: String::new() };
            assert_eq!(stale.text_for_metric(false), "42%");
            let mut error = Item { has_error: true, ..stale };
            assert_eq!(error.text_for_metric(true), "58% !");
            error.remaining = None;
            assert_eq!(error.text_for_metric(false), "– !");
            error.freshness = "expired".into();
            assert_eq!(error.text_for_metric(false), "!");
            for (code, key) in [("off", T::ReadoutOff), ("fullscreen", T::OverlayFullscreen),
                ("overlay_failed", T::OverlayFailed), ("fixture", T::ReadoutFixture)] {
                let state = State::from(Display::hidden(code));
                assert_eq!((state.code, state.surface, state.reason, state.message),
                    (code, "none", None, key.at(locale)));
            }
            for (reason, key) in [(None, T::OverlayShown), (Some("no_space"), T::OverlayNoSpace),
                (Some("vertical"), T::OverlayVertical), (Some("no_taskbar"), T::OverlayNoTaskbar),
                (Some("create_failed"), T::OverlayCreateFailed)] {
                let state = State::from(Display { code: "overlay", surface: "overlay", reason });
                assert_eq!((state.code, state.surface, state.reason, state.message),
                    ("overlay", "overlay", reason, key.at(locale)));
            }
        });
    }
}

struct ReadoutRoom {
    right: i32,
    available: i32,
    /// Width usable when expanding again after a space-driven downgrade.
    expansion: i32,
}

fn beside_room(bar_width: i32, anchor: i32, occupied: Option<i32>, gap: i32) -> ReadoutRoom {
    let bar = bar_width.max(0);
    let right = (anchor.clamp(0, bar) - gap).max(0);
    let left = occupied.map_or(0, |edge| edge.saturating_add(gap));
    let space = right - left.clamp(0, right);
    let margin = if occupied.is_some() { gap } else { 0 };
    ReadoutRoom { right, available: space.min(bar / 4), expansion: (space - margin).max(0).min(bar / 4) }
}

impl ReadoutRoom {
    fn fit(&self, measure: impl Fn(bool) -> i32, previous: &str) -> (i32, bool, &'static str) {
        let full = measure(false);
        let full_room = if matches!(previous, "compact" | "no_space") { self.expansion } else { self.available };
        if full <= full_room {
            return (full, false, "shown");
        }
        let short = measure(true);
        let short_room = if previous == "no_space" { self.expansion } else { self.available };
        if short <= short_room { (short, true, "compact") } else { (0, false, "no_space") }
    }
}

#[test]
fn beside_layout_stays_left_of_tray_and_inside_bar() {
    for (bar, anchor, gap, expected) in [(600, 100, 4, 0..96), (1920, 1600, 8, 1112..1592),
                                          (250, -30, 4, 0..0), (600, 3, 4, 0..0)] {
        let room = beside_room(bar, anchor, None, gap);
        assert_eq!(room.right - room.available..room.right, expected);
        assert_eq!(room.expansion, room.available);
    }
}

#[test]
fn beside_layout_never_covers_task_buttons() {
    // A full 1366 px taskbar: buttons end 13 px before the tray, so nothing fits.
    let full_bar = beside_room(1366, 992, Some(979), 4);
    assert_eq!(full_bar.fit(|_| 80, "shown").2, "no_space");
    for edge in [1000, 1300, 1500, 1700] {
        let room = beside_room(1920, 1600, Some(edge), 8);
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
        (120, (120, false, "shown")), (119, (80, true, "compact")), (79, (0, false, "no_space")),
        (80, (0, false, "no_space")), (83, (0, false, "no_space")), (84, (80, true, "compact")),
        (80, (80, true, "compact")), (120, (80, true, "compact")), (124, (120, false, "shown")),
    ] {
        let room = beside_room(1000, 800, Some(800 - 8 - space), 4);
        let result = room.fit(measure, state);
        assert_eq!(result, expected);
        state = result.2;
    }
    // Once the buttons move well away, the quarter-bar cap can still be filled exactly.
    assert_eq!(beside_room(480, 400, Some(100), 4).fit(measure, "compact"), (120, false, "shown"));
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
pub use imp::{list_monitors, set_overlay_monitor, set_theme_override, refresh_language, restore, set, set_light_theme, set_mode, start, state, stop, uses_narrow_mode, watch, windows_build};
#[cfg(windows)]
pub(crate) use imp::{fits_tooltip_line, overlay_bounds};
#[cfg(windows)]
pub(crate) use imp::{on_context_action, position_reset_pending, reset_position, set_opacity};
#[cfg(not(windows))]
pub(crate) fn on_context_action(_: impl Fn(&'static str, crate::flyout::Anchor) + Send + Sync + 'static) {}
#[cfg(not(windows))]
pub(crate) fn set_opacity(_: u8) {}
#[cfg(not(windows))]
pub(crate) fn reset_position() {}
#[cfg(not(windows))]
pub(crate) fn position_reset_pending() -> bool { false }
#[cfg(not(windows))]
pub(crate) fn fits_tooltip_line(_: &str) -> bool { true }

#[cfg(not(windows))]
pub fn list_monitors() -> Vec<MonitorInfo> { Vec::new() }
#[cfg(not(windows))]
pub fn set_overlay_monitor(_: Option<usize>) {}
#[cfg(not(windows))]
pub fn set_theme_override(_: Option<bool>) {}
#[cfg(not(windows))]
pub fn refresh_language() {}
#[cfg(not(windows))]
pub(crate) fn overlay_bounds() -> Option<crate::flyout::Rect> { None }

#[cfg(not(windows))]
pub fn start(_position: Option<Position>, _on_widget_click: impl Fn(Option<crate::flyout::Rect>) + Send + Sync + 'static,
    _on_overlay_click: impl Fn() + Send + Sync + 'static,
    _on_move: impl Fn(Position) + Send + Sync + 'static, _changed: impl Fn() + Send + Sync + 'static) {}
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
            HiDpi::{GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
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
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmFlush() -> i32;
    }

    const WM_REFRESH: u32 = WM_APP + 1;
    const WM_GEOMETRY: u32 = WM_APP + 2;
    const BACKUP_INTERVAL_MS: u32 = 500;
    static GEOMETRY_QUEUED: AtomicBool = AtomicBool::new(false);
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
    static ICON_CACHE: OnceLock<Mutex<HashMap<IconKey, Vec<[u8; 4]>>>> = OnceLock::new();
    static MODE: Mutex<Mode> = Mutex::new(Mode::Taskbar);
    static THEME_OVERRIDE: Mutex<Option<bool>> = Mutex::new(None);
    static LIGHT_THEME: AtomicBool = AtomicBool::new(false);
    static THREAD: AtomicU32 = AtomicU32::new(0);
    static WORKER: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);
    static STATE: Mutex<Display> = Mutex::new(Display::hidden("fixture"));
    static ON_CHANGE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
    static WAS_VISIBLE: AtomicBool = AtomicBool::new(false);
    static CLIENT_HEIGHT: AtomicU32 = AtomicU32::new(0);
    static LAYOUT_DPI: AtomicU32 = AtomicU32::new(0);
    static COMPACT: AtomicBool = AtomicBool::new(false);
    pub fn state(mode: Mode) -> super::State {
        let current = *crate::lock(&STATE);
        if current.code == "fixture" && mode == Mode::Off { Display::hidden("off") } else { current }.into()
    }

    fn post(message: u32) {
        let tid = THREAD.load(Ordering::Acquire);
        if tid == 0 || (message == WM_GEOMETRY && GEOMETRY_QUEUED.swap(true, Ordering::AcqRel)) { return; }
        if unsafe { PostThreadMessageW(tid, message, 0, 0) } == 0 && message == WM_GEOMETRY {
            GEOMETRY_QUEUED.store(false, Ordering::Release);
        }
    }

    fn refresh() { post(WM_REFRESH); }

    pub(crate) use context_menu::on_context_action;

    pub(crate) fn set_opacity(percent: u8) {
        overlay::OPACITY.store(percent, Ordering::Release);
        refresh();
    }

    pub(crate) fn position_reset_pending() -> bool { overlay::RESET_POSITION.load(Ordering::Acquire) }

    pub(crate) fn reset_position() {
        overlay::RESET_POSITION.store(true, Ordering::Release);
        refresh();
    }

    pub fn set_mode(mode: Mode) {
        *crate::lock(&MODE) = mode;
        refresh();
    }
    pub fn refresh_language() { refresh(); }

    pub fn list_monitors() -> Vec<super::MonitorInfo> { overlay::list_monitors() }
    pub fn set_overlay_monitor(index: Option<usize>) {
        let mut selected = crate::lock(&overlay::MONITOR);
        if *selected != index { *selected = index; refresh(); }
    }
    pub fn set_theme_override(light: Option<bool>) {
        let mut selected = crate::lock(&THEME_OVERRIDE);
        if *selected != light { *selected = light; refresh(); }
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
        if overlay::mirroring() { None } else { screen_bounds(overlay::hwnd()) }
    }

    fn screen_bounds(h: HWND) -> Option<crate::flyout::Rect> {
        unsafe {
            let mut r = std::mem::zeroed();
            if !visible_readout(h) || GetWindowRect(h, &mut r) == 0 { return None; }
            Some(crate::flyout::Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top })
        }
    }

    pub fn start(position: Option<Position>, on_widget_click: impl Fn(Option<crate::flyout::Rect>) + Send + Sync + 'static,
        on_overlay_click: impl Fn() + Send + Sync + 'static,
        on_move: impl Fn(Position) + Send + Sync + 'static, changed: impl Fn() + Send + Sync + 'static) {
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
        if let Ok(mut current) = ITEMS.lock() {
            if *current == items {
                return;
            }
            *current = items;
        }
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
            if !popup.is_null() { ShowWindowAsync(popup, SW_HIDE); }
            if !hwnd().is_null() { restore_tasks(); }
        }
    }

    /// Give the task button list its space back before the app exits.
    pub fn stop() {
        STOPPED.store(true, Ordering::Release);
        refresh();
        if let Some(worker) = crate::lock(&WORKER).take() { let _ = worker.join(); }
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
        Narrow { taskbar: HWND, tasks: HWND, bounds: Option<(RECT, RECT)> },
        /// Windows 11: sit left of the notification area (`notify` may be missing).
        /// Some Win11 shells expose the visible app button span in `tasks`.
        Beside { taskbar: HWND, notify: HWND, tasks: HWND, win11: bool },
    }
    impl Bars {
        fn taskbar(&self) -> HWND {
            match self {
                Bars::Narrow { taskbar, .. } | Bars::Beside { taskbar, .. } => *taskbar,
            }
        }
    }
    unsafe fn bars() -> Option<Bars> {
        // FindWindow can transiently miss a live Shell_TrayWnd during Explorer relayout.
        // The child we created is already attached to that exact HWND.
        let attached = GetParent(hwnd());
        let taskbar = if !attached.is_null() && IsWindowVisible(attached) != 0 {
            attached
        } else {
            FindWindowW(wide("Shell_TrayWnd").as_ptr(), null())
        };
        if taskbar.is_null() { return None; }
        let rebar = FindWindowExW(taskbar, null_mut(), wide("ReBarWindow32").as_ptr(), null());
        let tasks = if rebar.is_null() {
            null_mut()
        } else {
            FindWindowExW(rebar, null_mut(), wide("MSTaskSwWClass").as_ptr(), null())
        };
        static NATIVE_WIN11: OnceLock<bool> = OnceLock::new();
        let win11 = *NATIVE_WIN11.get_or_init(|| windows_build() >= 22000);
        static FORCE_BESIDE: OnceLock<bool> = OnceLock::new();
        let forced = *FORCE_BESIDE.get_or_init(|| crate::paths::dev_env("TASKBAR_MODE").as_deref() == Some("beside"));
        if !win11 && !forced && !tasks.is_null() {
            let bounds = rect_in(taskbar, rebar)
                .zip(rect_in(rebar, tasks))
                .and_then(|(r, t)| narrow_bounds(r, t));
            return Some(Bars::Narrow { taskbar, tasks, bounds });
        }
        let notify = FindWindowExW(taskbar, null_mut(), wide("TrayNotifyWnd").as_ptr(), null());
        // On Windows 10 that window spans the whole allotment, not the buttons.
        let tasks = if win11 { tasks } else { null_mut() };
        Some(Bars::Beside { taskbar, notify, tasks, win11 })
    }

    // Both layout and restoration use this same validated snapshot before resizing Explorer.
    fn narrow_bounds(rebar: RECT, tasks: RECT) -> Option<(RECT, RECT)> {
        let span = rebar.right.saturating_sub(rebar.left);
        (rebar.bottom > rebar.top && (0..span).contains(&tasks.left)
            && tasks.right > tasks.left && tasks.bottom > tasks.top).then_some((rebar, tasks))
    }

    fn missing_task_source(unavailable: bool, rect: Option<RECT>, bar: &RECT) -> bool {
        // `unavailable` covers a null or hidden MSTaskSwWClass. Otherwise, `None` means
        // rect_in failed (wait instead of decaying grace), while a legacy full allotment at
        // the bar origin or a valid zero-width rect inside the bar has no buttons to protect.
        unavailable || rect.is_some_and(|r| {
            let in_bar_y = r.top >= bar.top && r.bottom <= bar.bottom;
            let legacy_allotment = r.left == bar.left && r.right > r.left && r.right <= bar.right
                && in_bar_y && r.bottom > r.top;
            let zero_width = r.left >= bar.left && r.right == r.left && r.right <= bar.right
                && in_bar_y && r.bottom >= r.top;
            legacy_allotment || zero_width
        })
    }

    fn task_button_edge(bar: &RECT, tasks: &RECT, start: Option<&RECT>, tray_left: Option<i32>, slot: i32) -> Option<i32> {
        // A legacy full allotment starting at the bar origin does not identify the buttons.
        if tasks.left <= bar.left || tasks.right <= tasks.left || tasks.right > bar.right
            || tasks.top < bar.top || tasks.bottom <= tasks.top || tasks.bottom > bar.bottom {
            return None;
        }
        // On 22621 the shell first shifts Start toward the leading edge, then puts
        // the overflow button just after the app HWND. Only reclaim its slot when
        // the geometry gives positive evidence of spare space.
        let has_room = start.zip(tray_left).is_some_and(|(s, tray)| {
            let start_width = s.right.saturating_sub(s.left);
            if !(slot / 2..=slot).contains(&start_width) || s.left < bar.left || s.right > tasks.left
                || s.top < bar.top || s.bottom <= s.top || s.bottom > bar.bottom {
                return false;
            }
            let tail = tray.saturating_sub(tasks.right);
            // Two button widths with Start still inset, or space for overflow,
            // another button and an entire slot of shell padding at the tray.
            (s.left - bar.left > slot && tail >= start_width.saturating_mul(2))
                || tail >= slot.saturating_mul(3)
        });
        Some(if has_room { tasks.right } else { tasks.right.saturating_add(slot) })
    }

    fn leading_start(centered: bool, bar: &RECT, start: Option<&RECT>, tasks: Option<&RECT>, slot: i32) -> Option<i32> {
        let s = start?;
        // Start is the first control in the centered group. Its HWND stays measurable
        // during Explorer's occasional removal of the app-list HWND. If both exist,
        // reject inconsistent snapshots (e.g. halfway through a monitor change).
        let consistent = tasks.is_none_or(|r| r.left >= s.right && r.right > r.left && r.right <= bar.right
            && r.top >= bar.top && r.bottom > r.top && r.bottom <= bar.bottom);
        (centered && consistent && (slot / 2..=slot).contains(&(s.right - s.left)) && s.left >= bar.left && s.right <= bar.right
            && s.top >= bar.top && s.bottom > s.top && s.bottom <= bar.bottom).then_some(s.left)
    }

    fn protected_tray_edge(centered: bool, width: i32, tray: Option<i32>, buttons: Option<i32>) -> Option<i32> {
        // A guessed tray anchor or app span can't prove a gap on a centered XAML bar.
        if centered && (tray.is_none() || buttons.is_none()) { Some(width) } else { buttons }
    }

    #[derive(Default)]
    struct ButtonBounds {
        button_grace: u8,
        seen_tray: bool,
        last_available: Option<i32>,
        last_left_available: Option<i32>,
    }

    impl ButtonBounds {
        // Three one-second ticks without a source distinguish a shell change from a short relayout.
        const SOURCE_GRACE: u8 = 3;

        fn room(&mut self, bar_width: i32, tray: Option<i32>, fallback: i32, edge: Option<i32>, gap: i32, timer_source_missing: Option<bool>) -> ReadoutRoom {
            if edge.is_some() || (self.button_grace > 0 && timer_source_missing == Some(false)) {
                self.button_grace = Self::SOURCE_GRACE;
            } else if timer_source_missing == Some(true) && self.button_grace > 0 {
                self.button_grace -= 1;
                if self.button_grace == 0 {
                    self.last_available = None;
                }
            }
            self.seen_tray |= tray.is_some();
            // A tray or button read can fail mid-layout. A previous coordinate
            // may also be stale after a resize or DPI change, so wait hidden.
            let lost_bounds = (self.button_grace > 0 && edge.is_none()) || (self.seen_tray && tray.is_none());
            let occupied = if lost_bounds { Some(bar_width) } else { edge };
            let mut room = super::beside_room(bar_width, tray.unwrap_or(fallback), occupied, gap);
            // A one-pixel change near the overflow threshold can release an entire
            // slot. Only promote a mode if two consecutive valid samples have room.
            if let Some(previous) = self.last_available.replace(room.available) {
                room.expansion = room.expansion.min(previous);
            }
            room
        }

        fn left_room(&mut self, fixed_edge: Option<i32>, start: Option<i32>, gap: i32, slot: i32) -> Option<ReadoutRoom> {
            let bounds = fixed_edge.zip(start).filter(|&(edge, start)| edge >= 0 && start > edge);
            let (edge, start) = bounds.unwrap_or_default();
            // Explorer can move the centered group one app slot before it delivers
            // LOCATIONCHANGE. Keep that next position clear even for the frame in flight.
            let right = start - slot - gap;
            let available = (right - edge - gap).max(0);
            let promotion = (available - gap).max(0);
            let expansion = self.last_left_available.replace(promotion).unwrap_or(0).min(promotion);
            bounds.map(|_| ReadoutRoom { right, available, expansion })
        }
    }

    // The readout thread recreates its HWND after Explorer restarts. Each HWND starts fresh.
    thread_local! {
        static BUTTON_BOUNDS: std::cell::RefCell<ButtonBounds> = const {
            std::cell::RefCell::new(ButtonBounds { button_grace: 0, seen_tray: false, last_available: None, last_left_available: None })
        };
        static RECOVERY: std::cell::RefCell<Option<RecoveryWatch>> = const { std::cell::RefCell::new(None) };
        static WIDTHS: std::cell::RefCell<Option<MeasuredWidths>> = const { std::cell::RefCell::new(None) };
        static CAN_MIRROR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static SURFACE: std::cell::RefCell<SurfaceHistory> = std::cell::RefCell::default();
        static LOCATION_HOOK: std::cell::Cell<windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK>
            = const { std::cell::Cell::new(null_mut()) };
    }

    struct MeasuredWidths {
        dpi: u32,
        used: bool,
        items: Vec<Item>,
        widths: [i32; 2],
    }

    struct RecoveryWatch {
        handles: [HWND; 3],
        edges: [Option<(i32, i32)>; 3],
    }

    impl RecoveryWatch {
        unsafe fn edges(handles: [HWND; 3]) -> [Option<(i32, i32)>; 3] {
            handles.map(|h| {
                let mut rect = std::mem::zeroed();
                (!h.is_null() && GetWindowRect(h, &mut rect) != 0).then_some((rect.left, rect.right))
            })
        }

        unsafe fn new(handles: [HWND; 3]) -> Self { Self { edges: Self::edges(handles), handles } }

        fn changed(&mut self, edges: [Option<(i32, i32)>; 3]) -> bool {
            std::mem::replace(&mut self.edges, edges) != edges
        }
    }

    #[test]
    fn recovery_wakes_on_shell_motion_and_missing_or_returning_bounds() {
        let still = [Some((230, 275)), Some((407, 979)), Some((992, 1366))];
        let mut watch = RecoveryWatch { handles: [null_mut(); 3], edges: still };
        assert!(!watch.changed(still));
        let mut moving = still;
        moving[0] = Some((274, 319));
        assert!(watch.changed(moving));
        assert!(!watch.changed(moving));
        moving[1] = None;
        assert!(watch.changed(moving));
        assert!(watch.changed(still));
    }

    unsafe fn visible_readout(h: HWND) -> bool {
        let (mut key, mut alpha, mut flags) = (0, 0, 0);
        !h.is_null() && IsWindowVisible(h) != 0 && (GetLayeredWindowAttributes(h, &mut key, &mut alpha, &mut flags) == 0
            || flags & LWA_ALPHA == 0 || alpha != 0)
    }

    unsafe fn widget_alpha(h: HWND, alpha: u8) -> bool {
        SetLayeredWindowAttributes(h, KEY.load(Ordering::Relaxed), alpha, LWA_ALPHA | LWA_COLORKEY) != 0
    }

    unsafe fn show_widget(h: HWND, repaint: bool, place: impl FnOnce() -> bool) -> bool {
        if visible_readout(h) { return place(); }
        let floating = visible_readout(overlay::hwnd());
        if floating { widget_alpha(h, 0); }
        let placed = place();
        if placed && repaint {
            InvalidateRect(h, null(), 0);
            UpdateWindow(h);
        }
        if !placed { return false; }
        // Move the visible bitmap itself into the taskbar. Both renderers now
        // occupy the identical rectangle while Explorer presents its child.
        let mirrored = floating && overlay::mirror_widget(h);
        if !widget_alpha(h, 255) { return false; }
        if mirrored {
            DwmFlush();
            DwmFlush();
        }
        overlay::hide();
        true
    }

    // Explorer moves Start/the task list when apps open or close. Recheck on that move
    // as well as on the recovery timer, without querying a XAML provider in the callback.
    unsafe extern "system" fn shell_moved(_: windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK,
        event: u32, changed: HWND, object: i32, child: i32, _: u32, _: u32) {
        if !matches!(event, EVENT_OBJECT_LOCATIONCHANGE | EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE | EVENT_OBJECT_DESTROY) || object != OBJID_WINDOW || child != 0 || changed.is_null() { return; }
        let h = hwnd();
        let bar = GetParent(h);
        if event == EVENT_OBJECT_DESTROY { post(WM_GEOMETRY); return; }
        if bar.is_null() || GetAncestor(changed, GA_ROOT) != bar { return; }
        let mut name = [0; 32];
        let len = GetClassNameW(changed, name.as_mut_ptr(), name.len() as i32);
        if matches!(String::from_utf16_lossy(&name[..len as usize]).as_str(),
            "Start" | "MSTaskSwWClass" | "TrayNotifyWnd" | "Shell_TrayWnd") { post(WM_GEOMETRY); }
    }

    #[test]
    fn task_button_bounds_exclude_unusable_rects_and_protect_overflow() {
        let bar = RECT { left: 0, top: 0, right: 1366, bottom: 48 };
        let tasks = RECT { left: 221, top: 0, right: 930, bottom: 48 };
        let start = RECT { left: 44, right: 89, ..tasks };
        let edge = task_button_edge(&bar, &tasks, Some(&start), Some(992), 48);
        assert_eq!(edge, Some(978));
        let room = super::beside_room(1366, 992, edge, 4);
        // An individual service could otherwise fit on top of the [930, 977) overflow button.
        assert_eq!(room.fit(|_| 40, "shown"), (0, false, "no_space"));
        for invalid in [
            RECT { left: 0, ..tasks }, RECT { right: 1400, ..tasks }, RECT { right: 221, ..tasks },
            RECT { bottom: 0, ..tasks }, RECT { top: -50, bottom: -2, ..tasks },
        ] {
            assert_eq!(task_button_edge(&bar, &invalid, Some(&start), Some(992), 48), None);
        }
    }

    #[test]
    fn clear_tray_gap_fits_the_full_readout_at_96_and_144_dpi() {
        for dpi in [96, 144] {
            let px = |n: i32| n * dpi / 96;
            let bar = RECT { left: 0, top: 0, right: px(1366), bottom: px(48) };
            let tasks = RECT { left: px(319), right: px(900), ..bar };
            let start = RECT { left: px(142), right: px(187), ..bar };
            let tray = px(992);
            let edge = task_button_edge(&bar, &tasks, Some(&start), Some(tray), px(48));
            let room = super::beside_room(bar.right, tray, edge, px(4));
            let mode = room.fit(|compact| px(if compact { 40 } else { 80 }), "no_space");
            assert_eq!(room.available, px(84));
            assert_eq!(mode, (px(80), false, "shown"));
            assert_eq!(room.right - mode.0, px(908));
        }
    }

    #[test]
    fn uncertain_overflow_keeps_a_slot_until_the_geometry_clears() {
        let bar = RECT { left: 0, top: 0, right: 1366, bottom: 48 };
        let tasks = RECT { left: 221, right: 930, ..bar };
        let pinned = RECT { left: 44, right: 89, ..bar };
        let inset = RECT { left: 98, right: 143, ..bar };
        let stale = RECT { left: 330, right: 375, ..bar };
        let tiny = RECT { left: 98, right: 99, ..bar };
        for (start, tray) in [
            (Some(&pinned), Some(992)), (Some(&inset), Some(992)), (None, Some(1100)),
            (Some(&inset), None), (Some(&stale), Some(1100)), (Some(&tiny), Some(1100)),
            (Some(&inset), Some(1019)), (Some(&pinned), Some(1073)),
        ] {
            assert_eq!(task_button_edge(&bar, &tasks, start, tray, 48), Some(978));
        }
        assert_eq!(task_button_edge(&bar, &tasks, Some(&inset), Some(1020), 48), Some(930));
        assert_eq!(task_button_edge(&bar, &tasks, Some(&pinned), Some(1074), 48), Some(930));
        // The free-looking geometry alone cannot rule out an actual [930, 977) overflow button.
        for (start, tray, width, overlap) in [(&inset, 1020, 72, 33), (&pinned, 1074, 120, 27)] {
            let edge = task_button_edge(&bar, &tasks, Some(start), Some(tray), 48);
            let room = super::beside_room(1366, tray, edge, 4);
            let (placed, _, _) = room.fit(|_| width, "shown");
            assert_eq!(977 - (room.right - placed), overlap);
        }
    }

    #[test]
    fn lost_button_or_tray_bounds_cannot_make_a_known_taskbar_expand() {
        let mut bounds = ButtonBounds::default();
        let mut previous = "starting";
        for (tray, edge, expected) in [
            (Some(992), None, "shown"), (Some(992), Some(979), "no_space"),
            (Some(992), None, "no_space"), (Some(992), Some(979), "no_space"),
            (Some(992), Some(500), "no_space"), (Some(992), Some(500), "shown"), (None, Some(500), "no_space"),
            (Some(1200), None, "no_space"), (Some(1200), Some(500), "no_space"), (Some(1200), Some(500), "shown"),
        ] {
            let result = bounds.room(1366, tray, 1086, edge, 4, Some(edge.is_none())).fit(|_| 250, previous);
            assert_eq!(result.2, expected);
            previous = result.2;
        }
        // A newly created readout may belong to a shell that never provides these HWNDs.
        let mut fresh = ButtonBounds::default();
        assert_eq!(fresh.room(1366, None, 1086, None, 4, None).available, 341);
        for _ in 0..2 {
            assert_eq!(fresh.room(1366, None, 1086, Some(500), 4, None).available, 341);
        }
    }

    #[test]
    fn oscillating_overflow_estimate_does_not_flash_a_compact_readout() {
        let bar = RECT { left: 0, top: 0, right: 1366, bottom: 48 };
        let start = RECT { left: 142, right: 187, ..bar };
        let mut bounds = ButtonBounds::default();
        let mut previous = "starting";
        for (right, expected) in [
            (903, "no_space"), (902, "no_space"), (903, "no_space"), (902, "no_space"), (902, "compact"),
        ] {
            let tasks = RECT { left: 319, right, ..bar };
            let edge = task_button_edge(&bar, &tasks, Some(&start), Some(992), 48);
            let room = bounds.room(1366, Some(992), 1086, edge, 4, Some(false));
            previous = room.fit(|compact| if compact { 40 } else { 80 }, previous).2;
            assert_eq!(previous, expected);
        }
    }

    #[test]
    fn placement_with_reported_and_actual_edges_in_the_review_examples() {
        // Compare the same geometry with two supplied edges. Only a separate source
        // could tell which edge represents the last visible button on these shells.
        for (bar, tray, width, reported, actual, fits_reported, fits_actual) in [
            (2200, 1900, 180, 1660, 1837, true, false),
            (1920, 1600, 250, 1596, 500, false, true),
        ] {
            for (edge, fits) in [(reported, fits_reported), (actual, fits_actual)] {
                let room = super::beside_room(bar, tray, Some(edge), 4);
                assert_eq!(room.fit(|_| width, "shown").0 > 0, fits);
            }
        }
    }

    #[test]
    fn narrow_layout_and_restore_skip_invalid_explorer_bounds() {
        let rebar = RECT { left: 0, top: 0, right: 1000, bottom: 40 };
        let tasks = RECT { right: 800, ..rebar };
        let failed = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        assert!(narrow_bounds(rebar, tasks).is_some());
        assert!(narrow_bounds(failed, tasks).is_none());
        assert!(narrow_bounds(rebar, failed).is_none());
        assert!(narrow_bounds(rebar, RECT { left: 1000, right: 1200, ..tasks }).is_none());
    }

    #[test]
    fn a_persistently_missing_button_source_returns_to_the_tray_layout() {
        let bar = RECT { left: 0, top: 0, right: 1366, bottom: 48 };
        let allotment = RECT { right: 992, ..bar };
        let out_of_bounds = RECT { right: 1400, ..bar };
        assert!(missing_task_source(true, None, &bar));
        assert!(missing_task_source(false, Some(allotment), &bar));
        assert!(!missing_task_source(false, Some(out_of_bounds), &bar));
        assert!(!missing_task_source(false, None, &bar));
        let mut bounds = ButtonBounds::default();
        assert_eq!(bounds.room(1366, Some(992), 1086, Some(500), 4, None).available, 341);
        let mut previous = "shown";
        // Refreshes do not spend the grace period. A present HWND with an unreadable rectangle interrupts it.
        for sample in [Some(true), None, Some(true), Some(false), Some(true), Some(true)] {
            let room = bounds.room(1366, Some(992), 1086, None, 4, sample);
            previous = room.fit(|_| 250, previous).2;
            assert_eq!(previous, "no_space");
        }
        for _ in 0..1000 {
            let room = bounds.room(1366, Some(992), 1086, None, 4, Some(true));
            let (width, _, code) = room.fit(|_| 250, previous);
            assert_eq!((room.right - width, room.right, code), (738, 988, "shown"));
            previous = code;
        }
    }

    #[test]
    fn hidden_or_zero_width_tasks_recovers_to_tray_layout_after_grace() {
        let bar = RECT { left: 0, top: 0, right: 1366, bottom: 48 };
        let visible_buttons = RECT { left: 221, top: 0, right: 930, bottom: 48 };
        let start = RECT { left: 44, right: 89, ..bar };
        let zero_full_height = RECT { left: 221, top: 0, right: 221, bottom: 48 };
        let zero_collapsed = RECT { left: 0, top: 0, right: 0, bottom: 0 };

        // Case 1: MSTaskSwWClass becomes hidden (unavailable = true, rect = None).
        // Case 2: MSTaskSwWClass shrinks to valid zero width inside the bar.
        for (unavailable, rect) in [
            (true, None),
            (false, Some(zero_full_height)),
            (false, Some(zero_collapsed)),
        ] {
            let mut bounds = ButtonBounds::default();
            let edge = task_button_edge(&bar, &visible_buttons, Some(&start), Some(992), 48);
            assert_eq!(edge, Some(978));
            let mut previous = bounds.room(1366, Some(992), 1086, edge, 4, Some(false)).fit(|_| 250, "starting").2;
            assert_eq!(previous, "no_space");

            // After closing all app windows, task_button_edge returns None and missing_task_source is true.
            assert_eq!(rect.and_then(|r| task_button_edge(&bar, &r, Some(&start), Some(992), 48)), None);
            assert!(missing_task_source(unavailable, rect, &bar));

            // First 2 timer ticks stay hidden while button_grace counts down 3 -> 2 -> 1.
            for _ in 0..2 {
                let missing = missing_task_source(unavailable, rect, &bar);
                let room = bounds.room(1366, Some(992), 1086, None, 4, Some(missing));
                previous = room.fit(|_| 250, previous).2;
                assert_eq!(previous, "no_space");
            }
            // 3rd timer tick finishes grace (1 -> 0) and recovers cleanly to fallback tray layout.
            let missing = missing_task_source(unavailable, rect, &bar);
            let room = bounds.room(1366, Some(992), 1086, None, 4, Some(missing));
            let (width, _, code) = room.fit(|_| 250, previous);
            assert_eq!((room.right - width, room.right, code), (738, 988, "shown"));
        }

        // Contrast: a Win32 query failure on a visible HWND (unavailable = false, rect = None)
        // must NOT decay button_grace.
        assert!(!missing_task_source(false, None, &bar));
    }

    #[test]
    fn losing_only_the_tray_never_moves_the_widget_into_it() {
        let mut bounds = ButtonBounds::default();
        let mut previous = "starting";
        for (tray, expected_width) in [(Some(992), 250), (None, 0), (Some(992), 0), (Some(992), 250)] {
            let room = bounds.room(1366, tray, 1086, None, 4, Some(true));
            let (width, _, code) = room.fit(|_| 250, previous);
            assert_eq!(width, expected_width);
            if width > 0 { assert_eq!(room.right - width..room.right, 738..988); }
            previous = code;
        }
    }

    #[test]
    fn alternating_failed_and_valid_button_reads_wait_for_stable_recovery() {
        let mut bounds = ButtonBounds::default();
        let mut previous = "starting";
        for (edge, expected) in [(Some(500), "shown"), (None, "no_space"), (Some(500), "no_space"),
                                 (None, "no_space"), (Some(500), "no_space"), (Some(500), "shown")] {
            let room = bounds.room(1366, Some(992), 1086, edge, 4, Some(edge.is_none()));
            previous = room.fit(|_| 250, previous).2;
            assert_eq!(previous, expected);
        }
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
        let mut pts = [POINT { x: r.left, y: r.top }, POINT { x: r.right, y: r.bottom }];
        // A zero displacement is valid. On failure the points may still be in
        // screen coordinates and must not be mistaken for a client rectangle.
        SetLastError(ERROR_SUCCESS);
        if MapWindowPoints(null_mut(), parent, pts.as_mut_ptr(), 2) == 0 && GetLastError() != ERROR_SUCCESS {
            return None;
        }
        Some(RECT { left: pts[0].x, top: pts[0].y, right: pts[1].x, bottom: pts[1].y })
    }

    struct WindowDc {
        hwnd: HWND,
        dc: HDC,
    }
    impl WindowDc {
        unsafe fn get(hwnd: HWND) -> Option<Self> {
            let dc = GetDC(hwnd);
            if dc.is_null() { None } else { Some(Self { hwnd, dc }) }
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
            if dc.is_null() { None } else { Some(Self { hwnd, dc, ps }) }
        }
    }
    impl Drop for PaintDc {
        fn drop(&mut self) {
            unsafe { EndPaint(self.hwnd, &self.ps) };
        }
    }

    struct SolidBrush(HBRUSH);
    impl SolidBrush {
        unsafe fn new(color: u32) -> Option<Self> {
            let brush = CreateSolidBrush(color);
            if brush.is_null() { None } else { Some(Self(brush)) }
        }
    }
    impl Drop for SolidBrush {
        fn drop(&mut self) {
            unsafe { DeleteObject(self.0) };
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
            if previous.is_null() { None } else { Some(Self { dc, previous }) }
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

    fn scale(h: HWND, px: i32) -> i32 {
        scale_dpi(unsafe { GetDpiForWindow(h) }, px)
    }

    /// Cached; callers must not delete it and must restore the DC's previous font.
    unsafe fn font(h: HWND) -> HFONT {
        let dpi = GetDpiForWindow(h).max(96);
        let mut cached = FONT.lock().unwrap_or_else(|e| e.into_inner());
        if cached.0 != dpi || cached.1 == 0 {
            if cached.1 != 0 {
                DeleteObject(cached.1 as HFONT);
            }
            let face = wide("Segoe UI");
            let f = CreateFontW(-scale_dpi(dpi, 12), 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, ANTIALIASED_QUALITY as u32, 0, face.as_ptr());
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
        WAS_VISIBLE.store(false, Ordering::Relaxed);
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
            if SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, metrics.cbSize, (&mut metrics as *mut NONCLIENTMETRICSW).cast(), 0) == 0 {
                return false;
            }
            let font = CreateFontIndirectW(&metrics.lfStatusFont);
            if font.is_null() { return false; }
            let dc = GetDC(null_mut());
            let fits = !dc.is_null() && text_width(dc, font, s) * 96 <= 100 * GetDeviceCaps(dc, LOGPIXELSX as i32);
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
        let Some(slots) = columns(owner, &items, compact, used_mode()) else { return };
        let mut rect: RECT = std::mem::zeroed();
        if GetClientRect(owner, &mut rect) == 0 { return; }
        let regions = items.iter().zip(slots).enumerate().map(|(i, (item, slot))| TooltipColumn {
            left: if i == 0 { 0 } else { slot.left },
            right: if i + 1 == items.len() { rect.right } else { slot.right },
            bottom: rect.bottom,
            text: wide(&item.tooltip),
        }).collect();
        install_tooltips(owner, regions);
    }

    unsafe fn install_tooltips(owner: HWND, mut regions: Vec<TooltipColumn>) {
        use windows_sys::Win32::UI::Controls::*;
        if TOOLTIPS.with_borrow(|tips| tips.get(&owner).is_some_and(|t| t.columns == regions)) { return; }
        remove_tooltips(owner);
        if regions.is_empty() { return; }
        let init = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_BAR_CLASSES };
        if InitCommonControlsEx(&init) == 0 { return; }
        let window = CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE, TOOLTIPS_CLASSW, null(),
            WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX, 0, 0, 0, 0, owner, null_mut(), GetModuleHandleW(null()), null());
        if window.is_null() { return; }
        SendMessageW(window, TTM_SETMAXTIPWIDTH, 0, scale(owner, 360) as LPARAM);
        for (i, region) in regions.iter_mut().enumerate() {
            let mut tool: TTTOOLINFOW = std::mem::zeroed();
            // The tooltip class accepts the V2 layout with either activation context.
            tool.cbSize = std::mem::offset_of!(TTTOOLINFOW, lpReserved) as u32;
            tool.hwnd = owner;
            tool.uId = i + 1;
            tool.uFlags = TTF_SUBCLASS;
            tool.rect = RECT { left: region.left, top: 0, right: region.right, bottom: region.bottom };
            tool.lpszText = region.text.as_mut_ptr();
            if SendMessageW(window, TTM_ADDTOOLW, 0, &tool as *const _ as LPARAM) == 0 {
                DestroyWindow(window);
                return;
            }
        }
        TOOLTIPS.with_borrow_mut(|tips| tips.insert(owner, Tooltip { window, columns: regions }));
    }

    #[test]
    fn native_tooltips_keep_one_hit_target_per_service() {
        use windows_sys::Win32::UI::Controls::{TTM_GETTOOLCOUNT, TTM_HITTESTW, TTHITTESTINFOW};
        unsafe {
            let owner = CreateWindowExW(WS_EX_TOOLWINDOW, windows_sys::core::w!("STATIC"), null(),
                WS_POPUP, 0, 0, 198, 34, null_mut(), null_mut(), GetModuleHandleW(null()), null());
            assert!(!owner.is_null());
            let items = crate::provider::Provider::ALL.map(|provider| Item {
                provider, remaining: Some(29.0), freshness: "fresh".into(), has_error: false,
                tooltip: format!("{} · 29% left", provider.label()),
            });
            *crate::lock(&ITEMS) = items.to_vec();
            for (floating, compact) in [(false, false), (false, true), (true, false)] {
                COMPACT.store(compact, Ordering::Relaxed);
                let slots = columns(owner, &items, compact, false).unwrap();
                let width = capsule_width(owner, &slots);
                let height = scale(owner, if floating { 34 } else { 30 });
                MoveWindow(owner, 0, 0, width, height, 0);
                sync_tooltips(owner, floating);
                let tip = TOOLTIPS.with_borrow(|tips| tips[&owner].window);
                assert_eq!(SendMessageW(tip, TTM_GETTOOLCOUNT, 0, 0), 3);
                for (index, slot) in slots.iter().enumerate() {
                    TOOLTIPS.with_borrow(|tips| assert_eq!(tips[&owner].columns[index].text, wide(&items[index].tooltip)));
                    let left = if index == 0 { 0 } else { slot.left };
                    let right = if index == 2 { width } else { slot.right };
                    for x in [left, right - 1] {
                        let mut hit: TTHITTESTINFOW = std::mem::zeroed();
                        hit.hwnd = owner;
                        hit.pt = POINT { x, y: height / 2 };
                        hit.ti.cbSize = std::mem::offset_of!(windows_sys::Win32::UI::Controls::TTTOOLINFOW, lpReserved) as u32;
                        assert_ne!(SendMessageW(tip, TTM_HITTESTW, 0, &mut hit as *mut _ as LPARAM), 0);
                        assert_eq!(hit.ti.uId, index + 1);
                    }
                }
                sync_tooltips(owner, floating);
                assert_eq!(TOOLTIPS.with_borrow(|tips| tips[&owner].window), tip);
                let reference = WindowDc::get(owner).unwrap();
                let size = SIZE { cx: width, cy: height };
                for opacity in [55, 70, 85, 100] {
                    overlay::OPACITY.store(opacity, Ordering::Release);
                    assert!(overlay::render_frame(owner, reference.dc, size, floating, |_, bits| {
                        let pixels = bits.as_chunks::<4>().0;
                        let pixel = |x: i32, y: i32| pixels[(y * width + x) as usize];
                        assert_eq!(pixel(0, 0)[3], 0);
                        let divider = pixel(slots[1].left, height / 2);
                        let expected = if floating { ((255 * u16::from(opacity) + 50) / 100) as u8 } else { 255 };
                        assert_eq!(divider[3], expected);
                        for (item, slot) in items.iter().zip(&slots) {
                            assert!((0..height).any(|y| pixel(slot.stack_x, y)[3] == 255));
                            let [r,g,b] = crate::icons::brand_color(item.provider, false);
                            assert!((0..height).any(|y| pixel(slot.stack_x, y) == [b,g,r,255]));
                        }
                        true
                    }));
                }
            }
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
            Self { left, right: left + width, icon_x, icon_size, stack_x: icon_x + icon_size + gap, stack_width, text }
        }
    }

    fn used_mode() -> bool { super::USED_MODE.load(Ordering::Relaxed) }

    unsafe fn columns(h: HWND, items: &[Item], compact: bool, used: bool) -> Option<Vec<Slot>> {
        let dc = WindowDc::get(h)?;
        let f = font(h);
        let dpi = GetDpiForWindow(h);
        let mut left = scale_dpi(dpi, PAD);
        Some(items.iter().map(|item| {
            let label = item.text_for_metric(used);
            let slot = Slot::new(dpi, left, compact, wide(&label), text_width(dc.dc, f, &label));
            left = slot.right;
            slot
        }).collect())
    }

    fn capsule_width(h: HWND, slots: &[Slot]) -> i32 {
        slots.last().map_or(0, |s| s.right + scale(h, PAD))
    }

    fn icon_pixels(provider: crate::provider::Provider, size: i32, light: bool) -> Vec<[u8; 4]> {
        let mut cache = crate::lock(ICON_CACHE.get_or_init(Default::default));
        cache.entry((provider, size, light))
            .or_insert_with(|| crate::icons::render(provider, size as u32, light)).clone()
    }

    fn theme_key(light: bool) -> u32 {
        if light { LIGHT_KEY } else { DARK_KEY }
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
        let Some(light) = detect_light_theme() else { return false };
        let key = theme_key(light);
        KEY.swap(key, Ordering::Relaxed) != key
    }

    /// Position the readout; on Windows 10 also narrow the task list to make room.
    #[derive(Clone, Copy)]
    struct Placement {
        right: i32,
        width: i32,
        code: &'static str,
        side: Option<&'static str>,
    }

    #[derive(Default)]
    struct SurfaceHistory {
        bar: Option<widgets::Bar>,
        last: Option<Placement>,
        missing_since: Option<std::time::Instant>,
    }

    struct Geometry {
        bar: Option<widgets::Bar>,
        // Current physical hit targets, in taskbar client coordinates.
        occupied: [Option<(i32, i32)>; 4],
    }

    impl Geometry {
        fn overlaps(&self, left: i32, right: i32) -> bool {
            self.occupied.into_iter().flatten().any(|(l, r)| r > l && l < right && r > left)
        }
    }

    impl SurfaceHistory {
        fn select(&mut self, pick: Placement, geometry: Geometry, now: std::time::Instant, overlay_visible: bool) -> Placement {
            // A failed identity read cannot authorize a new left placement. It
            // also cannot prove the existing child moved. Give that child the
            // same bounded grace, checking the available hit rectangles below.
            if geometry.bar.is_some() && self.bar != geometry.bar {
                *self = Self { bar: geometry.bar, ..Default::default() };
            }
            if pick.width > 0 || pick.code != "no_space" {
                self.last = (pick.width > 0).then_some(pick);
                self.missing_since = None;
                return pick;
            }
            let since = *self.missing_since.get_or_insert(now);
            let grace = now.duration_since(since) < std::time::Duration::from_millis(1500);
            if let Some(last) = self.last {
                let overlaps = geometry.overlaps(last.right - last.width, last.right);
                if grace && !overlaps && self.bar.is_some() { return last; }
                self.last = None;
                return pick;
            }
            if grace && !overlay_visible { Placement { code: "starting", ..pick } } else { pick }
        }
    }

    fn choose_room(tray: ReadoutRoom, left: Option<ReadoutRoom>, widths: [i32; 2],
        previous: &str, side: Option<&str>, win11: bool) -> Placement {
        let measure = |compact: bool| widths[usize::from(compact)];
        let prior = |candidate| if side.is_some_and(|s| s != candidate) { "no_space" } else { previous };
        let (width, _, code) = tray.fit(measure, prior("tray"));
        let tray_pick = Placement { right: tray.right, width, code, side: win11.then_some("tray") };
        if code != "shown" {
            if let Some(left) = left {
                let (width, _, code) = left.fit(measure, prior("left"));
                if code == "shown" || (tray_pick.width == 0 && code == "compact") {
                    // Anchor to the end of Widgets. Start moves as app buttons come and go.
                    return Placement { right: left.right - left.available + width, width, code, side: Some("left") };
                }
            }
        }
        tray_pick
    }

    // Give Widgets up to 8 additional DIPs without rejecting any previously safe slot.
    fn cushion_left(pick: &mut Placement, available: i32, cushion: i32) {
        if pick.side == Some("left") {
            pick.right += (available - pick.width).clamp(0, cushion);
        }
    }

    #[test]
    fn weather_cushion_uses_only_spare_space_next_to_a_centered_group() {
        let mut bounds = ButtonBounds::default();
        let left = bounds.left_room(Some(44), Some(274), 4, 48).unwrap();
        let available = left.available;
        let mut pick = choose_room(super::beside_room(1366, 992, Some(979), 4), Some(left), [250, 169], "compact", Some("left"), true);
        cushion_left(&mut pick, available, 8);
        assert_eq!((pick.code, pick.width, pick.right), ("compact", 169, 222));
        assert_eq!(274 - pick.right, 52);
    }

    #[test]
    fn centered_slots_use_full_labels_first_and_anchor_after_widgets() {
        for (tray, edge) in [(988, 965), (992, 979)] {
            for (widgets, start, expected) in [
                (44, 405, ("shown", 48)), (0, 405, ("shown", 4)),
                (87, 405, ("shown", 91)), (160, 405, ("compact", 164)),
                (44, 270, ("compact", 48)), (44, 226, ("no_space", 0)),
            ] {
                let left = ButtonBounds::default().left_room(Some(widgets), Some(start), 4, 48);
                let p = choose_room(super::beside_room(1366, tray, Some(edge), 4), left,
                    [262, 164], "starting", None, true);
                assert_eq!(p.code, expected.0);
                if p.width > 0 {
                    assert_eq!((p.side, p.right - p.width), (Some("left"), expected.1));
                    assert!(p.right <= start - 48 - 4);
                }
            }
        }
        let left = || ButtonBounds::default().left_room(Some(44), Some(405), 4, 48);
        for (edge, side) in [(500, "tray"), (790, "left")] {
            let p = choose_room(super::beside_room(1366, 992, Some(edge), 4), left(), [262, 164], "starting", None, true);
            assert_eq!((p.code, p.side), ("shown", Some(side)));
        }
    }

    #[test]
    fn left_slot_requires_center_alignment_and_consistent_bounds() {
        let bar = RECT { left: 0, top: 0, right: 1366, bottom: 48 };
        let start = RECT { left: 405, right: 450, ..bar };
        let tasks = RECT { left: 575, right: 979, ..bar };
        assert_eq!(leading_start(true, &bar, Some(&start), Some(&tasks), 48), Some(405));
        assert_eq!(leading_start(false, &bar, Some(&start), Some(&tasks), 48), None);
        assert_eq!(leading_start(true, &bar, None, Some(&tasks), 48), None);
        assert_eq!(leading_start(true, &bar, Some(&start), None, 48), Some(405));
        assert_eq!(leading_start(true, &bar, Some(&start), Some(&RECT { left: 410, ..tasks }), 48), None);
        assert!(ButtonBounds::default().left_room(None, Some(405), 4, 48).is_none());
        for (tray, buttons) in [(None, Some(700)), (Some(992), None), (None, None)] {
            let edge = protected_tray_edge(true, 1366, tray, buttons);
            assert_eq!(super::beside_room(1366, tray.unwrap_or(1086), edge, 4).available, 0);
            assert_eq!(protected_tray_edge(false, 1366, tray, buttons), buttons);
        }
    }

    #[test]
    fn left_and_tray_reject_one_sample_expansions_and_yield_immediately_on_shrink() {
        let mut history = ButtonBounds::default();
        let (mut prev, mut side) = ("starting", None);
        for (edge, start, code, expected_side) in [
            (979, Some(405), "shown", Some("left")), (800, Some(390), "shown", Some("left")),
            (714, Some(380), "shown", Some("left")), (979, Some(375), "shown", Some("left")),
            (714, Some(374), "shown", Some("left")), (714, Some(374), "shown", Some("tray")),
            (979, Some(275), "compact", Some("left")), (979, Some(263), "no_space", None),
            (979, Some(270), "no_space", None), (979, None, "no_space", None),
            (979, Some(273), "no_space", None), (979, Some(273), "compact", Some("left")),
            (979, Some(366), "compact", Some("left")), (979, Some(366), "shown", Some("left")),
        ] {
            let tray = history.room(1366, Some(992), 1086, Some(edge), 4, Some(false));
            let left = history.left_room(Some(44), start, 4, 48);
            let p = choose_room(tray, left, [262, 164], prev, side, true);
            (prev, side) = (p.code, (p.width > 0).then_some(p.side).flatten());
            assert_eq!((prev, side), (code, expected_side));
        }
    }

    unsafe fn layout(h: HWND, b: Bars, data_changed: bool, timer_tick: bool, previous: &str) -> (&'static str, Option<&'static str>) {
        let items = ITEMS.lock().map(|i| i.clone()).unwrap_or_default();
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
        let dpi = GetDpiForWindow(h);
        let Some([full_width, compact_width]) = WIDTHS.with_borrow_mut(|cache| {
            if let Some(m) = cache.as_ref().filter(|m| !data_changed && m.dpi == dpi && m.used == used && m.items == items) {
                return Some(m.widths);
            }
            let widths = [total(false)?, total(true)?];
            *cache = Some(MeasuredWidths { dpi, used, items: items.clone(), widths });
            Some(widths)
        }) else { return ("create_failed", None) };
        let mut watch = None;
        // Room we may take without crowding out task buttons.
        let mut geometry = None;
        let (room, left) = match &b {
            Bars::Narrow { bounds, .. } => {
                let (right, span) = bounds.as_ref().map_or((0, 0), |(r, t)| (r.right, (r.right - r.left) - t.left));
                let available = span - scale(h, 220);
                (ReadoutRoom { right, available, expansion: available }, None)
            }
            Bars::Beside { taskbar, notify, tasks, win11 } => {
                let notification = (!notify.is_null()).then(|| rect_in(*taskbar, *notify)).flatten().filter(|r| r.right > r.left);
                let fallback = notification.as_ref().map_or(bar.right - scale(h, 280), |r| r.left);
                let tray = notification.filter(|r| r.left >= bar.left && r.right <= bar.right
                    && r.bottom > r.top && r.top >= bar.top && r.bottom <= bar.bottom).map(|r| r.left);
                let unavailable = tasks.is_null() || IsWindowVisible(*tasks) == 0;
                let rect = (!unavailable).then(|| rect_in(*taskbar, *tasks)).flatten();
                let bar_width = bar.right - bar.left;
                let gap = scale(h, 4);
                if *win11 {
                    let start_hwnd = FindWindowExW(*taskbar, null_mut(), wide("Start").as_ptr(), null());
                    // Capture before evaluating room so a move during layout is visible on the next tick.
                    watch = Some(RecoveryWatch::new([start_hwnd, *tasks, *notify]));
                    // On 22621 the invisible native Start window mirrors the XAML button.
                    let start = (!start_hwnd.is_null()).then(|| rect_in(*taskbar, start_hwnd)).flatten();
                    let slot = scale(h, 48).max(bar.bottom - bar.top);
                    let occupied = rect.as_ref().and_then(|r| task_button_edge(&bar, r, start.as_ref(), tray, slot));
                    let identity = widgets::Bar::read(*taskbar);
                    let centered = identity.is_some_and(widgets::Bar::centered);
                    let fixed = widgets::fixed_edge(identity);
                    let span = |r: RECT| (r.right > r.left && r.left >= bar.left && r.right <= bar.right
                        && r.bottom > r.top && r.top >= bar.top && r.bottom <= bar.bottom).then_some((r.left, r.right));
                    geometry = Some(Geometry { bar: identity, occupied: [
                        fixed.map(|e| (0, e)), start.and_then(span), rect.filter(|r| r.left > bar.left).and_then(span), tray.map(|l| (l, bar.right)),
                    ] });
                    let occupied = protected_tray_edge(centered || identity.is_none(), bar_width, tray, occupied);
                    let missing = missing_task_source(unavailable, rect, &bar);
                    BUTTON_BOUNDS.with_borrow_mut(|history| {
                        let tray_room = history.room(bar_width, tray, fallback, occupied, gap, timer_tick.then_some(missing));
                        let start_left = leading_start(centered && (unavailable || rect.is_some()), &bar, start.as_ref(), rect.as_ref(), slot);
                        // Keep the alternate slot measured before the tray gap disappears.
                        let mut left = history.left_room(fixed, start_left, gap, slot);
                        if previous == "no_space" && left.as_ref().is_some_and(|r| r.available - gap >= compact_width && r.expansion < compact_width) {
                            let current = rect_in(*taskbar, start_hwnd);
                            let current_tasks = rect.and_then(|_| rect_in(*taskbar, *tasks));
                            let confirmed = leading_start(centered && (unavailable || current_tasks.is_some()), &bar, current.as_ref(), current_tasks.as_ref(), slot);
                            left = history.left_room(fixed, confirmed, gap, slot);
                        }
                        (tray_room, left)
                    })
                } else {
                    (super::beside_room(bar_width, fallback, None, gap), None)
                }
            }
        };
        let pick = if vertical || items.is_empty() {
            Placement { right: 0, width: 0, code: if vertical { "vertical" } else { "empty" }, side: None }
        } else {
            let previous_side = crate::lock(&STATE).reason.filter(|s| matches!(*s, "left" | "tray"));
            let needs_confirmation = previous == "no_space" && room.available - scale(h, 4) >= compact_width && room.expansion < compact_width;
            let left_available = left.as_ref().map_or(0, |r| r.available);
            let mut pick = choose_room(room, left, [full_width, compact_width], previous, previous_side, matches!(b, Bars::Beside { win11: true, .. }));
            cushion_left(&mut pick, left_available, scale(h, 8));
            if pick.width == 0 && needs_confirmation {
                // Recheck a newly opened slot immediately for the second expansion sample.
                post(WM_GEOMETRY);
            }
            pick
        };
        CAN_MIRROR.set(pick.code == "no_space" && geometry.as_ref().is_some_and(|g| {
            let current = rect_in(b.taskbar(), h);
            g.bar.is_some() && current.is_some_and(|r| r.right > r.left && !g.overlaps(r.left, r.right))
        }));
        let Placement { right, width, code, side } = match geometry {
            Some(g) => SURFACE.with_borrow_mut(|s| s.select(pick, g, std::time::Instant::now(), visible_readout(overlay::hwnd()))),
            None => pick,
        };
        RECOVERY.replace(watch.filter(|_| code == "no_space"));
        // A hidden fallback child can keep its last backing image until its next placement.
        let compact = code == "compact";
        let compact_changed = width > 0 && COMPACT.swap(compact, Ordering::Relaxed) != compact;
        if compact_changed && compact && visible_readout(h) {
            // Draw all compact columns while the old, wider client still fits them.
            // Shrinking a retained full-width image would briefly clip the last service.
            InvalidateRect(h, null(), 0);
            UpdateWindow(h);
        }
        let visible_changed = WAS_VISIBLE.swap(width > 0, Ordering::Relaxed) != (width > 0);
        let mode_changed = compact_changed || visible_changed;
        let theme_changed = width > 0 && refresh_theme();
        if theme_changed {
            widget_alpha(h, if visible_readout(h) { 255 } else { 0 });
        }
        let place = |right: i32, top: i32, height: i32| {
            if width == 0 {
                true
            } else {
                // Restore Explorer's z-order when it changes. An unchanged top child
                // needs no move, resize or show message on an idle timer tick.
                let current = rect_in(b.taskbar(), h);
                let same = current.is_some_and(|r| r.left == right - width && r.right == right
                    && r.top == top && r.bottom == top + height);
                let visible = visible_readout(h);
                let mut flags = SWP_NOACTIVATE | SWP_DEFERERASE;
                if same { flags |= SWP_NOMOVE | SWP_NOSIZE; }
                if !visible { flags |= SWP_SHOWWINDOW; }
                show_widget(h, !same || data_changed || compact_changed, ||
                    (IsWindowVisible(h) != 0 && same && GetTopWindow(b.taskbar()) == h)
                    || SetWindowPos(h, HWND_TOP, right - width, top, width, height, flags) != 0)
            }
        };
        let placed = match b {
            Bars::Narrow { tasks, bounds: Some((r, t)), .. } => {
                // Explorer re-expands the task list on its own layout passes; re-apply every tick.
                let want = (r.right - r.left) - t.left - width;
                !STOPPED.load(Ordering::Acquire) && want > 0 && (t.right - t.left == want || MoveWindow(tasks, t.left, t.top, want, t.bottom - t.top, 1) != 0)
                    && place(r.right, r.top, r.bottom - r.top)
            }
            Bars::Narrow { bounds: None, .. } => false,
            Bars::Beside { .. } => {
                place(right, bar.top, bar.bottom - bar.top)
            }
        };
        if !placed || (width > 0 && !visible_readout(h)) {
            restore_tasks();
            if width > 0 { return ("create_failed", None); }
        }
        let dpi_changed = LAYOUT_DPI.swap(dpi, Ordering::Relaxed) != dpi;
        let appearance_changed = dpi_changed || theme_changed;
        if super::redraw_needed(width > 0, data_changed, mode_changed, appearance_changed) {
            InvalidateRect(h, null(), 0);
            UpdateWindow(h);
        }
        (code, side)
    }

    /// Windows 10 only: give the task list its full width back.
    unsafe fn restore_tasks() {
        if let Some(Bars::Narrow { tasks, bounds: Some((r, t)), .. }) = bars() {
            let want = (r.right - r.left) - t.left;
            if want > 0 && t.right - t.left != want {
                MoveWindow(tasks, t.left, t.top, want, t.bottom - t.top, 1);
            }
        }
    }

    fn is_light(c: u32) -> bool {
        let (r, g, b) = ((c & 0xFF) as f64, ((c >> 8) & 0xFF) as f64, ((c >> 16) & 0xFF) as f64);
        0.299 * r + 0.587 * g + 0.114 * b > 140.0
    }

    unsafe fn draw(h: HWND, target: HDC, rc: RECT, key: u32) -> bool {
        let size = SIZE { cx: rc.right, cy: rc.bottom };
        overlay::render_frame(h, target, size, false, |dc, bits| {
            for pixel in bits.as_chunks_mut::<4>().0 {
                flatten_on_key(pixel, key);
            }
            BitBlt(target, 0, 0, size.cx, size.cy, dc, 0, 0, SRCCOPY) != 0
        })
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
                    let [b,g,r] = [b,g,r].map(|v| ((u16::from(v) * u16::from(alpha) + 127) / 255) as u8);
                    let mut pixel = [b,g,r,alpha];
                    flatten_on_key(&mut pixel, key);
                    let result = rgb([pixel[2], pixel[1], pixel[0]]);
                    if alpha == 0 { assert_eq!(result, key); }
                    else { assert!(!matches!(result, DARK_KEY | LIGHT_KEY)); }
                }
            }
        }
    }

    unsafe fn paint(h: HWND) {
        let Some(paint) = PaintDc::begin(h) else { return };
        let mut rc = std::mem::zeroed();
        if GetClientRect(h, &mut rc) == 0 { return; }
        let key = KEY.load(Ordering::Relaxed);
        if !draw(h, paint.dc, rc, key) {
            if let Some(bg) = SolidBrush::new(key) { FillRect(paint.dc, &rc, bg.0); }
        }
    }

    unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        // A panic must not unwind across the Win32 boundary (that aborts the app).
        std::panic::catch_unwind(|| handle(h, msg, w, l)).unwrap_or_else(|_| DefWindowProcW(h, msg, w, l))
    }

    unsafe fn handle(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match msg {
            WM_PAINT => {
                paint(h);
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
            WM_SETTINGCHANGE => {
                if refresh_theme() {
                    widget_alpha(h, if visible_readout(h) { 255 } else { 0 });
                    if WAS_VISIBLE.load(Ordering::Relaxed) {
                        InvalidateRect(h, null(), 1);
                    }
                }
                0
            }
            WM_RBUTTONUP | WM_CONTEXTMENU => { context_menu::open(h, false, msg, l); 0 }
            WM_LBUTTONUP => {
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
                if HWND_SELF.swap(0, Ordering::AcqRel) == h as isize {
                    reset_ui_state();
                    RECOVERY.replace(None);
                    let hook = LOCATION_HOOK.replace(null_mut());
                    if !hook.is_null() { windows_sys::Win32::UI::Accessibility::UnhookWinEvent(hook); }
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
                        EVENT_OBJECT_DESTROY, EVENT_OBJECT_LOCATIONCHANGE, null_mut(), Some(shell_moved),
                        pid, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS));
                }
            }
            BUTTON_BOUNDS.set(ButtonBounds::default());
            SURFACE.replace(SurfaceHistory::default());
            RECOVERY.replace(None);
            WAS_VISIBLE.store(false, Ordering::Relaxed);
        }
        h
    }

    unsafe fn update(data_changed: bool, timer_tick: bool, previous: &'static str) -> &'static str {
        overlay::apply_position_reset();
        let mode = *crate::lock(&MODE);
        let empty = crate::lock(&ITEMS).is_empty();
        let mut child = hwnd();
        let bar = (mode == Mode::Taskbar && !empty).then(|| bars()).flatten();
        if !child.is_null() && bar.as_ref().is_some_and(|b| b.taskbar() != GetParent(child)) {
            SendMessageW(child, WM_CLOSE, 0, 0);
            child = null_mut();
        }
        let (native, side) = if let Some(bar) = bar {
            let new = child.is_null();
            if new { child = create_child(bar.taskbar()); }
            if child.is_null() { ("create_failed", None) } else { layout(child, bar, data_changed || new, timer_tick, previous) }
        } else { ("no_taskbar", None) };
        let mut d = crate::readout::display(mode, empty, native, false, true);
        if d.surface == "taskbar" { d.reason = side; }
        if d.surface == "overlay" {
            let (ready, fullscreen) = overlay::show(data_changed, mode == Mode::Taskbar && native == "no_space" && CAN_MIRROR.get());
            d = crate::readout::display(mode, empty, native, fullscreen, ready);
        } else if d.surface != "taskbar" || visible_readout(overlay::hwnd()) {
            overlay::hide();
        }
        if d.surface != "taskbar" && !child.is_null() {
            if mode != Mode::Taskbar || empty || native == "no_taskbar" {
                SendMessageW(child, WM_CLOSE, 0, 0);
            } else if d.surface != "overlay" || visible_readout(child) {
                ShowWindow(child, SW_HIDE);
            }
        }
        match d.surface {
            "taskbar" => sync_tooltips(child, false),
            "overlay" if !overlay::mirroring() => sync_tooltips(overlay::hwnd(), true),
            _ => {}
        }
        let mut state = crate::lock(&STATE);
        if *state != d {
            *state = d;
            drop(state);
            if let Some(f) = ON_CHANGE.get() { f(); }
        }
        native
    }

    #[derive(Default, PartialEq)]
    struct LayoutSample {
        windows: Vec<(HWND, Option<[i32; 4]>, bool)>,
        bar: Option<widgets::Bar>,
        widgets_edge: Option<i32>,
        top_child: HWND,
        overlay: Option<([i32; 4], bool, u32)>,
    }

    unsafe fn sample_layout() -> LayoutSample {
        let mut sample = LayoutSample::default();
        if crate::lock(&ITEMS).is_empty() { return sample; }
        let mode = *crate::lock(&MODE);
        if mode == Mode::Taskbar {
            if let Some(bar) = bars() {
                let parent = bar.taskbar();
                sample.bar = widgets::Bar::read(parent);
                sample.top_child = GetTopWindow(parent);
                let (start, tasks, notify) = match bar {
                    Bars::Narrow { tasks, .. } => (GetParent(tasks), tasks, null_mut()),
                    Bars::Beside { tasks, notify, win11, .. } => {
                        if win11 { sample.widgets_edge = widgets::fixed_edge(sample.bar); }
                        (FindWindowExW(parent, null_mut(), windows_sys::core::w!("Start"), null()), tasks, notify)
                    }
                };
                for h in [parent, start, tasks, notify, hwnd()] {
                    let mut r = std::mem::zeroed();
                    let bounds = (!h.is_null() && GetWindowRect(h, &mut r) != 0)
                        .then_some([r.left, r.top, r.right, r.bottom]);
                    sample.windows.push((h, bounds, !h.is_null() && IsWindowVisible(h) != 0));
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
        let mut timer = 0;
        // Paint both native windows in the same language as their last measured layout.
        let mut locale = crate::i18n::current();
        let mut previous = crate::i18n::with_locale(locale, || update(true, false, "starting"));
        let mut last_sample = None;
        while !STOPPED.load(Ordering::Acquire) {
            let active = *crate::lock(&MODE) != Mode::Off;
            if active && timer == 0 { timer = SetTimer(null_mut(), 0, BACKUP_INTERVAL_MS, None); }
            if !active && timer != 0 { KillTimer(null_mut(), timer); timer = 0; }
            if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 { break; }
            let timer_tick = msg.message == WM_TIMER && msg.wParam == timer;
            if msg.hwnd.is_null() && (matches!(msg.message, WM_REFRESH | WM_GEOMETRY) || timer_tick) {
                if msg.message == WM_GEOMETRY { GEOMETRY_QUEUED.store(false, Ordering::Release); }
                if timer_tick {
                    let sample = sample_layout();
                    let changed = last_sample.as_ref() != Some(&sample);
                    last_sample = Some(sample);
                    // Finish a pending grace period or retry a failed window creation.
                    let retry = matches!(previous, "starting" | "create_failed")
                        || crate::lock(&STATE).code == "overlay_failed"
                        || SURFACE.with_borrow(|s| s.missing_since.is_some_and(|t| t.elapsed().as_secs() < 2))
                        || BUTTON_BOUNDS.with_borrow(|b| b.button_grace > 0 && b.button_grace < ButtonBounds::SOURCE_GRACE);
                    if !changed && !retry { continue; }
                }
                locale = crate::i18n::current();
                previous = crate::i18n::with_locale(locale, || update(msg.message == WM_REFRESH, timer_tick, previous));
            } else {
                TranslateMessage(&msg);
                crate::i18n::with_locale(locale, || DispatchMessageW(&msg));
            }
        }
        THREAD.store(0, Ordering::Release);
        if timer != 0 { KillTimer(null_mut(), timer); }
        if !hwnd().is_null() { SendMessageW(hwnd(), WM_CLOSE, 0, 0); }
        if !overlay::hwnd().is_null() { DestroyWindow(overlay::hwnd()); }
        clear_font();
    }

    mod context_menu;
    mod overlay;
    mod widgets;
}

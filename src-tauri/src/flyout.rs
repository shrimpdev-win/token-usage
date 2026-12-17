// The opening surface anchors the flyout until it closes, including content-driven resizes.
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, WebviewWindow};

/// Gap between the flyout and the work-area edges, in logical pixels.
pub const MARGIN: f64 = 12.0;
/// Blur right after showing (focus still settling) is ignored.
const SHOW_GRACE: Duration = Duration::from_millis(300);
/// A tray click can blur and hide the flyout before the shell delivers the click.
/// A non-activating widget press is independent and should always be handled.
const REOPEN_GUARD: Duration = Duration::from_millis(150);
/// Time for the foreground window to settle before deciding to hide.
const BLUR_SETTLE: Duration = Duration::from_millis(120);

#[derive(Clone, Copy, Default)]
struct Opening {
    generation: u64,
    at: Option<Instant>,
    anchor: Anchor,
}
impl Opening {
    fn record(&mut self, now: Instant, anchor: Anchor) {
        self.generation += 1;
        self.at = Some(now);
        self.anchor = anchor;
    }

    fn can_hide(self, requested: u64, visible: bool, focused: bool) -> bool {
        self.generation == requested && visible && !focused
    }
}

static OPENING: Mutex<Opening> = Mutex::new(Opening {
    generation: 0,
    at: None,
    anchor: Anchor::Tray,
});
static BLUR_HIDDEN_AT: Mutex<Option<Instant>> = Mutex::new(None);
static AUTO_HIDE: AtomicBool = AtomicBool::new(true);

static PINNED: AtomicBool = AtomicBool::new(false);
static DIALOG_OPEN: AtomicBool = AtomicBool::new(false);

pub fn set_pinned(pinned: bool) {
    PINNED.store(pinned, Ordering::Release);
}
pub fn is_pinned() -> bool {
    PINNED.load(Ordering::Acquire)
}
pub fn set_dialog_open(open: bool) {
    DIALOG_OPEN.store(open, Ordering::Release);
}

fn auto_hide() -> bool {
    AUTO_HIDE.load(Ordering::Relaxed) && !is_pinned() && !DIALOG_OPEN.load(Ordering::Acquire)
}

fn same_tray_click(source: Anchor, hidden: Option<Instant>, now: Instant) -> bool {
    matches!(source, Anchor::Tray | Anchor::TrayWithOverlay(_))
        && hidden.is_some_and(|at| now.saturating_duration_since(at) < REOPEN_GUARD)
}

#[test]
fn a_recent_blur_only_consumes_the_originating_tray_click() {
    let at = Instant::now();
    let rect = Rect {
        x: 32,
        y: 60,
        w: 180,
        h: 34,
    };
    for anchor in [Anchor::Tray, Anchor::TrayWithOverlay(rect)] {
        assert!(same_tray_click(anchor, Some(at), at + Duration::from_millis(80)));
        assert!(!same_tray_click(anchor, Some(at), at + REOPEN_GUARD));
        assert!(!same_tray_click(anchor, None, at));
    }
    for anchor in [Anchor::Widget(rect), Anchor::Overlay(rect)] {
        assert!(!same_tray_click(anchor, Some(at), at));
    }
}

/// Off for test instances, which must stay visible while driven remotely.
pub fn set_auto_hide(enabled: bool) {
    AUTO_HIDE.store(enabled, Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Readout bounds are physical screen coordinates captured for this opening.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Anchor {
    #[default]
    Tray,
    TrayWithOverlay(Rect),
    Widget(Rect),
    Overlay(Rect),
}

/// Top-left corner for a `size` window: in the work-area corner next to the taskbar
/// (bottom-right unless the taskbar is on the top or left), `margin` from the edges.
pub fn place(monitor: Rect, work: Rect, size: (i32, i32), margin: i32) -> (i32, i32) {
    let taskbar_top = work.y > monitor.y;
    let taskbar_left = work.x > monitor.x;
    let x = if taskbar_left {
        work.x + margin
    } else {
        work.x + work.w - size.0 - margin
    };
    let y = if taskbar_top {
        work.y + margin
    } else {
        work.y + work.h - size.1 - margin
    };
    // Never past the top-left of the work area, even if the window is too big.
    (x.max(work.x), y.max(work.y))
}

// Both windows are topmost. Leave the readout clickable after opening or resizing the flyout.
fn beside_overlay(f: Rect, work: Rect, pill: Rect, gap: i32) -> (i32, i32) {
    let anchor = (f.x, f.y);
    if f.x + f.w <= pill.x || pill.x + pill.w <= f.x || f.y + f.h <= pill.y || pill.y + pill.h <= f.y {
        return anchor;
    }
    [
        (f.x, pill.y - gap - f.h),
        (pill.x - gap - f.w, f.y),
        (pill.x + pill.w + gap, f.y),
        (f.x, pill.y + pill.h + gap),
    ]
    .into_iter()
    .filter(|&(x, y)| x >= work.x && y >= work.y && x + f.w <= work.x + work.w && y + f.h <= work.y + work.h)
    .min_by_key(|&(x, y)| x.abs_diff(f.x) + y.abs_diff(f.y))
    .unwrap_or(anchor)
}

fn anchored_position(monitor: Rect, work: Rect, size: (i32, i32), gap: i32, anchor: Anchor) -> (i32, i32) {
    let (x, y) = place(monitor, work, size, gap);
    let fit = |pos: i32, start: i32, span: i32, length: i32| {
        let room = (span - length).max(0);
        let inset = gap.min(room / 2);
        pos.clamp(start + inset, start + room - inset)
    };
    match anchor {
        Anchor::Tray => (x, y),
        Anchor::TrayWithOverlay(pill) => beside_overlay(
            Rect {
                x,
                y,
                w: size.0,
                h: size.1,
            },
            work,
            pill,
            gap,
        ),
        Anchor::Overlay(pill) => {
            let x = fit(pill.x + (pill.w - size.0) / 2, work.x, work.w, size.0);
            let above = pill.y - gap - size.1;
            let below = pill.y + pill.h + gap;
            let preferred = if above >= work.y + gap { above } else { below };
            let y = fit(preferred, work.y, work.h, size.1);
            beside_overlay(
                Rect {
                    x,
                    y,
                    w: size.0,
                    h: size.1,
                },
                work,
                pill,
                gap,
            )
        }
        Anchor::Widget(widget) => {
            let centered = widget.x + (widget.w - size.0) / 2;
            // The embedded readout is horizontal. Use its actual edge, including an auto-hidden bar.
            let y = if widget.y + widget.h / 2 < work.y + work.h / 2 {
                widget.y + widget.h + gap
            } else {
                widget.y - size.1 - gap
            };
            (
                fit(centered, work.x, work.w, size.0),
                fit(y, work.y, work.h, size.1),
            )
        }
    }
}

fn select_monitor<T>(
    opening: bool,
    current: impl FnOnce() -> Option<T>,
    cursor: impl FnOnce() -> Option<T>,
) -> Option<T> {
    if opening {
        cursor().or_else(current)
    } else {
        current().or_else(cursor)
    }
}

#[test]
fn open_uses_cursor_and_content_resize_keeps_current_monitor() {
    assert_eq!(select_monitor(true, || Some(1), || Some(2)), Some(2));
    assert_eq!(select_monitor(false, || Some(1), || Some(2)), Some(1));
    assert_eq!(select_monitor(false, || None, || Some(2)), Some(2));
}

fn monitor_rects(window: &WebviewWindow, source: Option<Anchor>) -> Option<(Rect, Rect, f64)> {
    let monitor = select_monitor(
        source.is_some(),
        || window.current_monitor().ok().flatten(),
        || {
            if let Some(Anchor::Widget(r) | Anchor::Overlay(r)) = source {
                if let Ok(Some(monitor)) =
                    window.monitor_from_point((r.x + r.w / 2).into(), (r.y + r.h / 2).into())
                {
                    return Some(monitor);
                }
            }
            window
                .cursor_position()
                .ok()
                .and_then(|c| window.monitor_from_point(c.x, c.y).ok().flatten())
        },
    )
    .or_else(|| window.primary_monitor().ok().flatten())?;
    let (p, s, wa) = (monitor.position(), monitor.size(), monitor.work_area());
    Some((
        Rect {
            x: p.x,
            y: p.y,
            w: s.width as i32,
            h: s.height as i32,
        },
        Rect {
            x: wa.position.x,
            y: wa.position.y,
            w: wa.size.width as i32,
            h: wa.size.height as i32,
        },
        monitor.scale_factor(),
    ))
}

/// Largest window height that fits the work area with margins, in physical pixels.
pub fn max_height(window: &WebviewWindow) -> Option<u32> {
    let (_, work, scale) = monitor_rects(window, None)?;
    Some((work.h - 2 * (MARGIN * scale).round() as i32).max(0) as u32)
}

/// Re-anchor an already open flyout on its own monitor.
pub fn position(window: &WebviewWindow) {
    let anchor = OPENING.lock().unwrap_or_else(|e| e.into_inner()).anchor;
    if let Some(geometry) = monitor_rects(window, None) {
        position_on(window, geometry, anchor);
    }
}

fn position_with_recheck(
    geometry: (Rect, Rect, f64),
    expected: (i32, i32),
    anchor: Anchor,
    read_size: impl FnOnce() -> Option<(i32, i32)>,
    read_monitor: impl FnOnce() -> Option<(Rect, Rect, f64)>,
    mut apply: impl FnMut(i32, i32),
) {
    let mut place = |(monitor, work, scale): (Rect, Rect, f64), size| {
        let gap = (MARGIN * scale).round() as i32;
        let (x, y) = anchored_position(monitor, work, size, gap, anchor);
        apply(x, y);
    };
    place(geometry, expected);
    if let Some(actual) = read_size().filter(|s| *s != expected) {
        place(read_monitor().unwrap_or(geometry), actual);
    }
}

fn position_on(window: &WebviewWindow, geometry: (Rect, Rect, f64), anchor: Anchor) {
    let Ok(size) = window.outer_size() else { return };
    let scale = window.scale_factor().unwrap_or(geometry.2);
    let expected = size.to_logical::<f64>(scale).to_physical::<u32>(geometry.2);
    position_with_recheck(
        geometry,
        (expected.width as i32, expected.height as i32),
        anchor,
        || {
            window
                .outer_size()
                .ok()
                .map(|s| (s.width as i32, s.height as i32))
        },
        || monitor_rects(window, None),
        |x, y| {
            let _ = window.set_position(PhysicalPosition::new(x, y));
        },
    );
}

/// Show positioned and focused.
pub fn show(app: &AppHandle) {
    show_at(app, Anchor::Tray, false);
}

pub(crate) fn show_at(app: &AppHandle, source: Anchor, settings: bool) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let _ = app.run_on_main_thread(move || {
        show_window(&window, source);
        if settings {
            let _ = window.emit_to("main", "navigate", serde_json::json!({ "name": "settings" }));
        }
    });
}

fn show_window(window: &WebviewWindow, source: Anchor) {
    // Tray opens still leave any visible overlay clickable. Don't let its monitor select the tray's monitor.
    let anchor = match source {
        Anchor::Tray => crate::taskbar::overlay_bounds().map_or(Anchor::Tray, Anchor::TrayWithOverlay),
        anchor => anchor,
    };
    if window.is_minimized().unwrap_or(false) {
        let _ = window.unminimize();
    }
    if let Some(geometry) = monitor_rects(window, Some(source)) {
        // Move first so the client width reflects the destination monitor's DPI.
        position_on(window, geometry, anchor);
        let max_h = (geometry.1.h - 2 * (MARGIN * geometry.2).round() as i32).max(1) as u32;
        if crate::aspect::reclamp(max_h) {
            position_on(window, geometry, anchor);
        }
    }
    *crate::lock(&BLUR_HIDDEN_AT) = None;
    OPENING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .record(Instant::now(), anchor);
    let _ = window.show();
    let _ = window.set_focus();
}

pub fn hide(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}

/// Tray and widget clicks can come from different threads. Apply visibility changes on the UI queue.
pub fn toggle(app: &AppHandle, source: Anchor, on_shown: impl FnOnce() + Send + 'static) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let _ = app.run_on_main_thread(move || {
        let hidden = crate::lock(&BLUR_HIDDEN_AT).take();
        if window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(false) {
            let _ = window.hide();
        } else if !same_tray_click(source, hidden, Instant::now()) {
            show_window(&window, source);
            on_shown();
        }
    });
}

#[test]
fn a_timer_for_the_previous_opening_cannot_hide_a_reopened_flyout() {
    let now = Instant::now();
    let mut opening = Opening::default();
    opening.record(
        now,
        Anchor::Widget(Rect {
            x: 48,
            y: 720,
            w: 250,
            h: 48,
        }),
    );
    let previous = opening.generation;
    assert!(opening.can_hide(previous, true, false));
    opening.record(now, Anchor::Tray);
    assert_eq!(opening.anchor, Anchor::Tray);
    assert!(!opening.can_hide(previous, true, false));
    assert!(!opening.can_hide(opening.generation, true, true));
    assert!(!opening.can_hide(opening.generation, false, false));
    assert!(opening.can_hide(opening.generation, true, false));
}

/// WindowEvent::Focused(false) on the main window.
pub fn on_blur(window: &WebviewWindow) {
    if !auto_hide() {
        return;
    }
    let opening = *OPENING.lock().unwrap_or_else(|e| e.into_inner());
    // Focus is still settling right after the opening click (the taskbar can take it back).
    // Hiding on that blur would close the flyout the click just opened, so it is ignored.
    if opening.at.is_some_and(|t| t.elapsed() < SHOW_GRACE) {
        return;
    }
    let delay = BLUR_SETTLE;
    let app = window.app_handle().clone();
    let window = window.clone();
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        let _ = app.run_on_main_thread(move || {
            let current = *OPENING.lock().unwrap_or_else(|e| e.into_inner());
            let focused = window.is_focused().unwrap_or(true) || owns_foreground(&window);
            if auto_hide()
                && current.can_hide(opening.generation, window.is_visible().unwrap_or(false), focused)
                && window.hide().is_ok()
            {
                *crate::lock(&BLUR_HIDDEN_AT) = Some(Instant::now());
            }
        });
    });
}

/// True while one of the window's own popups (confirm()/alert(), a file dialog) is in front.
#[cfg(windows)]
fn owns_foreground(window: &WebviewWindow) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetAncestor, GetForegroundWindow, GA_ROOTOWNER};
    let Ok(hwnd) = window.hwnd() else { return false };
    let ours = hwnd.0 as isize;
    unsafe {
        let fg = GetForegroundWindow();
        !fg.is_null() && (fg as isize == ours || GetAncestor(fg, GA_ROOTOWNER) as isize == ours)
    }
}
#[cfg(not(windows))]
fn owns_foreground(_window: &WebviewWindow) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: Rect = Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    };

    #[test]
    fn left_widget_tray_widget_overlay_and_tray_icon_on_a_1366px_display() {
        let monitor = Rect {
            x: 0,
            y: 0,
            w: 1366,
            h: 768,
        };
        let work = Rect { h: 720, ..monitor };
        let widget = Rect {
            x: 48,
            y: 720,
            w: 250,
            h: 48,
        };
        let position = |anchor| anchored_position(monitor, work, (416, 329), 12, anchor);
        assert_eq!(position(Anchor::Widget(widget)), (12, 379));
        assert_eq!(position(Anchor::Widget(Rect { x: 1000, ..widget })), (917, 379));
        assert_eq!(
            position(Anchor::Overlay(Rect {
                x: 1223,
                y: 680,
                w: 135,
                h: 32
            })),
            (938, 339)
        );
        assert_eq!(position(Anchor::Tray), (938, 379));
        let moved = Rect {
            x: 150,
            y: 49,
            w: 135,
            h: 32,
        };
        assert_eq!(position(Anchor::Overlay(moved)), (12, 93));
        assert_eq!(position(Anchor::TrayWithOverlay(moved)), (938, 379));
        // A revealed auto-hide bar can overlap the work area.
        assert_eq!(
            anchored_position(monitor, monitor, (416, 329), 12, Anchor::Widget(widget)),
            (12, 379)
        );

        let mut opening = Opening::default();
        opening.record(Instant::now(), Anchor::Widget(widget));
        assert_eq!(
            anchored_position(monitor, work, (416, 410), 12, opening.anchor),
            (12, 298)
        );
        opening.record(Instant::now(), Anchor::Widget(Rect { x: 1400, ..widget }));
        assert_eq!(position(opening.anchor), (938, 379));
        assert_eq!(
            anchored_position(monitor, work, (1500, 900), 12, opening.anchor),
            (0, 0)
        );
    }

    #[test]
    fn widget_uses_physical_work_area_and_scaled_gap_on_a_secondary_monitor() {
        let monitor = Rect {
            x: -2049,
            y: -90,
            w: 2049,
            h: 1152,
        };
        let work = Rect { h: 1080, ..monitor };
        let widget = Rect {
            x: -1977,
            y: 990,
            w: 375,
            h: 72,
        };
        let gap = (MARGIN * 1.5).round() as i32;
        assert_eq!(
            anchored_position(monitor, work, (624, 494), gap, Anchor::Widget(widget)),
            (-2031, 478)
        );
        let top = Rect { y: -18, ..work };
        assert_eq!(
            anchored_position(
                monitor,
                top,
                (624, 494),
                gap,
                Anchor::Widget(Rect { y: -90, ..widget })
            ),
            (-2031, 0)
        );
    }

    #[test]
    fn an_open_flyout_keeps_the_overlay_clickable() {
        let work = Rect {
            x: 0,
            y: 0,
            w: 1366,
            h: 720,
        };
        let f = Rect {
            x: 954,
            y: 148,
            w: 400,
            h: 560,
        };
        let pill = Rect {
            x: 1223,
            y: 680,
            w: 135,
            h: 32,
        };
        assert_eq!(beside_overlay(f, work, pill, 12), (954, 108));
        let tall = Rect { y: 12, h: 696, ..f };
        assert_eq!(beside_overlay(tall, work, pill, 12), (811, 12));
        assert_eq!(beside_overlay(f, work, Rect { x: -140, ..pill }, 12), (954, 148));
    }

    #[test]
    fn bottom_taskbar_puts_it_bottom_right_above_the_taskbar() {
        let work = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1040,
        };
        assert_eq!(
            place(MON, work, (400, 600), 12),
            (1920 - 400 - 12, 1040 - 600 - 12)
        );
    }

    #[test]
    fn side_and_top_taskbars() {
        let top = Rect {
            x: 0,
            y: 40,
            w: 1920,
            h: 1040,
        };
        assert_eq!(place(MON, top, (400, 600), 12), (1508, 52));
        let left = Rect {
            x: 60,
            y: 0,
            w: 1860,
            h: 1080,
        };
        assert_eq!(place(MON, left, (400, 600), 12), (72, 468));
        let right = Rect {
            x: 0,
            y: 0,
            w: 1860,
            h: 1080,
        };
        assert_eq!(place(MON, right, (400, 600), 12), (1448, 468));
    }

    #[test]
    fn second_monitor_and_oversized_window() {
        let mon = Rect {
            x: -1280,
            y: 0,
            w: 1280,
            h: 1024,
        };
        let work = Rect {
            x: -1280,
            y: 0,
            w: 1280,
            h: 984,
        };
        assert_eq!(place(mon, work, (400, 600), 12), (-412, 372));
        assert_eq!(place(mon, work, (400, 2000), 12), (-412, 0));
    }

    #[test]
    fn mixed_dpi_move_repositions_once_when_outer_size_changes() {
        let mon = Rect {
            x: 1920,
            y: 0,
            w: 2560,
            h: 1440,
        };
        let work = Rect {
            x: 1920,
            y: 0,
            w: 2560,
            h: 1380,
        };
        let mut applied = Vec::new();
        position_with_recheck(
            (mon, work, 1.5),
            (400, 600),
            Anchor::Tray,
            || Some((600, 900)),
            || Some((mon, work, 1.5)),
            |x, y| applied.push((x, y)),
        );
        // First move uses the pre-DPICHANGED size (400x600); second uses the 150%-scaled 600x900 size.
        assert_eq!(
            applied,
            vec![
                (1920 + 2560 - 400 - 18, 1380 - 600 - 18),
                (1920 + 2560 - 600 - 18, 1380 - 900 - 18)
            ]
        );

        let mut applied_same = Vec::new();
        position_with_recheck(
            (mon, work, 1.0),
            (400, 600),
            Anchor::Tray,
            || Some((400, 600)),
            || panic!("unchanged size"),
            |x, y| applied_same.push((x, y)),
        );
        assert_eq!(applied_same.len(), 1);
    }
}

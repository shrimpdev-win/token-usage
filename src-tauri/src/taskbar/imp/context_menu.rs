use super::*;
use crate::{
    flyout::Anchor,
    i18n::{Locale, Text},
};

type Action = Box<dyn Fn(&'static str, Anchor) + Send + Sync>;
static ACTION: OnceLock<Action> = OnceLock::new();
static GENERATION: AtomicU32 = AtomicU32::new(0);

pub(crate) fn on_context_action(action: impl Fn(&'static str, Anchor) + Send + Sync + 'static) {
    let _ = ACTION.set(Box::new(action));
}

#[derive(Clone, Copy)]
struct Source {
    hwnd: isize,
    overlay: bool,
    mode: Mode,
    locale: Locale,
    generation: u32,
}

impl Source {
    fn current(&self) -> bool {
        self.generation == GENERATION.load(Ordering::Acquire)
            && !STOPPED.load(Ordering::Acquire)
            && self.mode == *crate::lock(&MODE)
            && self.locale == crate::i18n::current()
            && self.hwnd
                == if self.overlay {
                    overlay::hwnd() as isize
                } else {
                    hwnd() as isize
                }
            && unsafe { visible_readout(self.hwnd as HWND) }
    }
}

thread_local! { static TRACKING: std::cell::Cell<Option<Source>> = const { std::cell::Cell::new(None) }; }

unsafe extern "system" fn check_source(_: HWND, _: u32, _: usize, _: u32) {
    if !TRACKING.get().is_some_and(|source| source.current()) {
        EndMenu();
    }
}

struct Popup(HMENU);
impl Popup {
    unsafe fn new() -> Option<Self> {
        let handle = CreatePopupMenu();
        if handle.is_null() {
            None
        } else {
            Some(Self(handle))
        }
    }

    unsafe fn item(&self, id: usize, text: &str, flags: u32) -> Option<()> {
        (AppendMenuW(self.0, flags, id, wide(text).as_ptr()) != 0).then_some(())
    }
}
impl Drop for Popup {
    fn drop(&mut self) {
        unsafe {
            DestroyMenu(self.0);
        }
    }
}

// TrackPopupMenu runs a nested message loop. Give it a separate thread and owner so it
// cannot consume the readout thread's posted layout, drag or shutdown messages.
pub(super) fn open(h: HWND, overlay: bool, message: u32, coordinates: LPARAM) {
    let Some(bounds) = screen_bounds(h) else { return };
    let mut point = POINT {
        x: coordinates as i16 as i32,
        y: (coordinates >> 16) as i16 as i32,
    };
    if message == WM_RBUTTONUP {
        if unsafe { ClientToScreen(h, &mut point) } == 0 {
            return;
        }
    } else if coordinates == -1 {
        point = POINT {
            x: bounds.x + bounds.w / 2,
            y: bounds.y + bounds.h / 2,
        };
    }
    let source = Source {
        hwnd: h as isize,
        overlay,
        mode: *crate::lock(&MODE),
        locale: crate::i18n::current(),
        generation: GENERATION.fetch_add(1, Ordering::AcqRel).wrapping_add(1),
    };
    std::thread::spawn(move || {
        let Some(id) = (unsafe { choose(source, point) }) else {
            return;
        };
        if source.current() {
            let bounds = screen_bounds(source.hwnd as HWND).unwrap_or(bounds);
            let anchor = if overlay {
                Anchor::Overlay(bounds)
            } else {
                Anchor::Widget(bounds)
            };
            if let Some(action) = ACTION.get() {
                action(id, anchor);
            }
        }
    });
}

unsafe fn choose(source: Source, point: POINT) -> Option<&'static str> {
    let menu = Popup::new()?;
    let modes = Popup::new()?;
    for (i, mode) in Mode::ALL.into_iter().enumerate() {
        modes.item(
            10 + i,
            mode.label().at(source.locale),
            if mode == source.mode {
                MF_CHECKED
            } else {
                MF_STRING
            },
        )?;
    }
    menu.item(1, Text::Open.at(source.locale), MF_STRING)?;
    menu.item(2, Text::Refresh.at(source.locale), MF_STRING)?;
    menu.item(modes.0 as usize, Text::ReadoutMenu.at(source.locale), MF_POPUP)?;
    std::mem::forget(modes); // The top-level HMENU now owns and destroys its submenu.
    if source.overlay {
        menu.item(3, Text::ResetOverlayPosition.at(source.locale), MF_STRING)?;
    }
    menu.item(4, Text::SettingsMenu.at(source.locale), MF_STRING)?;
    const PERIODS: [(&str, Text); 7] = [
        ("interval-0", Text::ManualInterval),
        ("interval-60", Text::OneMinute),
        ("interval-120", Text::TwoMinutes),
        ("interval-300", Text::FiveMinutes),
        ("interval-900", Text::FifteenMinutes),
        ("interval-1800", Text::ThirtyMinutes),
        ("interval-3600", Text::OneHour),
    ];
    let periods = Popup::new()?;
    for (index, (_, label)) in PERIODS.iter().enumerate() {
        periods.item(20 + index, label.at(source.locale), MF_STRING)?;
    }
    menu.item(0, "", MF_SEPARATOR)?;
    menu.item(
        periods.0 as usize,
        Text::RefreshInterval.at(source.locale),
        MF_POPUP,
    )?;
    std::mem::forget(periods);
    menu.item(5, Text::Quit.at(source.locale), MF_STRING)?;
    if !source.current() {
        return None;
    }
    let owner = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        windows_sys::core::w!("STATIC"),
        null(),
        WS_POPUP,
        point.x,
        point.y,
        0,
        0,
        null_mut(),
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if owner.is_null() {
        return None;
    }
    ShowWindow(owner, SW_SHOWNOACTIVATE);
    SetForegroundWindow(owner);
    TRACKING.set(Some(source));
    let timer = SetTimer(owner, 1, 250, Some(check_source));
    let id = if timer != 0 {
        let chosen = TrackPopupMenu(
            menu.0,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            owner,
            null(),
        );
        KillTimer(owner, timer);
        chosen
    } else {
        0
    };
    TRACKING.set(None);
    DestroyWindow(owner);
    match id {
        1 => Some("open"),
        2 => Some("refresh"),
        3 if source.overlay => Some("reset-position"),
        4 => Some("settings"),
        5 => Some("quit"),
        20..=26 => Some(PERIODS[(id - 20) as usize].0),
        10..=12 => Some(Mode::ALL[(id - 10) as usize].menu_id()),
        _ => None,
    }
}

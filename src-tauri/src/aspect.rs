// Keeps the main window at the page's aspect ratio while the user drags its edges.
//
// The page scales with the window width (src/lib/use-fit.ts); its height follows. Fixing
// the height after a drag makes the window jump, so instead the drag itself is constrained:
// WM_SIZING rewrites the proposed rectangle before Windows applies it.

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    };

    /// Client height ÷ client width. 0 = not set yet (free resizing).
    static ASPECT: AtomicU64 = AtomicU64::new(0);
    /// Largest client height allowed (screen work area), in physical pixels; 0 = none.
    static MAX_HEIGHT: AtomicU64 = AtomicU64::new(0);
    static HWND_MAIN: AtomicIsize = AtomicIsize::new(0);

    static WAKE: std::sync::OnceLock<std::sync::mpsc::Sender<crate::PollWake>> = std::sync::OnceLock::new();

    fn aspect() -> f64 {
        f64::from_bits(ASPECT.load(Ordering::Relaxed))
    }

    /// Non-client size (frame + title bar) of `h`.
    unsafe fn chrome(h: HWND) -> Option<(i32, i32)> {
        let (mut w, mut c): (RECT, RECT) = (std::mem::zeroed(), std::mem::zeroed());
        if GetWindowRect(h, &mut w) == 0 || GetClientRect(h, &mut c) == 0 {
            return None;
        }
        let client_w = c.right - c.left;
        if client_w <= 0 {
            return None;
        }
        Some((
            (w.right - w.left) - client_w,
            (w.bottom - w.top) - (c.bottom - c.top),
        ))
    }

    unsafe extern "system" fn subclass(
        h: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        id: usize,
        _data: usize,
    ) -> LRESULT {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if msg == WM_POWERBROADCAST && wp as u32 == PBT_APMRESUMEAUTOMATIC {
                if let Some(wake) = WAKE.get() {
                    let _ = wake.send(crate::PollWake::Resume);
                }
            }
            if msg == WM_NCDESTROY {
                let _ = RemoveWindowSubclass(h, Some(subclass), id);
                HWND_MAIN.store(0, Ordering::Release);
                return DefSubclassProc(h, msg, wp, lp);
            }
            if msg == WM_SIZING && aspect() > 0.0 && lp != 0 {
                let Some((cw, ch)) = chrome(h) else {
                    return DefSubclassProc(h, msg, wp, lp);
                };
                let r = &mut *(lp as *mut RECT);
                let ratio = aspect();
                let max_h = MAX_HEIGHT.load(Ordering::Relaxed).min(i32::MAX as u64) as i32;
                let edge = wp as u32;
                // Dragging the top or bottom edge alone: the height leads, the width follows.
                let height_leads = edge == WMSZ_TOP || edge == WMSZ_BOTTOM;
                let mut client_w = r.right - r.left - cw;
                let mut client_h = r.bottom - r.top - ch;
                if height_leads {
                    client_w = (client_h as f64 / ratio).round() as i32;
                } else {
                    client_h = (client_w as f64 * ratio).round() as i32;
                }
                if max_h > 0 && client_h > max_h {
                    client_h = max_h;
                    client_w = (client_h as f64 / ratio).round() as i32;
                }
                // Keep the edge the user is not dragging where it is.
                if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
                    r.left = r.right - (client_w + cw);
                } else {
                    r.right = r.left + client_w + cw;
                }
                if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
                    r.top = r.bottom - (client_h + ch);
                } else {
                    r.bottom = r.top + client_h + ch;
                }
                return 1;
            }
            DefSubclassProc(h, msg, wp, lp)
        }))
        .unwrap_or_else(|_| DefSubclassProc(h, msg, wp, lp))
    }

    pub(crate) fn attach(hwnd: isize, wake: std::sync::mpsc::Sender<crate::PollWake>) {
        let _ = WAKE.set(wake);
        if hwnd == 0 {
            return;
        }
        if unsafe { SetWindowSubclass(hwnd as HWND, Some(subclass), 1, 0) } != 0 {
            HWND_MAIN.store(hwnd, Ordering::Release);
        }
    }

    pub fn reclamp(max_client_height: u32) -> bool {
        let mut ratio = aspect();
        if ratio == 0.0 {
            // The first opening can precede the webview's first content measurement.
            let h = HWND_MAIN.load(Ordering::Acquire) as HWND;
            let mut client: RECT = unsafe { std::mem::zeroed() };
            if h.is_null() || unsafe { GetClientRect(h, &mut client) } == 0 || client.right <= 0 {
                return false;
            }
            ratio = f64::from(client.bottom) / f64::from(client.right);
        }
        set(ratio, max_client_height)
    }

    /// New page proportions (content grew or shrank): store them and resize the window's
    /// height to match its current width at once. The width never changes here (the flyout
    /// has a fixed width); past `max_client_height` the height is capped and the page scrolls.
    /// Returns true when the window was resized. Works without a sizing frame: SetWindowPos
    /// ignores WS_THICKFRAME, and WM_SIZING simply never arrives for a non-resizable window.
    pub fn set(ratio: f64, max_client_height: u32) -> bool {
        if !(ratio.is_finite() && ratio > 0.1 && ratio < 10.0) {
            return false;
        }
        let clamped_max = max_client_height.min(i32::MAX as u32);
        ASPECT.store(ratio.to_bits(), Ordering::Relaxed);
        MAX_HEIGHT.store(clamped_max as u64, Ordering::Relaxed);
        let h = HWND_MAIN.load(Ordering::Acquire) as HWND;
        if h.is_null() {
            return false;
        }
        unsafe {
            let Some((cw, ch)) = chrome(h) else {
                return false;
            };
            let mut c: RECT = std::mem::zeroed();
            if GetClientRect(h, &mut c) == 0 {
                return false;
            }
            let client_w = c.right - c.left;
            if client_w <= 0 {
                return false;
            }
            let client_h = super::client_height(client_w, ratio, clamped_max);
            if (c.bottom - c.top - client_h).abs() > 1 {
                return SetWindowPos(
                    h,
                    std::ptr::null_mut(),
                    0,
                    0,
                    client_w + cw,
                    client_h + ch,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                ) != 0;
            }
            false
        }
    }
}

/// Client height for `client_w` at `ratio`, capped at `max` (0 = no cap).
pub fn client_height(client_w: i32, ratio: f64, max: u32) -> i32 {
    let h = (client_w as f64 * ratio).round().clamp(0.0, i32::MAX as f64) as i32;
    if max > 0 {
        h.min(max.min(i32::MAX as u32) as i32)
    } else {
        h
    }
}

#[cfg(windows)]
pub(crate) use imp::attach;
#[cfg(windows)]
pub use imp::{reclamp, set};
#[cfg(not(windows))]
pub(crate) fn attach(_hwnd: isize, _wake: std::sync::mpsc::Sender<crate::PollWake>) {}
#[cfg(not(windows))]
pub fn set(_ratio: f64, _max_client_height: u32) -> bool {
    false
}

#[cfg(not(windows))]
pub fn reclamp(_max_client_height: u32) -> bool {
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn height_follows_width_and_is_capped_without_touching_width() {
        assert_eq!(super::client_height(400, 1.5, 0), 600);
        assert_eq!(super::client_height(400, 1.5, 500), 500);
        assert_eq!(super::client_height(400, 0.5, 500), 200);
    }

    #[test]
    fn large_max_height_clamps_without_negative_sign_wrap() {
        assert_eq!(super::client_height(400, 1.5, u32::MAX), 600);
        assert_eq!(super::client_height(400, 1.5, i32::MAX as u32 + 1), 600);
    }
}

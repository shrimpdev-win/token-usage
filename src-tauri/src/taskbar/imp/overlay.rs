use super::*;
use std::cell::Cell;

const HEIGHT: i32 = 34;
const MARGIN: i32 = 8;
pub(super) static OPACITY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(100);
pub(super) static RESET_POSITION: AtomicBool = AtomicBool::new(false);
static WINDOW: AtomicIsize = AtomicIsize::new(0);
type SavePosition = Box<dyn Fn(Position) + Send + Sync>;
pub(super) static ON_MOVE: OnceLock<SavePosition> = OnceLock::new();

#[derive(Clone, Copy)]
struct Drag {
    pointer: Position,
    origin: Position,
    moved: bool,
}

thread_local! {
    pub(super) static POSITION: Cell<Option<Position>> = const { Cell::new(None) };
    static DRAG: Cell<Option<Drag>> = const { Cell::new(None) };
}

unsafe fn cancel_drag() {
    if DRAG.take().is_some() && GetCapture() == hwnd() {
        ReleaseCapture();
    }
}

pub(super) unsafe fn apply_position_reset() {
    if RESET_POSITION.swap(false, Ordering::AcqRel) {
        cancel_drag();
        POSITION.set(None);
    }
}

pub(super) fn hwnd() -> HWND {
    WINDOW.load(Ordering::Relaxed) as HWND
}

pub(super) static MONITOR: Mutex<Option<usize>> = Mutex::new(None);

unsafe extern "system" fn enumerate(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
    let entries = &mut *(data as *mut Vec<(HMONITOR, MONITORINFOEXW)>);
    let mut info: MONITORINFOEXW = std::mem::zeroed();
    info.monitorInfo.cbSize = std::mem::size_of_val(&info) as u32;
    if GetMonitorInfoW(h, &mut info.monitorInfo) != 0 {
        entries.push((h, info));
    }
    1
}

fn monitors() -> Vec<(HMONITOR, MONITORINFOEXW)> {
    let mut entries: Vec<(HMONITOR, MONITORINFOEXW)> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(enumerate),
            &mut entries as *mut _ as LPARAM,
        );
    }
    entries.sort_by_key(|(_, info)| {
        (
            info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY == 0,
            info.szDevice,
        )
    });
    entries
}

pub(super) fn list_monitors() -> Vec<crate::taskbar::MonitorInfo> {
    monitors()
        .into_iter()
        .enumerate()
        .map(|(index, (_, info))| {
            let len = info
                .szDevice
                .iter()
                .position(|&ch| ch == 0)
                .unwrap_or(info.szDevice.len());
            crate::taskbar::MonitorInfo {
                index,
                name: String::from_utf16_lossy(&info.szDevice[..len]),
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            }
        })
        .collect()
}

unsafe fn monitor_info(point: Option<Position>) -> Option<MONITORINFO> {
    if let Some(index) = *crate::lock(&MONITOR) {
        if let Some((_, info)) = monitors().into_iter().nth(index) {
            return Some(info.monitorInfo);
        }
    }
    let p = point.unwrap_or(Position { x: 0, y: 0 });
    let monitor = MonitorFromPoint(POINT { x: p.x, y: p.y }, MONITOR_DEFAULTTONEAREST);
    let mut info: MONITORINFO = std::mem::zeroed();
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    (GetMonitorInfoW(monitor, &mut info) != 0).then_some(info)
}

fn fullscreen_client_covers(
    style: u32,
    shell_fullscreen: bool,
    origin: POINT,
    client: RECT,
    bounds: RECT,
) -> bool {
    style & WS_CAPTION == 0
        && (style & WS_MAXIMIZE == 0 || shell_fullscreen)
        && origin.x <= bounds.left
        && origin.y <= bounds.top
        && origin.x.saturating_add(client.right) >= bounds.right
        && origin.y.saturating_add(client.bottom) >= bounds.bottom
}

#[test]
fn fullscreen_is_measured_on_each_monitor() {
    let left = RECT {
        left: -1920,
        top: 0,
        right: 0,
        bottom: 1080,
    };
    let right = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    let origin = POINT { x: -1920, y: 0 };
    let span = RECT {
        left: 0,
        top: 0,
        right: 3840,
        bottom: 1080,
    };
    for bounds in [left, right] {
        assert!(fullscreen_client_covers(WS_POPUP, false, origin, span, bounds));
        assert!(!fullscreen_client_covers(
            WS_CAPTION | WS_MAXIMIZE,
            true,
            origin,
            right,
            bounds
        ));
    }
    assert!(fullscreen_client_covers(WS_POPUP, false, origin, right, left));
    assert!(!fullscreen_client_covers(WS_POPUP, false, origin, right, right));
}

unsafe fn fullscreen_on(bounds: RECT) -> bool {
    let fg = GetForegroundWindow();
    if fg.is_null() || fg == GetShellWindow() {
        return false;
    }
    let mut class = [0u16; 64];
    let len = GetClassNameW(fg, class.as_mut_ptr(), class.len() as i32);
    if matches!(
        String::from_utf16_lossy(&class[..len as usize]).as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    ) {
        return false;
    }
    use windows_sys::Win32::UI::Shell::{
        SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
    };
    let mut state = 0;
    let reported = SHQueryUserNotificationState(&mut state) >= 0;
    let style = GetWindowLongW(fg, GWL_STYLE) as u32;
    let shell_fullscreen = reported
        && matches!(
            state,
            QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE
        );
    let mut client: RECT = std::mem::zeroed();
    let mut origin = POINT { x: 0, y: 0 };
    GetClientRect(fg, &mut client) != 0
        && ClientToScreen(fg, &mut origin) != 0
        && fullscreen_client_covers(style, shell_fullscreen, origin, client, bounds)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Sample {
    work: [i32; 4],
    fullscreen: bool,
    dpi: u32,
    actual: Option<crate::flyout::Rect>,
    style: u32,
}

fn interactive_style(style: u32) -> bool {
    style & (WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_LAYERED) == (WS_EX_TOPMOST | WS_EX_LAYERED)
}

impl Sample {
    pub(super) fn interactive(self) -> bool {
        self.actual.is_some_and(|r| r.w > 0 && r.h > 0) && interactive_style(self.style)
    }
}

pub(super) unsafe fn sample() -> Option<Sample> {
    let info = monitor_info(POSITION.get())?;
    let r = info.rcWork;
    let h = hwnd();
    Some(Sample {
        work: [r.left, r.top, r.right, r.bottom],
        fullscreen: fullscreen_on(info.rcMonitor),
        dpi: window_dpi(h),
        actual: screen_bounds(h),
        style: GetWindowLongW(h, GWL_EXSTYLE) as u32,
    })
}

unsafe fn create(work: RECT) -> HWND {
    let name = wide("TokenUsageOverlayReadout");
    let instance = GetModuleHandleW(null());
    let mut wc: WNDCLASSW = std::mem::zeroed();
    wc.lpfnWndProc = Some(proc);
    wc.hInstance = instance;
    wc.lpszClassName = name.as_ptr();
    wc.hCursor = LoadCursorW(null_mut(), IDC_HAND);
    RegisterClassW(&wc);
    let h = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
        name.as_ptr(),
        wide("Token Usage").as_ptr(),
        WS_POPUP,
        work.left,
        work.top,
        1,
        1,
        null_mut(),
        null_mut(),
        instance,
        null(),
    );
    WINDOW.store(h as isize, Ordering::Relaxed);
    h
}

pub(super) unsafe fn hide() {
    cancel_drag();
    let h = hwnd();
    if !h.is_null() && IsWindowVisible(h) != 0 {
        ShowWindow(h, SW_HIDE);
    }
}

// Rasterize the shell before applying opacity to its premultiplied colors and edge coverage.
fn capsule(width: u32, height: u32, dpi: u32, palette: Palette, opacity: u8) -> Option<tiny_skia::Pixmap> {
    use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};
    let mut pixels = Pixmap::new(width, height)?;
    let (w, h) = (width as f32, height as f32);
    for (inset, [r, g, b]) in [(0.0, palette.border), (scale_dpi(dpi, 1) as f32, palette.surface)] {
        let radius = (scale_dpi(dpi, 11) as f32).min(h / 2.0).min(w / 2.0) - inset;
        if radius <= 0.0 {
            continue;
        }
        let (left, right, top, bottom) = (inset, w - inset, inset, h - inset);
        let k = 0.552_284_8 * radius;
        let (x1, x2) = (left + radius, right - radius);
        let (y1, y2) = (top + radius, bottom - radius);
        let mut path = PathBuilder::new();
        path.move_to(x1, top);
        path.line_to(x2, top);
        path.cubic_to(x2 + k, top, right, y1 - k, right, y1);
        path.line_to(right, y2);
        path.cubic_to(right, y2 + k, x2 + k, bottom, x2, bottom);
        path.line_to(x1, bottom);
        path.cubic_to(x1 - k, bottom, left, y2 + k, left, y2);
        path.line_to(left, y1);
        path.cubic_to(left, y1 - k, x1 - k, top, x1, top);
        path.close();
        let mut paint = Paint::default();
        paint.set_color_rgba8(r, g, b, 255);
        pixels.fill_path(
            &path.finish()?,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    // Scale every premultiplied channel, including coverage at the antialiased edge.
    for byte in pixels.data_mut() {
        *byte = ((u16::from(*byte) * u16::from(opacity) + 50) / 100) as u8;
    }
    Some(pixels)
}

fn over(dst: &mut [u8], [r, g, b]: [u8; 3], alpha: u8) {
    let a = u32::from(alpha);
    for (channel, src) in dst.iter_mut().zip([b, g, r, 255]) {
        *channel = ((u32::from(src) * a + u32::from(*channel) * (255 - a) + 127) / 255) as u8;
    }
}

fn swatch([r, g, b]: [u8; 3], opacity: u8) -> [u8; 4] {
    [b, g, r, 255].map(|v| ((u16::from(v) * u16::from(opacity) + 50) / 100) as u8)
}

struct Canvas<'a> {
    bits: &'a mut [u8],
    size: SIZE,
}

impl Canvas<'_> {
    fn rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: [u8; 4]) {
        let start = x.clamp(0, self.size.cx);
        let end = (x + width).clamp(0, self.size.cx);
        for row in y.max(0)..(y + height).min(self.size.cy) {
            let offset = row * self.size.cx;
            let line = &mut self.bits[((offset + start) * 4) as usize..((offset + end) * 4) as usize];
            for pixel in line.as_chunks_mut::<4>().0 {
                *pixel = color;
            }
        }
    }
}

struct SlotStyle {
    label: [u8; 3],
    track: [u8; 3],
    fill: [u8; 3],
    fraction: f64,
    dashed: bool,
}

impl SlotStyle {
    fn new(item: &Item, palette: Palette, used: bool, thresholds: (u8, u8)) -> Self {
        use crate::monitor::Level;
        let stale = item.freshness == "stale";
        let expired = item.freshness == "expired";
        let level = item
            .remaining
            .map(|r| crate::monitor::level_with(r, thresholds.0.into(), thresholds.1.into()));
        let label = if expired || item.has_error {
            palette.warn
        } else if stale {
            palette.muted
        } else if level == Some(Level::Critical) {
            palette.critical
        } else {
            palette.ink
        };
        let fill = if stale {
            palette.muted
        } else {
            match level {
                Some(Level::Critical) => palette.critical_fill,
                Some(Level::Warn) => palette.warn_fill,
                _ => palette.good,
            }
        };
        let fraction = item.remaining.filter(|_| !expired).map_or(0.0, |r| {
            let percent = if used { 100.0 - r } else { r };
            (percent / 100.0).clamp(0.0, 1.0)
        });
        Self {
            label,
            track: palette.track,
            fill,
            fraction,
            dashed: stale,
        }
    }

    fn bar(&self, canvas: &mut Canvas, slot: &Slot, y: i32, height: i32, dpi: u32) {
        canvas.rect(slot.stack_x, y, slot.stack_width, height, swatch(self.track, 100));
        if self.fraction <= 0.0 {
            return;
        }
        let width = ((f64::from(slot.stack_width) * self.fraction).round() as i32).max(1);
        let fill = swatch(self.fill, 100);
        if self.dashed {
            let dash = scale_dpi(dpi, 2);
            for dx in (0..width).step_by((2 * dash) as usize) {
                canvas.rect(slot.stack_x + dx, y, dash.min(width - dx), height, fill);
            }
        } else {
            canvas.rect(slot.stack_x, y, width, height, fill);
        }
    }
}

unsafe fn compose(
    source: HWND,
    dc: HDC,
    bits: &mut [u8],
    size: SIZE,
    floating: bool,
    palette: Palette,
) -> Option<()> {
    let items = crate::lock(&ITEMS).clone();
    let compact = !floating && COMPACT.load(Ordering::Relaxed);
    let used = used_mode();
    let slots = columns(source, &items, compact, used)?;
    let _font = SelectedObject::select(dc, font(source))?;
    let mut metrics = std::mem::zeroed();
    if GetTextMetricsW(dc, &mut metrics) == 0 {
        return None;
    }
    let dpi = window_dpi(source);
    let px = |n| scale_dpi(dpi, n);
    let bar_height = px(if floating { 3 } else { 2 }).max(2);
    let gap = px(2);
    let top = (size.cy - metrics.tmHeight - gap - bar_height) / 2;
    SetBkMode(dc, TRANSPARENT as i32);
    // Match GDI's grayscale coverage to the real background. Reusing a
    // white-on-black mask on a light surface makes small numbers look bold.
    let background = if palette.light { 255 } else { 0 };
    SetTextColor(dc, if palette.light { 0 } else { 0x00ff_ffff });
    bits.fill(background);
    for slot in slots.iter() {
        if TextOutW(
            dc,
            slot.text_x,
            top,
            slot.text.as_ptr(),
            (slot.text.len() - 1) as i32,
        ) == 0
        {
            return None;
        }
    }
    GdiFlush();
    // GDI supplies grayscale glyph coverage. Apply it after composing the capsule background.
    let mask: Vec<u8> = bits
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| p[0].abs_diff(background))
        .collect();
    let opacity = palette.opacity(floating, OPACITY.load(Ordering::Acquire));
    // A color-keyed layered child passes every uncovered pixel through to Explorer.
    // Fill the entire pill so the gaps between icons, values and bars are clickable.
    let body_height = size.cy.min(px(HEIGHT));
    let bg = capsule(size.cx as u32, body_height as u32, dpi, palette, opacity)?;
    let offset = ((size.cy - body_height) / 2 * size.cx * 4) as usize;
    bits.fill(0);
    for (dst, src) in bits[offset..]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(bg.data().as_chunks::<4>().0)
    {
        *dst = [src[2], src[1], src[0], src[3]];
    }
    let mut canvas = Canvas { bits, size };
    let divider = swatch(palette.border, opacity);
    let thresholds = *crate::lock(&super::super::ALERT_THRESHOLDS);
    for (index, (item, slot)) in items.iter().zip(slots.iter()).enumerate() {
        if index > 0 {
            canvas.rect(slot.left, (size.cy - px(14)) / 2, px(1), px(14), divider);
        }
        let style = SlotStyle::new(item, palette, used, thresholds);
        style.bar(&mut canvas, slot, top + metrics.tmHeight + gap, bar_height, dpi);
        for y in top.max(0)..(top + metrics.tmHeight).min(size.cy) {
            for x in slot.stack_x..(slot.stack_x + slot.stack_width).min(size.cx) {
                let i = (y * size.cx + x) as usize;
                if mask[i] > 0 {
                    over(&mut canvas.bits[i * 4..i * 4 + 4], style.label, mask[i]);
                }
            }
        }
        let icon = slot.icon_size;
        for (i, [r, g, b, a]) in icon_pixels(item.provider, icon, palette.light)
            .iter()
            .copied()
            .enumerate()
        {
            let x = slot.icon_x + i as i32 % icon;
            let y = (size.cy - icon) / 2 + i as i32 / icon;
            if (0..size.cx).contains(&x) && (0..size.cy).contains(&y) {
                let offset = ((y * size.cx + x) * 4) as usize;
                over(&mut canvas.bits[offset..offset + 4], palette.icon([r, g, b]), a);
            }
        }
    }
    Some(())
}

pub(super) unsafe fn render_frame(
    source: HWND,
    reference: HDC,
    size: SIZE,
    floating: bool,
    palette: Palette,
    display: impl FnOnce(HDC, &mut [u8]) -> bool,
) -> bool {
    if size.cx <= 0 || size.cy <= 0 {
        return false;
    }
    let mut info: BITMAPINFO = std::mem::zeroed();
    info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = size.cx;
    info.bmiHeader.biHeight = -size.cy;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;
    let mut bits = null_mut();
    let dib = CreateDIBSection(reference, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if dib.is_null() {
        return false;
    }
    let dc = CreateCompatibleDC(reference);
    let mut ok = false;
    if let Some(_selected) = SelectedObject::select(dc, dib) {
        if !bits.is_null() {
            let pixels =
                std::slice::from_raw_parts_mut(bits.cast::<u8>(), size.cx as usize * size.cy as usize * 4);
            ok = compose(source, dc, pixels, size, floating, palette).is_some() && display(dc, pixels);
        }
    }
    if !dc.is_null() {
        DeleteDC(dc);
    }
    DeleteObject(dib);
    ok
}

unsafe fn present(h: HWND, position: POINT, size: SIZE) -> bool {
    let Some(screen) = WindowDc::get(null_mut()) else {
        return false;
    };
    let light = crate::lock(&THEME_OVERRIDE).unwrap_or_else(|| LIGHT_THEME.load(Ordering::Relaxed));
    render_frame(h, screen.dc, size, true, Palette::current(light), |dc, _| {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            h,
            screen.dc,
            &position,
            &size,
            dc,
            &POINT { x: 0, y: 0 },
            0,
            &blend,
            ULW_ALPHA,
        ) != 0
    })
}

pub(super) unsafe fn show(dirty: bool) -> (bool, bool) {
    let saved = POSITION.get();
    let Some(info) = monitor_info(saved) else {
        hide();
        return (false, false);
    };
    if fullscreen_on(info.rcMonitor) {
        hide();
        return (true, true);
    }
    let work = info.rcWork;
    let mut h = hwnd();
    if h.is_null() {
        h = create(work);
    }
    if h.is_null() {
        return (false, false);
    }
    let items = crate::lock(&ITEMS).clone();
    let Some(cols) = columns(h, &items, false, used_mode()) else {
        hide();
        return (false, false);
    };
    let width = capsule_width(h, &cols);
    let height = scale(h, HEIGHT);
    let anchor = saved
        .unwrap_or(Position {
            x: work.right - width - scale(h, MARGIN),
            y: work.bottom - height - scale(h, MARGIN),
        })
        .clamped([work.left, work.top, work.right, work.bottom], width, height);
    let mut rect: RECT = std::mem::zeroed();
    GetWindowRect(h, &mut rect);
    let resized = rect.right - rect.left != width || rect.bottom - rect.top != height;
    let hidden = IsWindowVisible(h) == 0 || IsIconic(h) != 0;
    let style = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    let repaired = (style | WS_EX_LAYERED) & !WS_EX_TRANSPARENT;
    if style != repaired {
        SetWindowLongW(h, GWL_EXSTYLE, repaired as i32);
    }
    // Always present the actual interactive fallback, never a click-through
    // copy parked over the taskbar while waiting for another shell event.
    if (resized || hidden || dirty || style != repaired)
        && !present(
            h,
            POINT {
                x: anchor.x,
                y: anchor.y,
            },
            SIZE {
                cx: width,
                cy: height,
            },
        )
    {
        hide();
        return (false, false);
    }
    let moved = !resized && !hidden && !dirty && (rect.left != anchor.x || rect.top != anchor.y);
    if (moved || style & WS_EX_TOPMOST == 0)
        && SetWindowPos(
            h,
            HWND_TOPMOST,
            anchor.x,
            anchor.y,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOSIZE,
        ) == 0
    {
        hide();
        return (false, false);
    }
    if hidden {
        ShowWindow(h, SW_SHOWNOACTIVATE);
    }
    let current = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    let ready = IsWindowVisible(h) != 0 && IsIconic(h) == 0 && interactive_style(current);
    if !ready {
        hide();
    }
    (ready, false)
}

unsafe fn cursor() -> Option<Position> {
    let mut point: POINT = std::mem::zeroed();
    (GetCursorPos(&mut point) != 0).then_some(Position {
        x: point.x,
        y: point.y,
    })
}

unsafe fn move_pointer(h: HWND) {
    let (Some(mut drag), Some(now)) = (DRAG.get(), cursor()) else {
        return;
    };
    drag.moved |= now.dragged_from(drag.pointer, scale(h, 4));
    DRAG.set(Some(drag));
    if drag.moved {
        POSITION.set(Some(Position {
            x: drag.origin.x + (now.x - drag.pointer.x),
            y: drag.origin.y + (now.y - drag.pointer.y),
        }));
        show(false);
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    std::panic::catch_unwind(|| handle(h, msg, w, l)).unwrap_or_else(|_| DefWindowProcW(h, msg, w, l))
}

unsafe fn handle(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            ValidateRect(h, null());
            0
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED => {
            refresh();
            0
        }
        WM_POWERBROADCAST if matches!(w as u32, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) => {
            refresh();
            1
        }
        WM_RBUTTONUP | WM_CONTEXTMENU => {
            context_menu::open(h, true, msg, l);
            0
        }
        WM_LBUTTONDOWN => {
            let mut rect = std::mem::zeroed();
            if GetWindowRect(h, &mut rect) != 0 {
                // Take the actual press offset even when the cursor has already moved.
                let pointer = Position {
                    x: rect.left + l as i16 as i32,
                    y: rect.top + (l >> 16) as i16 as i32,
                };
                DRAG.set(Some(Drag {
                    pointer,
                    origin: Position {
                        x: rect.left,
                        y: rect.top,
                    },
                    moved: false,
                }));
                SetCapture(h);
            }
            0
        }
        WM_MOUSEMOVE => {
            move_pointer(h);
            0
        }
        WM_LBUTTONUP => {
            apply_position_reset();
            move_pointer(h);
            let drag = DRAG.take();
            ReleaseCapture();
            if let Some(drag) = drag {
                if drag.moved {
                    let mut rect = std::mem::zeroed();
                    if GetWindowRect(h, &mut rect) != 0 {
                        let pos = Position {
                            x: rect.left,
                            y: rect.top,
                        };
                        POSITION.set(Some(pos));
                        if let Some(save) = ON_MOVE.get() {
                            save(pos);
                        }
                    }
                } else if let Some(f) = ON_CLICK.get() {
                    std::thread::spawn(f);
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            DRAG.set(None);
            0
        }
        WM_DESTROY => {
            remove_tooltips(h);
            cancel_drag();
            if WINDOW
                .compare_exchange(h as isize, 0, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
                && !STOPPED.load(Ordering::Acquire)
            {
                refresh();
            }
            0
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hidden_click_through_or_demoted_overlay_is_due_for_recovery() {
        let visible = Sample {
            work: [0, 0, 1920, 1040],
            fullscreen: false,
            dpi: 96,
            actual: Some(crate::flyout::Rect {
                x: 1670,
                y: 990,
                w: 198,
                h: 34,
            }),
            style: WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
        };
        assert!(visible.interactive());
        for lost in [
            Sample {
                actual: None,
                ..visible
            },
            Sample {
                style: visible.style | WS_EX_TRANSPARENT,
                ..visible
            },
            Sample {
                style: visible.style & !WS_EX_TOPMOST,
                ..visible
            },
            Sample {
                style: visible.style & !WS_EX_LAYERED,
                ..visible
            },
        ] {
            assert!(!lost.interactive());
            assert!(lost != visible);
        }
    }

    #[test]
    fn slots_match_capsule_width_and_expand_for_longer_error_labels() {
        for dpi in [96, 144, 192] {
            for (compact, width, icon, stack) in [(false, 64, 15, 28), (true, 51, 14, 23)] {
                let slot = Slot::new(dpi, scale_dpi(dpi, PAD), compact, wide("29%"), scale_dpi(dpi, 20));
                assert_eq!(slot.right - slot.left, scale_dpi(dpi, width));
                assert_eq!(slot.icon_size, scale_dpi(dpi, icon));
                assert_eq!(slot.stack_width, scale_dpi(dpi, stack));
                let left_gap = slot.text_x - slot.stack_x;
                let right_gap = slot.stack_width - left_gap - scale_dpi(dpi, 20);
                assert!(left_gap.abs_diff(right_gap) <= 1);
                let long = Slot::new(dpi, slot.right, compact, wide("100% !"), scale_dpi(dpi, 41));
                assert!(long.right - long.left > slot.right - slot.left);
                assert!(long.stack_x + long.stack_width < long.right);
            }
        }
        assert_eq!(PAD * 2 + 3 * 64, 198);
        assert_eq!(HEIGHT, 34);
    }

    #[test]
    fn micro_bars_show_metric_and_freshness_at_both_theme_contrasts() {
        let slot = Slot::new(96, 3, false, wide("25%"), 20);
        for palette in [Palette::LIGHT, Palette::DARK] {
            let mut item = Item {
                provider: crate::provider::Provider::Codex,
                freshness: "fresh".into(),
                remaining: Some(25.0),
                has_error: false,
                tooltip: String::new(),
            };
            assert_eq!(SlotStyle::new(&item, palette, false, (20, 5)).fill, palette.good);
            assert_eq!(
                SlotStyle::new(&item, palette, false, (40, 12)).fill,
                palette.warn_fill
            );
            assert_eq!(
                SlotStyle::new(&item, palette, true, (40, 25)).fill,
                palette.critical_fill
            );
            for (used, expected) in [(false, 7), (true, 21)] {
                let style = SlotStyle::new(&item, palette, used, (20, 5));
                let mut bits = vec![0; 70 * 4 * 4];
                let mut canvas = Canvas {
                    bits: &mut bits,
                    size: SIZE { cx: 70, cy: 4 },
                };
                style.bar(&mut canvas, &slot, 1, 3, 96);
                for x in 0..slot.stack_width {
                    let i = ((70 + slot.stack_x + x) * 4) as usize;
                    assert_eq!(
                        bits[i..i + 4],
                        swatch(if x < expected { style.fill } else { style.track }, 100)
                    );
                }
            }
            item.freshness = "stale".into();
            let stale = SlotStyle::new(&item, palette, false, (20, 5));
            let mut bits = vec![0; 70 * 4];
            stale.bar(
                &mut Canvas {
                    bits: &mut bits,
                    size: SIZE { cx: 70, cy: 1 },
                },
                &slot,
                0,
                2,
                96,
            );
            for x in 0..8 {
                let i = ((slot.stack_x + x) * 4) as usize;
                assert_eq!(
                    bits[i..i + 4],
                    swatch(
                        if matches!(x, 0 | 1 | 4 | 5) {
                            stale.fill
                        } else {
                            stale.track
                        },
                        100
                    )
                );
            }
            item.freshness = "fresh".into();
            item.remaining = Some(20.0);
            let warning = SlotStyle::new(&item, palette, false, (20, 5));
            assert_eq!(warning.fill, palette.warn_fill);
            assert_ne!(warning.label, warning.fill);
            item.remaining = Some(5.0);
            let critical = SlotStyle::new(&item, palette, true, (20, 5));
            assert_eq!(critical.label, palette.critical);
            assert_eq!(critical.fill, palette.critical_fill);
            item.has_error = true;
            assert_eq!(SlotStyle::new(&item, palette, false, (20, 5)).label, palette.warn);
            item.freshness = "expired".into();
            assert_eq!(SlotStyle::new(&item, palette, true, (20, 5)).fraction, 0.0);
            item.freshness = "fresh".into();
            item.remaining = None;
            assert_eq!(SlotStyle::new(&item, palette, true, (20, 5)).fraction, 0.0);
        }
    }

    #[test]
    fn capsule_opacity_preserves_soft_edges_and_foreground_contrast() {
        for palette in [Palette::LIGHT, Palette::DARK] {
            for opacity in [55, 70, 85, 100] {
                let pixels = capsule(198, HEIGHT as u32, 96, palette, opacity).unwrap();
                let center = pixels.pixel(60, 16).unwrap().alpha();
                assert_eq!(center, ((255 * u16::from(opacity) + 50) / 100) as u8);
                assert_eq!(pixels.pixel(0, 0).unwrap().alpha(), 0);
                assert_eq!(pixels.pixel(0, 11).unwrap().alpha(), center);
                assert_eq!(pixels.pixel(11, 0).unwrap().alpha(), center);
                assert!(pixels
                    .pixels()
                    .iter()
                    .any(|p| p.alpha() > 0 && p.alpha() < center));
                let mut pixel = [0, 0, 0, center];
                over(&mut pixel, [220, 160, 100], 255);
                assert_eq!(pixel, [100, 160, 220, 255]);
            }
        }
    }
}

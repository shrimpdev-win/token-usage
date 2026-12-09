//! The centered Windows 11 taskbar hosts Widgets in XAML, without a button HWND.
//! Read only its hit rectangle, away from the readout and Explorer input threads.
use super::{post, wide, WM_GEOMETRY};
use std::{
    ptr::{null, null_mut},
    sync::{mpsc::{self, Receiver, SyncSender}, LazyLock, Mutex},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, RECT, SysAllocString, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::{
        Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED},
        Ole::{SafeArrayDestroy, SafeArrayGetElement},
        Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD},
        Variant::{VariantClear, VariantToDoubleArray, VARIANT, VT_BOOL, VT_BSTR},
    },
    UI::{Accessibility::*, HiDpi::GetDpiForWindow, WindowsAndMessaging::GetWindowRect},
};

// Missing DWORDs use the Windows 11 defaults. A registry read error is not a default.
fn setting(name: &str) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of_val(&value) as u32;
    let result = unsafe {
        RegGetValueW(HKEY_CURRENT_USER,
            windows_sys::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"),
            wide(name).as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&mut value as *mut u32).cast(), &mut size)
    };
    match result { ERROR_SUCCESS => Some(value), ERROR_FILE_NOT_FOUND => Some(1), _ => None }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Bar {
    hwnd: isize,
    bounds: [i32; 4],
    dpi: u32,
    widgets: u32,
    alignment: u32,
}

impl Bar {
    pub(super) unsafe fn read(hwnd: HWND) -> Option<Self> {
        let mut r: RECT = std::mem::zeroed();
        let dpi = GetDpiForWindow(hwnd);
        if dpi == 0 || GetWindowRect(hwnd, &mut r) == 0 || r.right <= r.left || r.bottom <= r.top { return None; }
        Some(Self { hwnd: hwnd as isize, bounds: [r.left, r.top, r.right, r.bottom], dpi,
            widgets: setting("TaskbarDa")?, alignment: setting("TaskbarAl")? })
    }

    pub(super) fn centered(self) -> bool { self.alignment == 1 }

    fn edge(self, rect: [f64; 4]) -> Option<i32> {
        let [x, y, width, height] = rect;
        let [left, top, right, bottom] = self.bounds;
        // UIA uses physical screen coordinates and reports x/y/width/height.
        (rect.iter().all(|v| v.is_finite()) && width > 0.0 && height > 0.0
            && x >= f64::from(left) && x + width <= f64::from(right)
            && y >= f64::from(top) && y + height <= f64::from(bottom))
            .then(|| (x + width - f64::from(left)).ceil() as i32)
    }
}

struct Element(HUIANODE);

impl Drop for Element {
    fn drop(&mut self) { unsafe { UiaNodeRelease(self.0); } }
}

impl Element {
    unsafe fn visible_rect(&self) -> Result<Option<[f64; 4]>, ()> {
        let mut bounds: VARIANT = std::mem::zeroed();
        let mut hidden: VARIANT = std::mem::zeroed();
        let mut rect = [0.; 4];
        let mut count = 0;
        let result = if UiaGetPropertyValue(self.0, UIA_IsOffscreenPropertyId, &mut hidden) < 0
            || hidden.Anonymous.Anonymous.vt != VT_BOOL { Err(()) }
        else if hidden.Anonymous.Anonymous.Anonymous.boolVal != 0 { Ok(None) }
        else if UiaGetPropertyValue(self.0, UIA_BoundingRectanglePropertyId, &mut bounds) >= 0
            && VariantToDoubleArray(&bounds, rect.as_mut_ptr(), 4, &mut count) >= 0 && count == 4 { Ok(Some(rect)) }
        else { Err(()) };
        VariantClear(&mut hidden);
        VariantClear(&mut bounds);
        result
    }
}

// Search once, then read the live properties of that element on its MTA thread.
unsafe fn find_button(bar: Bar) -> Result<Option<Element>, ()> {
    let mut root = null_mut();
    if UiaNodeFromHandle(bar.hwnd as HWND, &mut root) < 0 || root.is_null() { return Err(()); }
    let mut filters = ["WidgetsButton", "AugmentedEntryPointButton"].map(|id| {
        let mut value: VARIANT = std::mem::zeroed();
        value.Anonymous.Anonymous.vt = VT_BSTR;
        value.Anonymous.Anonymous.Anonymous.bstrVal = SysAllocString(wide(id).as_ptr());
        UiaPropertyCondition { ConditionType: ConditionType_Property, PropertyId: UIA_AutomationIdPropertyId, Value: value, Flags: 0 }
    });
    let mut ptrs = filters.each_mut().map(|p| (p as *mut UiaPropertyCondition).cast());
    let mut either = UiaAndOrCondition { ConditionType: ConditionType_Or, ppConditions: ptrs.as_mut_ptr(), cConditions: 2 };
    let mut find = UiaFindParams { MaxDepth: 12, FindFirst: 1, ExcludeRoot: 1, pFindCondition: (&mut either as *mut UiaAndOrCondition).cast() };
    let mut view = UiaCondition { ConditionType: ConditionType_True };
    let mut request = UiaCacheRequest { pViewCondition: &mut view, Scope: TreeScope_Element,
        pProperties: null_mut(), cProperties: 0, pPatterns: null_mut(), cPatterns: 0,
        automationElementMode: AutomationElementMode_Full };
    let (mut data, mut offsets, mut trees) = (null_mut(), null_mut(), null_mut());
    let hr = UiaFind(root, &mut find, &mut request, &mut data, &mut offsets, &mut trees);
    UiaNodeRelease(root);
    for f in &mut filters { VariantClear(&mut f.Value); }
    let result = if hr < 0 {
        Err(())
    } else if data.is_null() {
        Ok(None)
    } else {
        let mut node: VARIANT = std::mem::zeroed();
        let mut handle = null_mut();
        let valid = SafeArrayGetElement(data, [0, 0].as_ptr(), (&mut node as *mut VARIANT).cast()) >= 0
            && UiaHUiaNodeFromVariant(&mut node, &mut handle) >= 0 && !handle.is_null();
        VariantClear(&mut node);
        if valid { Ok(Some(Element(handle))) } else { Err(()) }
    };
    for array in [data, offsets, trees] {
        if !array.is_null() { SafeArrayDestroy(array); }
    }
    result
}

const DEADLINE: Duration = Duration::from_millis(850);
const FAILURE_GRACE: Duration = Duration::from_secs(6);
const INTERVAL: Duration = Duration::from_millis(700);
type Sample = (Bar, Instant, Option<i32>);

struct Probe {
    requests: SyncSender<(Bar, Instant)>,
    results: Receiver<Sample>,
    bar: Option<Bar>,
    pending: Option<Instant>,
    pending_for_bar: bool,
    last_sample: Option<Instant>,
    last_good: Option<i32>,
    missing_since: Option<Instant>,
}

impl Probe {
    fn start() -> Option<Self> {
        let (requests, jobs) = mpsc::sync_channel::<(Bar, Instant)>(1);
        let (done, results) = mpsc::channel();
        std::thread::Builder::new().name("taskbar-widgets".into()).spawn(move || unsafe {
            if CoInitializeEx(null(), COINIT_MULTITHREADED as u32) < 0 { return; }
            let mut key = None;
            let mut button = None;
            let mut previous = None;
            for (bar, started) in jobs {
                if key != Some(bar) { button = None; key = Some(bar); }
                let rect = (|| {
                    if button.is_none() { button = find_button(bar)?; }
                    button.as_ref().map_or(Ok(None), |b| b.visible_rect())
                })();
                if !matches!(rect, Ok(Some(_))) { button = None; }
                let edge = match rect {
                    Ok(Some(rect)) => bar.edge(rect),
                    Ok(None) if bar.widgets == 0 => Some(0),
                    _ => None,
                };
                let edge = edge.filter(|_| started.elapsed() <= DEADLINE);
                if done.send((bar, Instant::now(), edge)).is_err() { break; }
                if previous != Some((bar, edge)) {
                    previous = Some((bar, edge));
                    post(WM_GEOMETRY);
                }
            }
            drop(button);
            CoUninitialize();
        }).ok()?;
        Some(Self::new(requests, results))
    }

    fn new(requests: SyncSender<(Bar, Instant)>, results: Receiver<Sample>) -> Self {
        Self { requests, results, bar: None, pending: None, pending_for_bar: false,
            last_sample: None, last_good: None, missing_since: None }
    }

    fn edge(&mut self, bar: Option<Bar>, now: Instant) -> Option<i32> {
        if self.bar != bar {
            self.bar = bar;
            self.pending_for_bar = false;
            self.last_sample = None;
            self.last_good = None;
            self.missing_since = None;
        }
        if let Ok((key, sampled, edge)) = self.results.try_recv() {
            if self.pending_for_bar && Some(key) == bar {
                self.last_sample = Some(sampled);
                if let Some(edge) = edge {
                    self.last_good = Some(edge);
                    self.missing_since = None;
                } else {
                    self.missing_since.get_or_insert(self.pending.unwrap_or(sampled));
                }
            }
            self.pending = None;
        }
        let key = bar.filter(|key| key.centered())?;
        if self.pending.is_none() && self.last_sample.is_none_or(|t| now.saturating_duration_since(t) >= INTERVAL) {
            if self.requests.try_send((key, now)).is_ok() {
                self.pending = Some(now);
                self.pending_for_bar = true;
            } else {
                self.missing_since.get_or_insert(now);
            }
        }
        if let Some(started) = self.pending.filter(|t| self.pending_for_bar && now.saturating_duration_since(*t) >= DEADLINE) {
            self.missing_since.get_or_insert(started);
        }
        if self.missing_since.is_some_and(|t| now.saturating_duration_since(t) >= FAILURE_GRACE) { return None; }
        self.last_good
    }
}

pub(super) fn fixed_edge(bar: Option<Bar>) -> Option<i32> {
    static PROBE: LazyLock<Mutex<Option<Probe>>> = LazyLock::new(|| Mutex::new(Probe::start()));
    crate::lock(&PROBE).as_mut()?.edge(bar, Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    const BAR: Bar = Bar { hwnd: 7, bounds: [-1366, 720, 0, 768], dpi: 96, widgets: 1, alignment: 1 };

    #[test]
    fn physical_widget_hit_rectangles_round_outward_in_bar_coordinates() {
        assert_eq!(BAR.edge([-1366., 720., 44., 48.]), Some(44));
        assert_eq!(BAR.edge([-1360., 720., 149.5, 48.]), Some(156));
        for rect in [[0., 0., 44., 48.], [-1366., 720., 0., 48.], [-1366., 720., f64::NAN, 48.]] {
            assert_eq!(BAR.edge(rect), None);
        }
    }

    #[test]
    fn transient_failures_and_stalled_provider_have_a_bounded_grace() {
        let (requests, queue) = mpsc::sync_channel(1);
        let (done, results) = mpsc::channel();
        let mut probe = Probe::new(requests, results);
        let start = Instant::now();
        let sample = |ms| start + Duration::from_millis(ms);
        let mut read = |ms| probe.edge(Some(BAR), sample(ms));
        assert_eq!(read(0), None);
        queue.try_recv().unwrap();
        done.send((BAR, start, Some(44))).unwrap();
        assert_eq!(read(10), Some(44));
        for ms in [1000, 2000, 3000] {
            assert_eq!(read(ms), Some(44));
            queue.try_recv().unwrap();
            done.send((BAR, sample(ms), None)).unwrap();
            assert_eq!(read(ms + 5), Some(44));
        }
        assert_eq!(read(4000), Some(44));
        queue.try_recv().unwrap();
        assert_eq!(read(6999), Some(44));
        assert_eq!(read(7000), None);
        assert!(queue.try_recv().is_err());
        done.send((BAR, sample(7010), None)).unwrap();
        assert_eq!(read(7010), None);
        assert_eq!(read(8000), None);
        queue.try_recv().unwrap();
        done.send((BAR, sample(8050), Some(150))).unwrap();
        assert_eq!(read(8060), Some(150));
    }

    #[test]
    fn geometry_and_settings_changes_invalidate_even_an_outstanding_answer() {
        for different in [Some(Bar { hwnd: 8, ..BAR }), Some(Bar { dpi: 144, ..BAR }),
            Some(Bar { bounds: [0, 720, 1366, 768], ..BAR }), Some(Bar { widgets: 0, ..BAR }),
            Some(Bar { alignment: 0, ..BAR }), None] {
            let (requests, queue) = mpsc::sync_channel(1);
            let (done, results) = mpsc::channel();
            let mut probe = Probe::new(requests, results);
            let now = Instant::now();
            assert_eq!(probe.edge(Some(BAR), now), None);
            queue.try_recv().unwrap();
            done.send((BAR, now, Some(44))).unwrap();
            assert_eq!(probe.edge(Some(BAR), now + INTERVAL), Some(44));
            queue.try_recv().unwrap();
            assert_eq!(probe.edge(different, now + INTERVAL), None);
            done.send((BAR, now + INTERVAL, Some(44))).unwrap();
            assert_eq!(probe.edge(Some(BAR), now + INTERVAL), None);
        }
    }
    #[test]
    fn overlay_waits_for_persistent_loss_but_never_keeps_an_overlapping_widget() {
        use super::super::{Geometry, Placement, SurfaceHistory};
        let full = Placement { right: 307, width: 251, code: "shown", side: Some("left") };
        let short = Placement { right: 225, width: 169, code: "compact", ..full };
        let missing = Placement { right: 0, width: 0, code: "no_space", side: None };
        let geometry = |start| Geometry { bar: Some(BAR), occupied: [Some((0,44)), start, None, None] };
        let now = Instant::now();
        let mut h = SurfaceHistory::default();
        assert_eq!(h.select(missing, geometry(None), now, false).code, "starting");
        assert_eq!(h.select(full, geometry(None), now, false).width, 251);
        assert_eq!(h.select(short, geometry(None), now, false).width, 169);
        let unknown = Geometry { bar: None, ..geometry(None) };
        assert_eq!(h.select(missing, unknown, now, false).width, 169);
        assert_eq!(h.select(missing, geometry(None), now, false).width, 169);
        assert_eq!(h.select(missing, geometry(Some((220,265))), now, false).width, 0);
        assert_eq!(h.select(full, geometry(None), now, true).width, 251);
        assert_eq!(h.select(missing, geometry(None), now, false).width, 251);
        assert_eq!(h.select(missing, geometry(None), now + Duration::from_secs(2), false).width, 0);
        assert_eq!(h.select(short, geometry(None), now + Duration::from_secs(3), true).width, 169);
        let moved = Geometry { bar: Some(Bar { dpi: 144, ..BAR }), ..geometry(None) };
        assert_eq!(h.select(missing, moved, now + Duration::from_secs(3), false).width, 0);
    }

}

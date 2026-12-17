//! Measure the actual Windows 11 XAML button group and Widgets hit targets.
//! UI Automation stays on one MTA thread, off both Explorer's and our input queues.
use super::{post, wide, WM_GEOMETRY};
use std::{
    ptr::{null, null_mut},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{SysAllocString, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HWND, RECT},
    System::{
        Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED},
        Ole::{SafeArrayDestroy, SafeArrayGetElement},
        Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD},
        Variant::{VariantClear, VariantToDoubleArray, VARIANT, VT_BOOL, VT_BSTR},
    },
    UI::{
        Accessibility::*,
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::{FindWindowExW, GetWindowRect},
    },
};

// Missing DWORDs use the Windows 11 defaults. A registry read error is not a default.
fn setting(name: &str) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of_val(&value) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows_sys::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"),
            wide(name).as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    match result {
        ERROR_SUCCESS => Some(value),
        ERROR_FILE_NOT_FOUND => Some(1),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Bar {
    hwnd: isize,
    source: isize,
    bounds: [i32; 4],
    dpi: u32,
    widgets: u32,
    alignment: u32,
}

impl Bar {
    pub(super) unsafe fn read(hwnd: HWND) -> Option<Self> {
        let mut r: RECT = std::mem::zeroed();
        let dpi = GetDpiForWindow(hwnd);
        if dpi == 0 || GetWindowRect(hwnd, &mut r) == 0 || r.right <= r.left || r.bottom <= r.top {
            return None;
        }
        // A taskbar tooltip can put a popup provider in front of the XAML tree.
        // Search the dedicated bridge and invalidate cached UIA nodes if it changes.
        let bridge = FindWindowExW(
            hwnd,
            null_mut(),
            windows_sys::core::w!("Windows.UI.Composition.DesktopWindowContentBridge"),
            null(),
        );
        let source = if bridge.is_null() { hwnd } else { bridge };
        Some(Self {
            hwnd: hwnd as isize,
            source: source as isize,
            bounds: [r.left, r.top, r.right, r.bottom],
            dpi,
            widgets: setting("TaskbarDa")?,
            alignment: setting("TaskbarAl")?,
        })
    }

    pub(super) fn centered(self) -> bool {
        self.alignment == 1
    }

    fn edge(self, rect: [f64; 4]) -> Option<i32> {
        let [x, y, width, height] = rect;
        let [left, top, right, bottom] = self.bounds;
        // UIA uses physical screen coordinates and reports x/y/width/height.
        (rect.iter().all(|v| v.is_finite())
            && width > 0.0
            && height > 0.0
            && x >= f64::from(left)
            && x + width <= f64::from(right)
            && y >= f64::from(top)
            && y + height <= f64::from(bottom))
        .then(|| (x + width - f64::from(left)).ceil() as i32)
    }
}

struct Element(HUIANODE);

impl Drop for Element {
    fn drop(&mut self) {
        unsafe {
            UiaNodeRelease(self.0);
        }
    }
}

impl Element {
    unsafe fn visible_rect(&self) -> Result<Option<[f64; 4]>, ()> {
        let mut bounds: VARIANT = std::mem::zeroed();
        let mut hidden: VARIANT = std::mem::zeroed();
        let mut rect = [0.; 4];
        let mut count = 0;
        let result = if UiaGetPropertyValue(self.0, UIA_IsOffscreenPropertyId, &mut hidden) < 0
            || hidden.Anonymous.Anonymous.vt != VT_BOOL
        {
            Err(())
        } else if hidden.Anonymous.Anonymous.Anonymous.boolVal != 0 {
            Ok(None)
        } else if UiaGetPropertyValue(self.0, UIA_BoundingRectanglePropertyId, &mut bounds) >= 0
            && VariantToDoubleArray(&bounds, rect.as_mut_ptr(), 4, &mut count) >= 0
            && count == 4
        {
            Ok(Some(rect))
        } else {
            Err(())
        };
        VariantClear(&mut hidden);
        VariantClear(&mut bounds);
        result
    }
}

// Search once, then read the live properties of that element on its MTA thread.
unsafe fn find_element<const N: usize>(bar: Bar, ids: [&str; N]) -> Result<Option<Element>, ()> {
    let mut root = null_mut();
    if UiaNodeFromHandle(bar.source as HWND, &mut root) < 0 || root.is_null() {
        return Err(());
    }
    let mut filters = ids.map(|id| {
        let mut value: VARIANT = std::mem::zeroed();
        value.Anonymous.Anonymous.vt = VT_BSTR;
        value.Anonymous.Anonymous.Anonymous.bstrVal = SysAllocString(wide(id).as_ptr());
        UiaPropertyCondition {
            ConditionType: ConditionType_Property,
            PropertyId: UIA_AutomationIdPropertyId,
            Value: value,
            Flags: 0,
        }
    });
    let mut ptrs = filters
        .each_mut()
        .map(|p| (p as *mut UiaPropertyCondition).cast());
    let mut either = UiaAndOrCondition {
        ConditionType: ConditionType_Or,
        ppConditions: ptrs.as_mut_ptr(),
        cConditions: N as i32,
    };
    let condition = if N == 1 {
        ptrs[0]
    } else {
        (&mut either as *mut UiaAndOrCondition).cast()
    };
    let mut find = UiaFindParams {
        MaxDepth: 12,
        FindFirst: 1,
        ExcludeRoot: 1,
        pFindCondition: condition,
    };
    let mut view = UiaCondition {
        ConditionType: ConditionType_True,
    };
    let mut request = UiaCacheRequest {
        pViewCondition: &mut view,
        Scope: TreeScope_Element,
        pProperties: null_mut(),
        cProperties: 0,
        pPatterns: null_mut(),
        cPatterns: 0,
        automationElementMode: AutomationElementMode_Full,
    };
    let (mut data, mut offsets, mut trees) = (null_mut(), null_mut(), null_mut());
    let hr = UiaFind(root, &mut find, &mut request, &mut data, &mut offsets, &mut trees);
    UiaNodeRelease(root);
    for f in &mut filters {
        VariantClear(&mut f.Value);
    }
    let result = if hr < 0 {
        Err(())
    } else if data.is_null() {
        Ok(None)
    } else {
        let mut node: VARIANT = std::mem::zeroed();
        let mut handle = null_mut();
        let valid = SafeArrayGetElement(data, [0, 0].as_ptr(), (&mut node as *mut VARIANT).cast()) >= 0
            && UiaHUiaNodeFromVariant(&mut node, &mut handle) >= 0
            && !handle.is_null();
        VariantClear(&mut node);
        if valid {
            Ok(Some(Element(handle)))
        } else {
            Err(())
        }
    };
    for array in [data, offsets, trees] {
        if !array.is_null() {
            SafeArrayDestroy(array);
        }
    }
    result
}

/// Snapshot of the native shell windows used to trigger an immediate re-read on motion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Native {
    pub start: Option<(i32, i32)>,
    pub tasks: Option<(i32, i32)>,
    pub tray: Option<i32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Edges {
    pub widgets: Option<i32>,
    pub apps: Option<i32>,
}

#[derive(Default)]
struct Elements {
    bar: Option<Bar>,
    widgets: Option<Element>,
    apps: Option<Element>,
}

impl Elements {
    unsafe fn read<const N: usize>(
        bar: Bar,
        cached: &mut Option<Element>,
        ids: [&str; N],
    ) -> Result<Option<i32>, ()> {
        if cached.is_none() {
            *cached = find_element(bar, ids)?;
        }
        let Some(element) = cached else { return Ok(None) };
        let edge = element
            .visible_rect()
            .and_then(|rect| rect.map(|r| bar.edge(r).ok_or(())).transpose());
        if !matches!(edge, Ok(Some(_))) {
            *cached = None;
        }
        edge
    }

    unsafe fn measure(&mut self, bar: Bar) -> Edges {
        if self.bar != Some(bar) {
            *self = Self {
                bar: Some(bar),
                ..Default::default()
            };
        }
        // On build 22621 the legacy task list can stop hundreds of pixels before
        // the last app button. The XAML repeater includes the search field and pins.
        let apps = Self::read(bar, &mut self.apps, ["TaskbarFrameRepeater"])
            .ok()
            .flatten();
        let widgets = if bar.centered() {
            match Self::read(
                bar,
                &mut self.widgets,
                ["WidgetsButton", "AugmentedEntryPointButton"],
            ) {
                Ok(None) if bar.widgets == 0 => Some(0),
                edge => edge.ok().flatten(),
            }
        } else {
            None
        };
        Edges { widgets, apps }
    }
}

const DEADLINE: Duration = Duration::from_millis(850);
const INTERVAL: Duration = Duration::from_millis(700);
// Expire each coordinate independently, including when the worker is stuck in a provider.
const VALID_FOR: Duration = Duration::from_secs(2);
const RESTART_AFTER: Duration = Duration::from_secs(15);
type Key = (Bar, Native);
type Sample = (Key, Instant, Edges);

#[derive(Default)]
struct Coordinate(Option<(i32, Instant)>);

impl Coordinate {
    fn update(&mut self, edge: Option<i32>, at: Instant) {
        if let Some(edge) = edge {
            self.0 = Some((edge, at));
        }
    }

    fn current(&self, now: Instant) -> Option<i32> {
        self.0
            .filter(|&(_, at)| now.saturating_duration_since(at) < VALID_FOR)
            .map(|(edge, _)| edge)
    }
}

#[derive(Debug)]
struct Disconnected;

struct Probe {
    requests: SyncSender<(Key, Instant)>,
    results: Receiver<Sample>,
    key: Option<Key>,
    pending: bool,
    accept_answer: bool,
    last_sample: Option<Instant>,
    widgets: Coordinate,
    apps: Coordinate,
}

impl Probe {
    fn start() -> Option<Self> {
        let (requests, jobs) = mpsc::sync_channel::<(Key, Instant)>(1);
        let (done, results) = mpsc::channel();
        std::thread::Builder::new()
            .name("taskbar-geometry".into())
            .spawn(move || unsafe {
                if CoInitializeEx(null(), COINIT_MULTITHREADED as u32) < 0 {
                    return;
                }
                let mut elements = Elements::default();
                let mut previous = None;
                for (key, started) in jobs {
                    let measured = elements.measure(key.0);
                    let edges = if started.elapsed() <= DEADLINE {
                        measured
                    } else {
                        Edges::default()
                    };
                    if done.send((key, Instant::now(), edges)).is_err() {
                        break;
                    }
                    if previous != Some((key, edges)) {
                        previous = Some((key, edges));
                        post(WM_GEOMETRY);
                    }
                }
                drop(elements);
                CoUninitialize();
            })
            .ok()?;
        Some(Self::new(requests, results))
    }

    fn new(requests: SyncSender<(Key, Instant)>, results: Receiver<Sample>) -> Self {
        Self {
            requests,
            results,
            key: None,
            pending: false,
            accept_answer: false,
            last_sample: None,
            widgets: Coordinate::default(),
            apps: Coordinate::default(),
        }
    }

    fn sample(&mut self, key: Option<Key>, now: Instant) -> Result<Edges, Disconnected> {
        if self.key != key {
            // Start moves with the app group. The fixed Widgets button is independent
            // of that motion, but must be measured anew after any bar or DPI change.
            if self.key.map(|k| k.0) != key.map(|k| k.0) {
                self.widgets = Coordinate::default();
            }
            self.apps = Coordinate::default();
            self.key = key;
            self.last_sample = None;
            self.accept_answer = false;
        }
        match self.results.try_recv() {
            Ok((returned, sampled, edges)) => {
                if self.accept_answer && Some(returned) == key {
                    self.last_sample = Some(sampled);
                    self.widgets.update(edges.widgets, sampled);
                    self.apps.update(edges.apps, sampled);
                }
                self.pending = false;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => return Err(Disconnected),
        }
        let Some(key) = key else {
            return Ok(Edges::default());
        };
        if !self.pending
            && self
                .last_sample
                .is_none_or(|t| now.saturating_duration_since(t) >= INTERVAL)
        {
            match self.requests.try_send((key, now)) {
                Ok(()) => {
                    self.pending = true;
                    self.accept_answer = true;
                }
                Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Disconnected(_)) => return Err(Disconnected),
            }
        }
        Ok(Edges {
            widgets: self.widgets.current(now),
            apps: self.apps.current(now),
        })
    }
}

#[derive(Default)]
struct Observer {
    worker: Option<Probe>,
    retry_at: Option<Instant>,
}

impl Observer {
    fn sample(&mut self, key: Option<Key>, now: Instant, start: impl FnOnce() -> Option<Probe>) -> Edges {
        if self.worker.is_none() {
            if key.is_none() || self.retry_at.is_some_and(|at| now < at) {
                return Edges::default();
            }
            self.worker = start();
            self.retry_at = None;
        }
        if let Some(worker) = &mut self.worker {
            if let Ok(edges) = worker.sample(key, now) {
                return edges;
            }
        }
        // Only failed startup or a closed channel warrants a new thread. A slow
        // provider keeps its one outstanding request and expires its coordinates.
        self.worker = None;
        self.retry_at = Some(now + RESTART_AFTER);
        Edges::default()
    }
}

pub(super) fn edges(bar: Option<Bar>, native: Native) -> Edges {
    // Disconnect the automation worker when the readout message loop exits.
    thread_local! { static OBSERVER: std::cell::RefCell<Observer> = std::cell::RefCell::default(); }
    OBSERVER.with_borrow_mut(|state| state.sample(bar.map(|bar| (bar, native)), Instant::now(), Probe::start))
}

#[cfg(test)]
mod tests {
    use super::*;
    const BAR: Bar = Bar {
        hwnd: 7,
        source: 31,
        bounds: [-1366, 720, 0, 768],
        dpi: 96,
        widgets: 1,
        alignment: 1,
    };

    #[test]
    fn physical_widget_hit_rectangles_round_outward_in_bar_coordinates() {
        assert_eq!(BAR.edge([-1366., 720., 44., 48.]), Some(44));
        assert_eq!(BAR.edge([-1360., 720., 149.5, 48.]), Some(156));
        for rect in [
            [0., 0., 44., 48.],
            [-1366., 720., 0., 48.],
            [-1366., 720., f64::NAN, 48.],
        ] {
            assert_eq!(BAR.edge(rect), None);
        }
    }

    const EDGES: Edges = Edges {
        widgets: Some(44),
        apps: Some(902),
    };

    #[test]
    fn failed_start_and_com_initialization_retry_only_when_needed() {
        let key = (BAR, Native::default());
        let now = Instant::now();
        let mut observer = Observer::default();
        let no_start = || panic!("unexpected automation worker");
        observer.sample(None, now, no_start);
        assert_eq!(observer.sample(Some(key), now, || None), Edges::default());
        observer.sample(Some(key), now + INTERVAL, no_start);
        let retry = now + RESTART_AFTER;
        observer.sample(None, retry, no_start);
        let (requests, _queue) = mpsc::sync_channel(1);
        let (done, results) = mpsc::channel();
        drop(done);
        assert_eq!(
            observer.sample(Some(key), retry, || Some(Probe::new(requests, results))),
            Edges::default()
        );
        observer.sample(Some(key), retry + INTERVAL, no_start);

        let recovered = retry + RESTART_AFTER;
        let (requests, queue) = mpsc::sync_channel(1);
        let (done, results) = mpsc::channel();
        observer.sample(Some(key), recovered, || Some(Probe::new(requests, results)));
        queue.try_recv().unwrap();
        done.send((key, recovered, EDGES)).unwrap();
        assert_eq!(observer.sample(Some(key), recovered, no_start), EDGES);
    }

    #[test]
    fn a_stalled_provider_cannot_spawn_more_workers_and_disconnect_discards_cached_bounds() {
        let key = (BAR, Native::default());
        let now = Instant::now();
        let mut observer = Observer::default();
        let no_start = || panic!("unexpected automation worker");
        let (requests, queue) = mpsc::sync_channel(1);
        let (done, results) = mpsc::channel();
        observer.sample(Some(key), now, || Some(Probe::new(requests, results)));
        queue.try_recv().unwrap();
        let later = now + RESTART_AFTER * 3;
        assert_eq!(observer.sample(Some(key), later, no_start), Edges::default());
        assert!(matches!(queue.try_recv(), Err(TryRecvError::Empty)));
        done.send((key, later, EDGES)).unwrap();
        assert_eq!(observer.sample(Some(key), later, no_start), EDGES);
        drop(queue);
        let closed = later + INTERVAL;
        assert_eq!(observer.sample(Some(key), closed, no_start), Edges::default());
        observer.sample(Some(key), closed + INTERVAL, no_start);
        let (requests, queue) = mpsc::sync_channel(1);
        let (_done, results) = mpsc::channel();
        observer.sample(Some(key), closed + RESTART_AFTER, || {
            Some(Probe::new(requests, results))
        });
        queue.try_recv().unwrap();
    }

    #[test]
    fn coordinates_expire_independently_even_when_an_automation_provider_stalls() {
        let (requests, queue) = mpsc::sync_channel(1);
        let (done, results) = mpsc::channel();
        let mut probe = Probe::new(requests, results);
        let key = (BAR, Native::default());
        let start = Instant::now();
        let sample = |ms| start + Duration::from_millis(ms);
        let mut read = |ms| probe.sample(Some(key), sample(ms)).unwrap();
        assert_eq!(read(0), Edges::default());
        queue.try_recv().unwrap();
        done.send((key, start, EDGES)).unwrap();
        assert_eq!(read(10), EDGES);
        assert_eq!(read(1000), EDGES);
        queue.try_recv().unwrap();
        let apps_only = Edges {
            widgets: None,
            apps: Some(1020),
        };
        done.send((key, sample(1000), apps_only)).unwrap();
        assert_eq!(
            read(1010),
            Edges {
                apps: Some(1020),
                ..EDGES
            }
        );
        assert_eq!(read(2000), apps_only);
        queue.try_recv().unwrap();
        assert_eq!(read(3000), Edges::default());
        assert!(queue.try_recv().is_err());
        done.send((key, sample(3000), Edges::default())).unwrap();
        assert_eq!(read(3100), Edges::default());
        assert_eq!(read(4000), Edges::default());
        queue.try_recv().unwrap();
        done.send((key, sample(4050), EDGES)).unwrap();
        assert_eq!(read(4060), EDGES);
    }

    #[test]
    fn a_native_move_discards_the_old_app_edge_and_requests_new_xaml_bounds_immediately() {
        let (requests, queue) = mpsc::sync_channel(1);
        let (done, results) = mpsc::channel();
        let mut probe = Probe::new(requests, results);
        let native = Native {
            start: Some((250, 295)),
            tasks: Some((310, 856)),
            tray: Some(1200),
        };
        let first = (BAR, native);
        let second = (
            BAR,
            Native {
                tasks: Some((310, 1060)),
                ..native
            },
        );
        let now = Instant::now();
        probe.sample(Some(first), now).unwrap();
        queue.try_recv().unwrap();
        done.send((first, now, EDGES)).unwrap();
        assert_eq!(probe.sample(Some(first), now).unwrap(), EDGES);
        assert_eq!(
            probe.sample(Some(second), now).unwrap(),
            Edges { apps: None, ..EDGES }
        );
        assert!(queue.try_recv().is_ok());
        done.send((
            second,
            now,
            Edges {
                apps: Some(1172),
                ..EDGES
            },
        ))
        .unwrap();
        assert_eq!(probe.sample(Some(second), now).unwrap().apps, Some(1172));
    }

    #[test]
    fn geometry_and_settings_changes_invalidate_even_an_outstanding_answer() {
        for different in [
            Some(Bar { hwnd: 8, ..BAR }),
            Some(Bar { source: 32, ..BAR }),
            Some(Bar { dpi: 144, ..BAR }),
            Some(Bar {
                bounds: [0, 720, 1366, 768],
                ..BAR
            }),
            Some(Bar { widgets: 0, ..BAR }),
            Some(Bar { alignment: 0, ..BAR }),
            None,
        ] {
            let (requests, queue) = mpsc::sync_channel(1);
            let (done, results) = mpsc::channel();
            let mut probe = Probe::new(requests, results);
            let now = Instant::now();
            let key = (BAR, Native::default());
            assert_eq!(probe.sample(Some(key), now).unwrap(), Edges::default());
            queue.try_recv().unwrap();
            done.send((key, now, EDGES)).unwrap();
            assert_eq!(probe.sample(Some(key), now + INTERVAL).unwrap(), EDGES);
            queue.try_recv().unwrap();
            assert_eq!(
                probe
                    .sample(different.map(|bar| (bar, key.1)), now + INTERVAL)
                    .unwrap(),
                Edges::default()
            );
            done.send((key, now + INTERVAL, EDGES)).unwrap();
            assert_eq!(probe.sample(Some(key), now + INTERVAL).unwrap(), Edges::default());
        }
    }

    #[test]
    #[ignore = "Reads the visible Windows 11 Explorer taskbar without changing it"]
    fn read_windows_11_taskbar_bounds() {
        use windows_sys::Win32::UI::{
            HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
            WindowsAndMessaging::FindWindowW,
        };
        std::thread::spawn(|| unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            assert!(CoInitializeEx(null(), COINIT_MULTITHREADED as u32) >= 0);
            let hwnd = FindWindowW(windows_sys::core::w!("Shell_TrayWnd"), null());
            let bar = Bar::read(hwnd).expect("expected a horizontal Explorer taskbar");
            let mut elements = Elements::default();
            let edges = elements.measure(bar);
            let cached = elements.measure(bar);
            drop(elements);
            CoUninitialize();
            println!("Physical XAML bounds: {edges:?}, cached elements: {cached:?}");
            assert!(edges.apps.is_some_and(|right| right > 0));
            assert!(cached.apps.is_some_and(|right| right > 0));
        })
        .join()
        .unwrap();
    }
}

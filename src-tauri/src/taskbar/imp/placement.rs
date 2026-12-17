//! Use measured gaps only. Windows 11 can expose a native task-list window that
//! is substantially narrower than the XAML buttons, or no native list at all.
use super::{
    rect_in, scale_dpi,
    widgets::{self, Bar, Edges, Native},
    ReadoutRoom,
};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    UI::WindowsAndMessaging::{FindWindowExW, GetClientRect, IsWindowVisible},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Placement {
    pub right: i32,
    pub width: i32,
    pub code: &'static str,
    pub side: Option<&'static str>,
}

impl Placement {
    pub(super) fn hidden(code: &'static str) -> Self {
        Self {
            right: 0,
            width: 0,
            code,
            side: None,
        }
    }

    pub(super) fn narrow(right: i32, available: i32, widths: [i32; 2], previous: &str) -> Self {
        let room = ReadoutRoom {
            right,
            available,
            expansion: available,
        };
        let (width, _, code) = room.fit(|compact| widths[usize::from(compact)], previous);
        Self {
            right,
            width,
            code,
            side: None,
        }
    }
}

fn valid_span(bar: &RECT, rect: RECT) -> Option<(i32, i32)> {
    (rect.left >= bar.left
        && rect.right > rect.left
        && rect.right <= bar.right
        && rect.top >= bar.top
        && rect.bottom > rect.top
        && rect.bottom <= bar.bottom)
        .then_some((rect.left, rect.right))
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Measurement {
    bar: Option<Bar>,
    native: Native,
    xaml: Edges,
}

impl Measurement {
    pub(super) unsafe fn read(taskbar: HWND, tasks: HWND, notify: HWND) -> Self {
        let mut client = std::mem::zeroed();
        if GetClientRect(taskbar, &mut client) == 0 {
            return Self::default();
        }
        let span = |h: HWND| rect_in(taskbar, h).and_then(|r| valid_span(&client, r));
        let visible = |h: HWND| {
            (!h.is_null() && IsWindowVisible(h) != 0)
                .then(|| span(h))
                .flatten()
        };
        // The hidden native Start window mirrors the XAML position on 22621.
        let start = FindWindowExW(
            taskbar,
            std::ptr::null_mut(),
            windows_sys::core::w!("Start"),
            std::ptr::null(),
        );
        let native = Native {
            start: (!start.is_null()).then(|| span(start)).flatten(),
            tasks: visible(tasks),
            tray: visible(notify).map(|s| s.0),
        };
        let bar = Bar::read(taskbar);
        Self {
            bar,
            native,
            xaml: widgets::edges(bar, native),
        }
    }
}

#[derive(Clone, Copy)]
struct Gaps {
    tray: ReadoutRoom,
    left: ReadoutRoom,
}

impl Gaps {
    fn measured(centered: bool, width: i32, gap: i32, slot: i32, native: Native, xaml: Edges) -> Self {
        // Require real bounds on both sides. Reserve one more app slot even when
        // the overflow button is absent from the HWND or animating into view.
        let tray = native
            .tray
            .zip(xaml.apps)
            .map_or_else(ReadoutRoom::default, |(tray, apps)| {
                let end = apps
                    .max(xaml.widgets.unwrap_or(0))
                    .max(native.tasks.map_or(0, |s| s.1))
                    .max(native.start.map_or(0, |s| s.1));
                super::super::beside_room(width, tray, end.saturating_add(slot), gap)
            });
        let left = native
            .start
            .zip(xaml.widgets)
            .and_then(|((start, end), widgets)| {
                // Some shells start the task HWND at Start itself, others after Search.
                // Reject mixed layouts with task buttons extending before Start.
                let consistent = native
                    .tasks
                    .is_none_or(|(l, r)| l >= end || (l == start && r >= end));
                if !centered
                    || !consistent
                    || !(slot / 2..=slot).contains(&(end - start))
                    || widgets < 0
                    || start <= widgets
                    || native.tray.is_some_and(|tray| tray < end)
                {
                    return None;
                }
                let right = start - slot - gap;
                let available = (right - widgets - gap).max(0);
                Some(ReadoutRoom {
                    right,
                    available,
                    expansion: (available - gap).max(0),
                })
            })
            .unwrap_or_default();
        Self { tray, left }
    }

    fn pick(self, widths: [i32; 2], previous: &str, side: Option<&str>, cushion: i32) -> Placement {
        let fit = |room: ReadoutRoom, candidate| {
            let prior = if side.is_some_and(|s| s != candidate) {
                "no_space"
            } else {
                previous
            };
            let (width, _, code) = room.fit(|compact| widths[usize::from(compact)], prior);
            Placement {
                right: room.right,
                width,
                code,
                side: (width > 0).then_some(candidate),
            }
        };
        let tray = fit(self.tray, "tray");
        let mut left = fit(self.left, "left");
        // Prefer full labels. Keep the current side on a tie to avoid hopping
        // across the taskbar whenever a new app opens or the tray resizes.
        if left.width > 0
            && (tray.width == 0
                || left.code == "shown" && tray.code == "compact"
                || left.code == tray.code && side == Some("left"))
        {
            // Anchor to Widgets, which stays put as Start moves.
            let spare = self.left.available - left.width;
            left.right -= spare - spare.min(cushion);
            return left;
        }
        tray
    }
}

/// Shrink immediately on any collision or unknown boundary. Expand after a
/// second valid sample, even if no further WinEvent arrives to wake the worker.
#[derive(Default)]
pub(super) struct History {
    bar: Option<Bar>,
    available: [i32; 2],
    pub pending: bool,
}

impl History {
    fn confirm(&mut self, mut gaps: Gaps) -> Gaps {
        self.pending = false;
        for (room, previous) in [&mut gaps.tray, &mut gaps.left]
            .into_iter()
            .zip(&mut self.available)
        {
            self.pending |= room.expansion > *previous;
            room.expansion = room.expansion.min(*previous);
            *previous = room.available;
        }
        gaps
    }

    pub(super) fn place(
        &mut self,
        sample: Measurement,
        client: RECT,
        dpi: u32,
        widths: [i32; 2],
        previous: &str,
        side: Option<&str>,
    ) -> Placement {
        if self.bar != sample.bar {
            *self = Self {
                bar: sample.bar,
                ..Self::default()
            };
        }
        let Some(bar) = sample.bar else {
            return Placement::hidden("no_space");
        };
        let px = |n| scale_dpi(dpi, n);
        let slot = px(48).max(client.bottom - client.top);
        let gaps = Gaps::measured(
            bar.centered(),
            client.right - client.left,
            px(4),
            slot,
            sample.native,
            sample.xaml,
        );
        self.confirm(gaps).pick(widths, previous, side, px(8))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NATIVE: Native = Native {
        start: Some((539, 584)),
        tasks: Some((539, 1028)),
        tray: Some(1586),
    };
    const XAML: Edges = Edges {
        widgets: Some(158),
        apps: Some(1381),
    };

    fn gaps(native: Native, xaml: Edges) -> Gaps {
        Gaps::measured(true, 1920, 4, 48, native, xaml)
    }

    #[test]
    fn hidden_zero_width_and_invalid_screen_rectangles_cannot_reserve_a_gap() {
        let bar = RECT {
            left: 0,
            top: 0,
            right: 1366,
            bottom: 48,
        };
        let valid = RECT {
            left: 220,
            right: 980,
            ..bar
        };
        assert_eq!(valid_span(&bar, valid), Some((220, 980)));
        for invalid in [
            RECT { left: -1, ..valid },
            RECT { right: 1400, ..valid },
            RECT { left: 980, ..valid },
            RECT { bottom: 0, ..valid },
            RECT {
                top: -50,
                bottom: -2,
                ..valid
            },
        ] {
            assert_eq!(valid_span(&bar, invalid), None);
        }
    }

    #[test]
    fn live_22621_coordinates_use_the_repeater_even_when_the_hwnd_omits_search_and_pins() {
        // Native task list ends at 1028, actual XAML buttons extend to 1381.
        // The old 198 px readout started at 1384 with no room for movement.
        let room = gaps(NATIVE, XAML);
        assert_eq!(room.tray.available, 149);
        let pick = room.pick([198, 159], "shown", Some("tray"), 8);
        assert_eq!(
            (pick.code, pick.side, pick.right - pick.width),
            ("shown", Some("left"), 170)
        );
        assert!(pick.right <= 539 - 48 - 4);
    }

    #[test]
    fn overflow_button_is_protected_even_when_the_tray_looks_spacious() {
        // The overflow button occupies [930, 977). These used to overlap 33px and 27px respectively.
        for (start, tray, width) in [((98, 143), 1020, 72), ((44, 89), 1074, 120)] {
            let native = Native {
                start: Some(start),
                tasks: Some((221, 930)),
                tray: Some(tray),
            };
            let xaml = Edges {
                widgets: Some(44),
                apps: Some(930),
            };
            let room = Gaps::measured(true, 1366, 4, 48, native, xaml);
            assert_eq!(
                room.pick([width, width], "shown", Some("tray"), 8).code,
                "no_space"
            );
        }
    }

    #[test]
    fn clear_tray_gap_fits_the_full_readout_at_supported_scales() {
        for dpi in [96, 120, 144, 192, 240] {
            let px = |n| scale_dpi(dpi, n);
            let native = Native {
                tray: Some(px(992)),
                ..Default::default()
            };
            let xaml = Edges {
                apps: Some(px(852)),
                widgets: None,
            };
            let room = Gaps::measured(false, px(1366), px(4), px(48), native, xaml);
            let pick = room.pick([px(80), px(40)], "shown", None, px(8));
            assert_eq!((pick.code, pick.side), ("shown", Some("tray")));
            assert!(pick.right - pick.width >= px(852) + px(48) + px(4));
        }
    }

    #[test]
    fn missing_or_stale_edges_never_turn_into_an_unverified_tray_anchor() {
        for centered in [false, true] {
            for (tray, apps) in [(None, Some(600)), (Some(1000), None), (None, None)] {
                let native = Native {
                    tray,
                    ..Default::default()
                };
                let xaml = Edges { apps, widgets: None };
                let room = Gaps::measured(centered, 1366, 4, 48, native, xaml);
                let mut history = History::default();
                for _ in 0..25 {
                    let pick = history.confirm(room).pick([198, 159], "shown", Some("tray"), 8);
                    assert_eq!(pick.code, "no_space");
                    assert_eq!(pick.width, 0);
                }
            }
        }
    }

    #[test]
    fn a_visible_xaml_group_can_replace_a_missing_native_button_source() {
        let native = Native {
            tray: Some(1000),
            ..Default::default()
        };
        let xaml = Edges {
            apps: Some(600),
            widgets: None,
        };
        let pick = gaps(native, xaml).pick([198, 159], "starting", None, 8);
        assert_eq!((pick.code, pick.side, pick.right), ("shown", Some("tray"), 996));
    }

    #[test]
    fn a_mixed_xaml_snapshot_cannot_put_a_tray_pick_inside_widgets() {
        let native = Native {
            tray: Some(900),
            ..Default::default()
        };
        let xaml = Edges {
            widgets: Some(820),
            apps: Some(500),
        };
        assert_eq!(
            gaps(native, xaml).pick([198, 159], "shown", None, 8).code,
            "no_space"
        );
    }

    #[test]
    fn both_sources_protect_the_rightmost_visible_button() {
        for (native, actual, expected) in [
            (1660, 1837, "no_space"),
            (1596, 500, "no_space"),
            (1300, 1300, "shown"),
        ] {
            let windows = Native {
                start: None,
                tasks: Some((220, native)),
                tray: Some(1600),
            };
            let xaml = Edges {
                apps: Some(actual),
                ..Default::default()
            };
            let pick = gaps(windows, xaml).pick([180, 180], "shown", None, 8);
            assert_eq!(pick.code, expected);
        }
    }

    #[test]
    fn left_slot_requires_confirmed_widgets_center_alignment_and_consistent_bounds() {
        let centered = |native| gaps(native, XAML).left.available > 0;
        assert!(centered(NATIVE));
        assert!(centered(Native {
            tasks: None,
            ..NATIVE
        }));
        assert!(centered(Native {
            tasks: Some((600, 1240)),
            ..NATIVE
        }));
        assert!(!centered(Native {
            tasks: Some((544, 1240)),
            ..NATIVE
        }));
        assert!(!centered(Native {
            start: None,
            ..NATIVE
        }));
        assert!(!centered(Native {
            start: Some((539, 540)),
            ..NATIVE
        }));
        assert!(!centered(Native {
            tray: Some(300),
            ..NATIVE
        }));
        assert_eq!(
            gaps(
                NATIVE,
                Edges {
                    widgets: None,
                    ..XAML
                }
            )
            .left
            .available,
            0
        );
        assert_eq!(Gaps::measured(false, 1920, 4, 48, NATIVE, XAML).left.available, 0);
    }

    #[test]
    fn weather_cushion_uses_only_spare_space_next_to_a_centered_group() {
        let native = Native {
            start: Some((274, 319)),
            tasks: None,
            tray: None,
        };
        let room = gaps(
            native,
            Edges {
                widgets: Some(44),
                apps: None,
            },
        );
        let pick = room.pick([250, 169], "compact", Some("left"), 8);
        assert_eq!((pick.code, pick.width, pick.right), ("compact", 169, 222));
        assert_eq!(274 - pick.right, 52);
    }

    #[test]
    fn stay_on_the_current_side_if_full_labels_fit_on_both_sides() {
        let roomy = gaps(
            NATIVE,
            Edges {
                apps: Some(1200),
                ..XAML
            },
        );
        for side in ["left", "tray"] {
            assert_eq!(roomy.pick([198, 159], "shown", Some(side), 8).side, Some(side));
        }
        let compact = gaps(
            NATIVE,
            Edges {
                widgets: Some(290),
                apps: Some(1200),
            },
        );
        assert_eq!(
            compact.pick([198, 159], "shown", Some("left"), 8).side,
            Some("tray")
        );
    }

    #[test]
    fn one_sample_expansions_wait_for_confirmation_and_collisions_yield_immediately() {
        for side in ["left", "tray"] {
            let mut history = History::default();
            let mut previous = "no_space";
            for (available, expected, pending) in [
                (140, "no_space", true),
                (170, "no_space", true),
                (140, "no_space", false),
                (170, "no_space", true),
                (170, "compact", false),
                (210, "compact", true),
                (210, "shown", false),
                (180, "compact", false),
                (150, "no_space", false),
            ] {
                let room = ReadoutRoom {
                    right: 1000,
                    available,
                    expansion: available - 4,
                };
                let other = ReadoutRoom::default();
                let (tray, left) = if side == "tray" {
                    (room, other)
                } else {
                    (other, room)
                };
                let pick = history
                    .confirm(Gaps { tray, left })
                    .pick([198, 159], previous, Some(side), 8);
                assert_eq!(pick.code, expected);
                assert_eq!(history.pending, pending);
                previous = pick.code;
            }
        }
    }

    #[test]
    fn every_picked_rectangle_excludes_native_and_xaml_targets_with_motion_headroom() {
        for centered in [false, true] {
            for start in (0..800).step_by(11) {
                for end in (900..1900).step_by(13) {
                    let native = Native {
                        start: Some((start, start + 45)),
                        tasks: Some((start, 1200)),
                        tray: Some(1586),
                    };
                    let xaml = Edges {
                        widgets: Some(158),
                        apps: Some(end),
                    };
                    let room = Gaps::measured(centered, 1920, 4, 48, native, xaml);
                    for state in ["shown", "compact", "no_space"] {
                        let pick = room.pick([220, 159], state, None, 8);
                        let left = pick.right - pick.width;
                        match pick.side {
                            Some("tray") => assert!(left >= end.max(1200) + 52 && pick.right <= 1582),
                            Some("left") => assert!(centered && left >= 162 && pick.right <= start - 52),
                            None => assert_eq!(pick.width, 0),
                            other => panic!("unexpected placement {other:?}"),
                        }
                    }
                }
            }
        }
    }
}

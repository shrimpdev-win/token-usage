use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Overlay,
    #[default]
    Taskbar,
    Off,
}

impl Mode {
    pub(crate) const ALL: [Self; 3] = [Self::Overlay, Self::Taskbar, Self::Off];

    pub(crate) fn menu_id(self) -> &'static str {
        match self {
            Self::Overlay => "mode-overlay",
            Self::Taskbar => "mode-taskbar",
            Self::Off => "mode-off",
        }
    }

    pub(crate) fn label(self) -> crate::i18n::Text {
        use crate::i18n::Text;
        match self {
            Self::Overlay => Text::OverlayMode,
            Self::Taskbar => Text::TaskbarMode,
            Self::Off => Text::OffMode,
        }
    }
}

pub(crate) fn valid_opacity(percent: u8) -> bool {
    matches!(percent, 55 | 70 | 85 | 100)
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Position {
    pub x: i32,
    pub y: i32,
}

impl Position {
    pub fn clamped(self, work: [i32; 4], width: i32, height: i32) -> Self {
        let [left, top, right, bottom] = work;
        Self {
            x: self.x.clamp(left, right.saturating_sub(width).max(left)),
            y: self.y.clamp(top, bottom.saturating_sub(height).max(top)),
        }
    }

    pub fn dragged_from(self, start: Self, threshold: i32) -> bool {
        self.x.abs_diff(start.x).max(self.y.abs_diff(start.y)) >= threshold.max(1) as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Display {
    pub code: &'static str,
    pub surface: &'static str,
    pub reason: Option<&'static str>,
}

impl Display {
    pub const fn hidden(code: &'static str) -> Self {
        Self {
            code,
            surface: "none",
            reason: None,
        }
    }
}

pub fn display(
    mode: Mode,
    empty: bool,
    taskbar: &'static str,
    fullscreen: bool,
    overlay_ready: bool,
) -> Display {
    if mode == Mode::Off {
        return Display::hidden("off");
    }
    if empty {
        return Display::hidden("empty");
    }
    if mode == Mode::Taskbar && taskbar == "starting" {
        return Display::hidden("starting");
    }
    if mode == Mode::Taskbar && matches!(taskbar, "shown" | "compact") {
        return Display {
            code: taskbar,
            surface: "taskbar",
            reason: None,
        };
    }
    let reason = (mode == Mode::Taskbar).then_some(taskbar);
    if fullscreen {
        return Display {
            reason,
            ..Display::hidden("fullscreen")
        };
    }
    if !overlay_ready {
        return Display {
            reason,
            ..Display::hidden("overlay_failed")
        };
    }
    Display {
        code: "overlay",
        surface: "overlay",
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_choose_one_surface_and_keep_the_fallback_reason() {
        for failure in ["no_space", "vertical", "no_taskbar", "create_failed"] {
            assert_eq!(
                display(Mode::Taskbar, false, failure, false, true),
                Display {
                    code: "overlay",
                    surface: "overlay",
                    reason: Some(failure)
                }
            );
        }
        assert_eq!(
            display(Mode::Taskbar, false, "compact", true, false).surface,
            "taskbar"
        );
        assert_eq!(
            display(Mode::Overlay, false, "shown", false, true).surface,
            "overlay"
        );
        assert_eq!(
            display(Mode::Overlay, false, "shown", true, true).code,
            "fullscreen"
        );
        assert_eq!(
            display(Mode::Taskbar, false, "no_taskbar", false, false).code,
            "overlay_failed"
        );
        for mode in [Mode::Taskbar, Mode::Overlay] {
            assert_eq!(display(mode, true, "shown", false, true).code, "empty");
        }
        assert_eq!(display(Mode::Off, false, "shown", false, true).code, "off");
    }

    #[test]
    fn saved_points_fit_changed_work_areas_and_negative_coordinates() {
        let point = Position { x: -6000, y: 4000 };
        assert_eq!(
            point.clamped([-1920, -200, 0, 880], 300, 32),
            Position { x: -1920, y: 848 }
        );
        assert_eq!(point.clamped([0, 0, 200, 20], 300, 32), Position { x: 0, y: 0 });
        assert_eq!(
            point.clamped([0, 0, 1366, 720], 300, 32),
            Position { x: 0, y: 688 }
        );
    }

    #[test]
    fn pointer_jitter_is_a_click_until_the_drag_threshold() {
        let start = Position { x: -10, y: 5 };
        assert!(!Position { x: -7, y: 3 }.dragged_from(start, 4));
        assert!(Position { x: -10, y: 1 }.dragged_from(start, 4));
    }
}

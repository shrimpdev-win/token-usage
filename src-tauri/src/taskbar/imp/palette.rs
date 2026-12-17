//! Native equivalents of src/styles/tokens.css. Windows contrast themes own
//! the foreground and background, including the icon silhouettes and dividers.
use windows_sys::Win32::{
    Graphics::Gdi::{GetSysColor, COLOR_WINDOW, COLOR_WINDOWTEXT},
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        WindowsAndMessaging::{SystemParametersInfoW, SPI_GETHIGHCONTRAST},
    },
};

type Color = [u8; 3];

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub light: bool,
    pub contrast: bool,
    pub surface: Color,
    pub border: Color,
    pub ink: Color,
    pub muted: Color,
    pub track: Color,
    pub good: Color,
    pub warn: Color,
    pub warn_fill: Color,
    pub critical: Color,
    pub critical_fill: Color,
}

impl Palette {
    pub const LIGHT: Self = Self {
        light: true,
        contrast: false,
        surface: [255, 255, 255],
        border: [226, 229, 234],
        ink: [21, 24, 30],
        muted: [92, 100, 114],
        track: [233, 237, 242],
        good: [27, 157, 114],
        warn: [151, 80, 0],
        warn_fill: [217, 123, 17],
        critical: [181, 36, 49],
        critical_fill: [206, 43, 58],
    };

    pub const DARK: Self = Self {
        light: false,
        contrast: false,
        surface: [32, 34, 38],
        border: [52, 54, 58],
        ink: [247, 248, 250],
        muted: [170, 179, 193],
        track: [55, 59, 67],
        good: [64, 198, 152],
        warn: [255, 193, 111],
        warn_fill: [255, 181, 78],
        critical: [255, 148, 157],
        critical_fill: [242, 96, 110],
    };

    pub fn forced(surface: Color, ink: Color) -> Self {
        Self {
            light: super::is_light(super::rgb(surface)),
            contrast: true,
            surface,
            border: ink,
            ink,
            muted: ink,
            track: surface,
            good: ink,
            warn: ink,
            warn_fill: ink,
            critical: ink,
            critical_fill: ink,
        }
    }

    pub unsafe fn current(light: bool) -> Self {
        let mut high: HIGHCONTRASTW = std::mem::zeroed();
        high.cbSize = size_of::<HIGHCONTRASTW>() as u32;
        if SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            high.cbSize,
            (&mut high as *mut HIGHCONTRASTW).cast(),
            0,
        ) != 0
            && high.dwFlags & HCF_HIGHCONTRASTON != 0
        {
            let color = |index| {
                let [r, g, b, _] = GetSysColor(index).to_le_bytes();
                [r, g, b]
            };
            Self::forced(color(COLOR_WINDOW), color(COLOR_WINDOWTEXT))
        } else if light {
            Self::LIGHT
        } else {
            Self::DARK
        }
    }

    pub fn opacity(self, floating: bool, preference: u8) -> u8 {
        if floating && !self.contrast {
            preference
        } else {
            100
        }
    }

    pub fn icon(self, original: Color) -> Color {
        if self.contrast {
            self.ink
        } else {
            original
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Color) -> f64 {
        let [r, g, b] = color.map(|byte| {
            let value = f64::from(byte) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    #[test]
    fn each_label_has_text_contrast_on_its_opaque_surface() {
        for palette in [Palette::LIGHT, Palette::DARK] {
            let bg = luminance(palette.surface);
            for color in [palette.ink, palette.muted, palette.warn, palette.critical] {
                let fg = luminance(color);
                assert!((bg.max(fg) + 0.05) / (bg.min(fg) + 0.05) >= 4.5);
            }
            assert_eq!(palette.opacity(true, 55), 55);
            assert_eq!(palette.opacity(false, 55), 100);
            assert_eq!(palette.icon([30, 40, 50]), [30, 40, 50]);
        }
    }

    #[test]
    fn system_contrast_themes_override_opacity_and_recolor_the_whole_foreground() {
        for (surface, ink) in [([0; 3], [255, 255, 0]), ([255; 3], [0, 0, 128])] {
            let palette = Palette::forced(surface, ink);
            assert_eq!(palette.opacity(true, 55), 100);
            assert_eq!(palette.icon([180, 20, 40]), ink);
            assert_eq!(palette.surface, surface);
            for color in [
                palette.ink,
                palette.muted,
                palette.warn,
                palette.critical,
                palette.good,
                palette.warn_fill,
                palette.critical_fill,
                palette.border,
            ] {
                assert_eq!(color, ink);
            }
        }
        let _ = unsafe { Palette::current(true) };
    }
}

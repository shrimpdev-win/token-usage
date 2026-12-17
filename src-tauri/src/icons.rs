// Service logos for the taskbar readout (sources in assets/README.md). Output is
// straight-alpha RGBA, `size` x `size`.
use crate::provider::Provider;
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

const CLAUDE_SVG: &str = include_str!("../assets/claude.svg");
const OPENAI_SVG: &str = include_str!("../assets/openai.svg");
const AGY_PNG: &[u8] = include_bytes!("../assets/agy.png");

pub(crate) fn brand_color(provider: Provider, light: bool) -> [u8; 3] {
    match (provider, light) {
        (Provider::Claude, false) => [0xe0, 0x7b, 0x53],
        (Provider::Claude, true) => [0xc8, 0x5a, 0x32],
        (Provider::Codex, false) => [0x10, 0xb9, 0x81],
        (Provider::Codex, true) => [0x05, 0x96, 0x69],
        (Provider::Agy, false) => [0x5b, 0x9b, 0xff],
        (Provider::Agy, true) => [0x25, 0x63, 0xeb],
    }
}

fn svg(source: &str, fill: &str, size: u32) -> Option<Pixmap> {
    // Simple Icons paths carry no fill; color the mark per service and theme.
    let source = source.replacen("<svg ", &format!("<svg fill=\"{fill}\" "), 1);
    let tree = resvg::usvg::Tree::from_str(&source, &resvg::usvg::Options::default()).ok()?;
    let mut pixmap = Pixmap::new(size, size)?;
    let scale = size as f32 / tree.size().width().max(tree.size().height());
    resvg::render(&tree, Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    Some(pixmap)
}

/// Downscale in halving steps so a large raster stays smooth at taskbar size.
fn raster(png: &[u8], size: u32) -> Option<Pixmap> {
    let mut current = Pixmap::decode_png(png).ok()?;
    while current.width() / 2 >= size {
        let mut half = Pixmap::new(current.width() / 2, current.height() / 2)?;
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..Default::default()
        };
        half.draw_pixmap(
            0,
            0,
            current.as_ref(),
            &paint,
            Transform::from_scale(0.5, 0.5),
            None,
        );
        current = half;
    }
    let mut out = Pixmap::new(size, size)?;
    let k = size as f32 / current.width() as f32;
    let paint = PixmapPaint {
        quality: FilterQuality::Bicubic,
        ..Default::default()
    };
    out.draw_pixmap(0, 0, current.as_ref(), &paint, Transform::from_scale(k, k), None);
    Some(out)
}

pub fn render(provider: Provider, size: u32, light: bool) -> Vec<[u8; 4]> {
    let pixmap = match provider {
        Provider::Claude | Provider::Codex => {
            let source = if provider == Provider::Claude {
                CLAUDE_SVG
            } else {
                OPENAI_SVG
            };
            let [r, g, b] = brand_color(provider, light);
            svg(source, &format!("#{r:02x}{g:02x}{b:02x}"), size)
        }
        Provider::Agy => raster(AGY_PNG, size),
    };
    let Some(pixmap) = pixmap else {
        return vec![[0; 4]; (size * size) as usize];
    };
    pixmap
        .pixels()
        .iter()
        .map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect()
}

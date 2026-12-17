// Writes the taskbar icons to a BMP for visual review: cargo test --test icon_preview -- --ignored
use token_usage_lib::{icons, provider::Provider};

#[test]
fn taskbar_logos_have_visible_pixels_at_supported_scales() {
    for size in [16, 24, 32] {
        for provider in Provider::ALL {
            for light in [true, false] {
                let rgba = icons::render(provider, size, light);
                assert_eq!(rgba.len(), (size * size) as usize);
                assert!(rgba.iter().any(|p| p[3] > 0), "{provider:?} {size}");
            }
        }
    }
}

#[test]
#[ignore]
fn dump_icons() {
    let size = 64usize;
    let (w, h) = (size * 3 + 40, size * 2 + 30);
    let mut px = vec![[0u8; 3]; w * h];
    for (row, (light, bg)) in [(true, [0xD5, 0xDA, 0xE1]), (false, [0x20, 0x20, 0x20])]
        .into_iter()
        .enumerate()
    {
        for y in 0..size + 10 {
            for x in 0..w {
                px[(row * (size + 10) + y) * w + x] = bg;
            }
        }
        for (i, p) in Provider::ALL.into_iter().enumerate() {
            let icon = icons::render(p, size as u32, light);
            for y in 0..size {
                for x in 0..size {
                    let [r, g, b, a] = icon[y * size + x];
                    let a = a as u32;
                    let dst = &mut px[(row * (size + 10) + 5 + y) * w + 10 + i * (size + 10) + x];
                    let bgc = bg;
                    *dst = [0, 1, 2]
                        .map(|k| ((([r, g, b][k] as u32) * a + bgc[k] as u32 * (255 - a)) / 255) as u8);
                }
            }
        }
    }
    let row_bytes = (w * 3 + 3) & !3;
    let mut f = vec![];
    let data = row_bytes * h;
    f.extend(b"BM");
    f.extend(((54 + data) as u32).to_le_bytes());
    f.extend([0u8; 4]);
    f.extend(54u32.to_le_bytes());
    f.extend(40u32.to_le_bytes());
    f.extend((w as i32).to_le_bytes());
    f.extend((-(h as i32)).to_le_bytes());
    f.extend(1u16.to_le_bytes());
    f.extend(24u16.to_le_bytes());
    f.extend([0u8; 24]);
    for y in 0..h {
        let mut line: Vec<u8> = (0..w)
            .flat_map(|x| {
                let [r, g, b] = px[y * w + x];
                [b, g, r]
            })
            .collect();
        line.resize(row_bytes, 0);
        f.extend(line);
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.cache/shots");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("icons.bmp"), f).unwrap();
}

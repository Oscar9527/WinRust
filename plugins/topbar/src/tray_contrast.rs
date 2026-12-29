//! Contrast for notification icons. Keep the original glyph, colours and hit target.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tone {
    Light,
    Dark,
    Mixed,
}

const PROBE: i32 = 16;

fn luma(r: u32, g: u32, b: u32) -> u32 {
    (54 * r + 183 * g + 19 * b) / 256
}

fn pixel_luma(p: u32) -> u32 {
    luma((p >> 16) & 255, (p >> 8) & 255, p & 255)
}

// The difference between the two renders is the contribution from the
// background. This handles both alpha icons and traditional AND/XOR masks.
fn classify(pixels: &[u32]) -> Tone {
    let (mut bright, mut dark, mut total) = (0, 0, 0);
    for row in pixels.chunks_exact(PROBE as usize * 2) {
        let (black, white) = row.split_at(PROBE as usize);
        for (&a, &b) in black.iter().zip(white) {
            let ink = pixel_luma(a);
            let alpha = 255 - pixel_luma(b).saturating_sub(ink);
            if alpha < 32 {
                continue;
            }
            total += alpha;
            if ink * 255 >= 204 * alpha {
                bright += alpha;
            }
            if ink * 255 <= 72 * alpha {
                dark += alpha;
            }
        }
    }
    if total == 0 {
        Tone::Mixed
    } else if bright * 3 >= total * 2 {
        Tone::Light
    } else if dark * 3 >= total * 2 {
        Tone::Dark
    } else {
        Tone::Mixed
    }
}

unsafe fn probe(dc: HDC, icon: HICON) -> Tone {
    let Some((mem, bmp, old, bits)) = create_pargb_dib(dc, 2 * PROBE, PROBE) else {
        return Tone::Mixed;
    };
    let len = (2 * PROBE * PROBE) as usize;
    for row in std::slice::from_raw_parts_mut(bits, len).chunks_exact_mut(2 * PROBE as usize) {
        row[..PROBE as usize].fill(0xff000000);
        row[PROBE as usize..].fill(0xffffffff);
    }
    let ok = [0, PROBE]
        .into_iter()
        .all(|x| DrawIconEx(mem, x, 0, icon, PROBE, PROBE, 0, null_mut(), DI_NORMAL) != 0);
    GdiFlush();
    let result = if ok {
        classify(std::slice::from_raw_parts(bits, len))
    } else {
        Tone::Mixed
    };
    SelectObject(mem, old);
    DeleteObject(bmp);
    DeleteDC(mem);
    result
}

fn backing(tone: Tone, bg: u32) -> Option<u32> {
    let light = luma(bg & 255, (bg >> 8) & 255, (bg >> 16) & 255);
    match tone {
        Tone::Light if light > 145 => Some(rgb(71, 85, 105)),
        Tone::Dark if light < 112 => Some(rgb(226, 232, 240)),
        _ => None,
    }
}

pub(super) fn bar_bg() -> u32 {
    if glass() && glass_dark_bg() {
        rgb(35, 40, 48)
    } else {
        pal().bg
    }
}

pub(super) unsafe fn draw(dc: HDC, item: &TIcon, x: i32, y: i32, size: i32, bg: u32, pad: i32) {
    if item.icon.is_null() {
        return;
    }
    let tone = item.tone.get().unwrap_or_else(|| {
        let t = probe(dc, item.icon);
        item.tone.set(Some(t));
        t
    });
    if let Some(color) = backing(tone, bg) {
        let r = RECT {
            left: x - pad,
            top: y - pad,
            right: x + size + pad,
            bottom: y + size + pad,
        };
        fill(dc, r, color, (size + 2 * pad) / 2);
    }
    draw_icon(dc, x, y, item.icon, size);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_low_contrast_icons_get_a_backing() {
        let light = rgb(242, 245, 250);
        let dark = rgb(17, 18, 25);
        assert!(backing(Tone::Light, light).is_some());
        assert!(backing(Tone::Dark, dark).is_some());
        assert_eq!(backing(Tone::Dark, light), None);
        assert_eq!(backing(Tone::Light, dark), None);
        assert_eq!(backing(Tone::Mixed, light), None);
        let mut row = [0; 32];
        row[16..].fill(0xffffff);
        assert_eq!(classify(&row), Tone::Mixed);
        row[3] = 0x808080; // half-transparent white
        assert_eq!(classify(&row), Tone::Light);
        row[3] = 0x2080ff;
        row[19] = row[3];
        assert_eq!(classify(&row), Tone::Mixed);
    }

    #[test]
    fn masked_icons_keep_their_original_pixels_and_gain_contrast() {
        unsafe {
            let (dc, bitmap, old, bits) = create_pargb_dib(null_mut(), 40, 40).unwrap();
            let mut and = [255u8; 32];
            and[8..24].fill(0);
            for (ink, tone, bg) in [
                (255, Tone::Light, rgb(242, 245, 250)),
                (0, Tone::Dark, rgb(18, 22, 28)),
            ] {
                let mut xor = [0u8; 32];
                xor[8..24].fill(ink);
                let icon = CreateIcon(null_mut(), 16, 16, 1, 1, and.as_ptr(), xor.as_ptr());
                assert!(!icon.is_null());
                let item = TIcon {
                    icon,
                    tone: Cell::new(None),
                    hwnd: null_mut(),
                    uid: 0,
                    guid: [0; 16],
                    cb: 0,
                    ver: 0,
                    hidden: false,
                    tip: String::new(),
                    key: String::new(),
                };
                fill(
                    dc,
                    RECT {
                        left: 0,
                        top: 0,
                        right: 40,
                        bottom: 40,
                    },
                    bg,
                    0,
                );
                draw(dc, &item, 12, 12, 16, bg, 4);
                GdiFlush();
                assert_eq!(item.tone.get(), Some(tone));
                assert_eq!(pixel_luma(*bits.add(20 * 40 + 20)), ink as u32);
                assert!(pixel_luma(*bits.add(13 * 40 + 20)).abs_diff(ink as u32) > 140);
                DestroyIcon(icon);
            }
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
        }
    }
}

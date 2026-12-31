//! Frosted glass for transient panels. Capture just the covered rectangle
//! once before showing it. The Dock itself uses DWM or a cached alpha mask.
use super::*;

pub(super) struct Backdrop {
    pub cap_x: i32,
    pub cap_y: i32,
    pub cap_w: i32,
    pub cap_h: i32,
    pub bw: i32,
    pub bh: i32,
    pub blur: Vec<u8>,
}

pub(super) unsafe fn capture(x: i32, y: i32, w: i32, h: i32) -> Option<Backdrop> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let (bw, bh) = ((w / 5).max(1), (h / 5).max(1));
    let screen = GetDC(null_mut());
    if screen.is_null() {
        return None;
    }
    let mut dib = fly::FlyDib::empty();
    let image = dib.ensure(screen, bw, bh).and_then(|(dc, ptr)| {
        SetStretchBltMode(dc, HALFTONE);
        SetBrushOrgEx(dc, 0, 0, null_mut());
        (StretchBlt(dc, 0, 0, bw, bh, screen, x, y, w, h, SRCCOPY) != 0).then_some(ptr)
    });
    ReleaseDC(null_mut(), screen);
    let ptr = image?;
    GdiFlush();
    let small = std::slice::from_raw_parts(ptr.cast::<u8>(), bw as usize * bh as usize * 4);
    let mut blur = Vec::new();
    box_blur_rgba_into(small, bw as usize, bh as usize, sc(6).clamp(4, 12) as usize, &mut blur, &mut Vec::new());
    boost_vibrancy_bgra(&mut blur, 1.24, 0.);
    Some(Backdrop { cap_x: x, cap_y: y, cap_w: w, cap_h: h, bw, bh, blur })
}

// Interpolate packed BGR lanes with eight fractional bits. The source DC's
// alpha is undefined. Only the rounded foreground mask supplies alpha.
#[inline]
fn blend(a: u32, b: u32, t: u32) -> u32 {
    let u = 256 - t;
    let rb = (a & 0xff00ff) * u + (b & 0xff00ff) * t + 0x800080;
    let g = (a & 0xff00) * u + (b & 0xff00) * t + 0x8000;
    (rb >> 8 & 0xff00ff) | (g >> 8 & 0xff00)
}

fn sample(pos: i32, extent: i32, n: usize) -> (usize, usize, u32) {
    let at = ((pos as f32 + 0.5) * n as f32 / extent.max(1) as f32 - 0.5).clamp(0., (n - 1) as f32);
    let low = at as usize;
    (low, (low + 1).min(n - 1), ((at - low as f32) * 256.).round() as u32)
}

pub(super) fn render(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    pad: i32,
    radius: f32,
    origin: (i32, i32),
    bg: Option<&Backdrop>,
) {
    let panel = Panel { w, h, pad, radius, origin, bg };
    panel.paint(pixels, RECT { left: 0, top: 0, right: w, bottom: h });
}

/// Restore damaged pixels from the small blur. The launcher doesn't need
/// a second full-resolution copy of the transparent frame.
pub(super) struct Panel<'a> {
    pub w: i32,
    pub h: i32,
    pub pad: i32,
    pub radius: f32,
    pub origin: (i32, i32),
    pub bg: Option<&'a Backdrop>,
}
impl Panel<'_> {
    pub fn paint(&self, pixels: &mut [u32], clip: RECT) {
        let Self { w, h, pad, radius, origin, bg } = *self;
        let (rw, rh) = (w - 2 * pad, h - 2 * pad);
        if rw < 1 || rh < 1 || pad < 0 || pixels.len() != w as usize * h as usize {
            pixels.fill(0);
            return;
        }
        let (x0, x1) = (clip.left.max(0), clip.right.min(w));
        let (y0, y1) = (clip.top.max(0), clip.bottom.min(h));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let bg = bg.filter(|b| b.bw > 0 && b.bh > 0 && b.blur.len() == b.bw as usize * b.bh as usize * 4);
        let bw = bg.map_or(1, |b| b.bw as usize);
        let xs: Vec<_> =
            (x0..x1).map(|x| bg.map_or((0, 0, 0), |b| sample(origin.0 - b.cap_x + x, b.cap_w, bw))).collect();
        // A small damaged tile needs only its own span of the reduced backdrop.
        // Sampling is monotone, including the clamped outermost pixels.
        let start = xs[0].0;
        let end = xs[xs.len() - 1].1 + 1;
        let mut line = vec![0xecf2fa; end - start];
        let p = pad as f32;
        let sigma = (p * 0.52).max(1.);
        let hw = (rw.min(rh) as f32 * 0.5).min(radius);
        let inset = pad + hw.ceil() as i32 + 2;
        let to_color = |a: &[u8]| u32::from_le_bytes([a[0], a[1], a[2], 0]);
        for y in y0..y1 {
            let base = y as usize * w as usize;
            let row = &mut pixels[base + x0 as usize..base + x1 as usize];
            let py = y as f32 + 0.5;
            let v = ((py - p) / rh as f32).clamp(0., 1.);
            if let Some(b) = bg {
                let (lo, hi, t) = sample(origin.1 - b.cap_y + y, b.cap_h, b.bh as usize);
                let tint = (184. + 13. * (1. - v)).round() as u32;
                let sheen = (7. * (1. - v * 4.).max(0.).powi(2)).round() as u32;
                let frost = 0xf6f9fe + (sheen << 16) + (sheen.min(6) << 8) + sheen.min(1);
                let a = b.blur[(lo * bw + start) * 4..].as_chunks::<4>().0.iter();
                let z = b.blur[(hi * bw + start) * 4..].as_chunks::<4>().0.iter();
                for (dst, (px, qx)) in line.iter_mut().zip(a.zip(z)) {
                    *dst = blend(blend(to_color(px), to_color(qx), t), frost, tint);
                }
            }
            // No distance, normal, shadow or colour-space calculations in the interior.
            let interior = py >= p + 3. && py <= h as f32 - p - 3.;
            for (x, (out, &(lo, hi, t))) in row.iter_mut().zip(&xs).enumerate() {
                let x = x as i32 + x0;
                let color = blend(line[lo - start], line[hi - start], t);
                if interior && x >= inset && x < w - inset {
                    *out = 0xff000000 | color;
                    continue;
                }
                let px = x as f32 + 0.5;
                let (d, nx, ny) = sdf_rounded_rect(px, py, p, p, rw as f32, rh as f32, hw);
                if d < -2.5 {
                    *out = 0xff000000 | color;
                    continue;
                }
                let coverage = glass_coverage(d, nx, ny);
                let shadow = if coverage < 1. {
                    let (sd, _, _) = sdf_rounded_rect(px, py - p * 0.25, p, p, rw as f32, rh as f32, hw);
                    0.21 * (-0.5 * (sd.max(0.) / sigma).powi(2)).exp() * (1. - coverage)
                } else {
                    0.
                };
                let alpha = coverage + shadow;
                let rim = (1. - (d + 0.95).abs() / 1.55).max(0.) * (0.55 - ny * 0.23);
                let light = blend(color, 0xffffff, (rim * 256.) as u32);
                let premul = blend(0, light, (coverage * 256.) as u32);
                *out = (((alpha * 255.).round() as u32) << 24) | premul;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipped_redraw_is_pixel_identical_with_no_damage_outside() {
        let b = Backdrop {
            cap_x: -120,
            cap_y: 6,
            cap_w: 210,
            cap_h: 120,
            bw: 42,
            bh: 24,
            blur: (0..42 * 24 * 4).map(|i| (i * 71 + 29) as u8).collect(),
        };
        for bg in [None, Some(&b)] {
            let panel = Panel { w: 210, h: 120, pad: 7, radius: 21., origin: (-120, 6), bg };
            let mut expected = vec![0; 210 * 120];
            render(&mut expected, 210, 120, 7, 21., (-120, 6), bg);
            let mut actual = vec![0x11223344; 210 * 120];
            for clip in [
                RECT { left: 0, top: 0, right: 0, bottom: 120 },
                RECT { left: -40, top: 130, right: 80, bottom: 200 },
                RECT { left: 175, top: 30, right: 60, bottom: 70 },
            ] {
                panel.paint(&mut actual, clip);
            }
            assert!(actual.iter().all(|n| *n == 0x11223344));
            panel.paint(&mut actual, RECT { left: 87, top: -7, right: 170, bottom: 86 });
            for (i, &px) in actual.iter().enumerate() {
                assert_eq!(px, if (87..170).contains(&(i % 210)) && i / 210 < 86 { expected[i] } else { 0x11223344 });
            }
            for x in (0..210).step_by(43) {
                for y in (0..120).step_by(28) {
                    panel.paint(&mut actual, RECT { left: x, top: y, right: x + 43, bottom: y + 28 });
                }
            }
            assert!(actual == expected);
        }
    }
    #[test]
    fn packed_channels_round_independently_and_ignore_alpha() {
        assert_eq!(blend(0xffffffff, 0, 128), 0x808080);
        assert_eq!(blend(0xffff00, 0x0000ff, 128), 0x808080);
        assert_eq!(blend(0xff0000, 0x00ff00, 256), 0x00ff00);
        for i in 0..=256 {
            assert_eq!(blend(0xffffff, 0xffffff, i), 0xffffff);
        }
    }
    #[test]
    fn opaque_frost_and_smooth_rim_survive_negative_coordinates_and_missing_background() {
        let mut out = vec![0u32; 240 * 160];
        let b = Backdrop {
            cap_x: -240,
            cap_y: 40,
            cap_w: 240,
            cap_h: 160,
            bw: 2,
            bh: 1,
            blur: vec![0, 0, 255, 0, 255, 0, 0, 255],
        };
        for bg in [None, Some(&b)] {
            render(&mut out, 240, 160, 12, 24., (-240, 40), bg);
            assert!(out[0] >> 24 < 4);
            assert_eq!(out[80 * 240 + 100] >> 24, 255);
            assert!(out.iter().any(|v| (70..220).contains(&(v >> 24))));
            for px in &out {
                for shift in [0, 8, 16] {
                    assert!(((px >> shift) & 255) <= px >> 24);
                }
            }
        }
        let (left, right) = (out[80 * 240 + 40], out[80 * 240 + 200]);
        assert!((left >> 16 & 255) > (right >> 16 & 255));
        assert!((left & 255) < (right & 255));
    }
}

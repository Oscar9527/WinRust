//! Small-radius blur for the Dock's opaque, quarter-resolution backdrop strip.

/// Applies three separable box filters with radii 2, 3, and 2.
///
/// `out` and `tmp` are scratch buffers; retaining them between calls avoids
/// allocations once they have reached the strip's size. RGB is blurred and
/// output alpha is always opaque.
pub(super) fn blur(src: &[u8], w: usize, h: usize, out: &mut Vec<u8>, tmp: &mut Vec<u8>) {
    let Some(len) = w.checked_mul(h).and_then(|pixels| pixels.checked_mul(4)) else {
        out.clear();
        tmp.clear();
        return;
    };
    if w == 0 || h == 0 || src.len() != len {
        out.clear();
        tmp.clear();
        return;
    }

    out.clear();
    out.extend_from_slice(src);
    tmp.resize(len, 0);

    for radius in [2usize, 3, 2] {
        blur_horizontal(out, tmp, w, h, radius);
        blur_vertical(tmp, out, w, h, radius);
    }
}

#[inline]
fn rounded_average(sum: u32, window: u32, half: u32) -> u8 {
    ((sum + half) / window).min(255) as u8
}

fn blur_horizontal(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let window = (radius * 2 + 1) as u32;
    let half = window / 2;
    for y in 0..h {
        let row = y * w;
        let mut sum = [0u32; 3];
        for dx in -(radius as isize)..=(radius as isize) {
            let x = dx.clamp(0, w as isize - 1) as usize;
            let off = (row + x) * 4;
            for c in 0..3 {
                sum[c] += src[off + c] as u32;
            }
        }

        for x in 0..w {
            let off = (row + x) * 4;
            for c in 0..3 {
                dst[off + c] = rounded_average(sum[c], window, half);
            }
            dst[off + 3] = 255;

            let old_x = x.saturating_sub(radius);
            let new_x = x.saturating_add(radius).saturating_add(1).min(w - 1);
            let old_off = (row + old_x) * 4;
            let new_off = (row + new_x) * 4;
            for c in 0..3 {
                sum[c] = sum[c] + src[new_off + c] as u32 - src[old_off + c] as u32;
            }
        }
    }
}

fn blur_vertical(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let window = (radius * 2 + 1) as u32;
    let half = window / 2;
    for x in 0..w {
        let mut sum = [0u32; 3];
        for dy in -(radius as isize)..=(radius as isize) {
            let y = dy.clamp(0, h as isize - 1) as usize;
            let off = (y * w + x) * 4;
            for c in 0..3 {
                sum[c] += src[off + c] as u32;
            }
        }

        for y in 0..h {
            let off = (y * w + x) * 4;
            for c in 0..3 {
                dst[off + c] = rounded_average(sum[c], window, half);
            }
            dst[off + 3] = 255;

            let old_y = y.saturating_sub(radius);
            let new_y = y.saturating_add(radius).saturating_add(1).min(h - 1);
            let old_off = (old_y * w + x) * 4;
            let new_off = (new_y * w + x) * 4;
            for c in 0..3 {
                sum[c] = sum[c] + src[new_off + c] as u32 - src[old_off + c] as u32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::blur;

    fn naive(src: &[u8], w: usize, h: usize) -> Vec<u8> {
        let mut cur = src.to_vec();
        for px in cur.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let mut tmp = vec![0u8; src.len()];
        for radius in [2usize, 3, 2] {
            let window = (radius * 2 + 1) as u32;
            let half = window / 2;
            for y in 0..h {
                for x in 0..w {
                    let mut sum = [0u32; 3];
                    for dx in -(radius as isize)..=(radius as isize) {
                        let sx = (x as isize + dx).clamp(0, w as isize - 1) as usize;
                        let off = (y * w + sx) * 4;
                        for c in 0..3 {
                            sum[c] += cur[off + c] as u32;
                        }
                    }
                    let off = (y * w + x) * 4;
                    for c in 0..3 {
                        tmp[off + c] = ((sum[c] + half) / window) as u8;
                    }
                    tmp[off + 3] = 255;
                }
            }
            for y in 0..h {
                for x in 0..w {
                    let mut sum = [0u32; 3];
                    for dy in -(radius as isize)..=(radius as isize) {
                        let sy = (y as isize + dy).clamp(0, h as isize - 1) as usize;
                        let off = (sy * w + x) * 4;
                        for c in 0..3 {
                            sum[c] += tmp[off + c] as u32;
                        }
                    }
                    let off = (y * w + x) * 4;
                    for c in 0..3 {
                        cur[off + c] = ((sum[c] + half) / window) as u8;
                    }
                    cur[off + 3] = 255;
                }
            }
        }
        cur
    }

    #[test]
    fn uniform_rgb_is_preserved_and_alpha_is_opaque() {
        let mut src = vec![0u8; 13 * 7 * 4];
        for px in src.chunks_exact_mut(4) {
            px.copy_from_slice(&[37, 129, 244, 12]);
        }
        let mut out = Vec::new();
        let mut tmp = Vec::new();
        blur(&src, 13, 7, &mut out, &mut tmp);
        for px in out.chunks_exact(4) {
            assert_eq!(px, &[37, 129, 244, 255]);
        }
    }

    #[test]
    fn impulse_is_symmetric_and_matches_reference() {
        let (w, h) = (17, 15);
        let mut src = vec![0u8; w * h * 4];
        let center = ((h / 2) * w + w / 2) * 4;
        src[center..center + 4].copy_from_slice(&[255, 160, 80, 0]);
        let mut out = Vec::new();
        let mut tmp = Vec::new();
        blur(&src, w, h, &mut out, &mut tmp);
        assert_eq!(out, naive(&src, w, h));
        for y in 0..h {
            for x in 0..w {
                let p = (y * w + x) * 4;
                let mirror_x = (y * w + (w - 1 - x)) * 4;
                let mirror_y = ((h - 1 - y) * w + x) * 4;
                assert_eq!(&out[p..p + 3], &out[mirror_x..mirror_x + 3]);
                assert_eq!(&out[p..p + 3], &out[mirror_y..mirror_y + 3]);
            }
        }
    }

    #[test]
    fn matches_naive_for_varied_pixels_and_tiny_sizes() {
        for (w, h) in [(1, 1), (1, 8), (9, 1), (2, 3), (7, 5), (31, 17)] {
            let mut src = vec![0u8; w * h * 4];
            for (i, byte) in src.iter_mut().enumerate() {
                *byte = ((i * 137 + 41) % 256) as u8;
            }
            let mut out = Vec::new();
            let mut tmp = Vec::new();
            blur(&src, w, h, &mut out, &mut tmp);
            assert_eq!(out, naive(&src, w, h), "dimensions {w}x{h}");
        }
    }

    #[test]
    fn invalid_dimensions_clear_outputs() {
        let mut out = vec![1, 2, 3];
        let mut tmp = vec![4, 5, 6];
        blur(&[0; 4], 0, 1, &mut out, &mut tmp);
        assert!(out.is_empty());
        assert!(tmp.is_empty());
        blur(&[0; 4], 2, 2, &mut out, &mut tmp);
        assert!(out.is_empty());
        assert!(tmp.is_empty());
    }
}

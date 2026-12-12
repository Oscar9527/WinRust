//! Apple macOS-style frosted-glass volume HUD (`topbar_volhud`).
use super::*;
use windows_sys::Win32::Graphics::GdiPlus::{GdipAddPathLine, GdipDrawPath, GdipSetPenLineJoin, LineJoinRound};

const HUD_INNER: i32 = 168;
const HUD_PAD: i32 = 16;
const HUD_RAD: i32 = 26;
const HUD_LIFT: i32 = 72;
const HUD_SEGS: usize = 16;

const TIMER_ANIM: usize = 1;
const FADE_IN_MS: f32 = 110.0;
const HOLD_MS: u64 = 1350;
const FADE_OUT_MS: f32 = 260.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Hidden,
    FadeIn,
    Hold,
    FadeOut,
}

struct HudDib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
}

impl HudDib {
    const fn empty() -> Self {
        Self { dc: null_mut(), bmp: null_mut(), old: null_mut(), bits: null_mut(), w: 0, h: 0 }
    }
    unsafe fn ensure(&mut self, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        if !self.dc.is_null() && self.w == w && self.h == h {
            return true;
        }
        self.release();
        let Some((dc, bmp, old, bits)) = create_pargb_dib(null_mut(), w, h) else {
            return false;
        };
        self.dc = dc;
        self.bmp = bmp;
        self.old = old;
        self.bits = bits;
        self.w = w;
        self.h = h;
        true
    }
    unsafe fn release(&mut self) {
        if !self.dc.is_null() {
            if !self.old.is_null() {
                SelectObject(self.dc, self.old);
            }
            if !self.bmp.is_null() {
                DeleteObject(self.bmp as _);
            }
            DeleteDC(self.dc);
        }
        *self = Self::empty();
    }
}

struct HudBackdrop {
    bw: i32,
    bh: i32,
    blur: Vec<u8>,
}

thread_local! {
    static VOLHUD_HW: Cell<HWND> = const { Cell::new(null_mut()) };
    static VOL_DIB: RefCell<HudDib> = const { RefCell::new(HudDib::empty()) };
    static VOL_BG: RefCell<Option<HudBackdrop>> = const { RefCell::new(None) };
    static VOL_DARK: Cell<bool> = const { Cell::new(true) };
    static VOL_VAL: Cell<i32> = const { Cell::new(0) };
    static VOL_MUTED: Cell<bool> = const { Cell::new(false) };
    static VOL_PHASE: Cell<Phase> = const { Cell::new(Phase::Hidden) };
    static VOL_T0: Cell<u64> = const { Cell::new(0) };
    static VOL_HOLD_UNTIL: Cell<u64> = const { Cell::new(0) };
    static VOL_ALPHA: Cell<u8> = const { Cell::new(0) };
}

/// Maps `0..=100` volume & mute state to the classic 16-segment macOS HUD bar.
pub(crate) fn volume_segments(vol: i32, muted: bool) -> usize {
    if muted || vol <= 0 {
        0
    } else {
        ((vol.clamp(0, 100) as usize * HUD_SEGS + 99) / 100).clamp(1, HUD_SEGS)
    }
}

/// Screen `(x, y, win_w, win_h)` for the volume HUD, centered horizontally and clear of the bar.
pub(crate) fn hud_rect(sw: i32, sh: i32, bar_top_y: i32, at_top: bool, inner: i32, pad: i32, lift: i32) -> (i32, i32, i32, i32) {
    let win_w = inner + 2 * pad;
    let win_h = inner + 2 * pad;
    let x = ((sw - win_w) / 2).clamp(4, (sw - win_w - 4).max(4));
    let y = if at_top {
        ((sh * 72 / 100) - inner / 2 - pad).clamp((bar_top_y + lift - pad).max(4), (sh - win_h - 4).max(4))
    } else {
        (bar_top_y - lift - inner - pad).clamp(4, (sh - win_h - 4).max(4))
    };
    (x, y, win_w, win_h)
}

unsafe fn current_hud_rect() -> (i32, i32, i32, i32, i32, i32) {
    let sw = GetSystemMetrics(SM_CXSCREEN).max(1);
    let sh = GetSystemMetrics(SM_CYSCREEN).max(1);
    let inner = sc(HUD_INNER);
    let pad = sc(HUD_PAD);
    let (x, y, w, h) = hud_rect(sw, sh, bar_top(), at_top(), inner, pad, sc(HUD_LIFT));
    (x, y, w, h, inner, pad)
}

fn colorref_luma(c: u32) -> f64 {
    let [r, g, b] = colorref_rgb(c);
    0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64
}

unsafe fn capture_hud_backdrop(fx: i32, fy: i32, fw: i32, fh: i32) {
    if !(glass() || clear()) || fw <= 0 || fh <= 0 {
        VOL_BG.with_borrow_mut(|b| *b = None);
        VOL_DARK.set(colorref_luma(pal().bg) < 128.0);
        return;
    }
    let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN).max(1), GetSystemMetrics(SM_CYSCREEN).max(1));
    let _ = with_blurred_wallpaper(sw, sh, |_, _, _| ());
    let bw = (fw / 2).max(1) as usize;
    let bh = (fh / 2).max(1) as usize;
    let mut down = Vec::new();
    {
        let wall = WALL_RAW.lock().unwrap().clone();
        fill_strip_from_wall(wall.as_deref(), fx, fy, fw, fh, bw, bh, &mut down);
    }
    if glass() {
        let windows = collect_overlapping_windows(fx, fy, fw, fh);
        let mut pdc: HDC = null_mut();
        let mut pbmp: HBITMAP = null_mut();
        let mut pold: HGDIOBJ = null_mut();
        let (mut pw_w, mut pw_h) = (0, 0);
        let mut pbits: *mut u32 = null_mut();
        for (w, wr, fr) in windows.into_iter().take(3) {
            let ww = wr.right - wr.left;
            let wh = wr.bottom - wr.top;
            if ww <= 0 || wh <= 0 || ww > 8192 || wh > 8192 {
                continue;
            }
            if pdc.is_null() || pw_w != ww || pw_h != wh {
                if !pdc.is_null() {
                    SelectObject(pdc, pold);
                    DeleteObject(pbmp as _);
                    DeleteDC(pdc);
                    pdc = null_mut();
                }
                if let Some((dc, bmp, old, bits)) = create_pargb_dib(null_mut(), ww, wh) {
                    pdc = dc;
                    pbmp = bmp;
                    pold = old;
                    pbits = bits;
                    pw_w = ww;
                    pw_h = wh;
                } else {
                    continue;
                }
            }
            let y0 = (fr.top.max(fy) - wr.top).clamp(0, wh);
            let y1 = (fr.bottom.min(fy + fh) - wr.top).clamp(y0, wh);
            if y1 > y0 {
                std::ptr::write_bytes(pbits.add((y0 * ww) as usize), 0, ((y1 - y0) * ww) as usize);
            }
            if windows_sys::Win32::Storage::Xps::PrintWindow(w, pdc, 2) == 0 {
                continue;
            }
            let win_pxs = std::slice::from_raw_parts(pbits, (ww * wh) as usize);
            let _ = composite_window_into_strip(win_pxs, ww, wh, wr.left, wr.top, fr, fx, fy, bw, bh, &mut down);
        }
        if !pdc.is_null() {
            SelectObject(pdc, pold);
            DeleteObject(pbmp as _);
            DeleteDC(pdc);
        }
    }
    let mut blur = Vec::new();
    let mut tmp = Vec::new();
    box_blur_rgba_into(&down, bw, bh, 14, &mut blur, &mut tmp);
    boost_vibrancy_bgra(&mut blur, 1.35, 0.0);
    let mut luma_sum = 0.0f64;
    let mut luma_cnt = 0usize;
    for px in blur.chunks_exact(4).step_by(2) {
        luma_sum += 0.2126 * px[2] as f64 + 0.7152 * px[1] as f64 + 0.0722 * px[0] as f64;
        luma_cnt += 1;
    }
    let avg_luma = if luma_cnt > 0 { luma_sum / luma_cnt as f64 } else { 200.0 };
    VOL_DARK.set(avg_luma < 148.0);
    VOL_BG.with_borrow_mut(|slot| {
        *slot = Some(HudBackdrop { bw: bw as i32, bh: bh as i32, blur });
    });
}

unsafe fn paint_hud_shell(bits: *mut u32, win_w: i32, win_h: i32, pad: i32, inner: i32, glass_mode: bool, dark: bool) {
    if bits.is_null() || win_w <= 0 || win_h <= 0 {
        return;
    }
    let pxs = std::slice::from_raw_parts_mut(bits, (win_w * win_h) as usize);
    pxs.fill(0);
    let (rx, ry, rw, rh) = (pad as f32, pad as f32, inner as f32, inner as f32);
    let rad = sc(HUD_RAD) as f32;
    let sh_off_y = sc(6) as f32;
    let sh_sigma = (sc(8) as f32).max(2.5);
    let sh_peak = if dark { 0.42 } else { 0.24 };
    let body_alpha = if glass_mode {
        if dark { 0.80 } else { 0.84 }
    } else {
        0.92
    };
    let refract_w = (sc(12) as f32).min(rad * 0.65);
    let refract_shift = sc(5) as f32;
    let fallback_bg = if glass_mode {
        if dark { [24.0f32, 32.0, 44.0] } else { [240.0f32, 245.0, 252.0] }
    } else {
        colorref_rgb(pal().bg)
    };
    let solid_line = colorref_rgb(pal().line);

    VOL_BG.with_borrow(|bg_slot| {
        let bg = if glass_mode { bg_slot.as_ref().filter(|b| !b.blur.is_empty()) } else { None };
        for y in 0..win_h {
            let py = y as f32 + 0.5;
            let vt = ((py - ry) / rh).clamp(0.0, 1.0);
            let frost_w = if dark {
                0.28 * (1.0 - vt) + 0.38 * vt
            } else {
                0.42 * (1.0 - vt) + 0.50 * vt
            };
            let sheen = (1.0 - vt / 0.30).clamp(0.0, 1.0);
            let sheen_add = if dark { 15.0 * sheen * sheen } else { 10.0 * sheen * sheen };
            let row = (y * win_w) as usize;
            for x in 0..win_w {
                let px_c = x as f32 + 0.5;
                let (d, nx, ny) = sdf_rounded_rect(px_c, py, rx, ry, rw, rh, rad);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                let sh_a = if d <= -sh_off_y {
                    sh_peak
                } else {
                    let (d_sh, _, _) = sdf_rounded_rect(px_c, py - sh_off_y, rx, ry, rw, rh, rad);
                    let sh_d = d_sh.max(0.0) / sh_sigma;
                    if sh_d < 3.6 { sh_peak * (-0.5 * sh_d * sh_d).exp() } else { 0.0 }
                };
                if cov <= 0.0 && sh_a <= 0.002 {
                    continue;
                }
                if cov <= 0.0 {
                    pxs[row + x as usize] = pack_pargb(0.0, 0.0, 0.0, sh_a);
                    continue;
                }
                let (mut r, mut g, mut bl) = if let Some(b) = bg {
                    let sx_scale = b.bw as f32 / win_w.max(1) as f32;
                    let sy_scale = b.bh as f32 / win_h.max(1) as f32;
                    let (sample, edge_lift) = if d > -refract_w && d < 0.0 {
                        let edge_t = (1.0 - (-d / refract_w)).clamp(0.0, 1.0);
                        let bend = edge_t * edge_t;
                        let shift = bend * refract_shift;
                        let disp = bend * 0.9;
                        let sx = px_c - nx * shift;
                        let sy = py - ny * shift;
                        let sr = sample_bgra_bilinear(&b.blur, b.bw, b.bh, (sx - nx * disp) * sx_scale, (sy - ny * disp) * sy_scale)[0];
                        let sg = sample_bgra_bilinear(&b.blur, b.bw, b.bh, sx * sx_scale, sy * sy_scale)[1];
                        let sb = sample_bgra_bilinear(&b.blur, b.bw, b.bh, (sx + nx * disp) * sx_scale, (sy + ny * disp) * sy_scale)[2];
                        ([sr, sg, sb], bend * if dark { 14.0 } else { 10.0 })
                    } else {
                        (sample_bgra_bilinear(&b.blur, b.bw, b.bh, px_c * sx_scale, py * sy_scale), 0.0)
                    };
                    let hash = ((x as u32).wrapping_mul(73856093) ^ (y as u32).wrapping_mul(19349663)) & 0xFF;
                    let grain = (hash as f32 / 255.0 - 0.5) * 1.8;
                    let base_tint = if dark { [22.0f32, 30.0, 42.0] } else { [246.0f32, 249.0, 254.0] };
                    (
                        sample[0] * (1.0 - frost_w) + base_tint[0] * frost_w + sheen_add + edge_lift + grain,
                        sample[1] * (1.0 - frost_w) + base_tint[1] * frost_w + sheen_add + edge_lift + grain,
                        sample[2] * (1.0 - frost_w) + base_tint[2] * frost_w + sheen_add + edge_lift + grain,
                    )
                } else if glass_mode {
                    (fallback_bg[0] + sheen_add, fallback_bg[1] + sheen_add, fallback_bg[2] + sheen_add)
                } else {
                    (fallback_bg[0] + sheen_add * 0.4, fallback_bg[1] + sheen_add * 0.4, fallback_bg[2] + sheen_add * 0.4)
                };
                let rim_band = (1.0 - (d + 0.85).abs() / 1.35).clamp(0.0, 1.0);
                if rim_band > 0.0 {
                    if glass_mode {
                        let ny_top = (-ny).max(0.0);
                        let nx_abs = nx.abs();
                        let ny_bot = ny.max(0.0);
                        let dir_w = (0.28 + ny_top * ny_top.sqrt().sqrt() * 0.72 + nx_abs * nx_abs.sqrt() * 0.48 + ny_bot * ny_bot.sqrt() * 0.36).min(1.0);
                        let spec = rim_band * dir_w * if dark { 0.42 } else { 0.78 };
                        r += (255.0 - r) * spec;
                        g += (255.0 - g) * spec;
                        bl += (255.0 - bl) * spec;
                        if d > -0.85 {
                            let outer_dark = (1.0 - d.abs() / 0.85).clamp(0.0, 1.0) * if dark { 0.28 } else { 0.14 };
                            r += (16.0 - r) * outer_dark;
                            g += (22.0 - g) * outer_dark;
                            bl += (34.0 - bl) * outer_dark;
                        }
                    } else {
                        let edge = rim_band * 0.65;
                        r += (solid_line[0] - r) * edge;
                        g += (solid_line[1] - g) * edge;
                        bl += (solid_line[2] - bl) * edge;
                    }
                }
                let fg_a = body_alpha * cov;
                let out_a = fg_a + sh_a * (1.0 - fg_a);
                pxs[row + x as usize] = if out_a <= 0.002 {
                    0
                } else {
                    let s = fg_a / out_a;
                    pack_pargb(r * s, g * s, bl * s, out_a)
                };
            }
        }
    });
}

fn colorref_to_argb(c: u32, alpha: u8) -> u32 {
    let r = c & 0xFF;
    let g = (c >> 8) & 0xFF;
    let b = (c >> 16) & 0xFF;
    ((alpha as u32) << 24) | (r << 16) | (g << 8) | b
}

unsafe fn draw_apple_speaker(gp: *mut GpGraphics, cx: f32, cy: f32, s: f32, ink_rgb: u32, bg_halo_argb: u32, vol: i32, muted: bool) {
    if gp.is_null() {
        return;
    }
    let argb_ink = colorref_to_argb(ink_rgb, 245);
    let argb_dim = colorref_to_argb(ink_rgb, if vol <= 0 || muted { 120 } else { 58 });
    let waves: usize = if muted || vol <= 0 {
        0
    } else if vol <= 33 {
        1
    } else if vol <= 66 {
        2
    } else {
        3
    };
    let shift_x = if muted || vol <= 0 { -2.0 * s } else { -11.5 * s };
    let sx = cx + shift_x;
    let sy = cy;

    // Rounded speaker cone silhouette (fill + round-joined stroke for Apple SF Symbols softness)
    let pts = [
        (sx - 17.5 * s, sy - 7.0 * s),
        (sx - 17.5 * s, sy + 7.0 * s),
        (sx - 8.5 * s, sy + 7.0 * s),
        (sx + 4.5 * s, sy + 18.0 * s),
        (sx + 6.5 * s, sy + 18.0 * s),
        (sx + 6.5 * s, sy - 18.0 * s),
        (sx + 4.5 * s, sy - 18.0 * s),
        (sx - 8.5 * s, sy - 7.0 * s),
    ];
    let mut path: *mut GpPath = null_mut();
    GdipCreatePath(FillModeAlternate, &mut path);
    if !path.is_null() {
        for w in pts.windows(2) {
            GdipAddPathLine(path, w[0].0, w[0].1, w[1].0, w[1].1);
        }
        GdipClosePathFigure(path);
        let fill_argb = argb_ink;
        let mut br: *mut GpSolidFill = null_mut();
        GdipCreateSolidFill(fill_argb, &mut br);
        if !br.is_null() {
            GdipFillPath(gp, br as *mut GpBrush, path);
            GdipDeleteBrush(br as *mut GpBrush);
        }
        let mut edge_pen: *mut GpPen = null_mut();
        GdipCreatePen1(fill_argb, (3.2 * s).max(1.5), UnitPixel, &mut edge_pen);
        if !edge_pen.is_null() {
            GdipSetPenLineJoin(edge_pen, LineJoinRound);
            GdipSetPenStartCap(edge_pen, LineCapRound);
            GdipSetPenEndCap(edge_pen, LineCapRound);
            GdipDrawPath(gp, edge_pen, path);
            GdipDeletePen(edge_pen);
        }
        GdipDeletePath(path);
    }

    let wave_cx = sx + 7.5 * s;
    if muted {
        // Subtle cutout gap halo then crisp SF-style slash across the speaker
        let (x1, y1, x2, y2) = (sx - 15.0 * s, sy - 20.0 * s, sx + 19.0 * s, sy + 20.0 * s);
        let mut halo_pen: *mut GpPen = null_mut();
        GdipCreatePen1(bg_halo_argb, (6.2 * s).max(3.0), UnitPixel, &mut halo_pen);
        if !halo_pen.is_null() {
            GdipSetPenStartCap(halo_pen, LineCapRound);
            GdipSetPenEndCap(halo_pen, LineCapRound);
            GdipDrawLine(gp, halo_pen, x1, y1, x2, y2);
            GdipDeletePen(halo_pen);
        }
        let mut slash_pen: *mut GpPen = null_mut();
        GdipCreatePen1(argb_ink, (3.2 * s).max(1.6), UnitPixel, &mut slash_pen);
        if !slash_pen.is_null() {
            GdipSetPenStartCap(slash_pen, LineCapRound);
            GdipSetPenEndCap(slash_pen, LineCapRound);
            GdipDrawLine(gp, slash_pen, x1, y1, x2, y2);
            GdipDeletePen(slash_pen);
        }
        return;
    }

    // Concentric sound wave arcs (active arcs crisp + muted track arcs subtle)
    let radii = [8.5 * s, 16.0 * s, 23.5 * s];
    let sweeps = [(-38.0f32, 76.0f32), (-44.0f32, 88.0f32), (-48.0f32, 96.0f32)];
    for (idx, (&r, &(start, sweep))) in radii.iter().zip(sweeps.iter()).enumerate() {
        let lit = idx < waves;
        let col = if lit { argb_ink } else { argb_dim };
        let w = (if lit { 3.3 * s } else { 2.6 * s }).max(1.4);
        let mut pen: *mut GpPen = null_mut();
        GdipCreatePen1(col, w, UnitPixel, &mut pen);
        if !pen.is_null() {
            GdipSetPenStartCap(pen, LineCapRound);
            GdipSetPenEndCap(pen, LineCapRound);
            GdipDrawArc(gp, pen, wave_cx - r, sy - r, r * 2.0, r * 2.0, start, sweep);
            GdipDeletePen(pen);
        }
    }
}

unsafe fn render_hud_dib(vol: i32, muted: bool, force_glass: bool) -> bool {
    let (_, _, win_w, win_h, inner, pad) = current_hud_rect();
    let ok = VOL_DIB.with_borrow_mut(|dib| {
        if !dib.ensure(win_w, win_h) {
            return false;
        }
        let glass_mode = force_glass || glass() || clear();
        let dark = VOL_DARK.get();
        paint_hud_shell(dib.bits, win_w, win_h, pad, inner, glass_mode, dark);

        let dc = dib.dc;
        let mut gp: *mut GpGraphics = null_mut();
        if GdipCreateFromHDC(dc, &mut gp) != 0 || gp.is_null() {
            return false;
        }
        GdipSetSmoothingMode(gp, SmoothingModeAntiAlias);
        GdipSetPixelOffsetMode(gp, PixelOffsetModeHalf);
        GdipSetTextRenderingHint(gp, TextRenderingHintAntiAlias);
        FRAME_GP.set((dc, gp));
        let _frame_guard = FrameGpGuard;
        let _pargb_guard = PargbGuard::enter();
        let _no_sh = TextNoShadowGuard::enter();

        let (ink, dim_ink, accent_seg, track_bg, track_lit, track_dim) = if glass_mode {
            if dark {
                (rgb(250, 252, 255), rgb(198, 210, 228), rgb(255, 255, 255), 0x3600_0000u32, 0xF5FF_FFFFu32, 0x38FF_FFFFu32)
            } else {
                (rgb(22, 28, 40), rgb(72, 84, 106), rgb(24, 30, 44), 0x1E00_0000u32, 0xEC18_1E2Cu32, 0x2618_1E2Cu32)
            }
        } else if dark {
            (pal().text, pal().dim, pal().text, 0x4200_0000u32, 0xF0FF_FFFFu32, 0x36FF_FFFFu32)
        } else {
            (pal().text, pal().dim, pal().text, 0x2000_0000u32, 0xEB18_1E2Cu32, 0x2618_1E2Cu32)
        };
        let _ = accent_seg;
        let halo_argb = if dark { 0xEC1B_2432 } else { 0xF0E6_ECF4 };

        // 1. Apple speaker vector icon in the upper center
        let s = (sc(100) as f32 / 100.0).max(0.8);
        let spk_ink = if muted { mix(ink, dim_ink, 0.35) } else { ink };
        draw_apple_speaker(gp, (pad + inner / 2) as f32, (pad + sc(58)) as f32, s, spk_ink, halo_argb, vol, muted);

        // 2. Smooth GDI+ percentage or mute label
        let lbl = if muted {
            t!("Без звука", "Muted", ja: "消音", pt: "Sem áudio", zh: "已静音").to_string()
        } else {
            format!("{}%", vol.clamp(0, 100))
        };
        let face = wide(ui_face());
        let f_pct = CreateFontW(-sc(15), 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let of = SelectObject(dc, f_pct);
        SetBkMode(dc, TRANSPARENT as i32);
        let lbl_rc = RECT {
            left: pad + sc(12),
            top: pad + sc(98),
            right: pad + inner - sc(12),
            bottom: pad + sc(124),
        };
        text(dc, &lbl, lbl_rc, if muted { dim_ink } else { ink }, DT_CENTER);
        SelectObject(dc, of);
        DeleteObject(f_pct);

        // 3. Classic macOS 16-segment horizontal volume meter
        let bar_l = pad + sc(20);
        let bar_r = pad + inner - sc(20);
        let bar_w = (bar_r - bar_l).max(HUD_SEGS as i32 * 3);
        let bar_t = pad + sc(134);
        let bar_b = pad + sc(148);
        let seg_pad = sc(2).max(1);
        let seg_t = bar_t + seg_pad;
        let seg_b = bar_b - seg_pad;
        let seg_rad = (seg_b - seg_t).max(2);

        // Outer pill track well
        let tr_rad = (bar_b - bar_t).max(2);
        fill_a(
            dc,
            RECT { left: bar_l - sc(2), top: bar_t, right: bar_r + sc(2), bottom: bar_b },
            rgb(((track_bg >> 16) & 0xFF) as u8, ((track_bg >> 8) & 0xFF) as u8, (track_bg & 0xFF) as u8),
            ((track_bg >> 24) & 0xFF) as u8,
            tr_rad,
        );

        let lit_n = volume_segments(vol, muted);
        let inner_w = bar_w - sc(4);
        let x_start = bar_l + sc(2);
        let gap = sc(2).max(1);
        for i in 0..HUD_SEGS {
            let x0 = x_start + (i as i32 * inner_w) / HUD_SEGS as i32;
            let x1 = x_start + (((i + 1) as i32 * inner_w) / HUD_SEGS as i32) - gap;
            let sx0 = x0;
            let sx1 = x1.max(sx0 + 2);
            let argb = if i < lit_n { track_lit } else { track_dim };
            let cr = ((argb >> 16) & 0xFF) as u8;
            let cg = ((argb >> 8) & 0xFF) as u8;
            let cb = (argb & 0xFF) as u8;
            let ca = ((argb >> 24) & 0xFF) as u8;
            fill_a(dc, RECT { left: sx0, top: seg_t, right: sx1, bottom: seg_b }, rgb(cr, cg, cb), ca, seg_rad);
        }
        true
    });
    ok
}

unsafe fn commit_hud_frame(hw: HWND, x: i32, y: i32, alpha: u8) {
    if hw.is_null() {
        return;
    }
    VOL_DIB.with_borrow(|dib| {
        if dib.dc.is_null() || dib.w <= 0 || dib.h <= 0 {
            return;
        }
        let mut dst = POINT { x, y };
        let mut sz = SIZE { cx: dib.w, cy: dib.h };
        let mut src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(hw, null_mut(), &mut dst, &mut sz, dib.dc, &mut src, 0, &blend, ULW_ALPHA);
    });
}

unsafe fn step(hw: HWND) {
    let now = now_ms();
    match VOL_PHASE.get() {
        Phase::Hidden => {
            KillTimer(hw, TIMER_ANIM);
        }
        Phase::FadeIn => {
            let p = ((now.saturating_sub(VOL_T0.get())) as f32 / FADE_IN_MS).clamp(0.0, 1.0);
            let a = (ease(p) * 255.0).round().clamp(1.0, 255.0) as u8;
            VOL_ALPHA.set(a);
            let (x, y, _, _, _, _) = current_hud_rect();
            commit_hud_frame(hw, x, y, a);
            if p >= 1.0 {
                VOL_PHASE.set(Phase::Hold);
            }
        }
        Phase::Hold => {
            if now >= VOL_HOLD_UNTIL.get() {
                VOL_PHASE.set(Phase::FadeOut);
                VOL_T0.set(now);
            }
        }
        Phase::FadeOut => {
            let p = ((now.saturating_sub(VOL_T0.get())) as f32 / FADE_OUT_MS).clamp(0.0, 1.0);
            let a = ((1.0 - ease(p)) * 255.0).round().clamp(0.0, 255.0) as u8;
            VOL_ALPHA.set(a);
            if p >= 1.0 || a == 0 {
                KillTimer(hw, TIMER_ANIM);
                VOL_PHASE.set(Phase::Hidden);
                VOL_ALPHA.set(0);
                ShowWindow(hw, SW_HIDE);
            } else {
                let (x, y, _, _, _, _) = current_hud_rect();
                commit_hud_frame(hw, x, y, a);
            }
        }
    }
}

unsafe extern "system" fn wndproc(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER if wp == TIMER_ANIM => {
            step(hw);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        _ => DefWindowProcW(hw, msg, wp, lp),
    }
}

/// Registers and creates the hidden click-through volume HUD window.
pub(crate) unsafe fn init(hi: HINSTANCE) {
    if !VOLHUD_HW.get().is_null() {
        return;
    }
    let cls = wide("topbar_volhud");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: hi,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: cls.as_ptr(),
        ..zeroed()
    };
    RegisterClassW(&wc);
    let hw = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
        cls.as_ptr(),
        null(),
        WS_POPUP,
        0,
        0,
        1,
        1,
        null_mut(),
        null_mut(),
        hi,
        null(),
    );
    VOLHUD_HW.set(hw);
}

/// Shows or updates the Apple-style volume HUD without stealing focus.
pub(crate) unsafe fn show(vol: i32, muted: bool) {
    let hw = VOLHUD_HW.get();
    if hw.is_null() {
        return;
    }
    let now = now_ms();
    let was_hidden = VOL_PHASE.get() == Phase::Hidden || IsWindowVisible(hw) == 0;
    VOL_VAL.set(vol);
    VOL_MUTED.set(muted);
    VOL_HOLD_UNTIL.set(now + HOLD_MS);

    let (x, y, win_w, win_h, _, _) = current_hud_rect();
    if was_hidden {
        capture_hud_backdrop(x, y, win_w, win_h);
    }
    if !render_hud_dib(vol, muted, false) {
        return;
    }

    if was_hidden {
        VOL_PHASE.set(Phase::FadeIn);
        VOL_T0.set(now);
        VOL_ALPHA.set(16);
        SetWindowPos(hw, HWND_TOPMOST, x, y, win_w, win_h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        commit_hud_frame(hw, x, y, 16);
    } else {
        VOL_PHASE.set(Phase::Hold);
        VOL_ALPHA.set(255);
        SetWindowPos(hw, HWND_TOPMOST, x, y, win_w, win_h, SWP_NOACTIVATE);
        commit_hud_frame(hw, x, y, 255);
    }
    SetTimer(hw, TIMER_ANIM, 15, None);
}

/// Immediately hides the volume HUD (used before fullscreen transitions).
pub(crate) unsafe fn hide() {
    let hw = VOLHUD_HW.get();
    if hw.is_null() {
        return;
    }
    KillTimer(hw, TIMER_ANIM);
    VOL_PHASE.set(Phase::Hidden);
    VOL_ALPHA.set(0);
    if IsWindowVisible(hw) != 0 {
        ShowWindow(hw, SW_HIDE);
    }
}

/// Destroys the volume HUD window and releases its GDI surfaces.
pub(crate) unsafe fn destroy() {
    hide();
    let hw = VOLHUD_HW.replace(null_mut());
    if !hw.is_null() {
        DestroyWindow(hw);
    }
    VOL_DIB.with_borrow_mut(|dib| dib.release());
    VOL_BG.with_borrow_mut(|bg| *bg = None);
}

/// Renders the volume HUD over a synthetic dark/light wallpaper and dumps a 24-bit BMP for visual inspection.
pub(crate) unsafe fn dump_hud_bmp(vol: i32, muted: bool, dark: bool, out_path: &str) -> bool {
    let (_, _, win_w, win_h, _, _) = current_hud_rect();
    let mut bg_full = vec![0u8; (win_w * win_h * 4) as usize];
    for y in 0..win_h {
        let vt = y as f32 / win_h.max(1) as f32;
        for x in 0..win_w {
            let ht = x as f32 / win_w.max(1) as f32;
            let (r, g, b) = if dark {
                (22.0 + 24.0 * ht, 28.0 + 18.0 * vt, 42.0 + 36.0 * (1.0 - vt))
            } else {
                (96.0 + 110.0 * ht * (1.0 - 0.25 * vt), 165.0 + 60.0 * (1.0 - vt), 220.0 + 28.0 * vt)
            };
            let idx = ((y * win_w + x) * 4) as usize;
            bg_full[idx] = b.clamp(0.0, 255.0) as u8;
            bg_full[idx + 1] = g.clamp(0.0, 255.0) as u8;
            bg_full[idx + 2] = r.clamp(0.0, 255.0) as u8;
            bg_full[idx + 3] = 255;
        }
    }
    let bw = (win_w / 2).max(1) as usize;
    let bh = (win_h / 2).max(1) as usize;
    let mut down = vec![0u8; bw * bh * 4];
    for y in 0..bh {
        let sy = (y * 2).min(win_h as usize - 1);
        for x in 0..bw {
            let sx = (x * 2).min(win_w as usize - 1);
            let si = (sy * win_w as usize + sx) * 4;
            let di = (y * bw + x) * 4;
            down[di..di + 4].copy_from_slice(&bg_full[si..si + 4]);
        }
    }
    let mut blur = Vec::new();
    let mut tmp = Vec::new();
    box_blur_rgba_into(&down, bw, bh, 12, &mut blur, &mut tmp);
    VOL_DARK.set(dark);
    VOL_BG.with_borrow_mut(|slot| {
        *slot = Some(HudBackdrop { bw: bw as i32, bh: bh as i32, blur });
    });

    if !render_hud_dib(vol, muted, true) {
        return false;
    }

    let stride = ((win_w * 3 + 3) & !3) as usize;
    let img_sz = stride * win_h as usize;
    let mut bmp = vec![0u8; 54 + img_sz];
    bmp[0..2].copy_from_slice(b"BM");
    bmp[2..6].copy_from_slice(&((54 + img_sz) as u32).to_le_bytes());
    bmp[10..14].copy_from_slice(&54u32.to_le_bytes());
    bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
    bmp[18..22].copy_from_slice(&win_w.to_le_bytes());
    bmp[22..26].copy_from_slice(&(-win_h).to_le_bytes());
    bmp[26..28].copy_from_slice(&1u16.to_le_bytes());
    bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
    bmp[34..38].copy_from_slice(&(img_sz as u32).to_le_bytes());

    let res = VOL_DIB.with_borrow(|dib| {
        if dib.bits.is_null() || dib.w != win_w || dib.h != win_h {
            return false;
        }
        let pxs = std::slice::from_raw_parts(dib.bits, (win_w * win_h) as usize);
        for y in 0..win_h as usize {
            let row_off = 54 + y * stride;
            for x in 0..win_w as usize {
                let p = pxs[y * win_w as usize + x];
                let a = ((p >> 24) & 0xFF) as f32 / 255.0;
                let fr = ((p >> 16) & 0xFF) as f32;
                let fg = ((p >> 8) & 0xFF) as f32;
                let fb = (p & 0xFF) as f32;
                let bi = (y * win_w as usize + x) * 4;
                let br = bg_full[bi + 2] as f32;
                let bg = bg_full[bi + 1] as f32;
                let bb = bg_full[bi] as f32;
                bmp[row_off + x * 3] = (fb + bb * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
                bmp[row_off + x * 3 + 1] = (fg + bg * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
                bmp[row_off + x * 3 + 2] = (fr + br * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
            }
        }
        std::fs::write(out_path, &bmp).is_ok()
    });
    VOL_DIB.with_borrow_mut(|dib| dib.release());
    res
}

#[cfg(test)]
mod tests {
    use super::{hud_rect, volume_segments};

    #[test]
    fn volume_segments_maps_bounds_and_mute() {
        assert_eq!(volume_segments(0, false), 0);
        assert_eq!(volume_segments(37, true), 0);
        assert_eq!(volume_segments(100, true), 0);
        assert_eq!(volume_segments(1, false), 1);
        assert_eq!(volume_segments(37, false), 6);
        assert_eq!(volume_segments(50, false), 8);
        assert_eq!(volume_segments(100, false), 16);
    }

    #[test]
    fn hud_rect_centers_horizontally_and_clears_dock() {
        let (x, y, w, h) = hud_rect(1920, 1080, 1030, false, 168, 16, 72);
        assert_eq!((w, h), (200, 200));
        assert_eq!(x, 860);
        assert_eq!(y, 1030 - 72 - 168 - 16);
        assert!(y + 16 + 168 <= 1030 - 72);

        let (xt, yt, wt, ht) = hud_rect(1920, 1080, 48, true, 168, 16, 72);
        assert_eq!((wt, ht), (200, 200));
        assert_eq!(xt, 860);
        assert!(yt > 48 + 72 - 16);
    }
}

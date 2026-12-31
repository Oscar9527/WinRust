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

thread_local! {
    static VOLHUD_HW: Cell<HWND> = const { Cell::new(null_mut()) };
    static VOL_DIB: RefCell<HudDib> = const { RefCell::new(HudDib::empty()) };
    static VOL_BG: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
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

fn set_backdrop(x:i32,y:i32,w:i32,h:i32,image:Option<glass_panel::Backdrop>) {
    let mut pixels=vec![0;w as usize*h as usize];
    glass_panel::render(&mut pixels,w,h,sc(HUD_PAD),sc(HUD_RAD) as f32,(x,y),image.as_ref());
    VOL_BG.set(pixels);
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

unsafe fn render_hud_dib(vol: i32, muted: bool) -> bool {
    let (_, _, win_w, win_h, inner, pad) = current_hud_rect();
    let ok = VOL_DIB.with_borrow_mut(|dib| {
        if !dib.ensure(win_w, win_h) {
            return false;
        }
        let pixels=std::slice::from_raw_parts_mut(dib.bits,win_w as usize*win_h as usize);
        GdiFlush();
        VOL_BG.with_borrow(|cached| {
            if pixels.len()==cached.len() {pixels.copy_from_slice(cached);}
            else {glass_panel::render(pixels,win_w,win_h,pad,sc(HUD_RAD) as f32,(0,0),None);}
        });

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

        let (ink,dim_ink)=(rgb(22,28,40),rgb(72,84,106));
        let (track_bg,track_lit,track_dim)=(0x1E00_0000u32,0xEC18_1E2Cu32,0x2618_1E2Cu32);
        let halo_argb=0xF0E6_ECF4;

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
                VOL_BG.set(Vec::new());
                VOL_DIB.with_borrow_mut(|dib| dib.release());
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
        set_backdrop(x,y,win_w,win_h,glass_panel::capture(x,y,win_w,win_h));
    }
    if !render_hud_dib(vol, muted) {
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
    VOL_BG.set(Vec::new());
    VOL_DIB.with_borrow_mut(|dib|dib.release());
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
    VOL_BG.set(Vec::new());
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
    set_backdrop(0,0,win_w,win_h,Some(glass_panel::Backdrop{cap_x:0,cap_y:0,cap_w:win_w,cap_h:win_h,bw:bw as i32,bh:bh as i32,blur}));

    if !render_hud_dib(vol, muted) {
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

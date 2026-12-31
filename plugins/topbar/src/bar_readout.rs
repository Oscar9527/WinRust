//! Reuse the small transparent labels while the Dock moves. Background,
//! hover and press feedback remain part of the current frame.
use super::*;
use fly::FlyDib;

pub(super) struct Labels {
    key: Option<u64>,
    image: FlyDib,
}

impl Labels {
    pub const fn empty() -> Self {
        Self { key: None, image: FlyDib::empty() }
    }
    pub unsafe fn draw(&mut self, dc: HDC, rect: RECT, content: u64, draw: impl Fn(HDC, RECT)) {
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        if w <= 0 || h <= 0 {
            return;
        }
        if !pargb_dc() {
            draw(dc, rect);
            return;
        }
        let key = key_of((w, h, FONTS.get().1, content));
        let Some((layer, bits)) = self.image.ensure(dc, w, h) else {
            self.key = None;
            draw(dc, rect);
            return;
        };
        if self.key != Some(key) {
            self.key = None;
            GdiFlush();
            std::ptr::write_bytes(bits, 0, w as usize * h as usize);
            let mut gp = null_mut();
            if GdipCreateFromHDC(layer, &mut gp) != 0 || gp.is_null() {
                draw(dc, rect);
                return;
            }
            GdipSetTextRenderingHint(gp, TextRenderingHintAntiAlias);
            GdipSetPixelOffsetMode(gp, PixelOffsetModeHalf);
            GdipSetSmoothingMode(gp, SmoothingModeAntiAlias);
            let previous = FRAME_GP.replace((layer, gp));
            let old = GetCurrentObject(layer, OBJ_FONT as u32);
            draw(layer, RECT { left: 0, top: 0, right: w, bottom: h });
            SelectObject(layer, old);
            FRAME_GP.set(previous);
            GdipDeleteGraphics(gp);
            self.key = Some(key);
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        if GdiAlphaBlend(dc, rect.left, rect.top, w, h, layer, 0, 0, w, h, blend) == 0 {
            draw(dc, rect);
        }
    }
}

thread_local! {
    static SYSTEM:RefCell<Labels>=const{RefCell::new(Labels::empty())};
    static CLOCK_LABELS:RefCell<Labels>=const{RefCell::new(Labels::empty())};
}

pub(super) unsafe fn system(dc: HDC, rect: RECT) {
    let lang = lang_name();
    let key = key_of((&lang, net(), VOL.get(), BAT.get(), bar_ink(), pal().dim, pal().bg));
    SYSTEM.with_borrow_mut(|s| {
        s.draw(dc, rect, key, |dc, r| {
            let [f_txt, _, f_glyph, _] = bar_fonts();
            let mid = (r.top + r.bottom) / 2;
            let cell = |x: i32, w: i32| RECT { left: r.left + x, right: r.left + x + w, ..r };
            let x_wifi = sc(SYS_LANG);
            SelectObject(dc, f_txt);
            text(dc, &lang, cell(0, sc(SYS_LANG)), bar_ink(), DT_CENTER);
            net_icon(dc, r.left + x_wifi + sc(SYS_WIFI) / 2, mid, icon_sc(17), f_glyph);
            SelectObject(dc, f_glyph);
            let (vol, muted) = VOL.get();
            let vg = if muted || vol == 0 {
                "\u{E74F}"
            } else if vol < 34 {
                "\u{E993}"
            } else if vol < 67 {
                "\u{E994}"
            } else {
                "\u{E995}"
            };
            let xv = x_wifi + sc(SYS_WIFI);
            text(dc, vg, cell(xv, sc(SYS_VOL)), if muted { BAD } else { bar_ink() }, DT_CENTER);
            let (pct, ac) = BAT.get();
            if pct < 0 {
                return;
            }
            let bat_local = xv + sc(SYS_VOL);
            let x = r.left + bat_local;
            let col = if ac {
                GOOD
            } else if pct <= 15 {
                BAD
            } else {
                bar_ink()
            };
            let (bw, bh) = (icon_sc(SYS_BAT_W), icon_sc(11));
            let by = mid - bh / 2;
            fill(dc, RECT { left: x, top: by, right: x + bw, bottom: by + bh }, col, sc(4));
            fill_a(
                dc,
                RECT { left: x + sc(1), top: by + sc(1), right: x + bw - sc(1), bottom: by + bh - sc(1) },
                rgb(242, 245, 250),
                200,
                sc(3),
            );
            let fw = ((bw - sc(4)) * pct / 100).max(sc(1));
            fill(
                dc,
                RECT { left: x + sc(2), top: by + sc(2), right: x + sc(2) + fw, bottom: by + bh - sc(2) },
                col,
                sc(2),
            );
            fill(
                dc,
                RECT { left: x + bw + sc(1), top: by + sc(3), right: x + bw + sc(3), bottom: by + bh - sc(3) },
                col,
                sc(1),
            );
            SelectObject(dc, f_txt);
            text(dc, &format!("{pct}%"), cell(bat_local + bw + sc(8), sc(SYS_BAT_PCT)), bar_ink(), DT_LEFT);
        })
    });
}

pub(super) unsafe fn clock(dc: HDC, rect: RECT) {
    let time = clock_texts();
    let key = key_of((&time, bar_ink(), bar_dim()));
    CLOCK_LABELS.with_borrow_mut(|s| {
        s.draw(dc, rect, key, |dc, r| {
            let [_, small, _, bold] = bar_fonts();
            let mid = (r.top + r.bottom) / 2;
            SelectObject(dc, bold);
            text(dc, &time.0, RECT { bottom: mid + sc(1), ..r }, bar_ink(), DT_CENTER);
            SelectObject(dc, small);
            text(dc, &time.1, RECT { top: mid - sc(1), ..r }, bar_dim(), DT_CENTER);
        })
    });
}

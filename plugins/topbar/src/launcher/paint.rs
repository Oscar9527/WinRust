use super::*;
use fly::FlyDib;

const INK: u32 = rgb(24, 32, 48);
const DIM: u32 = rgb(73, 87, 109);
const BLUE: u32 = rgb(0, 106, 232);
const SNOW: u32 = rgb(255, 255, 255);

pub(super) struct Surface {
    pub layout: Layout,
    background: Option<glass_panel::Backdrop>,
    initialized: bool,
    frame: FlyDib,
    animation: FlyDib,
    last_animation: Option<u64>,
    dirty: Option<RECT>,
    fonts: [HFONT; 6],
    pub started: u64,
}
impl Drop for Surface {
    fn drop(&mut self) {
        // text_size selects its font into the frame. Release that DC before
        // deleting the handles, and evict only this launcher's GDI+ fonts.
        self.frame = FlyDib::empty();
        for f in self.fonts {
            GP_TEXT_RES.with_borrow_mut(|pool| {
                pool.fonts.remove(&(f as usize));
            });
            unsafe {
                DeleteObject(f as _);
            }
        }
    }
}
impl Surface {
    pub unsafe fn new(l: Layout) -> Self {
        let mk = |size, weight, face: &str| {
            CreateFontW(-l.s(size), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, wide(face).as_ptr())
        };
        let face = ui_face();
        let glyph = i18n::style::icon_face();
        Self {
            layout: l,
            background: glass_panel::capture(l.x, l.y, l.w, l.h),
            initialized: false,
            frame: FlyDib::empty(),
            animation: FlyDib::empty(),
            last_animation: None,
            dirty: None,
            fonts: [
                mk(13, 400, face),
                mk(16, 600, face),
                mk(15, 400, face),
                mk(17, 400, glyph),
                mk(13, 400, glyph),
                mk(12, 400, face),
            ],
            started: 0,
        }
    }
    pub fn input_font(&self) -> HFONT {
        self.fonts[2]
    }
    pub unsafe fn present(&mut self, hw: HWND, elapsed: u64) -> bool {
        let l = self.layout;
        let Some((dc, _)) = self.frame.ensure(null_mut(), l.w, l.h) else {
            return false;
        };
        let active = elapsed < 190;
        // A scaled frame (including the final return to 1:1) covers the whole window.
        // Only apply partial damage to an already presented, unscaled surface.
        let dirty = self.dirty.take().filter(|_| !active && self.last_animation.is_none());
        // Icon notifications and the frame timer may land on the same tick.
        // The next scheduled frame includes all updates, even when skipped here.
        if active && self.last_animation.is_some_and(|last| elapsed.saturating_sub(last) < 8) {
            return true;
        }
        let t = (elapsed as f32 / 190.).min(1.);
        let ease = 1. - (1. - t).powi(3);
        let mut blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let mut image = dc;
        if active && let Some((anim, bits)) = self.animation.ensure(null_mut(), l.w, l.h) {
            // The expansion only grows. Clear the scratch margins once
            // and let each larger SRCCOPY overwrite the previous frame.
            if elapsed == 0 || self.last_animation.is_none() {
                GdiFlush();
                std::ptr::write_bytes(bits, 0, (l.w * l.h) as usize);
            }
            self.last_animation = Some(elapsed);
            // Keep the screen centre still while content expands on both axes.
            let k = 0.69 + 0.31 * ease;
            let w = (l.w as f32 * k).round() as i32;
            let h = (l.h as f32 * k).round() as i32;
            // Same-format premultiplied 32-bit DIBs. Copy alpha as a channel
            // during scaling; UpdateLayeredWindow does the actual blending.
            SetStretchBltMode(anim, COLORONCOLOR);
            if StretchBlt(anim, (l.w - w) / 2, (l.h - h) / 2, w, h, dc, 0, 0, l.w, l.h, SRCCOPY) != 0 {
                image = anim;
                blend.SourceConstantAlpha = (52. + 203. * ease) as u8;
            }
        } else {
            self.animation = FlyDib::empty();
            self.last_animation = None;
        }
        let p = POINT { x: l.x, y: l.y };
        let sz = SIZE { cx: l.w, cy: l.h };
        let src = POINT::default();
        let updated = dirty.is_some_and(|region| {
            let info = UPDATELAYEREDWINDOWINFO {
                cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                pptDst: &p,
                psize: &sz,
                hdcSrc: image,
                pptSrc: &src,
                pblend: &blend,
                dwFlags: ULW_ALPHA,
                prcDirty: &region,
                ..Default::default()
            };
            UpdateLayeredWindowIndirect(hw, &info) != 0
        });
        if !updated {
            UpdateLayeredWindow(hw, null_mut(), &p, &sz, image, &src, 0, &blend, ULW_ALPHA);
        }
        active
    }
}

struct Canvas<'a> {
    dc: HDC,
    l: Layout,
    fonts: [HFONT; 6],
    hits: &'a mut Vec<(RECT, Act)>,
    hot: Act,
    damage: Damage<'a>,
}
impl Canvas<'_> {
    unsafe fn label(&self, r: RECT, title: &str, font: usize, color: u32, align: u32) {
        let old = SelectObject(self.dc, self.fonts[font] as _);
        text(self.dc, title, r, color, align);
        SelectObject(self.dc, old);
    }
    unsafe fn tile(&mut self, rc: RECT, a: Act, radius: i32, alpha: u8) {
        if self.damage.full() {
            self.hits.push((rc, a));
        }
        let a = if self.hot == a { 205 } else { alpha };
        if a != 0 {
            fill_a(self.dc, rc, SNOW, a, self.l.s(radius * 2));
        }
    }
    unsafe fn control(&mut self, rc: RECT, a: Act, icon: &str) {
        self.tile(rc, a, 10, 104);
        self.label(rc, icon, 4, if self.hot == a { BLUE } else { DIM }, DT_CENTER);
    }
    unsafe fn pager(&mut self, y: i32, page: usize, pages: usize, pinned: bool) {
        if pages <= 1 {
            return;
        }
        let l = self.l;
        let r = |x, w| l.rect(x, y, w, 28);
        self.label(r(533, 96), &format!("{} / {}", page + 1, pages), 5, DIM, DT_RIGHT);
        self.control(r(640, 28), Act::Page(pinned, -1), "\u{e76b}");
        self.control(r(676, 28), Act::Page(pinned, 1), "\u{e76c}");
    }
    unsafe fn icon(&self, lib: &Library, index: usize, x: i32, y: i32, size: i32) {
        let drawn =
            lib.icons.get(&index).is_some_and(|image| image.draw(self.dc, self.l.s(x), self.l.s(y), self.l.s(size)));
        if !drawn {
            let app = &lib.apps[index];
            let rc = self.l.rect(x, y, size, size);
            fill_a(self.dc, rc, rgb(64, 136, 230), 184, self.l.s(size / 4));
            self.label(rc, &app.name.chars().take(1).collect::<String>(), 1, SNOW, DT_CENTER);
        }
    }
}

#[derive(Clone, Copy)]
enum Damage<'a> {
    Full,
    Field,
    Hover(Act),
    Icons(&'a [usize]),
}
impl Damage<'_> {
    fn full(self) -> bool {
        matches!(self, Self::Full)
    }
    fn touches(self, hot: Act, i: usize) -> bool {
        let on = |a| a == Act::Launch(i) || a == Act::Pin(i);
        match self {
            Self::Full => true,
            Self::Field => false,
            Self::Hover(old) => on(old) || on(hot),
            Self::Icons(items) => items.contains(&i),
        }
    }
}

// Four rows fit on the smallest layout. Reserve the top row for pinned
// apps only when some are installed and the search field is empty.
fn cell(pinned: bool, has_pins: bool, index: usize) -> (i32, i32) {
    let left = 24 + (index % COLS) as i32 * 116;
    let row = (index / COLS) as i32;
    let y = if pinned {
        119
    } else if has_pins {
        259 + row * 100
    } else {
        131 + row * 109
    };
    (left + 2, y)
}

/// Keep word groups together on two lines. The native CJK line breaker
/// can otherwise strand the last character of a mixed-language name.
fn caption(name: &str, width: i32, measure: impl Fn(&str) -> i32) -> std::borrow::Cow<'_, str> {
    let original = std::borrow::Cow::Borrowed(name);
    if !name.contains(' ') || name.len() > 200 {
        return original;
    }
    let measured = measure(name);
    if measured <= width || measured > 2 * width + measure(" ") {
        return original;
    }
    let best = name
        .match_indices(' ')
        .filter_map(|(at, _)| {
            let (first, rest) = name.split_at(at);
            let (a, b) = (first.trim_end(), rest.trim_start());
            if a.is_empty() || b.is_empty() {
                return None;
            }
            let (left, right) = (measure(a), measure(b));
            (left <= width && right <= width).then_some(((left - right).abs(), a, b))
        })
        .min_by_key(|v| v.0);
    best.map_or(original, |(_, a, b)| std::borrow::Cow::Owned(format!("{a}\n{b}")))
}

impl Canvas<'_> {
    unsafe fn search(&mut self, query: &str, has_focus: bool, composing: bool, selection: field::Selection) {
        let l = self.l;
        let r = |x, y, w, h| l.rect(x, y, w, h);
        let field = r(36, 32, 672, 44);
        let dc = self.dc;
        fill_a(dc, r(35, 31, 674, 46), rgb(52, 103, 164), 32, l.s(33));
        fill_a(dc, field, SNOW, 212, l.s(31));
        if self.damage.full() {
            self.hits.push((field, Act::Search));
        }
        self.label(r(43, 32, 38, 44), "\u{e721}", 3, BLUE, DT_CENTER);
        let (x, _, w, _) = layout::SEARCH;
        let search = r(x, 32, w, 44);
        let mut caret_x = search.left - l.s(2);
        if query.is_empty() {
            if !composing {
                let msg = if has_focus {
                    t!("Поиск приложений","Search apps",ja:"アプリを検索",pt:"Pesquisar aplicativos",zh:"搜索应用")
                } else {
                    t!("Нажмите для поиска","Click to search",ja:"クリックして検索",pt:"Clique para pesquisar",zh:"单击此处搜索应用")
                };
                self.label(search, msg, 2, rgb(99, 111, 133), DT_LEFT);
            }
            let esc = r(650, 41, 44, 26);
            if self.damage.full() {
                self.hits.push((esc, Act::Dismiss));
            }
            fill_a(dc, esc, DIM, if self.hot == Act::Dismiss { 48 } else { 20 }, l.s(13));
            self.label(esc, "Esc", 5, if self.hot == Act::Dismiss { BLUE } else { DIM }, DT_CENTER);
        } else {
            let visible =
                selection.layout(query, search.right - search.left - l.s(4), |s| text_size(dc, self.fonts[2], s).0);
            if selection.selected() && visible.right > visible.left {
                fill_a(
                    dc,
                    RECT {
                        left: search.left + visible.left,
                        right: search.left + visible.right,
                        top: search.top + l.s(10),
                        bottom: search.bottom - l.s(10),
                    },
                    BLUE,
                    60,
                    l.s(3),
                );
            }
            let old = SelectObject(dc, self.fonts[2]);
            draw_text_glass_raw(dc, visible.text, search, INK, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(dc, old);
            caret_x = (search.left + visible.right + l.s(1)).min(search.right);
            self.control(r(663, 39, 30, 30), Act::Clear, "\u{e711}");
        }
        if has_focus && !selection.selected() && !composing {
            fill_a(
                dc,
                RECT { left: caret_x, top: l.s(44), right: caret_x + l.s(2).max(1), bottom: l.s(64) },
                BLUE,
                220,
                1,
            );
        }
    }
    unsafe fn heading(&mut self, grid: &Grid, pins: bool, filtering: bool) {
        let title = if pins {
            t!("Закреплено","Pinned",ja:"ピン留め済み",pt:"Fixados",zh:"已固定")
        } else if filtering {
            t!("Результаты","Search results",ja:"検索結果",pt:"Resultados",zh:"搜索结果")
        } else {
            t!("Приложения","Applications",ja:"アプリケーション",pt:"Aplicativos",zh:"应用程序")
        };
        let y = if !pins && grid.has_pins() { 224 } else { 87 };
        let r = self.l.rect(41, y, 480, 32);
        self.label(r, title, 1, INK, DT_LEFT);
        let left = r.left + text_size(self.dc, self.fonts[1], title).0 + self.l.s(11);
        self.label(RECT { left, ..r }, &grid.count(pins).to_string(), 5, DIM, DT_LEFT);
        self.pager(y + 2, grid.page(pins), grid.pages(pins), pins);
    }
    unsafe fn app(&mut self, lib: &Library, i: usize, x: i32, y: i32, selected: bool, pinned: bool) {
        let l = self.l;
        let rc = l.rect(x + 1, y + 1, 110, 94);
        let hot = self.hot == Act::Pin(i) || self.hot == Act::Launch(i);
        if self.damage.full() {
            self.hits.push((rc, Act::Launch(i)));
        }
        if selected || hot {
            let (color, alpha) = if hot { (SNOW, 165) } else { (rgb(46, 137, 249), 39) };
            fill_a(self.dc, rc, color, alpha, l.s(28));
        }
        let size = if pinned { 41 } else { 37 };
        self.icon(lib, i, x + (112 - size) / 2, y + 7, size);
        let label = l.rect(x + 4, y + size + 11, 104, 38);
        let font = SelectObject(self.dc, self.fonts[5]);
        let text =
            caption(&lib.apps[i].name, label.right - label.left - l.s(6), |s| text_size(self.dc, self.fonts[5], s).0);
        draw_text_glass_raw(self.dc, &text, label, INK, DT_CENTER | DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS);
        SelectObject(self.dc, font);
        let pin = l.rect(x + 81, y + 6, 25, 25);
        if self.damage.full() {
            self.hits.push((pin, Act::Pin(i)));
        }
        if hot || selected {
            if self.hot == Act::Pin(i) {
                fill_a(self.dc, pin, BLUE, 34, l.s(16));
            }
            let fixed = pinned || lib.pins.contains(&lib.apps[i].target);
            self.label(
                pin,
                if fixed { "\u{e77a}" } else { "\u{e718}" },
                4,
                if fixed || self.hot == Act::Pin(i) { BLUE } else { DIM },
                DT_CENTER,
            );
        }
    }
    unsafe fn footer(&mut self, lib: &Library, failed: bool) {
        let l = self.l;
        let r = |x, y, w, h| l.rect(x, y, w, h);
        if self.damage.full() {
            fill_a(self.dc, r(38, 557, 668, 1), DIM, 39, 0);
            self.tile(r(33, 570, 165, 38), Act::Settings, 13, 0);
            self.label(r(34, 570, 38, 38), "\u{e713}", 3, INK, DT_CENTER);
            self.label(
                r(74, 570, 122, 38),
                t!("Настройки Dock","Dock settings",ja:"Dock 設定",pt:"Ajustes do Dock",zh:"Dock 设置"),
                0,
                INK,
                DT_LEFT,
            );
            for (n, a, s) in [
                (0, Act::Folder, "\u{e838}"),
                (1, Act::System, "\u{e7f8}"),
                (2, Act::Restart, "\u{e777}"),
                (3, Act::Power, "\u{e7e8}"),
            ] {
                let b = r(511 + 52 * n + if n >= 2 { 8 } else { 0 }, 570, 38, 38);
                self.tile(b, a, 19, 105);
                self.label(b, s, 3, if self.hot == a { BLUE } else { INK }, DT_CENTER);
            }
            fill_a(self.dc, r(611, 578, 1, 22), DIM, 45, 0);
        }
        let hint = if failed {
            t!("Ошибка сохранения","Could not save pins",ja:"保存できません",pt:"Falha ao salvar",zh:"无法保存固定应用")
        } else {
            match self.hot {
                Act::Folder => catalog::utilities()[0].0,
                Act::System => {
                    t!("Параметры Windows","Windows settings",ja:"Windows の設定",pt:"Configurações do Windows",zh:"Windows 设置")
                }
                Act::Power => t!("Выключить","Shut down",ja:"シャットダウン",pt:"Desligar",zh:"关机"),
                Act::Restart => t!("Перезагрузить","Restart",ja:"再起動",pt:"Reiniciar",zh:"重启"),
                Act::Pin(i) if lib.pins.contains(&lib.apps[i].target) => {
                    t!("Открепить","Unpin",ja:"ピン留めを外す",pt:"Desafixar",zh:"取消固定")
                }
                Act::Pin(_) => t!("Закрепить","Pin",ja:"ピン留め",pt:"Fixar",zh:"固定到开始菜单"),
                Act::Launch(i) => &lib.apps[i].name,
                _ => "",
            }
        };
        self.label(r(204, 570, 292, 38), hint, 0, if failed { rgb(180, 50, 45) } else { DIM }, DT_CENTER);
    }
}

pub(super) unsafe fn render(m: &mut Menu) {
    repaint(m, Damage::Full);
}

pub(super) unsafe fn input(m: &mut Menu) {
    repaint(m, Damage::Field);
}

pub(super) unsafe fn hover(m: &mut Menu, old: Act) {
    let app = |a| matches!(a, Act::None | Act::Launch(_) | Act::Pin(_));
    if app(old) && app(m.hot) {
        repaint(m, Damage::Hover(old));
    } else {
        render(m);
    }
}

/// Icons can arrive after a page change. Refill the bounded queue even
/// when the completed icons belong to a different page. Skip presenting
/// the window entirely if none of the new pixels can be seen.
pub(super) unsafe fn icons_ready(m: &mut Menu, images: &[usize]) -> bool {
    let visible = [m.grid.visible(true), m.grid.visible(false)].concat();
    m.lib.show(&visible);
    if !images.iter().any(|i| visible.contains(i)) {
        return false;
    }
    repaint(m, Damage::Icons(images));
    true
}

fn picture_only(damage: Damage<'_>, hot: Act, selected: Option<usize>, i: usize) -> bool {
    matches!(damage, Damage::Icons(_)) && selected != Some(i) && hot != Act::Launch(i) && hot != Act::Pin(i)
}

// The source DC uses window-relative physical pixels, including the shadow.
fn extend_damage(bounds: &mut Option<RECT>, part: RECT) {
    if let Some(rect) = bounds {
        rect.left = rect.left.min(part.left);
        rect.top = rect.top.min(part.top);
        rect.right = rect.right.max(part.right);
        rect.bottom = rect.bottom.max(part.bottom);
    } else {
        *bounds = Some(part);
    }
}

unsafe fn repaint(m: &mut Menu, damage: Damage<'_>) {
    let l = m.surface.layout;
    let Some((dc, bits)) = m.surface.frame.ensure(null_mut(), l.w, l.h) else { return };
    GdiFlush();
    let pad = l.s(12);
    let panel = glass_panel::Panel {
        w: l.w,
        h: l.h,
        pad,
        radius: (pad as f32 * 2.35).round(),
        origin: (l.x, l.y),
        bg: m.surface.background.as_ref(),
    };
    let frame = std::slice::from_raw_parts_mut(bits, l.w as usize * l.h as usize);
    m.surface.dirty = None;
    if damage.full() {
        // The same window keeps its rounded outline for the entire session.
        let clip = if m.surface.initialized { l.rect(22, 26, 700, 586) } else { l.rect(0, 0, layout::W, layout::H) };
        panel.paint(frame, clip);
        m.surface.initialized = true;
        m.hits.clear();
    } else if matches!(damage, Damage::Field) {
        let clip = l.rect(32, 28, 680, 52);
        panel.paint(frame, clip);
        m.surface.dirty = Some(clip);
    } else {
        let mut restore = |rect: RECT| {
            panel.paint(frame, rect);
            extend_damage(&mut m.surface.dirty, rect);
        };
        for pin in [true, false] {
            for (n, &i) in m.grid.visible(pin).iter().enumerate() {
                if damage.touches(m.hot, i) {
                    let (x, y) = cell(pin, m.grid.has_pins(), n);
                    if picture_only(damage, m.hot, m.grid.selected, i) {
                        // Cover either icon size plus the antialiased fringe.
                        restore(l.rect(x + 32, y + 5, 48, 45));
                    } else {
                        restore(l.rect(x, y, 112, 96));
                    }
                }
            }
        }
        if !matches!(damage, Damage::Icons(_)) {
            restore(l.rect(202, 567, 296, 44));
        }
    }
    let _pargb = PargbGuard::enter();
    let _clean = TextNoShadowGuard::enter();
    let mut gp = null_mut();
    if GdipCreateFromHDC(dc, &mut gp) == 0 && !gp.is_null() {
        GdipSetSmoothingMode(gp, SmoothingModeAntiAlias);
        GdipSetPixelOffsetMode(gp, PixelOffsetModeHalf);
        GdipSetTextRenderingHint(gp, TextRenderingHintAntiAlias);
        GdipSetInterpolationMode(gp, InterpolationModeHighQualityBicubic);
        FRAME_GP.set((dc, gp));
    }
    let _gp = FrameGpGuard;
    let input = m.filtering();
    let mut c = Canvas { dc, l, fonts: m.surface.fonts, hits: &mut m.hits, hot: m.hot, damage };
    if matches!(damage, Damage::Full | Damage::Field) {
        c.search(&m.query, m.has_focus, m.composing, m.selection);
        if matches!(damage, Damage::Field) {
            return;
        }
        if m.grid.has_pins() {
            c.heading(&m.grid, true, false);
            fill_a(dc, l.rect(38, layout::PIN_BOTTOM, 668, 1), DIM, 34, 0);
        }
        c.heading(&m.grid, false, input);
        if m.grid.count(false) == 0 {
            let msg = if m.lib.loading {
                t!("Загрузка…","Loading applications…",ja:"アプリを読み込み中…",pt:"Carregando aplicativos…",zh:"正在读取应用…")
            } else if m.grid.has_pins() {
                t!("Все приложения закреплены","All apps are pinned",ja:"すべて固定済みです",pt:"Todos os aplicativos estão fixados",zh:"所有应用均已固定")
            } else {
                t!("Ничего не найдено","No matching apps",ja:"アプリが見つかりません",pt:"Nenhum aplicativo encontrado",zh:"没有找到匹配的应用")
            };
            c.label(l.rect(42, 302, 660, 56), msg, 2, DIM, DT_CENTER);
        }
    }
    for pin in [true, false] {
        for (n, &i) in m.grid.visible(pin).iter().enumerate() {
            if damage.touches(m.hot, i) {
                let (x, y) = cell(pin, m.grid.has_pins(), n);
                if picture_only(damage, m.hot, m.grid.selected, i) {
                    let size = if pin { 41 } else { 37 };
                    c.icon(&m.lib, i, x + (112 - size) / 2, y + 7, size);
                } else {
                    c.app(&m.lib, i, x, y, m.grid.selected == Some(i), pin);
                }
            }
        }
    }
    if !matches!(damage, Damage::Icons(_)) {
        c.footer(&m.lib, m.failed);
    }
    if damage.full() {
        let visible = [m.grid.visible(true), m.grid.visible(false)].concat();
        m.lib.show(&visible);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_upload_includes_both_hover_tiles_and_the_old_caption() {
        let mut bounds = None;
        for (left, top, right, bottom) in [(310, 119, 440, 215), (25, 339, 160, 435), (202, 567, 498, 611)] {
            extend_damage(&mut bounds, RECT { left, top, right, bottom });
        }
        let r = bounds.unwrap();
        assert_eq!((r.left, r.top, r.right, r.bottom), (25, 119, 498, 611));
    }
    #[test]
    fn cell_and_hover_regions_never_cover_a_divider_or_control() {
        for (pins, section, n, bottom) in [(true, true, 6, 218), (true, false, 18, 557), (false, false, 24, 557)] {
            for i in 0..n {
                let (x, y) = cell(section, pins, i);
                assert!(x >= 20 && x + 112 <= layout::W - 20);
                assert!(y >= 119 && y + 96 < bottom);
                if i >= 6 {
                    assert!(cell(section, pins, i - 6).1 + 96 < y);
                }
            }
        }
    }
    #[test]
    fn late_icons_preserve_selection_and_hover_without_touching_other_apps() {
        let damage = Damage::Icons(&[8, 14]);
        assert!(damage.touches(Act::None, 8));
        assert!(!damage.touches(Act::Launch(4), 4));
        assert!(picture_only(damage, Act::Launch(4), None, 14));
        assert!(!picture_only(damage, Act::Launch(8), None, 8));
        assert!(!picture_only(damage, Act::Pin(8), None, 8));
        assert!(!picture_only(damage, Act::None, Some(8), 8));
        assert!(!picture_only(Damage::Full, Act::None, None, 8));
    }
    #[test]
    fn wrapped_captions_keep_words_and_short_names_intact() {
        let size = |s: &str| s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
        assert_eq!(caption("Codex++ 管理工具", 14, size), "Codex++\n管理工具");
        assert_eq!(caption("Quick Tools", 14, size), "Quick Tools");
        assert_eq!(caption("AB Download Manager", 12, size), "AB Download\nManager");
        assert_eq!(caption("An unbreakableword", 8, size), "An unbreakableword");
        assert_eq!(caption("操作系统设置", 8, size), "操作系统设置");
    }
}

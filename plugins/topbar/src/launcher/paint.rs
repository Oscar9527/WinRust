use super::*;
use fly::FlyDib;

const INK: u32 = rgb(24, 32, 48);
const DIM: u32 = rgb(73, 87, 109);
const BLUE: u32 = rgb(0, 106, 232);
const SNOW: u32 = rgb(255, 255, 255);

pub(super) struct Surface {
    pub layout: Layout,
    background: Vec<u32>,
    frame: FlyDib,
    animation: FlyDib,
    fonts: [HFONT; 6],
    pub started: u64,
}
impl Drop for Surface {
    fn drop(&mut self) {
        for f in self.fonts {
            unsafe {
                DeleteObject(f as _);
            }
        }
    }
}
impl Surface {
    pub unsafe fn new(l: Layout) -> Self {
        let mk = |size, weight, face: &str| {
            CreateFontW(
                -l.s(size),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide(face).as_ptr(),
            )
        };
        let face = ui_face();
        let glyph = i18n::style::icon_face();
        Self {
            layout: l,
            background: fly::launcher_shell(l.x, l.y, l.w, l.h, l.s(12)),
            frame: FlyDib::empty(),
            animation: FlyDib::empty(),
            fonts: [
                mk(13, 400, face),
                mk(17, 600, face),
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
            GdiFlush();
            std::ptr::write_bytes(bits, 0, (l.w * l.h) as usize);
            // Keep the screen centre still while content expands on both axes.
            let k = 0.69 + 0.31 * ease;
            let w = (l.w as f32 * k).round() as i32;
            let h = (l.h as f32 * k).round() as i32;
            if GdiAlphaBlend(
                anim,
                (l.w - w) / 2,
                (l.h - h) / 2,
                w,
                h,
                dc,
                0,
                0,
                l.w,
                l.h,
                blend,
            ) != 0
            {
                image = anim;
                blend.SourceConstantAlpha = (52. + 203. * ease) as u8;
            }
        } else {
            self.animation = FlyDib::empty();
        }
        let p = POINT { x: l.x, y: l.y };
        let sz = SIZE { cx: l.w, cy: l.h };
        let src = POINT::default();
        UpdateLayeredWindow(hw, null_mut(), &p, &sz, image, &src, 0, &blend, ULW_ALPHA);
        active
    }
}

struct Canvas<'a> {
    dc: HDC,
    l: Layout,
    fonts: [HFONT; 6],
    hits: &'a mut Vec<(RECT, Act)>,
    hot: Act,
}
impl Canvas<'_> {
    unsafe fn label(&self, r: RECT, title: &str, font: usize, color: u32, align: u32) {
        let old = SelectObject(self.dc, self.fonts[font] as _);
        text(self.dc, title, r, color, align);
        SelectObject(self.dc, old);
    }
    unsafe fn tile(&mut self, rc: RECT, a: Act, radius: i32, alpha: u8) {
        self.hits.push((rc, a));
        let a = if self.hot == a { 230 } else { alpha };
        if a != 0 {
            fill_a(self.dc, rc, SNOW, a, self.l.s(radius * 2));
        }
    }
    unsafe fn control(&mut self, rc: RECT, a: Act, icon: &str) {
        self.tile(rc, a, 16, 88);
        self.label(
            rc,
            icon,
            4,
            if self.hot == a { BLUE } else { DIM },
            DT_CENTER,
        );
    }
    unsafe fn pager(&mut self, y: i32, page: usize, pages: usize, pinned: bool) {
        if pages <= 1 {
            return;
        }
        let l = self.l;
        let r = |x, w| l.rect(x, y, w, 28);
        self.label(
            r(493, 96),
            &format!("{} / {}", page + 1, pages),
            5,
            DIM,
            DT_RIGHT,
        );
        self.control(r(604, 28), Act::Page(pinned, -1), "\u{e76b}");
        self.control(r(640, 28), Act::Page(pinned, 1), "\u{e76c}");
    }
    unsafe fn icon(&self, lib: &Library, index: usize, x: i32, y: i32, size: i32) {
        let h = lib
            .icons
            .get(&index)
            .map(|v| v.0 as HICON)
            .unwrap_or(null_mut());
        if !h.is_null() {
            draw_icon(self.dc, self.l.s(x), self.l.s(y), h, self.l.s(size));
        } else {
            let app = &lib.apps[index];
            let rc = self.l.rect(x, y, size, size);
            fill_a(self.dc, rc, rgb(64, 136, 230), 184, self.l.s(size / 4));
            self.label(
                rc,
                &app.name.chars().take(1).collect::<String>(),
                1,
                SNOW,
                DT_CENTER,
            );
        }
    }
}

pub(super) unsafe fn render(m: &mut Menu) {
    let l = m.surface.layout;
    let Some((dc, bits)) = m.surface.frame.ensure(null_mut(), l.w, l.h) else {
        return;
    };
    GdiFlush();
    std::ptr::copy_nonoverlapping(
        m.surface.background.as_ptr(),
        bits,
        m.surface.background.len(),
    );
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
    let r = |x, y, w, h| l.rect(x, y, w, h);
    let input = m.filtering();
    let rows = m.rows();
    let per = rows * 2;
    let pinned = m.lib.pinned();
    let pc = pinned.len().div_ceil(PINS_PER_PAGE);
    m.pin_page = m.pin_page.min(pc.saturating_sub(1));
    let pages = m.results.len().div_ceil(per);
    m.page = m.page.min(pages.saturating_sub(1));
    m.hits.clear();
    let mut c = Canvas {
        dc,
        l,
        fonts: m.surface.fonts,
        hits: &mut m.hits,
        hot: m.hot,
    };
    let mut visible = Vec::with_capacity(per + 6);
    let field = r(37, 35, 634, 49);
    fill_a(dc, field, SNOW, 224, l.s(48));
    c.hits.push((field, Act::Search));
    c.label(r(45, 36, 40, 46), "\u{e721}", 3, BLUE, DT_CENTER);
    let msg = if m.has_focus {
        t!("Поиск приложений","Search apps",ja:"アプリを検索",pt:"Pesquisar aplicativos",zh:"搜索应用")
    } else {
        t!("Нажмите для поиска","Click to search",ja:"クリックして検索",pt:"Clique para pesquisar",zh:"单击此处搜索应用")
    };
    let search = r(91, 36, 508, 46);
    if m.query.is_empty() {
        if !m.composing {
            c.label(search, msg, 2, rgb(99, 111, 133), DT_LEFT);
        }
        if m.has_focus {
            c.label(r(609, 45, 42, 29), "Esc", 5, DIM, DT_CENTER);
        }
    } else {
        let mut shown = m.query.as_str();
        while shown.chars().count() > 1
            && text_size(dc, c.fonts[2], shown).0 > search.right - search.left - l.s(4)
        {
            shown = &shown[shown.chars().next().unwrap().len_utf8()..];
        }
        if m.selected_text {
            fill_a(
                dc,
                RECT {
                    right: (search.left + text_size(dc, c.fonts[2], shown).0).min(search.right),
                    top: search.top + l.s(10),
                    bottom: search.bottom - l.s(10),
                    ..search
                },
                BLUE,
                60,
                l.s(3),
            );
        }
        c.label(search, shown, 2, INK, DT_LEFT);
        c.control(r(624, 44, 31, 31), Act::Clear, "\u{e711}");
    }
    let caret = if m.query.is_empty() {
        search.left - l.s(3)
    } else {
        let prefix =
            String::from_utf16_lossy(&m.query.encode_utf16().take(m.caret).collect::<Vec<_>>());
        (search.left + text_size(dc, c.fonts[2], &prefix).0 + l.s(2)).min(search.right)
    };
    if m.has_focus && !m.selected_text && !m.composing {
        fill_a(
            dc,
            RECT {
                left: caret,
                top: l.s(49),
                right: caret + l.s(2).max(1),
                bottom: l.s(70),
            },
            BLUE,
            224,
            1,
        );
    }
    if !input {
        c.label(
            r(44, 100, 400, 32),
            t!("Закреплено","Pinned",ja:"ピン留め済み",pt:"Fixados",zh:"已固定"),
            1,
            INK,
            DT_LEFT,
        );
        c.pager(101, m.pin_page, pc, true);
        if pinned.is_empty() {
            let msg = if m.lib.loading {
                t!("Загрузка…","Loading apps…",ja:"読み込み中…",pt:"Carregando…",zh:"正在读取应用…")
            } else {
                t!("Закрепите приложение значком булавки","Pin an app using the pin next to its name",ja:"ピンを押してアプリを追加",pt:"Use o alfinete para fixar um aplicativo",zh:"点击应用旁的图钉，添加到这里")
            };
            c.label(r(44, 145, 620, 55), msg, 0, DIM, DT_CENTER);
        }
        for (n, &i) in pinned.iter().skip(m.pin_page * 6).take(6).enumerate() {
            let x = 37 + n as i32 * 106;
            let rc = r(x, 135, 104, 84);
            c.tile(rc, Act::Launch(i, true), 16, 0);
            visible.push(i);
            c.icon(&m.lib, i, x + 30, 142, 44);
            c.label(
                r(x + 6, 189, 92, 25),
                &m.lib.apps[i].name,
                5,
                INK,
                DT_CENTER,
            );
            if m.hot == Act::Launch(i, true) || m.hot == Act::Unpin(i) {
                c.control(r(x + 75, 135, 25, 25), Act::Unpin(i), "\u{e711}");
            }
        }
    }
    let header = if input { 102 } else { 231 };
    let title = if input {
        t!("Результаты","Search results",ja:"検索結果",pt:"Resultados",zh:"搜索结果")
    } else {
        t!("Все приложения","All apps",ja:"すべてのアプリ",pt:"Todos os aplicativos",zh:"所有应用")
    };
    let title_w = text_size(dc, c.fonts[1], title).0;
    c.label(r(44, header, 366, 30), title, 1, INK, DT_LEFT);
    let mut count = r(44, header, 399, 30);
    count.left += title_w + l.s(12);
    c.label(count, &m.results.len().to_string(), 0, DIM, DT_LEFT);
    c.pager(header + 1, m.page, pages, false);
    for (n, &i) in m.results.iter().skip(m.page * per).take(per).enumerate() {
        let x = 37 + (n as i32 % 2) * 323;
        let y = header + 40 + (n as i32 / 2) * if input { 50 } else { 55 };
        let h = if input { 45 } else { 49 };
        let rc = r(x, y, 311, h);
        let a = Act::Launch(i, false);
        let chosen = m.selected == Some(m.page * per + n);
        c.tile(rc, a, 14, 109);
        if chosen {
            fill_a(dc, rc, rgb(67, 153, 255), 47, l.s(28));
        }
        c.icon(&m.lib, i, x + 12, y + (h - 30) / 2, 30);
        visible.push(i);
        let app = &m.lib.apps[i];
        c.label(r(x + 53, y, 211, h), &app.name, 0, INK, DT_LEFT);
        let pin = r(x + 269, y + (h - 32) / 2, 32, 32);
        let fixed = m.lib.pins.contains(&app.target);
        c.tile(pin, Act::Pin(i), 12, 0);
        c.label(
            pin,
            if fixed { "\u{e77a}" } else { "\u{e718}" },
            4,
            if fixed || m.hot == Act::Pin(i) {
                BLUE
            } else {
                rgb(99, 116, 137)
            },
            DT_CENTER,
        );
    }
    if m.results.is_empty() && !m.lib.loading {
        c.label(r(44,290,620,56),t!("Ничего не найдено","No matching apps",ja:"アプリが見つかりません",pt:"Nenhum aplicativo encontrado",zh:"没有找到匹配的应用"),2,DIM,DT_CENTER);
    }
    fill_a(dc, r(42, 504, 624, 1), DIM, 38, 0);
    c.tile(r(36, 516, 159, 38), Act::Settings, 15, 0);
    c.label(r(38, 516, 38, 38), "\u{e713}", 3, INK, DT_CENTER);
    c.label(
        r(78, 516, 114, 38),
        t!("Настройки Dock","Dock settings",ja:"Dock 設定",pt:"Ajustes do Dock",zh:"Dock 设置"),
        0,
        INK,
        DT_LEFT,
    );
    if m.failed {
        c.label(r(200,517,292,36),t!("Ошибка сохранения","Could not save pins",ja:"保存できません",pt:"Falha ao salvar",zh:"无法保存固定应用"),0,rgb(182,53,49),DT_CENTER);
    } else {
        let hint = match m.hot {
            Act::Folder => catalog::utilities()[0].0,
            Act::System => {
                t!("Параметры Windows","Windows settings",ja:"Windows の設定",pt:"Configurações do Windows",zh:"Windows 设置")
            }
            Act::Power => t!("Выключить","Shut down",ja:"シャットダウン",pt:"Desligar",zh:"关机"),
            Act::Restart => t!("Перезагрузить","Restart",ja:"再起動",pt:"Reiniciar",zh:"重启"),
            Act::Pin(i) | Act::Unpin(i) if m.lib.pins.contains(&m.lib.apps[i].target) => {
                t!("Открепить","Unpin",ja:"ピン留めを外す",pt:"Desafixar",zh:"取消固定")
            }
            Act::Pin(_) => t!("Закрепить","Pin",ja:"ピン留め",pt:"Fixar",zh:"固定到开始菜单"),
            Act::Launch(i, _) => &m.lib.apps[i].name,
            _ => "",
        };
        c.label(r(199, 517, 277, 36), hint, 0, DIM, DT_CENTER);
    }
    for (n, a, s) in [
        (0, Act::Folder, "\u{e838}"),
        (1, Act::System, "\u{e7f8}"),
        (2, Act::Restart, "\u{e777}"),
        (3, Act::Power, "\u{e7e8}"),
    ] {
        let b = r(493 + 47 * n, 516, 37, 37);
        c.tile(b, a, 19, 98);
        c.label(b, s, 3, if m.hot == a { BLUE } else { INK }, DT_CENTER);
    }
    m.lib.show(&visible);
}

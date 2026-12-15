//! topbar: window cards with live DWM previews: the Alt+Tab grid and the previews above an app button (#92).
//! (split out of main.rs; shares its items through `super::*`)
use super::*;
use windows_sys::Win32::{
    Foundation::SIZE,
    Graphics::Dwm::{DWM_THUMBNAIL_PROPERTIES, DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties},
};

/// Card size and spacing before scaling (sc()).
pub(crate) const CARD_W: i32 = 220;
pub(crate) const CARD_H: i32 = 160;
pub(crate) const GAP: i32 = 10;
const TITLE: i32 = 28;

/// `n` cards of `cw` x `ch` in rows that fit `aw` x `ah`: the rows are balanced, a short last row is centered, and the
/// cards shrink (down to a third) when there are too many. Returns the card rects from (0,0) and the total width / height.
pub(crate) fn grid(n: usize, aw: i32, ah: i32, cw: i32, ch: i32, gap: i32) -> (Vec<RECT>, i32, i32) {
    if n == 0 {
        return (vec![], 0, 0);
    }
    let mut s = 1.0f32;
    let (w, h, rows, cols) = loop {
        let (w, h) = ((cw as f32 * s) as i32, (ch as f32 * s) as i32);
        let fit = ((aw + gap) / (w + gap)).max(1) as usize;
        let rows = n.div_ceil(fit);
        if rows as i32 * (h + gap) - gap <= ah || s < 0.35 {
            break (w, h, rows, n.div_ceil(rows));
        }
        s *= 0.9;
    };
    let (tw, th) = (cols as i32 * (w + gap) - gap, rows as i32 * (h + gap) - gap);
    let mut out = Vec::with_capacity(n);
    for r in 0..rows {
        let count = cols.min(n - r * cols);
        let x0 = (tw - (count as i32 * (w + gap) - gap)) / 2;
        for c in 0..count {
            let (x, y) = (x0 + c as i32 * (w + gap), r as i32 * (h + gap));
            out.push(RECT { left: x, top: y, right: x + w, bottom: y + h });
        }
    }
    (out, tw, th)
}

/// The little × in a card's top right corner.
pub(crate) fn close_rect(r: &RECT) -> RECT {
    let s = sc(TITLE) - sc(8);
    RECT { left: r.right - s - sc(4), top: r.top + sc(4), right: r.right - sc(4), bottom: r.top + sc(4) + s }
}

/// Where the preview goes inside a card: under the title row.
fn preview_area(r: &RECT) -> RECT {
    RECT { left: r.left + sc(8), top: r.top + sc(TITLE), right: r.right - sc(8), bottom: r.bottom - sc(8) }
}

pub(crate) fn card_at(rects: &[RECT], x: i32, y: i32) -> Option<usize> {
    rects.iter().position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
}

thread_local! {
    // Each popup owns copies of its icons until it is relaid out or closed.
    static CARD_ICONS: RefCell<HashMap<usize, Vec<HICON>>> = RefCell::new(HashMap::new());
    static CARD_EXE_ICONS: RefCell<HashMap<(String, i32), HICON>> = RefCell::new(HashMap::new());
    static CARD_TITLES: RefCell<HashMap<usize, Vec<String>>> = RefCell::new(HashMap::new());
}

pub(crate) unsafe fn clear_icon_cache() {
    CARD_EXE_ICONS.with_borrow_mut(|m| {
        for (_, ic) in m.drain() {
            if !ic.is_null() {
                DestroyIcon(ic);
            }
        }
    });
}

unsafe fn load_card_icon(w: HWND) -> HICON {
    let exe = exe_of(w);
    let px = sc(48);
    if !exe.is_empty() && !is_host(&exe) {
        let cached = CARD_EXE_ICONS.with_borrow(|m| m.get(&(exe.clone(), px)).copied());
        if let Some(ic) = cached {
            return if ic.is_null() { null_mut() } else { CopyIcon(ic) };
        }
        let fresh = item_icon(&exe, px);
        if !fresh.is_null() {
            CARD_EXE_ICONS.with_borrow_mut(|m| {
                if m.len() >= 128 {
                    for (_, old) in m.drain() {
                        if !old.is_null() {
                            DestroyIcon(old);
                        }
                    }
                }
                m.insert((exe, px), fresh);
            });
            return CopyIcon(fresh);
        }
    } else if exe.ends_with("applicationframehost.exe") {
        let sc_ic = store_icon(w);
        if !sc_ic.is_null() {
            return CopyIcon(sc_ic);
        }
    }
    let window_icon = icon_of(w);
    if window_icon.is_null() { null_mut() } else { CopyIcon(window_icon) }
}

unsafe fn window_title_of(w: HWND) -> String {
    let mut b = [0u16; 256];
    let n = GetWindowTextW(w, b.as_mut_ptr(), 256).max(0) as usize;
    String::from_utf16_lossy(&b[..n])
}

/// Live previews of `wins` drawn by DWM into `host` over the cards. 0 where there is none (minimized windows show
/// nothing in DWM: their card keeps the big icon painted underneath).
pub(crate) unsafe fn register(host: HWND, wins: &[HWND], rects: &[RECT]) -> Vec<isize> {
    let icons = wins.iter().map(|&w| load_card_icon(w)).collect();
    let titles = wins.iter().map(|&w| window_title_of(w)).collect();
    CARD_ICONS.with_borrow_mut(|all| { all.insert(host as usize, icons); });
    CARD_TITLES.with_borrow_mut(|all| { all.insert(host as usize, titles); });
    wins.iter().zip(rects).map(|(&w, r)| {
        let mut id = 0isize;
        if IsIconic(w) != 0 || DwmRegisterThumbnail(host, w, &mut id) != 0 {
            return 0;
        }
        let mut src = SIZE { cx: 0, cy: 0 };
        DwmQueryThumbnailSourceSize(id, &mut src);
        let a = preview_area(r);
        let (aw, ah) = ((a.right - a.left) as f32, (a.bottom - a.top) as f32);
        let k = if src.cx > 0 && src.cy > 0 { (aw / src.cx as f32).min(ah / src.cy as f32).min(1.0) } else { 1.0 };
        let (dw, dh) = ((src.cx as f32 * k) as i32, (src.cy as f32 * k) as i32);
        let (dx, dy) = (a.left + (aw as i32 - dw) / 2, a.top + (ah as i32 - dh) / 2);
        let p = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: RECT { left: dx, top: dy, right: dx + dw, bottom: dy + dh },
            rcSource: zeroed(),
            opacity: 255,
            fVisible: 1,
            fSourceClientAreaOnly: 0,
        };
        DwmUpdateThumbnailProperties(id, &p);
        id
    }).collect()
}

pub(crate) unsafe fn unregister(host: HWND, ids: &mut Vec<isize>) {
    CARD_TITLES.with_borrow_mut(|all| { all.remove(&(host as usize)); });
    if let Some(icons) = CARD_ICONS.with_borrow_mut(|all| all.remove(&(host as usize))) {
        for icon in icons {
            if !icon.is_null() {
                crate::evict_icon_cache(icon);
                DestroyIcon(icon);
            }
        }
    }
    ids.drain(..).filter(|&id| id != 0).for_each(|id| {
        DwmUnregisterThumbnail(id);
    });
}

/// Paints the cards (background, title row with icon and close box, big icon where DWM shows no preview) of `host`.
/// `sel` gets the accent ring.
pub(crate) unsafe fn paint(host: HWND, wins: &[HWND], rects: &[RECT], ids: &[isize], sel: Option<usize>) {
    let mut ps: PAINTSTRUCT = zeroed();
    let dc = BeginPaint(host, &mut ps);
    let mut r: RECT = zeroed();
    GetClientRect(host, &mut r);
    let (mem, bmp) = (CreateCompatibleDC(dc), CreateCompatibleBitmap(dc, r.right, r.bottom));
    let ob = SelectObject(mem, bmp);
    fill(mem, r, pal().line, sc(18));
    fill(mem, RECT { left: 1, top: 1, right: r.right - 1, bottom: r.bottom - 1 }, pal().bg, sc(18));
    let f = CreateFontW(-sc(12), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide(ui_face()).as_ptr());
    let of = SelectObject(mem, f);
    SetBkMode(mem, TRANSPARENT as i32);
    for (k, (&w, c)) in wins.iter().zip(rects).enumerate() {
        let on = sel == Some(k);
        if on {
            fill(mem, *c, pal().accent, sc(12));
        }
        fill(mem, RECT { left: c.left + sc(2), top: c.top + sc(2), right: c.right - sc(2), bottom: c.bottom - sc(2) }, if on { pal().active } else { pal().hover }, sc(10));
        let ic = CARD_ICONS.with_borrow(|all| all.get(&(host as usize)).and_then(|icons| icons.get(k)).copied().unwrap_or(null_mut()));
        let ic = if ic.is_null() { LoadIconW(null_mut(), IDI_APPLICATION) } else { ic };
        let t = sc(TITLE);
        DrawIconEx(mem, c.left + sc(8), c.top + (t - sc(16)) / 2, ic, sc(16), sc(16), 0, null_mut(), DI_NORMAL);
        let title = CARD_TITLES.with_borrow(|all| all.get(&(host as usize)).and_then(|v| v.get(k)).cloned()).unwrap_or_else(|| window_title_of(w));
        let x = close_rect(c);
        text(mem, &title, RECT { left: c.left + sc(30), top: c.top, right: x.left - sc(4), bottom: c.top + t }, pal().text, 0);
        if on {
            text(mem, "\u{2715}", x, pal().text, DT_CENTER);
        }
        if ids.get(k).is_none_or(|&id| id == 0) {
            let a = preview_area(c);
            let s = sc(48).min(a.right - a.left).min(a.bottom - a.top).max(sc(16));
            DrawIconEx(mem, (a.left + a.right - s) / 2, (a.top + a.bottom - s) / 2, ic, s, s, 0, null_mut(), DI_NORMAL);
        }
    }
    SelectObject(mem, of);
    DeleteObject(f);
    BitBlt(dc, 0, 0, r.right, r.bottom, mem, 0, 0, SRCCOPY);
    SelectObject(mem, ob);
    DeleteObject(bmp);
    DeleteDC(mem);
    EndPaint(host, &ps);
}

// ---------- previews above an app button ----------

thread_local! {
    pub(crate) static PVWND: Cell<HWND> = const { Cell::new(null_mut()) };
    static PV: RefCell<(Vec<HWND>, Vec<RECT>, Vec<isize>, Option<usize>)> = const { RefCell::new((Vec::new(), Vec::new(), Vec::new(), None)) };
    static PV_BTN: Cell<i32> = const { Cell::new(NONE) };
    static PV_AWAY: Cell<u64> = const { Cell::new(0) };
}

/// Shows the windows of app button `btn` as live previews above it. False when it has no windows (the caller shows the tip).
pub(crate) unsafe fn show_preview(btn: i32, cx: i32) -> bool {
    let wins: Vec<HWND> = BTNS.with_borrow(|b| b.get(btn as usize).map(|b| b.wins.clone()).unwrap_or_default()).into_iter().filter(|&w| IsWindow(w) != 0).collect();
    let pv = PVWND.get();
    if wins.is_empty() || pv.is_null() || btn <= 0 {
        return false;
    }
    PV_BTN.set(btn);
    PV_AWAY.set(0);
    layout(pv, wins, cx);
    SetTimer(pv, 1, 150, None); // hides it once the pointer has left both the button and the previews
    true
}

// Keep the preview's non-interactive padding clear of the enlarged icon.
// Match the maximum scale and lift in paint_bar_core, even mid-animation.
fn preview_gap(base_icon: i32, height: i32, margin: i32, offset: i32) -> i32 {
    let extent = (base_icon as f32 * (1.88 * 0.5 + 0.88 * 0.82)).ceil() as i32;
    margin + (extent + offset - height / 2).max(0)
}

unsafe fn layout(pv: HWND, wins: Vec<HWND>, cx: i32) {
    let pad = sc(GAP);
    let (scw, sch) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    let (mut rects, tw, th) = grid(wins.len(), scw - sc(16) - 2 * pad, sch / 2, sc(CARD_W), sc(CARD_H), sc(GAP));
    rects.iter_mut().for_each(|r| *r = RECT { left: r.left + pad, top: r.top + pad, right: r.right + pad, bottom: r.bottom + pad });
    let (w, h) = (tw + 2 * pad, th + 2 * pad);
    let old = PV.take();
    let mut ids = old.2;
    unregister(pv, &mut ids);
    SetWindowRgn(pv, CreateRoundRectRgn(0, 0, w + 1, h + 1, rr(18), rr(18)), 1);
    if vert() {
        let y = (cx - h / 2).min(sch - h - sc(4)).max(sc(4));
        SetWindowPos(pv, HWND_TOPMOST, side_x(w), y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    } else {
        let x = (cx - w / 2).min(scw - w - sc(4)).max(sc(4));
        let gap = if glass_magnify() {
            preview_gap(icon_px(), bar_h(), sc(6), sc(2))
        } else { sc(6) };
        let y = if at_top() { bar_y() + bar_h() + gap } else { bar_y() - h - gap };
        SetWindowPos(pv, HWND_TOPMOST, x, y.clamp(0, (sch - h).max(0)), w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    let ids = register(pv, &wins, &rects);
    PV.set((wins, rects, ids, None));
    InvalidateRect(pv, null(), 0);
}

pub(crate) unsafe fn hide_preview() {
    let pv = PVWND.get();
    if pv.is_null() || IsWindowVisible(pv) == 0 {
        return;
    }
    KillTimer(pv, 1);
    ShowWindow(pv, SW_HIDE);
    let (_, _, mut ids, _) = PV.take();
    unregister(pv, &mut ids);
    PV_BTN.set(NONE);
}

pub(crate) unsafe extern "system" fn pv_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xffff) as i16 as i32, (lp >> 16) as i16 as i32);
    match msg {
        WM_PAINT => PV.with_borrow(|(w, r, ids, sel)| paint(hwnd, w, r, ids, *sel)),
        WM_MOUSEACTIVATE => {
            let mut pt = POINT::default();
            if (lp >> 16) as u16 as u32 == WM_LBUTTONDOWN && GetCursorPos(&mut pt) != 0 && ScreenToClient(hwnd, &mut pt) != 0 {
                if let Some((w, r)) = PV.with_borrow(|p| card_at(&p.1, pt.x, pt.y).map(|k| (p.0[k], p.1[k]))) {
                    if PtInRect(&close_rect(&r), pt) == 0 {
                        return app_click::mouse_activate(hwnd, w);
                    }
                }
            }
            return MA_NOACTIVATE as isize;
        }
        WM_LBUTTONDOWN => { SetCapture(hwnd); }
        WM_CAPTURECHANGED => app_click::finish(hwnd),
        WM_MOUSEMOVE => {
            let k = PV.with_borrow(|p| card_at(&p.1, x, y));
            if PV.with_borrow_mut(|p| std::mem::replace(&mut p.3, k)) != k {
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_LBUTTONUP | WM_MBUTTONUP => {
            let Some((k, w, r)) = PV.with_borrow(|p| card_at(&p.1, x, y).map(|k| (k, p.0[k], p.1[k]))) else {
                if GetCapture() == hwnd { ReleaseCapture(); }
                return 0;
            };
            let c = close_rect(&r);
            if msg == WM_MBUTTONUP || (x >= c.left && x < c.right && y >= c.top && y < c.bottom) {
                PostMessageW(w, WM_CLOSE, 0, 0);
                let mut rest = PV.with_borrow(|p| p.0.clone());
                rest.remove(k);
                if rest.is_empty() {
                    hide_preview();
                } else {
                    let mut wr: RECT = zeroed();
                    GetWindowRect(hwnd, &mut wr);
                    layout(hwnd, rest, if vert() { (wr.top + wr.bottom) / 2 } else { (wr.left + wr.right) / 2 });
                }
            } else {
                app_click::raise(w);
                hide_preview();
            }
            if GetCapture() == hwnd { ReleaseCapture(); }
        }
        WM_TIMER if wp == 1 => {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            let mut wr: RECT = zeroed();
            GetWindowRect(hwnd, &mut wr);
            let inside = pt.x >= wr.left && pt.x < wr.right && pt.y >= wr.top && pt.y < wr.bottom;
            if inside || HOT.get() == PV_BTN.get() {
                PV_AWAY.set(0);
            } else if PV_AWAY.get() == 0 {
                PV_AWAY.set(now_ms());
            } else if now_ms().saturating_sub(PV_AWAY.get()) > 300 {
                hide_preview(); // a short grace period: the pointer crosses the gap between the button and the previews
            }
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

#[cfg(test)]
mod tests {
    use super::grid;

    #[test]
    fn preview_clears_the_magnified_icon_at_multiple_scales() {
        for scale in [1.0f32, 1.25, 1.5, 2.0] {
            let px = |v: f32| (v * scale).round() as i32;
            let gap = super::preview_gap(px(28.), px(40.), px(6.), px(2.));
            assert!(gap + px(40.) / 2 >= (px(28.) as f32 * 1.67).floor() as i32 + px(2.));
        }
    }

    #[test]
    fn closing_a_popup_releases_its_icon_copies() {
        unsafe {
            use super::*;
            let host = 1usize as HWND;
            let icon = CopyIcon(LoadIconW(null_mut(), IDI_APPLICATION));
            assert!(!icon.is_null());
            CARD_ICONS.with_borrow_mut(|all| { all.insert(host as usize, vec![icon]); });
            unregister(host, &mut Vec::new());
            assert!(CARD_ICONS.with_borrow(|all| !all.contains_key(&(host as usize))));
            let mut info: ICONINFO = zeroed();
            assert_eq!(GetIconInfo(icon, &mut info), 0);
        }
    }

    #[test]
    fn card_icon_cache_clears_stored_handles() {
        unsafe {
            use super::*;
            let cached = CopyIcon(LoadIconW(null_mut(), IDI_APPLICATION));
            assert!(!cached.is_null());
            CARD_EXE_ICONS.with_borrow_mut(|m| {
                m.insert(("c:\\fake\\app.exe".to_string(), 48), cached);
            });
            clear_icon_cache();
            assert!(CARD_EXE_ICONS.with_borrow(|m| m.is_empty()));
            let mut info: ICONINFO = zeroed();
            assert_eq!(GetIconInfo(cached, &mut info), 0);
        }
    }

    #[test]
    fn grid_balances_rows_and_centers_the_last_one() {
        // 5 cards of 100 in 350 px: at most 3 fit per row -> 2 rows of 3 + 2, the 2 centered under the 3
        let (r, tw, th) = grid(5, 350, 1000, 100, 50, 10);
        assert_eq!((tw, th), (320, 110));
        assert_eq!(r[0].left, 0);
        assert_eq!(r[3].left, 55);
        assert_eq!(r[4].top, 60);
    }

    #[test]
    fn grid_shrinks_cards_when_they_do_not_fit() {
        let (r, _, th) = grid(40, 500, 200, 100, 50, 10);
        assert_eq!(r.len(), 40);
        assert!(th <= 200, "{th}");
        assert!(r[0].right < 100);
    }

    #[test]
    fn grid_of_nothing_is_empty() {
        assert_eq!(grid(0, 100, 100, 10, 10, 1).0.len(), 0);
    }
}

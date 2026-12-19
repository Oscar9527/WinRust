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
    static PV_PRESS: Cell<Option<PreviewPress>> = const { Cell::new(None) };
    static PV_BTN: Cell<i32> = const { Cell::new(NONE) };
    static PV_AWAY: Cell<u64> = const { Cell::new(0) };
}

struct PreviewPress {
    task: TaskWindow,
    middle: bool,
    close: bool,
}

fn preview_hit(x: i32, y: i32) -> Option<(usize, HWND, bool)> {
    PV.with_borrow(|p| {
        let k = card_at(&p.1, x, y)?;
        let c = close_rect(&p.1[k]);
        let close = x >= c.left && x < c.right && y >= c.top && y < c.bottom;
        Some((k, p.0[k], close))
    })
}

unsafe fn cancel_press(hwnd: HWND) {
    PV_PRESS.take();
    if GetCapture() == hwnd { ReleaseCapture(); }
    app_click::finish(hwnd);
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

unsafe fn clear_preview(pv: HWND) {
    cancel_press(pv);
    KillTimer(pv, 1);
    let (_, _, mut ids, _) = PV.take();
    unregister(pv, &mut ids);
    PV_BTN.set(NONE);
    PV_AWAY.set(0);
}

pub(crate) unsafe fn hide_preview() {
    let pv = PVWND.get();
    if pv.is_null() { return; }
    let visible = IsWindowVisible(pv) != 0;
    if !visible && PV_BTN.get() == NONE { return; }
    clear_preview(pv);
    if visible { ShowWindow(pv, SW_HIDE); }
}

pub(crate) unsafe extern "system" fn pv_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xffff) as i16 as i32, (lp >> 16) as i16 as i32);
    match msg {
        WM_PAINT => PV.with_borrow(|(w, r, ids, sel)| paint(hwnd, w, r, ids, *sel)),
        WM_MOUSEACTIVATE => {
            let mut pt = POINT::default();
            if (lp >> 16) as u16 as u32 == WM_LBUTTONDOWN && GetCursorPos(&mut pt) != 0 && ScreenToClient(hwnd, &mut pt) != 0 {
                if let Some((_, w, false)) = preview_hit(pt.x, pt.y) {
                    return app_click::mouse_activate(hwnd, w);
                }
            }
            return MA_NOACTIVATE as isize;
        }
        WM_LBUTTONDOWN | WM_MBUTTONDOWN => {
            let Some((_, w, close)) = preview_hit(x, y) else { cancel_press(hwnd); return 0 };
            let Some(task) = TaskWindow::capture(w) else { cancel_press(hwnd); return 0 };
            let middle = msg == WM_MBUTTONDOWN;
            if !middle && !close { app_click::begin_target(hwnd, w); }
            PV_PRESS.set(Some(PreviewPress { task, middle, close: middle || close }));
            SetCapture(hwnd);
            if GetCapture() != hwnd { cancel_press(hwnd); }
        }
        WM_CAPTURECHANGED => {
            PV_PRESS.take();
            app_click::finish(hwnd);
        }
        WM_CANCELMODE => cancel_press(hwnd),
        WM_SHOWWINDOW if wp == 0 => {
            if PV_BTN.get() != NONE { clear_preview(hwnd); }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_DESTROY => {
            clear_preview(hwnd);
            PVWND.set(null_mut());
        }
        WM_MOUSEMOVE => {
            let k = PV.with_borrow(|p| card_at(&p.1, x, y));
            if PV.with_borrow_mut(|p| std::mem::replace(&mut p.3, k)) != k {
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_LBUTTONUP | WM_MBUTTONUP => {
            let Some(press) = PV_PRESS.take() else { return 0 };
            if press.middle != (msg == WM_MBUTTONUP) {
                PV_PRESS.set(Some(press));
                return 0;
            }
            let Some((k, w, close)) = preview_hit(x, y) else { cancel_press(hwnd); return 0 };
            if GetCapture() != hwnd || press.task.hwnd != w || !press.task.current()
                || press.close != (press.middle || close) {
                cancel_press(hwnd);
                return 0;
            }
            if press.close {
                if !task_window::post_close(w) { cancel_press(hwnd); return 0; }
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
            cancel_press(hwnd);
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
    #[ignore = "requires an interactive Windows desktop with DWM"]
    fn hiding_preview_releases_live_thumbnails_and_capture() {
        use super::*;
        unsafe {
            let class = wide("WinRustPreviewTest");
            let hi = GetModuleHandleW(null());
            assert_ne!(RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(pv_proc), hInstance: hi, lpszClassName: class.as_ptr(), ..zeroed()
            }), 0);
            let make = |name| CreateWindowExW(WS_EX_TOOLWINDOW, name, null(), WS_POPUP,
                -500, -500, 300, 180, null_mut(), null_mut(), hi, null());
            let source = make(wide("Static").as_ptr());
            let host = make(class.as_ptr());
            assert!(!host.is_null() && !source.is_null());
            PVWND.set(host);
            ShowWindow(source, SW_SHOWNOACTIVATE);
            let rect = RECT { left: 0, top: 0, right: 280, bottom: 160 };
            for round in 0..10 {
                ShowWindow(host, SW_SHOWNOACTIVATE);
                let ids = register(host, &[source], &[rect]);
                let id = ids[0];
                assert_ne!(id, 0);
                let mut size = SIZE { cx: 0, cy: 0 };
                assert_eq!(DwmQueryThumbnailSourceSize(id, &mut size), 0);
                PV.set((vec![source], vec![rect], ids, None));
                PV_BTN.set(1);
                SendMessageW(host, WM_MBUTTONDOWN, 0, (80 << 16) | 40);
                assert_eq!(GetCapture(), host);
                if round % 2 == 0 { ShowWindow(host, SW_HIDE); } else { hide_preview(); }
                assert_ne!(GetCapture(), host);
                assert_ne!(DwmQueryThumbnailSourceSize(id, &mut size), 0);
                assert!(PV.with_borrow(|p| p.2.is_empty()));
                assert!(CARD_ICONS.with_borrow(|all| !all.contains_key(&(host as usize))));
                assert!(CARD_TITLES.with_borrow(|all| !all.contains_key(&(host as usize))));
            }
            DestroyWindow(host);
            DestroyWindow(source);
            assert!(PVWND.get().is_null());
            clear_icon_cache();
            UnregisterClassW(class.as_ptr(), hi);
        }
    }

    #[test]
    fn preview_close_requires_a_matching_press_and_release() {
        use super::*;
        unsafe {
            let make = || {
                let w = CreateWindowExW(WS_EX_TOOLWINDOW, wide("Static").as_ptr(), null(),
                    WS_POPUP, -400, -400, 200, 120, null_mut(), null_mut(), GetModuleHandleW(null()), null());
                assert!(!w.is_null());
                w
            };
            let (host, first, second) = (make(), make(), make());
            let rect = RECT { left: 0, top: 0, right: 200, bottom: 120 };
            let close = close_rect(&rect);
            let point = |x: i32, y: i32| ((y << 16) | x) as LPARAM;
            let cross = point(close.right - 1, close.top + 1);
            let body = point(10, 90);
            let show = |w| PV.set((vec![w], vec![rect], vec![], None));
            let send = |msg, at| pv_proc(host, msg, 0, at);
            let closed = |w| PeekMessageW(&mut MSG::default(), w, WM_CLOSE, WM_CLOSE, PM_REMOVE) != 0;
            show(first);
            send(WM_LBUTTONDOWN, body);
            send(WM_LBUTTONUP, cross);
            assert!(!closed(first), "sliding onto the X closed the window");
            send(WM_LBUTTONDOWN, cross);
            show(second);
            send(WM_LBUTTONUP, cross);
            assert!(!closed(first) && !closed(second), "card changed during press");
            send(WM_MBUTTONUP, body);
            assert!(!closed(second), "orphaned middle release");
            send(WM_LBUTTONDOWN, cross);
            send(WM_CAPTURECHANGED, 0);
            send(WM_LBUTTONUP, cross);
            assert!(!closed(second), "lost capture");
            send(WM_LBUTTONDOWN, cross);
            send(WM_CANCELMODE, 0);
            send(WM_LBUTTONUP, cross);
            assert!(!closed(second), "cancelled click");
            PVWND.set(host);
            PV_BTN.set(1);
            send(WM_MBUTTONDOWN, body);
            hide_preview();
            assert_ne!(GetCapture(), host);
            assert!(PV.with_borrow(|p| p.0.is_empty()));
            assert_eq!(PV_BTN.get(), NONE);
            show(second);
            send(WM_MBUTTONUP, body);
            assert!(!closed(second), "release after reopening");
            PVWND.set(null_mut());
            send(WM_LBUTTONDOWN, cross);
            send(WM_LBUTTONUP, cross);
            assert!(closed(second));
            show(first);
            send(WM_MBUTTONDOWN, body);
            send(WM_MBUTTONUP, body);
            assert!(closed(first));
            assert_ne!(GetCapture(), host);
            PV.take();
            for w in [host, first, second] { DestroyWindow(w); }
        }
    }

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

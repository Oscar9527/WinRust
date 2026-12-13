//! The look of the file manager window, in the same palette as topbar: the top part (tabs, back / forward / up / reload,
//! address pill) and the status line are painted by hand (double buffered, eased hover, click flash); the file list is the
//! native list themed dark with taller rows. Everything is scaled by the system DPI.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use std::{cell::Cell, collections::HashMap, path::Path};
use windows_sys::Win32::{Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*}, System::{LibraryLoader::{GetProcAddress, LoadLibraryW}, SystemInformation::GetTickCount64}, UI::Input::KeyboardAndMouse::{GetFocus, TRACKMOUSEEVENT, TME_LEAVE, TrackMouseEvent, VK_ESCAPE, VK_SHIFT}};

// The colours come from the WinRust style the topbar gear picks (normal, terminal, dock, tiling): the same palette as the bar.
pub use winrust_common::style::{pal, ui_face};
use winrust_common::{lang, Lang, t, tf};
// sunk surfaces: darker than the window on the dark styles, white on the light one
// a background the user picked is used as is: darkened, a white one turned grey (#355)
fn own_bg() -> bool { winrust_common::style::custom_colors().is_some_and(|c| c[0] != u32::MAX) }
pub fn listbg() -> u32 { if own_bg() { pal().bg } else if winrust_common::style::style().light() { winrust_common::style::card() } else { mix(pal().bg, 0, 0.22) } }
pub fn pill() -> u32 { if own_bg() { mix(pal().bg, pal().text, 0.06) } else if winrust_common::style::style().light() { mix(pal().bg, pal().text, 0.06) } else { mix(pal().bg, 0, 0.35) } }
pub fn off() -> u32 { mix(pal().dim, pal().bg, 0.45) }

pub const CHROME_H: i32 = 88;
pub const STATUS_H: i32 = 26;
pub const WM_UI: u32 = WM_APP + 4; // chrome -> window: wp = action (see Hit), lp = tab index
const WM_MOUSELEAVE: u32 = 0x02A3; // not exported under the enabled features

// what the pointer is over / what a click does
const NONE: i32 = -1;
const BACK: i32 = 1;
const FWD: i32 = 2;
const UP: i32 = 3;
const RELOAD: i32 = 4;
const SEARCH: i32 = 5;
const VIEW: i32 = 6;
const PLUS: i32 = 7;
const MORE: i32 = 8; // the folder menu
const CMD: i32 = 10; // + 0..5: cut, copy, paste, rename, delete (Windows 11 command buttons)
const CMD_GLYPHS: [&str; 5] = ["\u{E8C6}", "\u{E8C8}", "\u{E77F}", "\u{E8AC}", "\u{E74D}"];
const TAB: i32 = 100; // + index
const CLOSE: i32 = 200; // + index
const CRUMB: i32 = 400; // + index: a part of the path in the address pill

thread_local! {
    static CRUMBS: RefCell<Vec<(RECT, PathBuf)>> = const { RefCell::new(Vec::new()) }; // where each path part was painted
    static SEARCHING: RefCell<Option<String>> = const { RefCell::new(None) }; // the list shows hits for this query
}

/// The list shows search hits for `q` (None: a folder again); the pill says so instead of showing the path.
pub fn set_search(q: Option<String>) { SEARCHING.set(q); }

/// Folder of the path part `i` of the address pill.
pub fn crumb_path(i: usize) -> Option<PathBuf> { CRUMBS.with_borrow(|c| c.get(i).map(|x| x.1.clone())) }

fn crumb_at(x: i32, y: i32) -> Option<usize> { CRUMBS.with_borrow(|c| c.iter().position(|(r, _)| inside(r, x, y))) }

/// Path parts with the folder each one opens: C:\Users\me -> [("C:", C:\), ("Users", C:\Users), ("me", C:\Users\me)].
fn crumbs_of(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut acc = PathBuf::new();
    dir.components().filter_map(|c| {
        acc.push(c.as_os_str());
        match c {
            std::path::Component::RootDir => None, // folded into the drive part
            std::path::Component::Prefix(p) => { acc.push("\\"); Some((p.as_os_str().to_string_lossy().into_owned(), acc.clone())) }
            _ => Some((c.as_os_str().to_string_lossy().into_owned(), acc.clone())),
        }
    }).collect()
}

thread_local! {
    static SCALE: Cell<f32> = const { Cell::new(1.0) };
    static HV: RefCell<HashMap<i32, (f32, u64)>> = RefCell::new(HashMap::new()); // eased hover per element: (0..1, last update)
    static BUSY: Cell<bool> = const { Cell::new(false) }; // something is still easing: paint another frame
    static HOT: Cell<i32> = const { Cell::new(NONE) };
    static PRESS: Cell<(i32, u64)> = const { Cell::new((i32::MIN, 0)) };
    static BRUSH: Cell<isize> = const { Cell::new(0) }; // address box background
}

pub fn init_scale() {
    unsafe {
        let dc = GetDC(ptr::null_mut());
        SCALE.set(GetDeviceCaps(dc, LOGPIXELSX as i32) as f32 / 96.0);
        ReleaseDC(ptr::null_mut(), dc);
    }
}

pub fn sc(v: i32) -> i32 { (v as f32 * SCALE.get()).round() as i32 }

fn now() -> u64 { unsafe { GetTickCount64() } }

fn ease(t: f32) -> f32 { t * t * (3.0 - 2.0 * t) }

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        (x + (y - x) * t) as u32
    };
    ch(0) | ch(8) << 8 | ch(16) << 16
}

/// Eased 0..1 hover value of one element; keeps the painter running while it moves.
fn hv(key: i32, on: bool) -> f32 {
    let t = now();
    let target = if on { 1.0 } else { 0.0 };
    let v = HV.with_borrow_mut(|m| {
        let e = m.entry(key).or_insert((0.0, t));
        let dt = t.saturating_sub(e.1).min(50) as f32;
        e.1 = t;
        e.0 = if e.0 < target { (e.0 + dt / 120.0).min(target) } else { (e.0 - dt / 200.0).max(target) };
        e.0
    });
    if v != target { BUSY.set(true); }
    ease(v)
}

/// 1.0 right after a click, easing to 0 over 320 ms.
fn press_t(key: i32) -> f32 {
    let (k, t0) = PRESS.get();
    let t = now().saturating_sub(t0) as f32 / 320.0;
    if k != key || t >= 1.0 { return 0.0; }
    BUSY.set(true);
    (1.0 - t) * (1.0 - t)
}

pub fn font(px: i32, weight: i32, face: &str) -> isize {
    unsafe { CreateFontW(-sc(px), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, w(face).as_ptr()) as isize }
}

// ---------- window frame ----------

/// Real Windows build number via ntdll `RtlGetVersion` (unaffected by compatibility shims).
fn os_build() -> u32 {
    #[repr(C)]
    struct OsVersionInfoW {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        csd: [u16; 128],
    }
    unsafe {
        let mut info: OsVersionInfoW = std::mem::zeroed();
        info.size = size_of::<OsVersionInfoW>() as u32;
        let nt = LoadLibraryW(w("ntdll.dll").as_ptr());
        if !nt.is_null() {
            if let Some(f) = GetProcAddress(nt, c"RtlGetVersion".as_ptr() as *const u8) {
                let rtl: extern "system" fn(*mut OsVersionInfoW) -> i32 = std::mem::transmute(f);
                if rtl(&mut info) == 0 && info.build > 0 {
                    return info.build;
                }
            }
        }
        19041
    }
}

/// Maps light/dark style and Windows build number to uxtheme ordinal 135 argument:
/// - Win10 1903+ (`>= 18362`) and all Win11: `SetPreferredAppMode(3 = ForceLight, 2 = ForceDark)`
/// - Win10 1809 (`< 18362`): `AllowDarkModeForApp(0 = FALSE, 1 = TRUE)`
fn preferred_app_mode(light: bool, build: u32) -> i32 {
    if build >= 18362 {
        if light { 3 } else { 2 }
    } else if light {
        0
    } else {
        1
    }
}

/// Win32 theme class names for `SysListView32` and its header across light and dark styles.
fn list_themes(light: bool) -> (&'static str, &'static str) {
    if light {
        ("Explorer", "ItemsView")
    } else {
        ("DarkMode_Explorer", "DarkMode_ItemsView")
    }
}

unsafe fn allow_dark_window(h: HWND, dark: bool) {
    if h.is_null() { return; }
    let m = LoadLibraryW(w("uxtheme.dll").as_ptr());
    if m.is_null() { return; }
    if let Some(f) = GetProcAddress(m, 133usize as *const u8) {
        std::mem::transmute::<_, extern "system" fn(HWND, i32) -> i32>(f)(h, i32::from(dark));
    }
}

/// Applies light/dark context menus and native scrollbars process-wide for Win10 & Win11.
pub unsafe fn apply_app_mode(light: bool) {
    let m = LoadLibraryW(w("uxtheme.dll").as_ptr());
    if m.is_null() { return; }
    let mode = preferred_app_mode(light, os_build());
    if let Some(f) = GetProcAddress(m, 135usize as *const u8) {
        std::mem::transmute::<_, extern "system" fn(i32) -> i32>(f)(mode);
    }
    if let Some(f) = GetProcAddress(m, 104usize as *const u8) {
        std::mem::transmute::<_, extern "system" fn()>(f)(); // RefreshImmersiveColorPolicyState
    }
    if let Some(f) = GetProcAddress(m, 136usize as *const u8) {
        std::mem::transmute::<_, extern "system" fn()>(f)(); // FlushMenuThemes
    }
}

/// Applies light/dark native scrollbar & header themes to a `SysListView32`.
pub unsafe fn apply_list_theme(list: HWND, light: bool) {
    if list.is_null() { return; }
    let (list_theme, hdr_theme) = list_themes(light);
    allow_dark_window(list, !light);
    SetWindowTheme(list, w(list_theme).as_ptr(), ptr::null());
    let hdr = SendMessageW(list, LVM_GETHEADER, 0, 0) as HWND;
    if !hdr.is_null() {
        allow_dark_window(hdr, !light);
        SetWindowTheme(hdr, w(hdr_theme).as_ptr(), ptr::null());
    }
    SendMessageW(list, 0x031A, 0, 0); // WM_THEMECHANGED
    SetWindowPos(list, ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
}

/// Applies light/dark scrollbar/selection theme to a child `EDIT` control.
pub unsafe fn style_edit_theme(edit: HWND) {
    if edit.is_null() { return; }
    let light = winrust_common::style::style().light();
    allow_dark_window(edit, !light);
    SetWindowTheme(edit, w(if light { "Explorer" } else { "DarkMode_Explorer" }).as_ptr(), ptr::null());
}

/// Dark/light title bar in the bar's colours, rounded corners (Win10 1903+ attr 19 fallback, 2004+ & Win11 attr 20).
pub fn dark_title(h: HWND) {
    unsafe {
        let light = winrust_common::style::style().light();
        allow_dark_window(h, !light);
        let dark = i32::from(!light);
        if DwmSetWindowAttribute(h, 20, &dark as *const _ as _, 4) != 0 {
            DwmSetWindowAttribute(h, 19, &dark as *const _ as _, 4);
        }
        let set = |attr: u32, v: i32| { DwmSetWindowAttribute(h, attr, &v as *const _ as _, 4); };
        set(33, if winrust_common::style::style().square() { 1 } else { 2 }); // round corners, square in the terminal and tiling styles
        set(35, pal().bg as i32); // caption
        set(36, pal().text as i32); // caption text
        set(34, pal().line as i32); // border
    }
}

/// Context menus / native scrollbars for the whole process synced to the active light/dark style.
pub fn dark_mode() {
    unsafe { apply_app_mode(winrust_common::style::style().light()); }
}

/// The WinRust style changed (the topbar's broadcast): the lists take the new colours and font, everything repaints.
pub unsafe fn restyle(h: HWND) {
    dark_mode();
    unsafe extern "system" fn each(c: HWND, _: LPARAM) -> i32 {
        let mut cls = [0u16; 32];
        let n = GetClassNameW(c, cls.as_mut_ptr(), 32).max(0) as usize;
        match String::from_utf16_lossy(&cls[..n]).as_str() {
            "SysListView32" => style_list(c),
            "Edit" => style_edit_theme(c),
            _ => {}
        }
        1
    }
    EnumChildWindows(h, Some(each), 0);
    // the list rows' cached fonts and the title bar follow too
    let (a, b) = FONTS.replace((0, 0));
    for f in [a, b].into_iter().filter(|&f| f != 0) {
        DeleteObject(f as HGDIOBJ);
    }
    dark_title(h);
    // the window class was registered with the old background brush (shows while a pane resizes)
    let old = SetClassLongPtrW(h, GCLP_HBRBACKGROUND, CreateSolidBrush(pal().bg) as isize);
    DeleteObject(old as HGDIOBJ);
    RedrawWindow(h, ptr::null(), ptr::null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_FRAME | RDW_UPDATENOW);
}

/// List styling: light/dark themed scrollbars and header, own colours and font, taller rows.
pub fn style_list(list: HWND) {
    unsafe {
        apply_list_theme(list, winrust_common::style::style().light());
        for (m, c) in [(LVM_SETBKCOLOR, listbg()), (LVM_SETTEXTBKCOLOR, listbg()), (LVM_SETTEXTCOLOR, pal().text)] { SendMessageW(list, m, 0, c as isize); }
        SendMessageW(list, WM_SETFONT, font(14, 400, ui_face()) as usize, 1);
        row_height(list, true);
        SetWindowSubclass(list, Some(list_sub), 1, 0); // paints the column header (the theme alone leaves it dim)
    }
}

pub const ROW_H: i32 = 36;
pub(crate) const LEFT_GUTTER: i32 = 18;
const MARQUEE_TIMER_ID: usize = 0x4D51;
const LVM_SCROLL_MSG: u32 = 0x1014;
const LVM_GETSELECTIONMARK_MSG: u32 = 0x1042;
const LVM_SETSELECTIONMARK_MSG: u32 = 0x1043;
const LVM_GETITEMTEXTW_MSG: u32 = 0x1073;
const LVM_GETVIEW_MSG: u32 = 0x108F;

/// Details rows get ROW_H tall through an empty 1 px wide state image list (a row is as tall as its tallest image).
/// Off for the thumbnail view, where a state image would take room next to every thumbnail.
pub fn row_height(list: HWND, on: bool) {
    unsafe {
        let il = if on { ImageList_Create(1, sc(ROW_H), ILC_COLOR32, 1, 1) as isize } else { 0 };
        let old = SendMessageW(list, LVM_SETIMAGELIST, LVSIL_STATE as usize, il);
        if old != 0 { ImageList_Destroy(old as _); }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DetailsClickZone {
    NormalItem,
    EmptyGutter,
    BlankOnUnselectedRow(usize),
}

struct MarqueeState {
    hwnd: HWND,
    anchor_x: i32,
    anchor_content_y: i32,
    cur_x: i32,
    cur_y: i32,
    active: bool,
    ctrl: bool,
    shift: bool,
    hit_row: Option<usize>,
    initial_sel: Vec<bool>,
    applied_sel: Vec<bool>,
}

thread_local! {
    static ROWHOT: Cell<isize> = const { Cell::new(-1) }; // list row under the pointer
    static FONTS: Cell<(isize, isize)> = const { Cell::new((0, 0)) }; // (name, details) fonts of the list rows
    static MARQUEE: RefCell<Option<MarqueeState>> = const { RefCell::new(None) };
}

/// Computes column 0 ("Name") width while reserving a right-hand open gutter for marquee selection.
pub(crate) fn name_col_width(client_w: i32, rest_w: i32, min_name: i32, min_gutter: i32, max_gutter: i32) -> i32 {
    let avail = client_w - rest_w;
    if avail <= min_name {
        return min_name;
    }
    let spare = avail - min_name;
    let want_gutter = (spare / 3).clamp(min_gutter, max_gutter).min(spare);
    avail - want_gutter
}

/// Classifies a left button press in Details view to decide whether to begin marquee selection or native item drag.
pub(crate) fn classify_details_click(
    x: i32,
    row: Option<usize>,
    selected: bool,
    is_header: bool,
    pill_left: i32,
    content_right: i32,
    pill_right: i32,
) -> DetailsClickZone {
    let Some(r) = row else {
        return DetailsClickZone::EmptyGutter;
    };
    if is_header || x < pill_left || x >= pill_right {
        return DetailsClickZone::EmptyGutter;
    }
    if selected || x <= content_right {
        return DetailsClickZone::NormalItem;
    }
    DetailsClickZone::BlankOnUnselectedRow(r)
}

/// Returns inclusive `[lo, hi]` row indices intersecting the marquee rectangle in list content coordinates.
#[allow(clippy::too_many_arguments)]
pub(crate) fn marquee_row_range(
    y0: i32,
    y1: i32,
    row_h: i32,
    count: usize,
    rect_left: i32,
    rect_right: i32,
    pill_left: i32,
    pill_right: i32,
) -> Option<(usize, usize)> {
    if count == 0 || row_h <= 0 || rect_right < pill_left || rect_left > pill_right {
        return None;
    }
    let top = y0.min(y1);
    let bot = y0.max(y1);
    let max_y = count as i32 * row_h - 1;
    if bot < 0 || top > max_y {
        return None;
    }
    let lo = (top.max(0) / row_h) as usize;
    let hi = (bot.min(max_y) / row_h) as usize;
    (lo <= hi && hi < count).then_some((lo, hi))
}

/// Vertical auto-scroll step (px per tick) while dragging a marquee selection above or below the viewport.
pub(crate) fn marquee_scroll_delta(cursor_y: i32, view_top: i32, view_bot: i32, step: i32) -> i32 {
    if step <= 0 {
        return 0;
    }
    if cursor_y < view_top {
        let over = view_top - cursor_y;
        -(step + over / 3).min(step * 4)
    } else if cursor_y > view_bot {
        let over = cursor_y - view_bot;
        (step + over / 3).min(step * 4)
    } else {
        0
    }
}

/// "Today, 09:48" / "Yesterday, 21:50" for recent files, the plain date otherwise.
pub(crate) fn friendly_date(ft: u64) -> String {
    let s = date_text(ft);
    let mut now: windows_sys::Win32::Foundation::FILETIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime(&mut now) };
    let now = (now.dwHighDateTime as u64) << 32 | now.dwLowDateTime as u64;
    let (today, yest) = (date_text(now), date_text(now.saturating_sub(864_000_000_000))); // 24 h in 100 ns ticks
    match s.get(..10) {
        Some(d) if s.len() >= 16 && today.get(..10) == Some(d) => tf!("Сегодня, {}", "Today, {}", ja: "今日 {}", pt: "Hoje, {}", zh: "今天 {}", &s[11..]),
        Some(d) if s.len() >= 16 && yest.get(..10) == Some(d) => tf!("Вчера, {}", "Yesterday, {}", ja: "昨日 {}", pt: "Ontem, {}", zh: "昨天 {}", &s[11..]),
        _ => s,
    }
}

/// "3 items" with the right plural: the status line counts rows and the selection.
fn items_text(k: usize) -> String {
    match lang!() {
        Lang::Ru => match (k % 10, k % 100) {
            (1, x) if x != 11 => format!("{k} объект"),
            (2..=4, x) if !(12..=14).contains(&x) => format!("{k} объекта"),
            _ => format!("{k} объектов"),
        },
        Lang::Ja => format!("{k} 個の項目"),
        Lang::Pt => format!("{k} ite{}", if k == 1 { "m" } else { "ns" }),
        Lang::Zh => format!("{k} 个项目"),
        Lang::En | Lang::Cs => format!("{k} item{}", if k == 1 { "" } else { "s" }),
    }
}

/// The details rows, painted by hand (NM_CUSTOMDRAW of the list): a rounded accent pill with a marker for the selection,
/// a soft one under the pointer, the name bright and the rest dimmed. The thumbnail view keeps the list's own drawing.
pub unsafe fn list_draw(lp: LPARAM) -> LRESULT {
    let cd = &*(lp as *const NMLVCUSTOMDRAW);
    let list = cd.nmcd.hdr.hwndFrom;
    if ST.with(|c| c.try_borrow().map_or(true, |s| s.thumbs)) { return CDRF_DODEFAULT as isize; }
    let dc = cd.nmcd.hdc;
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(list, &mut cr);
    match cd.nmcd.dwDrawStage {
        CDDS_PREPAINT => (CDRF_NOTIFYITEMDRAW | CDRF_NOTIFYPOSTPAINT) as isize,
        CDDS_POSTPAINT => {
            if SendMessageW(list, LVM_GETITEMCOUNT, 0, 0) == 0 {
                // an empty folder says so instead of showing a blank list
                let (f_big, f_txt) = (font(40, 400, winrust_common::style::icon_face()) as HFONT, font(14, 400, ui_face()) as HFONT);
                SetBkMode(dc, TRANSPARENT as i32);
                let mid = cr.bottom / 3;
                let of = SelectObject(dc, f_big);
                text(dc, "\u{E8B7}", rc(0, mid - sc(40), cr.right, mid + sc(10)), mix(listbg(), pal().dim, 0.5), DT_CENTER);
                SelectObject(dc, f_txt);
                let msg = if SEARCHING.with_borrow(|s| s.is_some()) { t!("Ничего не найдено", "Nothing found", ja: "何も見つかりません", pt: "Nada encontrado", zh: "未找到任何内容") } else { t!("Эта папка пуста", "This folder is empty", ja: "このフォルダーは空です", pt: "Esta pasta está vazia", zh: "此文件夹为空") };
                text(dc, msg, rc(0, mid + sc(14), cr.right, mid + sc(40)), pal().dim, DT_CENTER);
                SelectObject(dc, of);
                DeleteObject(f_big);
                DeleteObject(f_txt);
            }
            paint_marquee(list, dc);
            CDRF_DODEFAULT as isize
        }
        CDDS_ITEMPREPAINT => {
            let i = cd.nmcd.dwItemSpec;
            let row = ST.with(|c| {
                let mut st = c.try_borrow_mut().ok()?;
                let State { dir, rows, .. } = &mut *st;
                let r = rows.get_mut(i)?;
                if r.icon < 0 && !r.hdr { r.icon = icon_of(&dir.join(&r.name), r.dir); }
                Some((r.name.clone(), r.dir, r.time, r.size, r.icon, r.hdr))
            });
            let Some((name, is_dir, time, size, icon, hdr)) = row else { return CDRF_DODEFAULT as isize };
            let mut r = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
            SendMessageW(list, LVM_GETITEMRECT, i, &mut r as *mut _ as isize);
            let row_r = rc(0, r.top, cr.right, r.bottom);
            let b = CreateSolidBrush(listbg());
            FillRect(dc, &row_r, b);
            DeleteObject(b);
            // columns from the header widths (left of the row = minus the horizontal scroll)
            let cw: Vec<i32> = (0..4).map(|k| SendMessageW(list, LVM_GETCOLUMNWIDTH, k, 0) as i32).collect();
            let x: Vec<i32> = (0..4).map(|k| r.left + cw[..k].iter().sum::<i32>()).collect();
            let pill_left = (x[0] + sc(LEFT_GUTTER)).max(sc(6));
            let pill_right = (x[3] + cw[3] - sc(4)).min(cr.right - sc(6)).max(pill_left);
            if hdr {
                // a date heading: only its name, in the accent colour, never highlighted
                if FONTS.get().0 == 0 { FONTS.set((font(14, 400, ui_face()), font(13, 400, ui_face()))); }
                SetBkMode(dc, TRANSPARENT as i32);
                let of = SelectObject(dc, FONTS.get().0 as HFONT);
                text(dc, &name[1..], rc(x[0] + sc(26), r.top + sc(8), pill_right, r.bottom), pal().accent, DT_LEFT);
                fill(dc, rc(x[0] + sc(26), r.bottom - 1, pill_right, r.bottom), pal().line, 0);
                SelectObject(dc, of);
                return CDRF_SKIPDEFAULT as isize;
            }
            let sel = SendMessageW(list, LVM_GETITEMSTATE, i, (LVIS_SELECTED | LVIS_DROPHILITED) as isize) as u32 & (LVIS_SELECTED | LVIS_DROPHILITED) != 0; // or a drag is over it
            let hot = ROWHOT.get() == i as isize;
            let focus = GetFocus() == list;
            let pill = rc(pill_left, r.top + sc(2), pill_right, r.bottom - sc(2));
            let bg = match (sel, focus) {
                (true, true) => mix(listbg(), pal().accent, if hot { 0.26 } else { 0.20 }),
                (true, false) => mix(listbg(), pal().text, 0.10),
                _ if hot => mix(listbg(), pal().text, 0.055),
                _ => listbg(),
            };
            if bg != listbg() { fill(dc, pill, bg, sc(10)); }
            if sel { fill(dc, rc(pill.left, pill.top + sc(8), pill.left + sc(3), pill.bottom - sc(8)), if focus { pal().accent } else { pal().dim }, sc(3)); }
            let himl = SendMessageW(list, LVM_GETIMAGELIST, LVSIL_SMALL as usize, 0);
            let (mut iw, mut ih) = (0, 0);
            ImageList_GetIconSize(himl as _, &mut iw, &mut ih);
            let icon_x = x[0] + sc(26);
            if icon >= 0 { ImageList_Draw(himl as _, icon, dc, icon_x, (r.top + r.bottom - ih) / 2, ILD_TRANSPARENT); }
            if FONTS.get().0 == 0 { FONTS.set((font(14, 400, ui_face()), font(13, 400, ui_face()))); }
            let (f_name, f_det) = FONTS.get();
            SetBkMode(dc, TRANSPARENT as i32);
            let of = SelectObject(dc, f_name as HFONT);
            let p = Path::new(&name);
            let hit_of_search = p.is_absolute(); // search hits are absolute paths: show the name, and where it lies in the type column
            let shown = if hit_of_search { p.file_name().map_or(name.clone(), |n| n.to_string_lossy().into_owned()) } else { name.clone() };
            text(dc, &shown, rc(icon_x + iw + sc(10), r.top, x[1] - sc(8), r.bottom), pal().text, DT_LEFT);
            SelectObject(dc, f_det as HFONT);
            let dim = if sel { mix(pal().dim, pal().text, 0.45) } else { pal().dim };
            text(dc, &friendly_date(time), rc(x[1] + sc(10), r.top, x[2] - sc(8), r.bottom), dim, DT_LEFT);
            let kind = if hit_of_search { p.parent().map_or(String::new(), |d| d.to_string_lossy().into_owned()) } else { type_text(&name, is_dir) };
            text(dc, &kind, rc(x[2] + sc(10), r.top, x[3] - sc(8), r.bottom), dim, DT_LEFT | DT_PATH_ELLIPSIS);
            if !is_dir { text(dc, &size_text(size), rc(x[3], r.top, x[3] + cw[3] - sc(14), r.bottom), dim, DT_RIGHT); }
            SelectObject(dc, of);
            CDRF_SKIPDEFAULT as isize
        }
        _ => CDRF_DODEFAULT as isize,
    }
}

/// Name column leaves open space on the right (before the scrollbar) while staying clear of a horizontal scrollbar.
pub unsafe fn fit_columns(list: HWND) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(list, &mut cr);
    let rest: i32 = (1..4).map(|k| SendMessageW(list, LVM_GETCOLUMNWIDTH, k, 0) as i32).sum();
    // Before first show the list may still report its full width even when
    // the rows already require a vertical scrollbar.
    let pending_scroll = GetWindowLongW(list, GWL_STYLE) as u32 & WS_VSCROLL == 0
        && SendMessageW(list, LVM_GETITEMCOUNT, 0, 0) > SendMessageW(list, LVM_GETCOUNTPERPAGE, 0, 0);
    let width = cr.right - if pending_scroll { GetSystemMetrics(SM_CXVSCROLL) } else { 0 };
    let w0 = name_col_width(width, rest, sc(200), sc(64), sc(120));
    SendMessageW(list, LVM_SETCOLUMNWIDTH, 0, w0 as isize);
}

/// The list row under the pointer (-1: none), kept by the list's subclass.
pub fn row_hot() -> isize { ROWHOT.get() }

/// Repaints one row (hover moved on or off it).
unsafe fn redraw_row(list: HWND, i: isize) {
    if i < 0 { return; }
    let mut r = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
    if SendMessageW(list, LVM_GETITEMRECT, i as usize, &mut r as *mut _ as isize) != 0 {
        let mut cr: RECT = std::mem::zeroed();
        GetClientRect(list, &mut cr);
        InvalidateRect(list, &rc(0, r.top, cr.right, r.bottom), 0);
    }
}

unsafe fn is_details_view_in_sub(list: HWND) -> bool {
    DefSubclassProc(list, LVM_GETVIEW_MSG, 0, 0) as u32 == 1 // LV_VIEW_DETAILS
}

unsafe fn is_header_row(list: HWND, row: usize) -> bool {
    ST.with(|c| c.try_borrow().ok().is_some_and(|st| st.list == list && st.rows.get(row).is_some_and(|r| r.hdr)))
}

unsafe fn list_hdr_bottom(list: HWND) -> i32 {
    let hdr = SendMessageW(list, LVM_GETHEADER, 0, 0) as HWND;
    if hdr.is_null() || IsWindowVisible(hdr) == 0 {
        return 0;
    }
    let mut hr: RECT = std::mem::zeroed();
    GetWindowRect(hdr, &mut hr);
    let mut pt = POINT { x: hr.left, y: hr.bottom };
    ScreenToClient(list, &mut pt);
    pt.y.max(0)
}

unsafe fn details_metrics(list: HWND) -> (RECT, i32, i32, i32, i32, i32, i32) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(list, &mut cr);
    let hdr_bottom = list_hdr_bottom(list);
    let count = SendMessageW(list, LVM_GETITEMCOUNT, 0, 0).max(0) as usize;
    let (r0_left, r0_top, row_h) = if count > 0 {
        let mut r0 = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
        if SendMessageW(list, LVM_GETITEMRECT, 0, &mut r0 as *mut _ as isize) != 0 {
            (r0.left, r0.top, (r0.bottom - r0.top).max(sc(ROW_H)))
        } else {
            (0, hdr_bottom, sc(ROW_H))
        }
    } else {
        (0, hdr_bottom, sc(ROW_H))
    };
    let cw: Vec<i32> = (0..4).map(|k| SendMessageW(list, LVM_GETCOLUMNWIDTH, k, 0) as i32).collect();
    let total_w: i32 = cw.iter().sum();
    let pill_left = (r0_left + sc(LEFT_GUTTER)).max(sc(6));
    let pill_right = (r0_left + total_w - sc(4)).min(cr.right - sc(6)).max(pill_left);
    (cr, hdr_bottom, r0_left, r0_top, row_h, pill_left, pill_right)
}

unsafe fn row_display_name(list: HWND, row: usize) -> String {
    if let Some(name) = ST.with(|c| {
        c.try_borrow().ok().and_then(|st| {
            (st.list == list).then(|| {
                st.rows.get(row).map(|r| {
                    let p = Path::new(&r.name);
                    if p.is_absolute() {
                        p.file_name().map_or_else(|| r.name.clone(), |n| n.to_string_lossy().into_owned())
                    } else {
                        r.name.clone()
                    }
                })
            }).flatten()
        })
    }) {
        return name;
    }
    let mut buf = [0u16; 260];
    let mut it: LVITEMW = std::mem::zeroed();
    it.iSubItem = 0;
    it.pszText = buf.as_mut_ptr();
    it.cchTextMax = buf.len() as i32;
    let n = SendMessageW(list, LVM_GETITEMTEXTW_MSG, row, &mut it as *mut _ as isize).max(0) as usize;
    String::from_utf16_lossy(&buf[..n.min(buf.len())])
}

unsafe fn row_content_right(list: HWND, row: usize, r0_left: i32, col0_w: i32) -> i32 {
    let himl = SendMessageW(list, LVM_GETIMAGELIST, LVSIL_SMALL as usize, 0);
    let (mut iw, mut ih) = (sc(16), sc(16));
    if himl != 0 {
        ImageList_GetIconSize(himl as _, &mut iw, &mut ih);
    }
    let name = row_display_name(list, row);
    let text_w = if name.is_empty() {
        0
    } else {
        if FONTS.get().0 == 0 {
            FONTS.set((font(14, 400, ui_face()), font(13, 400, ui_face())));
        }
        let wide_name = w(&name);
        let dc = GetDC(list);
        let old = SelectObject(dc, FONTS.get().0 as HFONT);
        let mut sz: SIZE = std::mem::zeroed();
        GetTextExtentPoint32W(dc, wide_name.as_ptr(), (wide_name.len().saturating_sub(1)) as i32, &mut sz);
        SelectObject(dc, old);
        ReleaseDC(list, dc);
        sz.cx.max(0)
    };
    (r0_left + sc(26) + iw + sc(10) + text_w + sc(8)).min(r0_left + col0_w)
}

unsafe fn set_item_selected(list: HWND, i: usize, on: bool, focused: bool) {
    let mut it: LVITEMW = std::mem::zeroed();
    it.stateMask = LVIS_SELECTED | if focused { LVIS_FOCUSED } else { 0 };
    it.state = (if on { LVIS_SELECTED } else { 0 }) | if focused { LVIS_FOCUSED } else { 0 };
    SendMessageW(list, LVM_SETITEMSTATE, i, &it as *const _ as isize);
}

unsafe fn clear_all_selected(list: HWND) {
    let mut it: LVITEMW = std::mem::zeroed();
    it.stateMask = LVIS_SELECTED;
    it.state = 0;
    SendMessageW(list, LVM_SETITEMSTATE, usize::MAX, &it as *const _ as isize);
}

unsafe fn compute_marquee_updates(
    h: HWND,
    anchor_x: i32,
    anchor_content_y: i32,
    cur_x: i32,
    cur_y: i32,
    ctrl: bool,
    shift: bool,
    initial_sel: &[bool],
    applied_sel: &mut [bool],
) {
    let (_, _, _, r0_top, row_h, pill_left, pill_right) = details_metrics(h);
    let left = anchor_x.min(cur_x);
    let right = anchor_x.max(cur_x);
    let range = marquee_row_range(anchor_content_y, cur_y - r0_top, row_h, applied_sel.len(), left, right, pill_left, pill_right);
    for i in 0..applied_sel.len() {
        let want = if is_header_row(h, i) {
            false
        } else {
            let in_box = range.is_some_and(|(lo, hi)| i >= lo && i <= hi);
            if ctrl {
                initial_sel[i] ^ in_box
            } else if shift {
                initial_sel[i] || in_box
            } else {
                in_box
            }
        };
        if want != applied_sel[i] {
            set_item_selected(h, i, want, false);
            applied_sel[i] = want;
        }
    }
}

/// Paints the translucent marquee selection box in Details view (`CDDS_POSTPAINT`).
pub unsafe fn paint_marquee(list: HWND, dc: HDC) {
    let box_rect = MARQUEE.with(|c| {
        c.try_borrow().ok().and_then(|slot| {
            let m = slot.as_ref().filter(|m| m.hwnd == list && m.active)?;
            let (_, hdr_bottom, _, r0_top, _, _, _) = details_metrics(list);
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(list, &mut cr);
            let anchor_y = r0_top + m.anchor_content_y;
            let l = m.anchor_x.min(m.cur_x).clamp(0, cr.right);
            let r = m.anchor_x.max(m.cur_x).clamp(0, cr.right);
            let t = anchor_y.min(m.cur_y).clamp(hdr_bottom, cr.bottom);
            let b = anchor_y.max(m.cur_y).clamp(hdr_bottom, cr.bottom);
            ((r - l) > 1 && (b - t) > 1).then_some(rc(l, t, r, b))
        })
    });
    let Some(r) = box_rect else { return };
    use windows_sys::Win32::Graphics::GdiPlus::*;
    let mut g: *mut GpGraphics = ptr::null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
    let ac = pal().accent;
    let argb_base = ((ac & 255) << 16) | (ac & 0xFF00) | ((ac >> 16) & 255);
    let mut br: *mut GpSolidFill = ptr::null_mut();
    let mut pen: *mut GpPen = ptr::null_mut();
    let (x, y, wd, ht) = (r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32);
    if GdipCreateSolidFill(0x3800_0000 | argb_base, &mut br) == 0 && !br.is_null() {
        GdipFillRectangle(g, br as *mut GpBrush, x, y, wd, ht);
        GdipDeleteBrush(br as *mut GpBrush);
    }
    if GdipCreatePen1(0xD800_0000 | argb_base, 1.0, UnitPixel, &mut pen) == 0 && !pen.is_null() {
        GdipDrawRectangle(g, pen, x + 0.5, y + 0.5, (wd - 1.0).max(0.0), (ht - 1.0).max(0.0));
        GdipDeletePen(pen);
    }
    GdipDeleteGraphics(g);
}

/// Column header, drawn by hand: bar colour, white / dim title, a sort arrow on the sorted column. Also adds
/// full-gutter Details marquee selection and clean header-aligned column hit-testing.
unsafe extern "system" fn list_sub(h: HWND, m: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match m {
        WM_LBUTTONDOWN if is_details_view_in_sub(h) => {
            let pt = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
            let (_, hdr_bottom, r0_left, r0_top, _, pill_left, pill_right) = details_metrics(h);
            if pt.y >= hdr_bottom {
                let mut ht: LVHITTESTINFO = std::mem::zeroed();
                ht.pt = pt;
                let raw = SendMessageW(h, LVM_HITTEST, 0, &mut ht as *mut _ as isize);
                let row = usize::try_from(raw).ok();
                let (selected, is_hdr, content_right) = match row {
                    Some(r) => {
                        let sel = SendMessageW(h, LVM_GETITEMSTATE, r, LVIS_SELECTED as isize) as u32 & LVIS_SELECTED != 0;
                        let hdr = is_header_row(h, r);
                        let col0_w = SendMessageW(h, LVM_GETCOLUMNWIDTH, 0, 0) as i32;
                        let cr_x = row_content_right(h, r, r0_left, col0_w);
                        (sel, hdr, cr_x)
                    }
                    None => (false, false, pill_left),
                };
                let zone = classify_details_click(pt.x, row, selected, is_hdr, pill_left, content_right, pill_right);
                if !matches!(zone, DetailsClickZone::NormalItem) {
                    SetFocus(h);
                    let count = SendMessageW(h, LVM_GETITEMCOUNT, 0, 0).max(0) as usize;
                    let initial_sel: Vec<bool> = (0..count)
                        .map(|i| SendMessageW(h, LVM_GETITEMSTATE, i, LVIS_SELECTED as isize) as u32 & LVIS_SELECTED != 0)
                        .collect();
                    let applied_sel = initial_sel.clone();
                    let hit_row = match zone {
                        DetailsClickZone::BlankOnUnselectedRow(r) => Some(r),
                        _ => None,
                    };
                    let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                    let shift = GetKeyState(VK_SHIFT as i32) < 0;
                    MARQUEE.set(Some(MarqueeState {
                        hwnd: h,
                        anchor_x: pt.x,
                        anchor_content_y: pt.y - r0_top,
                        cur_x: pt.x,
                        cur_y: pt.y,
                        active: false,
                        ctrl,
                        shift,
                        hit_row,
                        initial_sel,
                        applied_sel,
                    }));
                    SetCapture(h);
                    return 0;
                }
            }
        }
        WM_MOUSEMOVE => {
            let pt = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
            let active_drag = MARQUEE.with(|c| {
                let Ok(mut slot) = c.try_borrow_mut() else { return None };
                let m = slot.as_mut().filter(|m| m.hwnd == h)?;
                m.cur_x = pt.x;
                m.cur_y = pt.y;
                if !m.active {
                    let dx_th = GetSystemMetrics(SM_CXDRAG).max(4);
                    let dy_th = GetSystemMetrics(SM_CYDRAG).max(4);
                    let (_, _, _, r0_top, _, _, _) = details_metrics(h);
                    let anchor_y = r0_top + m.anchor_content_y;
                    if (pt.x - m.anchor_x).abs() >= dx_th || (pt.y - anchor_y).abs() >= dy_th {
                        m.active = true;
                        return Some((true, m.anchor_x, m.anchor_content_y, m.ctrl, m.shift, m.initial_sel.clone(), m.applied_sel.clone(), true));
                    }
                    return Some((false, 0, 0, false, false, Vec::new(), Vec::new(), false));
                }
                Some((true, m.anchor_x, m.anchor_content_y, m.ctrl, m.shift, m.initial_sel.clone(), m.applied_sel.clone(), false))
            });
            if let Some((active, anchor_x, anchor_content_y, ctrl, shift, initial_sel, mut applied_sel, became_active)) = active_drag {
                if became_active {
                    redraw_row(h, ROWHOT.replace(-1));
                    SetTimer(h, MARQUEE_TIMER_ID, 30, None);
                }
                if active {
                    compute_marquee_updates(h, anchor_x, anchor_content_y, pt.x, pt.y, ctrl, shift, &initial_sel, &mut applied_sel);
                    MARQUEE.with(|c| {
                        if let Ok(mut slot) = c.try_borrow_mut() {
                            if let Some(m) = slot.as_mut().filter(|m| m.hwnd == h) {
                                m.applied_sel = applied_sel;
                            }
                        }
                    });
                    InvalidateRect(h, ptr::null(), 0);
                }
                return 0;
            }
            // hover row for list_draw (suppressed in left/right open gutters)
            let i = if is_details_view_in_sub(h) {
                let (_, hdr_bottom, _, _, _, pill_left, pill_right) = details_metrics(h);
                if pt.y < hdr_bottom || pt.x < pill_left || pt.x >= pill_right {
                    -1
                } else {
                    let mut ht: LVHITTESTINFO = std::mem::zeroed();
                    ht.pt = pt;
                    SendMessageW(h, LVM_HITTEST, 0, &mut ht as *mut _ as isize)
                }
            } else {
                let mut ht: LVHITTESTINFO = std::mem::zeroed();
                ht.pt = pt;
                SendMessageW(h, LVM_HITTEST, 0, &mut ht as *mut _ as isize)
            };
            let old = ROWHOT.replace(i);
            if old != i {
                redraw_row(h, old);
                redraw_row(h, i);
                let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                TrackMouseEvent(&mut tme);
            }
        }
        WM_TIMER if wp == MARQUEE_TIMER_ID => {
            let mut pt: POINT = std::mem::zeroed();
            GetCursorPos(&mut pt);
            ScreenToClient(h, &mut pt);
            let (cr, hdr_bottom, _, _, row_h, _, _) = details_metrics(h);
            let dy = marquee_scroll_delta(pt.y, hdr_bottom, cr.bottom, (row_h / 2).max(12));
            if dy != 0 {
                SendMessageW(h, LVM_SCROLL_MSG, 0, dy as isize);
            }
            let snap = MARQUEE.with(|c| {
                let Ok(mut slot) = c.try_borrow_mut() else { return None };
                let m = slot.as_mut().filter(|m| m.hwnd == h && m.active)?;
                m.cur_x = pt.x;
                m.cur_y = pt.y;
                Some((m.anchor_x, m.anchor_content_y, m.ctrl, m.shift, m.initial_sel.clone(), m.applied_sel.clone()))
            });
            if let Some((anchor_x, anchor_content_y, ctrl, shift, initial_sel, mut applied_sel)) = snap {
                compute_marquee_updates(h, anchor_x, anchor_content_y, pt.x, pt.y, ctrl, shift, &initial_sel, &mut applied_sel);
                MARQUEE.with(|c| {
                    if let Ok(mut slot) = c.try_borrow_mut() {
                        if let Some(m) = slot.as_mut().filter(|m| m.hwnd == h) {
                            m.applied_sel = applied_sel;
                        }
                    }
                });
                InvalidateRect(h, ptr::null(), 0);
            }
            return 0;
        }
        WM_LBUTTONUP => {
            let finished = MARQUEE.with_borrow_mut(|slot| slot.take().filter(|m| m.hwnd == h));
            if let Some(m) = finished {
                KillTimer(h, MARQUEE_TIMER_ID);
                if GetCapture() == h {
                    ReleaseCapture();
                }
                if m.active {
                    InvalidateRect(h, ptr::null(), 0);
                } else if let Some(row) = m.hit_row {
                    let count = m.initial_sel.len();
                    if m.shift && count > 0 {
                        let mark = SendMessageW(h, LVM_GETSELECTIONMARK_MSG, 0, 0);
                        let anchor = usize::try_from(mark).ok().filter(|&a| a < count).unwrap_or(row);
                        if !m.ctrl {
                            clear_all_selected(h);
                        }
                        for idx in anchor.min(row)..=anchor.max(row) {
                            if !is_header_row(h, idx) {
                                set_item_selected(h, idx, true, idx == row);
                            }
                        }
                        if mark < 0 || (mark as usize) >= count {
                            SendMessageW(h, LVM_SETSELECTIONMARK_MSG, 0, anchor as isize);
                        }
                    } else if m.ctrl {
                        let cur = m.initial_sel.get(row).copied().unwrap_or(false);
                        set_item_selected(h, row, !cur, true);
                        SendMessageW(h, LVM_SETSELECTIONMARK_MSG, 0, row as isize);
                    } else {
                        clear_all_selected(h);
                        set_item_selected(h, row, true, true);
                        SendMessageW(h, LVM_SETSELECTIONMARK_MSG, 0, row as isize);
                    }
                } else if !m.ctrl && !m.shift {
                    clear_all_selected(h);
                }
                return 0;
            }
        }
        WM_CAPTURECHANGED => {
            let cleared = MARQUEE.with_borrow_mut(|slot| {
                if slot.as_ref().is_some_and(|m| m.hwnd == h) {
                    slot.take()
                } else {
                    None
                }
            });
            if let Some(m) = cleared {
                KillTimer(h, MARQUEE_TIMER_ID);
                if m.active {
                    InvalidateRect(h, ptr::null(), 0);
                }
            }
        }
        WM_KEYDOWN if wp as u32 == VK_ESCAPE as u32 => {
            let cancelled = MARQUEE.with_borrow_mut(|slot| {
                if slot.as_ref().is_some_and(|m| m.hwnd == h && m.active) {
                    slot.take()
                } else {
                    None
                }
            });
            if let Some(m) = cancelled {
                KillTimer(h, MARQUEE_TIMER_ID);
                if GetCapture() == h {
                    ReleaseCapture();
                }
                for (i, &want) in m.initial_sel.iter().enumerate() {
                    if want != m.applied_sel[i] {
                        set_item_selected(h, i, want, false);
                    }
                }
                InvalidateRect(h, ptr::null(), 0);
                return 0;
            }
        }
        WM_RBUTTONDOWN | WM_LBUTTONDBLCLK if is_details_view_in_sub(h) => {
            let pt = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
            let (cr, hdr_bottom, _, _, _, pill_left, pill_right) = details_metrics(h);
            if pt.y >= hdr_bottom && pt.x < pill_left {
                if m == WM_RBUTTONDOWN {
                    clear_all_selected(h);
                }
                let mx = (pill_right + sc(4)).min((cr.right - 1).max(0)) as u16 as isize;
                let my = (pt.y as u16 as isize) << 16;
                return DefSubclassProc(h, m, wp, my | mx);
            }
        }
        WM_MOUSELEAVE => {
            redraw_row(h, ROWHOT.replace(-1));
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            InvalidateRect(h, ptr::null(), 0); // the selection is accent-coloured only while the list has the focus
        }
        WM_NOTIFY => {
            let nm = &*(lp as *const NMCUSTOMDRAW);
            let hdr = SendMessageW(h, LVM_GETHEADER, 0, 0) as HWND;
            if nm.hdr.hwndFrom == hdr && nm.hdr.code == NM_CUSTOMDRAW {
                return match nm.dwDrawStage {
                    CDDS_PREPAINT => {
                        let b = CreateSolidBrush(pal().bg); // the bar behind the columns too
                        FillRect(nm.hdc, &nm.rc, b);
                        DeleteObject(b);
                        CDRF_NOTIFYITEMDRAW as isize
                    }
                    CDDS_ITEMPREPAINT => {
                        let (dc, r, i) = (nm.hdc, nm.rc, nm.dwItemSpec);
                        let b = CreateSolidBrush(pal().bg);
                        FillRect(dc, &r, b);
                        DeleteObject(b);
                        fill(dc, rc(r.right - 1, r.top + sc(8), r.right, r.bottom - sc(8)), pal().line, 0);
                        let mut buf = [0u16; 128];
                        let mut it: HDITEMW = std::mem::zeroed();
                        it.mask = HDI_TEXT;
                        it.pszText = buf.as_mut_ptr();
                        it.cchTextMax = 128;
                        SendMessageW(hdr, HDM_GETITEMW, i, &mut it as *mut _ as isize);
                        let sorted = SORT_COL.load(Relaxed) == i;
                        let arrow = if !sorted { "" } else if SORT_ASC.load(Relaxed) { "  \u{2191}" } else { "  \u{2193}" };
                        let f = font(13, if sorted { 600 } else { 400 }, ui_face()) as HFONT;
                        let of = SelectObject(dc, f);
                        SetBkMode(dc, TRANSPARENT as i32);
                        let align = if i == 3 { DT_RIGHT } else { DT_LEFT }; // the size column is right-aligned like its numbers
                        let pad_l = if i == 0 { sc(26) } else { sc(10) };
                        text(dc, &format!("{}{arrow}", wstr(buf.as_ptr())), rc(r.left + pad_l, r.top, r.right - sc(12), r.bottom), if sorted { pal().text } else { pal().dim }, align);
                        SelectObject(dc, of);
                        DeleteObject(f);
                        CDRF_SKIPDEFAULT as isize
                    }
                    _ => 0,
                };
            }
        }
        _ => {}
    }
    DefSubclassProc(h, m, wp, lp)
}

// ---------- layout and hit testing ----------

struct Layout { tabs: Vec<RECT>, close: Vec<RECT>, plus: RECT, back: RECT, fwd: RECT, up: RECT, reload: RECT, pill: RECT, search: RECT, view: RECT, more: RECT, cmds: Vec<RECT> }

fn rc(l: i32, t: i32, r: i32, b: i32) -> RECT { RECT { left: l, top: t, right: r, bottom: b } }

fn layout(cw: i32, n: usize) -> Layout {
    let (ty0, ty1) = (sc(8), sc(36));
    let tw = ((cw - sc(12) * 2 - sc(36)) / n.max(1) as i32 - sc(4)).clamp(sc(90), sc(220));
    let tabs: Vec<RECT> = (0..n as i32).map(|i| { let l = sc(12) + i * (tw + sc(4)); rc(l, ty0, l + tw, ty1) }).collect();
    let close = tabs.iter().map(|t| rc(t.right - sc(26), (t.top + t.bottom) / 2 - sc(10), t.right - sc(6), (t.top + t.bottom) / 2 + sc(10))).collect();
    let px = tabs.last().map_or(sc(12), |t| t.right + sc(4));
    let plus = rc(px, ty0 + sc(2), px + sc(26), ty1 - sc(2));
    let (by0, by1, bs) = (sc(44), sc(80), sc(36));
    let btn = |i: i32| rc(sc(12) + i * (bs + sc(4)), by0, sc(12) + i * (bs + sc(4)) + bs, by1);
    let more = rc(cw - sc(12) - bs, by0, cw - sc(12), by1);
    let view = rc(more.left - sc(4) - bs, by0, more.left - sc(4), by1);
    let search = rc(view.left - sc(4) - bs, by0, view.left - sc(4), by1);
    let reload = btn(3);
    // command buttons only while the address pill keeps a usable width
    let cmds: Vec<RECT> = if cw >= sc(900) { (4..9).map(btn).collect() } else { vec![] };
    let pill = rc(cmds.last().unwrap_or(&reload).right + sc(8), by0, search.left - sc(8), by1);
    Layout { tabs, close, plus, back: btn(0), fwd: btn(1), up: btn(2), reload, pill, search, view, more, cmds }
}

fn inside(r: &RECT, x: i32, y: i32) -> bool { x >= r.left && x < r.right && y >= r.top && y < r.bottom }

fn hit(l: &Layout, x: i32, y: i32) -> i32 {
    for (i, c) in l.close.iter().enumerate() { if inside(c, x, y) && l.tabs.len() > 1 { return CLOSE + i as i32; } }
    for (i, t) in l.tabs.iter().enumerate() { if inside(t, x, y) { return TAB + i as i32; } }
    for (k, r) in [(BACK, &l.back), (FWD, &l.fwd), (UP, &l.up), (RELOAD, &l.reload), (SEARCH, &l.search), (VIEW, &l.view), (MORE, &l.more), (PLUS, &l.plus)] {
        if inside(r, x, y) { return k; }
    }
    for (i, r) in l.cmds.iter().enumerate() { if inside(r, x, y) { return CMD + i as i32; } }
    NONE
}

/// Puts the address box inside the pill.
pub fn place_edit(chrome: HWND) {
    unsafe {
        let edit = ST.with(|c| c.try_borrow().map_or(ptr::null_mut(), |s| s.edit));
        if edit.is_null() { return; }
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(chrome, &mut r);
        let p = layout(r.right, 1).pill;
        let eh = sc(20);
        MoveWindow(edit, p.left + sc(40), (p.top + p.bottom - eh) / 2, (p.right - p.left - sc(40) - sc(16)).max(0), eh, 1);
        if GetFocus() != edit { ShowWindow(edit, SW_HIDE); } // the path parts are painted instead until the pill is clicked
    }
}

// ---------- painting ----------

/// GDI+ for anti-aliased rounded shapes (started once in main); fill() falls back to plain GDI without it.
pub fn gdiplus_start() {
    use windows_sys::Win32::Graphics::GdiPlus::{GdiplusStartup, GdiplusStartupInput};
    unsafe {
        let (mut tok, mut inp): (usize, GdiplusStartupInput) = (0, std::mem::zeroed());
        inp.GdiplusVersion = 1;
        GdiplusStartup(&mut tok, &inp, ptr::null_mut());
    }
}

/// Fills `r` (right / bottom exclusive) in `c`; `rad` > 0 rounds the corners (rad = corner diameter), anti-aliased.
pub(crate) unsafe fn fill(dc: HDC, r: RECT, c: u32, rad: i32) {
    let rad = if winrust_common::style::style().square() { 0 } else { rad };
    use windows_sys::Win32::Graphics::GdiPlus::*;
    let (wd, ht) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    if wd <= 0.0 || ht <= 0.0 { return; }
    let mut g: *mut GpGraphics = ptr::null_mut();
    if rad <= 0 || GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        let b = CreateSolidBrush(c);
        if rad <= 0 {
            FillRect(dc, &r, b);
        } else {
            let (ob, op) = (SelectObject(dc, b), SelectObject(dc, GetStockObject(NULL_PEN)));
            RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, rad, rad);
            SelectObject(dc, ob);
            SelectObject(dc, op);
        }
        DeleteObject(b);
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    GdipSetPixelOffsetMode(g, PixelOffsetModeHalf); // pixel i spans [i, i+1): straight edges stay crisp
    let (x, y, d) = (r.left as f32, r.top as f32, (rad as f32).min(wd).min(ht));
    let mut path: *mut GpPath = ptr::null_mut();
    GdipCreatePath(FillModeAlternate, &mut path);
    GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
    GdipAddPathArc(path, x + wd - d, y, d, d, 270.0, 90.0);
    GdipAddPathArc(path, x + wd - d, y + ht - d, d, d, 0.0, 90.0);
    GdipAddPathArc(path, x, y + ht - d, d, d, 90.0, 90.0);
    GdipClosePathFigure(path);
    let mut br: *mut GpSolidFill = ptr::null_mut();
    GdipCreateSolidFill(0xFF00_0000 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255), &mut br); // COLORREF -> ARGB
    GdipFillPath(g, br as *mut GpBrush, path);
    GdipDeleteBrush(br as *mut GpBrush);
    GdipDeletePath(path);
    GdipDeleteGraphics(g);
}

pub(crate) unsafe fn text(dc: HDC, s: &str, mut r: RECT, c: u32, flags: u32) {
    SetTextColor(dc, c);
    DrawTextW(dc, w(s).as_ptr(), -1, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
}

/// A rounded highlight that eases in on hover and flashes in the accent colour on click; `base` is what it sits on.
unsafe fn glow(dc: HDC, key: i32, r: RECT, base: u32, to: u32, rad: i32, on: bool) {
    let (t, p) = (hv(key, on), press_t(key));
    if t > 0.01 || p > 0.0 { fill(dc, r, mix(mix(base, to, t), pal().accent, 0.45 * p), rad); }
}

unsafe fn paint_chrome(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let wdc = BeginPaint(hwnd, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    // everything painting needs from the window state, copied out so nothing is borrowed while drawing
    let snap = ST.with(|c| c.try_borrow().ok().map(|s| (s.tabs.iter().map(label).collect::<Vec<_>>(), s.active, s.hist.pos > 0, s.hist.pos + 1 < s.hist.v.len(), s.thumbs, s.edit, s.dir.clone())));
    let Some((labels, active, can_back, can_fwd, thumbs, edit, dir)) = snap else { EndPaint(hwnd, &ps); return };
    BUSY.set(false);
    let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cr.right, cr.bottom));
    let old = SelectObject(dc, bmp);
    let bg = CreateSolidBrush(pal().bg);
    FillRect(dc, &cr, bg);
    DeleteObject(bg);
    winrust_common::style::backdrop(dc, cr, sc(100) as f32 / 100.0);
    SetBkMode(dc, TRANSPARENT as i32);
    let l = layout(cr.right, labels.len());
    let hot = HOT.get();
    let (f_txt, f_glyph, f_small) = (font(13, 400, ui_face()) as HFONT, font(16, 400, winrust_common::style::icon_face()) as HFONT, font(12, 400, winrust_common::style::icon_face()) as HFONT);
    let of = SelectObject(dc, f_txt);

    // tabs
    for (i, t) in l.tabs.iter().enumerate() {
        let on = i == active;
        let (th, ta) = (hv(TAB + i as i32, hot == TAB + i as i32 || hot == CLOSE + i as i32), hv(1000 + i as i32, on));
        let p = press_t(TAB + i as i32);
        fill(dc, *t, mix(mix(mix(pal().bg, pal().hover, th), pal().active, ta), pal().accent, 0.35 * p), sc(8));
        if ta > 0.01 { fill(dc, rc(t.left + (t.right - t.left) / 2 - sc(12), t.bottom - sc(3), t.left + (t.right - t.left) / 2 + sc(12), t.bottom), mix(pal().active, pal().accent, ta), sc(3)); }
        SelectObject(dc, f_txt);
        text(dc, &labels[i], rc(t.left + sc(14), t.top, t.right - sc(if labels.len() > 1 { 30 } else { 10 }), t.bottom), mix(pal().dim, pal().text, ta.max(th)), DT_LEFT);
        if labels.len() > 1 && (on || th > 0.05) {
            let c = l.close[i];
            glow(dc, CLOSE + i as i32, c, mix(pal().bg, pal().active, ta), pal().hover, sc(6), hot == CLOSE + i as i32);
            SelectObject(dc, f_small);
            text(dc, "\u{E711}", c, mix(pal().dim, pal().text, if hot == CLOSE + i as i32 { 1.0 } else { 0.4 }), DT_CENTER);
        }
    }
    glow(dc, PLUS, l.plus, pal().bg, pal().hover, sc(6), hot == PLUS);
    SelectObject(dc, f_small);
    text(dc, "\u{E710}", l.plus, pal().dim, DT_CENTER);

    // toolbar buttons
    SelectObject(dc, f_glyph);
    for (k, r, g, enabled) in [(BACK, l.back, "\u{E72B}", can_back), (FWD, l.fwd, "\u{E72A}", can_fwd), (UP, l.up, "\u{E74A}", true), (RELOAD, l.reload, "\u{E72C}", true), (SEARCH, l.search, "\u{E721}", true), (VIEW, l.view, if thumbs { "\u{E8FD}" } else { "\u{E80A}" }, true), (MORE, l.more, "\u{E712}", true)] {
        if enabled { glow(dc, k, r, pal().bg, pal().hover, sc(8), hot == k); }
        text(dc, g, r, if enabled { pal().text } else { off() }, DT_CENTER);
    }

    for (i, r) in l.cmds.iter().enumerate() {
        glow(dc, CMD + i as i32, *r, pal().bg, pal().hover, sc(8), hot == CMD + i as i32);
        text(dc, CMD_GLYPHS[i], *r, pal().text, DT_CENTER);
    }

    // address pill: accent outline while it is being edited
    let focused = !edit.is_null() && GetFocus() == edit;
    let f = hv(2000, focused);
    fill(dc, l.pill, mix(pal().line, pal().accent, f), sc(18));
    fill(dc, rc(l.pill.left + 1, l.pill.top + 1, l.pill.right - 1, l.pill.bottom - 1), pill(), sc(17));
    SelectObject(dc, f_glyph);
    let searching = SEARCHING.with_borrow(|s| s.clone());
    text(dc, if searching.is_some() { "\u{E721}" } else { "\u{E838}" }, rc(l.pill.left + sc(10), l.pill.top, l.pill.left + sc(38), l.pill.bottom), mix(pal().dim, pal().accent, f), DT_CENTER);
    // not being edited: the path as clickable parts, like Windows 11 Explorer ("C: > Users > me"); the edit box is hidden
    let mut crumbs = vec![];
    if !focused {
        let (x0, x1) = (l.pill.left + sc(40), l.pill.right - sc(12));
        let (t, b) = (l.pill.top + sc(5), l.pill.bottom - sc(5));
        if let Some(q) = &searching {
            SelectObject(dc, f_txt);
            text(dc, &format!("Results for \u{201C}{q}\u{201D}"), rc(x0 + sc(6), l.pill.top, x1, l.pill.bottom), pal().accent, DT_LEFT);
        } else {
            let parts = crumbs_of(&dir);
            let width = |s: &str| { let mut r = rc(0, 0, 0, 0); DrawTextW(dc, w(s).as_ptr(), -1, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX); r.right + sc(16) };
            let chev = sc(18);
            SelectObject(dc, f_txt);
            let ws: Vec<i32> = parts.iter().map(|p| width(&p.0)).collect();
            // too long: drop parts from the left; a "..." part then opens the last one dropped
            let mut first = 0;
            while first + 1 < parts.len() && ws[first..].iter().sum::<i32>() + chev * (parts.len() - first) as i32 + width("\u{2026}") > x1 - x0 { first += 1; }
            let mut shown: Vec<(String, PathBuf, i32)> = vec![];
            if first > 0 { shown.push(("\u{2026}".into(), parts[first - 1].1.clone(), width("\u{2026}"))); }
            shown.extend(parts[first..].iter().zip(&ws[first..]).map(|(p, &wd)| (p.0.clone(), p.1.clone(), wd)));
            let mut x = x0;
            let last = shown.len().saturating_sub(1);
            for (i, (label, path, wd)) in shown.into_iter().enumerate() {
                let r = rc(x, t, (x + wd).min(x1), b);
                glow(dc, CRUMB + i as i32, r, pill(), pal().hover, sc(8), hot == CRUMB + i as i32);
                SelectObject(dc, f_txt);
                text(dc, &label, r, if i == last { pal().text } else { mix(pal().dim, pal().text, if hot == CRUMB + i as i32 { 1.0 } else { 0.35 }) }, DT_CENTER);
                crumbs.push((r, path));
                x = r.right;
                if i < last {
                    SelectObject(dc, f_small);
                    text(dc, "\u{E76C}", rc(x, t, x + chev, b), mix(pal().dim, pill(), 0.3), DT_CENTER);
                    x += chev;
                }
            }
        }
    }
    CRUMBS.set(crumbs);

    fill(dc, rc(0, cr.bottom - 1, cr.right, cr.bottom), pal().line, 0); // hairline under the chrome
    BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
    SelectObject(dc, of);
    for f in [f_txt, f_glyph, f_small] { DeleteObject(f); }
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    if BUSY.get() { SetTimer(hwnd, 4, 16, None); } else { KillTimer(hwnd, 4); }
    EndPaint(hwnd, &ps);
}

/// Item / selection counts and the sort order, along the bottom edge.
pub unsafe fn paint_status(h: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let dc = BeginPaint(h, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(h, &mut cr);
    let strip = rc(0, cr.bottom - sc(STATUS_H), cr.right, cr.bottom);
    let bg = CreateSolidBrush(pal().bg);
    FillRect(dc, &strip, bg);
    DeleteObject(bg);
    winrust_common::style::backdrop(dc, strip, sc(100) as f32 / 100.0);
    fill(dc, rc(0, strip.top, cr.right, strip.top + 1), pal().line, 0); // hairline above the status line
    let snap = ST.with(|c| {
        c.try_borrow().ok().map(|s| {
            // selected count and the total size of the selected files
            let (mut n, mut bytes, mut i) = (0usize, 0u64, -1isize);
            loop {
                i = SendMessageW(s.list, LVM_GETNEXTITEM, i as usize, LVNI_SELECTED as isize);
                let Some(r) = usize::try_from(i).ok().and_then(|i| s.rows.get(i)) else { break };
                if r.hdr { continue; }
                n += 1;
                if !r.dir { bytes += r.size; }
            }
            (s.rows.iter().filter(|r| !r.hdr).count(), n, bytes)
        })
    });
    if let Some((n, sel, bytes)) = snap {
        let selected = |s: usize| tf!("выбрано: {}", "{} selected", ja: "{} 個選択", pt: "{} selecionado(s)", zh: "已选择 {} 项", s);
        let left = match (sel, bytes) {
            (0, _) => items_text(n),
            (s, 0) => format!("{}  \u{00B7}  {}", items_text(n), selected(s)),
            (s, b) => format!("{}  \u{00B7}  {}  \u{00B7}  {}", items_text(n), selected(s), size_text(b)),
        };
        let left = crate::jobs::status_text().unwrap_or(left); // a copy, packing or unpacking in progress
        let by = [
            t!("Имя", "Name", ja: "名前", pt: "Nome", zh: "名称"),
            t!("Дата", "Date", ja: "日付", pt: "Data", zh: "日期"),
            t!("Тип", "Type", ja: "種類", pt: "Tipo", zh: "类型"),
            t!("Размер", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小"),
        ][SORT_COL.load(Relaxed).min(3)];
        let right = format!("{by} {}", if SORT_ASC.load(Relaxed) { "\u{2191}" } else { "\u{2193}" });
        let f = font(12, 400, ui_face()) as HFONT;
        let of = SelectObject(dc, f);
        SetBkMode(dc, TRANSPARENT as i32);
        text(dc, &left, rc(strip.left + sc(14), strip.top, strip.right / 2, strip.bottom), pal().dim, DT_LEFT);
        text(dc, &right, rc(strip.right / 2, strip.top, strip.right - sc(14), strip.bottom), pal().dim, DT_RIGHT);
        SelectObject(dc, of);
        DeleteObject(f);
    }
    EndPaint(h, &ps);
}

pub unsafe fn status_dirty(h: HWND) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(h, &mut cr);
    let strip = rc(0, cr.bottom - sc(STATUS_H), cr.right, cr.bottom);
    InvalidateRect(h, &strip, 0);
}

// ---------- chrome window ----------

pub unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    let layout_now = || {
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        layout(r.right, ST.with(|c| c.try_borrow().map_or(1, |s| s.tabs.len())))
    };
    match m {
        WM_PAINT => paint_chrome(h),
        WM_ERASEBKGND => return 1,
        WM_SIZE => { place_edit(h); InvalidateRect(h, ptr::null(), 0); } // the pill and the tabs re-flow: repaint it all
        WM_TIMER if wp == 4 => { InvalidateRect(h, ptr::null(), 0); }
        WM_MOUSEMOVE => {
            let k = match hit(&layout_now(), x, y) { NONE => crumb_at(x, y).map_or(NONE, |i| CRUMB + i as i32), k => k };
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            if HOT.replace(k) != k { InvalidateRect(h, ptr::null(), 0); }
        }
        WM_MOUSELEAVE => {
            HOT.set(NONE);
            InvalidateRect(h, ptr::null(), 0);
        }
        WM_LBUTTONDOWN | WM_MBUTTONDOWN => {
            let l = layout_now();
            let k = hit(&l, x, y);
            if k == NONE {
                if let Some(i) = crumb_at(x, y) {
                    PRESS.set((CRUMB + i as i32, now()));
                    PostMessageW(GetParent(h), WM_UI, 21, i as isize); // a path part: go there
                } else if inside(&l.pill, x, y) {
                    // the rest of the pill: type a path
                    let edit = ST.with(|c| c.try_borrow().map_or(ptr::null_mut(), |s| s.edit));
                    SetFocus(edit);
                    SendMessageW(edit, EM_SETSEL, 0, -1);
                }
                InvalidateRect(h, ptr::null(), 0);
                return 0;
            }
            PRESS.set((k, now()));
            InvalidateRect(h, ptr::null(), 0);
            let (act, idx) = match k {
                k if (CMD..CMD + 5).contains(&k) => (k as usize - CMD as usize + 10, 0), BACK => (4, 0), FWD => (5, 0), UP => (6, 0), RELOAD => (7, 0), SEARCH => (9, 0), VIEW => (8, 0), MORE => (23, 0), PLUS => (3, 0),
                k if k >= CLOSE => (2, (k - CLOSE) as isize),
                k => (if m == WM_MBUTTONDOWN { 2 } else { 1 }, (k - TAB) as isize), // middle click on a tab closes it
            };
            PostMessageW(GetParent(h), WM_UI, act, idx);
        }
        WM_COMMAND if (wp >> 16) == 0x0100 || (wp >> 16) == 0x0200 => {
            // edit got / lost focus: shown only while typing (the path parts otherwise), outline colour
            ShowWindow(lp as HWND, if (wp >> 16) == 0x0100 { SW_SHOW } else { SW_HIDE });
            InvalidateRect(h, ptr::null(), 0);
        }
        WM_CTLCOLOREDIT => {
            // the address box: white text on the pill's colour
            let dc = wp as HDC;
            SetTextColor(dc, pal().text);
            SetBkColor(dc, pill());
            if BRUSH.get() == 0 { BRUSH.set(CreateSolidBrush(pill()) as isize); }
            return BRUSH.get();
        }
        WM_RBUTTONUP => {
            // right click on a pinned folder: unpin it
            if let Some(p) = nav_hit(y).and_then(nav_path).filter(|p| pins().contains(p)) {
                let menu = CreatePopupMenu();
                AppendMenuW(menu, MF_STRING, 1, w(t!("Открепить от быстрого доступа", "Unpin from Quick access", ja: "クイック アクセスからピン留めを解除", pt: "Desafixar do Acesso rápido", zh: "从快速访问取消固定")).as_ptr());
                let mut pt: POINT = std::mem::zeroed();
                GetCursorPos(&mut pt);
                let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, h, ptr::null());
                DestroyMenu(menu);
                if id == 1 { toggle_pin(&p); }
            }
        }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    0
}


// ---------- navigation pane (left): quick access folders and the drives, like Explorer's ----------

pub const NAV_W: i32 = 232;
const NAV_ROW: i32 = 34;
const NAV_HEAD: i32 = 32;

struct NavItem { title: String, path: PathBuf, glyph: &'static str, cap: Option<(u64, u64)> } // empty path = section heading; cap = (free, total) bytes of a drive

const NAV_DRIVE: i32 = 52; // a drive row also shows how full it is

fn nav_h(it: &NavItem) -> i32 {
    sc(if it.path.as_os_str().is_empty() { NAV_HEAD } else if it.cap.is_some() { NAV_DRIVE } else { NAV_ROW })
}

thread_local! {
    static NAV: RefCell<Vec<NavItem>> = const { RefCell::new(Vec::new()) };
    static NAVWND: Cell<isize> = const { Cell::new(0) };
    static NAVHOT: Cell<i32> = const { Cell::new(-1) };
    static NAVSCROLL: Cell<i32> = const { Cell::new(0) }; // px the pane is scrolled down (many drives, #326)
}

/// Folders the user pinned to Quick access: %APPDATA%\WinRust\rust-explorer-pins.txt, one path per line.
fn pins_file() -> Option<PathBuf> { env::var_os("APPDATA").map(|a| PathBuf::from(a).join("WinRust").join("rust-explorer-pins.txt")) }

pub fn pins() -> Vec<PathBuf> {
    pins_file().and_then(|f| fs::read_to_string(f).ok()).map(|s| s.lines().map(str::trim).filter(|l| !l.is_empty()).map(PathBuf::from).collect()).unwrap_or_default()
}

/// Pins `p` (or unpins it when already pinned) and rebuilds the left pane.
pub fn toggle_pin(p: &Path) {
    let mut v = pins();
    if let Some(i) = v.iter().position(|x| x == p) { v.remove(i); } else { v.push(p.to_path_buf()); }
    if let Some(f) = pins_file() {
        if let Some(d) = f.parent() { let _ = fs::create_dir_all(d); }
        let _ = fs::write(f, v.iter().map(|x| x.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n"));
    }
    let h = NAVWND.get() as HWND;
    if !h.is_null() { nav_init(h); nav_dirty(); }
}

/// Reads the drives again: one was plugged in or removed (#186).
pub fn nav_refresh() {
    let h = NAVWND.get() as HWND;
    if !h.is_null() { nav_init(h); nav_dirty(); }
}

pub fn nav_window() -> isize { NAVWND.get() }

/// The pane's item at height `y` and the folder it opens (for a drop onto it).
pub fn nav_at(y: i32) -> Option<(usize, PathBuf)> { nav_hit(y).and_then(|i| nav_path(i).map(|p| (i, p))) }

/// Lights the item a drag is over (-1: none).
pub fn nav_hot(i: i32) {
    if NAVHOT.replace(i) != i { nav_dirty(); }
}

/// The installed Linux distributions, from the registry: asking the \\wsl.localhost share would start them.
fn wsl_distros() -> Vec<String> {
    use windows_sys::Win32::System::Registry::*;
    const LXSS: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";
    let (mut out, mut k) = (vec![], ptr::null_mut());
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, w(LXSS).as_ptr(), 0, KEY_READ, &mut k) != 0 { return out; }
        for i in 0.. {
            let (mut name, mut n) = ([0u16; 64], 64u32);
            if RegEnumKeyExW(k, i, name.as_mut_ptr(), &mut n, ptr::null(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) != 0 { break; }
            let key = format!(r"HKCU\{LXSS}\{}", String::from_utf16_lossy(&name[..n as usize]));
            out.extend(winrust_common::reg::get_text(&key, "DistributionName").filter(|d| !d.starts_with("docker-desktop")));
        }
        RegCloseKey(k);
    }
    out
}

pub fn nav_init(h: HWND) {
    NAVWND.set(h as isize);
    let home = PathBuf::from(env::var_os("USERPROFILE").unwrap_or_default());
    let head = |lbl: &str| NavItem { title: lbl.into(), path: PathBuf::new(), glyph: "", cap: None };
    let mut v = vec![head(t!("Быстрый доступ", "Quick access", ja: "クイック アクセス", pt: "Acesso rápido", zh: "快速访问")), NavItem { title: t!("Главная", "Home", ja: "ホーム", pt: "Início", zh: "主页").into(), path: home.clone(), glyph: "\u{E80F}", cap: None }];
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos};
    let known = [
        (t!("Рабочий стол", "Desktop", ja: "デスクトップ", pt: "Área de Trabalho", zh: "桌面"), &FOLDERID_Desktop, "\u{E7F4}"),
        (t!("Загрузки", "Downloads", ja: "ダウンロード", pt: "Downloads", zh: "下载"), &FOLDERID_Downloads, "\u{E896}"),
        (t!("Документы", "Documents", ja: "ドキュメント", pt: "Documentos", zh: "文档"), &FOLDERID_Documents, "\u{E8A5}"),
        (t!("Изображения", "Pictures", ja: "ピクチャ", pt: "Imagens", zh: "图片"), &FOLDERID_Pictures, "\u{E91B}"),
        (t!("Музыка", "Music", ja: "ミュージック", pt: "Música", zh: "音乐"), &FOLDERID_Music, "\u{E8D6}"),
        (t!("Видео", "Videos", ja: "ビデオ", pt: "Vídeos", zh: "视频"), &FOLDERID_Videos, "\u{E714}"),
    ];
    for (lbl, id, g) in known {
        let Some(p) = crate::sh::known_dir(id).filter(|p| p.is_dir()) else { continue };
        v.push(NavItem { title: lbl.into(), path: p, glyph: g, cap: None });
    }
    if let Some(p) = env::var_os("OneDrive").map(PathBuf::from).filter(|p| p.is_dir()) {
        v.push(NavItem { title: "OneDrive".into(), path: p, glyph: "\u{E753}", cap: None });
    }
    v.push(NavItem { title: t!("Корзина", "Recycle Bin", ja: "ごみ箱", pt: "Lixeira", zh: "回收站").into(), path: PathBuf::from(crate::BIN), glyph: "\u{E74D}", cap: None });
    for p in pins() {
        if p.is_dir() { v.push(NavItem { title: p.file_name().map_or_else(|| p.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned()), path: p, glyph: "\u{E718}", cap: None }); }
    }
    v.push(head(t!("Этот компьютер", "This PC", ja: "PC", pt: "Este Computador", zh: "此电脑")));
    unsafe {
        use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
        let mask = GetLogicalDrives();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 { continue; }
            let letter = (b'A' + i as u8) as char;
            let root = format!("{letter}:\\");
            // fixed and removable disks only: asking a dead network share for its label would stall the window
            let ty = GetDriveTypeW(w(&root).as_ptr());
            if ty == 4 {
                // a mapped network drive: listed without label and size, they would stall the window while a share is down
                v.push(NavItem { title: tf!("Сетевой диск ({}:)", "Network Drive ({}:)", ja: "ネットワーク ドライブ ({}:)", pt: "Unidade de rede ({}:)", zh: "网络驱动器（{}:）", letter), path: PathBuf::from(root), glyph: "\u{E8CE}", cap: None });
                continue;
            }
            if !matches!(ty, 2 | 3) { continue; }
            let mut label = [0u16; 64];
            let ok = GetVolumeInformationW(w(&root).as_ptr(), label.as_mut_ptr(), 64, ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), 0);
            let name = if ok != 0 { wstr(label.as_ptr()) } else { String::new() };
            let (mut free, mut total) = (0u64, 0u64);
            let cap = (GetDiskFreeSpaceExW(w(&root).as_ptr(), &mut free, &mut total, ptr::null_mut()) != 0 && total > 0).then_some((free, total));
            let base = if name.is_empty() { t!("Локальный диск", "Local Disk", ja: "ローカル ディスク", pt: "Disco local", zh: "本地磁盘") } else { &name };
            v.push(NavItem { title: format!("{base} ({letter}:)"), path: PathBuf::from(root), glyph: "\u{EDA2}", cap });
        }
    }
    for d in wsl_distros() {
        v.push(NavItem { path: PathBuf::from(format!(r"\\wsl.localhost\{d}\")), title: d, glyph: "\u{E756}", cap: None });
    }
    if !crate::sh::portable_devices().is_empty() {
        v.push(NavItem { title: crate::sh::PORTABLE.into(), path: PathBuf::from(crate::sh::PORTABLE), glyph: "\u{E8EA}", cap: None }); // cell phone glyph
    }
    NAV.with_borrow_mut(|n| *n = v);
}

pub fn nav_wnd() -> HWND { NAVWND.get() as HWND }

pub fn nav_path(i: usize) -> Option<PathBuf> {
    NAV.with_borrow(|n| n.get(i).map(|x| x.path.clone()).filter(|p| !p.as_os_str().is_empty()))
}

pub fn nav_dirty() {
    let h = NAVWND.get() as HWND;
    if !h.is_null() { unsafe { InvalidateRect(h, ptr::null(), 0) }; }
}

/// Chrome on top, the pane on the left (hidden when the window is narrow), the list takes the rest.
pub unsafe fn layout_children(cw: i32, ch: i32) {
    let (chrome, list) = ST.with(|c| c.try_borrow().map_or((ptr::null_mut(), ptr::null_mut()), |s| (s.tab, s.list)));
    let nav = NAVWND.get() as HWND;
    let (top, status) = (sc(CHROME_H), sc(STATUS_H));
    let nw = if cw > sc(760) { sc(NAV_W) } else { 0 };
    let h = (ch - top - status).max(0);
    MoveWindow(chrome, 0, 0, cw, top, 1);
    MoveWindow(nav, 0, top, nw, h, 1);
    MoveWindow(list, nw, top, cw - nw, h, 1);
    fit_columns(list);
}

/// The pane's scroll offset after moving by `by` px: never past the first or the last item.
fn nav_clamp(cur: i32, by: i32, content: i32, view: i32) -> i32 {
    (cur + by).min(content - view).max(0)
}

unsafe fn nav_scroll(hwnd: HWND, by: i32) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    let content = NAV.with_borrow(|n| n.iter().map(nav_h).sum::<i32>()) + sc(16);
    let s = nav_clamp(NAVSCROLL.get(), by, content, cr.bottom);
    if NAVSCROLL.replace(s) != s { InvalidateRect(hwnd, ptr::null(), 0); }
}

/// Item under y (None over headings or empty space).
fn nav_hit(y: i32) -> Option<usize> {
    let mut top = sc(8) - NAVSCROLL.get();
    NAV.with_borrow(|n| {
        for (i, it) in n.iter().enumerate() {
            let hgt = nav_h(it);
            if y >= top && y < top + hgt { return (!it.path.as_os_str().is_empty()).then_some(i); }
            top += hgt;
        }
        None
    })
}

unsafe fn paint_nav(hwnd: HWND) {
    nav_scroll(hwnd, 0); // the window grew or a drive left: back inside the list
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let wdc = BeginPaint(hwnd, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    BUSY.set(false);
    let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cr.right.max(1), cr.bottom.max(1)));
    let old = SelectObject(dc, bmp);
    let bg = CreateSolidBrush(pal().bg);
    FillRect(dc, &cr, bg);
    DeleteObject(bg);
    winrust_common::style::backdrop(dc, cr, sc(100) as f32 / 100.0);
    SetBkMode(dc, TRANSPARENT as i32);
    let (f_txt, f_head, f_glyph, f_small) = (font(13, 400, ui_face()) as HFONT, font(12, 600, ui_face()) as HFONT, font(16, 400, winrust_common::style::icon_face()) as HFONT, font(11, 400, ui_face()) as HFONT);
    let of = SelectObject(dc, f_txt);
    // where we are = the deepest item that contains the current folder
    let cur = ST.with(|c| c.try_borrow().ok().map(|s| s.dir.to_string_lossy().to_lowercase())).unwrap_or_default();
    let hot = NAVHOT.get();
    NAV.with_borrow(|n| {
        let here = n.iter().enumerate().filter(|(_, it)| !it.path.as_os_str().is_empty() && cur.starts_with(&it.path.to_string_lossy().to_lowercase())).max_by_key(|(_, it)| it.path.as_os_str().len()).map(|(i, _)| i);
        let mut y = sc(8) - NAVSCROLL.get();
        for (i, it) in n.iter().enumerate() {
            if it.path.as_os_str().is_empty() {
                SelectObject(dc, f_head);
                text(dc, &it.title.to_uppercase(), rc(sc(18), y + sc(6), cr.right - sc(8), y + sc(NAV_HEAD)), pal().dim, DT_LEFT);
                y += sc(NAV_HEAD);
                continue;
            }
            let hgt = nav_h(it);
            let r = rc(sc(8), y, cr.right - sc(8), y + hgt);
            let (th, ta) = (hv(5000 + i as i32, hot == i as i32), hv(6000 + i as i32, here == Some(i)));
            let p = press_t(5000 + i as i32);
            if th.max(ta) > 0.01 || p > 0.0 { fill(dc, r, mix(mix(mix(pal().bg, pal().hover, th), pal().active, ta), pal().accent, 0.3 * p), sc(10)); }
            if ta > 0.01 { fill(dc, rc(r.left, y + sc(10), r.left + sc(3), y + hgt - sc(10)), mix(pal().active, pal().accent, ta), sc(3)); }
            let line = rc(r.left, y, r.right, y + sc(NAV_ROW)); // the title line (a drive has its usage bar below it)
            SelectObject(dc, f_glyph);
            text(dc, it.glyph, rc(r.left + sc(10), line.top, r.left + sc(40), line.bottom), mix(pal().dim, pal().accent, ta), DT_CENTER);
            SelectObject(dc, f_txt);
            text(dc, &it.title, rc(r.left + sc(48), line.top, r.right - sc(8), line.bottom), mix(pal().dim, pal().text, ta.max(th)), DT_LEFT);
            if let Some((free, total)) = it.cap {
                // usage bar like Windows' "This PC": accent, red once the drive is more than 90 % full
                let used = 1.0 - free as f32 / total as f32;
                let bar = rc(r.left + sc(48), y + sc(30), r.right - sc(14), y + sc(34));
                fill(dc, bar, mix(pal().bg, pal().text, 0.12), sc(4));
                let fw = ((bar.right - bar.left) as f32 * used) as i32;
                fill(dc, rc(bar.left, bar.top, bar.left + fw.max(sc(4)), bar.bottom), if used > 0.9 { winrust_common::style::BAD } else { pal().accent }, sc(4));
                SelectObject(dc, f_small);
                let gb = |b: u64| b as f64 / 1_073_741_824.0;
                text(dc, &format!("{:.0} GB free of {:.0} GB", gb(free), gb(total)), rc(bar.left, bar.bottom + sc(1), r.right - sc(8), y + hgt - sc(2)), pal().dim, DT_LEFT);
            }
            y += hgt;
        }
    });
    fill(dc, rc(cr.right - 1, 0, cr.right, cr.bottom), pal().line, 0); // hairline between the pane and the list
    BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
    SelectObject(dc, of);
    for f in [f_txt, f_head, f_glyph, f_small] { DeleteObject(f); }
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    if BUSY.get() { SetTimer(hwnd, 4, 16, None); } else { KillTimer(hwnd, 4); }
    EndPaint(hwnd, &ps);
}

pub unsafe extern "system" fn nav_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
    match m {
        WM_PAINT => paint_nav(h),
        WM_ERASEBKGND => return 1,
        WM_TIMER if wp == 4 => { InvalidateRect(h, ptr::null(), 0); }
        WM_MOUSEMOVE => {
            let k = nav_hit(y).map_or(-1, |i| i as i32);
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            if NAVHOT.replace(k) != k { InvalidateRect(h, ptr::null(), 0); }
        }
        WM_MOUSELEAVE => { NAVHOT.set(-1); InvalidateRect(h, ptr::null(), 0); }
        // one wheel notch (120) = two rows
        WM_MOUSEWHEEL => nav_scroll(h, -i32::from((wp >> 16) as u16 as i16) * sc(NAV_ROW * 2) / 120),
        WM_RBUTTONUP => {
            if let Some(i) = nav_hit(y) { PostMessageW(GetParent(h), WM_UI, 22, i as isize); }
        }
        WM_LBUTTONDOWN => {
            if let Some(i) = nav_hit(y) {
                PRESS.set((5000 + i as i32, now()));
                InvalidateRect(h, ptr::null(), 0);
                PostMessageW(GetParent(h), WM_UI, 20, i as isize);
            }
        }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    0
}

#[cfg(test)]
mod nav_tests {
    #[test]
    fn pane_scroll_stays_inside_the_list() {
        use super::nav_clamp;
        assert_eq!(nav_clamp(0, -50, 900, 400), 0);
        assert_eq!(nav_clamp(0, 50, 900, 400), 50);
        assert_eq!(nav_clamp(480, 50, 900, 400), 500);
        assert_eq!(nav_clamp(500, 0, 300, 400), 0); // everything fits
    }

    #[test]
    fn win10_and_win11_theme_mapping() {
        use super::{list_themes, os_build, preferred_app_mode};
        // Win10 1809 (build 17763): AllowDarkModeForApp(BOOL) -> 0 light, 1 dark
        assert_eq!(preferred_app_mode(true, 17763), 0);
        assert_eq!(preferred_app_mode(false, 17763), 1);
        // Win10 1903..22H2 (18362, 19045) & Win11 (22000, 22631, 26100): SetPreferredAppMode -> 3 ForceLight, 2 ForceDark
        for build in [18362, 19045, 22000, 22631, 26100] {
            assert_eq!(preferred_app_mode(true, build), 3, "build {build} light");
            assert_eq!(preferred_app_mode(false, build), 2, "build {build} dark");
        }
        assert_eq!(list_themes(true), ("Explorer", "ItemsView"));
        assert_eq!(list_themes(false), ("DarkMode_Explorer", "DarkMode_ItemsView"));
        assert!(os_build() >= 10240);
    }

    #[test]
    fn scrollbar_theme_follows_light_and_dark_mode() {
        use super::*;
        unsafe {
            InitCommonControlsEx(&INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_LISTVIEW_CLASSES,
            });
            let inst = GetModuleHandleW(ptr::null());
            let cls = w("RxSbTestHost");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: inst,
                lpszClassName: cls.as_ptr(),
                ..std::mem::zeroed()
            });
            let parent = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                cls.as_ptr(),
                w("sb-test").as_ptr(),
                WS_POPUP | WS_CLIPCHILDREN,
                -16000,
                -16000,
                340,
                260,
                ptr::null_mut(),
                ptr::null_mut(),
                inst,
                ptr::null(),
            );
            assert!(!parent.is_null());
            let list = CreateWindowExW(
                0,
                w("SysListView32").as_ptr(),
                ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_VSCROLL | LVS_REPORT | LVS_OWNERDATA,
                0,
                0,
                340,
                260,
                parent,
                ptr::null_mut(),
                inst,
                ptr::null(),
            );
            assert!(!list.is_null());
            let mut col: LVCOLUMNW = std::mem::zeroed();
            let mut hdr = w("Name");
            col.mask = LVCF_TEXT | LVCF_WIDTH;
            col.pszText = hdr.as_mut_ptr();
            col.cx = 280;
            SendMessageW(list, LVM_INSERTCOLUMNW, 0, &col as *const _ as isize);
            SendMessageW(list, LVM_SETITEMCOUNT, 200, 0);
            ShowWindow(parent, SW_SHOWNOACTIVATE);
            UpdateWindow(list);

            let sample_vscroll_luma = |light: bool| -> f32 {
                apply_app_mode(light);
                apply_list_theme(list, light);
                let mut wr: RECT = std::mem::zeroed();
                let mut cr: RECT = std::mem::zeroed();
                GetWindowRect(list, &mut wr);
                GetClientRect(list, &mut cr);
                let w_px = (wr.right - wr.left).max(1);
                let h_px = (wr.bottom - wr.top).max(1);
                let sb_left = cr.right.clamp(0, w_px - 2);
                let sb_w = (w_px - sb_left).max(1);
                let sdc = GetDC(ptr::null_mut());
                let mdc = CreateCompatibleDC(sdc);
                let mut bi: BITMAPINFO = std::mem::zeroed();
                bi.bmiHeader = BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w_px,
                    biHeight: -h_px,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..std::mem::zeroed()
                };
                let mut bits: *mut std::ffi::c_void = ptr::null_mut();
                let bmp = CreateDIBSection(mdc, &bi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
                let old = SelectObject(mdc, bmp as _);
                let pxs = std::slice::from_raw_parts_mut(bits as *mut u32, (w_px * h_px) as usize);
                pxs.fill(0x0080_8080);
                // PRF_NONCLIENT (0x02) | PRF_CLIENT (0x04) | PRF_ERASEBKGND (0x08)
                SendMessageW(list, 0x0317, mdc as usize, 0x0E);
                let y0 = h_px / 3;
                let y1 = (h_px * 2) / 3;
                let x0 = sb_left + sb_w / 4;
                let x1 = (sb_left + (sb_w * 3) / 4).max(x0 + 1).min(w_px);
                let mut sum = 0.0f64;
                let mut cnt = 0u64;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let p = pxs[(y * w_px + x) as usize];
                        let r = ((p >> 16) & 0xFF) as f64;
                        let g = ((p >> 8) & 0xFF) as f64;
                        let b = (p & 0xFF) as f64;
                        sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
                        cnt += 1;
                    }
                }
                SelectObject(mdc, old);
                DeleteObject(bmp as _);
                DeleteDC(mdc);
                ReleaseDC(ptr::null_mut(), sdc);
                (sum / cnt.max(1) as f64) as f32
            };

            let dark1 = sample_vscroll_luma(false);
            let light = sample_vscroll_luma(true);
            let dark2 = sample_vscroll_luma(false);
            let build = os_build();
            eprintln!("rust-explorer scrollbar check (OS build {build}): dark1={dark1:.1}, light={light:.1}, dark2={dark2:.1}");
            assert!(dark1 < 100.0, "expected dark scrollbar < 100, got {dark1}");
            assert!(light > 170.0, "expected light scrollbar > 170, got {light}");
            assert!(dark2 < 100.0, "expected dark2 scrollbar < 100, got {dark2}");

            DestroyWindow(parent);
            UnregisterClassW(cls.as_ptr(), inst);
            dark_mode();
        }
    }

    #[test]
    fn name_col_width_reserves_marquee_gutter_without_squishing() {
        use super::name_col_width;
        // Wide window (client=1000, rest=396): avail=604, spare=404, 404/3=134 -> clamped to max_gutter=120 => col0=484
        assert_eq!(name_col_width(1000, 396, 200, 64, 120), 484);
        // Medium window (client=700, rest=396): avail=304, spare=104, 104/3=34 -> min_gutter=64 => col0=240
        assert_eq!(name_col_width(700, 396, 200, 64, 120), 240);
        // Very narrow window (client=550, rest=396): avail=154 <= min_name=200 => clamps to 200
        assert_eq!(name_col_width(550, 396, 200, 64, 120), 200);
    }

    #[test]
    fn classify_details_click_distinguishes_gutters_blank_and_items() {
        use super::{DetailsClickZone, classify_details_click};
        assert_eq!(classify_details_click(10, Some(0), false, false, 18, 180, 600), DetailsClickZone::EmptyGutter);
        assert_eq!(classify_details_click(610, Some(0), false, false, 18, 180, 600), DetailsClickZone::EmptyGutter);
        assert_eq!(classify_details_click(100, None, false, false, 18, 180, 600), DetailsClickZone::EmptyGutter);
        assert_eq!(classify_details_click(100, Some(2), false, true, 18, 180, 600), DetailsClickZone::EmptyGutter);
        assert_eq!(classify_details_click(100, Some(3), false, false, 18, 180, 600), DetailsClickZone::NormalItem);
        assert_eq!(classify_details_click(250, Some(3), false, false, 18, 180, 600), DetailsClickZone::BlankOnUnselectedRow(3));
        // Already-selected row stays draggable from anywhere inside the row pill
        assert_eq!(classify_details_click(250, Some(3), true, false, 18, 180, 600), DetailsClickZone::NormalItem);
    }

    #[test]
    fn marquee_row_range_and_scroll_delta_work_across_bounds() {
        use super::{marquee_row_range, marquee_scroll_delta};
        // Normal downward & reverse upward drags
        assert_eq!(marquee_row_range(10, 90, 36, 10, 50, 200, 18, 600), Some((0, 2)));
        assert_eq!(marquee_row_range(90, 10, 36, 10, 50, 200, 18, 600), Some((0, 2)));
        // Drag purely in the right gutter outside pill_right selects no rows
        assert_eq!(marquee_row_range(10, 90, 36, 10, 620, 680, 18, 600), None);
        // Drag below the last item ignores trailing empty space cleanly
        assert_eq!(marquee_row_range(100, 600, 36, 5, 10, 300, 18, 600), Some((2, 4)));
        assert_eq!(marquee_row_range(300, 600, 36, 5, 10, 300, 18, 600), None);
        // Auto-scroll speed scales smoothly outside viewport
        assert_eq!(marquee_scroll_delta(100, 28, 300, 18), 0);
        assert!(marquee_scroll_delta(10, 28, 300, 18) < 0);
        assert!(marquee_scroll_delta(330, 28, 300, 18) > 0);
    }

    #[test]
    fn details_list_right_gutter_hittest_is_empty() {
        use super::*;
        unsafe {
            init_scale();
            InitCommonControlsEx(&INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_LISTVIEW_CLASSES,
            });
            let inst = GetModuleHandleW(ptr::null());
            let cls = w("RxGutterTestHost");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: inst,
                lpszClassName: cls.as_ptr(),
                ..std::mem::zeroed()
            });
            let parent = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                cls.as_ptr(),
                w("gutter-test").as_ptr(),
                WS_POPUP | WS_CLIPCHILDREN,
                -16000,
                -16000,
                900,
                320,
                ptr::null_mut(),
                ptr::null_mut(),
                inst,
                ptr::null(),
            );
            assert!(!parent.is_null());
            let list = CreateWindowExW(
                0,
                w("SysListView32").as_ptr(),
                ptr::null(),
                WS_CHILD | WS_VISIBLE | LVS_REPORT | LVS_OWNERDATA,
                0,
                0,
                900,
                320,
                parent,
                ptr::null_mut(),
                inst,
                ptr::null(),
            );
            assert!(!list.is_null());
            for (idx, width) in [360, 160, 140, 96].into_iter().enumerate() {
                let mut col: LVCOLUMNW = std::mem::zeroed();
                let mut hdr = w("Col");
                col.mask = LVCF_TEXT | LVCF_WIDTH;
                col.pszText = hdr.as_mut_ptr();
                col.cx = width;
                SendMessageW(list, LVM_INSERTCOLUMNW, idx, &col as *const _ as isize);
            }
            SendMessageW(list, LVM_SETITEMCOUNT, 10, 0);
            style_list(list);
            fit_columns(list);
            ShowWindow(parent, SW_SHOWNOACTIVATE);
            UpdateWindow(list);
            let col_total: i32 = (0..4).map(|k| SendMessageW(list, LVM_GETCOLUMNWIDTH, k, 0) as i32).sum();
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(list, &mut cr);
            assert!(cr.right - col_total >= sc(64), "expected right gutter >= 64px, got {} (cr={}, total={})", cr.right - col_total, cr.right, col_total);

            let mut r0 = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
            SendMessageW(list, LVM_GETITEMRECT, 0, &mut r0 as *mut _ as isize);
            let mut r2 = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
            SendMessageW(list, LVM_GETITEMRECT, 2, &mut r2 as *mut _ as isize);
            let mid_y = (r0.top + r0.bottom) / 2;

            let mut ht_in: LVHITTESTINFO = std::mem::zeroed();
            ht_in.pt = POINT { x: 40, y: mid_y };
            assert_eq!(SendMessageW(list, LVM_HITTEST, 0, &mut ht_in as *mut _ as isize), 0);

            let mut ht_out: LVHITTESTINFO = std::mem::zeroed();
            ht_out.pt = POINT { x: col_total + 12, y: mid_y };
            assert_eq!(SendMessageW(list, LVM_HITTEST, 0, &mut ht_out as *mut _ as isize), -1);

            // Real subclassed mouse messages + right-gutter marquee drag across rows 0..=2 must not crash and must select them
            let pack = |x: i32, y: i32| ((y as u16 as isize) << 16) | (x as u16 as isize);
            SendMessageW(list, WM_MOUSEMOVE, 0, pack(col_total + 12, mid_y));
            assert_eq!(row_hot(), -1);
            SendMessageW(list, WM_LBUTTONDOWN, 1, pack(col_total + 12, mid_y));
            SendMessageW(list, WM_MOUSEMOVE, 1, pack(120, (r2.top + r2.bottom) / 2));
            SendMessageW(list, WM_LBUTTONUP, 0, pack(120, (r2.top + r2.bottom) / 2));
            for idx in 0..=2usize {
                assert_ne!(SendMessageW(list, LVM_GETITEMSTATE, idx, LVIS_SELECTED as isize) & LVIS_SELECTED as isize, 0, "row {idx} should be marquee-selected");
            }
            assert_eq!(SendMessageW(list, LVM_GETITEMSTATE, 3, LVIS_SELECTED as isize) & LVIS_SELECTED as isize, 0);

            DestroyWindow(parent);
            UnregisterClassW(cls.as_ptr(), inst);
            dark_mode();
        }
    }
}

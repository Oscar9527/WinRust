//! RxFence child window: hit testing, move/8-edge resize with snapping & guide lines,
//! roll-up/hover animation, multi-select/lasso/scroll, inline popup edit, menus, and OLE drag & drop.
#![allow(unsafe_op_in_unsafe_fn)]
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::c_void,
    path::{Path, PathBuf},
    ptr,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};
use windows::{
    core::{Ref, Result as WinResult, implement},
    Win32::{
        Foundation::{HWND as WHWND, POINTL},
        System::{
            Com::IDataObject,
            Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl, RegisterDragDrop, RevokeDragDrop},
            SystemServices::MODIFIERKEYS_FLAGS,
        },
    },
};
use windows_sys::Win32::{
    Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{
        ClientToScreen, CreateSolidBrush, DeleteObject, GetMonitorInfoW,
        MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, PtInRect, ScreenToClient,
        SetBkColor, SetTextColor,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{
            Dialogs::{CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW},
            EM_SETSEL, WM_MOUSELEAVE,
        },
        Input::KeyboardAndMouse::{
            GetCapture, GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE,
            TRACKMOUSEEVENT, TrackMouseEvent, VK_CONTROL, VK_MENU, VK_SHIFT,
        },
        WindowsAndMessaging::*,
    },
};
use winrust_common::{style::{self, pal, ui_face}, t};

use super::{
    model::{ALL_CATS, Fence, FenceKind, SortMode, ViewMode, normalize_exts},
    render::{
        BTN_LOCK, BTN_MENU, BTN_OPEN_FOLDER, BTN_ROLL, BTN_VIEW, RenderItem, RenderState,
        mix_rgb, paint_fence, paint_guides,
    },
    rules::{EDGE_BOTTOM, EDGE_LEFT, EDGE_RIGHT, EDGE_TOP, GuideLine, effective_fence_rect, snap_rect},
};
use crate::ui::sc;

pub const CLASS_FENCE: &str = "RxFence";
pub const CLASS_GUIDE: &str = "RxFenceGuide";
const CLASS_EDIT_HOST: &str = "RxFenceEditHost";

const TIMER_ANIM: usize = 1;
const TIMER_LEAVE_COLLAPSE: usize = 2;
const TIMER_DROP_EXPAND: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HitPart {
    None,
    TitleBar,
    BtnOpenFolder,
    BtnView,
    BtnLock,
    BtnRoll,
    BtnMenu,
    Resize(u8),
    Scrollbar,
    Item(usize),
    ContentEmpty,
}

#[derive(Clone, Copy, Debug)]
pub struct FenceMetrics {
    pub title_h: i32,
    pub icon_px: i32,
    pub font_px: i32,
    pub cell_w: i32,
    pub cell_h: i32,
    pub pad_x: i32,
    pub pad_y: i32,
    pub gap_x: i32,
    pub gap_y: i32,
    pub cols: usize,
    pub content_h: i32,
}

impl FenceMetrics {
    pub fn compute(w: i32, item_count: usize, icon_scale: u32, dpi_scale: f32, view: ViewMode) -> Self {
        let s = |v: i32| ((v as f32 * dpi_scale).round() as i32).max(1);
        let title_h = s(32);
        let sc_i = icon_scale as i32;
        let font_px = s((13 * sc_i + 50) / 100).clamp(s(13), s(16));
        if view == ViewMode::List {
            let icon_px = s((18 * sc_i + 50) / 100).clamp(s(16), s(28));
            let pad_x = s(8);
            let pad_y = s(6);
            let gap_x = 0;
            let gap_y = s(2);
            let cell_w = (w - pad_x * 2 - s(6)).max(s(80));
            let cell_h = (icon_px + s(10)).max(s(28));
            let cols = 1;
            let rows = item_count as i32;
            let content_h = if rows == 0 {
                pad_y * 2
            } else {
                pad_y * 2 + rows * cell_h + (rows - 1) * gap_y
            };
            return Self {
                title_h,
                icon_px,
                font_px,
                cell_w,
                cell_h,
                pad_x,
                pad_y,
                gap_x,
                gap_y,
                cols,
                content_h,
            };
        }
        let icon_px = s((32 * sc_i + 50) / 100).max(16);
        let cell_w = s((82 * sc_i + 50) / 100).max(s(64));
        let cell_h = s((86 * sc_i + 50) / 100).max(icon_px + s(12) + 3 * font_px);
        let pad_x = s(10);
        let pad_y = s(8);
        let gap_x = s(4);
        let gap_y = s(4);
        let avail_w = (w - pad_x * 2 - s(6)).max(cell_w);
        let cols = ((avail_w + gap_x) / (cell_w + gap_x)).max(1) as usize;
        let rows = if item_count == 0 {
            0
        } else {
            item_count.div_ceil(cols) as i32
        };
        let content_h = if rows == 0 {
            pad_y * 2
        } else {
            pad_y * 2 + rows * cell_h + (rows - 1) * gap_y
        };
        Self {
            title_h,
            icon_px,
            font_px,
            cell_w,
            cell_h,
            pad_x,
            pad_y,
            gap_x,
            gap_y,
            cols,
            content_h,
        }
    }

    pub fn item_rect(&self, idx: usize, scroll_y: i32) -> RECT {
        let col = (idx % self.cols) as i32;
        let row = (idx / self.cols) as i32;
        let left = self.pad_x + col * (self.cell_w + self.gap_x);
        let top = self.title_h + self.pad_y + row * (self.cell_h + self.gap_y) - scroll_y;
        RECT {
            left,
            top,
            right: left + self.cell_w,
            bottom: top + self.cell_h,
        }
    }
}

pub fn title_button_rects(w: i32, title_h: i32, is_portal: bool, dpi_scale: f32) -> Vec<(HitPart, RECT)> {
    let s = |v: i32| ((v as f32 * dpi_scale).round() as i32).max(1);
    let btn_sz = s(24);
    let btn_gap = s(2);
    let btn_y = (title_h - btn_sz) / 2;
    let mut right_x = w - s(6);
    let mut out = Vec::new();
    let mut push = |part: HitPart| {
        out.push((
            part,
            RECT {
                left: right_x - btn_sz,
                top: btn_y,
                right: right_x,
                bottom: btn_y + btn_sz,
            },
        ));
        right_x -= btn_sz + btn_gap;
    };
    push(HitPart::BtnMenu);
    push(HitPart::BtnRoll);
    push(HitPart::BtnLock);
    push(HitPart::BtnView);
    if is_portal {
        push(HitPart::BtnOpenFolder);
    }
    out
}

pub fn hit_test(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    title_h: i32,
    rolled: bool,
    locked: bool,
    is_portal: bool,
    has_scrollbar: bool,
    item_rects: &[RECT],
    dpi_scale: f32,
) -> HitPart {
    if x < 0 || y < 0 || x >= w || y >= h {
        return HitPart::None;
    }
    let margin = ((6.0 * dpi_scale).round() as i32).max(4);
    if !locked {
        let mut mask = 0u8;
        if x < margin {
            mask |= EDGE_LEFT;
        } else if x >= w - margin {
            mask |= EDGE_RIGHT;
        }
        if !rolled {
            if y < margin {
                mask |= EDGE_TOP;
            } else if y >= h - margin {
                mask |= EDGE_BOTTOM;
            }
        }
        if mask != 0 {
            return HitPart::Resize(mask);
        }
    }

    if y < title_h {
        for (part, r) in title_button_rects(w, title_h, is_portal, dpi_scale) {
            if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
                return part;
            }
        }
        return HitPart::TitleBar;
    }

    if has_scrollbar && x >= w - ((10.0 * dpi_scale).round() as i32) {
        return HitPart::Scrollbar;
    }

    for (idx, r) in item_rects.iter().enumerate() {
        if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
            return HitPart::Item(idx);
        }
    }

    HitPart::ContentEmpty
}

#[derive(Clone)]
struct ResolvedEntry {
    key: String,
    label: String,
    path: PathBuf,
    dir: bool,
    size: u64,
    time: u64,
    is_bin: bool,
}

#[derive(Clone, Copy)]
struct MoveDragState {
    edge_mask: u8,
    start_cursor: POINT,
    start_rect: RECT, // desktop-client coords
}

struct FenceWinState {
    id: u32,
    cur_h: i32,
    scroll_y: i32,
    hover_btn: i32,
    hover_item: Option<usize>,
    selected: Vec<usize>,
    anchor: Option<usize>,
    hover_expanded: bool,
    drag_expanded: bool,
    menu_open: bool,
    renaming: bool,
    drop_hover: bool,
    press_item: Option<usize>,
    press_pt: POINT,
    lasso: Option<(POINT, POINT)>,
    move_drag: Option<MoveDragState>,
    scroll_drag: bool,
}

impl FenceWinState {
    fn new(f: &Fence) -> Self {
        let th = sc(32);
        Self {
            id: f.id,
            cur_h: if f.rolled { th } else { f.h },
            scroll_y: 0,
            hover_btn: 0,
            hover_item: None,
            selected: Vec::new(),
            anchor: None,
            hover_expanded: false,
            drag_expanded: false,
            menu_open: false,
            renaming: false,
            drop_hover: false,
            press_item: None,
            press_pt: POINT { x: 0, y: 0 },
            lasso: None,
            move_drag: None,
            scroll_drag: false,
        }
    }
}

thread_local! {
    static WIN_STATES: RefCell<HashMap<isize, FenceWinState>> = RefCell::new(HashMap::new());
}

pub fn dpi_scale_factor_pub() -> f32 {
    dpi_scale_factor()
}

fn dpi_scale_factor() -> f32 {
    sc(100) as f32 / 100.0
}

fn desktop_origin_in_client() -> (i32, i32) {
    crate::desk::origin()
}

fn resolve_entries(f: &Fence) -> Vec<ResolvedEntry> {
    match &f.kind {
        FenceKind::Virtual => {
            let (rows, user_dir) = super::with_runtime(|rt| (rt.desktop_rows.clone(), rt.user_desktop.clone()));
            let mut out: Vec<ResolvedEntry> = Vec::new();
            for key in &f.items {
                if let Some(r) = rows.iter().find(|r| r.name.eq_ignore_ascii_case(key)) {
                    let is_bin = r.name == crate::BIN;
                    let path = if is_bin {
                        PathBuf::from(crate::BIN)
                    } else {
                        user_dir.join(&r.name)
                    };
                    out.push(ResolvedEntry {
                        key: r.name.clone(),
                        label: crate::shown_name(&r.name, true),
                        path,
                        dir: r.dir,
                        size: r.size,
                        time: r.time,
                        is_bin,
                    });
                }
            }
            if f.sort != SortMode::Manual {
                out.sort_by(|a, b| {
                    let dirs = (!a.dir).cmp(&!b.dir);
                    let ord = match f.sort {
                        SortMode::Date => b.time.cmp(&a.time),
                        SortMode::Size => b.size.cmp(&a.size),
                        SortMode::Type => crate::type_text(&a.key, a.dir).cmp(&crate::type_text(&b.key, b.dir)),
                        _ => a.label.to_lowercase().cmp(&b.label.to_lowercase()),
                    };
                    dirs.then(ord).then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
                });
            }
            out
        }
        FenceKind::Portal(dir) => {
            let entries = super::with_runtime(|rt| rt.portal_entries.get(&f.id).cloned())
                .unwrap_or_else(|| super::portal::read_portal_dir(dir, f.sort));
            entries
                .into_iter()
                .map(|e| ResolvedEntry {
                    key: e.name.clone(),
                    label: crate::shown_name(&e.name, true),
                    path: e.path,
                    dir: e.dir,
                    size: e.size,
                    time: e.time,
                    is_bin: false,
                })
                .collect()
        }
    }
}

fn clamp_scroll(scroll_y: i32, content_h: i32, win_h: i32, title_h: i32) -> i32 {
    let body_h = (win_h - title_h).max(0);
    let max_s = (content_h - body_h).max(0);
    scroll_y.clamp(0, max_s)
}

pub unsafe fn register_classes(inst: *mut c_void) {
    let cls_fence = crate::w(CLASS_FENCE);
    let wc_fence = WNDCLASSW {
        style: CS_DBLCLKS,
        lpfnWndProc: Some(fence_proc),
        hInstance: inst,
        hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
        lpszClassName: cls_fence.as_ptr(),
        ..std::mem::zeroed()
    };
    RegisterClassW(&wc_fence);

    let cls_guide = crate::w(CLASS_GUIDE);
    let wc_guide = WNDCLASSW {
        lpfnWndProc: Some(DefWindowProcW),
        hInstance: inst,
        lpszClassName: cls_guide.as_ptr(),
        ..std::mem::zeroed()
    };
    RegisterClassW(&wc_guide);

    let cls_edit = crate::w(CLASS_EDIT_HOST);
    let wc_edit = WNDCLASSW {
        lpfnWndProc: Some(edit_host_proc),
        hInstance: inst,
        hCursor: LoadCursorW(ptr::null_mut(), IDC_IBEAM),
        lpszClassName: cls_edit.as_ptr(),
        ..std::mem::zeroed()
    };
    RegisterClassW(&wc_edit);
}

pub unsafe fn create_guide_window(inst: *mut c_void) -> HWND {
    CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        crate::w(CLASS_GUIDE).as_ptr(),
        ptr::null(),
        WS_POPUP,
        0,
        0,
        1,
        1,
        ptr::null_mut(),
        ptr::null_mut(),
        inst,
        ptr::null(),
    )
}

pub unsafe fn update_guide_window(guide: HWND, guides: &[GuideLine]) {
    if guide.is_null() {
        return;
    }
    if guides.is_empty() {
        ShowWindow(guide, SW_HIDE);
        return;
    }
    let (vx, vy, vw, vh) = crate::virt();
    let (ox, oy) = desktop_origin_in_client();
    // Guides are in desk::origin()-relative coords; convert to virtual screen coords.
    let screen_guides: Vec<GuideLine> = guides
        .iter()
        .map(|g| GuideLine {
            horizontal: g.horizontal,
            pos: g.pos + vx + if g.horizontal { oy } else { ox },
            start: g.start + if g.horizontal { vx + ox } else { vy + oy },
            end: g.end + if g.horizontal { vx + ox } else { vy + oy },
        })
        .collect();
    SetWindowPos(
        guide,
        HWND_TOPMOST,
        vx,
        vy,
        vw.max(1),
        vh.max(1),
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    paint_guides(guide, vx, vy, vw.max(1), vh.max(1), &screen_guides);
}

pub unsafe fn create_fence_window(parent: HWND, fence: &Fence, hidden: bool, mons: &[RECT]) -> HWND {
    let inst = GetModuleHandleW(ptr::null());
    let (ox, oy) = desktop_origin_in_client();
    let th = sc(32);
    let eff = effective_fence_rect(fence.x, fence.y, fence.w, fence.h, fence.rolled, th, mons);
    let eff_w = (eff.right - eff.left).max(160);
    let eff_h = (eff.bottom - eff.top).max(90);
    let h = if fence.rolled { th } else { eff_h };
    let hwnd = CreateWindowExW(
        WS_EX_LAYERED,
        crate::w(CLASS_FENCE).as_ptr(),
        ptr::null(),
        WS_CHILD | WS_CLIPSIBLINGS,
        eff.left + ox,
        eff.top + oy,
        eff_w,
        h,
        parent,
        ptr::null_mut(),
        inst,
        ptr::null(),
    );
    if hwnd.is_null() {
        return hwnd;
    }
    WIN_STATES.with_borrow_mut(|m| {
        let mut st = FenceWinState::new(fence);
        if !fence.rolled {
            st.cur_h = eff_h;
        }
        m.insert(hwnd as isize, st);
    });
    let dt: IDropTarget = FenceDropTarget {
        fence_id: fence.id,
        hwnd: hwnd as isize,
    }
    .into();
    let _ = RegisterDragDrop(WHWND(hwnd as _), &dt);
    // Keep fences above the desktop SysListView32 (inside Progman).
    SetWindowPos(
        hwnd,
        HWND_TOP,
        eff.left + ox,
        eff.top + oy,
        eff_w,
        h,
        SWP_NOACTIVATE | if hidden { SWP_HIDEWINDOW } else { SWP_SHOWWINDOW },
    );
    paint_fence_hwnd(hwnd);
    hwnd
}

pub unsafe fn sync_fence_window_rect(hwnd: HWND, fence: &Fence, hidden: bool, mons: &[RECT]) {
    if hwnd.is_null() || IsWindow(hwnd) == 0 {
        return;
    }
    let (ox, oy) = desktop_origin_in_client();
    let th = sc(32);
    let eff = effective_fence_rect(fence.x, fence.y, fence.w, fence.h, fence.rolled, th, mons);
    let eff_w = (eff.right - eff.left).max(160);
    let eff_h = (eff.bottom - eff.top).max(90);
    let cur_h = WIN_STATES.with_borrow_mut(|m| {
        let st = m.entry(hwnd as isize).or_insert_with(|| FenceWinState::new(fence));
        if !fence.rolled {
            st.hover_expanded = false;
            st.drag_expanded = false;
            st.cur_h = eff_h;
        } else if !st.hover_expanded && !st.drag_expanded && !st.menu_open {
            st.cur_h = th;
        } else {
            st.cur_h = eff_h;
        }
        st.cur_h
    });
    SetWindowPos(
        hwnd,
        HWND_TOP,
        eff.left + ox,
        eff.top + oy,
        eff_w,
        cur_h,
        SWP_NOACTIVATE | if hidden { SWP_HIDEWINDOW } else { SWP_SHOWWINDOW },
    );
    paint_fence_hwnd(hwnd);
}

pub unsafe fn paint_fence_hwnd(hwnd: HWND) {
    if hwnd.is_null() || IsWindow(hwnd) == 0 {
        return;
    }
    let Some((id, cur_h, scroll_y, hover_btn, hover_item, selected, drop_hover, lasso)) =
        WIN_STATES.with_borrow(|m| {
            m.get(&(hwnd as isize)).map(|s| {
                (
                    s.id,
                    s.cur_h,
                    s.scroll_y,
                    s.hover_btn,
                    s.hover_item,
                    s.selected.clone(),
                    s.drop_hover,
                    s.lasso,
                )
            })
        })
    else {
        return;
    };

    let (fence, locked_all) = super::with_runtime(|rt| (rt.store.find(id).cloned(), rt.store.opts.locked_all));
    let Some(fence) = fence else {
        return;
    };
    let entries = resolve_entries(&fence);
    if selected.iter().any(|&i| i >= entries.len()) {
        WIN_STATES.with_borrow_mut(|m| {
            if let Some(s) = m.get_mut(&(hwnd as isize)) {
                s.selected.retain(|&i| i < entries.len());
            }
        });
    }
    let icon_scale = fence.style.icon_scale.map_or_else(crate::desktop_scale, |v| v as u32);
    let metrics = FenceMetrics::compute(fence.w, entries.len(), icon_scale, dpi_scale_factor(), fence.view);
    let clamped_scroll = clamp_scroll(scroll_y, metrics.content_h, cur_h, metrics.title_h);
    if clamped_scroll != scroll_y {
        WIN_STATES.with_borrow_mut(|m| {
            if let Some(s) = m.get_mut(&(hwnd as isize)) {
                s.scroll_y = clamped_scroll;
            }
        });
    }

    let items: Vec<RenderItem> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| RenderItem {
            label: e.label.clone(),
            size_text: if e.dir || e.is_bin {
                String::new()
            } else {
                crate::size_text(e.size)
            },
            path: e.path.clone(),
            dir: e.dir,
            is_bin: e.is_bin,
            rect: metrics.item_rect(i, clamped_scroll),
            selected: selected.contains(&i),
            hovered: hover_item == Some(i),
        })
        .collect();

    let p = pal();
    let bg_color = fence.style.bg.unwrap_or(p.bg);
    let title_bg_color = fence
        .style
        .title_bg
        .unwrap_or_else(|| mix_rgb(bg_color, p.text, 0.05));

    let st = RenderState {
        w: fence.w,
        h: cur_h.max(metrics.title_h),
        title_h: metrics.title_h,
        title: fence.title.clone(),
        view: fence.view,
        is_portal: fence.is_portal(),
        rolled: fence.rolled && cur_h <= metrics.title_h + 2,
        locked: fence.locked || locked_all,
        drop_hover,
        hover_btn,
        bg_color,
        title_bg_color,
        opacity: fence.style.opacity,
        title_opacity: fence.style.title_opacity,
        icon_px: metrics.icon_px,
        font_px: metrics.font_px,
        items,
        scroll_y: clamped_scroll,
        content_h: metrics.content_h,
        lasso: lasso.map(|(a, b)| RECT {
            left: a.x,
            top: a.y,
            right: b.x,
            bottom: b.y,
        }),
    };
    paint_fence(hwnd, &st);
}

fn target_height_for(hwnd: HWND, f: &Fence) -> i32 {
    let th = sc(32);
    WIN_STATES.with_borrow(|m| {
        let Some(s) = m.get(&(hwnd as isize)) else {
            return if f.rolled { th } else { f.h };
        };
        if !f.rolled || s.hover_expanded || s.drag_expanded || s.menu_open || s.renaming {
            f.h
        } else {
            th
        }
    })
}

unsafe fn start_anim(hwnd: HWND) {
    SetTimer(hwnd, TIMER_ANIM, 16, None);
}

fn cursor_for_hit(part: HitPart) -> *const u16 {
    match part {
        HitPart::Resize(m) => match m {
            m if m == EDGE_LEFT || m == EDGE_RIGHT => IDC_SIZEWE,
            m if m == EDGE_TOP || m == EDGE_BOTTOM => IDC_SIZENS,
            m if m == (EDGE_LEFT | EDGE_TOP) || m == (EDGE_RIGHT | EDGE_BOTTOM) => IDC_SIZENWSE,
            _ => IDC_SIZENESW,
        },
        HitPart::BtnOpenFolder
        | HitPart::BtnView
        | HitPart::BtnLock
        | HitPart::BtnRoll
        | HitPart::BtnMenu => IDC_HAND,
        _ => IDC_ARROW,
    }
}

fn compute_hit_at(hwnd: HWND, x: i32, y: i32) -> (HitPart, Option<Fence>, Vec<ResolvedEntry>, FenceMetrics) {
    let Some((id, cur_h, scroll_y)) = WIN_STATES.with_borrow(|m| m.get(&(hwnd as isize)).map(|s| (s.id, s.cur_h, s.scroll_y))) else {
        return (HitPart::None, None, Vec::new(), FenceMetrics::compute(300, 0, 100, dpi_scale_factor(), ViewMode::Icons));
    };
    let (f, locked_all) = super::with_runtime(|rt| (rt.store.find(id).cloned(), rt.store.opts.locked_all));
    let Some(f) = f else {
        return (HitPart::None, None, Vec::new(), FenceMetrics::compute(300, 0, 100, dpi_scale_factor(), ViewMode::Icons));
    };
    let entries = resolve_entries(&f);
    let icon_scale = f.style.icon_scale.map_or_else(crate::desktop_scale, |v| v as u32);
    let metrics = FenceMetrics::compute(f.w, entries.len(), icon_scale, dpi_scale_factor(), f.view);
    let clamped_scroll = clamp_scroll(scroll_y, metrics.content_h, cur_h, metrics.title_h);
    let item_rects: Vec<RECT> = (0..entries.len())
        .map(|i| metrics.item_rect(i, clamped_scroll))
        .collect();
    let rolled_now = f.rolled && cur_h <= metrics.title_h + 2;
    let has_sb = !rolled_now && metrics.content_h > (cur_h - metrics.title_h);
    let part = hit_test(
        x,
        y,
        f.w,
        cur_h,
        metrics.title_h,
        rolled_now,
        f.locked || locked_all,
        f.is_portal(),
        has_sb,
        &item_rects,
        dpi_scale_factor(),
    );
    (part, Some(f), entries, metrics)
}

pub fn fence_drop_insert_index(hwnd: HWND, pt_client: (i32, i32)) -> usize {
    let Some((id, cur_h, scroll_y)) = WIN_STATES.with_borrow(|m| m.get(&(hwnd as isize)).map(|s| (s.id, s.cur_h, s.scroll_y))) else {
        return usize::MAX;
    };
    let Some(f) = super::with_runtime(|rt| rt.store.find(id).cloned()) else {
        return usize::MAX;
    };
    let entries = resolve_entries(&f);
    let icon_scale = f.style.icon_scale.map_or_else(crate::desktop_scale, |v| v as u32);
    let metrics = FenceMetrics::compute(f.w, entries.len(), icon_scale, dpi_scale_factor(), f.view);
    if entries.is_empty() || pt_client.1 < metrics.title_h {
        return entries.len();
    }
    let clamped_scroll = clamp_scroll(scroll_y, metrics.content_h, cur_h, metrics.title_h);
    let col = ((pt_client.0 - metrics.pad_x).max(0) / (metrics.cell_w + metrics.gap_x)) as usize;
    let col = col.min(metrics.cols.saturating_sub(1));
    let row = ((pt_client.1 - metrics.title_h - metrics.pad_y + clamped_scroll).max(0)
        / (metrics.cell_h + metrics.gap_y)) as usize;
    (row * metrics.cols + col).min(entries.len())
}

// ---------- Floating inline edit popup (rename fence, rename item, custom extensions) ----------

#[derive(Clone)]
enum EditKind {
    FenceTitle(u32),
    CustomExts(u32),
    ItemRename(u32, PathBuf, String),
}

struct ActiveEdit {
    fence_hwnd: isize,
    host_hwnd: isize,
    edit_hwnd: isize,
    kind: EditKind,
    old_proc: isize,
    brush: isize,
    font: isize,
}

thread_local! {
    static ACTIVE_EDIT: RefCell<Option<ActiveEdit>> = const { RefCell::new(None) };
}
static EDIT_DONE: AtomicBool = AtomicBool::new(false);

unsafe fn open_inline_edit(fence_hwnd: HWND, screen_rect: RECT, initial: &str, kind: EditKind) {
    // Close any previous popup cleanly before opening the next one.
    let existing = ACTIVE_EDIT.with_borrow(|e| e.as_ref().map(|x| x.edit_hwnd as HWND));
    if let Some(prev) = existing {
        finish_inline_edit(prev, false);
    }
    WIN_STATES.with_borrow_mut(|m| {
        if let Some(s) = m.get_mut(&(fence_hwnd as isize)) {
            s.renaming = true;
        }
    });
    let inst = GetModuleHandleW(ptr::null());
    let ew = (screen_rect.right - screen_rect.left).max(sc(120));
    let eh = (screen_rect.bottom - screen_rect.top).max(sc(24));
    // Unowned WS_POPUP host window avoids Progman's WM_WINDOWPOSCHANGING forced HWND_BOTTOM / SWP_NOACTIVATE.
    let host = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        crate::w(CLASS_EDIT_HOST).as_ptr(),
        ptr::null(),
        WS_POPUP | WS_BORDER,
        screen_rect.left,
        screen_rect.top,
        ew,
        eh,
        ptr::null_mut(),
        ptr::null_mut(),
        inst,
        ptr::null(),
    );
    if host.is_null() {
        WIN_STATES.with_borrow_mut(|m| {
            if let Some(s) = m.get_mut(&(fence_hwnd as isize)) {
                s.renaming = false;
            }
        });
        return;
    }
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(host, &mut cr);
    let edit = CreateWindowExW(
        0,
        crate::w("EDIT").as_ptr(),
        crate::w(initial).as_ptr(),
        WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
        0,
        0,
        cr.right.max(1),
        cr.bottom.max(1),
        host,
        ptr::null_mut(),
        inst,
        ptr::null(),
    );
    if edit.is_null() {
        DestroyWindow(host);
        WIN_STATES.with_borrow_mut(|m| {
            if let Some(s) = m.get_mut(&(fence_hwnd as isize)) {
                s.renaming = false;
            }
        });
        return;
    }
    EDIT_DONE.store(false, Relaxed);
    let font = crate::ui::font(13, 400, ui_face());
    SendMessageW(edit, WM_SETFONT, font as usize, 1);
    let brush = CreateSolidBrush(pal().bg) as isize;
    let old_proc = SetWindowLongPtrW(edit, GWLP_WNDPROC, inline_edit_proc as *const () as isize);
    ACTIVE_EDIT.with_borrow_mut(|slot| {
        *slot = Some(ActiveEdit {
            fence_hwnd: fence_hwnd as isize,
            host_hwnd: host as isize,
            edit_hwnd: edit as isize,
            kind,
            old_proc,
            brush,
            font,
        });
    });
    ShowWindow(host, SW_SHOW);
    SetForegroundWindow(host);
    SetFocus(edit);
    SendMessageW(edit, EM_SETSEL, 0, -1);
}

unsafe fn finish_inline_edit(edit: HWND, commit: bool) {
    if EDIT_DONE.swap(true, Relaxed) {
        return;
    }
    let Some(info) = ACTIVE_EDIT.with_borrow_mut(|slot| slot.take()) else {
        DestroyWindow(edit);
        return;
    };
    // Unsubclass before reading text so WM_GETTEXT goes to the native EDIT proc instead of DefWindowProcW.
    SetWindowLongPtrW(edit, GWLP_WNDPROC, info.old_proc);
    let n = GetWindowTextLengthW(edit).max(0) as usize;
    let mut buf = vec![0u16; n + 1];
    if n > 0 {
        GetWindowTextW(edit, buf.as_mut_ptr(), n as i32 + 1);
    }
    let text = String::from_utf16_lossy(&buf[..n]).trim().to_string();
    let host = info.host_hwnd as HWND;
    if !host.is_null() && IsWindow(host) != 0 {
        DestroyWindow(host);
    } else if !edit.is_null() && IsWindow(edit) != 0 {
        DestroyWindow(edit);
    }
    if info.brush != 0 {
        DeleteObject(info.brush as _);
    }
    if info.font != 0 {
        DeleteObject(info.font as _);
    }
    let fh = info.fence_hwnd as HWND;
    WIN_STATES.with_borrow_mut(|m| {
        if let Some(s) = m.get_mut(&info.fence_hwnd) {
            s.renaming = false;
        }
    });

    if commit {
        match info.kind {
            EditKind::FenceTitle(id) => {
                super::with_runtime_mut(|rt| {
                    if let Some(f) = rt.store.find_mut(id) {
                        f.title = text;
                    }
                    if rt.desktop_hwnd != 0 {
                        super::model::save_store(&rt.store);
                    }
                });
                paint_fence_hwnd(fh);
            }
            EditKind::CustomExts(id) => {
                let exts = normalize_exts(&text);
                super::with_runtime_mut(|rt| {
                    if let Some(f) = rt.store.find_mut(id) {
                        f.custom_exts = exts;
                    }
                });
                super::schedule_save();
                super::post_reload_desktop();
            }
            EditKind::ItemRename(id, full_path, old_key) => {
                if !text.is_empty() && !text.contains(['\\', '/', ':']) {
                    let desk_hw = super::with_runtime(|rt| rt.desktop_hwnd);
                    if crate::sh::rename(desk_hw as *mut c_void, &full_path, &text).is_ok() {
                        super::with_runtime_mut(|rt| {
                            if let Some(f) = rt.store.find_mut(id) {
                                if !f.is_portal() {
                                    if let Some(pos) = f.items.iter().position(|x| x.eq_ignore_ascii_case(&old_key)) {
                                        if Path::new(&old_key).is_absolute() {
                                            if let Some(parent) = Path::new(&old_key).parent() {
                                                f.items[pos] = parent.join(&text).to_string_lossy().into_owned();
                                            }
                                        } else {
                                            f.items[pos] = text;
                                        }
                                    }
                                }
                            }
                        });
                        super::schedule_save();
                        super::post_reload_desktop();
                        super::on_portal_changed(id);
                    }
                }
            }
        }
    }
    // Re-check hover collapse if rolled.
    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    let mut wr: RECT = std::mem::zeroed();
    GetWindowRect(fh, &mut wr);
    if PtInRect(&wr, pt) == 0 {
        SetTimer(fh, TIMER_LEAVE_COLLAPSE, 250, None);
    }
}

unsafe extern "system" fn edit_host_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_CTLCOLOREDIT => {
            let brush = ACTIVE_EDIT.with_borrow(|slot| slot.as_ref().map_or(0, |e| e.brush));
            if brush != 0 {
                SetTextColor(wp as _, pal().text);
                SetBkColor(wp as _, pal().bg);
                return brush;
            }
        }
        WM_ACTIVATE if (wp & 0xFFFF) == 0 => {
            if let Some(edit) = ACTIVE_EDIT.with_borrow(|slot| slot.as_ref().map(|e| e.edit_hwnd as HWND)) {
                finish_inline_edit(edit, true);
            }
            return 0;
        }
        WM_CLOSE => {
            if let Some(edit) = ACTIVE_EDIT.with_borrow(|slot| slot.as_ref().map(|e| e.edit_hwnd as HWND)) {
                finish_inline_edit(edit, false);
            }
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(h, m, wp, lp)
}

unsafe extern "system" fn inline_edit_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m == WM_KEYDOWN {
        if wp == 0x0D {
            finish_inline_edit(h, true);
            return 0;
        }
        if wp == 0x1B {
            finish_inline_edit(h, false);
            return 0;
        }
    } else if m == WM_CHAR && (wp == 0x0D || wp == 0x1B) {
        return 0;
    } else if m == WM_CHAR && wp == 0x7F {
        crate::delete_word(h);
        return 0;
    }
    let old = ACTIVE_EDIT.with_borrow(|slot| slot.as_ref().map_or(0, |e| e.old_proc));
    if old != 0 {
        CallWindowProcW(std::mem::transmute::<isize, WNDPROC>(old), h, m, wp, lp)
    } else {
        DefWindowProcW(h, m, wp, lp)
    }
}

// ---------- Menus & Actions ----------

unsafe fn pick_custom_color(owner: HWND, initial: u32) -> Option<u32> {
    static mut CUST: [COLORREF; 16] = [0x0022_2224; 16];
    let mut cc: CHOOSECOLORW = std::mem::zeroed();
    cc.lStructSize = size_of::<CHOOSECOLORW>() as u32;
    cc.hwndOwner = owner;
    cc.rgbResult = initial;
    cc.lpCustColors = std::ptr::addr_of_mut!(CUST) as *mut COLORREF;
    cc.Flags = CC_FULLOPEN | CC_RGBINIT;
    if ChooseColorW(&mut cc) != 0 {
        Some(cc.rgbResult)
    } else {
        None
    }
}

unsafe fn show_fence_menu(hwnd: HWND, id: u32) {
    let Some(f) = super::with_runtime(|rt| rt.store.find(id).cloned()) else {
        return;
    };
    WIN_STATES.with_borrow_mut(|m| {
        if let Some(s) = m.get_mut(&(hwnd as isize)) {
            s.menu_open = true;
        }
    });

    let m = CreatePopupMenu();
    crate::menu::item(m, 1, "\u{E8F4}", t!("Новая папка", "New folder", ja: "新しいフォルダー", pt: "Nova pasta", zh: "新建文件夹"), false);
    crate::menu::item(m, 2, "\u{E8A5}", t!("Новый текстовый файл", "New text file", ja: "新しいテキスト ドキュメント", pt: "Novo arquivo de texto", zh: "新建文本文件"), false);
    crate::menu::item(m, 3, "\u{E77F}", t!("Вставить", "Paste", ja: "貼り付け", pt: "Colar", zh: "粘贴"), false);

    if f.is_portal() {
        crate::menu::sep(m);
        crate::menu::item(m, 4, "\u{E8A7}", t!("Открыть папку в проводнике", "Open folder in Explorer", ja: "エクスプローラーで開く", pt: "Abrir pasta no Explorer", zh: "在文件管理器中打开"), false);
        crate::menu::item(m, 5, "\u{E838}", t!("Выбрать другую папку...", "Change mapped folder...", ja: "フォルダーを変更...", pt: "Alterar pasta...", zh: "更改映射文件夹..."), false);
    }

    crate::menu::sep(m);
    let view_m = CreatePopupMenu();
    crate::menu::item(view_m, 15, "\u{E80A}", ViewMode::Icons.label(), f.view == ViewMode::Icons);
    crate::menu::item(view_m, 16, "\u{E8FD}", ViewMode::List.label(), f.view == ViewMode::List);
    crate::menu::submenu(m, "\u{E890}", t!("Вид", "View", ja: "表示", pt: "Exibir", zh: "视图模式"), view_m);

    let sort_m = CreatePopupMenu();
    if !f.is_portal() {
        crate::menu::item(sort_m, 10, "\u{E8A9}", SortMode::Manual.label(), f.sort == SortMode::Manual);
    }
    crate::menu::item(sort_m, 11, "\u{E8D2}", SortMode::Name.label(), f.sort == SortMode::Name);
    crate::menu::item(sort_m, 12, "\u{E787}", SortMode::Date.label(), f.sort == SortMode::Date);
    crate::menu::item(sort_m, 13, "\u{E9D9}", SortMode::Size.label(), f.sort == SortMode::Size);
    crate::menu::item(sort_m, 14, "\u{E7C3}", SortMode::Type.label(), f.sort == SortMode::Type);
    crate::menu::submenu(m, "\u{E8CB}", t!("Сортировка", "Sort by", ja: "並べ替え", pt: "Classificar por", zh: "排序方式"), sort_m);

    if !f.is_portal() {
        let rules_m = CreatePopupMenu();
        for (idx, cat) in ALL_CATS.iter().enumerate() {
            crate::menu::item(rules_m, 20 + idx, "\u{E71D}", cat.label(), f.rules.contains(cat));
        }
        crate::menu::sep(rules_m);
        crate::menu::item(rules_m, 29, "\u{E70F}", t!("Свои расширения...", "Custom extensions...", ja: "カスタム拡張子...", pt: "Extensões personalizadas...", zh: "自定义文件后缀..."), !f.custom_exts.is_empty());
        crate::menu::submenu(m, "\u{E71C}", t!("Правила автосбора", "Auto-collect rules", ja: "自動分類ルール", pt: "Regras de coleta", zh: "自动分类规则"), rules_m);
    }

    let look_m = CreatePopupMenu();
    let op_m = CreatePopupMenu();
    for (idx, op) in [0u8, 20, 35, 50, 70, 85, 100].iter().enumerate() {
        crate::menu::item(op_m, 30 + idx, "\u{E790}", &format!("{op}%"), f.style.opacity == *op);
    }
    crate::menu::submenu(look_m, "\u{E790}", t!("Прозрачность фона", "Background opacity", ja: "背景の不透明度", pt: "Opacidade do fundo", zh: "背景不透明度"), op_m);

    let col_m = CreatePopupMenu();
    crate::menu::item(col_m, 40, "\u{E771}", t!("По теме WinRust", "Follow WinRust theme", ja: "WinRust テーマに合わせる", pt: "Seguir tema WinRust", zh: "跟随 WinRust 主题"), f.style.bg.is_none());
    let swatches: &[(usize, u32, &str)] = &[
        (41, style::rgb(26, 28, 34), t!("Графит", "Graphite", ja: "グラファイト", pt: "Grafite", zh: "深石墨灰")),
        (42, style::rgb(24, 40, 62), t!("Океан", "Ocean", ja: "オーシャン", pt: "Oceano", zh: "深海蓝")),
        (43, style::rgb(24, 46, 36), t!("Лес", "Forest", ja: "フォレスト", pt: "Floresta", zh: "森林绿")),
        (44, style::rgb(46, 26, 48), t!("Слива", "Plum", ja: "プラム", pt: "Ameixa", zh: "紫罗兰")),
        (45, style::rgb(54, 44, 30), t!("Песок", "Warm amber", ja: "アンバー", pt: "Âmbar", zh: "暖棕褐")),
    ];
    for &(cid, rgb_col, lbl) in swatches {
        crate::menu::item(col_m, cid, "\u{E790}", lbl, f.style.bg == Some(rgb_col));
    }
    crate::menu::sep(col_m);
    crate::menu::item(col_m, 49, "\u{EF3C}", t!("Выбрать цвет...", "Custom color...", ja: "色を選択...", pt: "Cor personalizada...", zh: "自定义颜色..."), false);
    crate::menu::submenu(look_m, "\u{E790}", t!("Цвет фона", "Background color", ja: "背景色", pt: "Cor de fundo", zh: "背景颜色"), col_m);

    let sc_m = CreatePopupMenu();
    crate::menu::item(sc_m, 50, "\u{E8A9}", t!("Как на рабочем столе", "Follow desktop", ja: "デスクトップに合わせる", pt: "Seguir área de trabalho", zh: "跟随桌面设置"), f.style.icon_scale.is_none());
    for (idx, val) in [75u8, 85, 100, 125].iter().enumerate() {
        crate::menu::item(sc_m, 51 + idx, "\u{E8A9}", &format!("{val}%"), f.style.icon_scale == Some(*val));
    }
    crate::menu::submenu(look_m, "\u{E8A9}", t!("Размер значков", "Icon size", ja: "アイコン サイズ", pt: "Tamanho dos ícones", zh: "图标大小"), sc_m);
    crate::menu::submenu(m, "\u{E771}", t!("Оформление", "Appearance", ja: "外観", pt: "Aparência", zh: "外观设置"), look_m);

    crate::menu::sep(m);
    crate::menu::item(m, 60, if f.rolled { "\u{E70E}" } else { "\u{E70D}" }, if f.rolled { t!("Развернуть", "Expand", ja: "展開", pt: "Expandir", zh: "展开盒子") } else { t!("Свернуть", "Roll up", ja: "折りたたむ", pt: "Recolher", zh: "卷起盒子") }, f.rolled);
    crate::menu::item(m, 61, "\u{E72E}", t!("Закрепить положение", "Lock position & size", ja: "位置とサイズを固定", pt: "Travar posição", zh: "锁定位置与大小"), f.locked);
    crate::menu::item(m, 62, "\u{E8AC}", t!("Переименовать", "Rename box", ja: "名前を変更", pt: "Renomear caixa", zh: "重命名盒子"), false);
    crate::menu::sep(m);
    let remove_lbl = if f.is_portal() {
        t!("Убрать портал папки", "Remove folder portal", ja: "フォルダー ポータルを削除", pt: "Remover portal", zh: "移除文件夹映射")
    } else {
        t!("Расформировать группу", "Dissolve box (keep files)", ja: "グループを解除（ファイル保持）", pt: "Dissolver caixa (manter arquivos)", zh: "解散盒子（保留桌面文件）")
    };
    crate::menu::item(m, 63, "\u{E74D}", remove_lbl, false);

    let picked = crate::menu::track(hwnd, m);
    WIN_STATES.with_borrow_mut(|m| {
        if let Some(s) = m.get_mut(&(hwnd as isize)) {
            s.menu_open = false;
        }
    });

    let target_dir = f
        .portal_dir()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| super::with_runtime(|rt| rt.user_desktop.clone()));
    let desk_hw = super::with_runtime(|rt| rt.desktop_hwnd) as HWND;

    match picked {
        1 | 2 => {
            let base = if picked == 1 {
                t!("Новая папка", "New folder", ja: "新しいフォルダー", pt: "Nova pasta", zh: "新建文件夹")
            } else {
                t!("Новый текстовый документ.txt", "New text document.txt", ja: "新しいテキスト ドキュメント.txt", pt: "Novo documento de texto.txt", zh: "新建文本文档.txt")
            };
            if let Some(made) = crate::new_entry(&target_dir, base, picked == 1) {
                if !f.is_portal() {
                    super::with_runtime_mut(|rt| {
                        if let Some(fx) = rt.store.find_mut(id) {
                            fx.items.push(made.clone());
                        }
                    });
                    super::schedule_save();
                }
                super::post_reload_desktop();
                super::on_portal_changed(id);
            }
        }
        3 => {
            if !f.is_portal() {
                if let Some((paths, _)) = crate::sh::clip_get() {
                    super::with_runtime_mut(|rt| {
                        for p in &paths {
                            if let Some(name) = p.file_name() {
                                rt.pending_virtual_adds.push((id, name.to_string_lossy().into_owned()));
                            }
                        }
                    });
                }
            }
            crate::paste(desk_hw, &target_dir);
            super::post_reload_desktop();
            super::on_portal_changed(id);
        }
        4 => {
            if let Some(dir) = f.portal_dir() {
                if let Ok(exe) = std::env::current_exe() {
                    let _ = std::process::Command::new(exe).arg(dir).spawn();
                }
            }
        }
        5 => {
            if let Some(dir) = super::pick_folder(desk_hw) {
                let title = dir
                    .file_name()
                    .map_or_else(|| dir.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
                super::with_runtime_mut(|rt| {
                    if let Some(fx) = rt.store.find_mut(id) {
                        fx.kind = FenceKind::Portal(dir.clone());
                        fx.title = title;
                    }
                });
                super::start_portal_watcher(id, dir);
                super::schedule_save();
                super::on_portal_changed(id);
            }
        }
        10..=14 => {
            let mode = match picked {
                10 => SortMode::Manual,
                11 => SortMode::Name,
                12 => SortMode::Date,
                13 => SortMode::Size,
                _ => SortMode::Type,
            };
            super::with_runtime_mut(|rt| {
                if let Some(fx) = rt.store.find_mut(id) {
                    fx.sort = mode;
                }
            });
            super::schedule_save();
            super::on_portal_changed(id);
            paint_fence_hwnd(hwnd);
        }
        15 | 16 => {
            let mode = if picked == 16 { ViewMode::List } else { ViewMode::Icons };
            super::with_runtime_mut(|rt| {
                if let Some(fx) = rt.store.find_mut(id) {
                    fx.view = mode;
                }
            });
            WIN_STATES.with_borrow_mut(|map| {
                if let Some(s) = map.get_mut(&(hwnd as isize)) {
                    s.scroll_y = 0;
                }
            });
            super::schedule_save();
            paint_fence_hwnd(hwnd);
        }
        20..=26 => {
            let cat = ALL_CATS[(picked - 20) as usize];
            super::with_runtime_mut(|rt| {
                if let Some(fx) = rt.store.find_mut(id) {
                    if let Some(p) = fx.rules.iter().position(|c| *c == cat) {
                        fx.rules.remove(p);
                    } else {
                        fx.rules.push(cat);
                    }
                }
            });
            super::schedule_save();
            super::post_reload_desktop();
        }
        29 => {
            let mut wr: RECT = std::mem::zeroed();
            GetWindowRect(hwnd, &mut wr);
            wr.left += sc(8);
            wr.right -= sc(8);
            wr.top += sc(4);
            wr.bottom = wr.top + sc(26);
            open_inline_edit(hwnd, wr, &f.custom_exts.join(", "), EditKind::CustomExts(id));
        }
        30..=36 => {
            let op = [0u8, 20, 35, 50, 70, 85, 100][(picked - 30) as usize];
            super::with_runtime_mut(|rt| {
                if let Some(fx) = rt.store.find_mut(id) {
                    fx.style.opacity = op;
                    fx.style.title_opacity = (op.saturating_add(14)).min(100);
                }
            });
            super::schedule_save();
            paint_fence_hwnd(hwnd);
        }
        40..=45 => {
            let bg = match picked {
                40 => None,
                41 => Some(style::rgb(26, 28, 34)),
                42 => Some(style::rgb(24, 40, 62)),
                43 => Some(style::rgb(24, 46, 36)),
                44 => Some(style::rgb(46, 26, 48)),
                _ => Some(style::rgb(54, 44, 30)),
            };
            super::with_runtime_mut(|rt| {
                if let Some(fx) = rt.store.find_mut(id) {
                    fx.style.bg = bg;
                    fx.style.title_bg = None;
                }
            });
            super::schedule_save();
            paint_fence_hwnd(hwnd);
        }
        49 => {
            let init = f.style.bg.unwrap_or_else(|| pal().bg);
            if let Some(col) = pick_custom_color(desk_hw, init) {
                super::with_runtime_mut(|rt| {
                    if let Some(fx) = rt.store.find_mut(id) {
                        fx.style.bg = Some(col);
                        fx.style.title_bg = None;
                    }
                });
                super::schedule_save();
                paint_fence_hwnd(hwnd);
            }
        }
        50..=54 => {
            let val = match picked {
                51 => Some(75),
                52 => Some(85),
                53 => Some(100),
                54 => Some(125),
                _ => None,
            };
            super::with_runtime_mut(|rt| {
                if let Some(fx) = rt.store.find_mut(id) {
                    fx.style.icon_scale = val;
                }
            });
            super::schedule_save();
            paint_fence_hwnd(hwnd);
        }
        60 => {
            super::with_runtime_mut(|rt| {
                if let Some(fx) = rt.store.find_mut(id) {
                    fx.rolled = !fx.rolled;
                }
            });
            WIN_STATES.with_borrow_mut(|m| {
                if let Some(s) = m.get_mut(&(hwnd as isize)) {
                    s.hover_expanded = false;
                }
            });
            super::schedule_save();
            start_anim(hwnd);
        }
        61 => {
            super::with_runtime_mut(|rt| {
                if let Some(fx) = rt.store.find_mut(id) {
                    fx.locked = !fx.locked;
                }
            });
            super::schedule_save();
            paint_fence_hwnd(hwnd);
        }
        62 => start_rename_fence(hwnd, id, &f.title),
        63 => {
            super::dissolve_fence(id);
        }
        _ => {}
    }
}

unsafe fn start_rename_fence(hwnd: HWND, id: u32, title: &str) {
    let mut wr: RECT = std::mem::zeroed();
    GetWindowRect(hwnd, &mut wr);
    wr.left += sc(8);
    wr.right -= sc(116);
    wr.top += sc(4);
    wr.bottom = wr.top + sc(24);
    open_inline_edit(hwnd, wr, title, EditKind::FenceTitle(id));
}

unsafe fn start_rename_item(hwnd: HWND, id: u32, idx: usize) {
    let Some(f) = super::with_runtime(|rt| rt.store.find(id).cloned()) else {
        return;
    };
    let entries = resolve_entries(&f);
    let Some(entry) = entries.get(idx) else {
        return;
    };
    if entry.is_bin {
        return;
    }
    let icon_scale = f.style.icon_scale.map_or_else(crate::desktop_scale, |v| v as u32);
    let metrics = FenceMetrics::compute(f.w, entries.len(), icon_scale, dpi_scale_factor(), f.view);
    let scroll_y = WIN_STATES.with_borrow(|m| m.get(&(hwnd as isize)).map_or(0, |s| s.scroll_y));
    let mut ir = metrics.item_rect(idx, scroll_y);
    if f.view == ViewMode::List {
        let mut tl = POINT {
            x: ir.left + sc(6) + metrics.icon_px + sc(6),
            y: ir.top + ((ir.bottom - ir.top - sc(24)) / 2).max(0),
        };
        ClientToScreen(hwnd, &mut tl);
        let width = (ir.right - ir.left - metrics.icon_px - sc(20)).max(sc(120));
        ir = RECT {
            left: tl.x,
            top: tl.y,
            right: tl.x + width,
            bottom: tl.y + sc(24),
        };
    } else {
        let mut tl = POINT { x: ir.left, y: ir.top + metrics.icon_px + sc(6) };
        ClientToScreen(hwnd, &mut tl);
        ir = RECT {
            left: tl.x - sc(6),
            top: tl.y,
            right: tl.x + metrics.cell_w + sc(6),
            bottom: tl.y + sc(26),
        };
    }
    let raw_name = entry
        .path
        .file_name()
        .map_or_else(|| entry.label.clone(), |n| n.to_string_lossy().into_owned());
    open_inline_edit(hwnd, ir, &raw_name, EditKind::ItemRename(id, entry.path.clone(), entry.key.clone()));
}

/// Clears selected items in every fence except `except` so only one fence holds a selection highlight at a time.
pub(crate) unsafe fn clear_all_selections(except: HWND) {
    let to_repaint: Vec<HWND> = WIN_STATES.with_borrow_mut(|map| {
        let mut list = Vec::new();
        for (&hw_val, s) in map.iter_mut() {
            let hw = hw_val as HWND;
            if hw != except && !s.selected.is_empty() {
                s.selected.clear();
                s.anchor = None;
                list.push(hw);
            }
        }
        list
    });
    for hw in to_repaint {
        if IsWindow(hw) != 0 {
            paint_fence_hwnd(hw);
        }
    }
}

unsafe fn show_item_menu(hwnd: HWND, id: u32) {
    let Some(f) = super::with_runtime(|rt| rt.store.find(id).cloned()) else {
        return;
    };
    let entries = resolve_entries(&f);
    let selected = WIN_STATES.with_borrow(|m| m.get(&(hwnd as isize)).map(|s| s.selected.clone()).unwrap_or_default());
    let picked_entries: Vec<&ResolvedEntry> = selected.iter().filter_map(|&i| entries.get(i)).collect();
    if picked_entries.is_empty() {
        return;
    }

    // Recycle Bin inside a fence uses a clean owner-drawn menu.
    if picked_entries.iter().any(|e| e.is_bin) {
        let m = CreatePopupMenu();
        crate::menu::item(m, 1, "\u{E8E5}", t!("Открыть корзину", "Open Recycle Bin", ja: "ごみ箱を開く", pt: "Abrir Lixeira", zh: "打开回收站"), false);
        if !f.is_portal() {
            crate::menu::item(m, 2, "\u{E711}", t!("Убрать из группы", "Remove from box", ja: "グループから外す", pt: "Remover da caixa", zh: "移出此盒子"), false);
        }
        let act = crate::menu::track(hwnd, m);
        match act {
            1 => {
                if let Ok(exe) = std::env::current_exe() {
                    let _ = std::process::Command::new(exe).arg("--bin").spawn();
                }
            }
            2 => super::eject_items_from_fence(id, &[crate::BIN.to_string()]),
            _ => {}
        }
        return;
    }

    let paths: Vec<PathBuf> = picked_entries.iter().map(|e| e.path.clone()).collect();
    let dir = f
        .portal_dir()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| super::with_runtime(|rt| rt.user_desktop.clone()));
    const MENU_EJECT: u32 = 0x9050;

    WIN_STATES.with_borrow_mut(|m| {
        if let Some(s) = m.get_mut(&(hwnd as isize)) {
            s.menu_open = true;
        }
    });

    let mut extra: Vec<(u32, &str)> = Vec::new();
    if !f.is_portal() {
        extra.push((MENU_EJECT, t!("Убрать из группы", "Remove from box", ja: "グループから外す", pt: "Remover da caixa", zh: "移出此盒子")));
    }
    if paths.len() == 1 {
        extra.push((crate::MENU_RENAME, t!("Переименовать", "Rename", ja: "名前の変更", pt: "Renomear", zh: "重命名")));
    }
    extra.push((crate::MENU_ZIP, t!("Сжать в ZIP", "Compress to ZIP", ja: "ZIP に圧縮", pt: "Compactar em ZIP", zh: "压缩为 ZIP")));
    if paths.iter().all(|p| p.is_file() && crate::jobs::is_archive(p)) {
        extra.push((crate::MENU_EXTRACT, t!("Извлечь сюда", "Extract here", ja: "ここに展開", pt: "Extrair aqui", zh: "解压到此处")));
    }

    let picked = crate::sh::show(hwnd as *mut c_void, &paths, &extra).ok().flatten();
    WIN_STATES.with_borrow_mut(|m| {
        if let Some(s) = m.get_mut(&(hwnd as isize)) {
            s.menu_open = false;
        }
    });

    let mut did_rename = false;
    let desk_hw = super::with_runtime(|rt| rt.desktop_hwnd) as HWND;
    match picked {
        Some(MENU_EJECT) => {
            let keys: Vec<String> = picked_entries.iter().map(|e| e.key.clone()).collect();
            super::eject_items_from_fence(id, &keys);
        }
        Some(crate::MENU_RENAME) => {
            if let Some(&idx) = selected.first() {
                did_rename = true;
                start_rename_item(hwnd, id, idx);
            }
        }
        Some(crate::MENU_ZIP) => {
            let base = if paths.len() == 1 {
                paths[0].file_stem().unwrap_or_default().to_string_lossy().into_owned()
            } else {
                "Archive".into()
            };
            let dest = crate::jobs::free_name(&dir, &format!("{base}.zip"), false);
            crate::jobs::zip(desk_hw as isize, paths, dest);
        }
        Some(crate::MENU_EXTRACT) => {
            let _ = crate::jobs::extract(desk_hw as isize, paths, dir);
        }
        _ => {
            super::post_reload_desktop();
            super::on_portal_changed(id);
        }
    }
    if !did_rename && GetFocus() != hwnd {
        let changed = WIN_STATES.with_borrow_mut(|m| {
            m.get_mut(&(hwnd as isize)).is_some_and(|s| {
                let had = !s.selected.is_empty();
                s.selected.clear();
                s.anchor = None;
                had
            })
        });
        if changed {
            paint_fence_hwnd(hwnd);
        }
    }
}

// ---------- OLE Drop Target ----------

#[implement(IDropTarget)]
struct FenceDropTarget {
    fence_id: u32,
    hwnd: isize,
}

impl FenceDropTarget {
    unsafe fn set_hover(&self, on: bool) {
        let hwnd = self.hwnd as HWND;
        let changed = WIN_STATES.with_borrow_mut(|m| {
            let Some(s) = m.get_mut(&self.hwnd) else {
                return false;
            };
            if s.drop_hover == on {
                return false;
            }
            s.drop_hover = on;
            true
        });
        if on {
            let is_rolled = super::with_runtime(|rt| rt.store.find(self.fence_id).is_some_and(|f| f.rolled));
            if is_rolled {
                SetTimer(hwnd, TIMER_DROP_EXPAND, 350, None);
            }
        } else {
            KillTimer(hwnd, TIMER_DROP_EXPAND);
            WIN_STATES.with_borrow_mut(|m| {
                if let Some(s) = m.get_mut(&self.hwnd) {
                    s.drag_expanded = false;
                }
            });
            start_anim(hwnd);
        }
        if changed {
            paint_fence_hwnd(hwnd);
        }
    }
}

impl IDropTarget_Impl for FenceDropTarget_Impl {
    fn DragEnter(
        &self,
        _o: Ref<'_, IDataObject>,
        k: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        e: *mut DROPEFFECT,
    ) -> WinResult<()> {
        unsafe {
            self.set_hover(true);
            let copy = (k.0 & 8) != 0;
            *e = if copy { DROPEFFECT_COPY } else { DROPEFFECT_MOVE };
        }
        Ok(())
    }

    fn DragOver(&self, k: MODIFIERKEYS_FLAGS, _pt: &POINTL, e: *mut DROPEFFECT) -> WinResult<()> {
        unsafe {
            self.set_hover(true);
            let copy = (k.0 & 8) != 0;
            *e = if copy { DROPEFFECT_COPY } else { DROPEFFECT_MOVE };
        }
        Ok(())
    }

    fn DragLeave(&self) -> WinResult<()> {
        unsafe { self.set_hover(false) };
        Ok(())
    }

    fn Drop(
        &self,
        o: Ref<'_, IDataObject>,
        k: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        e: *mut DROPEFFECT,
    ) -> WinResult<()> {
        unsafe {
            let hwnd = self.hwnd as HWND;
            self.set_hover(false);
            let mut cpt = POINT { x: pt.x, y: pt.y };
            ScreenToClient(hwnd, &mut cpt);
            let copy = (k.0 & 8) != 0;
            let ext_paths = o.ok().ok().and_then(|obj| crate::sh::hdrop_paths(obj).ok());
            let ok = super::handle_drop_on_fence(
                self.fence_id,
                hwnd,
                (cpt.x, cpt.y),
                ext_paths.map(|p| (p, copy)),
            );
            *e = if !ok {
                DROPEFFECT_NONE
            } else if crate::desk::dragging() || super::is_dragging_from_fence() {
                // Prevent OLE source from deleting virtual-moved files.
                DROPEFFECT_NONE
            } else if copy {
                DROPEFFECT_COPY
            } else {
                DROPEFFECT_MOVE
            };
        }
        Ok(())
    }
}

// ---------- Window Procedure ----------

unsafe fn work_rect_for_point(pt: POINT) -> RECT {
    let (vx, vy, ..) = crate::virt();
    let (ox, oy) = desktop_origin_in_client();
    let (l, r) = crate::desk_sides();
    let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    let primary = RECT {
        left: 0,
        top: 0,
        right: sw - l - r,
        bottom: sh - crate::desk_top() - crate::desk_bottom(),
    };
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut mi) != 0 {
        let wr = mi.rcWork;
        let cand = RECT {
            left: wr.left - vx - ox,
            top: wr.top - vy - oy,
            right: wr.right - vx - ox,
            bottom: wr.bottom - vy - oy,
        };
        if (cand.left - primary.left).abs() < 40 && (cand.right - primary.right).abs() < 40 {
            return primary;
        }
        return cand;
    }
    primary
}

unsafe extern "system" fn fence_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if matches!(m, WM_DRAWITEM | WM_MEASUREITEM) && crate::menu::message(h, m, lp) {
        return 1;
    }
    if matches!(m, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM) && crate::sh::menu_msg(m, wp, lp) {
        return if m == WM_INITMENUPOPUP { 0 } else { 1 };
    }

    match m {
        WM_SETCURSOR => {
            let mut pt: POINT = std::mem::zeroed();
            GetCursorPos(&mut pt);
            ScreenToClient(h, &mut pt);
            let (part, ..) = compute_hit_at(h, pt.x, pt.y);
            SetCursor(LoadCursorW(ptr::null_mut(), cursor_for_hit(part)));
            return 1;
        }
        WM_MOUSEWHEEL => {
            let delta = (wp >> 16) as u16 as i16 as i32;
            let step = -delta * sc(40) / 120;
            let changed = WIN_STATES.with_borrow_mut(|map| {
                let Some(s) = map.get_mut(&(h as isize)) else {
                    return false;
                };
                let old = s.scroll_y;
                s.scroll_y = (s.scroll_y + step).max(0);
                s.scroll_y != old
            });
            if changed {
                paint_fence_hwnd(h);
            }
            return 0;
        }
        WM_MOUSEMOVE => {
            let x = (lp & 0xFFFF) as i16 as i32;
            let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tme);

            // Active move or resize drag?
            let drag_state = WIN_STATES.with_borrow(|map| map.get(&(h as isize)).and_then(|s| s.move_drag));
            if let Some(md) = drag_state {
                let mut cur: POINT = std::mem::zeroed();
                GetCursorPos(&mut cur);
                let dx = cur.x - md.start_cursor.x;
                let dy = cur.y - md.start_cursor.y;
                let mut r = md.start_rect;
                let min_w = sc(180);
                let min_h = sc(100);
                if md.edge_mask == 0 {
                    r.left += dx;
                    r.right += dx;
                    r.top += dy;
                    r.bottom += dy;
                } else {
                    if md.edge_mask & EDGE_LEFT != 0 {
                        r.left = (r.left + dx).min(r.right - min_w);
                    }
                    if md.edge_mask & EDGE_RIGHT != 0 {
                        r.right = (r.right + dx).max(r.left + min_w);
                    }
                    if md.edge_mask & EDGE_TOP != 0 {
                        r.top = (r.top + dy).min(r.bottom - min_h);
                    }
                    if md.edge_mask & EDGE_BOTTOM != 0 {
                        r.bottom = (r.bottom + dy).max(r.top + min_h);
                    }
                }
                let id = WIN_STATES.with_borrow(|map| map.get(&(h as isize)).map_or(0, |s| s.id));
                let (snap_on, others, guide_hw) = super::with_runtime(|rt| {
                    let others: Vec<RECT> = rt
                        .store
                        .fences
                        .iter()
                        .filter(|f| f.id != id)
                        .map(|f| RECT {
                            left: f.x,
                            top: f.y,
                            right: f.x + f.w,
                            bottom: f.y + if f.rolled { sc(32) } else { f.h },
                        })
                        .collect();
                    (rt.store.opts.snap_enabled, others, rt.guide_hwnd as HWND)
                });
                let (final_r, guides) = if snap_on {
                    let work = work_rect_for_point(cur);
                    snap_rect(r, &others, work, sc(8), sc(12), md.edge_mask)
                } else {
                    (r, Vec::new())
                };
                let new_w = final_r.right - final_r.left;
                let new_h = final_r.bottom - final_r.top;
                super::with_runtime_mut(|rt| {
                    if let Some(f) = rt.store.find_mut(id) {
                        f.x = final_r.left;
                        f.y = final_r.top;
                        f.w = new_w;
                        if !f.rolled {
                            f.h = new_h;
                        }
                    }
                });
                WIN_STATES.with_borrow_mut(|map| {
                    if let Some(s) = map.get_mut(&(h as isize)) {
                        if md.edge_mask != 0 {
                            s.cur_h = new_h;
                        }
                    }
                });
                let (ox, oy) = desktop_origin_in_client();
                let show_h = WIN_STATES.with_borrow(|map| map.get(&(h as isize)).map_or(new_h, |s| s.cur_h));
                SetWindowPos(
                    h,
                    HWND_TOP,
                    final_r.left + ox,
                    final_r.top + oy,
                    new_w,
                    show_h,
                    SWP_NOACTIVATE,
                );
                paint_fence_hwnd(h);
                update_guide_window(guide_hw, &guides);
                return 0;
            }

            // Active scrollbar drag?
            let is_scroll_drag = WIN_STATES.with_borrow(|map| map.get(&(h as isize)).is_some_and(|s| s.scroll_drag));
            if is_scroll_drag {
                let (_, opt_f, _, metrics) = compute_hit_at(h, x, y);
                if let Some(f) = opt_f {
                    let cur_h = WIN_STATES.with_borrow(|map| map.get(&(h as isize)).map_or(f.h, |s| s.cur_h));
                    let body_h = (cur_h - metrics.title_h).max(1);
                    let ratio = ((y - metrics.title_h) as f32 / body_h as f32).clamp(0.0, 1.0);
                    let max_s = (metrics.content_h - body_h).max(0) as f32;
                    WIN_STATES.with_borrow_mut(|map| {
                        if let Some(s) = map.get_mut(&(h as isize)) {
                            s.scroll_y = (ratio * max_s).round() as i32;
                        }
                    });
                    paint_fence_hwnd(h);
                }
                return 0;
            }

            // Active lasso drag?
            let has_lasso = WIN_STATES.with_borrow(|map| map.get(&(h as isize)).is_some_and(|s| s.lasso.is_some()));
            if has_lasso {
                let (_, opt_f, entries, metrics) = compute_hit_at(h, x, y);
                if let Some(_f) = opt_f {
                    WIN_STATES.with_borrow_mut(|map| {
                        if let Some(s) = map.get_mut(&(h as isize)) {
                            if let Some((start, _)) = s.lasso {
                                let end = POINT { x, y: y.max(metrics.title_h) };
                                s.lasso = Some((start, end));
                                let lr = RECT {
                                    left: start.x.min(end.x),
                                    top: start.y.min(end.y),
                                    right: start.x.max(end.x),
                                    bottom: start.y.max(end.y),
                                };
                                s.selected.clear();
                                for i in 0..entries.len() {
                                    let ir = metrics.item_rect(i, s.scroll_y);
                                    if ir.left < lr.right && ir.right > lr.left && ir.top < lr.bottom && ir.bottom > lr.top {
                                        s.selected.push(i);
                                    }
                                }
                            }
                        }
                    });
                    paint_fence_hwnd(h);
                }
                return 0;
            }

            // Active item drag threshold -> start OLE drag!
            let press_info = WIN_STATES.with_borrow(|map| {
                map.get(&(h as isize)).and_then(|s| s.press_item.map(|i| (i, s.press_pt, s.id)))
            });
            if let Some((idx, pt0, id)) = press_info {
                let tx = GetSystemMetrics(SM_CXDRAG).max(4);
                let ty = GetSystemMetrics(SM_CYDRAG).max(4);
                if (x - pt0.x).abs() >= tx || (y - pt0.y).abs() >= ty {
                    WIN_STATES.with_borrow_mut(|map| {
                        if let Some(s) = map.get_mut(&(h as isize)) {
                            s.press_item = None;
                        }
                    });
                    ReleaseCapture();
                    if let Some(f) = super::with_runtime(|rt| rt.store.find(id).cloned()) {
                        let entries = resolve_entries(&f);
                        let sel = WIN_STATES.with_borrow(|map| {
                            map.get(&(h as isize)).map(|s| s.selected.clone()).unwrap_or_else(|| vec![idx])
                        });
                        let picked: Vec<&ResolvedEntry> = sel.iter().filter_map(|&i| entries.get(i)).collect();
                        if !picked.is_empty() {
                            let keys: Vec<String> = picked.iter().map(|e| e.key.clone()).collect();
                            let paths: Vec<PathBuf> = picked.iter().filter(|e| !e.is_bin).map(|e| e.path.clone()).collect();
                            super::set_drag_source(Some((id, keys)));
                            if paths.is_empty() {
                                // Only Recycle Bin: track mouse up manually for moving back to free desktop or another virtual box.
                                SetCapture(h);
                                let mut msg: MSG = std::mem::zeroed();
                                while GetCapture() == h && GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                                    if msg.message == WM_LBUTTONUP {
                                        break;
                                    }
                                    DispatchMessageW(&msg);
                                }
                                ReleaseCapture();
                                let mut cur: POINT = std::mem::zeroed();
                                GetCursorPos(&mut cur);
                                super::finish_bin_fence_drag((cur.x, cur.y));
                            } else {
                                let _ = crate::sh::drag(h as *mut c_void, &paths);
                                super::finish_fence_drag();
                            }
                        }
                        WIN_STATES.with_borrow_mut(|map| {
                            if let Some(s) = map.get_mut(&(h as isize)) {
                                s.selected.clear();
                                s.anchor = None;
                            }
                        });
                        paint_fence_hwnd(h);
                    }
                    return 0;
                }
            }

            // Hover updates + rolled hover-expand.
            let (part, opt_f, ..) = compute_hit_at(h, x, y);
            let hover_btn = match part {
                HitPart::BtnOpenFolder => BTN_OPEN_FOLDER,
                HitPart::BtnView => BTN_VIEW,
                HitPart::BtnLock => BTN_LOCK,
                HitPart::BtnRoll => BTN_ROLL,
                HitPart::BtnMenu => BTN_MENU,
                _ => 0,
            };
            let hover_item = match part {
                HitPart::Item(i) => Some(i),
                _ => None,
            };
            let (roll_hover, is_rolled) = (
                super::with_runtime(|rt| rt.store.opts.roll_hover),
                opt_f.as_ref().is_some_and(|f| f.rolled),
            );
            let (need_paint, need_anim) = WIN_STATES.with_borrow_mut(|map| {
                let Some(s) = map.get_mut(&(h as isize)) else {
                    return (false, false);
                };
                let mut p = false;
                if s.hover_btn != hover_btn {
                    s.hover_btn = hover_btn;
                    p = true;
                }
                if s.hover_item != hover_item {
                    s.hover_item = hover_item;
                    p = true;
                }
                let mut a = false;
                if is_rolled && roll_hover && !s.hover_expanded {
                    s.hover_expanded = true;
                    a = true;
                }
                (p, a)
            });
            KillTimer(h, TIMER_LEAVE_COLLAPSE);
            if need_anim {
                start_anim(h);
            } else if need_paint {
                paint_fence_hwnd(h);
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            let need_collapse = WIN_STATES.with_borrow_mut(|map| {
                let Some(s) = map.get_mut(&(h as isize)) else {
                    return false;
                };
                s.hover_btn = 0;
                s.hover_item = None;
                s.hover_expanded
            });
            paint_fence_hwnd(h);
            if need_collapse {
                SetTimer(h, TIMER_LEAVE_COLLAPSE, 300, None);
            }
            return 0;
        }
        WM_KILLFOCUS => {
            let need_paint = WIN_STATES.with_borrow_mut(|map| {
                let Some(s) = map.get_mut(&(h as isize)) else {
                    return false;
                };
                if s.menu_open || s.renaming {
                    return false;
                }
                let changed = !s.selected.is_empty() || s.hover_item.is_some() || s.hover_btn != 0;
                s.selected.clear();
                s.anchor = None;
                s.hover_item = None;
                s.hover_btn = 0;
                changed
            });
            if need_paint {
                paint_fence_hwnd(h);
            }
            return 0;
        }
        WM_CAPTURECHANGED => {
            let was_move = WIN_STATES.with_borrow_mut(|map| {
                map.get_mut(&(h as isize)).is_some_and(|s| {
                    let mv = s.move_drag.take().is_some();
                    s.scroll_drag = false;
                    s.press_item = None;
                    s.lasso = None;
                    mv
                })
            });
            if was_move {
                let guide_hw = super::with_runtime(|rt| rt.guide_hwnd as HWND);
                update_guide_window(guide_hw, &[]);
                super::flush_save_now();
            }
            return 0;
        }
        WM_LBUTTONDOWN => {
            SetFocus(h);
            clear_all_selections(h);
            let x = (lp & 0xFFFF) as i16 as i32;
            let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
            let (part, opt_f, entries, metrics) = compute_hit_at(h, x, y);
            let Some(f) = opt_f else {
                return 0;
            };
            if !matches!(part, HitPart::Item(_) | HitPart::ContentEmpty | HitPart::None) {
                let changed = WIN_STATES.with_borrow_mut(|map| {
                    map.get_mut(&(h as isize)).is_some_and(|s| {
                        let had = !s.selected.is_empty();
                        s.selected.clear();
                        s.anchor = None;
                        had
                    })
                });
                if changed {
                    paint_fence_hwnd(h);
                }
            }
            match part {
                HitPart::BtnOpenFolder => {
                    if let Some(dir) = f.portal_dir() {
                        if let Ok(exe) = std::env::current_exe() {
                            let _ = std::process::Command::new(exe).arg(dir).spawn();
                        }
                    }
                }
                HitPart::BtnView => {
                    let next = if f.view == ViewMode::List { ViewMode::Icons } else { ViewMode::List };
                    super::with_runtime_mut(|rt| {
                        if let Some(fx) = rt.store.find_mut(f.id) {
                            fx.view = next;
                        }
                    });
                    WIN_STATES.with_borrow_mut(|map| {
                        if let Some(s) = map.get_mut(&(h as isize)) {
                            s.scroll_y = 0;
                        }
                    });
                    super::schedule_save();
                    paint_fence_hwnd(h);
                }
                HitPart::BtnLock => {
                    super::with_runtime_mut(|rt| {
                        if let Some(fx) = rt.store.find_mut(f.id) {
                            fx.locked = !fx.locked;
                        }
                    });
                    super::schedule_save();
                    paint_fence_hwnd(h);
                }
                HitPart::BtnRoll => {
                    super::with_runtime_mut(|rt| {
                        if let Some(fx) = rt.store.find_mut(f.id) {
                            fx.rolled = !fx.rolled;
                        }
                    });
                    WIN_STATES.with_borrow_mut(|map| {
                        if let Some(s) = map.get_mut(&(h as isize)) {
                            s.hover_expanded = false;
                        }
                    });
                    super::schedule_save();
                    start_anim(h);
                }
                HitPart::BtnMenu => show_fence_menu(h, f.id),
                HitPart::TitleBar | HitPart::Resize(_) => {
                    let locked_all = super::with_runtime(|rt| rt.store.opts.locked_all);
                    if f.locked || locked_all {
                        return 0;
                    }
                    let mask = match part {
                        HitPart::Resize(m) => m,
                        _ => 0,
                    };
                    let mut cur: POINT = std::mem::zeroed();
                    GetCursorPos(&mut cur);
                    let cur_h = WIN_STATES.with_borrow(|map| map.get(&(h as isize)).map_or(f.h, |s| s.cur_h));
                    let mons = super::all_work_rects_relative();
                    let eff = effective_fence_rect(f.x, f.y, f.w, f.h, f.rolled, sc(32), &mons);
                    let start_rect = RECT {
                        left: eff.left,
                        top: eff.top,
                        right: eff.right,
                        bottom: eff.top + if mask == 0 && f.rolled { cur_h } else { (eff.bottom - eff.top).max(90) },
                    };
                    WIN_STATES.with_borrow_mut(|map| {
                        if let Some(s) = map.get_mut(&(h as isize)) {
                            s.move_drag = Some(MoveDragState {
                                edge_mask: mask,
                                start_cursor: cur,
                                start_rect,
                            });
                        }
                    });
                    SetCapture(h);
                }
                HitPart::Scrollbar => {
                    let cur_h = WIN_STATES.with_borrow(|map| map.get(&(h as isize)).map_or(f.h, |s| s.cur_h));
                    let body_h = (cur_h - metrics.title_h).max(1);
                    let ratio = ((y - metrics.title_h) as f32 / body_h as f32).clamp(0.0, 1.0);
                    let max_s = (metrics.content_h - body_h).max(0) as f32;
                    WIN_STATES.with_borrow_mut(|map| {
                        if let Some(s) = map.get_mut(&(h as isize)) {
                            s.scroll_drag = true;
                            s.scroll_y = (ratio * max_s).round() as i32;
                        }
                    });
                    SetCapture(h);
                    paint_fence_hwnd(h);
                }
                HitPart::Item(idx) => {
                    let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                    let shift = GetKeyState(VK_SHIFT as i32) < 0;
                    WIN_STATES.with_borrow_mut(|map| {
                        if let Some(s) = map.get_mut(&(h as isize)) {
                            if shift {
                                let a = s.anchor.unwrap_or(idx);
                                let (lo, hi) = (a.min(idx), a.max(idx));
                                s.selected = (lo..=hi).collect();
                            } else if ctrl {
                                if let Some(p) = s.selected.iter().position(|&x| x == idx) {
                                    s.selected.remove(p);
                                } else {
                                    s.selected.push(idx);
                                }
                                s.anchor = Some(idx);
                            } else {
                                if !s.selected.contains(&idx) {
                                    s.selected = vec![idx];
                                }
                                s.anchor = Some(idx);
                            }
                            s.press_item = Some(idx);
                            s.press_pt = POINT { x, y };
                        }
                    });
                    SetCapture(h);
                    paint_fence_hwnd(h);
                }
                HitPart::ContentEmpty => {
                    let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                    WIN_STATES.with_borrow_mut(|map| {
                        if let Some(s) = map.get_mut(&(h as isize)) {
                            if !ctrl {
                                s.selected.clear();
                            }
                            s.lasso = Some((POINT { x, y }, POINT { x, y }));
                        }
                    });
                    SetCapture(h);
                    paint_fence_hwnd(h);
                }
                HitPart::None => {}
            }
            let _ = entries;
            return 0;
        }
        WM_LBUTTONUP => {
            let x = (lp & 0xFFFF) as i16 as i32;
            let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
            let was_move = WIN_STATES.with_borrow_mut(|map| {
                let Some(s) = map.get_mut(&(h as isize)) else {
                    return false;
                };
                let mv = s.move_drag.take().is_some();
                s.scroll_drag = false;
                s.lasso = None;
                if let Some(idx) = s.press_item.take() {
                    let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                    let shift = GetKeyState(VK_SHIFT as i32) < 0;
                    if !ctrl && !shift && s.selected.len() > 1 {
                        s.selected = vec![idx];
                    }
                }
                mv
            });
            if GetCapture() == h {
                ReleaseCapture();
            }
            if was_move {
                let guide_hw = super::with_runtime(|rt| rt.guide_hwnd as HWND);
                update_guide_window(guide_hw, &[]);
                super::flush_save_now();
            }
            let _ = (x, y);
            paint_fence_hwnd(h);
            return 0;
        }
        WM_LBUTTONDBLCLK => {
            let x = (lp & 0xFFFF) as i16 as i32;
            let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
            let (part, opt_f, entries, ..) = compute_hit_at(h, x, y);
            let Some(f) = opt_f else {
                return 0;
            };
            match part {
                HitPart::TitleBar => {
                    super::with_runtime_mut(|rt| {
                        if let Some(fx) = rt.store.find_mut(f.id) {
                            fx.rolled = !fx.rolled;
                        }
                    });
                    WIN_STATES.with_borrow_mut(|map| {
                        if let Some(s) = map.get_mut(&(h as isize)) {
                            s.hover_expanded = false;
                        }
                    });
                    super::schedule_save();
                    start_anim(h);
                }
                HitPart::Item(idx) => {
                    if let Some(e) = entries.get(idx) {
                        let desk_hw = super::with_runtime(|rt| rt.desktop_hwnd) as HWND;
                        crate::activate(desk_hw, e.path.clone(), e.dir);
                    }
                    WIN_STATES.with_borrow_mut(|map| {
                        if let Some(s) = map.get_mut(&(h as isize)) {
                            s.selected.clear();
                            s.anchor = None;
                        }
                    });
                    paint_fence_hwnd(h);
                }
                _ => {}
            }
            return 0;
        }
        WM_RBUTTONUP => {
            clear_all_selections(h);
            let x = (lp & 0xFFFF) as i16 as i32;
            let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
            let (part, opt_f, ..) = compute_hit_at(h, x, y);
            let Some(f) = opt_f else {
                return 0;
            };
            if let HitPart::Item(idx) = part {
                WIN_STATES.with_borrow_mut(|map| {
                    if let Some(s) = map.get_mut(&(h as isize)) {
                        if !s.selected.contains(&idx) {
                            s.selected = vec![idx];
                            s.anchor = Some(idx);
                        }
                    }
                });
                paint_fence_hwnd(h);
                show_item_menu(h, f.id);
            } else {
                WIN_STATES.with_borrow_mut(|map| {
                    if let Some(s) = map.get_mut(&(h as isize)) {
                        s.selected.clear();
                        s.anchor = None;
                    }
                });
                paint_fence_hwnd(h);
                show_fence_menu(h, f.id);
            }
            return 0;
        }
        WM_KEYDOWN => {
            let vk = wp as u32;
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            let alt = GetKeyState(VK_MENU as i32) < 0;
            let id = WIN_STATES.with_borrow(|map| map.get(&(h as isize)).map_or(0, |s| s.id));
            let Some(f) = super::with_runtime(|rt| rt.store.find(id).cloned()) else {
                return 0;
            };
            let entries = resolve_entries(&f);
            let sel = WIN_STATES.with_borrow(|map| map.get(&(h as isize)).map(|s| s.selected.clone()).unwrap_or_default());
            let paths: Vec<PathBuf> = sel
                .iter()
                .filter_map(|&i| entries.get(i))
                .filter(|e| !e.is_bin)
                .map(|e| e.path.clone())
                .collect();
            let dir = f
                .portal_dir()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| super::with_runtime(|rt| rt.user_desktop.clone()));
            let desk_hw = super::with_runtime(|rt| rt.desktop_hwnd) as HWND;

            match vk {
                0x1B => {
                    let changed = WIN_STATES.with_borrow_mut(|map| {
                        map.get_mut(&(h as isize)).is_some_and(|s| {
                            let had = !s.selected.is_empty();
                            s.selected.clear();
                            s.anchor = None;
                            had
                        })
                    });
                    if changed {
                        paint_fence_hwnd(h);
                    }
                }
                0x2E if !paths.is_empty() => {
                    let _ = crate::sh::fileop(desk_hw as *mut c_void, crate::sh::Op::Delete, &paths, &dir);
                    super::post_reload_desktop();
                    super::on_portal_changed(id);
                }
                0x71 => {
                    if let Some(&idx) = sel.first() {
                        start_rename_item(h, id, idx);
                    } else {
                        start_rename_fence(h, id, &f.title);
                    }
                }
                0x0D if !alt => {
                    if let Some(&idx) = sel.first() {
                        if let Some(e) = entries.get(idx) {
                            crate::activate(desk_hw, e.path.clone(), e.dir);
                        }
                    }
                }
                0x0D if alt => {
                    if let Some(p) = paths.first() {
                        crate::properties(p);
                    }
                }
                0x41 if ctrl => {
                    WIN_STATES.with_borrow_mut(|map| {
                        if let Some(s) = map.get_mut(&(h as isize)) {
                            s.selected = (0..entries.len()).collect();
                        }
                    });
                    paint_fence_hwnd(h);
                }
                0x43 | 0x58 if ctrl && !paths.is_empty() => {
                    let _ = crate::sh::clip_set(h as *mut c_void, &paths, vk == 0x58);
                }
                0x56 if ctrl => {
                    crate::paste(desk_hw, &dir);
                    super::post_reload_desktop();
                    super::on_portal_changed(id);
                }
                _ => {}
            }
            return 0;
        }
        WM_TIMER => {
            if wp == TIMER_ANIM {
                let id = WIN_STATES.with_borrow(|map| map.get(&(h as isize)).map_or(0, |s| s.id));
                let Some(f) = super::with_runtime(|rt| rt.store.find(id).cloned()) else {
                    KillTimer(h, TIMER_ANIM);
                    return 0;
                };
                let target_h = target_height_for(h, &f);
                let (cur_h, done) = WIN_STATES.with_borrow_mut(|map| {
                    let Some(s) = map.get_mut(&(h as isize)) else {
                        return (target_h, true);
                    };
                    let diff = target_h - s.cur_h;
                    if diff.abs() <= 2 {
                        s.cur_h = target_h;
                        (s.cur_h, true)
                    } else {
                        let step = (diff as f32 * 0.35).round() as i32;
                        let step = if step == 0 { diff.signum() } else { step };
                        s.cur_h += step;
                        (s.cur_h, false)
                    }
                });
                if done {
                    KillTimer(h, TIMER_ANIM);
                }
                SetWindowPos(h, HWND_TOP, 0, 0, f.w, cur_h, SWP_NOMOVE | SWP_NOACTIVATE);
                paint_fence_hwnd(h);
                return 0;
            }
            if wp == TIMER_LEAVE_COLLAPSE {
                KillTimer(h, TIMER_LEAVE_COLLAPSE);
                let mut cur: POINT = std::mem::zeroed();
                GetCursorPos(&mut cur);
                let mut wr: RECT = std::mem::zeroed();
                GetWindowRect(h, &mut wr);
                let inside = PtInRect(&wr, cur) != 0;
                let collapse = WIN_STATES.with_borrow_mut(|map| {
                    let Some(s) = map.get_mut(&(h as isize)) else {
                        return false;
                    };
                    if inside || s.menu_open || s.renaming || s.move_drag.is_some() {
                        return false;
                    }
                    if s.hover_expanded {
                        s.hover_expanded = false;
                        true
                    } else {
                        false
                    }
                });
                if collapse {
                    start_anim(h);
                }
                return 0;
            }
            if wp == TIMER_DROP_EXPAND {
                KillTimer(h, TIMER_DROP_EXPAND);
                let expand = WIN_STATES.with_borrow_mut(|map| {
                    let Some(s) = map.get_mut(&(h as isize)) else {
                        return false;
                    };
                    if s.drop_hover && !s.drag_expanded {
                        s.drag_expanded = true;
                        true
                    } else {
                        false
                    }
                });
                if expand {
                    start_anim(h);
                }
                return 0;
            }
            return 0;
        }
        WM_CTLCOLOREDIT => {
            let brush = ACTIVE_EDIT.with_borrow(|slot| slot.as_ref().map_or(0, |e| e.brush));
            if brush != 0 {
                SetTextColor(wp as _, pal().text);
                SetBkColor(wp as _, pal().bg);
                return brush;
            }
            DefWindowProcW(h, m, wp, lp)
        }
        WM_DESTROY => {
            let _ = RevokeDragDrop(WHWND(h as _));
            WIN_STATES.with_borrow_mut(|map| {
                map.remove(&(h as isize));
            });
            return 0;
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_test_covers_resize_buttons_items_and_lock() {
        let m = FenceMetrics::compute(320, 4, 100, 1.0, ViewMode::Icons);
        let rects: Vec<RECT> = (0..4).map(|i| m.item_rect(i, 0)).collect();
        // Top-left corner -> resize L+T when unlocked.
        assert_eq!(
            hit_test(2, 2, 320, 240, m.title_h, false, false, false, false, &rects, 1.0),
            HitPart::Resize(EDGE_LEFT | EDGE_TOP)
        );
        // Locked -> no resize on edge.
        assert_eq!(
            hit_test(2, 2, 320, 240, m.title_h, false, true, false, false, &rects, 1.0),
            HitPart::TitleBar
        );
        // Menu button and View toggle button on title bar.
        let btns = title_button_rects(320, m.title_h, true, 1.0);
        let menu_r = btns[0].1;
        assert_eq!(
            hit_test(menu_r.left + 4, menu_r.top + 4, 320, 240, m.title_h, false, false, true, false, &rects, 1.0),
            HitPart::BtnMenu
        );
        let view_r = btns.iter().find(|(p, _)| *p == HitPart::BtnView).unwrap().1;
        assert_eq!(
            hit_test(view_r.left + 4, view_r.top + 4, 320, 240, m.title_h, false, false, true, false, &rects, 1.0),
            HitPart::BtnView
        );
        // Item 0 hit.
        let r0 = rects[0];
        assert_eq!(
            hit_test(r0.left + 10, r0.top + 10, 320, 240, m.title_h, false, false, false, false, &rects, 1.0),
            HitPart::Item(0)
        );
        // Empty content area.
        assert_eq!(
            hit_test(20, 220, 320, 240, m.title_h, false, false, false, false, &rects, 1.0),
            HitPart::ContentEmpty
        );
    }

    #[test]
    fn labels_remain_readable_at_small_icon_sizes_and_display_scales() {
        for dpi in [1.0, 1.25, 1.5, 2.0] {
            let w = (380.0_f32 * dpi).round() as i32;
            for scale in [75, 85, 100, 125] {
                let m = FenceMetrics::compute(w, 8, scale, dpi, ViewMode::Icons);
                let list = FenceMetrics::compute(w, 8, scale, dpi, ViewMode::List);
                assert_eq!(m.font_px, list.font_px);
                assert!(m.font_px >= (13.0 * dpi).round() as i32);
                assert!(m.cell_h >= m.icon_px + 3 * m.font_px + (12.0 * dpi).round() as i32);
                if scale == 100 {
                    assert_eq!(m.cols, 4);
                }
            }
        }
    }

    #[test]
    fn list_view_metrics_stack_single_column_rows() {
        let m = FenceMetrics::compute(320, 4, 100, 1.0, ViewMode::List);
        assert_eq!(m.cols, 1);
        assert!(m.icon_px <= 24);
        let r0 = m.item_rect(0, 0);
        let r1 = m.item_rect(1, 0);
        assert_eq!(r0.left, r1.left);
        assert_eq!(r0.right - r0.left, m.cell_w);
        assert!(r1.top >= r0.bottom);
    }

    #[test]
    fn item_rects_wrap_and_respect_scroll() {
        let m = FenceMetrics::compute(300, 6, 100, 1.0, ViewMode::Icons);
        assert!(m.cols >= 2);
        let r0 = m.item_rect(0, 0);
        let r0_scrolled = m.item_rect(0, 20);
        assert_eq!(r0.top - r0_scrolled.top, 20);
    }

    #[test]
    fn real_fence_window_creates_and_paints_cleanly() {
        unsafe {
            crate::sh::init();
            crate::ui::init_scale();
            crate::ui::gdiplus_start();
            let inst = GetModuleHandleW(ptr::null());
            register_classes(inst);

            let parent_cls = crate::w("Static");
            let parent = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                parent_cls.as_ptr(),
                ptr::null(),
                WS_POPUP,
                0,
                0,
                600,
                500,
                ptr::null_mut(),
                ptr::null_mut(),
                inst,
                ptr::null(),
            );
            assert!(!parent.is_null());

            let fence = Fence::new_virtual(999, "Test Box".into(), 10, 10, 320, 220);
            let child = create_fence_window(parent, &fence, true, &[]);
            assert!(!child.is_null());

            let st = RenderState {
                w: 320,
                h: 220,
                title_h: 32,
                title: "Test Box".into(),
                view: ViewMode::Icons,
                is_portal: false,
                rolled: false,
                locked: false,
                drop_hover: false,
                hover_btn: 0,
                bg_color: pal().bg,
                title_bg_color: pal().bg,
                opacity: 48,
                title_opacity: 62,
                icon_px: 32,
                font_px: 12,
                items: vec![RenderItem {
                    label: "Sample".into(),
                    size_text: "1 KB".into(),
                    path: PathBuf::from(r"C:\sample.txt"),
                    dir: false,
                    is_bin: false,
                    rect: RECT { left: 10, top: 40, right: 90, bottom: 120 },
                    selected: true,
                    hovered: false,
                }],
                scroll_y: 0,
                content_h: 120,
                lasso: None,
            };
            assert!(paint_fence(child, &st), "UpdateLayeredWindow on WS_CHILD must succeed");

            SendMessageW(child, WM_SETCURSOR, child as usize, 1);
            SendMessageW(child, WM_MOUSEMOVE, 0, (20 << 16) | 20);
            DestroyWindow(child);
            DestroyWindow(parent);
        }
    }

    #[test]
    fn inline_edit_renames_fence_including_empty_title() {
        unsafe {
            crate::sh::init();
            crate::ui::init_scale();
            crate::ui::gdiplus_start();
            let inst = GetModuleHandleW(ptr::null());
            register_classes(inst);

            let parent_cls = crate::w("Static");
            let parent = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                parent_cls.as_ptr(),
                ptr::null(),
                WS_POPUP,
                0,
                0,
                400,
                300,
                ptr::null_mut(),
                ptr::null_mut(),
                inst,
                ptr::null(),
            );
            assert!(!parent.is_null());

            let fid = 998;
            let fence = Fence::new_virtual(fid, "新建格子".into(), 10, 10, 300, 200);
            crate::fences::with_runtime_mut(|rt| {
                rt.store.fences.retain(|f| f.id != fid);
                rt.store.fences.push(fence.clone());
            });
            let child = create_fence_window(parent, &fence, true, &[]);
            assert!(!child.is_null());

            open_inline_edit(
                child,
                RECT { left: 20, top: 20, right: 200, bottom: 44 },
                "新建格子",
                EditKind::FenceTitle(fid),
            );
            let edit1 = ACTIVE_EDIT.with_borrow(|slot| slot.as_ref().map(|e| e.edit_hwnd as HWND)).unwrap();
            SetWindowTextW(edit1, crate::w("工作区").as_ptr());
            SendMessageW(edit1, WM_KEYDOWN, 0x0D, 0);
            assert_eq!(
                crate::fences::with_runtime(|rt| rt.store.find(fid).map(|f| f.title.clone())),
                Some("工作区".to_string())
            );

            open_inline_edit(
                child,
                RECT { left: 20, top: 20, right: 200, bottom: 44 },
                "工作区",
                EditKind::FenceTitle(fid),
            );
            let edit2 = ACTIVE_EDIT.with_borrow(|slot| slot.as_ref().map(|e| e.edit_hwnd as HWND)).unwrap();
            SetWindowTextW(edit2, crate::w("   ").as_ptr());
            SendMessageW(edit2, WM_KEYDOWN, 0x0D, 0);
            assert_eq!(
                crate::fences::with_runtime(|rt| rt.store.find(fid).map(|f| f.title.clone())),
                Some(String::new())
            );

            crate::fences::with_runtime_mut(|rt| {
                rt.store.fences.retain(|f| f.id != fid);
            });
            DestroyWindow(child);
            DestroyWindow(parent);
        }
    }

    #[test]
    fn fence_selection_clears_on_killfocus_and_escape() {
        unsafe {
            let inst = GetModuleHandleW(ptr::null());
            register_classes(inst);
            let parent = CreateWindowExW(
                0,
                crate::w("STATIC").as_ptr(),
                crate::w("Host").as_ptr(),
                WS_POPUP,
                0,
                0,
                400,
                300,
                ptr::null_mut(),
                ptr::null_mut(),
                inst,
                ptr::null(),
            );
            assert!(!parent.is_null());

            let fid = 997;
            let fence = Fence::new_virtual(fid, "SelectionTest".into(), 10, 10, 300, 200);
            crate::fences::with_runtime_mut(|rt| {
                rt.store.fences.retain(|f| f.id != fid);
                rt.store.fences.push(fence.clone());
            });
            let child = create_fence_window(parent, &fence, true, &[]);
            assert!(!child.is_null());

            WIN_STATES.with_borrow_mut(|m| {
                if let Some(s) = m.get_mut(&(child as isize)) {
                    s.selected = vec![0, 1];
                    s.menu_open = true;
                }
            });
            SendMessageW(child, WM_KILLFOCUS, 0, 0);
            assert_eq!(
                WIN_STATES.with_borrow(|m| m.get(&(child as isize)).map(|s| s.selected.clone())),
                Some(vec![0, 1])
            );

            WIN_STATES.with_borrow_mut(|m| {
                if let Some(s) = m.get_mut(&(child as isize)) {
                    s.menu_open = false;
                }
            });
            SendMessageW(child, WM_KILLFOCUS, 0, 0);
            assert_eq!(
                WIN_STATES.with_borrow(|m| m.get(&(child as isize)).map(|s| s.selected.clone())),
                Some(Vec::new())
            );

            WIN_STATES.with_borrow_mut(|m| {
                if let Some(s) = m.get_mut(&(child as isize)) {
                    s.selected = vec![2];
                }
            });
            SendMessageW(child, WM_KEYDOWN, 0x1B, 0);
            assert_eq!(
                WIN_STATES.with_borrow(|m| m.get(&(child as isize)).map(|s| s.selected.clone())),
                Some(Vec::new())
            );

            crate::fences::with_runtime_mut(|rt| {
                rt.store.fences.retain(|f| f.id != fid);
            });
            DestroyWindow(child);
            DestroyWindow(parent);
        }
    }
}

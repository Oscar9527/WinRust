//! Desktop Organizer (Coodesker-style fences) deeply integrated into `rust-explorer --desktop`.
#![allow(unsafe_op_in_unsafe_fn)]
pub mod model;
pub mod portal;
pub mod render;
pub mod rules;
pub mod window;

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ffi::c_void,
    fs,
    path::{Path, PathBuf},
};
use windows::Win32::{
    Foundation::HWND as WHWND,
    System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
    UI::Shell::{FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH},
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, ScreenToClient},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Controls::{LVM_GETNEXTITEM, LVNI_SELECTED}, WindowsAndMessaging::*},
};
use winrust_common::t;

use model::{Fence, FenceKind, FenceStore, RuleCat, ALL_CATS};
use portal::{PortalEntry, PortalWatcher};

pub const WM_FENCE_PORTAL_CHANGED: u32 = WM_APP + 11;
pub const WM_FENCE_RELOAD_DESK: u32 = WM_APP + 12;
pub const WM_FENCE_ORGANIZE: u32 = WM_APP + 14;
pub const WM_FENCE_TOGGLE_HIDE: u32 = WM_APP + 15;

pub const TIMER_SAVE_DEBOUNCE: usize = 20;
pub const TIMER_PORTAL_DEBOUNCE: usize = 21;

pub struct FencesRuntime {
    pub desktop_hwnd: isize,
    pub guide_hwnd: isize,
    pub store: FenceStore,
    pub desktop_rows: Vec<crate::Row>,
    pub user_desktop: PathBuf,
    pub windows: HashMap<u32, isize>,
    pub watchers: HashMap<u32, PortalWatcher>,
    pub portal_entries: HashMap<u32, Vec<PortalEntry>>,
    pub dirty_portals: HashSet<u32>,
    pub hidden: bool,
    pub drag_src: Option<(u32, Vec<String>)>,
    pub dropped_into_fence: bool,
    pub pending_virtual_adds: Vec<(u32, String)>,
    pub last_geom: (i32, i32, i32, i32, i32, i32, i32, i32),
}

impl Default for FencesRuntime {
    fn default() -> Self {
        Self {
            desktop_hwnd: 0,
            guide_hwnd: 0,
            store: FenceStore::default(),
            desktop_rows: Vec::new(),
            user_desktop: PathBuf::new(),
            windows: HashMap::new(),
            watchers: HashMap::new(),
            portal_entries: HashMap::new(),
            dirty_portals: HashSet::new(),
            hidden: false,
            drag_src: None,
            dropped_into_fence: false,
            pending_virtual_adds: Vec::new(),
            last_geom: (0, 0, 0, 0, 0, 0, 0, 0),
        }
    }
}

thread_local! {
    static RT: RefCell<FencesRuntime> = RefCell::new(FencesRuntime::default());
}

pub fn with_runtime<R>(f: impl FnOnce(&FencesRuntime) -> R) -> R {
    RT.with_borrow(f)
}

pub fn with_runtime_mut<R>(f: impl FnOnce(&mut FencesRuntime) -> R) -> R {
    RT.with_borrow_mut(f)
}

pub fn try_cli_command() -> bool {
    let arg = std::env::args().nth(1);
    let msg = match arg.as_deref() {
        Some("--organize") => WM_FENCE_ORGANIZE,
        Some("--toggle-desktop-icons") => WM_FENCE_TOGGLE_HIDE,
        _ => return false,
    };
    unsafe {
        let hwnd = FindWindowW(crate::w("Progman").as_ptr(), crate::w("rs-desktop").as_ptr());
        if !hwnd.is_null() {
            PostMessageW(hwnd, msg, 0, 0);
        }
    }
    true
}

pub unsafe fn init(desktop_hwnd: HWND) {
    let inst = GetModuleHandleW(ptr_null());
    window::register_classes(inst);
    let guide = window::create_guide_window(inst);
    let store = model::load_store();
    let hidden = crate::icons_hidden();
    RT.with_borrow_mut(|rt| {
        rt.desktop_hwnd = desktop_hwnd as isize;
        rt.guide_hwnd = guide as isize;
        rt.store = store;
        rt.hidden = hidden;
    });
    sync_windows();
}

fn ptr_null<T>() -> *const T {
    std::ptr::null()
}

pub unsafe fn shutdown() {
    let (store, guide, wins) = RT.with_borrow_mut(|rt| {
        rt.watchers.clear();
        let wins: Vec<isize> = rt.windows.drain().map(|(_, h)| h).collect();
        let guide = rt.guide_hwnd;
        rt.guide_hwnd = 0;
        (rt.store.clone(), guide, wins)
    });
    for h in wins {
        if h != 0 && IsWindow(h as HWND) != 0 {
            DestroyWindow(h as HWND);
        }
    }
    if guide != 0 && IsWindow(guide as HWND) != 0 {
        DestroyWindow(guide as HWND);
    }
    model::save_store(&store);
}

pub fn schedule_save() {
    let hw = RT.with_borrow(|rt| rt.desktop_hwnd as HWND);
    if !hw.is_null() {
        unsafe { SetTimer(hw, TIMER_SAVE_DEBOUNCE, 300, None) };
    }
}

pub fn on_save_timer() {
    let (hw, store) = RT.with_borrow(|rt| (rt.desktop_hwnd as HWND, rt.store.clone()));
    if !hw.is_null() {
        unsafe { KillTimer(hw, TIMER_SAVE_DEBOUNCE) };
    }
    model::save_store(&store);
}

pub fn flush_save_now() {
    on_save_timer();
}

pub fn post_reload_desktop() {
    let hw = RT.with_borrow(|rt| rt.desktop_hwnd as HWND);
    if !hw.is_null() {
        unsafe { PostMessageW(hw, WM_FENCE_RELOAD_DESK, 0, 0) };
    }
}

pub fn start_portal_watcher(id: u32, dir: PathBuf) {
    let hw = RT.with_borrow(|rt| rt.desktop_hwnd as HWND);
    if hw.is_null() {
        return;
    }
    let sort = RT.with_borrow(|rt| rt.store.find(id).map_or(model::SortMode::Name, |f| f.sort));
    let entries = portal::read_portal_dir(&dir, sort);
    let watcher = PortalWatcher::start(id, dir, hw);
    RT.with_borrow_mut(|rt| {
        rt.portal_entries.insert(id, entries);
        if let Some(w) = watcher {
            rt.watchers.insert(id, w);
        } else {
            rt.watchers.remove(&id);
        }
    });
}

pub fn stop_portal_watcher(id: u32) {
    RT.with_borrow_mut(|rt| {
        rt.watchers.remove(&id);
        rt.portal_entries.remove(&id);
    });
}

unsafe fn current_geometry() -> (i32, i32, i32, i32, i32, i32, i32, i32) {
    let (vx, vy, vw, vh) = crate::virt();
    let (ox, oy) = crate::desk::origin();
    let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    (vx, vy, vw, vh, ox, oy, sw, sh)
}

pub unsafe fn sync_windows() {
    let geom = current_geometry();
    let mons = all_work_rects_relative();
    let (desk_hw, hidden, fences) = RT.with_borrow_mut(|rt| {
        rt.last_geom = geom;
        (rt.desktop_hwnd as HWND, rt.hidden, rt.store.fences.clone())
    });
    if desk_hw.is_null() {
        return;
    }

    let valid_ids: HashSet<u32> = fences.iter().map(|f| f.id).collect();
    let stale: Vec<(u32, isize)> = RT.with_borrow_mut(|rt| {
        rt.watchers.retain(|id, _| valid_ids.contains(id));
        rt.portal_entries.retain(|id, _| valid_ids.contains(id));
        let mut out = Vec::new();
        rt.windows.retain(|id, h| {
            if valid_ids.contains(id) {
                true
            } else {
                out.push((*id, *h));
                false
            }
        });
        out
    });
    for (_, h) in stale {
        if h != 0 && IsWindow(h as HWND) != 0 {
            DestroyWindow(h as HWND);
        }
    }

    for f in &fences {
        if let FenceKind::Portal(dir) = &f.kind {
            let need_watch = RT.with_borrow(|rt| !rt.watchers.contains_key(&f.id));
            if need_watch {
                start_portal_watcher(f.id, dir.clone());
            }
        }
        let existing = RT.with_borrow(|rt| rt.windows.get(&f.id).copied().unwrap_or(0));
        if existing == 0 || IsWindow(existing as HWND) == 0 {
            let hw = window::create_fence_window(desk_hw, f, hidden, &mons);
            RT.with_borrow_mut(|rt| {
                rt.windows.insert(f.id, hw as isize);
            });
        } else {
            window::sync_fence_window_rect(existing as HWND, f, hidden, &mons);
        }
    }
}

pub unsafe fn check_geometry_changed() -> bool {
    let geom = current_geometry();
    let changed = RT.with_borrow(|rt| rt.desktop_hwnd != 0 && rt.last_geom != geom);
    if changed {
        sync_windows();
    }
    changed
}

pub unsafe fn clear_all_selections() {
    window::clear_all_selections(std::ptr::null_mut());
}

pub fn partition_desktop_rows(rows: &mut Vec<crate::Row>, user_desktop: &Path) {
    let mut dirty = false;
    let virtual_ids: Vec<u32> = RT.with_borrow_mut(|rt| {
        rt.user_desktop = user_desktop.to_path_buf();
        rt.desktop_rows = rows.clone();

        // 1. Apply pending drops from external apps onto virtual fences.
        if !rt.pending_virtual_adds.is_empty() {
            let mut remaining = Vec::new();
            for (fid, fname) in std::mem::take(&mut rt.pending_virtual_adds) {
                let matched_key = rows.iter().find(|r| {
                    let base = Path::new(&r.name)
                        .file_name()
                        .map_or(r.name.as_str(), |n| n.to_str().unwrap_or(""));
                    base.eq_ignore_ascii_case(&fname)
                });
                if let Some(r) = matched_key {
                    let key = r.name.clone();
                    let already = rt
                        .store
                        .fences
                        .iter()
                        .any(|f| !f.is_portal() && f.items.iter().any(|x| x.eq_ignore_ascii_case(&key)));
                    if !already {
                        if let Some(f) = rt.store.find_mut(fid) {
                            f.items.push(key);
                            dirty = true;
                        }
                    }
                } else {
                    remaining.push((fid, fname));
                }
            }
            rt.pending_virtual_adds = remaining;
        }

        // 2. Prune missing desktop keys so deleted/moved files don't leave ghost entries.
        if !rows.is_empty() {
            for f in &mut rt.store.fences {
                if f.is_portal() {
                    continue;
                }
                let before = f.items.len();
                f.items.retain(|k| rows.iter().any(|r| r.name.eq_ignore_ascii_case(k)));
                if f.items.len() != before {
                    dirty = true;
                }
            }
        }

        // 3. Auto-classify newly appeared desktop items when enabled.
        if rt.store.opts.auto_classify {
            let mut owned: HashSet<String> = rt
                .store
                .fences
                .iter()
                .filter(|f| !f.is_portal())
                .flat_map(|f| f.items.iter().map(|s| s.to_lowercase()))
                .collect();
            for r in rows.iter() {
                let low = r.name.to_lowercase();
                if owned.contains(&low) {
                    continue;
                }
                if let Some(f) = rt
                    .store
                    .fences
                    .iter_mut()
                    .find(|f| rules::matches_fence(f, &r.name, r.dir))
                {
                    f.items.push(r.name.clone());
                    owned.insert(low);
                    dirty = true;
                }
            }
        }

        // 4. Filter out items belonging to any Virtual fence from the free desktop list.
        let owned: HashSet<String> = rt
            .store
            .fences
            .iter()
            .filter(|f| !f.is_portal())
            .flat_map(|f| f.items.iter().map(|s| s.to_lowercase()))
            .collect();
        rows.retain(|r| !owned.contains(&r.name.to_lowercase()));

        rt.store
            .fences
            .iter()
            .filter(|f| !f.is_portal())
            .map(|f| f.id)
            .collect()
    });

    if dirty {
        schedule_save();
    }
    unsafe {
        for id in virtual_ids {
            let hw = RT.with_borrow(|rt| rt.windows.get(&id).copied().unwrap_or(0));
            if hw != 0 {
                window::paint_fence_hwnd(hw as HWND);
            }
        }
    }
}

pub unsafe fn set_hidden(hide: bool) {
    let wins: Vec<isize> = RT.with_borrow_mut(|rt| {
        rt.hidden = hide;
        rt.windows.values().copied().collect()
    });
    for hw in wins {
        if hw != 0 && IsWindow(hw as HWND) != 0 {
            ShowWindow(hw as HWND, if hide { SW_HIDE } else { SW_SHOWNOACTIVATE });
            if !hide {
                window::paint_fence_hwnd(hw as HWND);
            }
        }
    }
}

pub unsafe fn on_style_changed() {
    render::clear_icon_cache();
    let wins: Vec<isize> = RT.with_borrow(|rt| rt.windows.values().copied().collect());
    for hw in wins {
        if hw != 0 {
            window::paint_fence_hwnd(hw as HWND);
        }
    }
}

pub unsafe fn on_icon_scale_changed() {
    on_style_changed();
}

pub(crate) unsafe fn all_work_rects_relative() -> Vec<RECT> {
    let (vx, vy, ..) = crate::virt();
    let (ox, oy) = crate::desk::origin();
    let (l, r) = crate::desk_sides();
    let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    let mut out = vec![RECT {
        left: 0,
        top: 0,
        right: sw - l - r,
        bottom: sh - crate::desk_top() - crate::desk_bottom(),
    }];
    for m in crate::wall::monitors(vx, vy) {
        if (m.left, m.top) == (-vx, -vy) {
            continue;
        }
        let pt = POINT {
            x: m.left + vx + 1,
            y: m.top + vy + 1,
        };
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut mi) != 0 {
            let wr = mi.rcWork;
            out.push(RECT {
                left: wr.left - vx - ox,
                top: wr.top - vy - oy,
                right: wr.right - vx - ox,
                bottom: wr.bottom - vy - oy,
            });
        }
    }
    out
}

pub unsafe fn on_display_or_workarea_changed() {
    // Never overwrite saved coordinates in fences.conf on transient boot/monitor/work-area changes;
    // sync_windows() applies non-destructive display-only clamping against current monitors.
    sync_windows();
}

pub fn on_portal_changed(fence_id: u32) {
    let hw = RT.with_borrow_mut(|rt| {
        if rt.store.find(fence_id).is_some_and(|f| f.is_portal()) {
            rt.dirty_portals.insert(fence_id);
            Some(rt.desktop_hwnd as HWND)
        } else {
            None
        }
    });
    if let Some(h) = hw.filter(|h| !h.is_null()) {
        unsafe { SetTimer(h, TIMER_PORTAL_DEBOUNCE, 250, None) };
    }
}

pub unsafe fn on_portal_debounce_timer() {
    let (hw, ids) = RT.with_borrow_mut(|rt| {
        let ids: Vec<u32> = rt.dirty_portals.drain().collect();
        (rt.desktop_hwnd as HWND, ids)
    });
    if !hw.is_null() {
        KillTimer(hw, TIMER_PORTAL_DEBOUNCE);
    }
    for id in ids {
        let info = RT.with_borrow(|rt| {
            rt.store
                .find(id)
                .and_then(|f| f.portal_dir().map(|d| (d.to_path_buf(), f.sort)))
                .zip(rt.windows.get(&id).copied())
        });
        if let Some(((dir, sort), fhw)) = info {
            let entries = portal::read_portal_dir(&dir, sort);
            RT.with_borrow_mut(|rt| {
                rt.portal_entries.insert(id, entries);
            });
            if fhw != 0 {
                window::paint_fence_hwnd(fhw as HWND);
            }
        }
    }
}

pub fn double_click_hide_enabled() -> bool {
    winrust_common::style::desk_dblclick_hide()
}

pub fn set_drag_source(src: Option<(u32, Vec<String>)>) {
    RT.with_borrow_mut(|rt| {
        rt.drag_src = src;
        rt.dropped_into_fence = false;
    });
}

pub fn is_dragging_from_fence() -> bool {
    RT.with_borrow(|rt| rt.drag_src.is_some())
}

pub fn was_dropped_into_fence() -> bool {
    RT.with_borrow_mut(|rt| std::mem::take(&mut rt.dropped_into_fence))
}

pub fn finish_fence_drag() {
    RT.with_borrow_mut(|rt| {
        rt.drag_src = None;
        rt.dropped_into_fence = false;
    });
    post_reload_desktop();
}

pub unsafe fn finish_bin_fence_drag(pt_screen: (i32, i32)) {
    let target = WindowFromPoint(POINT {
        x: pt_screen.0,
        y: pt_screen.1,
    });
    let hit_fence = RT.with_borrow(|rt| {
        rt.windows
            .iter()
            .find(|&(_, &hw)| hw == target as isize)
            .map(|(&id, _)| id)
    });
    if let Some(target_id) = hit_fence {
        let mut cpt = POINT {
            x: pt_screen.0,
            y: pt_screen.1,
        };
        ScreenToClient(target, &mut cpt);
        handle_drop_on_fence(target_id, target, (cpt.x, cpt.y), None);
    } else {
        let desk_hw = RT.with_borrow(|rt| rt.desktop_hwnd as HWND);
        let root = GetAncestor(target, GA_ROOT);
        if root == desk_hw {
            take_dropped_to_free(pt_screen);
        }
    }
    RT.with_borrow_mut(|rt| {
        rt.drag_src = None;
        rt.dropped_into_fence = false;
    });
}

/// If `pt_screen` is over an RxFence window while dragging from free desktop, drops into that fence.
pub unsafe fn try_drop_from_free_at(pt_screen: (i32, i32)) -> bool {
    let target = WindowFromPoint(POINT {
        x: pt_screen.0,
        y: pt_screen.1,
    });
    let hit = RT.with_borrow(|rt| {
        rt.windows
            .iter()
            .find(|&(_, &hw)| hw == target as isize)
            .map(|(&id, _)| id)
    });
    let Some(target_id) = hit else {
        return false;
    };
    let mut cpt = POINT {
        x: pt_screen.0,
        y: pt_screen.1,
    };
    ScreenToClient(target, &mut cpt);
    handle_drop_on_fence(target_id, target, (cpt.x, cpt.y), None)
}

/// Handles a drop from a fence onto the free desktop `SysListView32`.
pub fn take_dropped_to_free(_pt_screen: (i32, i32)) -> bool {
    let Some((src_id, keys)) = RT.with_borrow_mut(|rt| rt.drag_src.take()) else {
        return false;
    };
    let (src_portal_dir, user_dir, desk_hw) = RT.with_borrow(|rt| {
        (
            rt.store.find(src_id).and_then(|f| f.portal_dir().map(Path::to_path_buf)),
            rt.user_desktop.clone(),
            rt.desktop_hwnd as HWND,
        )
    });
    if let Some(pdir) = src_portal_dir {
        let paths: Vec<PathBuf> = keys.into_iter().map(|k| pdir.join(k)).collect();
        if !paths.is_empty() {
            let _ = crate::sh::fileop(desk_hw as *mut c_void, crate::sh::Op::Move, &paths, &user_dir);
        }
        on_portal_changed(src_id);
        post_reload_desktop();
        return true;
    }

    RT.with_borrow_mut(|rt| {
        if let Some(f) = rt.store.find_mut(src_id) {
            f.items.retain(|item| !keys.iter().any(|k| k.eq_ignore_ascii_case(item)));
        }
    });
    schedule_save();
    post_reload_desktop();
    true
}

pub unsafe fn handle_drop_on_fence(
    target_id: u32,
    target_hwnd: HWND,
    pt_client: (i32, i32),
    external: Option<(Vec<PathBuf>, bool)>,
) -> bool {
    let insert_idx = window::fence_drop_insert_index(target_hwnd, pt_client);
    let target_portal = RT.with_borrow(|rt| {
        rt.store
            .find(target_id)
            .and_then(|f| f.portal_dir().map(Path::to_path_buf))
    });
    let desk_hw = RT.with_borrow(|rt| rt.desktop_hwnd as HWND);

    // Case 1: Dragged from free desktop SysListView32.
    if crate::desk::dragging() {
        let (keys, paths) = crate::ST.with_borrow(|st| {
            let mut keys = Vec::new();
            let mut paths = Vec::new();
            let mut i = -1isize;
            loop {
                i = crate::put(st.list, LVM_GETNEXTITEM, i as usize, LVNI_SELECTED as isize);
                let Some(r) = usize::try_from(i).ok().and_then(|idx| st.rows.get(idx)) else {
                    break;
                };
                if !r.hdr {
                    keys.push(r.name.clone());
                    if r.name != crate::BIN {
                        paths.push(st.dir.join(&r.name));
                    }
                }
            }
            (keys, paths)
        });
        if keys.is_empty() {
            return false;
        }
        if let Some(pdir) = target_portal {
            if paths.is_empty() {
                return false;
            }
            let _ = crate::sh::fileop(desk_hw as *mut c_void, crate::sh::Op::Move, &paths, &pdir);
            RT.with_borrow_mut(|rt| rt.dropped_into_fence = true);
            on_portal_changed(target_id);
            post_reload_desktop();
            return true;
        }
        RT.with_borrow_mut(|rt| {
            if let Some(f) = rt.store.find_mut(target_id) {
                let mut pos = insert_idx.min(f.items.len());
                for k in keys {
                    if !f.items.iter().any(|x| x.eq_ignore_ascii_case(&k)) {
                        f.items.insert(pos, k);
                        pos += 1;
                    }
                }
            }
            rt.dropped_into_fence = true;
        });
        schedule_save();
        post_reload_desktop();
        return true;
    }

    // Case 2: Dragged from another fence or within same fence.
    if let Some((src_id, keys)) = RT.with_borrow_mut(|rt| rt.drag_src.take()) {
        if let Some(pdir) = target_portal {
            let (src_portal, user_dir) = RT.with_borrow(|rt| {
                (
                    rt.store.find(src_id).and_then(|f| f.portal_dir().map(Path::to_path_buf)),
                    rt.user_desktop.clone(),
                )
            });
            if src_portal.as_ref() == Some(&pdir) {
                return false;
            }
            let base = src_portal.unwrap_or(user_dir);
            let paths: Vec<PathBuf> = keys
                .into_iter()
                .filter(|k| k != crate::BIN)
                .map(|k| base.join(k))
                .collect();
            if paths.is_empty() {
                return false;
            }
            let _ = crate::sh::fileop(desk_hw as *mut c_void, crate::sh::Op::Move, &paths, &pdir);
            RT.with_borrow_mut(|rt| rt.dropped_into_fence = true);
            on_portal_changed(target_id);
            on_portal_changed(src_id);
            post_reload_desktop();
            return true;
        }

        let src_portal = RT.with_borrow(|rt| {
            rt.store
                .find(src_id)
                .and_then(|f| f.portal_dir().map(Path::to_path_buf))
        });
        if let Some(sdir) = src_portal {
            // Dragged from Portal -> Virtual fence: move files into user desktop and claim them.
            let user_dir = RT.with_borrow(|rt| rt.user_desktop.clone());
            let paths: Vec<PathBuf> = keys.iter().map(|k| sdir.join(k)).collect();
            RT.with_borrow_mut(|rt| {
                for k in &keys {
                    rt.pending_virtual_adds.push((target_id, k.clone()));
                }
                rt.dropped_into_fence = true;
            });
            let _ = crate::sh::fileop(desk_hw as *mut c_void, crate::sh::Op::Move, &paths, &user_dir);
            on_portal_changed(src_id);
            post_reload_desktop();
            return true;
        }

        // Virtual -> Virtual (including reorder inside same fence).
        RT.with_borrow_mut(|rt| {
            if src_id == target_id {
                if let Some(f) = rt.store.find_mut(target_id) {
                    let removed_before = f
                        .items
                        .iter()
                        .take(insert_idx.min(f.items.len()))
                        .filter(|x| keys.iter().any(|k| k.eq_ignore_ascii_case(x)))
                        .count();
                    f.items.retain(|x| !keys.iter().any(|k| k.eq_ignore_ascii_case(x)));
                    let mut pos = insert_idx.saturating_sub(removed_before).min(f.items.len());
                    for k in keys {
                        f.items.insert(pos, k);
                        pos += 1;
                    }
                    f.sort = model::SortMode::Manual;
                }
            } else {
                if let Some(sf) = rt.store.find_mut(src_id) {
                    sf.items.retain(|x| !keys.iter().any(|k| k.eq_ignore_ascii_case(x)));
                }
                if let Some(tf) = rt.store.find_mut(target_id) {
                    let mut pos = insert_idx.min(tf.items.len());
                    for k in keys {
                        if !tf.items.iter().any(|x| x.eq_ignore_ascii_case(&k)) {
                            tf.items.insert(pos, k);
                            pos += 1;
                        }
                    }
                }
            }
            rt.dropped_into_fence = true;
        });
        schedule_save();
        if let Some(hw) = RT.with_borrow(|rt| rt.windows.get(&src_id).copied()) {
            window::paint_fence_hwnd(hw as HWND);
        }
        window::paint_fence_hwnd(target_hwnd);
        return true;
    }

    // Case 3: External OLE drop (from Explorer, browser, etc.).
    let Some((paths, copy)) = external else {
        return false;
    };
    if paths.is_empty() {
        return false;
    }
    let user_dir = RT.with_borrow(|rt| rt.user_desktop.clone());
    let dest = target_portal.unwrap_or(user_dir);
    let op = if copy { crate::sh::Op::Copy } else { crate::sh::Op::Move };
    let filtered = crate::sh::to_do(paths.clone(), &dest, copy);
    if !filtered.is_empty() {
        if RT.with_borrow(|rt| rt.store.find(target_id).is_some_and(|f| !f.is_portal())) {
            RT.with_borrow_mut(|rt| {
                for p in &filtered {
                    if let Some(n) = p.file_name() {
                        rt.pending_virtual_adds.push((target_id, n.to_string_lossy().into_owned()));
                    }
                }
            });
        }
        let _ = crate::sh::fileop(desk_hw as *mut c_void, op, &filtered, &dest);
    } else if RT.with_borrow(|rt| rt.store.find(target_id).is_some_and(|f| !f.is_portal())) {
        // Files already live on desktop: just claim them into this virtual fence!
        RT.with_borrow_mut(|rt| {
            for p in &paths {
                if let Some(n) = p.file_name() {
                    rt.pending_virtual_adds.push((target_id, n.to_string_lossy().into_owned()));
                }
            }
        });
    }
    on_portal_changed(target_id);
    post_reload_desktop();
    true
}

pub fn eject_items_from_fence(fence_id: u32, keys: &[String]) {
    RT.with_borrow_mut(|rt| {
        if let Some(f) = rt.store.find_mut(fence_id) {
            f.items.retain(|x| !keys.iter().any(|k| k.eq_ignore_ascii_case(x)));
        }
    });
    schedule_save();
    post_reload_desktop();
}

pub unsafe fn dissolve_fence(fence_id: u32) {
    stop_portal_watcher(fence_id);
    let hw = RT.with_borrow_mut(|rt| {
        rt.store.fences.retain(|f| f.id != fence_id);
        rt.windows.remove(&fence_id).unwrap_or(0)
    });
    if hw != 0 && IsWindow(hw as HWND) != 0 {
        DestroyWindow(hw as HWND);
    }
    schedule_save();
    post_reload_desktop();
}

pub fn pick_folder(owner: HWND) -> Option<PathBuf> {
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS).ok()?;
        if dlg.Show(Some(WHWND(owner as _))).is_err() {
            return None;
        }
        let item = dlg.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const c_void));
        s.map(PathBuf::from)
    }
}

pub unsafe fn one_click_organize(h: HWND) {
    let (user_dir, cached_rows) = RT.with_borrow(|rt| (rt.user_desktop.clone(), rt.desktop_rows.clone()));
    let all_rows = if !cached_rows.is_empty() {
        cached_rows
    } else {
        crate::rows_of(&user_dir).unwrap_or_default()
    };

    let mut buckets: HashMap<RuleCat, Vec<String>> = HashMap::new();
    for r in &all_rows {
        if let Some(cat) = rules::classify_row(&r.name, r.dir) {
            buckets.entry(cat).or_default().push(r.name.clone());
        }
    }

    let ordered_cats: Vec<(RuleCat, Vec<String>)> = ALL_CATS
        .iter()
        .filter_map(|&cat| buckets.remove(&cat).filter(|v| !v.is_empty()).map(|v| (cat, v)))
        .collect();
    if ordered_cats.is_empty() {
        return;
    }

    // Leave the previous undo snapshot alone when there is nothing to organize.
    let fences_conf = RT.with_borrow(|rt| model::serialize(&rt.store));
    if let Err(err) = model::save_snapshot(&crate::desk::pos_file(), &model::snapshot_path(), &fences_conf) {
        let msg = t!("Не удалось сохранить макет рабочего стола", "Could not back up the desktop layout",
            ja: "デスクトップ配置を保存できませんでした", pt: "Não foi possível salvar o layout da área de trabalho",
            zh: "无法备份桌面布局，已取消整理");
        crate::warn(h, &format!("{msg}\n{err}"));
        return;
    }

    let (l, r) = crate::desk_sides();
    let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    let work_w = (sw - l - r).max(640);
    let work_h = (sh - crate::desk_top() - crate::desk_bottom()).max(400);
    let counts: Vec<(RuleCat, usize)> = ordered_cats.iter().map(|(c, v)| (*c, v.len())).collect();
    let rects = rules::layout_auto_organize(&counts, work_w, work_h, window::dpi_scale_factor_pub());

    RT.with_borrow_mut(|rt| {
        // Keep existing folder portals; replace virtual fences cleanly.
        rt.store.fences.retain(|f| f.is_portal());
        for ((cat, items), (_, x, y, w, bh)) in ordered_cats.into_iter().zip(rects.into_iter()) {
            let id = rt.store.alloc_id();
            let mut f = Fence::new_virtual(id, cat.label().to_string(), x, y, w, bh);
            f.rules = vec![cat];
            f.items = items;
            rt.store.fences.push(f);
        }
        model::save_store(&rt.store);
    });
    sync_windows();
    crate::reload(h);
}

pub unsafe fn restore_organize_snapshot(h: HWND) {
    let Some((icons_txt, fences_conf)) = model::load_snapshot() else {
        return;
    };
    let pos_path = crate::desk::pos_file();
    if icons_txt.is_empty() {
        let _ = fs::remove_file(&pos_path);
    } else {
        let _ = model::atomic_write(&pos_path, &icons_txt);
    }
    let store = model::parse(&fences_conf);
    RT.with_borrow_mut(|rt| {
        rt.store = store;
        model::save_store(&rt.store);
    });
    sync_windows();
    crate::reload(h);
}

pub unsafe fn create_new_virtual_fence(h: HWND) {
    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    let (vx, vy, ..) = crate::virt();
    let (ox, oy) = crate::desk::origin();
    let x = (pt.x - vx - ox).max(16);
    let y = (pt.y - vy - oy).max(16);
    let title = t!("Новая группа", "New group", ja: "新しいグループ", pt: "Novo grupo", zh: "新建分区").to_string();
    let id = RT.with_borrow_mut(|rt| {
        let id = rt.store.alloc_id();
        let f = Fence::new_virtual(id, title, x, y, crate::ui::sc(320), crate::ui::sc(220));
        rt.store.fences.push(f);
        model::save_store(&rt.store);
        id
    });
    sync_windows();
    let _ = (h, id);
}

pub unsafe fn create_new_portal_fence(h: HWND) {
    let Some(dir) = pick_folder(h) else {
        return;
    };
    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    let (vx, vy, ..) = crate::virt();
    let (ox, oy) = crate::desk::origin();
    let x = (pt.x - vx - ox).max(16);
    let y = (pt.y - vy - oy).max(16);
    let title = dir
        .file_name()
        .map_or_else(|| dir.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
    let id = RT.with_borrow_mut(|rt| {
        let id = rt.store.alloc_id();
        let f = Fence::new_portal(id, title, dir.clone(), x, y, crate::ui::sc(360), crate::ui::sc(260));
        rt.store.fences.push(f);
        model::save_store(&rt.store);
        id
    });
    start_portal_watcher(id, dir);
    sync_windows();
}

pub unsafe fn append_desktop_menu(m: HMENU) {
    let opts = RT.with_borrow(|rt| rt.store.opts);
    let sub = CreatePopupMenu();
    crate::menu::item(sub, 100, "\u{E80A}", t!("Упорядочить по группам (в один клик)", "One-click organize desktop", ja: "ワンクリック デスクトップ整理", pt: "Organizar área de trabalho (1 clique)", zh: "一键整理桌面"), false);
    if model::has_snapshot() {
        crate::menu::item(sub, 101, "\u{E7A7}", t!("Восстановить до автоупорядочивания", "Restore pre-organize layout", ja: "整理前のレイアウトに戻す", pt: "Restaurar layout anterior", zh: "恢复整理前布局"), false);
    }
    crate::menu::sep(sub);
    crate::menu::item(sub, 102, "\u{E710}", t!("Создать новую группу", "New desktop box", ja: "新しいグループを作成", pt: "Nova caixa de área de trabalho", zh: "新建分区盒子"), false);
    crate::menu::item(sub, 103, "\u{E838}", t!("Создать портал папки...", "New folder portal...", ja: "フォルダー ポータルを作成...", pt: "Novo portal de pasta...", zh: "新建文件夹映射..."), false);
    crate::menu::sep(sub);
    crate::menu::item(sub, 104, "\u{E71C}", t!("Автоматически сортировать новые файлы", "Auto-classify new desktop files", ja: "新しいファイルを自動分類", pt: "Auto-classificar novos arquivos", zh: "自动分类新增桌面文件"), opts.auto_classify);
    crate::menu::item(sub, 105, "\u{E7B3}", t!("Двойной клик по пустому месту скрывает всё", "Double-click empty space to hide all", ja: "空白をダブルクリックして非表示", pt: "Duplo clique oculta tudo", zh: "双击桌面空白处隐藏/显示"), winrust_common::style::desk_dblclick_hide());
    crate::menu::item(sub, 106, "\u{E72E}", t!("Закрепить все группы", "Lock all boxes", ja: "すべてのグループを固定", pt: "Travar todas as caixas", zh: "锁定所有盒子"), opts.locked_all);
    crate::menu::item(sub, 109, "\u{E81E}", t!("Прилипание к краям и группам", "Snap to edges and boxes", ja: "端とグループにスナップ", pt: "Alinhar às bordas", zh: "拖动时吸附边缘与盒子"), opts.snap_enabled);
    crate::menu::item(sub, 110, "\u{E70E}", t!("Раскрывать свёрнутые при наведении", "Hover to expand rolled boxes", ja: "ホバーで折りたたみを展開", pt: "Expandir ao passar o mouse", zh: "卷起后悬停自动展开"), opts.roll_hover);
    crate::menu::sep(sub);
    crate::menu::item(sub, 107, "\u{E70D}", t!("Свернуть все группы", "Roll up all boxes", ja: "すべて折りたたむ", pt: "Recolher todas as caixas", zh: "全部折叠"), false);
    crate::menu::item(sub, 108, "\u{E70E}", t!("Развернуть все группы", "Expand all boxes", ja: "すべて展開", pt: "Expandir todas as caixas", zh: "全部展开"), false);
    crate::menu::sep(sub);
    crate::menu::item(sub, 111, "\u{E8FD}", t!("Переключить все на список", "Switch all to List view", ja: "すべて一覧表示に切替", pt: "Mudar tudo para Lista", zh: "全部切换为列表视图"), false);
    crate::menu::item(sub, 112, "\u{E80A}", t!("Переключить все на значки", "Switch all to Icon view", ja: "すべてアイコン表示に切替", pt: "Mudar tudo para Ícones", zh: "全部切换为图标视图"), false);
    crate::menu::submenu(m, "\u{F0E2}", t!("Организация рабочего стола", "Desktop organizer", ja: "デスクトップ整理", pt: "Organizar área de trabalho", zh: "桌面整理"), sub);
}

pub unsafe fn on_desktop_menu(h: HWND, id: i32) -> bool {
    match id {
        100 => one_click_organize(h),
        101 => restore_organize_snapshot(h),
        102 => create_new_virtual_fence(h),
        103 => create_new_portal_fence(h),
        104 => {
            RT.with_borrow_mut(|rt| {
                rt.store.opts.auto_classify = !rt.store.opts.auto_classify;
                model::save_store(&rt.store);
            });
            crate::reload(h);
        }
        105 => {
            let next = !winrust_common::style::desk_dblclick_hide();
            winrust_common::style::set_desk_dblclick_hide(next);
            RT.with_borrow_mut(|rt| {
                rt.store.opts.double_click_hide = next;
                model::save_store(&rt.store);
            });
        }
        106 => {
            RT.with_borrow_mut(|rt| {
                rt.store.opts.locked_all = !rt.store.opts.locked_all;
                model::save_store(&rt.store);
            });
            sync_windows();
        }
        107 | 108 => {
            let roll = id == 107;
            RT.with_borrow_mut(|rt| {
                for f in &mut rt.store.fences {
                    f.rolled = roll;
                }
                model::save_store(&rt.store);
            });
            sync_windows();
        }
        109 => RT.with_borrow_mut(|rt| {
            rt.store.opts.snap_enabled = !rt.store.opts.snap_enabled;
            model::save_store(&rt.store);
        }),
        110 => RT.with_borrow_mut(|rt| {
            rt.store.opts.roll_hover = !rt.store.opts.roll_hover;
            model::save_store(&rt.store);
        }),
        111 | 112 => {
            let mode = if id == 111 { model::ViewMode::List } else { model::ViewMode::Icons };
            RT.with_borrow_mut(|rt| {
                for f in &mut rt.store.fences {
                    f.view = mode;
                }
                model::save_store(&rt.store);
            });
            sync_windows();
        }
        _ => return false,
    }
    true
}

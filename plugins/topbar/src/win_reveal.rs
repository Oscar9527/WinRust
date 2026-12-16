//! Observe a lone Windows key without consuming it or replacing system shortcuts.
use super::*;

#[derive(Default)]
struct Chord {
    held: u16,
    alone: bool,
}

impl Chord {
    fn event(&mut self, key: u16, down: bool, modified: bool) -> bool {
        if !matches!(key, VK_LWIN | VK_RWIN) {
            if down {
                self.alone = false;
            }
            return false;
        }
        if down {
            if self.held == 0 {
                self.held = key;
                self.alone = !modified;
            } else if self.held != key {
                self.alone = false;
            }
            return false;
        }
        if self.held != key {
            return false;
        }
        self.held = 0;
        std::mem::take(&mut self.alone)
    }
}

thread_local! {
    static CHORD: Cell<Chord> = const { Cell::new(Chord { held: 0, alone: false }) };
    static UNTIL: Cell<u64> = const { Cell::new(0) };
    static SLIDE: Cell<Option<(HWND, u64)>> = const { Cell::new(None) };
    static START: Cell<bool> = const { Cell::new(false) };
    static COMPACT: Cell<bool> = const { Cell::new(false) };
    static HEIGHT: Cell<i32> = const { Cell::new(i32::MAX) };
}

pub(super) fn height_cap() -> i32 { HEIGHT.get() }

fn available_height(bottom: i32, menu_bottom: i32, gap: i32, margin: i32, minimum: i32) -> i32 {
    (bottom - menu_bottom - gap - margin).max(minimum)
}

pub(super) fn compact() -> bool {
    COMPACT.get()
}

// Clear animation and stale hit regions immediately, even if the bar fits.
unsafe fn set_compact(bar: HWND, value: bool) {
    if COMPACT.replace(value) == value { return; }
    MAG_P.set(0.0);
    MAG_T.set(0.0);
    LAST_WAVE.set(None);
    BOUNCE.set((i32::MIN, 0));
    if bar.is_null() { return; }
    if value {
        hide_tip(bar);
        thumbs::hide_preview();
    }
    InvalidateRect(bar, null(), 0);
}

pub(super) unsafe extern "system" fn observe(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == 0 {
        let key = (*(lp as *const KBDLLHOOKSTRUCT)).vkCode as u16;
        let down = matches!(wp as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        if down { click_guard::new_action(); }
        let modified = down
            && matches!(key, VK_LWIN | VK_RWIN)
            && [VK_CONTROL, VK_SHIFT, VK_MENU]
                .iter()
                .any(|&k| GetAsyncKeyState(k as i32) < 0);
        let mut state = CHORD.take();
        let reveal = state.event(key, down, modified);
        CHORD.set(state);
        if reveal {
            PostMessageW(BAR.load(Relaxed) as HWND, WIN_START, 0, 0);
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

fn is_start(path: &str) -> bool {
    matches!(
        path.rsplit('\\').next(),
        Some("startmenuexperiencehost.exe" | "searchhost.exe" | "searchapp.exe")
    )
}

pub(super) const SLIDE_TIMER: usize = 41;
pub(super) const MENU_TIMER: usize = 42;
thread_local! {
    static MENU: Cell<Option<(DragButton, u64, Option<click_guard::Guard>)>> = const { Cell::new(None) };
}

// Start lives above ordinary topmost windows and can reclaim focus while
// closing. Dismiss it first, then resolve the original app after the transition.
pub(super) unsafe fn defer_menu(bar: HWND, index: i32) -> bool {
    let Some(key) = button_key(index) else { return false };
    if !panel_foreground() { return false; }
    app_click::cancel();
    keys(&[VK_ESCAPE]);
    if SetTimer(bar, MENU_TIMER, 20, None) == 0 { return false; }
    MENU.set(Some((key, now_ms(), click_guard::Guard::begin())));
    true
}

pub(super) unsafe fn finish_menu(bar: HWND) {
    let Some((key, start, guard)) = MENU.take() else { KillTimer(bar, MENU_TIMER); return };
    let elapsed = now_ms().saturating_sub(start);
    if elapsed > 600 || guard.is_some_and(|g| !g.unchanged()) {
        KillTimer(bar, MENU_TIMER);
        return;
    }
    if elapsed < 140 || panel_foreground() {
        MENU.set(Some((key, start, guard)));
        return;
    }
    KillTimer(bar, MENU_TIMER);
    if let Some(i) = pressed_index(&key) {
        hide_tip(bar);
        thumbs::hide_preview();
        app_menu(bar, i);
    }
}

pub(super) unsafe fn panel_foreground() -> bool {
    let fg = GetForegroundWindow();
    !fg.is_null() && is_start(&exe_of(fg))
}

fn centered(area: RECT, w: i32, h: i32, lift: i32, elapsed: u64) -> Option<(i32, i32)> {
    let dx = area.right - area.left - w;
    let dy = area.bottom - area.top - h;
    if w <= 0 || h <= 0 || dx < 0 || dy < 0 || (dx == 0 && dy == 0) {
        return None;
    }
    let remaining = 1.0 - (elapsed.min(180) as f32 / 180.0);
    let offset = (lift.min(dy / 2) as f32 * remaining.powi(3)).round() as i32;
    Some((area.left + dx / 2, area.top + dy / 2 + offset))
}

// Windows 10 can focus an empty SearchApp window while Start is a clipped
// region of a monitor-sized CoreWindow. Use the region in window coordinates.
unsafe fn panel_bounds(hw: HWND) -> Option<RECT> {
    let mut r: RECT = zeroed();
    if IsWindowVisible(hw) == 0 || GetWindowRect(hw, &mut r) == 0 { return None; }
    let mut clip: RECT = zeroed();
    match GetWindowRgnBox(hw, &mut clip) {
        1 => return None, // NULLREGION
        2 | 3 => {
            clip.left += r.left;
            clip.right += r.left;
            clip.top += r.top;
            clip.bottom += r.top;
            r = clip;
        }
        _ => {}
    }
    (r.right - r.left >= sc(280) && r.bottom - r.top >= sc(200)).then_some(r)
}

unsafe fn visible_panel(fg: HWND) -> Option<(HWND, RECT)> {
    if let Some(r) = panel_bounds(fg) { return Some((fg, r)); }
    let class = wide("Windows.UI.Core.CoreWindow");
    let mut w = null_mut();
    for _ in 0..64 {
        w = FindWindowExW(null_mut(), w, class.as_ptr(), null());
        if w.is_null() { break; }
        if exe_of(w).ends_with("\\startmenuexperiencehost.exe") {
            if let Some(r) = panel_bounds(w) { return Some((w, r)); }
        }
    }
    None
}

// Reposition only during opening. Preserve native size, activation and Z order.
pub(super) unsafe fn slide(bar: HWND) {
    let Some((fg, start)) = SLIDE.get() else { return };
    let ms = now_ms().saturating_sub(start);
    let valid = GetForegroundWindow() == fg && panel_foreground();
    if valid {
        if let Some((panel, r)) = visible_panel(fg) {
            let mut mi: MONITORINFO = zeroed();
            mi.cbSize = size_of::<MONITORINFO>() as u32;
            let mut outer: RECT = zeroed();
            if GetMonitorInfoW(MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST), &mut mi) != 0
                && GetWindowRect(panel, &mut outer) != 0 {
                if let Some((x, y)) = centered(mi.rcMonitor, r.right - r.left, r.bottom - r.top, sc(26), ms) {
                    if (r.left, r.top) != (x, y) {
                        SetWindowPos(panel, null_mut(), outer.left + x - r.left, outer.top + y - r.top, 0, 0,
                            SWP_ASYNCWINDOWPOS | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
                    }
                }
            }
        }
    }
    if !valid || ms >= 240 {
        KillTimer(bar, SLIDE_TIMER);
        SLIDE.set(None);
    }
}

pub(super) unsafe fn pressed(bar: HWND) {
    // The native menu may take a few frames to appear, or be disabled entirely.
    if !START.get() && (FULLSCREEN.load(Relaxed) || DESK_HIDE.load(Relaxed) || BAR_P.get() < 1.0) {
        UNTIL.set(now_ms() + 3000);
    }
    fs_update(bar);
}

pub(super) unsafe fn active(bar: HWND) -> bool {
    if LEGACY_TASKBAR {
        return false;
    }
    let fg = GetForegroundWindow();
    let menu = !fg.is_null() && is_start(&exe_of(fg));
    let previous = START.replace(menu);
    if menu && !previous && !bar.is_null() {
        SLIDE.set(Some((fg, now_ms())));
        if SetTimer(bar, SLIDE_TIMER, 15, None) != 0 {
            slide(bar);
        } else {
            SLIDE.set(None);
        }
    }
    if previous && !menu {
        UNTIL.set(0);
    }
    let reveal = menu || now_ms() < UNTIL.get();
    let bounds = if menu { visible_panel(fg).map(|(_, r)| r) } else { None };
    let cap = if menu && glass_magnify() && !at_top() && !vert() {
        let (left, _, right, bottom) = usable_screen();
        let r = bounds.unwrap_or_else(|| frame(fg));
        if r.right > left && r.left < right {
            available_height(bottom, r.bottom, dock_gap(), sc(2), sc(32))
        } else { i32::MAX }
    } else { i32::MAX };
    let changed = HEIGHT.replace(cap) != cap;
    // Keep the wave when there is space above the Dock for its full overhang.
    let clear = menu && !vert() && !at_top()
        && bounds.is_some_and(|r| usable_screen().3 - r.bottom - dock_gap() >= sc(108));
    set_compact(bar, reveal && !clear);
    if changed && !bar.is_null() { sync_dock_size(bar); }
    reveal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_panel_rises_to_center_on_its_own_monitor() {
        let area = RECT { left: -1920, top: 0, right: 0, bottom: 1080 };
        assert_eq!(centered(area, 640, 724, 26, 0), Some((-1280, 204)));
        assert_eq!(centered(area, 640, 724, 26, 180), Some((-1280, 178)));
        assert_eq!(centered(area, 640, 1070, 26, 0), Some((-1280, 10)));
        assert_eq!(centered(area, 640, 1100, 26, 0), None);
        assert_eq!(centered(area, 1920, 1080, 26, 0), None);
    }

    #[test]
    fn panel_clearance_limits_only_the_height_that_would_overlap() {
        assert_eq!(48.min(available_height(1080, 1042, 2, 2, 32)), 34);
        assert_eq!(48.min(available_height(945, 885, 2, 2, 32)), 48);
        assert_eq!(available_height(1080, 1080, 2, 2, 32), 32);
        assert_eq!(available_height(1620, 1563, 3, 3, 48), 51);
    }

    #[test]
    fn opening_start_clears_animation_and_hit_regions_but_preserves_hover() {
        unsafe {
            MAG_ON.set(true);
            MAG_P.set(1.0);
            BOUNCE.set((3, now_ms()));
            LAST_WAVE.set(Some((20.0, 20.0, vec![(3, 40.0, 110.0)])));
            set_compact(null_mut(), true);
            assert!(LAST_WAVE.take().is_none());
            assert_eq!(step_magnify().1, 0.0);
            assert_eq!(bounce_offset(3), 0);
            assert!(MAG_ON.get());
            assert_eq!(BOUNCE.get().0, i32::MIN);
            set_compact(null_mut(), false);
            assert!(!compact());
            assert!(MAG_ON.get());
            MAG_ON.set(false);
        }
    }

    #[test]
    fn only_a_lone_release_reveals_the_dock() {
        let mut c = Chord::default();
        for key in [VK_LWIN, VK_RWIN] {
            assert!(!c.event(key, true, false));
            assert!(c.event(key, false, false));
            assert!(!c.event(key, false, false));
            assert!(!c.event(key, true, true));
            assert!(!c.event(key, false, false));
            assert!(!c.event(key, true, false));
            assert!(!c.event(b'D' as u16, true, false));
            assert!(!c.event(key, true, false));
            assert!(!c.event(key, false, false));
        }
    }

    #[test]
    fn native_start_and_search_override_fullscreen_but_games_do_not() {
        assert!(is_start(
            r"c:\windows\systemapps\startmenuexperiencehost.exe"
        ));
        assert!(is_start(r"c:\windows\systemapps\searchhost.exe"));
        assert!(!is_start(r"c:\game\mysearchhost.exe"));
    }
}

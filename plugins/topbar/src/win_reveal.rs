//! Observe the native Windows Start menu without consuming keyboard input.
use super::*;

thread_local! {
    static START: Cell<HWND> = const { Cell::new(null_mut()) };
    static HEIGHT: Cell<i32> = const { Cell::new(i32::MAX) };
}

pub(super) fn height_cap() -> i32 {
    HEIGHT.get()
}

fn available_height(bottom: i32, menu_bottom: i32, gap: i32, margin: i32, minimum: i32) -> i32 {
    (bottom - menu_bottom - gap - margin).max(minimum)
}

fn is_start(path: &str) -> bool {
    matches!(
        path.rsplit('\\').next(),
        Some("startmenuexperiencehost.exe" | "searchhost.exe" | "searchapp.exe")
    )
}

pub(super) const MENU_TIMER: usize = 42;
thread_local! {
    static MENU: Cell<Option<(DragButton, u64, Option<click_guard::Guard>)>> = const { Cell::new(None) };
}

// Start lives above ordinary topmost windows and can reclaim focus while
// closing. Dismiss it first, then resolve the original app after the transition.
pub(super) unsafe fn defer_menu(bar: HWND, index: i32) -> bool {
    let Some(key) = button_key(index) else {
        return false;
    };
    if !panel_foreground() {
        return false;
    }
    app_click::cancel();
    keys(&[VK_ESCAPE]);
    if SetTimer(bar, MENU_TIMER, 20, None) == 0 {
        return false;
    }
    MENU.set(Some((key, now_ms(), click_guard::Guard::begin())));
    true
}

pub(super) unsafe fn finish_menu(bar: HWND) {
    let Some((key, start, guard)) = MENU.take() else {
        KillTimer(bar, MENU_TIMER);
        return;
    };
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

// Windows 10 can focus an empty SearchApp window while Start is a clipped
// region of a monitor-sized CoreWindow. Use the region in window coordinates.
unsafe fn panel_bounds(hw: HWND) -> Option<RECT> {
    let mut r: RECT = zeroed();
    if IsWindowVisible(hw) == 0 || GetWindowRect(hw, &mut r) == 0 {
        return None;
    }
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
    if let Some(r) = panel_bounds(fg) {
        return Some((fg, r));
    }
    let class = wide("Windows.UI.Core.CoreWindow");
    let mut w = null_mut();
    for _ in 0..64 {
        w = FindWindowExW(null_mut(), w, class.as_ptr(), null());
        if w.is_null() {
            break;
        }
        if exe_of(w).ends_with("\\startmenuexperiencehost.exe") {
            if let Some(r) = panel_bounds(w) {
                return Some((w, r));
            }
        }
    }
    None
}

// Start and Search own their geometry, animation and input. Never reposition
// a shell host, including a monitor-sized host with a clipped content region.
pub(super) unsafe fn active(bar: HWND) -> bool {
    if LEGACY_TASKBAR {
        return false;
    }
    let fg = GetForegroundWindow();
    let panel = if !fg.is_null() && is_start(&exe_of(fg)) {
        fg
    } else {
        null_mut()
    };
    observe_panel(bar, panel)
}

pub(super) unsafe fn observe_panel(bar: HWND, fg: HWND) -> bool {
    let menu = !fg.is_null();
    if START.replace(fg).is_null() && menu && !bar.is_null() {
        // Cancel any pending activation from before the menu opened. An old
        // hover timer must not raise a preview on top of the shell either.
        app_click::cancel();
        hide_tip(bar);
        thumbs::hide_preview();
    }
    let cap = if menu && glass_magnify() && !at_top() && !vert() {
        let (left, _, right, bottom) = usable_screen();
        let r = visible_panel(fg)
            .map(|(_, r)| r)
            .unwrap_or_else(|| frame(fg));
        if r.right > left && r.left < right {
            available_height(bottom, r.bottom, dock_gap(), sc(2), sc(32))
        } else {
            i32::MAX
        }
    } else {
        i32::MAX
    };
    let changed = HEIGHT.replace(cap) != cap;
    if changed && !bar.is_null() {
        sync_dock_size(bar);
    }
    menu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_clearance_limits_only_the_height_that_would_overlap() {
        assert_eq!(48.min(available_height(1080, 1042, 2, 2, 32)), 34);
        assert_eq!(48.min(available_height(945, 885, 2, 2, 32)), 48);
        assert_eq!(available_height(1080, 1080, 2, 2, 32), 32);
        assert_eq!(available_height(1620, 1563, 3, 3, 48), 51);
    }

    #[test]
    fn revealing_start_keeps_existing_wave_and_bounce() {
        unsafe {
            MAG_ON.set(true);
            MAG_P.set(1.0);
            BOUNCE.set((3, now_ms()));
            LAST_WAVE.set(Some((20.0, 20.0, vec![(3, 40.0, 110.0)])));
            assert!(observe_panel(null_mut(), GetDesktopWindow()));
            assert!(!observe_panel(null_mut(), null_mut()));
            assert!(LAST_WAVE.take().is_some());
            assert_eq!(MAG_P.get(), 1.0);
            assert_eq!(BOUNCE.get().0, 3);
            MAG_ON.set(false);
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

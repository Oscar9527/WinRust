//! Observe the native Windows Start menu without consuming keyboard input.
use super::*;

thread_local! {
    static PREVIOUS_APP: Cell<HWND> = const { Cell::new(null_mut()) };
    static SAMPLE: Cell<Option<(HWND, u64)>> = const { Cell::new(None) };
    static START: Cell<HWND> = const { Cell::new(null_mut()) };
    static MOVED: RefCell<Vec<Placement>> = const { RefCell::new(Vec::new()) };
    static POSITION: Cell<Option<(HWND, u64)>> = const { Cell::new(None) };
    static GRACE_UNTIL: Cell<u64> = const { Cell::new(0) };
    static HEIGHT: Cell<i32> = const { Cell::new(i32::MAX) };
}

pub(super) fn height_cap() -> i32 {
    HEIGHT.get()
}

fn shell_busy(active: bool, now: u64, until: u64, mouse_down: bool) -> bool {
    active || now < until || mouse_down
}

pub(super) unsafe fn defer_taskbar_hide() -> bool {
    shell_busy(
        !START.get().is_null() || panel_foreground(),
        now_ms(),
        GRACE_UNTIL.get(),
        GetAsyncKeyState(VK_LBUTTON as i32) < 0 || GetAsyncKeyState(VK_RBUTTON as i32) < 0,
    )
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

pub(super) const RESTORE_TIMER: usize = 43;
struct Placement {
    hwnd: HWND,
    pid: u32,
    original: (i32, i32),
    last: (i32, i32),
}

const MOVE_FLAGS: u32 =
    SWP_ASYNCWINDOWPOS | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;

unsafe fn move_panel(panel: HWND, origin: (i32, i32), pos: (i32, i32)) {
    let mut pid = 0;
    GetWindowThreadProcessId(panel, &mut pid);
    if pid == 0 || SetWindowPos(panel, null_mut(), pos.0, pos.1, 0, 0, MOVE_FLAGS) == 0 {
        click_status::event("shell-position-refused");
        return;
    }
    click_status::event("shell-position-requested");
    MOVED.with_borrow_mut(|panels| {
        if let Some(p) = panels.iter_mut().find(|p| p.hwnd == panel && p.pid == pid) {
            p.last = pos;
        } else {
            panels.push(Placement {
                hwnd: panel,
                pid,
                original: origin,
                last: pos,
            });
        }
    });
}

// The shell can reuse a hidden CoreWindow. Put it back after its exit transition,
// but never undo a move made by Windows or target a replacement process.
pub(super) unsafe fn restore(bar: HWND, exiting: bool) {
    KillTimer(bar, RESTORE_TIMER);
    if !exiting && panel_foreground() {
        return;
    }
    for p in MOVED.take() {
        let mut r: RECT = zeroed();
        let mut pid = 0;
        GetWindowThreadProcessId(p.hwnd, &mut pid);
        if pid == p.pid
            && GetWindowRect(p.hwnd, &mut r) != 0
            && (r.left, r.top) == p.last
            && is_start(&exe_of(p.hwnd))
        {
            SetWindowPos(
                p.hwnd,
                null_mut(),
                p.original.0,
                p.original.1,
                0,
                0,
                MOVE_FLAGS,
            );
        }
    }
}

pub(super) const SAMPLE_TIMER: usize = 53;

// A foreground sample is not proof that an application launched. Never
// activate or relaunch anything based on it. No handles leave the process.
pub(super) unsafe fn sample(bar: HWND) {
    let Some((before, due)) = SAMPLE.get() else {
        KillTimer(bar, SAMPLE_TIMER);
        return;
    };
    if now_ms() < due {
        return;
    }
    KillTimer(bar, SAMPLE_TIMER);
    SAMPLE.set(None);
    let fg = GetForegroundWindow();
    let mut pid = 0;
    GetWindowThreadProcessId(fg, &mut pid);
    click_status::event(if fg.is_null() {
        "shell-after-none"
    } else if pid == std::process::id() {
        "shell-after-dock"
    } else if is_start(&exe_of(fg)) {
        "shell-after-panel"
    } else if before.is_null() {
        "shell-after-unknown"
    } else if before == fg {
        "shell-after-same"
    } else {
        "shell-after-changed"
    });
}

pub(super) const POSITION_TIMER: usize = 41;

fn centered(area: RECT, w: i32, h: i32) -> Option<(i32, i32)> {
    let dx = area.right - area.left - w;
    let dy = area.bottom - area.top - h;
    if w <= 0 || h <= 0 || dx < 0 || dy < 0 || (dx == 0 && dy == 0) {
        return None;
    }
    Some((area.left + dx / 2, area.top + dy / 2))
}

// One placement per opening. Windows owns the transition. Never animate
// a foreign window or move it under an in-progress pointer gesture.
pub(super) unsafe fn position(bar: HWND) {
    KillTimer(bar, POSITION_TIMER);
    let Some((fg, started)) = POSITION.take() else {
        return;
    };
    if GetForegroundWindow() != fg
        || !panel_foreground()
        || opt(Opt::SystemStartPosition) != 0
        || now_ms().saturating_sub(started) > 240
        || GetAsyncKeyState(VK_LBUTTON as i32) < 0
        || GetAsyncKeyState(VK_RBUTTON as i32) < 0
    {
        return;
    }
    let Some((panel, r)) = visible_panel(fg) else {
        if SetTimer(bar, POSITION_TIMER, 20, None) != 0 {
            POSITION.set(Some((fg, started)));
        }
        return;
    };
    if !exe_of(panel).ends_with(r"\startmenuexperiencehost.exe") {
        return;
    }
    let mut mi = MONITORINFO::default();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    let mut outer = RECT::default();
    if GetMonitorInfoW(MonitorFromWindow(panel, MONITOR_DEFAULTTONEAREST), &mut mi) == 0
        || GetWindowRect(panel, &mut outer) == 0
    {
        return;
    }
    let Some((x, y)) = centered(mi.rcMonitor, r.right - r.left, r.bottom - r.top) else {
        return;
    };
    if (x, y) != (r.left, r.top)
        && GetForegroundWindow() == fg
        && GetAsyncKeyState(VK_LBUTTON as i32) >= 0
        && GetAsyncKeyState(VK_RBUTTON as i32) >= 0
    {
        move_panel(
            panel,
            (outer.left, outer.top),
            (outer.left + x - r.left, outer.top + y - r.top),
        );
    }
}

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
    let previous = START.get();
    if !bar.is_null() && panel != previous {
        KillTimer(bar, SAMPLE_TIMER);
        SAMPLE.set(None);
        if panel.is_null() && SetTimer(bar, SAMPLE_TIMER, 1500, None) != 0 {
            SAMPLE.set(Some((PREVIOUS_APP.get(), now_ms() + 1500)));
        }
    }
    if panel.is_null() && !fg.is_null() {
        PREVIOUS_APP.set(fg);
    }
    let open = observe_panel(bar, panel);
    if !bar.is_null() && previous != panel {
        KillTimer(bar, POSITION_TIMER);
        POSITION.set(None);
        if open {
            KillTimer(bar, RESTORE_TIMER);
            if opt(Opt::SystemStartPosition) == 0 && SetTimer(bar, POSITION_TIMER, 35, None) != 0 {
                POSITION.set(Some((panel, now_ms())));
            }
        } else if MOVED.with_borrow(|v| !v.is_empty()) {
            SetTimer(bar, RESTORE_TIMER, 650, None);
        }
    }
    open
}

pub(super) unsafe fn observe_panel(bar: HWND, fg: HWND) -> bool {
    let menu = !fg.is_null();
    let previous = START.replace(fg);
    if !previous.is_null() && !menu {
        GRACE_UNTIL.set(now_ms() + 600);
        click_status::event("shell-panel-dismissed");
    }
    if previous.is_null() && menu && !bar.is_null() {
        click_status::event("shell-panel-open");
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
    fn floating_start_centers_with_no_offset_even_on_negative_monitors() {
        let area = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        assert_eq!(centered(area, 640, 724), Some((-1280, 178)));
        assert_eq!(centered(area, 1920, 1080), None);
        assert_eq!(centered(area, 640, 1120), None);
    }

    #[test]
    fn do_not_hide_taskbar_during_shell_input_or_launch() {
        assert!(shell_busy(true, 1000, 0, false));
        assert!(shell_busy(false, 900, 1000, false));
        assert!(shell_busy(false, 1001, 1000, true));
        assert!(!shell_busy(false, 1001, 1000, false));
    }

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

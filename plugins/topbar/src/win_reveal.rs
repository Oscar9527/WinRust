//! Observe the native Windows Start menu without consuming keyboard input.
use super::*;

thread_local! {
    static PREVIOUS_APP: Cell<HWND> = const { Cell::new(null_mut()) };
    static SAMPLE: Cell<Option<(HWND, u64)>> = const { Cell::new(None) };
    static START: Cell<HWND> = const { Cell::new(null_mut()) };
    static MOVED: RefCell<Vec<Placement>> = const { RefCell::new(Vec::new()) };
    static POSITION: Cell<Option<(HWND, u64)>> = const { Cell::new(None) };
    static SEARCH_PENDING: Cell<u64> = const { Cell::new(0) };
    static GRACE_UNTIL: Cell<u64> = const { Cell::new(0) };
}

fn shell_busy(active: bool, now: u64, until: u64, mouse_down: bool) -> bool {
    active || now < until || mouse_down
}

pub(super) unsafe fn defer_taskbar_hide() -> bool {
    shell_busy(
        !START.get().is_null() || panel_foreground(),
        now_ms(),
        GRACE_UNTIL.get().max(SEARCH_PENDING.get()),
        GetAsyncKeyState(VK_LBUTTON as i32) < 0 || GetAsyncKeyState(VK_RBUTTON as i32) < 0,
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ShellPanel {
    Start,
    Search,
    LegacySearch,
}

fn kind(path: &str) -> Option<ShellPanel> {
    match path.rsplit('\\').next()? {
        "startmenuexperiencehost.exe" => Some(ShellPanel::Start),
        "searchhost.exe" => Some(ShellPanel::Search),
        "searchapp.exe" => Some(ShellPanel::LegacySearch),
        _ => None,
    }
}

fn is_start(path: &str) -> bool {
    kind(path).is_some()
}

// Windows 10 can focus an empty SearchApp before its clipped Start host.
// On Windows 11 SearchHost must never trigger a lookup of the departing Start.
fn can_center(host: Option<ShellPanel>, pending: bool) -> bool {
    !pending && matches!(host, Some(ShellPanel::Start | ShellPanel::LegacySearch))
}

// A SearchHost show/uncloak may precede its foreground event. Cancel any
// outstanding positioning immediately, even if Start still has focus.
pub(super) unsafe fn showing(bar: HWND, window: HWND) {
    let now = now_ms();
    if START.get() == window
        || (START.get().is_null() && now >= GRACE_UNTIL.get())
        || now < SEARCH_PENDING.get()
        || kind(&exe_of(window)) != Some(ShellPanel::Search)
        || panel_bounds(window).is_none()
    {
        return;
    }
    begin_search(bar, now);
}

unsafe fn begin_search(bar: HWND, now: u64) {
    SEARCH_PENDING.set(now + 1500);
    POSITION.set(None);
    KillTimer(bar, POSITION_TIMER);
    click_status::event("shell-search-show");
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
    if kind(&exe_of(fg)) != Some(ShellPanel::LegacySearch) {
        return None;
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
    if !exiting && defer_taskbar_hide() {
        if !panel_foreground() {
            SetTimer(bar, RESTORE_TIMER, 250, None);
        }
        return;
    }
    for p in MOVED.take() {
        let mut r: RECT = zeroed();
        let mut pid = 0;
        GetWindowThreadProcessId(p.hwnd, &mut pid);
        if pid == p.pid
            && GetWindowRect(p.hwnd, &mut r) != 0
            && (r.left, r.top) == p.last
            && kind(&exe_of(p.hwnd)) == Some(ShellPanel::Start)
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

fn centered(area: RECT, w: i32, h: i32, dock: Option<RECT>) -> Option<(i32, i32)> {
    let dx = area.right - area.left - w;
    let dy = area.bottom - area.top - h;
    if w <= 0 || h <= 0 || dx < 0 || dy < 0 || (dx == 0 && dy == 0) {
        return None;
    }
    let x = area.left + dx / 2;
    let mut y = area.top + dy / 2;
    // Keep the geometric center whenever it fits. On short screens adjust
    // Start once, within the monitor, without resizing either window.
    if let Some(dock) = dock.filter(|d| x < d.right && x + w > d.left) {
        let first_y = area.top + sc(6).min(dy / 2);
        y = y.min((dock.top - h).max(first_y));
    }
    Some((x, y))
}

// One placement per opening. Windows owns the transition. Never animate
// a foreign window or move it under an in-progress pointer gesture.
pub(super) unsafe fn position(bar: HWND) {
    KillTimer(bar, POSITION_TIMER);
    let Some((fg, started)) = POSITION.take() else {
        return;
    };
    if GetForegroundWindow() != fg
        || !can_center(kind(&exe_of(fg)), now_ms() < SEARCH_PENDING.get())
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
    if kind(&exe_of(panel)) != Some(ShellPanel::Start) {
        return;
    }
    let mut mi = MONITORINFO::default();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    let mut outer = RECT::default();
    let monitor = MonitorFromWindow(panel, MONITOR_DEFAULTTONEAREST);
    if GetMonitorInfoW(monitor, &mut mi) == 0 || GetWindowRect(panel, &mut outer) == 0 {
        return;
    }
    // Use the resting position, independent of the current slide/hover frame.
    // System positioning, Search, and the optional shell handoff bypass this.
    let dock = if glass_magnify()
        && !at_top()
        && !native_taskbar::handoff_enabled()
        && monitor == MonitorFromWindow(bar, MONITOR_DEFAULTTONEAREST)
    {
        let (left, width) = bar_x_w();
        let top = bar_top();
        let overhang = if opt(Opt::NoMagnify) == 0 {
            dock_pad().1
        } else {
            sc(8)
        };
        Some(RECT {
            left,
            right: left + width,
            top: top - overhang,
            bottom: top + bar_h(),
        })
    } else {
        None
    };
    let Some((x, y)) = centered(mi.rcMonitor, r.right - r.left, r.bottom - r.top, dock) else {
        return;
    };
    if (x, y) != (r.left, r.top)
        && GetForegroundWindow() == fg
        && now_ms() >= SEARCH_PENDING.get()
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
    let host = if fg.is_null() {
        None
    } else {
        kind(&exe_of(fg))
    };
    let panel = if host.is_some() { fg } else { null_mut() };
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
            if host == Some(ShellPanel::Search) {
                SEARCH_PENDING.set(0);
                click_status::event("shell-search-foreground");
            } else if host == Some(ShellPanel::Start) {
                click_status::event("shell-start-foreground");
            }
            if can_center(host, now_ms() < SEARCH_PENDING.get())
                && opt(Opt::SystemStartPosition) == 0
                && SetTimer(bar, POSITION_TIMER, 35, None) != 0
            {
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
        overflow::cancel_if_loading();
        // Cancel any pending activation from before the menu opened. An old
        // hover timer must not raise a preview on top of the shell either.
        app_click::cancel();
        hide_tip(bar);
        thumbs::hide_preview();
    }
    // During its opening transition the shell host can span the full
    // monitor. It is never a source of Dock or icon dimensions.
    menu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "isolated Start/Search transition with a real Windows message queue"]
    fn search_show_cancels_a_queued_start_move_before_foreground_changes() {
        unsafe {
            let bar = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                wide("Static").as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                10,
                10,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!bar.is_null());
            let now = now_ms();
            let before = GetForegroundWindow();
            POSITION.set(Some((bar, now)));
            assert_ne!(SetTimer(bar, POSITION_TIMER, 10, None), 0);
            begin_search(bar, now);
            assert!(POSITION.get().is_none());
            assert!(defer_taskbar_hide());
            // KillTimer does not withdraw an already posted WM_TIMER.
            position(bar);
            assert_eq!(GetForegroundWindow(), before);
            SEARCH_PENDING.set(0);
            DestroyWindow(bar);
        }
    }

    #[test]
    fn search_transition_never_repositions_the_outgoing_start_window() {
        let start = kind(r"c:\windows\startmenuexperiencehost.exe");
        let search = kind(r"c:\windows\searchhost.exe");
        assert!(can_center(start, false));
        assert!(!can_center(start, true));
        assert!(!can_center(search, true));
        assert!(!can_center(search, false));
        assert!(!can_center(None, false));
        assert!(can_center(kind(r"c:\windows\searchapp.exe"), false));
    }

    #[test]
    fn floating_start_centers_with_no_offset_even_on_negative_monitors() {
        let area = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        assert_eq!(centered(area, 640, 724, None), Some((-1280, 178)));
        assert_eq!(centered(area, 1920, 1080, None), None);
        assert_eq!(centered(area, 640, 1120, None), None);
    }

    #[test]
    fn do_not_hide_taskbar_during_shell_input_or_launch() {
        assert!(shell_busy(true, 1000, 0, false));
        assert!(shell_busy(false, 900, 1000, false));
        assert!(shell_busy(false, 1001, 1000, true));
        assert!(!shell_busy(false, 1001, 1000, false));
    }

    #[test]
    fn opening_and_closing_panels_keeps_the_configured_dock_rect() {
        // The host can initially span the entire screen before Windows finishes
        // the opening transition. Isolate the style cache and all file writes.
        const CHILD: &str = "WINRUST_REVEAL_TEST";
        if std::env::var_os(CHILD).is_none() {
            let root = std::env::temp_dir().join(format!(
                "winrust-reveal-{}-{}",
                std::process::id(),
                unsafe { now_ms() }
            ));
            std::fs::create_dir(&root).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("opening_and_closing_panels_keeps_the_configured_dock_rect")
                .env(CHILD, &root)
                .env("APPDATA", &root)
                .env("ProgramData", root.join("shared"))
                .env("WINRUST_STYLE", "glass")
                .status()
                .unwrap();
            std::fs::remove_dir_all(root).unwrap();
            assert!(status.success());
            return;
        }
        assert_eq!(std::env::var_os("APPDATA"), std::env::var_os(CHILD));
        assert!(glass_magnify() && !at_top());
        unsafe {
            let panel = GetDesktopWindow();
            assert!(!panel.is_null());
            for scale in [1.0, 1.25, 1.5, 2.0] {
                SCALE.set(scale);
                for (size, height) in [(1, 48), (0, 42), (2, 56)] {
                    i18n::style::set_bar_size(size);
                    let before = bar_win_rect();
                    for window in [panel, panel, null_mut(), panel, null_mut()] {
                        assert_eq!(observe_panel(null_mut(), window), !window.is_null());
                        assert_eq!(bar_h(), sc(height), "size={size}, scale={scale}");
                        assert_eq!(bar_win_rect(), before);
                    }
                }
            }
        }
    }

    #[test]
    fn only_centered_start_moves_for_clearance_on_short_screens() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1440,
            bottom: 900,
        };
        let dock = RECT {
            left: 120,
            top: 798,
            right: 1320,
            bottom: 898,
        };
        assert_eq!(centered(screen, 640, 724, None), Some((400, 88)));
        assert_eq!(centered(screen, 640, 724, Some(dock)), Some((400, 74)));
        assert_eq!(centered(screen, 640, 620, Some(dock)), Some((400, 140)));
        let away = RECT { left: 1060, ..dock };
        assert_eq!(centered(screen, 640, 724, Some(away)), Some((400, 88)));
        // Do not move tall menus beyond the top of their own monitor.
        assert_eq!(centered(screen, 640, 860, Some(dock)), Some((400, 6)));
        assert_eq!(centered(screen, 640, 900, Some(dock)), Some((400, 0)));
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

//! Observe external shell panels (Win+S, Ctrl+Esc, taskbar). Never reposition them.
use super::*;

mod clearance;
pub(super) use clearance::icon_space;

thread_local! {
    static PREVIOUS_APP: Cell<HWND> = const { Cell::new(null_mut()) };
    static SAMPLE: Cell<Option<(HWND, u64)>> = const { Cell::new(None) };
    static START: Cell<HWND> = const { Cell::new(null_mut()) };
    static SEARCH_PENDING: Cell<u64> = const { Cell::new(0) };
    static SEARCH_FOCUS: Cell<Option<u64>> = const { Cell::new(None) };
    static GRACE_UNTIL: Cell<u64> = const { Cell::new(0) };
}

fn shell_busy(active: bool, now: u64, until: u64, mouse_down: bool) -> bool {
    active || now < until || mouse_down
}

// The foreground can briefly be the desktop between the two shell hosts.
// Do not disturb the work area, recover Z-order or open a hover preview in
// this gap. This guard does not make either taskbar visible.
fn protected_until() -> u64 {
    GRACE_UNTIL.get().max(SEARCH_PENDING.get())
}

unsafe fn pointer_down() -> bool {
    GetAsyncKeyState(VK_LBUTTON as i32) < 0 || GetAsyncKeyState(VK_RBUTTON as i32) < 0
}

pub(super) unsafe fn protect_shell() -> bool {
    !START.get().is_null() || now_ms() < protected_until() || panel_foreground()
}

pub(super) unsafe fn search_busy() -> bool {
    shell_busy(
        SEARCH_FOCUS.get().is_some()
            || foreground_host(GetForegroundWindow()) == Some(ShellPanel::Search),
        now_ms(),
        protected_until(),
        pointer_down(),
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

#[cfg(test)]
pub(super) fn is_start(path: &str) -> bool {
    kind(path).is_some()
}

// Early SHOW/UNCLOAKED can be empty, monitor-sized or still clipped.
// Neither visibility nor final bounds are prerequisites for cancellation.
pub(super) unsafe fn showing(bar: HWND, window: HWND) {

    let now = now_ms();
    if START.get() == window
        || (START.get().is_null() && now >= GRACE_UNTIL.get())
        || now < SEARCH_PENDING.get()
        || kind(&exe_of(window)) != Some(ShellPanel::Search)
    {
        return;
    }
    begin_search(bar, now);
}

unsafe fn begin_search(bar: HWND, now: u64) {
    SEARCH_PENDING.set(now + 1500);
    // A pending click, flyout receiver or timer from the old foreground
    // must not outlive the switch to the search input.
    app_click::cancel();
    overflow::cancel_if_loading();
    hide_tip(bar);
    thumbs::hide_preview();
    click_status::event("shell-search-show");
}

fn track_search(host: Option<ShellPanel>, now: u64) {
    if host == Some(ShellPanel::Search) {
        SEARCH_PENDING.set(0);
        if SEARCH_FOCUS.get().is_none() {
            SEARCH_FOCUS.set(Some(now));
            click_status::event("shell-search-host-foreground");
        }
    } else if let Some(first) = SEARCH_FOCUS.take() {
        // A momentary return to Start must not schedule another move.
        SEARCH_PENDING.set(now + 600);
        if now.saturating_sub(first) < 1000 {
            click_status::event("shell-search-focus-lost-early");
        }
    }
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

pub(super) unsafe fn shell_visibility_changed(w: HWND) -> bool {
    let fg = GetForegroundWindow();
    if fg.is_null() {
        return false;
    }
    match kind(&exe_of(fg)) {
        Some(ShellPanel::LegacySearch | ShellPanel::Search) => {
            w == fg || kind(&exe_of(w)) == Some(ShellPanel::Start)
        }
        Some(_) => w == fg,
        None => false,
    }
}

pub(super) unsafe fn panel_foreground() -> bool {
    foreground_host(GetForegroundWindow()).is_some()
}

// A shell process may keep foreground ownership after its surface has been
// cloaked. On Windows 10 an empty SearchApp can instead own a *visible*
// Start region. Don't mistake a cached, dismissed host for a second opening.
unsafe fn foreground_host(fg: HWND) -> Option<ShellPanel> {
    if fg.is_null() {
        return None;
    }
    let host = kind(&exe_of(fg))?;
    match host {
        ShellPanel::LegacySearch => visible_panel(fg).map(|_| host),
        ShellPanel::Search if !displayed(fg) => separate_start(fg, None).map(|_| host),
        _ => displayed(fg).then_some(host),
    }
}

unsafe fn displayed(hw: HWND) -> bool {
    let mut cloaked = 0u32;
    IsWindowVisible(hw) != 0
        && (DwmGetWindowAttribute(hw, 14, (&mut cloaked as *mut u32).cast(), 4) != 0
            || cloaked == 0)
}

// Windows 10 can focus an empty SearchApp window while Start is a clipped
// region of a monitor-sized CoreWindow. Use the region in window coordinates.
unsafe fn panel_bounds(hw: HWND) -> Option<RECT> {
    let mut r: RECT = zeroed();
    if !displayed(hw) || GetWindowRect(hw, &mut r) == 0 {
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

// A nearly monitor-sized host (e.g. 1920x1079 on 1920x1080) is not
// evidence that Start is centered. Wait for the menu's actual clip.
unsafe fn menu_sized(w: HWND, r: RECT) -> bool {
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..zeroed()
    };
    if GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut mi) == 0 {
        return false;
    }
    let area = mi.rcMonitor;
    let dx = (area.right - area.left) - (r.right - r.left);
    let dy = (area.bottom - area.top) - (r.bottom - r.top);
    dx >= 0 && dy >= 0 && (dx > sc(8) || dy > sc(96))
}

fn intersects(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

// When Search has an actual overlapping surface, require positive evidence
// that the menu body is still in front. Never move a fading Start behind
// Win+S. No localized title, accessibility text or simulated input needed.
unsafe fn exposed_start(w: HWND, r: RECT, search: Option<RECT>) -> bool {
    let Some(search) = search else {
        return true;
    };
    if !intersects(search, r) {
        // A separate, visible search panel on another monitor is not a
        // keyboard proxy for this Start window.
        return false;
    }
    let x = (r.left.max(search.left) + r.right.min(search.right)) / 2;
    let top = r.top.max(search.top);
    let height = r.bottom.min(search.bottom) - top;
    [1, 2].into_iter().all(|n| {
        let hit = WindowFromPoint(POINT {
            x,
            y: top + height * n / 3,
        });
        hit == w || (!hit.is_null() && GetAncestor(hit, GA_ROOT) == w)
    })
}

// EnumWindows omits immersive CoreWindows on some builds. Limit the scan to
// the shell's class and the actual Start executable. Do not choose between
// two visible copies, for example during a monitor switch.
unsafe fn separate_start(fg: HWND, search: Option<RECT>) -> Option<(HWND, RECT)> {
    let class = wide("Windows.UI.Core.CoreWindow");
    let mut w = null_mut();
    let mut found = None;
    for _ in 0..64 {
        w = FindWindowExW(null_mut(), w, class.as_ptr(), null());
        if w.is_null() {
            break;
        }
        if w == fg || kind(&exe_of(w)) != Some(ShellPanel::Start) {
            continue;
        }
        let Some(r) = panel_bounds(w) else { continue };
        if !menu_sized(w, r) || !exposed_start(w, r, search) {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some((w, r));
    }
    found
}

unsafe fn visible_panel(fg: HWND) -> Option<(HWND, RECT)> {
    let front = panel_bounds(fg);
    match kind(&exe_of(fg))? {
        ShellPanel::Search => separate_start(fg, front).or_else(|| front.map(|r| (fg, r))),
        ShellPanel::LegacySearch if front.is_none() => separate_start(fg, None),
        _ => front.map(|r| (fg, r)),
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
    } else if foreground_host(fg).is_some() {
        "shell-after-panel"
    } else if before.is_null() {
        "shell-after-unknown"
    } else if before == fg {
        "shell-after-same"
    } else {
        "shell-after-changed"
    });
}

pub(super) unsafe fn active(bar: HWND) -> bool {
    if LEGACY_TASKBAR {
        return false;
    }
    active_for(bar, GetForegroundWindow())
}

unsafe fn active_for(bar: HWND, fg: HWND) -> bool {
    let host = foreground_host(fg);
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
        track_search(host, now_ms());
    }
    clearance::refresh(bar, panel);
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

//! Route a lone Windows key to the selected menu. Pass system chords through.
use super::*;

#[derive(Debug, PartialEq)]
enum Route {
    Pass,
    Hold,
    Toggle,
    Shortcut(u16),
    Native,
}

#[derive(Default)]
struct Chord {
    held: u16,
    custom: bool,
    alone: bool,
}

impl Chord {
    // After a desktop switch the release of a forwarded modifier may be lost.
    // A suppressed Win down, however, is never reflected in async key state.
    fn reconcile(&mut self, held_in_system: bool) {
        if !self.custom && !held_in_system {
            *self = Self::default();
        }
    }
    fn event(&mut self, key: u16, down: bool, modified: bool, custom: bool) -> Route {
        if self.held == 0 {
            if down && matches!(key, VK_LWIN | VK_RWIN) {
                self.held = key;
                self.alone = !modified;
                self.custom = custom && !modified;
                if self.custom {
                    return Route::Hold;
                }
            }
            return Route::Pass;
        }
        if key == self.held {
            if down {
                return if self.custom {
                    Route::Hold
                } else {
                    Route::Pass
                };
            }
            let old = std::mem::take(self);
            return if old.custom {
                Route::Toggle
            } else if old.alone {
                Route::Native
            } else {
                Route::Pass
            };
        }
        if down {
            self.alone = false;
            if std::mem::take(&mut self.custom) {
                return Route::Shortcut(self.held);
            }
        }
        Route::Pass
    }
}

thread_local! {
    static CHORD: Cell<Chord> = const { Cell::new(Chord { held: 0, custom: false, alone: false }) };
    static UNTIL: Cell<u64> = const { Cell::new(0) };
    static SLIDE: Cell<Option<(HWND, u64)>> = const { Cell::new(None) };
    static START: Cell<HWND> = const { Cell::new(null_mut()) };
    static MOVED: RefCell<Vec<Placement>> = const { RefCell::new(Vec::new()) };
    static SHADE: Cell<HWND> = const { Cell::new(null_mut()) };
    static SHADOW: Cell<HWND> = const { Cell::new(null_mut()) };
    static HEIGHT: Cell<i32> = const { Cell::new(i32::MAX) };
}

pub(super) fn height_cap() -> i32 {
    HEIGHT.get()
}

fn available_height(bottom: i32, menu_bottom: i32, gap: i32, margin: i32, minimum: i32) -> i32 {
    (bottom - menu_bottom - gap - margin).max(minimum)
}

pub(super) const OWNER_TIMER: usize = 44;

#[derive(Clone, Copy)]
struct StartRequest {
    opened: u64,
    shell_seen: Option<u64>,
    dismissed: Option<u64>,
    guard: Option<click_guard::Guard>,
}

thread_local! {
    static REQUEST: Cell<Option<StartRequest>> = const { Cell::new(None) };
}

#[derive(Debug, PartialEq)]
enum Action {
    Stop,
    Observe,
    Dismiss,
    Reopen,
}

fn resolve_start(age: u64, since_dismiss: Option<u64>, shell: bool, unchanged: bool) -> Action {
    if !unchanged || age >= 900 {
        return Action::Stop;
    }
    match (shell, since_dismiss) {
        (true, None) if age < 650 => Action::Dismiss,
        (false, Some(ms)) if ms >= 160 => Action::Reopen,
        _ => Action::Observe,
    }
}

unsafe fn show_custom(bar: HWND) {
    hide_tip(bar);
    thumbs::hide_preview();
    if !fly::is_open(fly::Kind::Start) {
        fly::toggle(fly::Kind::Start);
    }
    fs_update(bar);
}

// Only reconcile a recent explicit WinRust request. Ctrl+Esc, Win+S, a
// subsequent click or typing in another app must not be overridden.
pub(super) unsafe fn check_owner(bar: HWND) {
    let Some(mut request) = REQUEST.take() else {
        KillTimer(bar, OWNER_TIMER);
        return;
    };
    let now = now_ms();
    let fg = GetForegroundWindow();
    let shell = !fg.is_null() && is_start(&exe_of(fg));
    let unchanged = opt(Opt::NativeStart) == 0 && request.guard.is_some_and(|g| g.unchanged());
    // Start can own the foreground before its content accepts Escape.
    // Wait for a stable shell panel, still cancelling on any new action.
    let age = now.saturating_sub(request.opened);
    if !shell && request.dismissed.is_none() {
        request.shell_seen = None;
    } else if shell && unchanged && age < 650 {
        request.shell_seen.get_or_insert(now);
    }
    // Bound the time to claim a conflict separately from the time to resolve it.
    let elapsed = now.saturating_sub(request.shell_seen.unwrap_or(request.opened));
    match resolve_start(
        elapsed,
        request.dismissed.map(|t| now.saturating_sub(t)),
        shell,
        unchanged,
    ) {
        Action::Stop => {
            if shell {
                click_status::event(if unchanged {
                    "start-timeout"
                } else {
                    "start-new-action"
                });
            }
            KillTimer(bar, OWNER_TIMER);
            return;
        }
        Action::Dismiss => {
            if elapsed < 220 {
                REQUEST.set(Some(request));
                return;
            }
            click_status::event("start-shell-dismiss");
            fly::yield_to_shell();
            if GetForegroundWindow() != fg {
                KillTimer(bar, OWNER_TIMER);
                return;
            }
            let mut escape: [INPUT; 2] = zeroed();
            for event in &mut escape {
                event.r#type = INPUT_KEYBOARD;
                event.Anonymous.ki.wVk = VK_ESCAPE;
                event.Anonymous.ki.dwExtraInfo = MASK_TAG;
            }
            escape[1].Anonymous.ki.dwFlags = KEYEVENTF_KEYUP;
            if SendInput(2, escape.as_ptr(), size_of::<INPUT>() as i32) != 2 {
                KillTimer(bar, OWNER_TIMER);
                return;
            }
            request.dismissed = Some(now);
            request.guard = click_guard::Guard::begin();
        }
        Action::Reopen if !fg.is_null() => {
            KillTimer(bar, OWNER_TIMER);
            if !fly::any_open() && !panel_foreground() {
                click_status::event("start-reopen");
                show_custom(bar);
            }
            return;
        }
        _ => {}
    }
    REQUEST.set(Some(request));
}

pub(super) unsafe fn toggle_custom(bar: HWND) {
    click_status::event("start-toggle");
    let waiting = REQUEST
        .take()
        .is_some_and(|r| r.dismissed.is_some() && r.guard.is_some_and(|g| g.unchanged()));
    KillTimer(bar, OWNER_TIMER);
    if fly::is_open(fly::Kind::Start) || waiting {
        fly::yield_to_shell();
        fs_update(bar);
        return;
    }
    // Keep ownership even if Explorer takes focus after the first frame.
    if SetTimer(bar, OWNER_TIMER, 25, None) != 0 {
        REQUEST.set(Some(StartRequest {
            opened: now_ms(),
            shell_seen: None,
            dismissed: None,
            guard: click_guard::Guard::begin(),
        }));
    }
    if panel_foreground() {
        check_owner(bar);
    } else {
        show_custom(bar);
    }
}

// Only forward Win once a second key makes this a real shortcut. A lone
// press never reaches Explorer, including auto-repeat and the final release.
pub(super) const MASK_TAG: usize = 0x57524d4b;

unsafe fn forward_shortcut(win: u16, event: &KBDLLHOOKSTRUCT) -> bool {
    let mut pair: [INPUT; 2] = zeroed();
    for input in &mut pair {
        input.r#type = INPUT_KEYBOARD;
        input.Anonymous.ki.dwExtraInfo = MASK_TAG;
    }
    pair[0].Anonymous.ki.wVk = win;
    pair[0].Anonymous.ki.wScan = if win == VK_LWIN { 0x5b } else { 0x5c };
    pair[0].Anonymous.ki.dwFlags = KEYEVENTF_EXTENDEDKEY;
    pair[1].Anonymous.ki.wVk = event.vkCode as u16;
    pair[1].Anonymous.ki.wScan = event.scanCode as u16;
    if event.flags & LLKHF_EXTENDED != 0 {
        pair[1].Anonymous.ki.dwFlags = KEYEVENTF_EXTENDEDKEY;
    }
    SendInput(2, pair.as_ptr(), size_of::<INPUT>() as i32) == 2
}

pub(super) unsafe extern "system" fn observe(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == 0 {
        let event = &*(lp as *const KBDLLHOOKSTRUCT);
        if event.flags & LLKHF_INJECTED != 0 && event.dwExtraInfo == MASK_TAG {
            return CallNextHookEx(null_mut(), code, wp, lp);
        }
        let key = event.vkCode as u16;
        let down = matches!(wp as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        // Reserved mask taps used by other hotkey tools are not shortcuts.
        // Leave real keys (including IME text and accessibility input) alone.
        if event.flags & LLKHF_INJECTED != 0 && matches!(key, 0 | 0xe8 | 0xff) {
            return CallNextHookEx(null_mut(), code, wp, lp);
        }
        if down {
            click_guard::new_action();
        }
        let modified = down
            && matches!(key, VK_LWIN | VK_RWIN)
            && [VK_CONTROL, VK_SHIFT, VK_MENU]
                .iter()
                .any(|&k| GetAsyncKeyState(k as i32) < 0);
        let bar = BAR.load(Relaxed) as HWND;
        let mut state = CHORD.take();
        if down && matches!(key, VK_LWIN | VK_RWIN) && state.held != 0 && !state.custom {
            state.reconcile(GetAsyncKeyState(state.held as i32) < 0);
        }
        let route = state.event(
            key,
            down,
            modified,
            !bar.is_null() && opt(Opt::NativeStart) == 0,
        );
        CHORD.set(state);
        match route {
            Route::Hold => return 1,
            Route::Toggle => {
                PostMessageW(bar, WIN_START, 1, 0);
                return 1;
            }
            Route::Shortcut(win) if forward_shortcut(win, event) => return 1,
            Route::Native => {
                PostMessageW(bar, WIN_START, 0, 0);
            }
            _ => {}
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
        return;
    }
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

pub(super) unsafe fn clear_effects(bar: HWND) {
    if SLIDE.take().is_some() {
        KillTimer(bar, SLIDE_TIMER);
    }
    for w in [SHADOW.replace(null_mut()), SHADE.replace(null_mut())] {
        if !w.is_null() {
            DestroyWindow(w);
        }
    }
}

fn effect(motion: u32, ms: u64) -> (i32, u8) {
    let lift = if motion == 0 { 26 } else { 0 };
    let progress = if motion == 2 {
        1.0
    } else {
        ms.min(180) as f32 / 180.0
    };
    (lift, (48.0 * progress * (2.0 - progress)).round() as u8)
}

unsafe fn overlay(area: RECT, style: u32) -> HWND {
    CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        wide("Static").as_ptr(),
        null(),
        WS_POPUP | style,
        area.left,
        area.top,
        area.right - area.left,
        area.bottom - area.top,
        null_mut(),
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    )
}

// The shade never takes input. Only its opacity changes during opening.
pub(super) unsafe fn custom_backdrop(progress: f32) {
    let bar = BAR.load(Relaxed) as HWND;
    if bar.is_null() || opt(Opt::StartDim) == 0 {
        return;
    }
    let (left, top, right, bottom) = usable_screen();
    shade(
        bar,
        RECT {
            left,
            top,
            right,
            bottom,
        },
        (progress * 54.0) as u8,
    );
}

pub(super) unsafe fn close_backdrop() {
    let w = SHADE.replace(null_mut());
    if !w.is_null() {
        DestroyWindow(w);
    }
}

unsafe fn shade(bar: HWND, area: RECT, alpha: u8) {
    if opt(Opt::StartDim) == 0 || alpha == 0 {
        return;
    }
    let mut hw = SHADE.get();
    if hw.is_null() {
        hw = overlay(area, 4); // SS_BLACKRECT
        if hw.is_null() {
            return;
        }
        SHADE.set(hw);
        SetLayeredWindowAttributes(hw, 0, alpha, LWA_ALPHA);
        SetWindowPos(
            hw,
            bar,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    } else {
        SetLayeredWindowAttributes(hw, 0, alpha, LWA_ALPHA);
    }
}

// Draw only the soft outer edge, once after the shell has settled.
unsafe fn shadow(bar: HWND, r: RECT) {
    let pad = sc(24).max(1);
    let (pw, ph) = (r.right - r.left, r.bottom - r.top);
    let (w, h) = (pw + 2 * pad, ph + 2 * pad);
    if !SHADOW.get().is_null() || w as i64 * h as i64 > 4_000_000 {
        return;
    }
    let Some((dc, bmp, old, bits)) = create_pargb_dib(null_mut(), w, h) else {
        return;
    };
    let pixels = std::slice::from_raw_parts_mut(bits, (w * h) as usize);
    pixels.fill(0);
    for y in 0..h {
        let row = &mut pixels[(y * w) as usize..((y + 1) * w) as usize];
        for x in 0..w {
            if x >= pad && x < pad + pw && y >= pad && y < pad + ph {
                continue;
            }
            let d = sdf_rounded_rect(
                x as f32,
                y as f32,
                pad as f32,
                pad as f32,
                pw as f32,
                ph as f32,
                sc(12) as f32,
            )
            .0;
            let a = (1.0 - d / pad as f32).clamp(0.0, 1.0);
            row[x as usize] = ((54.0 * a * a) as u32) << 24;
        }
    }
    let outer = RECT {
        left: r.left - pad,
        top: r.top - pad,
        right: r.right + pad,
        bottom: r.bottom + pad,
    };
    let hw = overlay(outer, 0);
    if !hw.is_null() {
        if commit_pargb_frame(hw, dc, outer, w, h) {
            SHADOW.set(hw);
            SetWindowPos(
                hw,
                bar,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        } else {
            DestroyWindow(hw);
        }
    }
    SelectObject(dc, old);
    DeleteObject(bmp as _);
    DeleteDC(dc);
}

// Reposition only during opening. Preserve native size, activation and Z order.
pub(super) unsafe fn slide(bar: HWND) {
    let Some((fg, start)) = SLIDE.get() else {
        return;
    };
    let ms = now_ms().saturating_sub(start);
    let valid = opt(Opt::NativeStart) != 0 && GetForegroundWindow() == fg && panel_foreground();
    if valid {
        if let Some((panel, r)) = visible_panel(fg) {
            let mut mi: MONITORINFO = zeroed();
            mi.cbSize = size_of::<MONITORINFO>() as u32;
            let mut outer: RECT = zeroed();
            if GetMonitorInfoW(MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST), &mut mi) != 0
                && GetWindowRect(panel, &mut outer) != 0
            {
                let (lift, alpha) = effect(opt(Opt::StartMotion), ms);
                shade(bar, mi.rcMonitor, alpha);
                // A monitor-sized, clipped Windows 10 Start host may already
                // have been offset by 1.0.2 before this build was installed.
                let screen = mi.rcMonitor;
                let full_host = panel != fg
                    && outer.right - outer.left == screen.right - screen.left
                    && outer.bottom - outer.top <= screen.bottom - screen.top;
                let origin = if full_host {
                    (screen.left, screen.top)
                } else {
                    (outer.left, outer.top)
                };
                if opt(Opt::SystemStartPosition) != 0 {
                    if full_host && origin != (outer.left, outer.top) {
                        SetWindowPos(panel, null_mut(), origin.0, origin.1, 0, 0, MOVE_FLAGS);
                    }
                } else {
                    if let Some((x, y)) = centered(
                        mi.rcMonitor,
                        r.right - r.left,
                        r.bottom - r.top,
                        sc(lift),
                        ms,
                    ) {
                        if ms >= 180 && (r.left, r.top) == (x, y) {
                            // The clipped host includes the shell's own shadow.
                            if !full_host {
                                shadow(bar, r);
                            }
                        }
                        if (r.left, r.top) != (x, y) {
                            move_panel(
                                panel,
                                origin,
                                (outer.left + x - r.left, outer.top + y - r.top),
                            );
                        }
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
    if START.get().is_null()
        && (FULLSCREEN.load(Relaxed) || DESK_HIDE.load(Relaxed) || BAR_P.get() < 1.0)
    {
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
    if menu {
        if START.get() != fg {
            click_status::event("start-shell-foreground");
        }
        fly::yield_to_shell();
    }
    let previous = START.replace(if menu { fg } else { null_mut() });
    if previous != START.get() {
        clear_effects(bar);
    }
    if menu && opt(Opt::NativeStart) != 0 && previous != fg && !bar.is_null() {
        SLIDE.set(Some((fg, now_ms())));
        if SetTimer(bar, SLIDE_TIMER, 15, None) != 0 {
            slide(bar);
        } else {
            SLIDE.set(None);
        }
    }
    if !previous.is_null() && !menu {
        UNTIL.set(0);
        if !bar.is_null() && MOVED.with_borrow(|v| !v.is_empty()) {
            SetTimer(bar, RESTORE_TIMER, 300, None);
        }
    }
    let reveal = menu || fly::is_open(fly::Kind::Start) || now_ms() < UNTIL.get();
    let bounds = if menu {
        visible_panel(fg).map(|(_, r)| r)
    } else {
        None
    };
    let cap = if menu && glass_magnify() && !at_top() && !vert() {
        let (left, _, right, bottom) = usable_screen();
        let r = bounds.unwrap_or_else(|| frame(fg));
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
    reveal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_modes_separate_position_from_backdrop_opacity() {
        assert_eq!(effect(0, 0), (26, 0));
        assert_eq!(effect(1, 90), (0, 36));
        assert_eq!(effect(2, 0), (0, 48));
        assert_eq!(effect(1, 250), (0, 48));
    }

    #[test]
    fn native_panel_rises_to_center_on_its_own_monitor() {
        let area = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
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
    fn revealing_start_keeps_existing_wave_and_bounce() {
        unsafe {
            MAG_ON.set(true);
            MAG_P.set(1.0);
            BOUNCE.set((3, now_ms()));
            LAST_WAVE.set(Some((20.0, 20.0, vec![(3, 40.0, 110.0)])));
            UNTIL.set(now_ms() + 1000);
            assert!(active(null_mut()));
            assert!(LAST_WAVE.take().is_some());
            assert_eq!(MAG_P.get(), 1.0);
            assert_eq!(BOUNCE.get().0, 3);
            MAG_ON.set(false);
            UNTIL.set(0);
        }
    }

    #[test]
    fn a_native_race_cannot_change_the_selected_menu_or_override_new_input() {
        assert_eq!(resolve_start(0, None, true, true), Action::Dismiss);
        assert_eq!(resolve_start(320, None, true, true), Action::Dismiss);
        assert_eq!(resolve_start(420, Some(100), true, true), Action::Observe);
        assert_eq!(resolve_start(420, Some(100), false, true), Action::Observe);
        assert_eq!(resolve_start(490, Some(170), false, true), Action::Reopen);
        assert_eq!(resolve_start(490, Some(170), false, false), Action::Stop);
        assert_eq!(resolve_start(290, None, true, false), Action::Stop);
        assert_eq!(resolve_start(900, Some(300), false, true), Action::Stop);
    }

    #[test]
    fn late_shell_after_initial_custom_frame_is_dismissed_only_once() {
        assert_eq!(resolve_start(0, None, false, true), Action::Observe);
        assert_eq!(resolve_start(395, None, true, true), Action::Dismiss);
        assert_eq!(resolve_start(575, Some(180), true, true), Action::Observe);
        assert_eq!(resolve_start(600, Some(205), false, true), Action::Reopen);
        assert_eq!(resolve_start(395, None, true, false), Action::Stop);
    }

    #[test]
    fn both_edges_and_repeats_of_a_lone_win_stay_out_of_explorer() {
        let mut c = Chord::default();
        for key in [VK_LWIN, VK_RWIN] {
            for _ in 0..100 {
                assert_eq!(c.event(key, true, false, true), Route::Hold);
                assert_eq!(c.event(key, true, false, true), Route::Hold);
                assert_eq!(c.event(key, false, false, true), Route::Toggle);
                assert_eq!(c.event(key, false, false, true), Route::Pass);
            }
        }
    }

    #[test]
    fn missing_shortcut_release_does_not_leak_the_next_win_to_explorer() {
        let mut c = Chord::default();
        assert_eq!(c.event(VK_LWIN, true, false, true), Route::Hold);
        c.reconcile(false);
        assert_eq!(c.event(VK_LWIN, true, false, true), Route::Hold);
        assert_eq!(c.event(VK_TAB, true, false, true), Route::Shortcut(VK_LWIN));
        c.reconcile(true);
        assert_eq!(c.event(VK_LWIN, true, false, true), Route::Pass);
        c.reconcile(false);
        assert_eq!(c.event(VK_LWIN, true, false, true), Route::Hold);
        assert_eq!(c.event(VK_LWIN, false, false, true), Route::Toggle);
    }

    #[test]
    fn shortcuts_forward_once_and_native_mode_keeps_both_edges() {
        let mut c = Chord::default();
        for key in [VK_LWIN, VK_RWIN] {
            for other in [VK_SHIFT, VK_CONTROL, VK_TAB, VK_LEFT, b'R' as u16] {
                assert_eq!(c.event(key, true, false, true), Route::Hold);
                assert_eq!(c.event(other, true, false, true), Route::Shortcut(key));
                assert_eq!(c.event(other, true, false, true), Route::Pass);
                assert_eq!(c.event(other, false, false, true), Route::Pass);
                assert_eq!(c.event(key, false, false, true), Route::Pass);
            }
            assert_eq!(c.event(key, true, true, true), Route::Pass);
            assert_eq!(c.event(key, false, false, true), Route::Pass);
            assert_eq!(c.event(key, true, false, false), Route::Pass);
            assert_eq!(c.event(key, false, false, false), Route::Native);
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

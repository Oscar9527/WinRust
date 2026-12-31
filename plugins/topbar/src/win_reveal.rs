//! Observe the native Windows Start menu without consuming keyboard input.
use super::*;

mod clearance;
pub(super) use clearance::icon_space;

thread_local! {
    static PREVIOUS_APP: Cell<HWND> = const { Cell::new(null_mut()) };
    static SAMPLE: Cell<Option<(HWND, u64)>> = const { Cell::new(None) };
    static START: Cell<HWND> = const { Cell::new(null_mut()) };
    static MOVED: RefCell<Vec<Placement>> = const { RefCell::new(Vec::new()) };
    static POSITION: Cell<Option<PositionRequest>> = const { Cell::new(None) };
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

pub(super) unsafe fn defer_taskbar_hide() -> bool {
    shell_busy(
        !START.get().is_null() || panel_foreground(),
        now_ms(),
        protected_until(),
        pointer_down(),
    )
}

// In Dock-only mode keep the native bar hidden on Win, as before. Hold
// visibility changes during a click, a focus gap or Search itself even
// when the optional switch to the Windows taskbar is disabled.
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

// Keyboard focus can belong to SearchHost on Windows 11 (SearchApp on 10)
// while a different CoreWindow paints Start. Only a fresh opening may
// probe through SearchHost. A handoff from Start to Search must never move
// the outgoing menu, even while both surfaces are still visible.
fn can_probe(host: Option<ShellPanel>, fresh: bool, pending: bool) -> bool {
    !pending
        && match host {
            Some(ShellPanel::Start | ShellPanel::LegacySearch) => true,
            Some(ShellPanel::Search) => fresh,
            None => false,
        }
}

// Early SHOW/UNCLOAKED can be empty, monitor-sized or still clipped.
// Neither visibility nor final bounds are prerequisites for cancellation.
pub(super) unsafe fn showing(bar: HWND, window: HWND) {
    showing_for(bar, window, GetForegroundWindow());
}

unsafe fn showing_for(bar: HWND, window: HWND, foreground: HWND) {
    let now = now_ms();
    if START.get() == window
        || (START.get().is_null() && now >= GRACE_UNTIL.get())
        || now < SEARCH_PENDING.get()
        || kind(&exe_of(window)) != Some(ShellPanel::Search)
    {
        return;
    }
    // During a fresh Win opening SearchHost may show auxiliary windows
    // before Start paints. Preserve the original short-lived observation
    // only while no interaction has taken place. An actual Search window
    // can never be a positioning target, including in this interval.
    if let Some(req) = POSITION.get()
        && req.pass == Pass::Initial
        && kind(&exe_of(req.fg)) == Some(ShellPanel::Search)
        && req.current(foreground)
    {
        return;
    }
    begin_search(bar, now);
}

unsafe fn begin_search(bar: HWND, now: u64) {
    SEARCH_PENDING.set(now + 1500);
    POSITION.set(None);
    KillTimer(bar, POSITION_TIMER);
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

pub(super) const RESTORE_TIMER: usize = 43;
struct Placement {
    hwnd: HWND,
    pid: u32,
    original: (i32, i32),
    last: (i32, i32),
}

const MOVE_FLAGS: u32 =
    SWP_ASYNCWINDOWPOS | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;

unsafe fn move_panel(target: PanelId, origin: (i32, i32), pos: (i32, i32)) {
    let PanelId {
        hwnd: panel, pid, ..
    } = target;
    let mut current_pid = 0;
    GetWindowThreadProcessId(panel, &mut current_pid);
    if current_pid != pid || SetWindowPos(panel, null_mut(), pos.0, pos.1, 0, 0, MOVE_FLAGS) == 0 {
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

pub(super) const POSITION_TIMER: usize = 41;

fn centered(area: RECT, w: i32, h: i32, dock: Option<RECT>) -> Option<(i32, i32)> {
    let dx = area.right - area.left - w;
    let dy = area.bottom - area.top - h;
    if w <= 0 || h <= 0 || dx < 0 || dy < 0 || (dx <= sc(8) && dy <= sc(96)) {
        return None;
    }
    let x = area.left + dx / 2;
    let mut y = area.top + dy / 2;
    // Keep the geometric center whenever it fits. On short screens lift
    // Start within the monitor, without resizing either window.
    if let Some(dock) = dock.filter(|d| x < d.right && x + w > d.left) {
        let first_y = area.top + sc(6).min(dy / 2);
        y = y.min((dock.top - h).max(first_y));
    }
    Some((x, y))
}

fn positioning_current(started: u64, now: u64, untouched: bool) -> bool {
    untouched && now.saturating_sub(started) <= click_guard::PLACE_MS as u64
}

// Start can reuse its previous rectangle, then return to the taskbar when
// the shell finishes laying out the menu. An async move is not an ACK.
const SETTLE_MS: u64 = 320;
const ACK_MS: u64 = 80;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct PanelId {
    hwnd: HWND,
    pid: u32,
    monitor: HMONITOR,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pass {
    Initial,
    Verify(PanelId),
    Confirm(PanelId),
}

impl Pass {
    fn accepts(self, panel: PanelId) -> bool {
        match self {
            Self::Initial => true,
            Self::Verify(expected) | Self::Confirm(expected) => expected == panel,
        }
    }

    fn next(self, panel: PanelId, aligned: bool, elapsed: u64) -> Option<(Self, u64)> {
        match self {
            // Recheck even if the first bounds were already centered.
            Self::Initial => Some((
                Self::Verify(panel),
                SETTLE_MS.saturating_sub(elapsed).max(ACK_MS),
            )),
            Self::Verify(_) if !aligned => Some((Self::Confirm(panel), ACK_MS)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct PositionRequest {
    fg: HWND,
    started: u64,
    due: u64,
    guard: click_guard::Guard,
    pass: Pass,
}

impl PositionRequest {
    unsafe fn schedule(mut self, bar: HWND, delay: u64) {
        let now = now_ms();
        self.due = now + delay;
        if self.due <= self.started + click_guard::PLACE_MS as u64
            && SetTimer(bar, POSITION_TIMER, delay as u32, None) != 0
        {
            POSITION.set(Some(self));
        } else {
            click_status::event("shell-position-timeout");
        }
    }

    unsafe fn current(self, foreground: HWND) -> bool {
        let now = now_ms();
        foreground == self.fg
            && opt(Opt::SystemStartPosition) == 0
            && kind(&exe_of(self.fg)).is_some()
            && now >= SEARCH_PENDING.get()
            && positioning_current(self.started, now, self.guard.unchanged())
            && !pointer_down()
    }
}

// At most one correction, never a recurring position lock. Keep the original
// input guard through every pass so a completed click also cancels a retry.
pub(super) unsafe fn position(bar: HWND) {
    position_for(bar, || GetForegroundWindow());
}

unsafe fn position_for(bar: HWND, foreground: impl Fn() -> HWND) {
    KillTimer(bar, POSITION_TIMER);
    let Some(request) = POSITION.take() else {
        return;
    };
    let fg = request.fg;
    if !request.current(foreground()) {
        click_status::event("shell-position-cancelled");
        return;
    }
    // KillTimer cannot remove a WM_TIMER that is already queued.
    let now = now_ms();
    if now < request.due {
        request.schedule(bar, request.due - now);
        return;
    }
    // The foreground is only the input owner. Resolve the actual window
    // again on every pass, never redirect a move to SearchHost/SearchApp.
    let Some((panel, r)) =
        visible_panel(fg).filter(|(w, _)| kind(&exe_of(*w)) == Some(ShellPanel::Start))
    else {
        if kind(&exe_of(fg)) == Some(ShellPanel::Search) {
            if now - request.started + 40 > click_guard::PLACE_MS as u64 {
                click_status::event("shell-no-visible-start");
                return;
            }
            request.schedule(bar, 40);
        } else {
            request.schedule(bar, 20);
        }
        return;
    };
    if matches!(request.pass, Pass::Initial) && kind(&exe_of(fg)) == Some(ShellPanel::Search) {
        // This was a Start opening, not a failed Search. A quick close and
        // reopen must not inherit the Search-only 600ms focus-loss guard.
        SEARCH_FOCUS.set(None);
        click_status::event("shell-start-via-search-host");
    }
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..zeroed()
    };
    let mut outer = RECT::default();
    let monitor = MonitorFromWindow(panel, MONITOR_DEFAULTTONEAREST);
    let mut pid = 0;
    GetWindowThreadProcessId(panel, &mut pid);
    let target = PanelId {
        hwnd: panel,
        pid,
        monitor,
    };
    if pid == 0
        || !request.pass.accepts(target)
        || GetMonitorInfoW(monitor, &mut mi) == 0
        || GetWindowRect(panel, &mut outer) == 0
    {
        return;
    }
    // Use the resting position, independent of the current slide/hover frame.
    // Only an actual handoff hides the Dock. A configured handoff can
    // fail while Explorer is restarting; still reserve space in that case.
    let dock = if glass_magnify()
        && !at_top()
        && !native_taskbar::yielded()
        && monitor == MonitorFromWindow(bar, MONITOR_DEFAULTTONEAREST)
    {
        let (left, width) = bar_x_w();
        let top = bar_top();
        Some(dock_exclusion(left, top, width))
    } else {
        None
    };
    let Some((x, y)) = centered(mi.rcMonitor, r.right - r.left, r.bottom - r.top, dock) else {
        // Windows can initially expose the full monitor before applying
        // Start's region. Keep observing briefly, never move that surface.
        request.schedule(bar, 20);
        return;
    };
    if !request.current(foreground()) {
        return;
    }
    let aligned = (x - r.left).abs() <= 1 && (y - r.top).abs() <= 1;
    if aligned {
        if request.pass != Pass::Initial {
            click_status::event("shell-position-verified");
        }
    } else if matches!(request.pass, Pass::Confirm(_)) {
        click_status::event("shell-position-not-applied");
    } else {
        if matches!(request.pass, Pass::Verify(_)) {
            click_status::event("shell-position-drift");
        }
        move_panel(
            target,
            (outer.left, outer.top),
            (outer.left + x - r.left, outer.top + y - r.top),
        );
    }
    if let Some((pass, delay)) = request
        .pass
        .next(target, aligned, now_ms() - request.started)
    {
        PositionRequest { pass, ..request }.schedule(bar, delay);
    }
}

// Include the entire drawing margin for the hover wave and bounce, not
// just the current icon size. Leave some air below the native shadow.
fn dock_exclusion(left: i32, top: i32, width: i32) -> RECT {
    let (l, up, r, _) = dock_pad();
    let overhang = if opt(Opt::NoMagnify) == 0 { up } else { sc(8) };
    RECT {
        left: left - l,
        right: left + width + r,
        top: top - overhang - sc(8),
        bottom: top + bar_h(),
    }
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
        KillTimer(bar, POSITION_TIMER);
        POSITION.set(None);
        let now = now_ms();
        let was_pending = now < SEARCH_PENDING.get();
        track_search(host, now);
        if open {
            KillTimer(bar, RESTORE_TIMER);
            if host == Some(ShellPanel::Start) {
                click_status::event("shell-start-foreground");
            }
            if opt(Opt::SystemStartPosition) != 0 {
                click_status::event("shell-position-system-default");
            } else if can_probe(
                host,
                previous.is_null(),
                was_pending || now < SEARCH_PENDING.get(),
            ) {
                // Cursor motion and the opening Win key release are normal.
                // Cancel placement on a new press, wheel action or typing.
                if let Some(guard) = click_guard::Guard::for_position() {
                    PositionRequest {
                        fg: panel,
                        started: now_ms(),
                        due: 0,
                        guard,
                        pass: Pass::Initial,
                    }
                    .schedule(bar, 35);
                }
            }
        } else if MOVED.with_borrow(|v| !v.is_empty()) {
            SetTimer(bar, RESTORE_TIMER, 650, None);
        }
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
    #[ignore = "opens and dismisses Windows Start on an unlocked desktop"]
    fn native_start_stays_centered_during_pointer_motion() {
        exercise_native_start(false);
    }

    #[test]
    #[ignore = "uses a real native Start window with a simulated Windows 11 foreground owner"]
    fn native_menu_with_search_host_focus_uses_the_visible_start_window() {
        exercise_native_start(true);
    }

    fn exercise_native_start(proxy: bool) {
        unsafe {
            assert!(
                !panel_foreground(),
                "close the existing Start or Search panel before this check"
            );
            assert_eq!(opt(Opt::SystemStartPosition), 0, "requires centered Start");
            assert!(
                FindWindowW(wide("topbar").as_ptr(), null()).is_null(),
                "quit Dock first"
            );
            SetProcessDPIAware();
            let bar = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                wide("Static").as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!bar.is_null());
            let mut pt = POINT::default();
            GetCursorPos(&mut pt);
            let dx = if pt.x > 1 { -1 } else { 1 };
            click_guard::ready();
            let started = now_ms();
            let mut seen = false;
            let mut moved = false;
            let mut final_pos = None;
            let mut proxy_seen = false;
            keys(&[VK_LWIN]);
            while now_ms() - started < 1500 {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if msg.hwnd.is_null() && click_guard::dispatch(&msg) {
                        continue;
                    }
                    if msg.hwnd == bar && msg.message == WM_TIMER && msg.wParam == POSITION_TIMER {
                        position(bar);
                    } else {
                        DispatchMessageW(&msg);
                    }
                }
                // Replay the Windows 11 process identity in this test's
                // private cache only. All rectangles and Win32 calls are real.
                let fg = GetForegroundWindow();
                if proxy && !fg.is_null() && kind(&exe_of(fg)) == Some(ShellPanel::LegacySearch) {
                    let mut pid = 0;
                    GetWindowThreadProcessId(fg, &mut pid);
                    EXE_CACHE.with_borrow_mut(|map| {
                        map.insert(fg as usize, (pid, r"c:\windows\searchhost.exe".into()));
                    });
                }
                if active(bar) {
                    seen = true;
                    if !moved && POSITION.get().is_some() {
                        let mut cursor = POINT::default();
                        GetCursorPos(&mut cursor);
                        if (cursor.x, cursor.y) == (pt.x, pt.y) {
                            moved = SetCursorPos(pt.x + dx, pt.y) != 0;
                        }
                    }
                    if let Some((panel, r)) = visible_panel(GetForegroundWindow()) {
                        if kind(&exe_of(panel)) == Some(ShellPanel::Start) {
                            if panel != fg && kind(&exe_of(fg)) == Some(ShellPanel::Search) {
                                proxy_seen = true;
                            }
                            let mut mi = MONITORINFO::default();
                            mi.cbSize = size_of::<MONITORINFO>() as u32;
                            if GetMonitorInfoW(
                                MonitorFromWindow(panel, MONITOR_DEFAULTTONEAREST),
                                &mut mi,
                            ) != 0
                            {
                                let m = mi.rcMonitor;
                                final_pos = Some((
                                    (r.left, r.top, r.right, r.bottom),
                                    (m.left, m.top, m.right, m.bottom),
                                ));
                            }
                        }
                    }
                } else if seen {
                    break;
                }
                thread::sleep(std::time::Duration::from_millis(5));
            }
            let open = panel_foreground();
            if open {
                keys(&[VK_ESCAPE]);
            }
            thread::sleep(std::time::Duration::from_millis(450));
            if !panel_foreground() {
                MOVED.with_borrow(|v| {
                    for p in v {
                        eprintln!("Start origin {:?}, requested {:?}", p.original, p.last);
                    }
                });
                restore(bar, true);
            }
            let mut cursor = POINT::default();
            GetCursorPos(&mut cursor);
            if moved && (cursor.x, cursor.y) == (pt.x + dx, pt.y) {
                SetCursorPos(pt.x, pt.y);
            }
            DestroyWindow(bar);
            eprintln!("Start bounds {final_pos:?}, moved pointer {moved}, still open {open}");
            assert!(seen && open && moved && !panel_foreground());
            if proxy && native_glass::windows_build() < 22000 {
                assert!(proxy_seen, "did not exercise a separate keyboard owner");
            }
            let ((l, t, r, b), (ml, mt, mr, mb)) = final_pos.unwrap();
            assert!((l + r - ml - mr).abs() <= 2 && (t + b - mt - mb).abs() <= 2);
        }
    }

    #[test]
    fn placement_verifies_even_a_reused_centered_menu_and_only_corrects_once() {
        let panel = PanelId {
            hwnd: 1 as HWND,
            pid: 7,
            monitor: 2 as HMONITOR,
        };
        for aligned in [true, false] {
            let (verify, delay) = Pass::Initial.next(panel, aligned, 35).unwrap();
            assert_eq!(delay + 35, SETTLE_MS);
            assert!(verify.accepts(panel));
            assert!(!verify.accepts(PanelId { pid: 8, ..panel }));
            assert!(!verify.accepts(PanelId {
                hwnd: 3 as HWND,
                ..panel
            }));
            assert!(!verify.accepts(PanelId {
                monitor: null_mut(),
                ..panel
            }));
            assert_eq!(verify.next(panel, true, SETTLE_MS), None);
            let (confirm, ack) = verify.next(panel, false, SETTLE_MS).unwrap();
            assert!(SETTLE_MS + ack < click_guard::PLACE_MS as u64);
            assert!(matches!(confirm, Pass::Confirm(_)));
            for aligned in [true, false] {
                assert_eq!(confirm.next(panel, aligned, SETTLE_MS + ack), None);
            }
        }
        assert_eq!(Pass::Initial.next(panel, false, 300).unwrap().1, ACK_MS);
    }

    #[test]
    #[ignore = "uses temporary non-activating Win32 windows on an interactive desktop"]
    fn shell_relayout_after_first_placement_is_corrected_without_a_position_lock() {
        unsafe {
            SetProcessDPIAware();
            assert!(!pointer_down());
            let before = GetForegroundWindow();
            let module = GetModuleHandleW(null());
            let class = wide("Static");
            let bar = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                module,
                null(),
            );
            // Exercise Win32 position, visibility and timer handling on a test
            // window only. No changes to the real shell or its process.
            let menu = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE,
                class.as_ptr(),
                null(),
                WS_POPUP,
                10,
                10,
                640,
                600,
                null_mut(),
                null_mut(),
                module,
                null(),
            );
            assert!(!bar.is_null() && !menu.is_null());
            SetLayeredWindowAttributes(menu, 0, 0, LWA_ALPHA);
            ShowWindow(menu, SW_SHOWNOACTIVATE);
            assert_eq!(GetForegroundWindow(), before);
            EXE_CACHE.with_borrow_mut(|cache| {
                cache.insert(
                    menu as usize,
                    (
                        std::process::id(),
                        r"c:\windows\startmenuexperiencehost.exe".into(),
                    ),
                );
            });
            let width = GetSystemMetrics(SM_CXSCREEN);
            let height = GetSystemMetrics(SM_CYSCREEN);
            let x = (width - 640) / 2;
            let y = (height - 600) / 2;
            assert!(y > 140, "test requires a display at least 882 pixels high");
            let bottom = height - 600 - 61;
            let put = |top| {
                assert_ne!(SetWindowPos(menu, null_mut(), x, top, 0, 0, MOVE_FLAGS), 0);
            };
            let coords = || {
                let r = panel_bounds(menu).unwrap();
                (r.left, r.top, r.right - r.left, r.bottom - r.top)
            };
            let tick = || {
                let limit = now_ms() + 550;
                loop {
                    let mut msg = MSG::default();
                    if PeekMessageW(&mut msg, bar, WM_TIMER, WM_TIMER, PM_REMOVE) != 0
                        && msg.wParam == POSITION_TIMER
                    {
                        let request = POSITION.get().unwrap();
                        // WM_TIMER can also arrive a few ms before its deadline.
                        position_for(bar, || menu);
                        if POSITION.get().is_none_or(|next| next.pass != request.pass) {
                            return;
                        }
                    }
                    assert!(now_ms() < limit, "missing placement timer");
                    thread::sleep(std::time::Duration::from_millis(3));
                }
            };
            for original in [bottom, y] {
                put(original);
                PositionRequest {
                    fg: menu,
                    started: now_ms(),
                    due: 0,
                    guard: click_guard::Guard::for_position().unwrap(),
                    pass: Pass::Initial,
                }
                .schedule(bar, 35);
                tick();
                assert_eq!(coords(), (x, y, 640, 600));
                put(bottom);
                position_for(bar, || menu); // an old WM_TIMER must not consume the verification
                assert_eq!(coords().1, bottom);
                tick();
                assert_eq!(coords(), (x, y, 640, 600));
                if original == y {
                    put(bottom); // even persistent resets must not start a loop
                }
                tick();
                assert!(POSITION.get().is_none());
                assert_eq!(KillTimer(bar, POSITION_TIMER), 0);
                assert_eq!(coords().1, if original == y { bottom } else { y });
                assert_eq!(GetForegroundWindow(), before);
                eprintln!(
                    "initial y={original}, reset y={bottom}, corrected y={y}, no pending timer"
                );
                restore(bar, true);
                assert_eq!(coords().1, bottom);
            }
            // Foreground changed after the first pass. A pending verification
            // must leave the menu in the position chosen by Windows.
            put(y);
            PositionRequest {
                fg: menu,
                started: now_ms(),
                due: 0,
                guard: click_guard::Guard::for_position().unwrap(),
                pass: Pass::Initial,
            }
            .schedule(bar, 35);
            tick();
            put(bottom);
            assert!(POSITION.get().is_some());
            position_for(bar, || bar);
            assert!(POSITION.get().is_none());
            assert_eq!(coords().1, bottom);
            EXE_CACHE.with_borrow_mut(|cache| cache.remove(&(menu as usize)));
            DestroyWindow(menu);
            DestroyWindow(bar);
        }
    }

    #[test]
    #[ignore = "replays a Win11 SearchHost opening with real nonactivating test windows"]
    fn search_focus_moves_only_a_visible_start_and_leaves_real_search_alone() {
        unsafe {
            SetProcessDPIAware();
            assert!(!panel_foreground() && !pointer_down());
            let class = wide("Windows.UI.Core.CoreWindow");
            let module = GetModuleHandleW(null());
            assert_ne!(
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(DefWindowProcW),
                    hInstance: module,
                    lpszClassName: class.as_ptr(),
                    ..zeroed()
                }),
                0
            );
            let create = |exe: &str| {
                let w = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                    class.as_ptr(),
                    null(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    null_mut(),
                    null_mut(),
                    module,
                    null(),
                );
                assert!(!w.is_null());
                SetLayeredWindowAttributes(w, 0, 1, LWA_ALPHA);
                EXE_CACHE.with_borrow_mut(|map| {
                    map.insert(
                        w as usize,
                        (std::process::id(), format!(r"c:\windows\{exe}.exe")),
                    )
                });
                w
            };
            let bar = create("topbar");
            let proxy = create("searchhost");
            let auxiliary = create("searchhost");
            let start = create("startmenuexperiencehost");
            let before = GetForegroundWindow();
            let width = GetSystemMetrics(SM_CXSCREEN);
            let height = GetSystemMetrics(SM_CYSCREEN);
            assert!(width >= 1024 && height >= 768);
            let x = (width - 640) / 2;
            let y = height - 61 - 500;
            let show = |w, left, top, cx, cy| {
                assert_ne!(
                    SetWindowPos(
                        w,
                        HWND_TOPMOST,
                        left,
                        top,
                        cx,
                        cy,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW
                    ),
                    0
                );
            };
            let tick = || {
                let req = POSITION.get().expect("expected a pending placement");
                POSITION.set(Some(PositionRequest { due: 0, ..req }));
                position_for(bar, || proxy);
            };
            // The input owner appears first. A second SearchHost SHOW and a
            // monitor-sized shell surface can both precede the Start clip.
            show(proxy, 1, 1, 1, 1);
            assert!(active_for(bar, proxy));
            showing_for(bar, auxiliary, proxy);
            assert!(POSITION.get().is_some());
            show(start, 0, 0, width, height - 1);
            assert!(visible_panel(proxy).is_none());
            tick();
            assert!(MOVED.with_borrow(|v| v.is_empty()));
            assert_ne!(
                SetWindowRgn(start, CreateRectRgn(x, y, x + 640, y + 500), 1),
                0
            );
            assert_eq!(visible_panel(proxy).unwrap().0, start);
            tick();
            let r = panel_bounds(start).unwrap();
            assert_eq!(
                (r.left, r.top, r.right - r.left, r.bottom - r.top),
                (x, (height - 500) / 2, 640, 500)
            );
            assert!(SEARCH_FOCUS.get().is_none());
            assert!(MOVED.with_borrow(|v| v.len() == 1 && v[0].hwnd == start));
            // The real search surface appears over Start. Neither window
            // may be moved further, even with the same input owner.
            show(proxy, r.left, r.top, 640, 500);
            assert_eq!(visible_panel(proxy).unwrap().0, proxy);
            showing_for(bar, auxiliary, proxy);
            assert!(POSITION.get().is_none());
            position_for(bar, || proxy);
            assert_eq!(panel_bounds(proxy).unwrap().top, r.top);
            assert_eq!(panel_bounds(start).unwrap().top, r.top);
            ShowWindow(start, SW_HIDE);
            assert!(!active_for(bar, null_mut()));
            restore(bar, true);
            // A fresh Win+S without any Start: exercise the whole deadline.
            SEARCH_PENDING.set(0);
            assert!(active_for(bar, proxy));
            let request = POSITION.get().unwrap();
            POSITION.set(Some(PositionRequest {
                started: now_ms() - click_guard::PLACE_MS as u64,
                ..request
            }));
            tick();
            assert!(POSITION.get().is_none());
            assert!(MOVED.with_borrow(|v| v.is_empty()));
            assert_eq!(panel_bounds(proxy).unwrap().top, r.top);
            assert_eq!(GetForegroundWindow(), before);
            for w in [proxy, auxiliary, start, bar] {
                EXE_CACHE.with_borrow_mut(|map| map.remove(&(w as usize)));
                DestroyWindow(w);
            }
            UnregisterClassW(class.as_ptr(), module);
        }
    }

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
            // Exercise the actual event filter without touching either shell
            // process. Register the window class only in the test process.
            let class = wide("Windows.UI.Core.CoreWindow");
            let module = GetModuleHandleW(null());
            let atom = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: module,
                lpszClassName: class.as_ptr(),
                ..zeroed()
            });
            assert_ne!(atom, 0);
            let search = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                module,
                null(),
            );
            assert!(!search.is_null());
            let before = GetForegroundWindow();
            let old = BAR.swap(bar as isize, Relaxed);
            START.set(bar);
            EXE_CACHE.with_borrow_mut(|map| {
                map.insert(
                    search as usize,
                    (std::process::id(), r"c:\windows\searchhost.exe".into()),
                );
            });
            for ev in [0x8002, 0x8018] {
                if ev == 0x8018 {
                    SetWindowPos(
                        search,
                        null_mut(),
                        0,
                        0,
                        GetSystemMetrics(SM_CXSCREEN),
                        GetSystemMetrics(SM_CYSCREEN),
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                    assert!(is_task_view_or_switcher_window(search));
                }
                assert!(panel_bounds(search).is_none());
                POSITION.set(Some(PositionRequest {
                    fg: bar,
                    started: now_ms(),
                    due: 0,
                    guard: click_guard::Guard::for_position().unwrap(),
                    pass: Pass::Verify(PanelId {
                        hwnd: bar,
                        pid: std::process::id(),
                        monitor: null_mut(),
                    }),
                }));
                assert_ne!(SetTimer(bar, POSITION_TIMER, 10, None), 0);
                assert_ne!(SetTimer(bar, 2, 500, None), 0);
                win_event(null_mut(), ev, search, 0, 0, 0, 0);
                assert!(POSITION.get().is_none());
                assert_eq!(KillTimer(bar, POSITION_TIMER), 0);
                assert_eq!(KillTimer(bar, 2), 0);
                // KillTimer does not withdraw an already posted WM_TIMER.
                position(bar);
                START.set(null_mut());
                assert!(protect_shell() && defer_taskbar_hide() && search_busy());
                assert_eq!(GetForegroundWindow(), before);
                SEARCH_PENDING.set(0);
                START.set(bar);
            }
            START.set(null_mut());
            EXE_CACHE.with_borrow_mut(|map| map.remove(&(search as usize)));
            BAR.store(old, Relaxed);
            DestroyWindow(search);
            UnregisterClassW(class.as_ptr(), module);
            DestroyWindow(bar);
        }
    }

    #[test]
    fn a_completed_click_or_typing_between_ticks_cancels_placement() {
        assert!(positioning_current(1000, 1035, true));
        assert!(!positioning_current(1000, 1035, false));
        assert!(!positioning_current(
            1000,
            1001 + click_guard::PLACE_MS as u64,
            true
        ));
    }

    #[test]
    fn bouncing_back_to_start_after_search_does_not_recenter_it() {
        SEARCH_PENDING.set(2500);
        track_search(Some(ShellPanel::Search), 1050);
        assert_eq!(SEARCH_PENDING.get(), 0);
        track_search(Some(ShellPanel::Search), 1100);
        assert_eq!(SEARCH_FOCUS.get(), Some(1050));
        track_search(Some(ShellPanel::Start), 1130);
        assert!(SEARCH_FOCUS.get().is_none());
        assert!(!can_probe(
            Some(ShellPanel::Start),
            true,
            1150 < SEARCH_PENDING.get()
        ));
        track_search(None, 1600);
        assert!(can_probe(
            Some(ShellPanel::Start),
            true,
            1800 < SEARCH_PENDING.get()
        ));
        SEARCH_PENDING.set(0);
    }

    #[test]
    fn search_transition_never_repositions_the_outgoing_start_window() {
        let start = kind(r"c:\windows\startmenuexperiencehost.exe");
        let search = kind(r"c:\windows\searchhost.exe");
        assert!(can_probe(start, true, false));
        assert!(!can_probe(start, true, true));
        assert!(!can_probe(search, true, true));
        assert!(!can_probe(search, false, false));
        assert!(can_probe(search, true, false));
        assert!(!can_probe(None, true, false));
        assert!(can_probe(kind(r"c:\windows\searchapp.exe"), true, false));
    }

    #[test]
    fn a_separate_visible_search_panel_cannot_move_start_on_another_monitor() {
        let left = RECT {
            left: -1200,
            top: 100,
            right: -500,
            bottom: 800,
        };
        let right = RECT {
            left: 500,
            top: 100,
            right: 1200,
            bottom: 800,
        };
        unsafe {
            assert!(!exposed_start(null_mut(), left, Some(right)));
        }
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
        assert_eq!(centered(area, 1920, 1079, None), None);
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
                    // A 724px-high menu on a 900px desktop would clip the
                    // magnified icons if it only avoided the visible pill.
                    for h in [900, 1080] {
                        let area = RECT {
                            left: 0,
                            top: 0,
                            right: sc(2184),
                            bottom: sc(h),
                        };
                        let pill = area.bottom - bar_h();
                        let keep_clear = dock_exclusion(sc(271), pill, sc(1642));
                        let (x, y) = centered(area, sc(640), sc(724), Some(keep_clear)).unwrap();
                        assert_eq!(x, (area.right - sc(640)) / 2);
                        assert!(y >= area.top && y + sc(724) <= pill - sc(52) - sc(8));
                        assert_eq!(
                            y,
                            ((area.bottom - sc(724)) / 2).min(keep_clear.top - sc(724))
                        );
                    }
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

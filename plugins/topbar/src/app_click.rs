//! Verify the actual result of switching a running application. At most one
//! retry, never a second toggle, relaunch or permanent topmost change.
use super::*;
use click_status::event;

pub(super) const TIMER: usize = 51;
const SETTLE_MS: u32 = 150;
const MAX_AGE: u64 = 500;
pub(super) const QUEUE_LIMIT: u64 = 900;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    First,
    Late,
    Verify,
    Observe,
    Waiting,
    Ready,
    RestoreProbe(HWND, HWND),
    RestoreReady(HWND, HWND),
}

#[derive(Clone, Copy)]
struct Pending {
    request: usize,
    window: HWND,
    identity: Option<WindowIdentity>,
    pid: u32,
    previous: HWND,
    previous_pid: u32,
    surface: HWND,
    guard: click_guard::Guard,
    started: u64,
    stage: Stage,
}

#[derive(Clone, Copy)]
pub(super) struct WindowIdentity {
    original: HWND,
    pid: u32,
    thread: u32,
    class: u32,
    monitor: HMONITOR,
    can_follow: bool,
}

enum Replacement {
    Missing,
    Unique(HWND),
    Ineligible,
}

impl WindowIdentity {
    // A valid task can change displays while restoring. A change of
    // owning thread or class, even in the same process, means a different window.
    unsafe fn same_owner(self, w: HWND) -> bool {
        let mut pid = 0;
        GetWindowThreadProcessId(w, &mut pid) == self.thread
            && pid == self.pid
            && GetClassLongW(w, GCW_ATOM) == self.class
    }

    unsafe fn matches(self, w: HWND) -> bool {
        self.same_owner(w) && MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST) == self.monitor
    }

    // Only follow an unambiguous replacement of a single task. Never infer an
    // application from a reused slot or a matching executable name alone.
    pub(super) unsafe fn capture(w: HWND) -> Option<Self> {
        Self::for_request(w).filter(|id| id.can_follow)
    }

    unsafe fn for_request(w: HWND) -> Option<Self> {
        if w.is_null() {
            return None;
        }
        let mut pid = 0;
        let thread = GetWindowThreadProcessId(w, &mut pid);
        let class = GetClassLongW(w, GCW_ATOM);
        if pid == 0 || thread == 0 || class == 0 {
            return None;
        }
        let id = Self {
            original: w,
            pid,
            thread,
            class,
            monitor: MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST),
            can_follow: false,
        };
        let unique = BTNS.with_borrow(|buttons| {
            buttons.iter().any(|b| b.wins.as_slice() == [w])
                && !buttons
                    .iter()
                    .flat_map(|b| &b.wins)
                    .any(|&other| other != w && id.matches(other))
        });
        Some(Self { can_follow: unique, ..id })
    }

    pub(super) unsafe fn replacement(self) -> Option<HWND> {
        match self.find_replacement() {
            Replacement::Unique(w) => Some(w),
            _ => None,
        }
    }

    unsafe fn find_replacement(self) -> Replacement {
        if !self.can_follow || IsWindow(self.original) != 0 {
            return Replacement::Ineligible;
        }
        let mut windows: Vec<HWND> = Vec::new();
        EnumWindows(Some(collect), (&mut windows as *mut Vec<HWND>) as LPARAM);
        let mut candidates = windows.into_iter().filter(|&w| self.matches(w));
        let Some(next) = candidates.next() else {
            return Replacement::Missing;
        };
        if candidates.next().is_some() || is_host(&exe_of(next)) {
            Replacement::Ineligible
        } else {
            Replacement::Unique(next)
        }
    }
}

pub(super) unsafe fn pressed_task(index: i32) -> Option<WindowIdentity> {
    WindowIdentity::capture(button_window(index))
}

thread_local! {
    static PENDING: Cell<Option<Pending>> = const { Cell::new(None) };
    static REQUEST: Cell<usize> = const { Cell::new(0) };
    static CLICK: Cell<Option<(HWND, HWND, u32)>> = const { Cell::new(None) };
}

unsafe fn needs_handoff(window: HWND, previous: HWND) -> bool {
    !window.is_null()
        && IsWindowVisible(window) != 0
        && (window != previous || IsIconic(window) != 0)
}

// WS_EX_NOACTIVATE suppresses WM_MOUSEACTIVATE entirely. Let Windows route
// actual left clicks to the Dock while keeping hover, system controls, picker
// and minimize clicks non-activating. Remember the app *before* the handoff.
pub(super) unsafe fn mouse_activate(surface: HWND, window: HWND) -> LRESULT {
    let previous = app_window();
    CLICK.set(None);
    if !needs_handoff(window, previous) {
        return MA_NOACTIVATE as LRESULT;
    }
    CLICK.set(Some((surface, previous, pid_of(previous))));
    MA_ACTIVATE as LRESULT
}

fn button_window(index: i32) -> HWND {
    BTNS.with_borrow(|b| {
        b.get(index as usize).and_then(|b| match b.wins.as_slice() {
            [w] => Some(*w),
            _ => None,
        })
    })
    .unwrap_or(null_mut())
}

// A click can arrive before any mouse move. Keep WM_MOUSEACTIVATE available
// when the pointer is away. Over a current task or another control keep the
// surface out of Windows' automatic choice of the next foreground window.
pub(super) unsafe fn leave(surface: HWND) {
    set_passive(surface, false);
}

pub(super) unsafe fn hover(surface: HWND, index: i32) {
    hover_target(surface, button_window(index));
}

pub(super) unsafe fn hover_target(surface: HWND, target: HWND) {
    let allow = !target.is_null() && (target != GetForegroundWindow() || IsIconic(target) != 0);
    set_passive(surface, !allow);
}

unsafe fn set_passive(surface: HWND, passive: bool) {
    let ex = GetWindowLongW(surface, GWL_EXSTYLE) as u32;
    let next = if passive {
        ex | WS_EX_NOACTIVATE
    } else {
        ex & !WS_EX_NOACTIVATE
    };
    if ex != next {
        SetWindowLongW(surface, GWL_EXSTYLE, next as i32);
    }
}

pub(super) unsafe fn button_activation(surface: HWND, index: i32) -> LRESULT {
    mouse_activate(surface, button_window(index))
}

// A stationary pointer can outlive a foreground change, icon regrouping
// or a press on another monitor. WS_EX_NOACTIVATE may then suppress
// WM_MOUSEACTIVATE. Recheck on the actual down event, before capture or
// release. Do not take focus on hover, on a timer, or for a minimize click.
pub(super) unsafe fn begin_press(surface: HWND, index: i32) -> HWND {
    begin_target(surface, button_window(index))
}

pub(super) unsafe fn begin_target(surface: HWND, target: HWND) -> HWND {
    // A rapid second press on the already active surface skips WM_MOUSEACTIVATE.
    // Retire the old request, but preserve its validated return address.
    let prior = PENDING
        .get()
        .filter(|p| p.surface == surface && p.request == REQUEST.get());
    cancel();
    let previous = app_window();
    let current = GetForegroundWindow();
    if current == surface {
        if let Some((owner, before, pid)) = CLICK.get()
            && owner == surface
            && pid_of(before) == pid
        {
            return before;
        }
        if let Some(p) = prior
            && p.previous_pid != 0
            && pid_of(p.previous) == p.previous_pid
            && IsWindowVisible(p.previous) != 0
            && IsIconic(p.previous) == 0
        {
            CLICK.set(Some((surface, p.previous, p.previous_pid)));
            event("press-inherited");
            return p.previous;
        }
        return previous;
    }
    CLICK.set(None);
    if current == previous && !current.is_null() {
        handoff(surface, target, previous, |bar| {
            SetForegroundWindow(bar) != 0
        });
    }
    previous
}

unsafe fn handoff(
    surface: HWND,
    target: HWND,
    previous: HWND,
    activate: impl FnOnce(HWND) -> bool,
) {
    if !needs_handoff(target, previous) {
        return;
    }
    set_passive(surface, false);
    CLICK.set(Some((surface, previous, pid_of(previous))));
    if activate(surface) {
        event("press-activated");
    } else {
        CLICK.set(None);
        event("press-rejected");
    }
}

pub(super) unsafe fn finish(surface: HWND) {
    if let Some((s, previous, pid)) = CLICK.get() {
        if s != surface {
            return;
        }
        CLICK.set(None);
        return_focus(s, previous, pid);
    }
}

// A failed handoff must not leave the invisible keyboard focus on the Dock.
// Never wake a minimized app or displace a third window.
unsafe fn return_focus(surface: HWND, previous: HWND, pid: u32) {
    if surface.is_null()
        || previous == surface
        || pid == 0
        || GetForegroundWindow() != surface
        || pid_of(previous) != pid
        || IsWindowVisible(previous) == 0
        || IsIconic(previous) != 0
        || IsWindowEnabled(previous) == 0
        || GetWindowLongW(previous, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE != 0
    {
        return;
    }
    let mut cloaked = 0u32;
    if DwmGetWindowAttribute(previous, 14, (&mut cloaked as *mut u32).cast(), 4) >= 0
        && cloaked != 0
    {
        return;
    }
    if GetForegroundWindow() == surface {
        event(if SetForegroundWindow(previous) != 0 {
            "return-requested"
        } else {
            "return-rejected"
        });
    }
}

unsafe fn pid_of(w: HWND) -> u32 {
    let mut pid = 0;
    GetWindowThreadProcessId(w, &mut pid);
    pid
}

pub(super) unsafe fn cancel() {
    REQUEST.set(REQUEST.get().wrapping_add(1));
    if PENDING.take().is_some() {
        KillTimer(BAR.load(Relaxed) as HWND, TIMER);
    }
}

// The existing WinEvent hook can see a reversal entirely between two timer
// ticks. Only record the two windows involved in this click, never identities.
pub(super) unsafe fn foreground_changed(w: HWND) {
    if let Some(p) = PENDING.get() {
        if now_ms().saturating_sub(p.started) <= MAX_AGE && p.unchanged() {
            if w == p.window {
                event("focus-target");
            } else if w == p.previous {
                event("focus-back");
            }
        }
    }
}

// A foreground HWND can still sit behind a non-activating overlay. Only
// consider it covered when the same unrelated window covers all five points.
unsafe fn cover(w: HWND) -> HWND {
    let mut r = RECT::default();
    if GetWindowRect(w, &mut r) == 0 || IsIconic(w) != 0 {
        return null_mut();
    }
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONULL), &mut mi) == 0 {
        return null_mut();
    }
    let (x, y) = (r.left.max(mi.rcMonitor.left), r.top.max(mi.rcMonitor.top));
    let (width, height) = (
        r.right.min(mi.rcMonitor.right) - x,
        r.bottom.min(mi.rcMonitor.bottom) - y,
    );
    if width < 20 || height < 20 {
        return null_mut();
    }
    let mut blocker: HWND = null_mut();
    for (i, j) in [(5, 5), (2, 2), (8, 2), (2, 8), (8, 8)] {
        let h = GetAncestor(
            WindowFromPoint(POINT {
                x: x + width * i / 10,
                y: y + height * j / 10,
            }),
            GA_ROOT,
        );
        if h.is_null()
            || h == w
            || GetAncestor(h, GA_ROOTOWNER) == GetAncestor(w, GA_ROOTOWNER)
            || pid_of(h) == std::process::id()
            || !blocker.is_null() && blocker != h
        {
            return null_mut();
        }
        blocker = h;
    }
    blocker
}

pub(super) unsafe fn covered(w: HWND) -> bool {
    !cover(w).is_null()
}

unsafe fn uncover(w: HWND) {
    let above = cover(w);
    if above.is_null() {
        return;
    }
    if GetWindowLongW(above, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0
        && GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST == 0
    {
        return;
    }
    event("raise-z-order");
    SetWindowPos(
        w,
        HWND_TOP,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
    );
}

fn due(stage: Stage) -> u64 {
    match stage {
        Stage::First => SETTLE_MS as u64,
        Stage::Late => 360,
        Stage::Verify => 180,
        Stage::Observe => 1100,
        Stage::Waiting | Stage::RestoreProbe(..) => QUEUE_LIMIT,
        Stage::Ready | Stage::RestoreReady(..) => 0,
    }
}

unsafe fn schedule(bar: HWND, p: Pending) {
    // Window calls can dispatch another click before the old handler returns.
    // Reject the old request before it can replace either the timer or payload.
    if p.request != REQUEST.get() {
        return;
    }
    let remaining = due(p.stage)
        .saturating_sub(now_ms().saturating_sub(p.started))
        .max(1);
    if SetTimer(bar, TIMER, remaining as u32, None) != 0 {
        PENDING.set(Some(p));
    }
}

// WM_NULL is a queue barrier, not an activation. Its completion is delivered
// on this thread. A late completion must never act on a newer click.
unsafe extern "system" fn responsive(_: HWND, _: u32, request: usize, _: LRESULT) {
    let Some(mut p) = PENDING.get() else { return };
    if p.request != request || REQUEST.get() != request || p.stage != Stage::Waiting {
        return;
    }
    let bar = BAR.load(Relaxed) as HWND;
    if bar.is_null() {
        return;
    }
    let elapsed = now_ms().saturating_sub(p.started);
    if elapsed >= QUEUE_LIMIT {
        return;
    }
    event("queue-ready");
    p.stage = if elapsed < due(Stage::Late) {
        Stage::First
    } else {
        Stage::Ready
    };
    schedule(bar, p);
}

// Keep the callback free of window actions. The timer rechecks the foreground,
// target, input generation and deadline before dispatching any restore.
unsafe extern "system" fn restore_responsive(w: HWND, _: u32, request: usize, _: LRESULT) {
    let Some(mut p) = PENDING.get() else { return };
    let Stage::RestoreProbe(target, fg) = p.stage else {
        return;
    };
    let bar = BAR.load(Relaxed) as HWND;
    if request != p.request
        || request != REQUEST.get()
        || target != w
        || bar.is_null()
        || now_ms().saturating_sub(p.started) >= QUEUE_LIMIT
    {
        return;
    }
    p.stage = Stage::RestoreReady(target, fg);
    schedule(bar, p);
}

pub(super) unsafe fn raise(w: HWND) {
    cancel();
    let request = REQUEST.get();
    let pid = pid_of(w);
    if pid == 0 {
        // Leave the original click intact so finish() can restore focus.
        event("window-gone");
        return;
    }
    let current = GetForegroundWindow();
    let (surface, previous, previous_pid) = match CLICK.take() {
        Some((surface, previous, pid)) if current == surface && pid_of(previous) == pid => {
            event("click-activated");
            (surface, previous, pid)
        }
        _ => (null_mut(), current, 0),
    };
    event(if IsIconic(w) != 0 {
        "restore"
    } else if IsWindowEnabled(w) == 0 {
        "dialog"
    } else {
        "raise"
    });
    let identity = WindowIdentity::for_request(w);
    let started = now_ms();
    // A successful cross-queue request need not be observable yet. Never join
    // another application's input queue, inject Alt or call SetFocus on its HWND.
    if request != REQUEST.get() {
        return;
    }
    let guard = click_guard::Guard::begin();
    restore_for_activation(w);
    let target = activation_target(w);
    if request != REQUEST.get() {
        return;
    }
    let mut stage = Stage::First;
    if GetForegroundWindow() == target {
        uncover(target);
    } else if GetWindowThreadProcessId(target, null_mut())
        == windows_sys::Win32::System::Threading::GetCurrentThreadId()
    {
        // Only our own windows can use the local focus helper.
        force_fg(target);
    } else if SetForegroundWindow(target) != 0 {
        event("requested");
    } else {
        event("request-rejected");
        if SendMessageCallbackW(target, WM_NULL, 0, 0, Some(responsive), request) != 0 {
            stage = Stage::Waiting;
        }
    }
    let bar = BAR.load(Relaxed) as HWND;
    if bar.is_null() {
        return;
    }
    if let Some(guard) = guard {
        schedule(
            bar,
            Pending {
                request,
                window: w,
                identity,
                pid,
                previous,
                previous_pid,
                surface,
                guard,
                started,
                stage,
            },
        );
    }
}

impl Pending {
    fn unchanged(self) -> bool {
        self.request == REQUEST.get() && self.guard.unchanged()
    }

    fn should_retry(self, now: u64, fg: HWND, pid: u32, unchanged: bool) -> bool {
        let limit = match self.stage {
            Stage::First | Stage::Late => MAX_AGE,
            Stage::Ready => QUEUE_LIMIT,
            _ => return false,
        };
        now.saturating_sub(self.started) <= limit
            && (fg == self.previous || (!self.surface.is_null() && fg == self.surface))
            && pid == self.pid
            && unchanged
    }
}

pub(super) unsafe fn check(bar: HWND) {
    KillTimer(bar, TIMER);
    let Some(p) = PENDING.take() else { return };
    if p.request != REQUEST.get() {
        return;
    }
    check_pending(bar, p);
    // A rescheduled check still owns the handoff. A newer click or input
    // cancels the old one even when a callback ran during verification.
    if !p.surface.is_null()
        && PENDING.get().is_none()
        && GetForegroundWindow() == p.surface
        && p.unchanged()
        && GetAsyncKeyState(VK_LBUTTON as i32) >= 0
    {
        return_focus(p.surface, p.previous, p.previous_pid);
    }
}

unsafe fn check_pending(bar: HWND, mut p: Pending) {
    let elapsed = now_ms().saturating_sub(p.started);
    if elapsed < due(p.stage) {
        schedule(bar, p);
        return;
    }
    if pid_of(p.window) != p.pid || IsWindowVisible(p.window) == 0 {
        if matches!(p.stage, Stage::First | Stage::Late) && elapsed <= MAX_AGE && p.unchanged() {
            if let Some(id) = p.identity {
                let replacement = id.find_replacement();
                let fg = GetForegroundWindow();
                if !p.unchanged() || GetAsyncKeyState(VK_LBUTTON as i32) < 0 {
                    event("new-input");
                    return;
                }
                match replacement {
                    Replacement::Missing
                        if p.stage == Stage::First && p.should_retry(now_ms(), fg, p.pid, true) =>
                    {
                        // A splash can disappear before its main window is published.
                        // Reuse the existing late tick, without extending the deadline.
                        event("awaiting-replacement");
                        p.stage = Stage::Late;
                        schedule(bar, p);
                        return;
                    }
                    Replacement::Unique(next)
                        if id.matches(next)
                            && (fg == next || p.should_retry(now_ms(), fg, pid_of(next), true)) =>
                    {
                        event("window-replaced");
                        if IsIconic(next) != 0 {
                            restore_for_activation(next);
                        }
                        let target = activation_target(next);
                        let current = GetForegroundWindow();
                        if !p.unchanged()
                            || !id.matches(next)
                            || (current != fg && current != next && current != target)
                        {
                            return;
                        }
                        if current != target {
                            SetForegroundWindow(target);
                        }
                        p.window = next;
                        p.identity = None;
                        p.stage = Stage::Verify;
                        p.started = now_ms();
                        schedule(bar, p);
                        return;
                    }
                    _ => {}
                }
            }
        }
        event("window-gone");
        return;
    }
    if p.identity.is_some_and(|id| !id.same_owner(p.window)) {
        event("window-reused");
        return;
    }
    let target = activation_target(p.window);
    let fg = GetForegroundWindow();
    let mut cloaked = 0u32;
    if DwmGetWindowAttribute(target, 14, (&mut cloaked as *mut u32).cast(), 4) == 0 && cloaked != 0
    {
        event("cloaked");
        return;
    }
    if IsWindowEnabled(target) == 0
        || GetWindowLongW(target, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE != 0
    {
        event("not-activatable");
        return;
    }
    if fg == target && IsIconic(target) == 0 {
        if covered(target) {
            if matches!(p.stage, Stage::First | Stage::Late) && elapsed <= MAX_AGE && p.unchanged()
            {
                uncover(target);
            }
            let above = cover(target);
            if !above.is_null() {
                if p.stage == Stage::First {
                    p.stage = Stage::Late;
                    schedule(bar, p);
                    return;
                }
                if GetWindowLongW(above, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0
                    && GetWindowLongW(target, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST == 0
                {
                    event("blocked-by-topmost");
                    if p.unchanged() && !TIPWND.get().is_null() {
                        let mut pt = POINT::default();
                        GetCursorPos(&mut pt);
                        let tip = t!("Окно перекрыто закреплённым окном", "An always-on-top window is covering this app", ja:"最前面のウィンドウに隠れています", pt:"Uma janela sempre no topo cobre o aplicativo", zh:"有置顶窗口挡住了这个应用");
                        show_tip(tip.into(), if vert() { pt.y } else { pt.x });
                        SetTimer(bar, 6, 2400, None);
                    }
                } else {
                    event("foreground-covered");
                }
                return;
            }
        }
        if p.stage == Stage::First && p.unchanged() {
            p.stage = Stage::Late;
            schedule(bar, p);
        } else {
            event("foreground");
        }
        return;
    }
    if p.stage == Stage::Waiting {
        event("queue-timeout");
        return;
    }
    if p.stage == Stage::Observe {
        event(if IsIconic(target) != 0 {
            "still-minimized"
        } else {
            "switch-unconfirmed"
        });
        return;
    }
    if p.stage == Stage::Verify {
        event("not-foreground-after-retry");
        return;
    }
    if !p.unchanged() || GetAsyncKeyState(VK_LBUTTON as i32) < 0 {
        event("new-input");
        return;
    }
    if let Stage::RestoreReady(probed, previous) = p.stage {
        if target == probed
            && fg == previous
            && elapsed <= QUEUE_LIMIT
            && IsIconic(target) != 0
            && pid_of(p.window) == p.pid
            && GetForegroundWindow() == fg
            && p.unchanged()
        {
            event("restore-fallback");
            show_app_window(target, SW_RESTORE);
        }
        p.stage = Stage::Observe;
        schedule(bar, p);
        return;
    }
    if matches!(p.stage, Stage::RestoreProbe(..)) {
        event("restore-probe-timeout");
        p.stage = Stage::Observe;
        schedule(bar, p);
        return;
    }
    if IsIconic(target) != 0
        && matches!(p.stage, Stage::Late | Stage::Ready)
        && (fg == target || fg == p.previous || (!p.surface.is_null() && fg == p.surface))
        && elapsed < QUEUE_LIMIT
    {
        // Some custom windows consume SC_RESTORE. Wait asynchronously for
        // their queue, publishing first because local callbacks can run inline.
        p.stage = Stage::RestoreProbe(target, fg);
        schedule(bar, p);
        if PENDING
            .get()
            .is_some_and(|current| current.request == p.request && current.stage == p.stage)
            && SendMessageCallbackW(target, WM_NULL, 0, 0, Some(restore_responsive), p.request) == 0
        {
            event("restore-probe-rejected");
            p.stage = Stage::Observe;
            schedule(bar, p);
        }
        return;
    }
    if (fg.is_null() && (!p.previous.is_null() || p.stage == Stage::First)) || IsIconic(target) != 0
    {
        // The foreign thread may not have pumped its queue yet. A second
        // restore could activate the app long after the user has moved on.
        event("awaiting-window");
        p.stage = if p.stage == Stage::First {
            Stage::Late
        } else {
            Stage::Observe
        };
        schedule(bar, p);
        return;
    }
    // A transient window can still be between the target and the original
    // foreground on the first tick. Observe only; never displace a third app.
    if fg != p.previous && fg != p.surface && p.stage == Stage::First {
        event("intermediate-foreground");
        p.stage = Stage::Late;
        schedule(bar, p);
        return;
    }
    if !p.should_retry(
        now_ms(),
        GetForegroundWindow(),
        pid_of(p.window),
        p.unchanged(),
    ) || (fg == p.previous
        && !p.previous.is_null()
        && (IsWindow(p.previous) == 0 || IsIconic(p.previous) != 0))
    {
        event(if fg != p.previous {
            "different-foreground"
        } else {
            "expired"
        });
        return;
    }
    event("retry");
    if SetForegroundWindow(target) == 0 {
        event("retry-rejected");
    }
    p.stage = Stage::Verify;
    p.started = now_ms();
    schedule(bar, p);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_validates_the_owner_even_without_a_unique_replacement() {
        unsafe {
            let w = CreateWindowExW(WS_EX_TOOLWINDOW, wide("Static").as_ptr(), null(), WS_POPUP,
                0, 0, 1, 1, null_mut(), null_mut(), GetModuleHandleW(null()), null());
            assert!(!w.is_null());
            let id = WindowIdentity::for_request(w).unwrap();
            assert!(!id.can_follow);
            assert!(id.same_owner(w));
            assert!(!WindowIdentity { class: id.class + 1, ..id }.same_owner(w));
            assert!(!WindowIdentity { thread: 0, ..id }.same_owner(w));
            assert!(WindowIdentity { monitor: null_mut(), ..id }.same_owner(w));
            DestroyWindow(w);
            assert!(!id.same_owner(w));
            assert!(matches!(id.find_replacement(), Replacement::Ineligible));
        }
    }

    #[test]
    fn late_verification_cannot_replace_a_newer_click() {
        unsafe {
            let bar = CreateWindowExW(
                0,
                wide("Static").as_ptr(),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!bar.is_null());
            let old = Pending {
                request: REQUEST.get(),
                window: 1 as HWND,
                identity: None,
                pid: 7,
                previous: null_mut(),
                previous_pid: 0,
                surface: null_mut(),
                guard: click_guard::Guard::begin().unwrap(),
                started: now_ms(),
                stage: Stage::Late,
            };
            // The timer already took the old request. A second press
            // arrives while the first handler is inside a window call.
            cancel();
            let new = Pending {
                request: REQUEST.get(),
                window: 2 as HWND,
                stage: Stage::First,
                ..old
            };
            schedule(bar, new);
            assert_eq!(PENDING.get().unwrap().window, new.window);
            schedule(bar, old);
            let remaining = PENDING.take().unwrap();
            KillTimer(bar, TIMER);
            DestroyWindow(bar);
            assert_eq!(
                remaining.window, new.window,
                "the old timer overwrote the new request"
            );
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn shell_panel_entry_cancels_old_retries_without_moving_the_panel() {
        unsafe {
            let make = |x| {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    wide("Static").as_ptr(),
                    wide("Panel observation test").as_ptr(),
                    WS_POPUP,
                    x,
                    60,
                    400,
                    320,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                )
            };
            let bar = make(-800);
            // When a real shell panel already owns the foreground, exercise the
            // native observer directly without asking Windows to move focus.
            let native = win_reveal::panel_foreground();
            let fg = GetForegroundWindow();
            // After dismissal Windows 10 may leave a cloaked SearchApp
            // foreground. Do not force it to yield or destroy a shell HWND.
            // First check the real observer, then replay opening this host.
            let cached = !native && !fg.is_null() && win_reveal::is_start(&exe_of(fg));
            let panel = if native || cached { fg } else { make(80) };
            assert!(!bar.is_null() && !panel.is_null());
            let old = BAR.swap(bar as isize, Relaxed);
            if cached {
                assert!(!win_reveal::active(bar));
                assert_eq!(GetForegroundWindow(), fg);
            }
            if !native && !cached {
                ShowWindow(panel, SW_SHOWNOACTIVATE);
                force_fg(panel);
            }
            assert_eq!(GetForegroundWindow(), panel);
            let observe = || {
                if native {
                    win_reveal::active(bar)
                } else {
                    win_reveal::observe_panel(bar, panel)
                }
            };
            eprintln!("visible shell={native}, cached foreground={cached}");
            let rect = || {
                let mut r = RECT::default();
                assert_ne!(GetWindowRect(panel, &mut r), 0);
                (r.left, r.top, r.right, r.bottom)
            };
            let before = rect();
            let request = REQUEST.get();
            let p = Pending {
                request,
                window: bar,
                identity: None,
                pid: pid_of(bar),
                previous: panel,
                previous_pid: pid_of(panel),
                surface: null_mut(),
                guard: click_guard::Guard::begin().unwrap(),
                stage: Stage::Waiting,
                started: now_ms(),
            };
            schedule(bar, p);
            assert!(PENDING.get().is_some());
            assert_ne!(SetTimer(bar, 2, 500, None), 0);
            assert!(observe());
            assert!(PENDING.get().is_none());
            assert_eq!(KillTimer(bar, 2), 0, "old preview timer survived");
            responsive(bar, WM_NULL, request, 0);
            assert!(PENDING.get().is_none());
            let serial = REQUEST.get();
            for _ in 0..20 {
                assert!(observe());
                assert_eq!(rect(), before);
                assert_eq!(GetForegroundWindow(), panel);
                assert_eq!(REQUEST.get(), serial);
            }
            assert!(!win_reveal::observe_panel(bar, null_mut()));
            assert_eq!(rect(), before);
            BAR.store(old, Relaxed);
            if !native && !cached {
                DestroyWindow(panel);
            }
            DestroyWindow(bar);
        }
    }

    #[test]
    #[ignore = "requires a foreground-capable interactive Windows desktop"]
    fn cross_process_task_raises_minimizes_and_restores() {
        use std::time::{Duration, Instant};
        const CHILD: &str = "WINRUST_TEST_TASK_WINDOW";
        unsafe {
            let make = |ex, title: &str| {
                let h = CreateWindowExW(
                    ex,
                    wide("Static").as_ptr(),
                    wide(title).as_ptr(),
                    WS_POPUP | WS_CAPTION,
                    220,
                    220,
                    250,
                    130,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                );
                assert!(!h.is_null());
                ShowWindow(h, SW_SHOWNOACTIVATE);
                h
            };
            let pump = |bar: HWND, done: &dyn Fn() -> bool, limit| {
                let start = Instant::now();
                while !done() && start.elapsed() < limit {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        if !bar.is_null()
                            && msg.hwnd == bar
                            && msg.message == WM_TIMER
                            && msg.wParam == TIMER
                        {
                            check(bar);
                        } else {
                            DispatchMessageW(&msg);
                        }
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                assert!(done(), "timed out after {limit:?}");
            };
            if std::env::var_os(CHILD).is_some() {
                let w = make(0, &format!("WinRust test task {}", std::process::id()));
                pump(null_mut(), &|| IsWindow(w) == 0, Duration::from_secs(10));
                let next = make(0, &format!("WinRust successor {}", std::process::id()));
                ShowWindow(next, SW_SHOWMINNOACTIVE);
                pump(null_mut(), &|| IsWindow(next) == 0, Duration::from_secs(5));
                return;
            }
            let cover = make(0, "Dock cover");
            let bar = make(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, "Dock surface");
            force_fg(cover);
            assert_eq!(GetForegroundWindow(), cover);
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--ignored",
                    "--exact",
                    "app_click::tests::cross_process_task_raises_minimizes_and_restores",
                ])
                .env(CHILD, "1")
                .creation_flags(NO_WINDOW)
                .spawn()
                .unwrap();
            let name = wide(&format!("WinRust test task {}", child.id()));
            let find = || FindWindowW(wide("Static").as_ptr(), name.as_ptr());
            pump(
                bar,
                &|| IsWindowVisible(find()) != 0,
                Duration::from_secs(3),
            );
            let w = find();
            assert_eq!(pid_of(w), child.id());
            assert_ne!(pid_of(w), std::process::id());
            let old = BAR.swap(bar as isize, Relaxed);
            BTNS.set(vec![
                Btn {
                    pin: None,
                    wins: vec![],
                    icon: null_mut(),
                    mon: 0,
                },
                Btn {
                    pin: None,
                    wins: vec![w],
                    icon: null_mut(),
                    mon: 0,
                },
            ]);
            // Drive the same handoff as WM_MOUSEACTIVATE, down and release.
            // Never inject input into the user's desktop.
            for (i, minimize) in [false, true, false, true, false].into_iter().enumerate() {
                // No physical click grants this test process the foreground.
                // After minimizing, Explorer may select an unrelated program.
                // Re-establish the test cover before simulating WM_MOUSEACTIVATE.
                if !minimize && GetForegroundWindow() != cover {
                    force_fg(cover);
                    assert_eq!(GetForegroundWindow(), cover, "test cover did not acquire focus");
                }
                hover(bar, 1);
                let activation = button_activation(bar, 1);
                if minimize {
                    assert_eq!(activation, MA_NOACTIVATE as isize);
                } else {
                    assert_eq!(activation, MA_ACTIVATE as isize);
                    assert_ne!(SetForegroundWindow(bar), 0);
                }
                let previous = begin_press(bar, 1);
                click_from(1, true, false, previous);
                finish(bar);
                pump(
                    bar,
                    &|| {
                        if minimize {
                            IsIconic(w) != 0 && GetForegroundWindow() != w
                        } else {
                            IsIconic(w) == 0
                                && GetForegroundWindow() == w
                                && PENDING.get().is_none()
                        }
                    },
                    Duration::from_millis(1600),
                );
                eprintln!(
                    "cross-process click {i}: minimized={}, foreground={}",
                    IsIconic(w) != 0,
                    GetForegroundWindow() == w
                );
            }
            // Exercise the asynchronous restore on a different process's input queue.
            cancel();
            let id = WindowIdentity::capture(w).unwrap();
            force_fg(cover);
            assert_ne!(PostMessageW(w, WM_CLOSE, 0, 0), 0);
            let name = wide(&format!("WinRust successor {}", child.id()));
            let successor = || FindWindowW(wide("Static").as_ptr(), name.as_ptr());
            pump(bar, &|| IsIconic(successor()) != 0, Duration::from_secs(2));
            let next = successor();
            assert_eq!(pid_of(next), child.id());
            assert_eq!(GetForegroundWindow(), cover);
            let pending = Pending {
                request: REQUEST.get(),
                window: w,
                identity: Some(id),
                pid: id.pid,
                previous: cover,
                previous_pid: pid_of(cover),
                surface: null_mut(),
                guard: click_guard::Guard::begin().unwrap(),
                started: now_ms() - due(Stage::First),
                stage: Stage::First,
            };
            PENDING.set(Some(pending));
            check(bar);
            pump(
                bar,
                &|| IsIconic(next) == 0 && GetForegroundWindow() == next && PENDING.get().is_none(),
                Duration::from_secs(2),
            );
            eprintln!("cross-process successor restored and foreground");
            assert_ne!(PostMessageW(next, WM_CLOSE, 0, 0), 0);
            BAR.store(old, Relaxed);
            BTNS.set(Vec::new());
            assert!(child.wait().unwrap().success());
            DestroyWindow(bar);
            DestroyWindow(cover);
        }
    }

    #[test]
    fn stationary_press_rechecks_passive_surface_without_stealing_other_clicks() {
        unsafe {
            let make = || {
                let w = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    wide("Static").as_ptr(),
                    null(),
                    WS_POPUP,
                    -200,
                    -200,
                    1,
                    1,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null(),
                );
                assert!(!w.is_null());
                ShowWindow(w, SW_SHOWNOACTIVATE);
                w
            };
            let (bar, front, target) = (make(), make(), make());
            let button = |wins| Btn {
                pin: None,
                wins,
                icon: null_mut(),
                mon: 0,
            };
            BTNS.set(vec![
                button(vec![]),
                button(vec![front]),
                button(vec![front, target]),
            ]);
            for i in [NONE, CLOCK, 0, 1, 2] {
                handoff(bar, button_window(i), front, |_| {
                    panic!("unexpected focus request")
                });
            }
            // The same physical slot now represents a different application.
            BTNS.with_borrow_mut(|b| b[1].wins = vec![target]);
            let mut attempts = 0;
            handoff(bar, button_window(1), front, |surface| {
                attempts += 1;
                assert_eq!(surface, bar);
                assert_eq!(
                    GetWindowLongW(bar, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE,
                    0
                );
                true
            });
            assert_eq!(CLICK.take(), Some((bar, front, pid_of(front))));
            handoff(bar, button_window(1), front, |_| {
                attempts += 1;
                false
            });
            assert_eq!(attempts, 2);
            assert!(CLICK.get().is_none());
            ShowWindow(target, SW_HIDE);
            handoff(bar, button_window(1), front, |_| panic!("hidden task"));
            BTNS.set(vec![]);
            for w in [bar, front, target] {
                DestroyWindow(w);
            }
        }
    }

    #[test]
    #[ignore = "requires a foreground-capable interactive Windows desktop"]
    fn replacement_restores_a_minimized_task_even_after_a_startup_gap() {
        unsafe {
            let make = |ex| {
                let w = CreateWindowExW(
                    ex,
                    wide("Static").as_ptr(),
                    wide("Dock startup test").as_ptr(),
                    WS_POPUP | WS_CAPTION | WS_MINIMIZEBOX,
                    270,
                    270,
                    230,
                    110,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                );
                assert!(!w.is_null());
                ShowWindow(w, SW_SHOWNOACTIVATE);
                w
            };
            let cover = make(WS_EX_TOOLWINDOW);
            for delayed in [false, true] {
                let original = make(WS_EX_APPWINDOW);
                BTNS.set(vec![Btn {
                    pin: None,
                    wins: vec![original],
                    icon: null_mut(),
                    mon: 0,
                }]);
                let identity = WindowIdentity::capture(original).unwrap();
                DestroyWindow(original);
                force_fg(cover);
                let mut p = Pending {
                    request: REQUEST.get(),
                    window: original,
                    identity: Some(identity),
                    pid: identity.pid,
                    previous: cover,
                    previous_pid: pid_of(cover),
                    surface: null_mut(),
                    guard: click_guard::Guard::begin().unwrap(),
                    started: now_ms() - due(Stage::First),
                    stage: Stage::First,
                };
                if delayed {
                    PENDING.set(Some(p));
                    check(cover);
                    p = PENDING
                        .take()
                        .expect("allow the new main window time to appear");
                    assert!(p.stage == Stage::Late);
                    p.started = now_ms() - due(Stage::Late);
                }
                let next = make(WS_EX_APPWINDOW);
                ShowWindow(next, SW_SHOWMINNOACTIVE);
                assert_ne!(IsIconic(next), 0);
                assert_eq!(identity.replacement(), Some(next));
                assert_eq!(GetForegroundWindow(), cover);
                let other = make(WS_EX_TOOLWINDOW);
                force_fg(other);
                PENDING.set(Some(p));
                check(cover);
                assert!(
                    IsIconic(next) != 0
                        && GetForegroundWindow() == other
                        && PENDING.get().is_none()
                );
                force_fg(cover);
                DestroyWindow(other);
                PENDING.set(Some(p));
                check(cover);
                let raised = GetForegroundWindow() == next && IsIconic(next) == 0;
                let verify = PENDING
                    .take()
                    .is_some_and(|check| check.window == next && check.stage == Stage::Verify);
                KillTimer(cover, TIMER);
                DestroyWindow(next);
                assert!(
                    raised && verify,
                    "delayed={delayed} raised={raised} verify={verify}"
                );
            }
            BTNS.set(Vec::new());
            DestroyWindow(cover);
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn only_rebind_a_destroyed_window_with_a_unique_replacement() {
        unsafe {
            let make = || {
                let w = CreateWindowExW(
                    WS_EX_APPWINDOW,
                    wide("Static").as_ptr(),
                    wide("Dock replacement test").as_ptr(),
                    WS_POPUP | WS_CAPTION,
                    275,
                    275,
                    230,
                    110,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                );
                assert!(!w.is_null());
                ShowWindow(w, SW_SHOWNOACTIVATE);
                w
            };
            let original = make();
            let button = |wins| Btn {
                pin: None,
                wins,
                icon: null_mut(),
                mon: 0,
            };
            BTNS.set(vec![button(vec![original])]);
            let id = WindowIdentity::capture(original).unwrap();
            let replacement = make();
            assert!(id.replacement().is_none(), "the original is still live");
            BTNS.set(vec![button(vec![original, replacement])]);
            assert!(WindowIdentity::capture(original).is_none());
            DestroyWindow(original);
            assert_eq!(id.replacement(), Some(replacement));
            assert!(WindowIdentity { pid: 0, ..id }.replacement().is_none());
            let ambiguous = make();
            assert!(id.replacement().is_none());
            BTNS.set(Vec::new());
            DestroyWindow(ambiguous);
            DestroyWindow(replacement);
        }
    }

    #[test]
    #[ignore = "requires a foreground-capable interactive Windows desktop"]
    fn only_a_single_background_task_can_take_a_click_and_cancelling_returns_focus() {
        unsafe {
            let make = |extra| {
                let w = CreateWindowExW(
                    WS_EX_TOOLWINDOW | extra,
                    wide("Static").as_ptr(),
                    wide("Dock input handoff test").as_ptr(),
                    WS_POPUP | WS_CAPTION,
                    205,
                    195,
                    270,
                    160,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                );
                assert!(!w.is_null());
                ShowWindow(w, SW_SHOWNOACTIVATE);
                w
            };
            let (front, target, bar) = (make(0), make(0), make(WS_EX_NOACTIVATE));
            let button = |wins| Btn {
                pin: None,
                wins,
                icon: null_mut(),
                mon: 0,
            };
            BTNS.set(vec![
                button(vec![]),
                button(vec![front]),
                button(vec![target]),
                button(vec![front, target]),
            ]);
            force_fg(front);
            assert_eq!(
                GetForegroundWindow(),
                front,
                "test setup: foreground unavailable before hover"
            );
            let passive = || GetWindowLongW(bar, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE != 0;
            for i in [NONE, CLOCK, 0, 1, 3] {
                hover(bar, i);
                assert!(passive());
                assert_eq!(
                    button_activation(bar, i),
                    MA_NOACTIVATE as isize,
                    "button {i}"
                );
            }
            hover(bar, 2);
            assert!(!passive());
            assert_eq!(GetForegroundWindow(), front, "hover must not change focus");
            assert_eq!(button_activation(bar, 2), MA_ACTIVATE as isize);
            force_fg(bar);
            finish(bar);
            assert_eq!(GetForegroundWindow(), front);
            button_activation(bar, 2);
            force_fg(target);
            finish(bar);
            assert_eq!(
                GetForegroundWindow(),
                target,
                "do not undo a completed switch"
            );
            // A rejected retry leaves no CLICK for finish() to consume.
            // Only the terminal check can give the original app focus back.
            let rejected = || Pending {
                request: REQUEST.get(),
                window: target,
                identity: None,
                pid: pid_of(target),
                previous: front,
                previous_pid: pid_of(front),
                surface: bar,
                guard: click_guard::Guard::begin().unwrap(),
                stage: Stage::Verify,
                started: now_ms() - due(Stage::Verify),
            };
            force_fg(bar);
            assert_eq!(GetForegroundWindow(), bar);
            PENDING.set(Some(rejected()));
            check(bar);
            assert_eq!(GetForegroundWindow(), front, "Dock retained keyboard focus");
            // A second press can arrive while the first handoff is waiting
            // for a foreign queue. Windows does not reactivate an active bar.
            force_fg(bar);
            let old_bar = BAR.swap(bar as isize, Relaxed);
            PENDING.set(Some(rejected()));
            let before = begin_press(bar, 2);
            finish(bar);
            assert_eq!(
                GetForegroundWindow(),
                front,
                "repeat click left focus on Dock"
            );
            assert_eq!(before, front);
            assert!(PENDING.get().is_none());
            force_fg(bar);
            PENDING.set(Some(Pending {
                previous_pid: u32::MAX,
                ..rejected()
            }));
            begin_press(bar, 2);
            finish(bar);
            assert_eq!(GetForegroundWindow(), bar, "stale return process");
            PENDING.set(Some(Pending {
                surface: target,
                ..rejected()
            }));
            begin_press(bar, 2);
            finish(bar);
            assert_eq!(GetForegroundWindow(), bar, "another surface's handoff");
            PENDING.set(Some(rejected()));
            begin_press(bar, 2);
            force_fg(target);
            finish(bar);
            assert_eq!(
                GetForegroundWindow(),
                target,
                "a completed switch was reversed"
            );
            BAR.store(old_bar, Relaxed);
            force_fg(bar);
            PENDING.set(Some(Pending {
                previous_pid: u32::MAX,
                ..rejected()
            }));
            check(bar);
            assert_eq!(GetForegroundWindow(), bar, "mismatched previous process");
            PENDING.set(Some(Pending {
                started: now_ms(),
                ..rejected()
            }));
            check(bar);
            assert!(PENDING.take().is_some());
            KillTimer(bar, TIMER);
            assert_eq!(GetForegroundWindow(), bar, "verification is not finished");
            let other = make(0);
            force_fg(other);
            PENDING.set(Some(rejected()));
            check(bar);
            assert_eq!(GetForegroundWindow(), other, "third app lost focus");
            DestroyWindow(other);
            force_fg(bar);
            CLICK.set(Some((bar, front, pid_of(front))));
            raise(null_mut());
            finish(bar);
            assert_eq!(
                GetForegroundWindow(),
                front,
                "target disappeared before raise"
            );
            hover(bar, NONE);
            assert!(passive());
            BTNS.set(Vec::new());
            for h in [bar, target, front] {
                DestroyWindow(h);
            }
        }
    }

    #[test]
    #[ignore = "requires a foreground-capable interactive Windows desktop"]
    fn delayed_restore_probe_recovers_without_blocking_or_stealing_focus() {
        use std::time::{Duration, Instant};
        unsafe {
            let make = || {
                let h = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    wide("Static").as_ptr(),
                    wide("Dock restore probe").as_ptr(),
                    WS_POPUP | WS_CAPTION | WS_MINIMIZEBOX,
                    240,
                    240,
                    220,
                    110,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                );
                assert!(!h.is_null());
                ShowWindow(h, SW_SHOWNOACTIVATE);
                h
            };
            let bar = make();
            let old = BAR.swap(bar as isize, Relaxed);
            let other = make();
            for case in ["cancelled", "expired", "switched", "responsive"] {
                force_fg(bar);
                let (tx, rx) = std::sync::mpsc::channel();
                let (resume, pause) = std::sync::mpsc::channel();
                let worker = thread::spawn(move || {
                    let w = make();
                    ShowWindow(w, SW_SHOWMINNOACTIVE);
                    tx.send(w as usize).unwrap();
                    pause.recv_timeout(Duration::from_secs(3)).unwrap();
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        if msg.message == WM_APP {
                            break;
                        }
                        DispatchMessageW(&msg);
                    }
                    DestroyWindow(w);
                });
                let w = rx.recv_timeout(Duration::from_secs(3)).unwrap() as HWND;
                assert_ne!(IsIconic(w), 0);
                assert_eq!(GetForegroundWindow(), bar);
                let pending = Pending {
                    request: REQUEST.get(),
                    window: w,
                    identity: None,
                    pid: pid_of(w),
                    previous: bar,
                    previous_pid: pid_of(bar),
                    surface: null_mut(),
                    guard: click_guard::Guard::begin().unwrap(),
                    stage: Stage::Late,
                    started: now_ms() - due(Stage::Late),
                };
                PENDING.set(Some(pending));
                let start = Instant::now();
                check(bar);
                let elapsed = start.elapsed();
                let mut waiting = PENDING.get().expect("queue probe was not scheduled");
                assert!(waiting.stage == Stage::RestoreProbe(w, bar));
                match case {
                    "cancelled" => cancel(),
                    "expired" => {
                        waiting.started = now_ms() - QUEUE_LIMIT;
                        PENDING.set(Some(waiting));
                    }
                    "switched" => force_fg(other),
                    _ => {}
                }
                thread::sleep(Duration::from_millis(80));
                resume.send(()).unwrap();
                let mut msg = MSG::default();
                while start.elapsed() < Duration::from_millis(480) {
                    while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        if msg.hwnd == bar && msg.message == WM_TIMER && msg.wParam == TIMER {
                            check(bar);
                        } else {
                            DispatchMessageW(&msg);
                        }
                    }
                    if case == "responsive" && IsIconic(w) == 0 && GetForegroundWindow() == w {
                        break;
                    }
                    thread::sleep(Duration::from_millis(4));
                }
                let iconic = IsIconic(w) != 0;
                let focused = GetForegroundWindow() == w;
                let stayed = GetForegroundWindow() == if case == "switched" { other } else { bar };
                cancel();
                PostMessageW(w, WM_APP, 0, 0);
                worker.join().unwrap();
                eprintln!(
                    "restore probe {elapsed:?} case={case} iconic={iconic} focused={focused}"
                );
                assert_eq!(iconic, case != "responsive");
                assert_eq!(focused, case == "responsive");
                assert_eq!(stayed, case != "responsive");
            }
            DestroyWindow(other);
            BAR.store(old, Relaxed);
            DestroyWindow(bar);
        }
    }

    #[test]
    #[ignore = "requires a foreground-capable interactive Windows desktop"]
    fn slow_foreign_queue_does_not_block_the_dock() {
        use std::time::{Duration, Instant};
        unsafe {
            let make = || {
                let h = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    wide("Static").as_ptr(),
                    wide("Dock queue test").as_ptr(),
                    WS_POPUP | WS_CAPTION,
                    260,
                    260,
                    210,
                    110,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                );
                assert!(!h.is_null());
                ShowWindow(h, SW_SHOWNOACTIVATE);
                h
            };
            let cover = make();
            let old_bar = BAR.swap(cover as isize, Relaxed);
            let mut results = Vec::new();
            for mode in [SW_SHOWNOACTIVATE, SW_SHOWMINNOACTIVE, SW_SHOWMAXIMIZED] {
                force_fg(cover);
                assert_eq!(
                    GetForegroundWindow(),
                    cover,
                    "test setup: foreground unavailable before worker startup"
                );
                let (tx, rx) = std::sync::mpsc::channel();
                let (start, wait) = std::sync::mpsc::channel();
                let worker = thread::spawn(move || {
                    let w = make();
                    if mode == SW_SHOWMAXIMIZED {
                        ShowWindow(w, SW_SHOWMAXIMIZED);
                    }
                    if mode != SW_SHOWNOACTIVATE {
                        ShowWindow(w, SW_SHOWMINNOACTIVE);
                    }
                    tx.send(w as usize).unwrap();
                    wait.recv_timeout(Duration::from_secs(3)).unwrap();
                    thread::sleep(Duration::from_millis(650));
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        if msg.message == WM_APP {
                            break;
                        }
                        DispatchMessageW(&msg);
                    }
                    DestroyWindow(w);
                });
                let w = rx.recv_timeout(Duration::from_secs(3)).unwrap() as HWND;
                force_fg(cover);
                assert_eq!(GetForegroundWindow(), cover);
                // Give the test window the same last-input ownership as a
                // clicked Dock. Use an unassigned key, not a desktop shortcut.
                keys(&[0xE8]);
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&msg);
                }
                start.send(()).unwrap();
                let tick = Instant::now();
                raise(w);
                let elapsed = tick.elapsed().as_millis();
                let mut msg = MSG::default();
                while tick.elapsed().as_millis() < 1400 {
                    while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        if msg.hwnd == cover && msg.message == WM_TIMER && msg.wParam == TIMER {
                            check(cover);
                        } else {
                            DispatchMessageW(&msg);
                        }
                    }
                    if GetForegroundWindow() == w
                        && IsIconic(w) == 0
                        && (mode != SW_SHOWMAXIMIZED || IsZoomed(w) != 0)
                    {
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                results.push((
                    mode,
                    elapsed,
                    GetForegroundWindow() == w,
                    IsIconic(w),
                    IsZoomed(w),
                ));
                cancel();
                PostMessageW(w, WM_APP, 0, 0);
                worker.join().unwrap();
            }
            BAR.store(old_bar, Relaxed);
            DestroyWindow(cover);
            eprintln!("mode, dispatch ms, foreground, minimized, maximized: {results:?}");
            for (mode, elapsed, focused, iconic, zoomed) in results {
                assert!(elapsed < 300 && focused && iconic == 0);
                assert_eq!(zoomed != 0, mode == SW_SHOWMAXIMIZED);
            }
        }
    }

    #[test]
    #[ignore = "requires a foreground-capable interactive Windows desktop"]
    fn a_reverted_click_is_retried_once_but_a_new_foreground_is_respected() {
        unsafe {
            let make = || {
                let h = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    wide("Static").as_ptr(),
                    wide("Dock focus test").as_ptr(),
                    WS_POPUP | WS_CAPTION,
                    220,
                    220,
                    250,
                    130,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                );
                assert!(!h.is_null());
                ShowWindow(h, SW_SHOWNOACTIVATE);
                h
            };
            let (target, cover, other) = (make(), make(), make());
            let pending = || Pending {
                request: REQUEST.get(),
                window: target,
                identity: None,
                pid: pid_of(target),
                previous: cover,
                previous_pid: pid_of(cover),
                surface: null_mut(),
                guard: click_guard::Guard::begin().unwrap(),
                stage: Stage::First,
                started: now_ms() - SETTLE_MS as u64,
            };
            force_fg(cover);
            PENDING.set(Some(pending()));
            check(other);
            let restored = GetForegroundWindow() == target;
            force_fg(cover);
            let mut retry = PENDING.take().expect("retry must be verified");
            assert!(retry.stage == Stage::Verify);
            retry.started = now_ms() - 400;
            PENDING.set(Some(retry));
            check(other);
            let once = GetForegroundWindow() == cover;
            force_fg(other);
            PENDING.set(Some(pending()));
            check(other);
            let respected = GetForegroundWindow() == other;
            let mut transient = PENDING.take().expect("wait for transient to settle");
            assert!(transient.stage == Stage::Late);
            transient.started = now_ms() - due(Stage::Late);
            PENDING.set(Some(transient));
            check(other);
            assert!(PENDING.get().is_none() && GetForegroundWindow() == other);
            // The same intermediate window disappears before the second
            // observation and the original covering window comes back.
            PENDING.set(Some(pending()));
            check(other);
            let mut reverting = PENDING.take().unwrap();
            assert!(reverting.stage == Stage::Late);
            force_fg(cover);
            reverting.started = now_ms() - due(Stage::Late);
            PENDING.set(Some(reverting));
            check(other);
            let recovered = GetForegroundWindow() == target;
            assert!(PENDING.take().unwrap().stage == Stage::Verify);
            for h in [other, cover, target] {
                DestroyWindow(h);
            }
            assert!(
                restored && once && respected && recovered,
                "restored={restored}, once={once}, respected={respected}, recovered={recovered}"
            );
        }
    }

    #[test]
    fn retry_requires_the_original_foreground_and_no_new_input() {
        let p = Pending {
            request: REQUEST.get(),
            window: 1 as HWND,
            identity: None,
            previous: 2 as HWND,
            previous_pid: 0,
            surface: null_mut(),
            pid: 7,
            guard: unsafe { click_guard::Guard::begin().unwrap() },
            stage: Stage::First,
            started: 200,
        };
        assert!(p.should_retry(360, p.previous, 7, true));
        assert!(!p.should_retry(360, p.window, 7, true));
        assert!(!p.should_retry(360, 3 as HWND, 7, true));
        assert!(!p.should_retry(360, p.previous, 7, false));
        assert!(!p.should_retry(360, p.previous, 8, true));
        assert!(!p.should_retry(701, p.previous, 7, true));
        let via_bar = Pending {
            surface: 4 as HWND,
            ..p
        };
        assert!(via_bar.should_retry(360, via_bar.surface, 7, true));
        assert!(!via_bar.should_retry(360, via_bar.surface, 7, false));
        assert!(!via_bar.should_retry(360, 3 as HWND, 7, true));
        let verified = Pending {
            stage: Stage::Verify,
            ..p
        };
        assert!(!verified.should_retry(360, p.previous, 7, true));
    }

    #[test]
    fn a_slow_queue_must_reply_before_retrying_and_cannot_override_new_input() {
        let p = Pending {
            request: REQUEST.get(),
            window: 1 as HWND,
            identity: None,
            previous: 2 as HWND,
            previous_pid: 0,
            surface: null_mut(),
            pid: 7,
            guard: unsafe { click_guard::Guard::begin().unwrap() },
            stage: Stage::Waiting,
            started: 200,
        };
        assert!(!p.should_retry(800, p.previous, 7, true));
        let ready = Pending {
            stage: Stage::Ready,
            ..p
        };
        assert!(ready.should_retry(800, p.previous, 7, true));
        assert!(!ready.should_retry(800, p.previous, 7, false));
        assert!(!ready.should_retry(800, 3 as HWND, 7, true));
        assert!(!ready.should_retry(201 + QUEUE_LIMIT, p.previous, 7, true));
        let empty = Pending {
            previous: null_mut(),
            ..ready
        };
        assert!(empty.should_retry(800, null_mut(), 7, true));
        assert!(!empty.should_retry(800, 3 as HWND, 7, true));
    }

    #[test]
    fn late_focus_reversal_gets_one_chance_before_expiry() {
        assert!(due(Stage::First) < due(Stage::Late));
        assert!(due(Stage::Late) < MAX_AGE);
        let p = Pending {
            request: REQUEST.get(),
            window: 1 as HWND,
            identity: None,
            previous: 2 as HWND,
            previous_pid: 0,
            surface: null_mut(),
            pid: 8,
            guard: unsafe { click_guard::Guard::begin().unwrap() },
            stage: Stage::Late,
            started: 1000,
        };
        assert!(p.should_retry(1000 + due(p.stage), p.previous, 8, true));
        assert!(!p.should_retry(1000 + due(p.stage), p.previous, 8, false));
    }
}

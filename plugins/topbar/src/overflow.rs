//! Short-lived, invisible tray receiver. Explorer still receives each request.
use super::*;

pub(super) const TIMER: usize = 47;
pub(super) const REDRAW: usize = 48;
// One shared budget, including receiver contention and Explorer restarts.
const BUDGET_MS: u64 = 2_000;
const FIRST_MS: u32 = 700;
const RETRIES: [u32; 1] = [120];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Waiting,
    Collecting,
    Draining,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Stop,
    Try,
    Retry,
}

fn next(phase: Phase, attempts: usize, visible: bool, usable: bool) -> Step {
    match phase {
        Phase::Idle => Step::Stop,
        _ if !visible || usable => Step::Stop,
        Phase::Waiting => Step::Try,
        Phase::Collecting if attempts < RETRIES.len() => Step::Retry,
        Phase::Collecting | Phase::Draining => Step::Stop,
    }
}

thread_local! {
    static PHASE: Cell<Phase> = const { Cell::new(Phase::Idle) };
    static DEADLINE: Cell<u64> = const { Cell::new(0) };
    static REDRAW_PENDING: Cell<bool> = const { Cell::new(false) };
    static DUE: Cell<u64> = const { Cell::new(0) };
    static ATTEMPTS: Cell<usize> = const { Cell::new(0) };
    static LAST_GOOD: Cell<Option<u64>> = const { Cell::new(None) };
    static EXPLORER: Cell<HWND> = const { Cell::new(null_mut()) };
}

pub(super) fn loading() -> bool {
    PHASE.get() != Phase::Idle
}

fn cached(last: Option<u64>, now: u64, usable: bool) -> bool {
    usable && last.is_some_and(|t| now.saturating_sub(t) < 15_000)
}

pub(super) unsafe fn refresh() {
    if LEGACY_TASKBAR || loading() {
        return;
    }
    if cached(LAST_GOOD.get(), now_ms(), !over_idx().is_empty()) {
        return;
    }
    if win_reveal::panel_foreground() {
        return;
    }
    LAST_GOOD.set(None);
    ATTEMPTS.set(0);
    DEADLINE.set(now_ms() + BUDGET_MS);
    // Let the flyout paint before asking other processes for icons.
    arm(BAR.load(Relaxed) as HWND, Phase::Waiting, 1);
}

fn delay(now: u64, deadline: u64, requested: u32) -> u32 {
    deadline.saturating_sub(now).min(requested as u64) as u32
}

unsafe fn arm(bar: HWND, phase: Phase, ms: u32) -> bool {
    let now = now_ms();
    let ms = delay(now, DEADLINE.get(), ms);
    if ms == 0 {
        finish(bar);
        return false;
    }
    PHASE.set(phase);
    DUE.set(now + ms as u64);
    if SetTimer(bar, TIMER, ms, None) != 0 {
        return true;
    }
    finish(bar);
    false
}

unsafe fn attempt(bar: HWND) {
    let native = find_other("Shell_TrayWnd");
    if !native.is_null() && exe_of(native).ends_with("\\explorer.exe") && receive(native) {
        EXPLORER.set(native);
        let wait = if ATTEMPTS.get() == 0 {
            FIRST_MS
        } else {
            BUDGET_MS as u32
        };
        if arm(bar, Phase::Collecting, wait) {
            announce();
        }
    } else {
        retry(bar);
    }
}

unsafe fn receive(native: HWND) -> bool {
    let hi = GetModuleHandleW(null());
    let cls = wide("Shell_TrayWnd");
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(tray_proc),
        hInstance: hi,
        lpszClassName: cls.as_ptr(),
        ..zeroed()
    });
    let host = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        cls.as_ptr(),
        null(),
        WS_POPUP,
        0,
        0,
        0,
        0,
        null_mut(),
        null_mut(),
        hi,
        null(),
    );
    if host.is_null() {
        return false;
    }
    HOST.set(host);
    let prop = wide("TaskbandHWND");
    let band = GetPropW(native, prop.as_ptr());
    if !band.is_null() {
        SetPropW(host, prop.as_ptr(), band);
    }
    SetWindowPos(
        host,
        HWND_TOPMOST,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
    );
    FindWindowW(cls.as_ptr(), null()) == host
}

unsafe fn release_host() {
    let host = HOST.replace(null_mut());
    if !host.is_null() {
        DestroyWindow(host);
    }
}

unsafe fn retry(bar: HWND) {
    release_host();
    let i = ATTEMPTS.get();
    if let Some(&delay) = RETRIES.get(i) {
        ATTEMPTS.set(i + 1);
        arm(bar, Phase::Waiting, delay);
    } else {
        finish(bar);
    }
}

pub(super) unsafe fn tick(bar: HWND) {
    // KillTimer cannot retract a message already queued by the previous round.
    if !loading() {
        return;
    }
    let now = now_ms();
    if now >= DEADLINE.get() || win_reveal::panel_foreground() {
        finish(bar);
        return;
    }
    let remaining = DUE.get().saturating_sub(now);
    if remaining > 0 {
        arm(bar, PHASE.get(), remaining as u32);
        return;
    }
    // A stale cache is displayed immediately, but must not suppress the
    // initial refresh. A late icon in the retry gap cancels rebroadcast.
    let usable = (PHASE.get() != Phase::Waiting || ATTEMPTS.get() != 0) && !over_idx().is_empty();
    let visible = IsWindowVisible(TRAYFLY.get()) != 0;
    // Keep accepting slower apps after the first visible batch. This does
    // not hold the empty/loading UI open or issue another broadcast.
    if visible && usable && PHASE.get() == Phase::Collecting && ATTEMPTS.get() == 0 {
        arm(bar, Phase::Draining, 500);
        return;
    }
    match next(PHASE.get(), ATTEMPTS.get(), visible, usable) {
        Step::Stop => finish(bar),
        Step::Try => attempt(bar),
        Step::Retry => retry(bar),
    }
}

// Ignore our own broadcast. A genuinely new Explorer invalidates the cooldown.
pub(super) unsafe fn shell_changed() {
    if LEGACY_TASKBAR {
        return;
    }
    let native = find_other("Shell_TrayWnd");
    if native.is_null() || native == EXPLORER.get() {
        return;
    }
    EXPLORER.set(native);
    LAST_GOOD.set(None);
    if IsWindowVisible(TRAYFLY.get()) != 0 {
        let bar = BAR.load(Relaxed) as HWND;
        if loading() {
            retry(bar);
        } else {
            refresh();
        }
    }
}

pub(super) unsafe fn changed() {
    // Re-arming on every packet starves the redraw during a burst.
    if !REDRAW_PENDING.replace(true) && SetTimer(BAR.load(Relaxed) as HWND, REDRAW, 16, None) == 0 {
        REDRAW_PENDING.set(false);
        refresh_flyout();
    }
}

pub(super) unsafe fn redraw(bar: HWND) {
    KillTimer(bar, REDRAW);
    if REDRAW_PENDING.replace(false) {
        refresh_flyout();
    }
}

pub(super) unsafe fn cancel_if_loading() {
    if loading() {
        stop(BAR.load(Relaxed) as HWND, false);
    }
}

pub(super) unsafe fn finish(bar: HWND) {
    stop(bar, true);
}

unsafe fn stop(bar: HWND, completed_round: bool) {
    if LEGACY_TASKBAR {
        return;
    }
    KillTimer(bar, TIMER);
    KillTimer(bar, REDRAW);
    REDRAW_PENDING.set(false);
    let completed = PHASE.replace(Phase::Idle);
    if completed_round && completed != Phase::Idle {
        let now = now_ms();
        if !over_idx().is_empty() {
            if completed != Phase::Waiting && IsWindowVisible(TRAYFLY.get()) != 0 {
                LAST_GOOD.set(Some(now));
            }
        } else if now >= DEADLINE.get() {
            click_status::event("tray-empty-timeout");
        }
    }
    DEADLINE.set(0);
    release_host();
    if completed_round {
        refresh_flyout();
    }
    InvalidateRect(bar, null(), 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "exercises real Windows timers with an isolated test window"]
    fn redraw_while_packets_keep_arriving_and_release_receiver_on_close() {
        unsafe {
            let make = || {
                CreateWindowExW(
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
                )
            };
            let bar = make();
            let receiver = make();
            assert!(!bar.is_null() && !receiver.is_null());
            let old = BAR.swap(bar as isize, Relaxed);
            HOST.set(receiver);
            DEADLINE.set(now_ms() + BUDGET_MS);
            assert!(arm(bar, Phase::Collecting, FIRST_MS));
            let start = now_ms();
            let mut msg = MSG::default();
            let mut painted = false;
            while now_ms() - start < 400 {
                changed();
                if PeekMessageW(&mut msg, bar, WM_TIMER, WM_TIMER, PM_REMOVE) != 0
                    && msg.wParam == REDRAW
                {
                    redraw(bar);
                    painted = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(painted && loading());
            changed();
            cancel_if_loading();
            assert!(!loading() && !REDRAW_PENDING.get() && HOST.get().is_null());
            assert_eq!(IsWindow(receiver), 0);
            assert_eq!(LAST_GOOD.get(), None);
            BAR.store(old, Relaxed);
            DestroyWindow(bar);
        }
    }

    #[test]
    fn late_icon_completes_without_reopening_or_broadcasting_again() {
        assert_eq!(next(Phase::Collecting, 0, true, true), Step::Stop);
        assert_eq!(next(Phase::Waiting, 1, true, true), Step::Stop);
    }

    #[test]
    fn empty_round_reacquires_receiver_and_stops_after_bounded_retries() {
        for i in 0..RETRIES.len() {
            assert_eq!(next(Phase::Collecting, i, true, false), Step::Retry);
            assert_eq!(next(Phase::Waiting, i + 1, true, false), Step::Try);
        }
        assert_eq!(
            next(Phase::Collecting, RETRIES.len(), true, false),
            Step::Stop
        );
    }

    #[test]
    fn closed_or_populated_flyout_never_rebroadcasts() {
        for phase in [Phase::Waiting, Phase::Collecting, Phase::Draining] {
            assert_eq!(next(phase, 0, false, false), Step::Stop);
            assert_eq!(next(phase, 0, true, true), Step::Stop);
        }
    }

    #[test]
    fn retries_share_the_original_deadline_even_after_a_delayed_tick() {
        let start = 1000;
        let end = start + BUDGET_MS;
        let first = start + delay(start, end, FIRST_MS) as u64;
        let second = first + delay(first, end, RETRIES[0]) as u64;
        assert_eq!(delay(second, end, 2000), 1180);
        assert_eq!(delay(end - 5, end, 120), 5);
        assert_eq!(delay(end + 50, end, 700), 0);
    }

    #[test]
    fn empty_result_never_uses_success_cooldown() {
        assert!(!cached(Some(100), 101, false));
        assert!(!cached(None, 101, true));
        assert!(cached(Some(100), 101, true));
        assert!(!cached(Some(100), 15100, true));
    }
}

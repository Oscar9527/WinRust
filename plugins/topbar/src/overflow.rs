//! Short-lived, invisible tray receiver. Explorer still receives each request.
use super::*;

pub(super) const TIMER: usize = 47;
pub(super) const REDRAW: usize = 48;
const RETRIES: [u32; 3] = [300, 850, 1800];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Waiting,
    Collecting,
    Late,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Stop,
    Try,
    Extend,
    Retry,
}

fn next(phase: Phase, attempts: usize, visible: bool, usable: bool) -> Step {
    match phase {
        Phase::Idle => Step::Stop,
        _ if !visible || usable => Step::Stop,
        Phase::Waiting => Step::Try,
        Phase::Collecting => Step::Extend,
        Phase::Late if attempts < RETRIES.len() => Step::Retry,
        Phase::Late => Step::Stop,
    }
}

thread_local! {
    static PHASE: Cell<Phase> = const { Cell::new(Phase::Idle) };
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
    LAST_GOOD.set(None);
    ATTEMPTS.set(0);
    attempt(BAR.load(Relaxed) as HWND);
}

unsafe fn arm(bar: HWND, phase: Phase, ms: u32) -> bool {
    PHASE.set(phase);
    DUE.set(now_ms() + ms as u64);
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
        if arm(bar, Phase::Collecting, 1200) {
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
    let remaining = DUE.get().saturating_sub(now_ms());
    if remaining > 0 {
        arm(bar, PHASE.get(), remaining as u32);
        return;
    }
    let usable = !over_idx().is_empty();
    let visible = IsWindowVisible(TRAYFLY.get()) != 0;
    match next(PHASE.get(), ATTEMPTS.get(), visible, usable) {
        Step::Stop => {
            if usable {
                LAST_GOOD.set(Some(now_ms()));
            }
            finish(bar);
        }
        Step::Try => attempt(bar),
        Step::Extend => {
            // Keep the same HWND alive for delayed registrations. If Explorer
            // reclaimed the first slot, reacquire it before asking apps again.
            if FindWindowW(wide("Shell_TrayWnd").as_ptr(), null()) == HOST.get() {
                arm(bar, Phase::Late, 1000);
            } else {
                retry(bar);
            }
        }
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
        release_host();
        ATTEMPTS.set(0);
        arm(bar, Phase::Waiting, 300);
    }
}

pub(super) unsafe fn changed() {
    SetTimer(BAR.load(Relaxed) as HWND, REDRAW, 40, None);
}

pub(super) unsafe fn finish(bar: HWND) {
    if LEGACY_TASKBAR {
        return;
    }
    KillTimer(bar, TIMER);
    KillTimer(bar, REDRAW);
    PHASE.set(Phase::Idle);
    release_host();
    refresh_flyout();
    InvalidateRect(bar, null(), 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_icon_completes_without_reopening_or_broadcasting_again() {
        assert_eq!(next(Phase::Collecting, 0, true, false), Step::Extend);
        assert_eq!(next(Phase::Late, 0, true, true), Step::Stop);
    }

    #[test]
    fn empty_round_reacquires_receiver_and_stops_after_bounded_retries() {
        for i in 0..RETRIES.len() {
            assert_eq!(next(Phase::Late, i, true, false), Step::Retry);
            assert_eq!(next(Phase::Waiting, i + 1, true, false), Step::Try);
        }
        assert_eq!(next(Phase::Late, RETRIES.len(), true, false), Step::Stop);
    }

    #[test]
    fn closed_or_populated_flyout_never_rebroadcasts() {
        for phase in [Phase::Waiting, Phase::Collecting, Phase::Late] {
            assert_eq!(next(phase, 0, false, false), Step::Stop);
            assert_eq!(next(phase, 0, true, true), Step::Stop);
        }
    }

    #[test]
    fn empty_result_never_uses_success_cooldown() {
        assert!(!cached(Some(100), 101, false));
        assert!(!cached(None, 101, true));
        assert!(cached(Some(100), 101, true));
        assert!(!cached(Some(100), 15100, true));
    }
}

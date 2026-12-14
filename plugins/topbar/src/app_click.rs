//! Verify the actual result of switching a running application. At most one
//! retry, never a second toggle, relaunch or permanent topmost change.
use super::*;
use click_status::event;

pub(super) const TIMER: usize = 51;
const SETTLE_MS: u32 = 150;
const MAX_AGE: u64 = 500;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    First,
    Late,
    Verify,
}

#[derive(Clone, Copy)]
struct Pending {
    window: HWND,
    pid: u32,
    previous: HWND,
    guard: click_guard::Guard,
    started: u64,
    stage: Stage,
}

thread_local! {
    static PENDING: Cell<Option<Pending>> = const { Cell::new(None) };
}

unsafe fn pid_of(w: HWND) -> u32 {
    let mut pid = 0;
    GetWindowThreadProcessId(w, &mut pid);
    pid
}

pub(super) unsafe fn cancel() {
    if PENDING.take().is_some() {
        KillTimer(BAR.load(Relaxed) as HWND, TIMER);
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
    }
}

unsafe fn schedule(bar: HWND, p: Pending) {
    let remaining = due(p.stage)
        .saturating_sub(now_ms().saturating_sub(p.started))
        .max(1);
    if SetTimer(bar, TIMER, remaining as u32, None) != 0 {
        PENDING.set(Some(p));
    }
}

pub(super) unsafe fn raise(w: HWND) {
    cancel();
    let previous = GetForegroundWindow();
    let pid = pid_of(w);
    if pid == 0 {
        event("window-gone");
        return;
    }
    event(if IsIconic(w) != 0 {
        "restore"
    } else if IsWindowEnabled(w) == 0 {
        "dialog"
    } else {
        "raise"
    });
    let started = now_ms();
    bring(w);
    let target = activation_target(w);
    if GetForegroundWindow() == target {
        uncover(target);
    }
    let bar = BAR.load(Relaxed) as HWND;
    if bar.is_null() {
        return;
    }
    if let Some(guard) = click_guard::Guard::begin() {
        schedule(
            bar,
            Pending {
                window: w,
                pid,
                previous,
                guard,
                started,
                stage: Stage::First,
            },
        );
    }
}

impl Pending {
    fn should_retry(self, now: u64, fg: HWND, pid: u32, unchanged: bool) -> bool {
        self.stage != Stage::Verify
            && now.saturating_sub(self.started) <= MAX_AGE
            && fg == self.previous
            && pid == self.pid
            && unchanged
    }
}

pub(super) unsafe fn check(bar: HWND) {
    KillTimer(bar, TIMER);
    let Some(mut p) = PENDING.take() else { return };
    let elapsed = now_ms().saturating_sub(p.started);
    if elapsed < due(p.stage) {
        schedule(bar, p);
        return;
    }
    if pid_of(p.window) != p.pid || IsWindowVisible(p.window) == 0 {
        event("window-gone");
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
            if p.stage != Stage::Verify && p.guard.unchanged() {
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
                    if p.guard.unchanged() && !TIPWND.get().is_null() {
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
        if p.stage == Stage::First && p.guard.unchanged() {
            p.stage = Stage::Late;
            schedule(bar, p);
        } else {
            event("foreground");
        }
        return;
    }
    if p.stage == Stage::Verify {
        event("not-foreground-after-retry");
        return;
    }
    if !p.guard.unchanged() || GetAsyncKeyState(VK_LBUTTON as i32) < 0 {
        event("new-input");
        return;
    }
    if fg.is_null() && p.stage == Stage::First {
        p.stage = Stage::Late;
        schedule(bar, p);
        return;
    }
    if !p.should_retry(
        now_ms(),
        GetForegroundWindow(),
        pid_of(p.window),
        p.guard.unchanged(),
    ) || IsWindow(p.previous) == 0
        || IsIconic(p.previous) != 0
    {
        event(if fg != p.previous {
            "different-foreground"
        } else {
            "expired"
        });
        return;
    }
    event("retry");
    SwitchToThisWindow(target, 1);
    p.stage = Stage::Verify;
    p.started = now_ms();
    schedule(bar, p);
}

#[cfg(test)]
mod tests {
    use super::*;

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
                window: target,
                pid: pid_of(target),
                previous: cover,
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
            for h in [other, cover, target] {
                DestroyWindow(h);
            }
            assert!(
                restored && once && respected,
                "restored={restored}, once={once}, respected={respected}"
            );
        }
    }

    #[test]
    fn retry_requires_the_original_foreground_and_no_new_input() {
        let p = Pending {
            window: 1 as HWND,
            previous: 2 as HWND,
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
        let verified = Pending {
            stage: Stage::Verify,
            ..p
        };
        assert!(!verified.should_retry(360, p.previous, 7, true));
    }

    #[test]
    fn late_focus_reversal_gets_one_chance_before_expiry() {
        assert!(due(Stage::First) < due(Stage::Late));
        assert!(due(Stage::Late) < MAX_AGE);
        let p = Pending {
            window: 1 as HWND,
            previous: 2 as HWND,
            pid: 8,
            guard: unsafe { click_guard::Guard::begin().unwrap() },
            stage: Stage::Late,
            started: 1000,
        };
        assert!(p.should_retry(1000 + due(p.stage), p.previous, 8, true));
        assert!(!p.should_retry(1000 + due(p.stage), p.previous, 8, false));
    }
}

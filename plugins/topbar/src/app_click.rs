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
    static REQUEST: Cell<usize> = const { Cell::new(0) };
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
        if now_ms().saturating_sub(p.started) <= MAX_AGE && p.guard.unchanged() {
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
        Stage::Waiting => QUEUE_LIMIT,
        Stage::Ready => 0,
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

// WM_NULL is a queue barrier, not an activation. Its completion is delivered
// on this thread. A late completion must never act on a newer click.
unsafe extern "system" fn responsive(_: HWND, _: u32, request: usize, _: LRESULT) {
    let Some(mut p) = PENDING.get() else { return };
    if REQUEST.get() != request || p.stage != Stage::Waiting {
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
    // A successful cross-queue request need not be observable yet. Never join
    // another application's input queue, inject Alt or call SetFocus on its HWND.
    let guard = click_guard::Guard::begin();
    restore_for_activation(w);
    let target = activation_target(w);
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
        if SendMessageCallbackW(target, WM_NULL, 0, 0, Some(responsive), REQUEST.get()) != 0 {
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
                window: w,
                pid,
                previous,
                guard,
                started,
                stage,
            },
        );
    }
}

impl Pending {
    fn should_retry(self, now: u64, fg: HWND, pid: u32, unchanged: bool) -> bool {
        let limit = match self.stage {
            Stage::First | Stage::Late => MAX_AGE,
            Stage::Ready => QUEUE_LIMIT,
            _ => return false,
        };
        now.saturating_sub(self.started) <= limit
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
            if matches!(p.stage, Stage::First | Stage::Late)
                && elapsed <= MAX_AGE
                && p.guard.unchanged()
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
    if !p.guard.unchanged() || GetAsyncKeyState(VK_LBUTTON as i32) < 0 {
        event("new-input");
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
    if fg != p.previous && p.stage == Stage::First {
        event("intermediate-foreground");
        p.stage = Stage::Late;
        schedule(bar, p);
        return;
    }
    if !p.should_retry(
        now_ms(),
        GetForegroundWindow(),
        pid_of(p.window),
        p.guard.unchanged(),
    ) || (!p.previous.is_null() && (IsWindow(p.previous) == 0 || IsIconic(p.previous) != 0))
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
    fn a_slow_queue_must_reply_before_retrying_and_cannot_override_new_input() {
        let p = Pending {
            window: 1 as HWND,
            previous: 2 as HWND,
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

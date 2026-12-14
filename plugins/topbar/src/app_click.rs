//! Verify a single running-app click after asynchronous focus changes settle.
use super::*;

pub(super) const TIMER: usize = 51;
const SETTLE_MS: u32 = 160;
const MAX_AGE: u64 = 500;

#[derive(Clone, Copy)]
struct Pending {
    window: HWND,
    pid: u32,
    previous: HWND,
    input: u32,
    started: u64,
}

thread_local! {
    static PENDING: Cell<Option<Pending>> = const { Cell::new(None) };
}

unsafe fn input_time() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    (GetLastInputInfo(&mut info) != 0).then_some(info.dwTime)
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

pub(super) unsafe fn raise(w: HWND) {
    let previous = GetForegroundWindow();
    let pid = pid_of(w);
    let started = now_ms();
    bring(w);
    let bar = BAR.load(Relaxed) as HWND;
    if bar.is_null() || pid == 0 || previous == w || previous.is_null() {
        return;
    }
    // force_fg may itself have sent a modifier. Start the input guard after it.
    if let Some(input) = input_time() {
        if SetTimer(bar, TIMER, SETTLE_MS, None) != 0 {
            PENDING.set(Some(Pending {
                window: w,
                pid,
                previous,
                input,
                started,
            }));
        }
    }
}

impl Pending {
    fn should_retry(self, now: u64, fg: HWND, pid: u32, input: Option<u32>) -> bool {
        now.saturating_sub(self.started) <= MAX_AGE
            && fg == self.previous
            && pid == self.pid
            && input == Some(self.input)
    }
}

pub(super) unsafe fn check(bar: HWND) {
    KillTimer(bar, TIMER);
    let Some(p) = PENDING.take() else { return };
    let now = now_ms();
    let elapsed = now.saturating_sub(p.started);
    if elapsed < SETTLE_MS as u64 {
        // An old WM_TIMER can already be queued when a new click replaces it.
        if SetTimer(bar, TIMER, SETTLE_MS - elapsed as u32, None) != 0 {
            PENDING.set(Some(p));
        }
        return;
    }
    if !p.should_retry(now, GetForegroundWindow(), pid_of(p.window), input_time())
        || IsWindowVisible(p.window) == 0
        || IsWindow(p.previous) == 0
        || IsIconic(p.previous) != 0
        || GetAsyncKeyState(VK_LBUTTON as i32) < 0
    {
        return;
    }
    let target = activation_target(p.window);
    if IsWindowEnabled(target) == 0
        || GetWindowLongW(target, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE != 0
    {
        return;
    }
    let mut cloaked = 0u32;
    if DwmGetWindowAttribute(target, 14, (&mut cloaked as *mut u32).cast(), 4) == 0 && cloaked != 0
    {
        return;
    }
    // Recheck after querying the window. Never perform a second toggle, launch
    // another instance or change the app's topmost style.
    if p.should_retry(
        now_ms(),
        GetForegroundWindow(),
        pid_of(p.window),
        input_time(),
    ) {
        SwitchToThisWindow(target, 1);
    }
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
                input: input_time().unwrap(),
                started: now_ms() - SETTLE_MS as u64,
            };
            force_fg(cover);
            PENDING.set(Some(pending()));
            check(other);
            let restored = GetForegroundWindow() == target;
            force_fg(cover);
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
            input: 50,
            started: 200,
        };
        assert!(p.should_retry(360, p.previous, 7, Some(50)));
        assert!(!p.should_retry(360, p.window, 7, Some(50)));
        assert!(!p.should_retry(360, 3 as HWND, 7, Some(50)));
        assert!(!p.should_retry(360, p.previous, 7, Some(51)));
        assert!(!p.should_retry(360, p.previous, 7, None));
        assert!(!p.should_retry(360, p.previous, 8, Some(50)));
        assert!(!p.should_retry(701, p.previous, 7, Some(50)));
    }
}

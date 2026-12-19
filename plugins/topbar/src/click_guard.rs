//! During the short click verification interval distinguish pointer movement
//! from a new action. Never consume input or store key values or coordinates.
use super::*;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

const START: u32 = WM_APP + 92;
static THREAD: AtomicU32 = AtomicU32::new(0);
static SERIAL: AtomicU32 = AtomicU32::new(0);
static WATCHING: AtomicBool = AtomicBool::new(false);
thread_local! {
    static KEYBOARD: Cell<HHOOK> = const { Cell::new(null_mut()) };
    static HOOK: Cell<HHOOK> = const { Cell::new(null_mut()) };
    static TIMEOUT: Cell<usize> = const { Cell::new(0) };
}

pub(super) fn new_action() {
    if WATCHING.load(SeqCst) {
        SERIAL.fetch_add(1, SeqCst);
    }
}

// Cancel pending focus retries on user input. Never inspect or consume the key.
unsafe extern "system" fn observe(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == 0 && matches!(wp as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
        new_action();
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

unsafe extern "system" fn mouse(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == 0 && is_action(wp as u32) {
        new_action();
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

pub(super) unsafe fn ready() {
    THREAD.store(
        windows_sys::Win32::System::Threading::GetCurrentThreadId(),
        SeqCst,
    );
}

// Runs on the existing keyboard message thread, never on the rendering thread.
pub(super) unsafe fn dispatch(m: &MSG) -> bool {
    if m.message == START {
        let old = TIMEOUT.replace(0);
        if old != 0 {
            KillTimer(null_mut(), old);
        }
        if HOOK.get().is_null() {
            HOOK.set(SetWindowsHookExW(
                WH_MOUSE_LL,
                Some(mouse),
                GetModuleHandleW(null()),
                0,
            ));
        }
        if !LEGACY_TASKBAR && KEYBOARD.get().is_null() {
            KEYBOARD.set(SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(observe),
                GetModuleHandleW(null()),
                0,
            ));
        }
        if !HOOK.get().is_null() && (LEGACY_TASKBAR || !KEYBOARD.get().is_null()) {
            TIMEOUT.set(SetTimer(
                null_mut(),
                0,
                app_click::QUEUE_LIMIT as u32 + 50,
                None,
            ));
            if TIMEOUT.get() != 0 {
                // Any input in the gap before the hook was live must fail closed.
                if input_time() != Some(m.wParam as u32) {
                    SERIAL.fetch_add(1, SeqCst);
                }
                WATCHING.store(true, SeqCst);
                return true;
            }
        }
    } else if m.message != WM_TIMER || TIMEOUT.get() == 0 || m.wParam != TIMEOUT.get() {
        return false;
    }
    WATCHING.store(false, SeqCst);
    let timer = TIMEOUT.replace(0);
    if timer != 0 {
        KillTimer(null_mut(), timer);
    }
    let keyboard = KEYBOARD.replace(null_mut());
    if !keyboard.is_null() {
        UnhookWindowsHookEx(keyboard);
    }
    let hook = HOOK.replace(null_mut());
    if !hook.is_null() {
        UnhookWindowsHookEx(hook);
    }
    true
}

fn input_time() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe { (GetLastInputInfo(&mut info) != 0).then_some(info.dwTime) }
}

#[derive(Clone, Copy)]
pub(super) struct Guard {
    input: u32,
    serial: u32,
}
impl Guard {
    pub(super) unsafe fn begin() -> Option<Self> {
        let serial = SERIAL.load(SeqCst);
        let input = input_time()?;
        let id = THREAD.load(SeqCst);
        if id != 0 {
            PostThreadMessageW(id, START, input as usize, 0);
        }
        Some(Self { input, serial })
    }

    pub(super) fn unchanged(self) -> bool {
        (WATCHING.load(SeqCst) || input_time() == Some(self.input))
            && SERIAL.load(SeqCst) == self.serial
    }
}

fn is_action(msg: u32) -> bool {
    matches!(
        msg,
        WM_LBUTTONDOWN
            | WM_RBUTTONDOWN
            | WM_MBUTTONDOWN
            | WM_XBUTTONDOWN
            | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn observer_is_scoped_to_the_focus_check() {
        unsafe {
            let mut m: MSG = zeroed();
            m.message = START;
            m.wParam = input_time().unwrap() as usize;
            assert!(dispatch(&m));
            let keyboard = KEYBOARD.get();
            let mouse = HOOK.get();
            assert!(!keyboard.is_null() && !mouse.is_null());
            assert!(dispatch(&m));
            assert_eq!(KEYBOARD.get(), keyboard);
            assert_eq!(HOOK.get(), mouse);
            let guard = Guard {
                serial: SERIAL.load(SeqCst),
                input: m.wParam as u32,
            };
            new_action();
            assert!(!guard.unchanged());
            m.message = WM_TIMER;
            m.wParam = TIMEOUT.get();
            assert!(dispatch(&m));
            assert!(!WATCHING.load(SeqCst));
            assert!(KEYBOARD.get().is_null() && HOOK.get().is_null());
            assert_eq!(TIMEOUT.get(), 0);
        }
    }

    #[test]
    fn pointer_motion_and_release_are_not_new_clicks() {
        for msg in [WM_MOUSEMOVE, WM_LBUTTONUP, WM_RBUTTONUP] {
            assert!(!is_action(msg));
        }
        for msg in [
            WM_LBUTTONDOWN,
            WM_RBUTTONDOWN,
            WM_MBUTTONDOWN,
            WM_XBUTTONDOWN,
            WM_MOUSEWHEEL,
            WM_MOUSEHWHEEL,
        ] {
            assert!(is_action(msg));
        }
    }
}

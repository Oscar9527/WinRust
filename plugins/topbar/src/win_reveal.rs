//! Observe a lone Windows key without consuming it or replacing system shortcuts.
use super::*;

#[derive(Default)]
struct Chord {
    held: u16,
    alone: bool,
}

impl Chord {
    fn event(&mut self, key: u16, down: bool, modified: bool) -> bool {
        if !matches!(key, VK_LWIN | VK_RWIN) {
            if down {
                self.alone = false;
            }
            return false;
        }
        if down {
            if self.held == 0 {
                self.held = key;
                self.alone = !modified;
            } else if self.held != key {
                self.alone = false;
            }
            return false;
        }
        if self.held != key {
            return false;
        }
        self.held = 0;
        std::mem::take(&mut self.alone)
    }
}

thread_local! {
    static CHORD: Cell<Chord> = const { Cell::new(Chord { held: 0, alone: false }) };
    static UNTIL: Cell<u64> = const { Cell::new(0) };
    static START: Cell<bool> = const { Cell::new(false) };
}

pub(super) unsafe extern "system" fn observe(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == 0 {
        let key = (*(lp as *const KBDLLHOOKSTRUCT)).vkCode as u16;
        let down = matches!(wp as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        if down { click_guard::new_action(); }
        let modified = down
            && matches!(key, VK_LWIN | VK_RWIN)
            && [VK_CONTROL, VK_SHIFT, VK_MENU]
                .iter()
                .any(|&k| GetAsyncKeyState(k as i32) < 0);
        let mut state = CHORD.take();
        let reveal = state.event(key, down, modified);
        CHORD.set(state);
        if reveal {
            PostMessageW(BAR.load(Relaxed) as HWND, WIN_START, 0, 0);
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

pub(super) unsafe fn pressed(bar: HWND) {
    // The native menu may take a few frames to appear, or be disabled entirely.
    if !START.get() && (FULLSCREEN.load(Relaxed) || DESK_HIDE.load(Relaxed) || BAR_P.get() < 1.0) {
        UNTIL.set(now_ms() + 3000);
    }
    fs_update(bar);
}

pub(super) unsafe fn active() -> bool {
    if LEGACY_TASKBAR {
        return false;
    }
    let fg = GetForegroundWindow();
    let menu = !fg.is_null() && is_start(&exe_of(fg));
    if START.replace(menu) && !menu {
        UNTIL.set(0);
    }
    menu || now_ms() < UNTIL.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_lone_release_reveals_the_dock() {
        let mut c = Chord::default();
        for key in [VK_LWIN, VK_RWIN] {
            assert!(!c.event(key, true, false));
            assert!(c.event(key, false, false));
            assert!(!c.event(key, false, false));
            assert!(!c.event(key, true, true));
            assert!(!c.event(key, false, false));
            assert!(!c.event(key, true, false));
            assert!(!c.event(b'D' as u16, true, false));
            assert!(!c.event(key, true, false));
            assert!(!c.event(key, false, false));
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

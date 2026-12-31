//! Handle a lone Windows key on the input thread. Explorer receives every chord.
//! No filesystem access, enumeration, formatting, or drawing inside the hook.
use super::*;

#[derive(Default)]
struct Press {
    held: u8,
    solo: bool,
}

impl Press {
    fn step(&mut self, key: u16, down: bool, modified: bool) -> bool {
        let bit = match key {
            VK_LWIN => 1,
            VK_RWIN => 2,
            _ => {
                if down {
                    self.solo = false;
                }
                return false;
            }
        };
        if down {
            if self.held & bit == 0 {
                self.solo = self.held == 0 && !modified;
                self.held |= bit;
            }
            false
        } else {
            let fire = self.held == bit && self.solo && !modified;
            self.held &= !bit;
            self.solo = false;
            fire
        }
    }
}

thread_local! { static PRESS: RefCell<Press> = RefCell::new(Press::default()); }

pub(crate) unsafe extern "system" fn hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let event = &*(l as *const KBDLLHOOKSTRUCT);
        let key = event.vkCode as u16;
        let down = matches!(w as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let modified = matches!(key, VK_LWIN | VK_RWIN)
            && [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LBUTTON, VK_RBUTTON]
                .iter()
                .any(|k| GetAsyncKeyState(*k as i32) < 0);
        let toggle = PRESS.with_borrow_mut(|p| p.step(key, down, modified));
        if toggle {
            let bar = BAR.load(Relaxed) as HWND;
            // The replacement release cannot match a second time, since the
            // press was consumed before SendInput. If Windows rejects it, pass
            // through the real release and leave the native menu alone.
            if !bar.is_null() && win_release(key) {
                PostMessageW(bar, TOGGLE, 0, 0);
                return 1;
            }
        }
    }
    CallNextHookEx(null_mut(), code, w, l)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_an_unmodified_matched_release_opens_once() {
        for key in [VK_LWIN, VK_RWIN] {
            let mut p = Press::default();
            assert!(!p.step(key, false, false));
            assert!(!p.step(key, true, false));
            assert!(!p.step(key, true, false));
            assert!(p.step(key, false, false));
            assert!(!p.step(key, false, false));
            assert!(!p.step(key, true, true));
            assert!(!p.step(key, false, false));
        }
    }
    #[test]
    fn chords_in_either_release_order_are_left_to_explorer() {
        for key in [VK_D, VK_R, VK_S, VK_TAB, VK_SHIFT, VK_SPACE, VK_RWIN] {
            for reverse in [true, false] {
                let mut p = Press::default();
                for (key, down) in [
                    (VK_LWIN, true),
                    (key, true),
                    (if reverse { VK_LWIN } else { key }, false),
                    (if reverse { key } else { VK_LWIN }, false),
                ] {
                    assert!(!p.step(key, down, false));
                }
                assert!(!p.step(VK_LWIN, true, false));
                assert!(p.step(VK_LWIN, false, false));
            }
        }
    }
}

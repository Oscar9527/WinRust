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
    static COMPACT: Cell<bool> = const { Cell::new(false) };
    static HEIGHT: Cell<i32> = const { Cell::new(i32::MAX) };
}

pub(super) fn height_cap() -> i32 { HEIGHT.get() }

fn available_height(bottom: i32, menu_bottom: i32, gap: i32, margin: i32, minimum: i32) -> i32 {
    (bottom - menu_bottom - gap - margin).max(minimum)
}

pub(super) fn compact() -> bool {
    COMPACT.get()
}

// Clear animation and stale hit regions immediately, even if the bar fits.
unsafe fn set_compact(bar: HWND, value: bool) {
    if COMPACT.replace(value) == value { return; }
    MAG_P.set(0.0);
    MAG_T.set(0.0);
    LAST_WAVE.set(None);
    BOUNCE.set((i32::MIN, 0));
    if bar.is_null() { return; }
    if value {
        hide_tip(bar);
        thumbs::hide_preview();
    }
    InvalidateRect(bar, null(), 0);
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

pub(super) unsafe fn active(bar: HWND) -> bool {
    if LEGACY_TASKBAR {
        return false;
    }
    let fg = GetForegroundWindow();
    let menu = !fg.is_null() && is_start(&exe_of(fg));
    if START.replace(menu) && !menu {
        UNTIL.set(0);
    }
    let reveal = menu || now_ms() < UNTIL.get();
    let cap = if menu && glass_magnify() && !at_top() && !vert() {
        let (left, _, right, bottom) = usable_screen();
        let r = frame(fg);
        if r.right > left && r.left < right {
            available_height(bottom, r.bottom, dock_gap(), sc(2), sc(32))
        } else { i32::MAX }
    } else { i32::MAX };
    let changed = HEIGHT.replace(cap) != cap;
    set_compact(bar, reveal);
    if changed && !bar.is_null() { sync_dock_size(bar); }
    reveal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_clearance_limits_only_the_height_that_would_overlap() {
        assert_eq!(48.min(available_height(1080, 1042, 2, 2, 32)), 34);
        assert_eq!(48.min(available_height(945, 885, 2, 2, 32)), 48);
        assert_eq!(available_height(1080, 1080, 2, 2, 32), 32);
        assert_eq!(available_height(1620, 1563, 3, 3, 48), 51);
    }

    #[test]
    fn opening_start_clears_animation_and_hit_regions_but_preserves_hover() {
        unsafe {
            MAG_ON.set(true);
            MAG_P.set(1.0);
            BOUNCE.set((3, now_ms()));
            LAST_WAVE.set(Some((20.0, 20.0, vec![(3, 40.0, 110.0)])));
            set_compact(null_mut(), true);
            assert!(LAST_WAVE.take().is_none());
            assert_eq!(step_magnify().1, 0.0);
            assert_eq!(bounce_offset(3), 0);
            assert!(MAG_ON.get());
            assert_eq!(BOUNCE.get().0, i32::MIN);
            set_compact(null_mut(), false);
            assert!(!compact());
            assert!(MAG_ON.get());
            MAG_ON.set(false);
        }
    }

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

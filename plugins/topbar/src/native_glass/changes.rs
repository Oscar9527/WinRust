//! Filter WinEvents before they reach the shared desktop visual. DWM already
//! follows a surface's pixels. Only a change in its placement or stacking
//! within the blur input can require rebuilding the window list.
use super::*;

#[derive(Default)]
pub(super) struct Changes {
    strip: Option<Rect>,
    windows: HashMap<usize, Rect>,
    foreground: usize,
}

fn intersects((x, y, w, h): Rect, (l, t, width, height): Rect) -> bool {
    w > 0 && h > 0 && x < l + width && y < t + height && x + w > l && y + h > t
}

unsafe fn bounds(w: HWND) -> Option<Rect> {
    if IsWindowVisible(w) == 0 || IsIconic(w) != 0 || GetAncestor(w, GA_PARENT) != GetDesktopWindow() {
        return None;
    }
    let mut r = RECT::default();
    (GetWindowRect(w, &mut r) != 0).then_some((r.left, r.top, r.right - r.left, r.bottom - r.top))
}

impl Changes {
    // Prime once per layout, including windows already open before the Dock.
    // Retaining the old intersection lets us handle a move *out* of the strip.
    pub(super) unsafe fn prime(&mut self, area: RECT, bar: HWND, surface: HWND) {
        self.strip = Some((area.left, area.top, area.right - area.left, area.bottom - area.top));
        self.windows.clear();
        self.foreground = GetForegroundWindow() as usize;
        unsafe extern "system" fn collect(w: HWND, context: LPARAM) -> i32 {
            let changes = &mut *(context as *mut Changes);
            changes.track(w as usize, EVENT_OBJECT_SHOW, bounds(w));
            1
        }
        EnumWindows(Some(collect), self as *mut Changes as LPARAM);
        self.windows.remove(&(bar as usize));
        self.windows.remove(&(surface as usize));
    }

    pub(super) unsafe fn event(&mut self, w: HWND, event: u32) -> bool {
        if w.is_null() {
            return false;
        }
        let rect = match event {
            EVENT_OBJECT_HIDE | EVENT_OBJECT_DESTROY | EVENT_OBJECT_CLOAKED | EVENT_SYSTEM_MINIMIZESTART => None,
            EVENT_OBJECT_SHOW
            | EVENT_OBJECT_LOCATIONCHANGE
            | EVENT_OBJECT_UNCLOAKED
            | EVENT_SYSTEM_FOREGROUND
            | EVENT_SYSTEM_MINIMIZEEND => bounds(w),
            _ => return false,
        };
        self.track(w as usize, event, rect)
    }

    fn track(&mut self, window: usize, event: u32, rect: Option<Rect>) -> bool {
        let Some(area) = self.strip else {
            return false;
        };
        let raised = event == EVENT_SYSTEM_FOREGROUND && std::mem::replace(&mut self.foreground, window) != window;
        if let Some(r) = rect.filter(|&r| intersects(r, area)) {
            let moved = self.windows.insert(window, r) != Some(r);
            // A previously cloaked UWP window may have kept its bounds.
            moved || raised || event == EVENT_OBJECT_UNCLOAKED
        } else {
            self.windows.remove(&window).is_some()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Changes {
        Changes { strip: Some((-1500, 970, 1100, 110)), ..Changes::default() }
    }
    #[test]
    fn typing_and_unrelated_popups_do_not_resubmit_the_desktop() {
        let mut state = fixture();
        let app = Some((-1650, 0, 1550, 1050));
        assert!(state.track(1, EVENT_SYSTEM_FOREGROUND, app));
        for i in 0..240 {
            let popup = Some((-1240 + i, 500, 170, 45));
            assert!(!state.track(1, EVENT_OBJECT_LOCATIONCHANGE, app));
            assert!(!state.track(1, EVENT_SYSTEM_FOREGROUND, app));
            assert!(!state.track(2, EVENT_OBJECT_SHOW, popup));
            assert!(!state.track(2, EVENT_OBJECT_LOCATIONCHANGE, popup));
            assert!(!state.track(2, EVENT_OBJECT_HIDE, None));
        }
    }
    #[test]
    fn window_entering_the_blur_margin_moving_away_or_disappearing_updates_once() {
        let mut state = fixture();
        let outside = Some((-1234, 800, 140, 170));
        let margin = Some((-1234, 801, 140, 170));
        assert!(!state.track(3, EVENT_OBJECT_SHOW, outside));
        assert!(state.track(3, EVENT_OBJECT_LOCATIONCHANGE, margin));
        assert!(!state.track(3, EVENT_OBJECT_LOCATIONCHANGE, margin));
        assert!(state.track(3, EVENT_OBJECT_LOCATIONCHANGE, outside));
        assert!(state.track(3, EVENT_OBJECT_SHOW, margin));
        assert!(state.track(3, EVENT_OBJECT_DESTROY, None));
        assert!(!state.track(3, EVENT_OBJECT_HIDE, None));
    }
    #[test]
    fn foreground_switches_reorder_equal_sized_windows() {
        let mut state = fixture();
        let bounds = Some((-1920, 0, 1920, 1080));
        for i in [3, 4, 3, 4] {
            assert!(state.track(i, EVENT_SYSTEM_FOREGROUND, bounds));
            assert!(!state.track(i, EVENT_SYSTEM_FOREGROUND, bounds));
        }
    }
}

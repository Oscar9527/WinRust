//! Track the window surfaces behind the glass. DWM already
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

// Keep the occlusion test conservative. A translucent or shaped window
// must never discard the surface visible through it.
fn contains_visible(cover: Rect, source: Rect, area: Rect) -> bool {
    let (x, y, w, h) = source;
    let (l, t, a, b) = area;
    let (cx, cy, cw, ch) = cover;
    cx <= x.max(l) && cy <= y.max(t) && cx + cw >= (x + w).min(l + a) && cy + ch >= (y + h).min(t + b)
}

unsafe fn opaque_part(w: HWND, rect: Rect, shell: HWND) -> Option<Rect> {
    let ex = GetWindowLongPtrW(w, GWL_EXSTYLE) as u32;
    if ex & (WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP) != 0
        || w == shell
        || GetWindowRgnBox(w, &mut RECT::default()) != 0
    {
        return None;
    }
    // Skip invisible resize borders, including the overscan of a zoomed
    // window. Ignore the rounded corners when deciding what it can hide.
    let r = frame(w);
    let pad = if IsZoomed(w) != 0 { 0 } else { 16 };
    let (x, y, width, height) = rect;
    let (l, t) = (r.left.max(x) + pad, r.top.max(y) + pad);
    let (right, bottom) = (r.right.min(x + width) - pad, r.bottom.min(y + height) - pad);
    (l < right && t < bottom).then_some((l, t, right - l, bottom - t))
}

impl Changes {
    // Keep the previous intersections for moves out of the input strip.
    // EnumWindows walks from front to back. A topmost tooltip above the
    // backing window is already composited on screen and must not be mirrored.
    pub(super) unsafe fn snapshot(
        &mut self,
        area: RECT,
        bar: HWND,
        surface: HWND,
        shell: HWND,
    ) -> Option<Vec<host::Source>> {
        self.strip = Some((area.left, area.top, area.right - area.left, area.bottom - area.top));
        self.windows.clear();
        self.foreground = GetForegroundWindow() as usize;
        struct Snapshot<'a> {
            state: &'a mut Changes,
            bar: HWND,
            surface: HWND,
            shell: HWND,
            below: bool,
            sources: Vec<host::Source>,
            area: Rect,
            covers: Vec<Rect>,
        }
        unsafe extern "system" fn collect(w: HWND, context: LPARAM) -> i32 {
            let s = &mut *(context as *mut Snapshot<'_>);
            if w == s.surface {
                s.below = true;
                return 1;
            }
            if w == s.bar || w == s.shell {
                return 1;
            }
            let Some(rect) = bounds(w) else { return 1 };
            if !s.state.track(w as usize, EVENT_OBJECT_SHOW, Some(rect)) || !s.below {
                return 1;
            }
            if s.covers.iter().any(|&cover| contains_visible(cover, rect, s.area)) {
                return 1;
            }
            let mut cloak = 0u32;
            if DwmGetWindowAttribute(w, 14, (&mut cloak as *mut u32).cast(), 4) == 0 && cloak != 0 {
                return 1;
            }
            let mut affinity = 0;
            if GetWindowDisplayAffinity(w, &mut affinity) != 0 && affinity != 0 {
                return 1;
            }
            let mut pid = 0;
            if GetWindowThreadProcessId(w, &mut pid) != 0 {
                s.sources.push(host::Source { window: w, pid, bounds: rect });
                if s.covers.len() < 16
                    && let Some(cover) = opaque_part(w, rect, s.shell)
                {
                    s.covers.push(cover);
                }
            }
            1
        }
        let area = (area.left, area.top, area.right - area.left, area.bottom - area.top);
        let mut scan =
            Snapshot { state: self, bar, surface, shell, below: false, sources: Vec::new(), area, covers: Vec::new() };
        // An empty desktop is valid. An incomplete enumeration is not.
        let ok = EnumWindows(Some(collect), &mut scan as *mut _ as LPARAM) != 0;
        (ok && scan.below).then_some(scan.sources)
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
    fn only_a_fully_hidden_slice_can_be_discarded() {
        let area = (-1600, 900, 1000, 100);
        let source = (-1920, 0, 1920, 1080);
        assert!(contains_visible(area, source, area));
        assert!(!contains_visible((-1600, 900, 1000, 99), source, area));
        assert!(!contains_visible((-1599, 900, 1000, 100), source, area));
        assert!(contains_visible((-1600, 900, 20, 40), (-1620, 890, 40, 50), area));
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

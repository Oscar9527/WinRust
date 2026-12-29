//! Give back only the strip reserved by an Explorer bar that we hid.
//! The marker lives on that window so the existing crash guard can undo
//! the change. Preserve restore rectangles and Explorer preferences.
use super::*;

const RELEASED: &str = "WinRust.Dock.ReleasedWorkArea";

#[derive(Clone, Copy)]
struct Area {
    monitor: Bounds,
    work: Bounds,
    tray: Bounds,
}

fn bounds(r: RECT) -> Bounds {
    (r.left, r.top, r.right, r.bottom)
}

impl Area {
    unsafe fn read(h: HWND) -> Option<Self> {
        let mut info = MONITORINFO::default();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        let mut tray = RECT::default();
        let monitor = MonitorFromWindow(h, MONITOR_DEFAULTTONULL);
        if monitor.is_null()
            || GetMonitorInfoW(monitor, &mut info) == 0
            || GetWindowRect(h, &mut tray) == 0
        {
            return None;
        }
        let a = Self {
            monitor: bounds(info.rcMonitor),
            work: bounds(info.rcWork),
            tray: bounds(tray),
        };
        (a.tray.0 < a.tray.2 && a.tray.1 < a.tray.3).then_some(a)
    }

    // Discard stale state after a display change or taskbar relocation.
    fn token(self) -> usize {
        key_of((self.monitor, self.tray)) as u32 as usize
    }

    fn release(self) -> Option<Bounds> {
        let target = extend(self.work, self.monitor, self.tray);
        (target != self.work).then_some(target)
    }

    fn restore(self, token: usize) -> Option<Bounds> {
        if token != self.token() {
            return None;
        }
        let (l, t, r, b) = self.work;
        let (ml, mt, mr, mb) = self.monitor;
        let (x, y, u, v) = self.tray;
        // Other appbars may have appeared. Preserve their current margins,
        // and never take space twice from an edge Windows already restored.
        let target = if b == mb && v == mb && x <= l && u >= r && y > t {
            (l, t, r, y)
        } else if t == mt && y == mt && x <= l && u >= r && v < b {
            (l, v, r, b)
        } else if r == mr && u == mr && y <= t && v >= b && x > l {
            (l, t, x, b)
        } else if l == ml && x == ml && y <= t && v >= b && u < r {
            (u, t, r, b)
        } else {
            return None;
        };
        (target != self.work && extend(target, self.monitor, self.tray) == self.work)
            .then_some(target)
    }
}

// Standard maximized windows overhang the work area by their invisible
// resize borders. Transfer only those borders, never a stale position, to
// the new work area. Ignore snapped, spanning and already adapted windows.
fn resized(current: Bounds, before: Bounds, after: Bounds) -> Option<Bounds> {
    let (l, t, r, b) = (
        before.0 - current.0,
        before.1 - current.1,
        current.2 - before.2,
        current.3 - before.3,
    );
    if before == after
        || ![l, t, r, b].iter().all(|m| (0..=48).contains(m))
        || (l - r).abs() > 2
        || (t - b).abs() > 2
    {
        return None;
    }
    Some((after.0 - l, after.1 - t, after.2 + r, after.3 + b))
}

unsafe fn adapt_maximized(h: HWND, before: Bounds, after: Bounds) {
    let mut rect = RECT::default();
    if IsIconic(h) != 0 || IsZoomed(h) == 0 || GetWindowRect(h, &mut rect) == 0 {
        return;
    }
    let Some((l, t, r, b)) = resized(bounds(rect), before, after) else {
        return;
    };
    SetWindowPos(
        h,
        null_mut(),
        l,
        t,
        r - l,
        b - t,
        SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
    );
}

unsafe extern "system" fn reflow(h: HWND, data: LPARAM) -> i32 {
    let &(before, after) = &*(data as *const (Bounds, Bounds));
    if IsZoomed(h) == 0 || !task_candidate(h) {
        return 1;
    }
    let mut cloaked = 0u32;
    if DwmGetWindowAttribute(h, 14, (&mut cloaked as *mut u32).cast(), 4) == 0 && cloaked != 0 {
        return 1;
    }
    adapt_maximized(h, before, after);
    1
}

unsafe fn apply(before: Bounds, target: Bounds) -> bool {
    let (left, top, right, bottom) = target;
    let mut rect = RECT {
        left,
        top,
        right,
        bottom,
    };
    // Session only. Avoid waiting synchronously for hung applications.
    if SystemParametersInfoW(SPI_SETWORKAREA, 0, (&mut rect as *mut RECT).cast(), 0) == 0 {
        click_status::event("work-area-refused");
        return false;
    }
    PostMessageW(
        HWND_BROADCAST,
        WM_SETTINGCHANGE,
        SPI_SETWORKAREA as usize,
        0,
    );
    // WM_SETTINGCHANGE alone leaves some existing maximized windows at
    // their previous height. Reconcile once per actual work-area change.
    let transition = (before, target);
    EnumWindows(Some(reflow), &transition as *const _ as LPARAM);
    true
}

thread_local! {
    static RETRIES: RefCell<HashMap<usize, (u64, u32)>> = RefCell::new(HashMap::new());
}

pub(super) unsafe fn sync(h: HWND, overlay: bool) {
    let key = wide(RELEASED);
    let previous = GetPropW(h, key.as_ptr()) as usize;
    if !overlay && previous == 0 {
        return;
    }
    let Some(area) = Area::read(h) else { return };
    update(h, &key, previous, area, overlay, |r| apply(area.work, r));
}

unsafe fn update(
    h: HWND,
    key: &[u16],
    previous: usize,
    area: Area,
    overlay: bool,
    set: impl FnOnce(Bounds) -> bool,
) {
    if !overlay {
        if let Some(target) = area.restore(previous) {
            if !set(target) {
                return;
            }
        }
        RemovePropW(h, key.as_ptr());
        RETRIES.with_borrow_mut(|cache| cache.remove(&(h as usize)));
        return;
    }
    let Some(target) = area.release() else { return };
    // Explorer can reset the work area repeatedly. Bound retries per screen.
    let allowed = RETRIES.with_borrow_mut(|cache| {
        let gate = cache.entry(h as usize).or_default();
        let (next, allowed) = drift_gate(*gate, now_ms());
        *gate = next;
        allowed
    });
    if !allowed {
        return;
    }
    if SetPropW(h, key.as_ptr(), area.token() as _) == 0 {
        return;
    }
    if !set(target) {
        RemovePropW(h, key.as_ptr());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_only_the_old_maximized_edges_and_keep_the_invisible_border() {
        let before = (0, 0, 1920, 1042);
        let after = (0, 0, 1920, 1080);
        let original = (-9, -9, 1929, 1051);
        let full = (-9, -9, 1929, 1089);
        assert_eq!(resized(original, before, after), Some(full));
        assert_eq!(resized(full, after, before), Some(original));
        assert_eq!(resized(before, before, after), Some(after));
        assert_eq!(resized(full, before, after), None);
        assert_eq!(resized((0, 0, 960, 1042), before, after), None);
        assert_eq!(resized((-1920, 0, 1920, 1042), before, after), None);
        assert_eq!(resized((-1920, 0, 0, 1042), before, after), None);
    }

    #[test]
    fn private_maximized_window_keeps_restore_position_and_focus() {
        unsafe {
            let fg = GetForegroundWindow();
            let h = CreateWindowExW(
                0,
                wide("Static").as_ptr(),
                null(),
                WS_OVERLAPPEDWINDOW | WS_MAXIMIZE,
                60,
                60,
                440,
                260,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!h.is_null() && IsWindowVisible(h) == 0 && IsZoomed(h) != 0);
            let placement = || {
                let mut p = WINDOWPLACEMENT::default();
                p.length = size_of::<WINDOWPLACEMENT>() as u32;
                assert_ne!(GetWindowPlacement(h, &mut p), 0);
                bounds(p.rcNormalPosition)
            };
            let rect = || {
                let mut r = RECT::default();
                assert_ne!(GetWindowRect(h, &mut r), 0);
                bounds(r)
            };
            let normal = placement();
            let original = rect();
            let mut mi = MONITORINFO::default();
            mi.cbSize = size_of::<MONITORINFO>() as u32;
            assert_ne!(
                GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi),
                0
            );
            let before = bounds(mi.rcWork);
            let mut target = before;
            // A private test window cannot exceed the current work area.
            // Simulate reserving the strip first, then releasing it.
            target.3 -= 38;
            adapt_maximized(h, before, target);
            assert!(
                (rect().3 - (original.3 - 38)).abs() <= 1,
                "initial={original:?} actual={:?}",
                rect()
            );
            assert_ne!(IsZoomed(h), 0);
            assert_eq!(placement(), normal);
            adapt_maximized(h, target, before);
            assert_eq!(rect(), original);
            assert_eq!(placement(), normal);
            assert_eq!(GetForegroundWindow(), fg);
            DestroyWindow(h);
        }
    }

    #[test]
    fn release_and_restore_match_only_the_managed_edge() {
        let m = (0, 0, 1920, 1080);
        for (work, tray) in [
            ((0, 0, 1920, 1042), (0, 1042, 1920, 1080)),
            ((0, 48, 1920, 1080), (0, 0, 1920, 48)),
            ((48, 0, 1920, 1080), (0, 0, 48, 1080)),
            ((0, 0, 1872, 1080), (1872, 0, 1920, 1080)),
        ] {
            let a = Area {
                monitor: m,
                work,
                tray,
            };
            assert_eq!(a.release(), Some(m));
            assert_eq!(a.restore(a.token()), None);
            let full = Area { work: m, ..a };
            assert_eq!(full.release(), None);
            assert_eq!(full.restore(a.token()), Some(work));
            assert_eq!(full.restore(0), None);
        }
    }

    #[test]
    fn protect_other_reservations_and_negative_monitor_coordinates() {
        let a = Area {
            monitor: (-1920, -200, 0, 880),
            work: (-1870, -188, 0, 832),
            tray: (-1920, 832, 0, 880),
        };
        assert_eq!(a.release(), Some((-1870, -188, 0, 880)));
        let full = Area {
            work: (-1870, -180, 0, 880),
            ..a
        };
        assert_eq!(full.restore(a.token()), Some((-1870, -180, 0, 832)));
        let changed = Area {
            work: (-1870, -180, 0, 800),
            ..a
        };
        assert_eq!(changed.release(), None);
        assert_eq!(changed.restore(a.token()), None);
        let moved = Area {
            tray: (-1920, 820, 0, 880),
            ..full
        };
        assert_eq!(moved.restore(a.token()), None);
    }

    #[test]
    fn a_temporary_bar_can_restore_the_release_without_in_process_state() {
        // Real Win32 window properties and a simulated screen. The test never
        // changes the user's work area, Explorer or existing application sizes.
        unsafe {
            let h = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                wide("Static").as_ptr(),
                null(),
                WS_POPUP,
                -800,
                -800,
                320,
                40,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!h.is_null());
            let key = wide(RELEASED);
            let mut a = Area {
                monitor: (0, 0, 1920, 1080),
                work: (0, 0, 1920, 1042),
                tray: (0, 1042, 1920, 1080),
            };
            let initial = a.work;
            let mut writes = Vec::new();
            let mut step = |overlay: bool, a: &mut Area, succeed: bool| {
                let previous = GetPropW(h, key.as_ptr()) as usize;
                update(h, &key, previous, *a, overlay, |target| {
                    writes.push(target);
                    if succeed {
                        a.work = target;
                    }
                    succeed
                });
            };
            step(true, &mut a, false);
            assert!(GetPropW(h, key.as_ptr()).is_null());
            step(true, &mut a, true);
            assert_eq!(a.work, a.monitor);
            for _ in 0..40 {
                step(true, &mut a, true);
            }
            RETRIES.with_borrow_mut(HashMap::clear);
            step(false, &mut a, true);
            assert_eq!(a.work, initial);
            assert!(GetPropW(h, key.as_ptr()).is_null());
            assert_eq!(writes, [a.monitor, a.monitor, initial]);
            DestroyWindow(h);
        }
    }
}

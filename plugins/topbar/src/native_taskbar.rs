//! Manage Explorer taskbar visibility. Never modify the
//! user's autohide setting, register an appbar or move application windows.
use super::*;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

const MARK: &str = "WinRust.Dock.HiddenBy";
type Bounds = (i32, i32, i32, i32);
thread_local! {
    static GUARD: RefCell<Option<std::process::Child>> = const { RefCell::new(None) };
    static EDGES: RefCell<Vec<Bounds>> = const { RefCell::new(Vec::new()) };
}

unsafe fn explorer_trays() -> impl Iterator<Item = HWND> {
    tray()
        .into_iter()
        .filter(|&h| !h.is_null() && exe_of(h).ends_with("\\explorer.exe"))
}

// A blocked wait consumes no polling CPU. No service, startup task or global
// input hook. If the Dock crashes, restore only windows marked by that PID.
pub(super) unsafe fn guard_mode() -> bool {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--taskbar-guard") {
        return false;
    }
    if let Some(pid) = args
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|pid| *pid != 0)
    {
        let process = OpenProcess(0x00100000, 0, pid); // SYNCHRONIZE
        if !process.is_null() {
            WaitForSingleObject(process, u32::MAX);
            CloseHandle(process);
        }
        restore(pid);
    }
    true
}

fn guard_ready() -> bool {
    GUARD.with_borrow_mut(|slot| {
        if slot
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
        {
            return true;
        }
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        *slot = Command::new(exe)
            .arg("--taskbar-guard")
            .arg(std::process::id().to_string())
            .creation_flags(0x08000000)
            .spawn()
            .ok();
        slot.is_some()
    })
}

unsafe fn show(h: HWND, mark: &[u16], pid: u32) {
    let owner = GetPropW(h, mark.as_ptr()) as usize as u32;
    if owner != 0 && (pid == 0 || owner == pid) {
        RemovePropW(h, mark.as_ptr());
        ShowWindowAsync(h, SW_SHOWNA);
    }
}

pub(super) unsafe fn restore(pid: u32) {
    let key = wide(MARK);
    for h in explorer_trays() {
        show(h, &key, pid);
    }
    EDGES.with_borrow_mut(Vec::clear);
}

pub(super) unsafe fn sync() {
    let key = wide(MARK);
    let pid = std::process::id();
    let visible = opt(Opt::ShowWindowsBar) != 0;
    let primary = find_other("Shell_TrayWnd");
    let mut edges = Vec::new();
    let mut deferred = false;
    for h in explorer_trays() {
        if visible || (h != primary && !second::enabled()) {
            show(h, &key, pid);
            continue;
        }
        let owned = GetPropW(h, key.as_ptr()) as usize == pid as usize;
        let shown = IsWindowVisible(h) != 0;
        if (!owned && !shown) || !guard_ready() {
            continue;
        }
        if !owned && SetPropW(h, key.as_ptr(), pid as usize as _) == 0 {
            continue;
        }
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r) != 0 {
            edges.push((r.left, r.top, r.right, r.bottom));
        }
        if shown {
            if win_reveal::defer_taskbar_hide() {
                deferred = true;
            } else {
                hide_without_activation(h);
            }
        }
    }
    thread_local! { static DEFERRED: Cell<bool> = const { Cell::new(false) }; }
    if DEFERRED.replace(deferred) != deferred {
        click_status::event(if deferred {
            "shell-taskbar-deferred"
        } else {
            "shell-taskbar-resumed"
        });
    }
    EDGES.set(edges);
}

// SW_HIDE can select another active window. Do not let a visibility
// update compete with the application Windows is about to launch.
unsafe fn hide_without_activation(h: HWND) {
    SetWindowPos(
        h,
        null_mut(),
        0,
        0,
        0,
        0,
        SWP_ASYNCWINDOWPOS
            | SWP_HIDEWINDOW
            | SWP_NOACTIVATE
            | SWP_NOZORDER
            | SWP_NOOWNERZORDER
            | SWP_NOMOVE
            | SWP_NOSIZE,
    );
}

// Expand the Dock's own bounds only across the strip we actually hid.
// Preserve work-area reservations made by other applications.
pub(super) fn available(work: Bounds, monitor: Bounds) -> Bounds {
    EDGES.with_borrow(|edges| {
        edges
            .iter()
            .fold(work, |area, &edge| extend(area, monitor, edge))
    })
}

fn extend((l, t, r, b): Bounds, (ml, mt, mr, mb): Bounds, (x, y, u, v): Bounds) -> Bounds {
    if x <= l && u >= r && y == b && v == mb {
        (l, t, r, mb)
    } else if x <= l && u >= r && v == t && y == mt {
        (l, mt, r, b)
    } else if y <= t && v >= b && x == r && u == mr {
        (l, t, mr, b)
    } else if y <= t && v >= b && u == l && x == ml {
        (ml, t, r, b)
    } else {
        (l, t, r, b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn hiding_a_test_taskbar_preserves_the_active_window() {
        unsafe {
            let mock = CreateWindowExW(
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
            assert!(!mock.is_null());
            ShowWindow(mock, SW_SHOWNOACTIVATE);
            assert_ne!(IsWindowVisible(mock), 0);
            let before = GetForegroundWindow();
            hide_without_activation(mock);
            let after = GetForegroundWindow();
            let visible = IsWindowVisible(mock);
            DestroyWindow(mock);
            assert_eq!(visible, 0);
            assert_eq!(before, after);
        }
    }
    #[test]
    fn respects_unrelated_reserved_space() {
        let m = (0, 0, 1920, 1080);
        assert_eq!(extend((0, 0, 1920, 1032), m, (0, 1032, 1920, 1080)), m);
        assert_eq!(extend((0, 48, 1920, 1080), m, (0, 0, 1920, 48)), m);
        assert_eq!(extend((48, 0, 1920, 1080), m, (0, 0, 48, 1080)), m);
        assert_eq!(extend((0, 0, 1872, 1080), m, (1872, 0, 1920, 1080)), m);
        let work = (0, 0, 1920, 1000);
        assert_eq!(extend(work, m, (0, 1032, 1920, 1080)), work);
        assert_eq!(extend(work, m, (-1920, 1000, 0, 1080)), work);
    }
}

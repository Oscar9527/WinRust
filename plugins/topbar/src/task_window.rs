//! A folder can share a process with the desktop. Window commands must
//! not turn into process-wide actions against the Windows shell.
use super::*;

pub(super) fn is_surface(class: &[u16]) -> bool {
    [
        "topbar",
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
    ]
    .iter()
    .any(|name| name.len() == class.len() && class.iter().copied().eq(name.encode_utf16()))
}

unsafe fn surface(hwnd: HWND) -> bool {
    if hwnd.is_null() || hwnd == GetShellWindow() || hwnd == GetDesktopWindow() {
        return true;
    }
    let mut name = [0u16; 64];
    let n = GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32);
    n <= 0 || is_surface(&name[..n as usize])
}

pub(super) unsafe fn post_close(hwnd: HWND) -> bool {
    !surface(hwnd) && PostMessageW(hwnd, WM_CLOSE, 0, 0) != 0
}

pub(super) struct TaskWindow {
    pub(super) hwnd: HWND,
    pub(super) pid: u32,
    thread: u32,
}

impl TaskWindow {
    pub(super) unsafe fn capture(hwnd: HWND) -> Option<Self> {
        let mut pid = 0;
        let thread = GetWindowThreadProcessId(hwnd, &mut pid);
        (thread != 0 && pid != 0 && !surface(hwnd)).then_some(Self { hwnd, pid, thread })
    }

    pub(super) unsafe fn current(&self) -> bool {
        let mut pid = 0;
        GetWindowThreadProcessId(self.hwnd, &mut pid) == self.thread
            && pid == self.pid
            && !surface(self.hwnd)
    }

    pub(super) unsafe fn can_end(&self) -> bool {
        if !self.current() {
            return false;
        }
        let mut shell = 0;
        GetWindowThreadProcessId(GetShellWindow(), &mut shell);
        can_end_process(self.pid, shell, &exe_of(self.hwnd))
    }
}

fn can_end_process(pid: u32, shell: u32, exe: &str) -> bool {
    pid != 0
        && pid != shell
        && pid != std::process::id()
        && !exe.is_empty()
        && !exe
            .rsplit('\\')
            .next()
            .unwrap_or_default()
            .eq_ignore_ascii_case("explorer.exe")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_is_a_task_but_never_a_process_target() {
        for cls in [
            "Progman",
            "WorkerW",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            "topbar",
        ] {
            assert!(is_surface(&cls.encode_utf16().collect::<Vec<_>>()));
        }
        assert!(!is_surface(
            &"CabinetWClass".encode_utf16().collect::<Vec<_>>()
        ));
        assert!(!can_end_process(8, 7, r"C:\Windows\EXPLORER.EXE"));
        assert!(!can_end_process(7, 7, r"C:\custom\shell.exe"));
        assert!(!can_end_process(8, 7, ""));
        assert!(!can_end_process(0, 7, "app.exe"));
        assert!(can_end_process(8, 7, r"C:\apps\myexplorer.exe"));
    }

    #[test]
    fn stale_menu_targets_are_ignored() {
        unsafe {
            let w = CreateWindowExW(
                0,
                wide("Static").as_ptr(),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!w.is_null());
            let mut task = TaskWindow::capture(w).unwrap();
            assert!(task.current());
            assert!(!task.can_end());
            task.pid = task.pid.wrapping_add(1);
            assert!(!task.current());
            task.pid = std::process::id();
            assert!(post_close(w));
            let mut msg = MSG::default();
            assert_ne!(PeekMessageW(&mut msg, w, WM_CLOSE, WM_CLOSE, PM_REMOVE), 0);
            DestroyWindow(w);
            assert!(!task.current());
            assert!(!task.can_end());
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn desktop_filter_and_shell_protection() {
        unsafe extern "system" fn snapshot(h: HWND, lp: LPARAM) -> i32 {
            (*(lp as *mut Vec<HWND>)).push(h);
            1
        }
        unsafe {
            let mut windows = Vec::<HWND>::new();
            assert_ne!(
                EnumWindows(Some(snapshot), &mut windows as *mut _ as LPARAM),
                0
            );
            let shell = GetShellWindow();
            assert!(!shell.is_null());
            assert!(TaskWindow::capture(shell).is_none());
            let mut queries = 0;
            let mut folders = 0;
            for &h in &windows {
                let mut class = [0u16; 64];
                let n = GetClassNameW(h, class.as_mut_ptr(), 64);
                let cls = String::from_utf16_lossy(&class[..n as usize]);
                let candidate = task_candidate(h);
                queries += usize::from(candidate);
                if is_surface(&class[..n as usize]) {
                    assert!(!candidate && TaskWindow::capture(h).is_none());
                }
                if cls == "CabinetWClass"
                    && candidate
                    && exe_of(h).to_ascii_lowercase().ends_with(r"\explorer.exe")
                {
                    if let Some(task) = TaskWindow::capture(h) {
                        assert!(!task.can_end());
                        folders += 1;
                    }
                }
            }
            println!(
                "DWM queries per scan {} -> {queries}, protected folders {folders}",
                windows.len()
            );
            for (ex, visible, expected) in [
                (0, false, false),
                (0, true, true),
                (WS_EX_TOOLWINDOW, true, false),
                (WS_EX_TOOLWINDOW | WS_EX_APPWINDOW, true, true),
                (WS_EX_NOACTIVATE | WS_EX_APPWINDOW, true, false),
            ] {
                let h = CreateWindowExW(
                    ex,
                    wide("Static").as_ptr(),
                    wide("Filter test").as_ptr(),
                    WS_POPUP,
                    -32000,
                    -32000,
                    10,
                    10,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                );
                assert!(!h.is_null());
                if visible {
                    ShowWindow(h, SW_SHOWNOACTIVATE);
                }
                let actual = task_candidate(h);
                DestroyWindow(h);
                assert_eq!(actual, expected, "ex={ex} visible={visible}");
            }
        }
    }
}

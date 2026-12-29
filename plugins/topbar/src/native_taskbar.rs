//! Manage Explorer taskbar visibility. Never modify the
//! user's autohide setting or register an appbar. See work_area for the
//! temporary reservation change while the Dock auto-hides.
use super::*;
mod work_area;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

const MARK: &str = "WinRust.Dock.HiddenBy";
type Bounds = (i32, i32, i32, i32);
thread_local! {
    static REQUESTED: Cell<bool> = const { Cell::new(false) };
    static YIELDED: Cell<bool> = const { Cell::new(false) };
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
        SetProcessDPIAware();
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
        work_area::sync(h, false);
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

pub(super) fn yielded() -> bool {
    YIELDED.get()
}

pub(super) fn handoff_enabled() -> bool {
    opt(Opt::StartTaskbar) != 0 && opt(Opt::ShowWindowsBar) == 0
}

fn managed_startup(command: &str, installed: &std::path::Path) -> bool {
    let cmd = command.trim();
    let path = cmd
        .strip_prefix('"')
        .and_then(|cmd| cmd.strip_suffix('"'))
        .unwrap_or(cmd);
    !path.is_empty() && path.eq_ignore_ascii_case(&installed.to_string_lossy())
}

// The installer registers one quoted path, with no arguments. Never remove
// another command that happens to share our value name or executable name.
unsafe fn disable_login(run: &str, installed: &std::path::Path) -> Result<(), ()> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::*;
    let mut key = null_mut();
    match RegOpenKeyExW(
        HKEY_CURRENT_USER,
        wide(run).as_ptr(),
        0,
        KEY_QUERY_VALUE | KEY_SET_VALUE,
        &mut key,
    ) {
        ERROR_FILE_NOT_FOUND => return Ok(()),
        ERROR_SUCCESS => {}
        _ => return Err(()),
    }
    let value = wide("WinRustPureDock");
    let mut buf = vec![0u16; 32768];
    let mut size = (buf.len() * 2) as u32;
    let status = RegGetValueW(
        key,
        null(),
        value.as_ptr(),
        RRF_RT_REG_SZ,
        null_mut(),
        buf.as_mut_ptr().cast(),
        &mut size,
    );
    let result = match status {
        ERROR_FILE_NOT_FOUND => Ok(()),
        ERROR_SUCCESS => {
            let cmd = String::from_utf16_lossy(&buf[..size as usize / 2]);
            if managed_startup(cmd.trim_end_matches('\0'), installed)
                && matches!(
                    RegDeleteValueW(key, value.as_ptr()),
                    ERROR_SUCCESS | ERROR_FILE_NOT_FOUND
                )
            {
                Ok(())
            } else {
                Err(())
            }
        }
        _ => Err(()),
    };
    RegCloseKey(key);
    result
}

pub(super) unsafe fn switch_to_windows() {
    let primary = find_other("Shell_TrayWnd");
    let ready = !primary.is_null() && explorer_trays().any(|h| h == primary);
    let installed = std::env::var_os("LOCALAPPDATA")
        .map(|root| PathBuf::from(root).join(r"WinRust\PureDock\topbar.exe"));
    if ready
        && installed.is_some_and(|path| {
            disable_login(r"Software\Microsoft\Windows\CurrentVersion\Run", &path).is_ok()
        })
    {
        // WM_DESTROY restores only taskbars owned by this instance.
        close_bar();
        return;
    }
    let message = t!("Не удалось вернуть панель Windows. Проверьте Проводник и автозагрузку.", "Could not restore the Windows taskbar. Check Explorer and Dock startup permissions.", ja: "Windows タスクバーを復元できません。エクスプローラーと自動起動の権限を確認してください。", pt: "Não foi possível restaurar a barra. Verifique o Explorer e a inicialização.", zh: "无法恢复 Windows 任务栏。请检查资源管理器和 Dock 启动项权限。Dock 将继续运行。");
    MessageBoxW(
        BAR.load(Relaxed) as HWND,
        wide(message).as_ptr(),
        wide("WinRust Dock").as_ptr(),
        MB_OK | MB_ICONWARNING,
    );
}

fn wants_shell(enabled: bool, open: bool, requested: bool, busy: bool) -> bool {
    enabled && (open || (requested && busy))
}

// While Start owns input, return Explorer's own taskbars. Keep the ownership
// mark so only bars we hid are shown and the watchdog can still restore them.
pub(super) unsafe fn handoff(open: bool) -> bool {
    if LEGACY_TASKBAR {
        return false;
    }
    let old = REQUESTED.get();
    let enabled = handoff_enabled();
    thread_local! { static PANEL_OPEN: Cell<bool> = const { Cell::new(false) }; }
    let entered = !PANEL_OPEN.replace(open) && open;
    if !old && !(enabled && open) {
        if entered && opt(Opt::ShowWindowsBar) == 0 {
            sync();
        }
        return false;
    }
    let request = wants_shell(
        enabled,
        open,
        old,
        enabled && old && !open && win_reveal::defer_taskbar_hide(),
    );
    if REQUESTED.replace(request) != request {
        sync();
    }
    let primary = find_other("Shell_TrayWnd");
    let ready = request
        && !primary.is_null()
        && IsWindowVisible(primary) != 0
        && exe_of(primary).ends_with("\\explorer.exe");
    if YIELDED.replace(ready) != ready {
        click_status::event(if ready {
            "shell-native-bar-visible"
        } else {
            "shell-return-dock"
        });
    }
    ready
}

pub(super) unsafe fn sync() {
    let key = wide(MARK);
    let pid = std::process::id();
    let visible = opt(Opt::ShowWindowsBar) != 0;
    let overlay = !visible && i18n::style::autohide();
    let primary = find_other("Shell_TrayWnd");
    let mut edges = Vec::new();
    let mut deferred = false;
    // Every caller (including the 60 ms window-event refresh and drift
    // recovery) must honour a Start -> Search transition. Never force a
    // hidden tray to show unless the user actually chose the handoff.
    let pause = win_reveal::protect_shell();
    for h in explorer_trays() {
        if visible || (h != primary && !second::enabled()) {
            show(h, &key, pid);
            continue;
        }
        let owned = GetPropW(h, key.as_ptr()) as usize == pid as usize;
        let shown = IsWindowVisible(h) != 0;
        // Only the configured mode matters. Hover, Start and the slide
        // animation must never resize maximized windows on every reveal.
        if owned && !overlay && !pause {
            work_area::sync(h, false);
        }
        if REQUESTED.get() && handoff_enabled() {
            if owned && !shown {
                visibility_without_activation(h, true);
            }
            continue;
        }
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
        if overlay && !shown && !pause {
            // The asynchronous hide has completed, and the watchdog can
            // restore both the taskbar and the edge if this process dies.
            work_area::sync(h, true);
        }
        if shown {
            if (pause && win_reveal::search_busy())
                || (handoff_enabled() && win_reveal::defer_taskbar_hide())
            {
                deferred = true;
            } else {
                visibility_without_activation(h, false);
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
unsafe fn visibility_without_activation(h: HWND, show: bool) {
    SetWindowPos(
        h,
        null_mut(),
        0,
        0,
        0,
        0,
        SWP_ASYNCWINDOWPOS
            | (if show { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW })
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
            visibility_without_activation(mock, false);
            assert_eq!(IsWindowVisible(mock), 0);
            visibility_without_activation(mock, true);
            assert_ne!(IsWindowVisible(mock), 0);
            assert_eq!(before, GetForegroundWindow());
            visibility_without_activation(mock, false);
            let after = GetForegroundWindow();
            let visible = IsWindowVisible(mock);
            DestroyWindow(mock);
            assert_eq!(visible, 0);
            assert_eq!(before, after);
        }
    }
    #[test]
    fn login_cleanup_is_idempotent_and_does_not_touch_unrelated_values() {
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::*;
        // A private volatile test key, never the user's real Run key.
        let run = format!(
            r"Software\WinRustDockTest{}-{}",
            std::process::id(),
            unsafe { now_ms() }
        );
        let path = std::path::Path::new(r"C:\User Space\WinRust\PureDock\topbar.exe");
        unsafe {
            let mut key = null_mut();
            let mut created = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    wide(&run).as_ptr(),
                    0,
                    null(),
                    REG_OPTION_VOLATILE,
                    KEY_QUERY_VALUE | KEY_SET_VALUE,
                    null(),
                    &mut key,
                    &mut created
                ),
                ERROR_SUCCESS
            );
            assert_eq!(created, REG_CREATED_NEW_KEY);
            let set = |name: &str, value: &str| {
                let data = wide(value);
                assert_eq!(
                    RegSetValueExW(
                        key,
                        wide(name).as_ptr(),
                        0,
                        REG_SZ,
                        data.as_ptr().cast(),
                        (data.len() * 2) as u32
                    ),
                    ERROR_SUCCESS
                );
            };
            let exists = |name: &str| {
                let mut size = 0;
                RegGetValueW(
                    key,
                    null(),
                    wide(name).as_ptr(),
                    RRF_RT_REG_SZ,
                    null_mut(),
                    null_mut(),
                    &mut size,
                ) == ERROR_SUCCESS
            };
            let own = "WinRustPureDock";
            set("OtherApp", "keep");
            set(own, "different.exe");
            assert!(disable_login(&run, path).is_err());
            assert!(exists(own));
            set(own, &format!("\"{}\"", path.display()));
            assert!(disable_login(&run, path).is_ok());
            assert!(!exists(own) && exists("OtherApp"));
            assert!(disable_login(&run, path).is_ok());
            RegCloseKey(key);
            assert_eq!(
                RegDeleteKeyW(HKEY_CURRENT_USER, wide(&run).as_ptr()),
                ERROR_SUCCESS
            );
        }
    }

    #[test]
    fn only_the_installed_dock_command_is_managed() {
        let path = std::path::Path::new(r"C:\User Space\WinRust\PureDock\topbar.exe");
        assert!(managed_startup(
            r#""C:\User Space\WinRust\PureDock\TOPBAR.EXE""#,
            path
        ));
        assert!(!managed_startup(r"C:\Other\topbar.exe", path));
        assert!(!managed_startup(
            r#""C:\User Space\WinRust\PureDock\topbar.exe" --test"#,
            path
        ));
    }

    #[test]
    fn shell_handoff_only_extends_an_existing_menu_session() {
        assert!(!wants_shell(false, true, false, false));
        assert!(!wants_shell(false, true, true, true));
        assert!(!wants_shell(false, false, true, true));
        assert!(!wants_shell(true, false, false, true));
        assert!(wants_shell(true, true, false, false));
        assert!(wants_shell(true, false, true, true));
        assert!(wants_shell(true, true, true, false));
        assert!(!wants_shell(true, false, true, false));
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

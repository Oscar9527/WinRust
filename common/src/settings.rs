//! Open Windows Settings on a worker thread without taking over the desktop.
use crate::proc;
use std::{os::windows::process::CommandExt, process::{Command, Stdio}, thread::sleep, time::Duration};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    UI::{
        Input::KeyboardAndMouse::keybd_event,
        WindowsAndMessaging::{EnumWindows, FindWindowExW, GetShellWindow, GetWindow, GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow},
    },
};

const SETTINGS: &str = "SystemSettings.exe";
fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn pid_of(h: HWND) -> u32 {
    let mut p = 0;
    unsafe { GetWindowThreadProcessId(h, &mut p) };
    p
}

fn shell_pid() -> Option<u32> {
    let h = unsafe { GetShellWindow() };
    (!h.is_null()).then(|| pid_of(h))
}

pub fn explorer_shell() -> bool {
    shell_pid().is_some_and(|p| proc::list().iter().any(|(i, n)| *i == p && n.eq_ignore_ascii_case("explorer.exe")))
}

/// The shell's own taskbar comes last (the topbar has a Shell_TrayWnd of its own, so only one that belongs to the shell process counts).
fn explorer_tray() -> bool {
    let Some(sp) = shell_pid() else { return false };
    let cls = w("Shell_TrayWnd");
    let mut t = std::ptr::null_mut();
    loop {
        t = unsafe { FindWindowExW(std::ptr::null_mut(), t, cls.as_ptr(), std::ptr::null()) };
        if t.is_null() {
            return false;
        }
        if pid_of(t) == sp {
            return true;
        }
    }
}

/// A fullscreen game keeps the screen: Settings opens behind it unless it is brought to the front.
fn raise() {
    let Some(sp) = proc::pids(SETTINGS).first().copied() else { return };
    let cls = w("Windows.UI.Core.CoreWindow");
    let mut c = std::ptr::null_mut();
    loop {
        c = unsafe { FindWindowExW(std::ptr::null_mut(), c, cls.as_ptr(), std::ptr::null()) };
        if c.is_null() {
            return;
        }
        if pid_of(c) == sp {
            unsafe {
                let mut o = GetWindow(c, 4); // GW_OWNER
                if o.is_null() {
                    o = c;
                }
                keybd_event(0x12, 0, 0, 0); // an Alt tap lets SetForegroundWindow through
                keybd_event(0x12, 0, 2, 0);
                ShowWindow(o, 9); // SW_RESTORE
                SetForegroundWindow(o);
            }
            return;
        }
    }
}

unsafe extern "system" fn hung_cb(h: HWND, l: LPARAM) -> i32 {
    let d = unsafe { &mut *(l as *mut (u32, bool)) };
    if pid_of(h) == d.0 && unsafe { IsWindowVisible(h) != 0 && IsHungAppWindow(h) != 0 } {
        d.1 = true;
    }
    1
}

fn hung(pid: u32) -> bool {
    let mut d = (pid, false);
    unsafe { EnumWindows(Some(hung_cb), &mut d as *mut _ as LPARAM) };
    d.1
}

/// A window the user can see: visible and not cloaked by the shell (a minimized frame counts too).
fn seen(h: HWND) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    let mut cloaked = 0u32;
    unsafe { IsWindowVisible(h) != 0 && (IsIconic(h) != 0 || DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, &mut cloaked as *mut u32 as _, 4) != 0 || cloaked == 0) }
}

/// Whether a Settings process shows a window: its CoreWindow, or the frame that owns it.
fn showing(pid: u32) -> bool {
    let cls = w("Windows.UI.Core.CoreWindow");
    let mut c = std::ptr::null_mut();
    loop {
        c = unsafe { FindWindowExW(std::ptr::null_mut(), c, cls.as_ptr(), std::ptr::null()) };
        if c.is_null() {
            return false;
        }
        if pid_of(c) == pid {
            let o = unsafe { GetWindow(c, 4) }; // GW_OWNER: the ApplicationFrameWindow
            if seen(c) || (!o.is_null() && seen(o)) {
                return true;
            }
        }
    }
}

/// A Settings process that is no use: hung (opened before the shell was ready), or closed but kept alive suspended with
/// its window cloaked. Either swallows every later launch, so the page never shows, and a closed one never exits, so the
/// Explorer started for it was never ended.
fn stale(pid: u32) -> bool {
    hung(pid) || !showing(pid)
}

fn any_hung() -> bool {
    proc::pids(SETTINGS).into_iter().any(hung)
}

/// Before a launch: every Settings process that does not show a window. After it: only hung ones (a fresh one has no window yet).
fn kill_stale() {
    proc::pids(SETTINGS).into_iter().filter(|&p| stale(p)).for_each(proc::kill);
}

fn kill_hung() {
    proc::pids(SETTINGS).into_iter().filter(|&p| hung(p)).for_each(proc::kill);
}

fn wait(n: u32, mut done: impl FnMut() -> bool) {
    for _ in 0..n {
        if done() {
            return;
        }
        sleep(Duration::from_millis(100));
    }
}

/// Marks this session's autostart as done, the way Explorer did itself on older builds: an Explorer started as the shell
/// runs the Run keys and the Startup folder again otherwise (a second Chrome window each time Settings opened). The keys
/// are volatile: they go with the session.
pub fn mark_autostart_done() {
    use windows_sys::Win32::System::{Registry::*, RemoteDesktop::ProcessIdToSessionId};
    let mut sid = 0u32;
    unsafe { ProcessIdToSessionId(std::process::id(), &mut sid) };
    for name in ["RunStuffHasBeenRun", "StartupHasBeenRun"] {
        let key = w(&format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo\{sid}\{name}"));
        let mut h: HKEY = std::ptr::null_mut();
        if unsafe { RegCreateKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, std::ptr::null(), REG_OPTION_VOLATILE, KEY_WRITE, std::ptr::null(), &mut h, std::ptr::null_mut()) } == 0 {
            unsafe { RegCloseKey(h) };
        }
    }
}

/// After WinRust's shell parts are gone: makes sure Explorer is the shell with its taskbar. An explorer.exe started while
/// our desktop (a Progman window) was up stays a plain folder host, and the user was left with no taskbar (#324).
pub fn ensure_explorer_shell() {
    let up = || explorer_shell() && explorer_tray();
    wait(30, up);
    if up() {
        return;
    }
    proc::kill_shell_explorers();
    mark_autostart_done();
    let _ = proc::start_shell_explorer();
    wait(200, up);
}

fn run(uri: &str) {
    kill_stale();
    if !explorer_shell() {
        ensure_explorer_shell();
    }
    // through explorer.exe: the page opens with the user's normal token even when this process is elevated
    // Explorer that never became the shell would take the address for a folder and show a file window (#328)
    for _ in 0..if explorer_shell() { 2 } else { 0 } {
        let _ = Command::new(r"C:\Windows\explorer.exe").arg(uri).status();
        wait(80, || !proc::pids(SETTINGS).is_empty());
        sleep(Duration::from_secs(1));
        raise();
        sleep(Duration::from_secs(3));
        raise();
        if !any_hung() {
            break;
        }
        kill_hung();
    }

}

/// The rust-settings page that stands for an exact `ms-settings:` address (a bare `ms-settings:` is Win+I: the first page).
/// Only these: any other address keeps going to Windows' own Settings.
fn own_page(uri: &str) -> Option<&'static str> {
    match uri.trim().to_ascii_lowercase().as_str() {
        "ms-settings:" | "ms-settings:display" | "ms-settings:nightlight" => Some("display"),
        "ms-settings:sound" => Some("sound"),
        "ms-settings:personalization" | "ms-settings:colors" | "ms-settings:personalization-colors" | "ms-settings:themes" => Some("personalization"),
        "ms-settings:powersleep" | "ms-settings:storagesense" | "ms-settings:batterysaver" => Some("power"),
        "ms-settings:network-status" | "ms-settings:network-wifi" | "ms-settings:network-wifisettings" | "ms-settings:network-vpn" | "ms-settings:network-proxy" | "ms-settings:network-mobilehotspot" => Some("network"),
        "ms-settings:bluetooth" | "ms-settings:network-airplanemode" => Some("bluetooth"),
        "ms-settings:appsfeatures" => Some("apps"),
        "ms-settings:windowsupdate" => Some("update"),
        "ms-settings:about" => Some("about"),
        _ => None,
    }
}

/// rust-settings.exe where the installer puts it: Program Files is writable by administrators only (a user-writable
/// folder would let any program swap the exe that Win+I starts).
fn own_exe() -> Option<std::path::PathBuf> {
    let exe = std::path::PathBuf::from(std::env::var_os("ProgramFiles")?).join("rust-settings").join("rust-settings.exe");
    exe.is_file().then_some(exe)
}

/// A second call while the first still waits is harmless.
pub fn open(uri: &str) {
    if let (Some(page), Some(exe)) = (own_page(uri), own_exe()) {
        if Command::new(exe).arg(page).stdin(Stdio::null()).creation_flags(0x0800_0000).spawn().is_ok() {
            return;
        }
    }
    let uri = uri.to_string();
    std::thread::spawn(move || run(&uri)); // shortcut: dies with the host process, which is long-lived (reshell, topbar)
}

#[cfg(test)]
mod tests {
    use super::own_page;

    #[test]
    fn only_exact_addresses_go_to_rust_settings() {
        assert_eq!(own_page("ms-settings:"), Some("display"));
        assert_eq!(own_page("MS-Settings:Sound"), Some("sound"));
        assert_eq!(own_page("ms-settings:themes"), Some("personalization"));
        assert_eq!(own_page("ms-settings:powersleep"), Some("power"));
        assert_eq!(own_page("ms-settings:network-status"), Some("network"));
        assert_eq!(own_page("ms-settings:personalization-background"), None);
        assert_eq!(own_page("ms-settings:network-wifi"), Some("network"));
        assert_eq!(own_page("ms-settings:bluetooth"), Some("bluetooth"));
        assert_eq!(own_page("ms-settings:network-mobilehotspot"), Some("network"));
        assert_eq!(own_page("ms-settings:windowsupdate"), Some("update"));
        assert_eq!(own_page("ms-settings:easeofaccess"), None);
        assert_eq!(own_page("ms-settings:sound; calc"), None);
    }
}

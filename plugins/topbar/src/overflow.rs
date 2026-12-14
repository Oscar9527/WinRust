//! Collect notification registrations briefly when the Dock flyout opens.
//! The receiver never becomes visible. Explorer still receives the requests.
use super::*;

pub(super) const TIMER: usize = 47;
pub(super) const REDRAW: usize = 48;
thread_local! {
    static LAST: Cell<Option<u64>> = const { Cell::new(None) };
}

pub(super) unsafe fn refresh() {
    if LEGACY_TASKBAR || !HOST.get().is_null() {
        return;
    }
    let now = now_ms();
    let delay = if TAPPS.with_borrow(|t| t.is_empty()) {
        3000
    } else {
        15000
    };
    if LAST.get().is_some_and(|t| now.saturating_sub(t) < delay) {
        return;
    }
    let bar = BAR.load(Relaxed) as HWND;
    let native = find_other("Shell_TrayWnd");
    if native.is_null() || !exe_of(native).ends_with("\\explorer.exe") {
        return;
    }
    let hi = GetModuleHandleW(null());
    let cls = wide("Shell_TrayWnd");
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(tray_proc),
        hInstance: hi,
        lpszClassName: cls.as_ptr(),
        ..zeroed()
    });
    let host = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        cls.as_ptr(),
        null(),
        WS_POPUP,
        0,
        0,
        0,
        0,
        null_mut(),
        null_mut(),
        hi,
        null(),
    );
    if host.is_null() {
        return;
    }
    HOST.set(host);
    let prop = wide("TaskbandHWND");
    let band = GetPropW(native, prop.as_ptr());
    if !band.is_null() {
        SetPropW(host, prop.as_ptr(), band);
    }
    SetWindowPos(
        host,
        HWND_TOPMOST,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
    );
    if FindWindowW(cls.as_ptr(), null()) != host || SetTimer(bar, TIMER, 1200, None) == 0 {
        finish(bar);
        return;
    }
    LAST.set(Some(now));
    announce();
}

pub(super) unsafe fn changed() {
    SetTimer(BAR.load(Relaxed) as HWND, REDRAW, 40, None);
}

pub(super) unsafe fn finish(bar: HWND) {
    if LEGACY_TASKBAR {
        return;
    }
    KillTimer(bar, TIMER);
    KillTimer(bar, REDRAW);
    let host = HOST.replace(null_mut());
    if !host.is_null() {
        DestroyWindow(host);
        refresh_flyout();
        InvalidateRect(bar, null(), 0);
    }
}

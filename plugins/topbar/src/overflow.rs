//! Explorer owns the real notification area and its context menus.
//! Borrow it only while the user has explicitly opened the Dock chevron.
use super::*;

pub(super) const TIMER: usize = 47;
thread_local! {
    static OPENED: Cell<Option<u64>> = const { Cell::new(None) };
    static REQUESTED: Cell<bool> = const { Cell::new(false) };
    static SAW_POPUP: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn open() -> bool {
    OPENED.get().is_some()
}

unsafe fn popup() -> HWND {
    for class in [
        "TopLevelWindowForOverflowXamlIsland",
        "NotifyIconOverflowWindow",
    ] {
        let h = find_other(class);
        if !h.is_null() && IsWindowVisible(h) != 0 && exe_of(h).ends_with("\\explorer.exe") {
            return h;
        }
    }
    null_mut()
}

unsafe fn close(bar: HWND) {
    OPENED.set(None);
    KillTimer(bar, TIMER);
    place(bar);
    InvalidateRect(bar, null(), 0);
}

pub(super) unsafe fn toggle() {
    let bar = BAR.load(Relaxed) as HWND;
    let tray = find_other("Shell_TrayWnd");
    if open() || !popup().is_null() {
        if !popup().is_null() {
            SetForegroundWindow(bar);
        }
        close(bar);
        return;
    }
    if tray.is_null() || !exe_of(tray).ends_with("\\explorer.exe") {
        return;
    }
    OPENED.set(Some(now_ms()));
    SAW_POPUP.set(false);
    REQUESTED.set(false);
    place(bar);
    if SetTimer(bar, TIMER, 100, None) == 0 {
        close(bar);
    }
}

unsafe fn request(tray: HWND) {
    let area = FindWindowExW(tray, null_mut(), wide("TrayNotifyWnd").as_ptr(), null());
    if !area.is_null() {
        let button = FindWindowExW(area, null_mut(), wide("Button").as_ptr(), null());
        let mut r = RECT::default();
        if !button.is_null()
            && GetWindowRect(button, &mut r) != 0
            && r.right > r.left
            && r.bottom > r.top
        {
            PostMessageW(button, BM_CLICK, 0, 0);
            return;
        }
        // Windows 10 with "always show all icons": the toolbar itself
        // already contains every icon and the overflow panel is empty.
        if !FindWindowExW(area, null_mut(), wide("SysPager").as_ptr(), null()).is_null() {
            return;
        }
    }
    // Windows 11 hosts the chevron in XAML. UI Automation calls must not
    // block animation or the UI thread while Explorer is busy.
    let raw = tray as usize;
    let _ = thread::Builder::new()
        .name("tray-chevron".into())
        .spawn(move || unsafe {
            use windows::Win32::System::Com::*;
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() {
                let _ = invoke_chevron(raw);
                CoUninitialize();
            }
        });
}

unsafe fn invoke_chevron(raw: usize) -> windows::core::Result<()> {
    use windows::Win32::{Foundation::HWND as Window, System::Com::*, UI::Accessibility::*};
    let api: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
    let root = api.ElementFromHandle(Window(raw as _))?;
    for (property, value) in [
        (UIA_ClassNamePropertyId, "SystemTray.ChevronIcon"),
        (UIA_AutomationIdPropertyId, "SystemTrayIconChevron"),
        (UIA_NamePropertyId, "显示隐藏的图标"),
        (UIA_NamePropertyId, "Show hidden icons"),
    ] {
        let condition = api.CreatePropertyCondition(property, &value.into())?;
        if let Ok(el) = root.FindFirst(TreeScope_Descendants, &condition) {
            if let Ok(action) =
                el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            {
                if IsWindowVisible(raw as _) != 0 && popup().is_null() && action.Invoke().is_ok() {
                    break;
                }
            }
        }
    }
    Ok(())
}

pub(super) unsafe fn tick(bar: HWND) {
    let Some(start) = OPENED.get() else {
        KillTimer(bar, TIMER);
        return;
    };
    let tray = find_other("Shell_TrayWnd");
    if tray.is_null() {
        close(bar);
        return;
    }
    if IsWindowVisible(tray) != 0 && !REQUESTED.replace(true) {
        request(tray);
    }
    if !popup().is_null() {
        SAW_POPUP.set(true);
        return;
    }
    if !find_other("#32768").is_null() && IsWindowVisible(find_other("#32768")) != 0 {
        return;
    }
    let mut pt = POINT::default();
    GetCursorPos(&mut pt);
    let mut r = RECT::default();
    let over = GetWindowRect(tray, &mut r) != 0 && PtInRect(&r, pt) != 0;
    let elapsed = now_ms().saturating_sub(start);
    if SAW_POPUP.get()
        || (!over
            && (elapsed > 5000
                || (elapsed > 300
                    && (GetAsyncKeyState(VK_LBUTTON as i32) < 0
                        || GetAsyncKeyState(VK_ESCAPE as i32) < 0))))
    {
        close(bar);
    }
}

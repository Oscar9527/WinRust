//! Explorer owns the real notification area and its context menus.
//! Borrow it only while the user has explicitly opened the Dock chevron.
use super::*;

pub(super) const TIMER: usize = 47;
static SESSION: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
thread_local! {
    static HINT: Cell<bool> = const { Cell::new(false) };
}

unsafe fn modern(tray: HWND) -> bool {
    let mut pref = 0i32;
    DwmGetWindowAttribute(tray, 33, (&mut pref as *mut i32).cast(), 4) >= 0
}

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
        let mut cloaked = 0u32;
        if !h.is_null()
            && IsWindowVisible(h) != 0
            && bounds(h).is_some()
            && exe_of(h).ends_with("\\explorer.exe")
            && (DwmGetWindowAttribute(h, 14, (&mut cloaked as *mut u32).cast(), 4) < 0
                || cloaked == 0)
        {
            return h;
        }
    }
    null_mut()
}

// When "always show all icons" is enabled Explorer has no overflow
// flyout. Expose its real toolbar instead of sending synthetic mouse
// events or copying stale icons. Never replace a pre-existing region.
const CLIP: &str = "WinRust.Dock.NotificationStrip";

unsafe fn child(parent: HWND, class: &str) -> HWND {
    if parent.is_null() {
        return null_mut();
    }
    FindWindowExW(parent, null_mut(), wide(class).as_ptr(), null())
}

unsafe fn bounds(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    (!h.is_null() && GetWindowRect(h, &mut r) != 0 && r.right > r.left && r.bottom > r.top)
        .then_some(r)
}

fn relative(tray: RECT, area: RECT) -> Option<[i32; 4]> {
    let x = area.left.max(tray.left);
    let y = area.top.max(tray.top);
    let r = area.right.min(tray.right);
    let b = area.bottom.min(tray.bottom);
    (r > x && b > y).then(|| [x - tray.left, y - tray.top, r - tray.left, b - tray.top])
}

unsafe fn strip(tray: HWND) -> Option<RECT> {
    let notify = child(tray, "TrayNotifyWnd");
    let icons = child(child(notify, "SysPager"), "ToolbarWindow32");
    let mut r = bounds(icons).or_else(|| bounds(child(notify, "Button")))?;
    if let Some(button) = bounds(child(notify, "Button")) {
        r.left = r.left.min(button.left);
        r.top = r.top.min(button.top);
        r.right = r.right.max(button.right);
        r.bottom = r.bottom.max(button.bottom);
    }
    Some(r)
}

unsafe fn clip(tray: HWND) {
    let Some(r) = strip(tray) else {
        return;
    };
    let Some([x, y, right, bottom]) = bounds(tray).and_then(|t| relative(t, r)) else {
        return;
    };
    let key = wide(CLIP);
    let owner = GetPropW(tray, key.as_ptr()) as usize;
    let pid = std::process::id() as usize;
    let mut current = RECT::default();
    let has_region = GetWindowRgnBox(tray, &mut current) != 0;
    if owner != pid {
        if owner != 0
            || has_region
            || IsWindowVisible(tray) != 0
            || SetPropW(tray, key.as_ptr(), pid as _) == 0
        {
            return;
        }
    } else if has_region
        && [current.left, current.top, current.right, current.bottom] == [x, y, right, bottom]
    {
        return;
    }
    let region = CreateRoundRectRgn(x, y, right + 1, bottom + 1, sc(12), sc(12));
    if region.is_null() || SetWindowRgn(tray, region, 1) == 0 {
        if !region.is_null() {
            DeleteObject(region);
        }
        if owner == 0 {
            RemovePropW(tray, key.as_ptr());
        }
    }
}

// The independent exit guard uses the same window property after a crash.
pub(super) unsafe fn unclip(tray: HWND, pid: u32) {
    let key = wide(CLIP);
    let owner = GetPropW(tray, key.as_ptr()) as usize as u32;
    if owner != 0 && (pid == 0 || owner == pid) && SetWindowRgn(tray, null_mut(), 1) != 0 {
        RemovePropW(tray, key.as_ptr());
    }
}

unsafe fn close(bar: HWND) {
    SESSION.fetch_add(1, Relaxed);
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
        let message = t!("Панель задач Windows недоступна.", "Windows notification area is unavailable. Check that Windows Explorer is running.", ja: "Windows の通知領域を開けません。", pt: "A área de notificação do Windows não está disponível.", zh: "无法打开系统托盘。请检查 Windows 资源管理器是否正在运行。");
        MessageBoxW(
            bar,
            wide(message).as_ptr(),
            wide("WinRust Dock").as_ptr(),
            MB_ICONWARNING | MB_OK,
        );
        return;
    }
    if !modern(tray) && opt(Opt::ShowWindowsBar) == 0 && native_taskbar::hidden_by_us(tray) {
        clip(tray);
    }
    SESSION.fetch_add(1, Relaxed);
    HINT.set(false);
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
    if !modern(tray) && !area.is_null() {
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
        if strip(tray).is_some() {
            if opt(Opt::ShowWindowsBar) != 0 {
                keys(&[VK_LWIN, 0x42]);
            }
            return;
        }
    }
    // Windows 11 hosts the chevron in XAML. UI Automation calls must not
    // block animation or the UI thread while Explorer is busy.
    let raw = tray as usize;
    let session = SESSION.load(Relaxed);
    let _ = thread::Builder::new()
        .name("tray-chevron".into())
        .spawn(move || unsafe {
            use windows::Win32::System::Com::*;
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() {
                let _ = invoke_chevron(raw, session);
                CoUninitialize();
            }
        });
}

// In the XAML tray, "SystemTrayIcon" also identifies the volume and
// clock buttons. Never activate the first item solely on that ID.
fn is_chevron(class: &str, id: &str, name: &str) -> bool {
    if class == "SystemTray.ChevronIcon" || id == "SystemTrayIconChevron" {
        return true;
    }
    let label: String = name
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '&' | '\u{200e}' | '\u{200f}'))
        .flat_map(char::to_lowercase)
        .collect();
    [
        "显示隐藏的图标",
        "显示隐藏图标",
        "隐藏图标菜单",
        "隐藏的图标",
        "顯示隱藏的圖示",
        "顯示隱藏圖示",
        "顯示隱藏的圖標",
        "showhiddenicons",
        "hiddeniconsmenu",
        "showhiddennotificationicons",
        "隠れているインジケーター",
        "非表示のアイコン",
        "mostraríconesocultos",
        "отобразитьскрытыезначки",
        "показатьскрытыезначки",
        "ausgeblendetesymboleeinblenden",
        "afficherlesicônescachées",
        "mostrariconosocultos",
    ]
    .iter()
    .any(|key| label.starts_with(key))
}

unsafe fn find_chevron(
    api: &windows::Win32::UI::Accessibility::IUIAutomation,
    raw: usize,
) -> windows::core::Result<Option<windows::Win32::UI::Accessibility::IUIAutomationElement>> {
    use windows::Win32::{Foundation::HWND as Window, UI::Accessibility::*};
    let root = api.ElementFromHandle(Window(raw as _))?;
    let buttons =
        api.CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_ButtonControlTypeId.0.into())?;
    let children = root.FindAll(TreeScope_Descendants, &buttons)?;
    for i in 0..children.Length()?.min(256) {
        let Ok(el) = children.GetElement(i) else {
            continue;
        };
        let id = el.CurrentAutomationId().unwrap_or_default().to_string();
        let class = el.CurrentClassName().unwrap_or_default().to_string();
        if !id.starts_with("SystemTray") && !class.starts_with("SystemTray.") && class != "Button" {
            continue;
        }
        if is_chevron(
            &class,
            &id,
            &el.CurrentName().unwrap_or_default().to_string(),
        ) && el.CurrentIsEnabled().is_ok_and(|b| b.as_bool())
            && !el.CurrentIsOffscreen().is_ok_and(|b| b.as_bool())
        {
            return Ok(Some(el));
        }
    }
    Ok(None)
}

unsafe fn invoke_chevron(raw: usize, session: usize) -> windows::core::Result<()> {
    use windows::Win32::{System::Com::*, UI::Accessibility::*};
    let api: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
    let current =
        || SESSION.load(Relaxed) == session && IsWindowVisible(raw as _) != 0 && popup().is_null();
    // The taskbar can be visible a few frames before its XAML children exist.
    let original_foreground = GetForegroundWindow();
    for delay in [0, 150, 350] {
        thread::sleep(std::time::Duration::from_millis(delay));
        if !current() {
            return Ok(());
        }
        let Ok(Some(el)) = find_chevron(&api, raw) else {
            continue;
        };
        if !current() {
            return Ok(());
        }
        let _invoked = el
            .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            .and_then(|p| p.Invoke())
            .is_ok()
            || el
                .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                    UIA_ExpandCollapsePatternId,
                )
                .and_then(|p| p.Expand())
                .is_ok()
            || el
                .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                .and_then(|p| p.Toggle())
                .is_ok()
            || el
                .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                    UIA_LegacyIAccessiblePatternId,
                )
                .and_then(|p| p.DoDefaultAction())
                .is_ok();
        // Some XAML providers acknowledge Invoke without opening the popup.
        // Only send Space to the exact element we just matched and focused.
        thread::sleep(std::time::Duration::from_millis(600));
        if current()
            && (GetForegroundWindow() == original_foreground
                || GetForegroundWindow() == raw as HWND)
            && el.SetFocus().is_ok()
        {
            thread::sleep(std::time::Duration::from_millis(90));
            if current()
                && api
                    .CompareElements(&el, &api.GetFocusedElement()?)?
                    .as_bool()
                && el.CurrentHasKeyboardFocus()?.as_bool()
                && GetForegroundWindow() == raw as HWND
                && [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
                    .iter()
                    .all(|&k| GetAsyncKeyState(k as i32) >= 0)
            {
                keys(&[VK_SPACE]);
            }
        }
        return Ok(());
    }
    // Win+B lets Explorer focus its notification area even when the XAML
    // fragment was absent from the taskbar's descendants. Never press a key
    // on a clock, volume button, app icon or other foreground application.
    if current()
        && GetForegroundWindow() == original_foreground
        && [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
            .iter()
            .all(|&k| GetAsyncKeyState(k as i32) >= 0)
    {
        keys(&[VK_LWIN, 0x42]);
        thread::sleep(std::time::Duration::from_millis(240));
        if !current() || GetForegroundWindow() != raw as HWND {
            return Ok(());
        }
        let focused = api.GetFocusedElement()?;
        let mut pid = 0;
        GetWindowThreadProcessId(raw as HWND, &mut pid);
        if focused.CurrentProcessId()? as u32 == pid
            && is_chevron(
                &focused.CurrentClassName()?.to_string(),
                &focused.CurrentAutomationId()?.to_string(),
                &focused.CurrentName()?.to_string(),
            )
            && focused.CurrentHasKeyboardFocus()?.as_bool()
            && current()
            && GetForegroundWindow() == raw as HWND
        {
            keys(&[VK_SPACE]);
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
    if tray.is_null() || !exe_of(tray).ends_with("\\explorer.exe") {
        close(bar);
        return;
    }
    if GetPropW(tray, wide(CLIP).as_ptr()) as usize == std::process::id() as usize {
        clip(tray);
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
    let over = strip(tray)
        .or_else(|| bounds(tray))
        .is_some_and(|r| PtInRect(&r, pt) != 0);
    let elapsed = now_ms().saturating_sub(start);
    if elapsed > 2000 && !SAW_POPUP.get() && !HINT.get() && modern(tray) {
        HINT.set(true);
        show_tip(t!("Проверьте настройки панели задач.", "No flyout opened. Right-click the arrow to check the hidden icon menu in taskbar settings.", ja: "タスクバーの設定を確認してください。", pt: "Verifique as configurações da barra de tarefas.", zh: "未打开隐藏图标菜单。右键箭头，在“其他系统托盘图标”中检查“隐藏图标菜单”是否开启。").into(),tip_cx(&bar_layout(bar),TAPP));
        SetTimer(bar, 6, 3600, None);
    }
    if GetAsyncKeyState(VK_ESCAPE as i32) < 0
        || SAW_POPUP.get()
        || (!over
            && (elapsed > 5000 || (elapsed > 300 && (GetAsyncKeyState(VK_LBUTTON as i32) < 0))))
    {
        close(bar);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires an interactive Windows UI Automation session"]
    fn automation_invokes_hidden_icons_not_neighboring_buttons() {
        use windows::Win32::{System::Com::*, UI::Accessibility::*};
        thread_local! {static CLICKED: Cell<usize> = const {Cell::new(0)};}
        unsafe extern "system" fn fixture(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            if m == WM_COMMAND {
                CLICKED.set(w & 0xffff);
                return 0;
            }
            DefWindowProcW(h, m, w, l)
        }
        unsafe {
            let hi = GetModuleHandleW(null());
            let name = wide("WinRustTrayFixture");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(fixture),
                hInstance: hi,
                lpszClassName: name.as_ptr(),
                ..zeroed()
            });
            let root = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                name.as_ptr(),
                null(),
                WS_POPUP,
                80,
                80,
                420,
                44,
                null_mut(),
                null_mut(),
                hi,
                null(),
            );
            for (i, label) in ["Volume", "显示 隐藏的图标", "Clock"].iter().enumerate() {
                let h = CreateWindowExW(
                    0,
                    wide("Button").as_ptr(),
                    wide(label).as_ptr(),
                    WS_CHILD | WS_VISIBLE,
                    140 * i as i32,
                    0,
                    140,
                    44,
                    root,
                    (i + 1) as _,
                    hi,
                    null(),
                );
                assert!(!h.is_null());
            }
            ShowWindow(root, SW_SHOWNOACTIVATE);
            let raw = root as usize;
            let worker = thread::spawn(move || {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
                {
                    let api: IUIAutomation =
                        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap();
                    let button = find_chevron(&api, raw).unwrap().expect("test chevron");
                    button
                        .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                        .unwrap()
                        .Invoke()
                        .unwrap();
                }
                CoUninitialize();
            });
            let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
            while std::time::Instant::now() < until && (CLICKED.get() == 0 || !worker.is_finished())
            {
                let mut msg: MSG = zeroed();
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&msg);
                }
                thread::sleep(std::time::Duration::from_millis(5));
            }
            DestroyWindow(root);
            assert!(worker.is_finished());
            worker.join().unwrap();
            assert_eq!(CLICKED.get(), 2);
        }
    }

    #[test]
    fn distinguish_xaml_chevron_from_other_system_tray_buttons() {
        for name in [
            "Show Hidden Icons",
            "Show hidden icons, collapsed",
            "显示 隐藏的图标",
            "显示隐藏图标，已折叠",
            "顯示隱藏的圖示",
        ] {
            assert!(is_chevron(
                "SystemTray.NormalButton",
                "SystemTrayIcon",
                name
            ));
        }
        for name in ["Volume", "Internet access", "扬声器", "通知中心", ""] {
            assert!(!is_chevron(
                "SystemTray.NormalButton",
                "SystemTrayIcon",
                name
            ));
        }
    }

    #[test]
    fn only_the_visible_icon_strip_is_exposed() {
        let tray = RECT {
            left: -1920,
            top: 1042,
            right: 0,
            bottom: 1080,
        };
        let area = RECT {
            left: -620,
            top: 1042,
            right: -182,
            bottom: 1080,
        };
        assert_eq!(relative(tray, area), Some([1300, 0, 1738, 38]));
        assert_eq!(
            relative(
                tray,
                RECT {
                    left: 20,
                    right: 480,
                    ..area
                }
            ),
            None
        );
        assert_eq!(
            relative(
                tray,
                RECT {
                    top: 1040,
                    bottom: 1085,
                    ..area
                }
            ),
            Some([1300, 0, 1738, 38])
        );
    }
}

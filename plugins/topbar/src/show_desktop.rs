//! Explorer owns both halves of Show Desktop. Never swallow a shortcut,
//! take foreground focus, or minimize other processes' windows ourselves.
use super::*;
use windows::Win32::UI::Shell::{IShellDispatch4, Shell};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK,
    RIDEV_REMOVE, RIM_TYPEKEYBOARD, RegisterRawInputDevices,
};

pub(super) const TIMER: usize = 54;
const WAIT_MS: u32 = 550;
const MAX_MS: u32 = 1350;
const DISMISS_MS: u32 = 250;
const OWN_INPUT: u32 = 0x5752_4453;

unsafe fn explorer() -> windows::core::Result<IShellDispatch4> {
    CoCreateInstance(&Shell, None, CLSCTX_ALL)
}

pub(super) unsafe fn manual() {
    cancel(BAR.load(Relaxed) as HWND);
    app_click::cancel();
    overflow::cancel_if_loading();
    thumbs::hide_preview();
    if explorer().and_then(|shell| shell.ToggleDesktop()).is_err() {
        click_status::event("desktop-shell-failed");
    }
}

// Only an uninterrupted Win+D chord is eligible, after both keys are up.
// Ignore auto-repeat, reverse presses (D first) and all other combinations.
#[derive(Default, Clone, Copy, PartialEq, Debug)]
enum Chord {
    #[default]
    Idle,
    Win(u16),
    DFirst,
    Both(u16),
    Last(u16),
}

#[derive(PartialEq, Debug)]
enum Step {
    Begin,
    Press,
    Release,
    Wait,
    Cancel,
}

impl Chord {
    fn key(&mut self, key: u16, down: bool, d_still_down: bool) -> Step {
        use Chord::*;
        let (next, step) = match (*self, key, down) {
            (Idle, VK_LWIN | VK_RWIN, true) => (Win(key), Step::Begin),
            (Idle | DFirst, VK_D, true) => (DFirst, Step::Cancel),
            // Explorer can consume the registered hotkey's D-down, leaving
            // only D-up between Win-down and Win-up. Never accept D then Win.
            (Win(win), VK_D, false) => (Last(win), Step::Press),
            (Win(win), k, false) if k == win && d_still_down => (Last(VK_D), Step::Press),
            (Win(win), VK_D, true) => (Both(win), Step::Press),
            (Both(win), VK_D, false) => (Last(win), Step::Wait),
            (Both(win), k, false) if k == win => (Last(VK_D), Step::Wait),
            (Last(last), k, false) if k == last => (Idle, Step::Release),
            _ => (Idle, Step::Cancel),
        };
        *self = next;
        step
    }
}

thread_local! {
    static SENT: Cell<Option<u32>> = const { Cell::new(None) };
    static LISTENING: Cell<bool> = const { Cell::new(false) };
    static CHORD: Cell<Chord> = const { Cell::new(Chord::Idle) };
    static START: Cell<HWND> = const { Cell::new(null_mut()) };
    static PENDING: Cell<Option<Attempt>> = const { Cell::new(None) };
    static DISMISSING: Cell<bool> = const { Cell::new(false) };
}

fn configured(mode: u32, build: u32) -> bool {
    match mode {
        1 => true,
        2 => false,
        _ => build >= 22000,
    }
}

pub(super) fn enabled() -> bool {
    configured(opt(Opt::DesktopRetry), native_glass::windows_build())
}

pub(super) unsafe fn sync() {
    let bar = BAR.load(Relaxed) as HWND;
    if !bar.is_null() {
        listen(bar, enabled());
    }
}

pub(super) unsafe fn listen(bar: HWND, enable: bool) {
    if LISTENING.get() == enable {
        return;
    }
    cancel(bar);
    let device = RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: 6, // keyboard, no RIDEV_NOLEGACY or RIDEV_NOHOTKEYS
        dwFlags: if enable {
            RIDEV_INPUTSINK
        } else {
            RIDEV_REMOVE
        },
        hwndTarget: if enable { bar } else { null_mut() },
    };
    let ok = RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32) != 0;
    LISTENING.set(enable && ok);
    if !ok {
        click_status::event("desktop-input-unavailable");
    }
}

#[derive(PartialEq, Debug)]
struct Window {
    hwnd: HWND,
    pid: u32,
    bounds: (i32, i32, i32, i32),
}

struct Attempt {
    foreground: TaskWindow,
    was_panel: bool,
    // A shell panel may be in front of the actual apps. Compare the
    // visible task set too, so a partial or late native response wins.
    visible: Vec<Window>,
    pressed: u32,
    released: Option<(u32, u32)>,
}

unsafe fn visible_tasks() -> Vec<Window> {
    unsafe extern "system" fn visit(w: HWND, data: LPARAM) -> i32 {
        let mut pid = 0;
        GetWindowThreadProcessId(w, &mut pid);
        if pid != std::process::id() && IsIconic(w) == 0 && task_candidate(w) {
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(w, 14, (&mut cloaked as *mut u32).cast(), 4) >= 0
                && cloaked == 0
            {
                let mut rect = RECT::default();
                if GetWindowRect(w, &mut rect) != 0 {
                    (*(data as *mut Vec<Window>)).push(Window {
                        hwnd: w,
                        pid,
                        bounds: (rect.left, rect.top, rect.right, rect.bottom),
                    });
                }
            }
        }
        1
    }
    let mut windows = Vec::<Window>::new();
    if EnumWindows(Some(visit), (&mut windows as *mut Vec<Window>) as LPARAM) == 0 {
        windows.clear();
    }
    windows
}

fn held() -> bool {
    [
        VK_CONTROL,
        VK_MENU,
        VK_SHIFT,
        VK_LBUTTON,
        VK_RBUTTON,
        VK_MBUTTON,
        VK_XBUTTON1,
        VK_XBUTTON2,
    ]
    .iter()
    .any(|&v| unsafe { GetAsyncKeyState(v as i32) < 0 })
}

fn last_input() -> Option<u32> {
    let mut input = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe { (GetLastInputInfo(&mut input) != 0).then_some(input.dwTime) }
}

fn ticks() -> u32 {
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount() }
}

unsafe fn capture(initiator: HWND, pressed: u32) -> Option<Attempt> {
    if initiator != GetForegroundWindow() || held() || ticks().wrapping_sub(pressed) > 180 {
        return None;
    }
    let foreground = TaskWindow::capture(initiator)?;
    let was_panel = win_reveal::panel_foreground();
    if foreground.pid == std::process::id()
        || IsIconic(initiator) != 0
        || (!was_panel
            && (!task_candidate(initiator)
                || is_task_view_or_switcher_window(initiator)
                || fg_covers(BAR.load(Relaxed) as HWND).is_some()))
    {
        return None;
    }
    let mut visible = visible_tasks();
    if was_panel {
        visible.retain(|w| w.hwnd != initiator);
    }
    if visible.is_empty() || GetForegroundWindow() != initiator {
        return None;
    }
    Some(Attempt {
        foreground,
        was_panel,
        visible,
        pressed,
        released: None,
    })
}

unsafe fn cancel(bar: HWND) {
    START.set(null_mut());
    DISMISSING.set(false);
    CHORD.set(Chord::Idle);
    if PENDING.take().is_some() {
        KillTimer(bar, TIMER);
    }
}

pub(super) unsafe fn window_event(bar: HWND, event: u32, w: HWND) {
    let start = START.get();
    if (DISMISSING.get() && event != 0x0003)
        || (!start.is_null() && (event != 0x0003 || start != w))
    {
        cancel(bar);
    }
}

pub(super) unsafe fn input(bar: HWND, lp: LPARAM) {
    if !LISTENING.get() {
        return;
    }
    let mut data = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    let read = GetRawInputData(
        lp as _,
        RID_INPUT,
        (&mut data as *mut RAWINPUT).cast(),
        &mut size,
        size_of::<RAWINPUTHEADER>() as u32,
    );
    if read == u32::MAX
        || read
            < (size_of::<RAWINPUTHEADER>()
                + size_of::<windows_sys::Win32::UI::Input::RAWKEYBOARD>()) as u32
        || data.header.dwType != RIM_TYPEKEYBOARD
    {
        cancel(bar);
        return;
    }
    let key = data.data.keyboard;
    // Some drivers drop ExtraInformation. Even in that case the events
    // inserted by one SendInput batch cannot arm another attempt.
    if key.ExtraInformation == OWN_INPUT
        || SENT
            .get()
            .is_some_and(|t| (GetMessageTime() as u32).wrapping_sub(t) < 300)
    {
        return;
    }
    if DISMISSING.get() {
        // The synthetic Esc used to dismiss Start may come back through
        // raw input. Physical input still invalidates the last-input stamp.
        if key.VKey == VK_ESCAPE {
            return;
        }
        cancel(bar);
    }
    let mut chord = CHORD.get();
    let down = key.Flags & 1 == 0;
    // Some shells omit D-down even when Win is released first. A fresh
    // Win-up with D still held must then be followed by the matching D-up.
    let d_still_down = !down
        && chord == Chord::Win(key.VKey)
        && ticks().wrapping_sub(GetMessageTime() as u32) <= 60
        && GetAsyncKeyState(VK_D as i32) < 0;
    let step = chord.key(key.VKey, down, d_still_down);
    CHORD.set(chord);
    match step {
        Step::Begin => {
            cancel(bar);
            if !held() {
                START.set(GetForegroundWindow());
                CHORD.set(chord);
            }
        }
        Step::Press => {
            app_click::cancel();
            overflow::cancel_if_loading();
            let Some(attempt) = capture(START.get(), GetMessageTime() as u32) else {
                cancel(bar);
                return;
            };
            PENDING.set(Some(attempt));
            if SetTimer(bar, TIMER, MAX_MS, None) == 0 {
                cancel(bar);
            }
        }
        Step::Wait => {}
        Step::Release => {
            let Some(mut attempt) = PENDING.take() else {
                return;
            };
            attempt.released = last_input().map(|input| (GetMessageTime() as u32, input));
            PENDING.set(Some(attempt));
            if SetTimer(bar, TIMER, WAIT_MS + 16, None) == 0 {
                cancel(bar);
            }
        }
        Step::Cancel => {
            cancel(bar);
            CHORD.set(chord);
        }
    }
}

fn within_budget(pressed: u32, released: u32, now: u32) -> bool {
    let elapsed = now.wrapping_sub(pressed);
    let since_release = now.wrapping_sub(released);
    elapsed <= MAX_MS && since_release <= elapsed && since_release >= WAIT_MS
}

impl Attempt {
    unsafe fn unchanged(&self, bar: HWND, dismissed: bool) -> bool {
        let Some((released, stamp)) = self.released else {
            return false;
        };
        let focus = GetForegroundWindow();
        let same = focus == self.foreground.hwnd && self.foreground.current();
        if dismissed {
            // Dismissing Start can leave its cloaked host focused or
            // reactivate the previous app. Never follow it to another task.
            if win_reveal::panel_foreground()
                || (!same && self.visible.first().is_none_or(|w| w.hwnd != focus))
            {
                return false;
            }
        } else if !same
            || IsWindowVisible(focus) == 0
            || IsIconic(focus) != 0
            || self.was_panel != win_reveal::panel_foreground()
            || (!self.was_panel && fg_covers(bar).is_some())
        {
            return false;
        }
        let mut current = visible_tasks();
        if self.was_panel {
            current.retain(|w| w.hwnd != self.foreground.hwnd);
        }
        self.visible == current
            && !held()
            && [VK_LWIN, VK_RWIN, VK_D]
                .iter()
                .all(|&v| GetAsyncKeyState(v as i32) >= 0)
            && last_input() == Some(stamp)
            && within_budget(self.pressed, released, ticks())
            && focus == GetForegroundWindow()
    }
}

unsafe fn shell_ready() -> bool {
    // A blocked Explorer may still have the original shortcut in its queue.
    let taskbar = find_other("Shell_TrayWnd");
    !taskbar.is_null()
        && SendMessageTimeoutW(
            taskbar,
            WM_NULL,
            0,
            0,
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            60,
            null_mut(),
        ) != 0
}

pub(super) unsafe fn check(bar: HWND) {
    KillTimer(bar, TIMER);
    let Some(mut attempt) = PENDING.take() else {
        return;
    };
    // Consume first, including on timeout, cancellation or a COM failure.
    CHORD.set(Chord::Idle);
    START.set(null_mut());
    let dismissed = DISMISSING.replace(false);
    if !LISTENING.get() || !attempt.unchanged(bar, dismissed) || !shell_ready() {
        return;
    }
    if attempt.was_panel && !dismissed {
        // While Start/Search owns the foreground Explorer can accept a
        // toggle but leave all windows in place. Use the same dismissal as
        // the app context menu, then recheck before sending our one request.
        if !attempt.unchanged(bar, false) {
            return;
        }
        keys(&[VK_ESCAPE]);
        let Some(stamp) = last_input() else { return };
        if let Some((_, prior)) = &mut attempt.released {
            *prior = stamp;
        }
        if SetTimer(bar, TIMER, DISMISS_MS, None) != 0 {
            DISMISSING.set(true);
            PENDING.set(Some(attempt));
        }
        return;
    }
    // A background Shell.Application can return S_OK without switching
    // away from an unrelated foreground app. In that case use the original
    // system shortcut once. Never combine this with the COM request.
    if !dismissed {
        if attempt.unchanged(bar, false) {
            let batch = shortcut();
            SENT.set(Some(ticks()));
            let count = SendInput(4, batch.as_ptr(), size_of::<INPUT>() as i32);
            click_status::event(if count == 4 {
                "desktop-retry-requested"
            } else {
                "desktop-input-rejected"
            });
        }
        return;
    }
    let Ok(shell) = explorer() else {
        click_status::event("desktop-shell-failed");
        return;
    };
    if LISTENING.get() && attempt.unchanged(bar, dismissed) {
        click_status::event(if shell.ToggleDesktop().is_ok() {
            "desktop-retry-requested"
        } else {
            "desktop-shell-failed"
        });
    }
}

fn shortcut() -> [INPUT; 4] {
    [
        (VK_LWIN, KEYEVENTF_EXTENDEDKEY),
        (VK_D, 0),
        (VK_D, KEYEVENTF_KEYUP),
        (VK_LWIN, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
    ]
    .map(|(vk, flags)| {
        let mut input = INPUT::default();
        input.r#type = INPUT_KEYBOARD;
        input.Anonymous.ki = KEYBDINPUT {
            wVk: vk,
            dwFlags: flags,
            dwExtraInfo: OWN_INPUT as usize,
            ..KEYBDINPUT::default()
        };
        input
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_is_one_tagged_and_balanced_shortcut() {
        let keys = shortcut().map(|input| unsafe { input.Anonymous.ki });
        assert!(keys.iter().all(|k| k.dwExtraInfo == OWN_INPUT as usize));
        assert_eq!(
            keys.map(|k| (k.wVk, k.dwFlags & KEYEVENTF_KEYUP != 0)),
            [
                (VK_LWIN, false),
                (VK_D, false),
                (VK_D, true),
                (VK_LWIN, true)
            ]
        );
    }

    #[test]
    fn missed_hotkey_down_and_both_release_orders() {
        for win in [VK_LWIN, VK_RWIN] {
            for win_first in [false, true] {
                for eaten in [false, true] {
                    let mut chord = Chord::Idle;
                    assert_eq!(chord.key(win, true, false), Step::Begin);
                    if !eaten {
                        assert_eq!(chord.key(VK_D, true, false), Step::Press);
                    }
                    let (a, b) = if win_first { (win, VK_D) } else { (VK_D, win) };
                    assert_eq!(
                        chord.key(a, false, win_first),
                        if eaten { Step::Press } else { Step::Wait }
                    );
                    assert_eq!(chord.key(b, false, false), Step::Release);
                    assert_eq!(chord, Chord::Idle);
                    assert_eq!(chord.key(b, false, false), Step::Cancel);
                }
            }
        }
    }

    #[test]
    fn no_other_chord_or_repeat_can_request_a_retry() {
        for seq in [
            vec![(VK_LWIN, true), (VK_LWIN, false)],
            vec![
                (VK_D, true),
                (VK_LWIN, true),
                (VK_D, false),
                (VK_LWIN, false),
            ],
            vec![
                (VK_LWIN, true),
                (VK_D, true),
                (VK_D, true),
                (VK_D, false),
                (VK_LWIN, false),
            ],
            vec![
                (VK_LWIN, true),
                (VK_CONTROL, true),
                (VK_D, false),
                (VK_LWIN, false),
            ],
            vec![
                (VK_LWIN, true),
                (VK_SHIFT, true),
                (VK_D, true),
                (VK_D, false),
                (VK_LWIN, false),
            ],
            vec![
                (VK_LWIN, true),
                (VK_D, true),
                (VK_MENU, true),
                (VK_D, false),
                (VK_LWIN, false),
            ],
            vec![
                (VK_LWIN, true),
                (VK_S, true),
                (VK_S, false),
                (VK_LWIN, false),
            ],
            vec![
                (VK_LWIN, true),
                (VK_D, true),
                (VK_D, false),
                (VK_RWIN, false),
            ],
        ] {
            let mut chord = Chord::Idle;
            for (key, down) in seq {
                assert_ne!(chord.key(key, down, false), Step::Release);
            }
        }
    }

    #[test]
    fn stale_or_early_timers_cannot_toggle() {
        assert!(!within_budget(100, 200, 200 + WAIT_MS - 1));
        assert!(within_budget(100, 200, 200 + WAIT_MS));
        assert!(!within_budget(100, 200, 100 + MAX_MS + 1));
        assert!(!within_budget(100, 900, 800));
        assert!(within_budget(u32::MAX - 80, u32::MAX - 15, 600));
    }

    #[test]
    fn default_only_on_windows_11_and_user_choice_wins() {
        for build in [0, 19045, 22000, 26100] {
            assert_eq!(configured(0, build), build >= 22000);
            assert!(configured(1, build));
            assert!(!configured(2, build));
        }
    }

    #[test]
    fn desktop_and_taskbar_cannot_start_a_restore_retry() {
        unsafe {
            for h in [
                GetShellWindow(),
                GetDesktopWindow(),
                find_other("Shell_TrayWnd"),
            ] {
                assert!(TaskWindow::capture(h).is_none());
            }
        }
    }

    #[test]
    fn native_window_events_disarm_verification() {
        unsafe {
            let initial = GetDesktopWindow();
            assert!(!initial.is_null());
            for event in [0x0003, 0x0016, 0x0017] {
                CHORD.set(Chord::Both(VK_LWIN));
                START.set(initial);
                window_event(null_mut(), 0x0003, initial);
                assert_eq!(START.get(), initial);
                window_event(null_mut(), event, null_mut());
                assert!(START.get().is_null());
                assert_eq!(CHORD.get(), Chord::Idle);
            }
        }
    }
}

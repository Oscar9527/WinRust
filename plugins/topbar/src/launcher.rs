//! App launcher. Its own foreground window owns search, focus and input.
//! No edits to Explorer, SearchHost, shortcuts or the system Start layout.
use super::*;
mod catalog;
pub(super) mod input;
mod layout;
mod library;
mod paint;
use catalog::App;
use layout::{Layout, PINS_PER_PAGE};
use library::Library;
use paint::Surface;
use windows_sys::Win32::UI::Controls::{EM_GETSEL, EM_SETLIMITTEXT, EM_SETSEL};

pub(super) const TOGGLE: u32 = WM_APP + 73;
const READY: u32 = WM_APP + 74;
const DISMISS: u32 = WM_APP + 75;
const SYNC_INPUT: u32 = WM_APP + 76;
const FRAME: usize = 1;
const ICONS: usize = 2;
const CHECK_FOCUS: usize = 3;
pub(super) const SWITCH_TIMER: usize = 57;
const CLASS: &str = "WinRust.Start";

thread_local! {
    static WINDOW:Cell<HWND>=const {Cell::new(null_mut())};
    static EDIT:Cell<HWND>=const {Cell::new(null_mut())};
    static MENU:RefCell<Option<Menu>>=const {RefCell::new(None)};
    static ICON_FRAME:Cell<bool>=const{Cell::new(false)};
    static IME:Cell<bool>=const{Cell::new(false)};
    static SWITCH:Cell<Option<(u64, Option<click_guard::Guard>)>>=const{Cell::new(None)};
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Act {
    None,
    Search,
    Clear,
    Page(bool, i32),
    Launch(usize, bool),
    Pin(usize),
    Unpin(usize),
    Settings,
    System,
    Folder,
    Restart,
    Power,
}
struct Menu {
    surface: Surface,
    lib: Library,
    query: String,
    composing: bool,
    has_focus: bool,
    caret: usize,
    selected_text: bool,
    results: Vec<usize>,
    page: usize,
    pin_page: usize,
    selected: Option<usize>,
    hits: Vec<(RECT, Act)>,
    hot: Act,
    pressed: Act,
    failed: bool,
}
impl Menu {
    fn filtering(&self) -> bool {
        !self.query.trim().is_empty()
    }
    fn rows(&self) -> usize {
        if self.filtering() { 7 } else { 4 }
    }
    fn filter(&mut self) {
        self.results = catalog::search(&self.lib.apps, &self.query);
        self.page = 0;
        self.selected = (self.filtering() && !self.results.is_empty()).then_some(0);
        self.pressed = Act::None;
        self.hot = Act::None;
    }
    fn hit(&self, x: i32, y: i32) -> Act {
        self.hits
            .iter()
            .rev()
            .find(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
            .map(|v| v.1)
            .unwrap_or(Act::None)
    }
    fn page_by(&mut self, pin: bool, step: i32) {
        let pages = if pin {
            self.lib.pinned().len().div_ceil(PINS_PER_PAGE)
        } else {
            self.results.len().div_ceil(2 * self.rows())
        };
        if pages == 0 {
            return;
        }
        let current = if pin {
            &mut self.pin_page
        } else {
            &mut self.page
        };
        *current = (*current as i32 + step).rem_euclid(pages as i32) as usize;
        if !pin {
            self.selected = None;
        }
        self.pressed = Act::None;
        self.hot = Act::None;
    }
    fn navigate(&mut self, d: i32) {
        if self.results.is_empty() {
            return;
        }
        let page_size = self.rows() * 2;
        let i = self.selected.map_or(self.page * page_size, |i| {
            (i as i32 + d).clamp(0, self.results.len() as i32 - 1) as usize
        });
        self.selected = Some(i);
        self.page = i / page_size;
    }
}

pub(super) fn is_open() -> bool {
    !WINDOW.get().is_null()
}
pub(super) unsafe fn close() {
    let w = WINDOW.replace(null_mut());
    if w.is_null() {
        return;
    }
    EDIT.set(null_mut());
    IME.set(false);
    ICON_FRAME.set(false);
    DestroyWindow(w);
    MENU.set(None);
    click_status::event("launcher-closed");
}
unsafe fn draw(hw: HWND) {
    MENU.with_borrow_mut(|menu| {
        if let Some(m) = menu {
            paint::render(m);
            m.surface
                .present(hw, now_ms().saturating_sub(m.surface.started));
        }
    });
}

// System Search and Start can sit above normal topmost windows. Do not
// draw our menu underneath a shell panel that is still dismissing.
pub(super) unsafe fn finish_switch(bar: HWND) {
    let Some((start, guard)) = SWITCH.get() else {
        KillTimer(bar, SWITCH_TIMER);
        return;
    };
    let elapsed = now_ms().saturating_sub(start);
    let cancelled = elapsed >= 650 || guard.is_some_and(|g| !g.unchanged());
    if !cancelled && (elapsed < 80 || win_reveal::panel_foreground()) {
        return;
    }
    SWITCH.set(None);
    KillTimer(bar, SWITCH_TIMER);
    if !cancelled && !is_open() {
        show(bar);
    }
}

pub(super) unsafe fn toggle(search: bool) {
    let bar = BAR.load(Relaxed) as HWND;
    if SWITCH.take().is_some() {
        KillTimer(bar, SWITCH_TIMER);
        return;
    }
    if is_open() {
        if search {
            SetForegroundWindow(WINDOW.get());
            SetFocus(EDIT.get());
            SendMessageW(EDIT.get(), EM_SETSEL, 0, -1);
            sync_input(WINDOW.get());
        } else {
            close();
        }
        return;
    }
    if win_reveal::panel_foreground() {
        keys(&[VK_ESCAPE]);
        if SetTimer(bar, SWITCH_TIMER, 25, None) != 0 {
            SWITCH.set(Some((now_ms(), click_guard::Guard::begin())));
        }
        return;
    }
    show(bar);
}

unsafe fn show(bar: HWND) {
    app_click::cancel();
    overflow::cancel_if_loading();
    thumbs::hide_preview();
    hide_tip(bar);
    fly::close_now();
    let hi = GetModuleHandleW(null());
    let class = wide(CLASS);
    RegisterClassW(&WNDCLASSW {
        hInstance: hi,
        lpfnWndProc: Some(procedure),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: class.as_ptr(),
        ..zeroed()
    });
    let l = Layout::current();
    let window = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
        class.as_ptr(),
        wide("WinRust Dock").as_ptr(),
        WS_POPUP,
        l.x,
        l.y,
        l.w,
        l.h,
        null_mut(),
        null_mut(),
        hi,
        null(),
    );
    if window.is_null() {
        click_status::event("launcher-create-failed");
        return;
    }
    WINDOW.set(window);
    let lib = Library::new(window);
    let surface = Surface::new(l);
    // Keep the native edit in the field for IME anchoring, paste, text
    // selection, undo and accessibility. The alpha surface paints its value.
    let edit = CreateWindowExW(
        0,
        wide("EDIT").as_ptr(),
        null(),
        WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
        l.s(91),
        l.s(49),
        l.s(504),
        l.s(22),
        window,
        1 as _,
        hi,
        null(),
    );
    if edit.is_null() {
        close();
        return;
    }
    EDIT.set(edit);
    SetWindowSubclass(edit, Some(edit_proc), 1, 0);
    SendMessageW(edit, WM_SETFONT, surface.input_font() as usize, 0);
    SendMessageW(edit, EM_SETLIMITTEXT, 128, 0);
    let mut m = Menu {
        surface,
        lib,
        query: String::new(),
        composing: false,
        has_focus: true,
        caret: 0,
        selected_text: false,
        results: vec![],
        page: 0,
        pin_page: 0,
        selected: None,
        hits: vec![],
        hot: Act::None,
        pressed: Act::None,
        failed: false,
    };
    m.filter();
    paint::render(&mut m);
    let mut effects = 1i32;
    SystemParametersInfoW(
        SPI_GETCLIENTAREAANIMATION,
        0,
        (&mut effects as *mut i32).cast(),
        0,
    );
    let animate = effects != 0 && SetTimer(window, FRAME, 15, None) != 0;
    m.surface.started = if animate { now_ms() } else { 0 };
    m.surface.present(window, if animate { 0 } else { 200 });
    MENU.set(Some(m));
    ShowWindow(window, SW_SHOW);
    if SetForegroundWindow(window) == 0 && GetForegroundWindow() != window {
        force_fg(window);
    }
    if GetForegroundWindow() == window {
        SetFocus(edit);
        click_status::event("launcher-open");
    } else {
        // A cloaked SearchApp can still own the foreground. Do not capture,
        // proxy or replay typing when another process owns keyboard input.
        click_status::event("launcher-no-focus");
        MENU.with_borrow_mut(|s| {
            if let Some(m) = s {
                m.has_focus = false;
            }
        });
        draw(window);
        SetTimer(window, CHECK_FOCUS, 100, None);
    }
    InvalidateRect(bar, null(), 0);
}

unsafe fn sync_input(hw: HWND) {
    let edit = EDIT.get();
    if edit.is_null() {
        return;
    }
    let mut buf = [0u16; 130];
    let n = GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
    let query = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
    let sel = SendMessageW(edit, EM_GETSEL, 0, 0) as u32;
    let changed = MENU.with_borrow_mut(|s| {
        if let Some(m) = s {
            let changed = m.query != query
                || m.caret != (sel >> 16) as usize
                || m.selected_text != ((sel & 0xffff) == 0 && n > 0 && (sel >> 16) == n as u32)
                || m.composing != IME.get();
            m.composing = IME.get();
            if m.query != query {
                m.query = query;
                m.filter();
            }
            m.caret = (sel >> 16) as usize;
            m.selected_text = (sel & 0xffff) == 0 && m.caret > 0 && m.caret == n as usize;
            changed
        } else {
            false
        }
    });
    if changed {
        draw(hw);
    }
}

unsafe fn act(hw: HWND, a: Act) {
    match a {
        Act::None => return,
        Act::Search => {
            SetFocus(EDIT.get());
            return;
        }
        Act::Clear => {
            SetWindowTextW(EDIT.get(), wide("").as_ptr());
            SetFocus(EDIT.get());
            return;
        }
        Act::Launch(i, _) => {
            let item = MENU.with_borrow(|s| s.as_ref()?.lib.apps.get(i).cloned());
            if let Some(app) = item {
                close();
                click_status::event("launcher-launch");
                open(&wide(&app.target));
            }
            return;
        }
        Act::Page(pin, step) => MENU.with_borrow_mut(|s| {
            if let Some(m) = s {
                m.page_by(pin, step);
            }
        }),
        Act::Pin(i) | Act::Unpin(i) => MENU.with_borrow_mut(|s| {
            if let Some(m) = s {
                let n = m.lib.pins.len();
                m.failed = !m.lib.toggle(i);
                if m.lib.pins.len() > n {
                    m.pin_page = n / PINS_PER_PAGE;
                }
                m.hot = Act::None;
            }
        }),
        Act::Folder => {
            close();
            open(&wide("explorer.exe"));
            return;
        }
        Act::Settings => {
            close();
            bar_settings();
            return;
        }
        Act::System => {
            close();
            open(&wide("ms-settings:"));
            return;
        }
        Act::Restart | Act::Power => {
            close();
            power_click(if a == Act::Restart { POW_R } else { POW_S });
            return;
        }
    }
    draw(hw);
}

// Composition messages can be sent synchronously and never pass through
// GetMessage. Let the native edit process them before repainting the text.
unsafe extern "system" fn edit_proc(
    edit: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if msg == WM_IME_STARTCOMPOSITION {
        IME.set(true);
    }
    if msg == WM_IME_ENDCOMPOSITION {
        IME.set(false);
    }
    if msg == WM_NCDESTROY {
        RemoveWindowSubclass(edit, Some(edit_proc), 1);
    }
    let r = DefSubclassProc(edit, msg, w, l);
    if matches!(
        msg,
        WM_IME_STARTCOMPOSITION | WM_IME_ENDCOMPOSITION | WM_LBUTTONUP | WM_KEYUP
    ) && !WINDOW.get().is_null()
    {
        PostMessageW(WINDOW.get(), SYNC_INPUT, 0, 0);
    }
    r
}

pub(super) unsafe fn key(msg: &MSG) -> bool {
    let hw = WINDOW.get();
    if hw.is_null() || msg.hwnd != EDIT.get() {
        return false;
    }
    match msg.message {
        WM_KEYDOWN if !IME.get() => {
            let key = msg.wParam as u16;
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            match key {
                VK_ESCAPE => close(),
                VK_F5 if msg.lParam & (1 << 30) == 0 => {
                    MENU.with_borrow_mut(|s| {
                        if let Some(m) = s {
                            m.lib = Library::refresh(hw);
                            m.pin_page = 0;
                            m.filter();
                        }
                    });
                    draw(hw);
                }
                VK_A | VK_F if ctrl => {
                    SendMessageW(EDIT.get(), EM_SETSEL, 0, -1);
                    sync_input(hw);
                }
                VK_RETURN => {
                    let a = MENU.with_borrow(|s| {
                        let m = s.as_ref()?;
                        let slot = m.selected.unwrap_or(m.page * m.rows() * 2);
                        m.results.get(slot).map(|&i| {
                            if ctrl {
                                Act::Pin(i)
                            } else {
                                Act::Launch(i, false)
                            }
                        })
                    });
                    if let Some(a) = a {
                        act(hw, a);
                    }
                }
                VK_NEXT | VK_PRIOR => {
                    act(hw, Act::Page(false, if key == VK_NEXT { 1 } else { -1 }))
                }
                VK_DOWN | VK_UP | VK_TAB => {
                    MENU.with_borrow_mut(|s| {
                        if let Some(m) = s {
                            m.navigate(if key == VK_UP {
                                -2
                            } else if key == VK_DOWN {
                                2
                            } else if GetKeyState(VK_SHIFT as i32) < 0 {
                                -1
                            } else {
                                1
                            });
                        }
                    });
                    draw(hw);
                }
                _ => return false,
            }
            return true;
        }
        _ => {}
    }
    false
}

unsafe extern "system" fn procedure(hw: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if hw != WINDOW.get() {
        return DefWindowProcW(hw, msg, w, l);
    }
    match msg {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            ValidateRect(hw, null());
        }
        WM_CLOSE | WM_DISPLAYCHANGE | WM_DPICHANGED => close(),
        WM_ACTIVATE if w & 0xffff == WA_INACTIVE as usize => {
            PostMessageW(hw, DISMISS, 0, 0);
        }
        WM_ACTIVATE => {
            PostMessageW(hw, WM_TIMER, CHECK_FOCUS, 0);
        }
        WM_TIMER if w == CHECK_FOCUS => {
            if GetForegroundWindow() == hw {
                KillTimer(hw, CHECK_FOCUS);
                if !EDIT.get().is_null() && GetFocus() != EDIT.get() {
                    SetFocus(EDIT.get());
                }
                let redraw = MENU.with_borrow_mut(|s| {
                    s.as_mut()
                        .is_some_and(|m| !std::mem::replace(&mut m.has_focus, true))
                });
                if redraw {
                    click_status::event("launcher-focus-acquired");
                    draw(hw);
                }
            } else if GetAsyncKeyState(VK_LBUTTON as i32) < 0
                || GetAsyncKeyState(VK_RBUTTON as i32) < 0
            {
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt) != 0 && GetAncestor(WindowFromPoint(pt), GA_ROOT) != hw {
                    close();
                }
            }
        }
        DISMISS if GetForegroundWindow() != hw => close(),
        WM_COMMAND if l as HWND == EDIT.get() && w >> 16 == EN_CHANGE as usize => sync_input(hw),
        SYNC_INPUT => sync_input(hw),
        READY => {
            if !ICON_FRAME.replace(true) && SetTimer(hw, ICONS, 20, None) == 0 {
                PostMessageW(hw, WM_TIMER, ICONS, 0);
            }
        }
        WM_TIMER if w == ICONS => {
            KillTimer(hw, ICONS);
            ICON_FRAME.set(false);
            MENU.with_borrow_mut(|s| {
                if let Some(m) = s
                    && m.lib.receive()
                {
                    m.filter();
                }
            });
            draw(hw);
        }
        WM_TIMER if w == FRAME => {
            let anim = MENU.with_borrow_mut(|s| {
                s.as_mut().is_some_and(|m| {
                    m.surface
                        .present(hw, now_ms().saturating_sub(m.surface.started))
                })
            });
            if !anim {
                KillTimer(hw, FRAME);
            }
        }
        WM_MOUSEWHEEL => {
            let mut pt = POINT {
                x: l as i16 as i32,
                y: (l >> 16) as i16 as i32,
            };
            ScreenToClient(hw, &mut pt);
            let pin = MENU.with_borrow(|s| {
                s.as_ref().is_some_and(|m| {
                    !m.filtering()
                        && pt.y >= m.surface.layout.s(100)
                        && pt.y < m.surface.layout.s(224)
                })
            });
            act(
                hw,
                Act::Page(pin, if (w >> 16) as i16 > 0 { -1 } else { 1 }),
            );
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONUP => {
            let a = MENU.with_borrow(|s| {
                s.as_ref().map_or(Act::None, |m| {
                    m.hit(l as i16 as i32, (l >> 16) as i16 as i32)
                })
            });
            if msg == WM_MOUSEMOVE {
                let change = MENU.with_borrow_mut(|s| {
                    s.as_mut()
                        .is_some_and(|m| std::mem::replace(&mut m.hot, a) != a)
                });
                if change {
                    draw(hw);
                }
                if a != Act::None {
                    SetCursor(LoadCursorW(
                        null_mut(),
                        if a == Act::Search {
                            IDC_IBEAM
                        } else {
                            IDC_HAND
                        },
                    ));
                }
            } else if msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN {
                MENU.with_borrow_mut(|s| {
                    if let Some(m) = s {
                        m.pressed = a;
                    }
                });
                SetCapture(hw);
            } else {
                let matched = MENU.with_borrow_mut(|s| {
                    s.as_mut()
                        .is_some_and(|m| std::mem::replace(&mut m.pressed, Act::None) == a)
                });
                ReleaseCapture();
                if matched {
                    if msg == WM_LBUTTONUP {
                        act(hw, a);
                    } else if let Act::Launch(i, _) | Act::Pin(i) | Act::Unpin(i) = a {
                        act(hw, Act::Pin(i));
                    }
                }
            }
        }
        _ => return DefWindowProcW(hw, msg, w, l),
    }
    0
}

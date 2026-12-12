//! A separate click-through DWM surface keeps the Dock's transparent animation
//! margins out of the blur. The top window still owns input and draws the icons.
use super::*;
use windows_sys::Win32::Graphics::Dwm::DwmIsCompositionEnabled;

#[repr(C)]
struct Accent {
    state: u32,
    flags: u32,
    color: u32,
    animation: u32,
}

#[repr(C)]
struct Attribute {
    id: u32,
    data: *mut Accent,
    size: usize,
}

type SetComposition = unsafe extern "system" fn(HWND, *const Attribute) -> i32;
thread_local! {
    static SURFACE: Cell<HWND> = const { Cell::new(null_mut()) };
    static LAST: Cell<Option<(i32, i32, i32, i32)>> = const { Cell::new(None) };
}

pub(super) fn active() -> bool {
    !SURFACE.get().is_null()
}

pub(super) unsafe fn reset() {
    let hw = SURFACE.replace(null_mut());
    LAST.set(None);
    if !hw.is_null() {
        DestroyWindow(hw);
    }
}

pub(super) unsafe fn hide() {
    if LAST.take().is_some() && active() {
        ShowWindow(SURFACE.get(), SW_HIDE);
    }
}

pub(super) unsafe fn configure(enabled: bool) {
    if !enabled {
        reset();
        return;
    }
    if active() {
        return;
    }
    let mut composed = 0;
    if DwmIsCompositionEnabled(&mut composed) < 0 || composed == 0 || GetSystemMetrics(SM_REMOTESESSION) != 0 {
        return;
    }
    // WCA_ACCENT_POLICY has no import library. Fall back to the CPU path
    // when the compositor or this optional entry point is unavailable.
    let Some(proc) = GetProcAddress(GetModuleHandleW(wide("user32.dll").as_ptr()), c"SetWindowCompositionAttribute".as_ptr().cast()) else {
        return;
    };
    let set: SetComposition = std::mem::transmute(proc);
    let hi = GetModuleHandleW(null());
    let cls = wide("WinRust_Dock_Backdrop");
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(DefWindowProcW),
        hInstance: hi,
        lpszClassName: cls.as_ptr(),
        ..zeroed()
    });
    let hw = CreateWindowExW(
        WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST,
        cls.as_ptr(), null(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), hi, null(),
    );
    if hw.is_null() {
        return;
    }
    // Windows 11 exposes DWMWA_WINDOW_CORNER_PREFERENCE. Its compositor
    // supports acrylic instead of the Windows 10 blur-behind effect.
    let mut corner = 0i32;
    let acrylic = DwmGetWindowAttribute(hw, 33, (&mut corner as *mut i32).cast(), 4) >= 0;
    let mut policy = if acrylic {
        Accent { state: 4, flags: 2, color: 0x10fa_f5f2, animation: 0 }
    } else {
        Accent { state: 3, flags: 0, color: 0, animation: 0 }
    };
    let attr = Attribute { id: 19, data: &mut policy, size: size_of::<Accent>() };
    if SetLayeredWindowAttributes(hw, 0, 255, LWA_ALPHA) == 0 || set(hw, &attr) == 0 {
        DestroyWindow(hw);
        return;
    }
    SURFACE.set(hw);
}

/// Place immediately behind the layered foreground, including its hover expansion.
pub(super) unsafe fn place_behind(bar: HWND, x: i32, y: i32, w: i32, h: i32) -> bool {
    let hw = SURFACE.get();
    if hw.is_null() {
        return false;
    }
    if IsWindowVisible(bar) == 0 || w < 4 || h < 4 {
        hide();
        return true;
    }
    // Some compositors blur the bounding box despite SetWindowRgn. Inset the
    // ends slightly to keep that blur away from the transparent outer corners.
    let inset = (h / 7).min(w / 4);
    let rect = (x + inset, y + 1, w - 2 * inset, h - 2);
    let old = LAST.get();
    if old == Some(rect) && GetWindow(bar, GW_HWNDNEXT) == hw {
        return true;
    }
    let (left, top, width, height) = rect;
    if old.is_none_or(|r| (r.2, r.3) != (width, height)) {
        let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, height, height);
        if region.is_null() || SetWindowRgn(hw, region, 0) == 0 {
            if !region.is_null() {
                DeleteObject(region as _);
            }
            reset();
            return false;
        }
    }
    if SetWindowPos(hw, bar, left, top, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER) == 0 {
        reset();
        return false;
    }
    LAST.set(Some(rect));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Graphics::Dwm::DwmFlush;

    #[test]
    #[ignore = "needs an unlocked local desktop with DWM and transparency enabled"]
    fn compositor_tracks_background_without_repainting_the_dock() {
        unsafe {
            SetProcessDPIAware();
            let hi = GetModuleHandleW(null());
            let class = wide("WinRust_Glass_Test");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: hi,
                lpszClassName: class.as_ptr(),
                ..zeroed()
            });
            let make = |extra| CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | extra,
                class.as_ptr(), null(), WS_POPUP, 120, 150, 320, 100,
                null_mut(), null_mut(), hi, null(),
            );
            let bg = make(0);
            let bar = make(WS_EX_LAYERED);
            assert!(!bg.is_null() && !bar.is_null());
            ShowWindow(bg, SW_SHOWNOACTIVATE);
            let (dc, bmp, old, bits) = create_pargb_dib(null_mut(), 320, 100).unwrap();
            std::slice::from_raw_parts_mut(bits, 320 * 100).fill(0x605a_5b5e);
            let r = RECT { left: 120, top: 150, right: 440, bottom: 250 };
            assert!(commit_pargb_frame(bar, dc, r, 320, 100));
            ShowWindow(bar, SW_SHOWNOACTIVATE);
            configure(true);
            assert!(active() && place_behind(bar, 120, 160, 320, 80));
            assert_eq!(GetWindow(bar, GW_HWNDNEXT), SURFACE.get());
            let draw = |left, right| {
                let dc = GetDC(bg);
                for (x, color) in [(0, left), (160, right)] {
                    let brush = CreateSolidBrush(color);
                    FillRect(dc, &RECT { left: x, top: 0, right: x + 160, bottom: 100 }, brush);
                    DeleteObject(brush as _);
                }
                GdiFlush();
                ReleaseDC(bg, dc);
                DwmFlush();
                DwmFlush();
                let screen = GetDC(null_mut());
                let pixels = [240, 279, 320].map(|x| GetPixel(screen, x, 200));
                ReleaseDC(null_mut(), screen);
                pixels
            };
            // No messages, capture thread or foreground updates between frames.
            for _ in 0..3 {
                let a = draw(0x0000ff, 0xff0000);
                let b = draw(0x00ff00, 0xffffff);
                eprintln!("red/blue={a:06x?}, green/white={b:06x?}");
                let red = |c: u32| (c & 255) as i32;
                let green = |c: u32| ((c >> 8) & 255) as i32;
                assert!(red(a[0]) > red(a[1]) + 12 && red(a[1]) > red(a[2]) + 12);
                assert!(green(b[1]) > green(a[1]) + 50);
            }
            assert!(place_behind(bar, 125, 163, 300, 70));
            let mut actual = zeroed();
            assert_ne!(GetWindowRect(SURFACE.get(), &mut actual), 0);
            assert_eq!((actual.left, actual.top, actual.right, actual.bottom), (135, 164, 415, 232));
            hide();
            assert_eq!(IsWindowVisible(SURFACE.get()), 0);
            configure(false);
            assert!(!active());
            SelectObject(dc, old);
            DeleteObject(bmp as _);
            DeleteDC(dc);
            DestroyWindow(bar);
            DestroyWindow(bg);
        }
    }
}

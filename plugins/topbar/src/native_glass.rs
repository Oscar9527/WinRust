//! Non-overlapping DWM surfaces approximate the capsule without blurring
//! the foreground's transparent corners. Only the foreground accepts input.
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
    static CAPS: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
    static LAST: Cell<Option<(i32, i32, i32, i32)>> = const { Cell::new(None) };
}

pub(super) fn active() -> bool {
    !SURFACE.get().is_null()
}

pub(super) unsafe fn reset() {
    let hw = SURFACE.replace(null_mut());
    LAST.set(None);
    for cap in CAPS.take() {
        DestroyWindow(cap);
    }
    if !hw.is_null() {
        DestroyWindow(hw);
    }
}

pub(super) unsafe fn hide() {
    if LAST.take().is_some() && active() {
        ShowWindow(SURFACE.get(), SW_HIDE);
        CAPS.with_borrow(|caps| {
            for &cap in caps {
                ShowWindow(cap, SW_HIDE);
            }
        });
    }
}

// Acrylic may turn into a solid fill when Windows disables transparency.
// In that case use the existing, alpha-clipped software glass renderer.
unsafe fn transparency_enabled() -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let mut value = 1u32;
    let mut bytes = size_of::<u32>() as u32;
    let result = RegGetValueW(
        HKEY_CURRENT_USER,
        wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").as_ptr(),
        wide("EnableTransparency").as_ptr(),
        RRF_RT_REG_DWORD,
        null_mut(),
        (&mut value as *mut u32).cast(),
        &mut bytes,
    );
    result != 0 || value != 0
}

unsafe extern "system" fn backdrop_proc(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_ERASEBKGND => 1,
        _ => DefWindowProcW(hw, msg, wp, lp),
    }
}

pub(super) unsafe fn configure(enabled: bool) {
    if !enabled || !transparency_enabled() {
        reset();
        return;
    }
    if active() {
        return;
    }
    let mut composed = 0;
    if DwmIsCompositionEnabled(&mut composed) < 0
        || composed == 0
        || GetSystemMetrics(SM_REMOTESESSION) != 0
    {
        return;
    }
    SURFACE.set(create_surface());
}

unsafe fn create_surface() -> HWND {
    // WCA_ACCENT_POLICY has no import library. Fall back to the CPU path
    // when the compositor or this optional entry point is unavailable.
    let Some(proc) = GetProcAddress(
        GetModuleHandleW(wide("user32.dll").as_ptr()),
        c"SetWindowCompositionAttribute".as_ptr().cast(),
    ) else {
        return null_mut();
    };
    let set: SetComposition = std::mem::transmute(proc);
    let hi = GetModuleHandleW(null());
    let cls = wide("WinRust_Dock_Backdrop");
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(backdrop_proc),
        hInstance: hi,
        lpszClassName: cls.as_ptr(),
        ..zeroed()
    });
    // Supply only a compositor effect. A normal redirected client bitmap
    // can otherwise leave a solid rectangle behind the translucent foreground.
    let hw = CreateWindowExW(
        WS_EX_NOACTIVATE
            | WS_EX_TOOLWINDOW
            | WS_EX_NOREDIRECTIONBITMAP
            | WS_EX_TRANSPARENT
            | WS_EX_TOPMOST,
        cls.as_ptr(),
        null(),
        WS_POPUP,
        0,
        0,
        1,
        1,
        null_mut(),
        null_mut(),
        hi,
        null(),
    );
    if hw.is_null() {
        return null_mut();
    }
    // Windows 11 exposes DWMWA_WINDOW_CORNER_PREFERENCE. Its compositor
    // supports acrylic instead of the Windows 10 blur-behind effect.
    let mut corner = 0i32;
    let acrylic = DwmGetWindowAttribute(hw, 33, (&mut corner as *mut i32).cast(), 4) >= 0;
    let mut policy = if acrylic {
        Accent {
            state: 4,
            flags: 2,
            color: 0x0100_0000,
            animation: 0,
        }
    } else {
        Accent {
            state: 3,
            flags: 0,
            color: 0,
            animation: 0,
        }
    };
    let attr = Attribute {
        id: 19,
        data: &mut policy,
        size: size_of::<Accent>(),
    };
    if set(hw, &attr) == 0 {
        DestroyWindow(hw);
        return null_mut();
    }
    hw
}

// Acrylic ignores the HRGN of a popup on some Windows builds. Keep one
// central surface and tile just the two caps. Sampling in angle space gives
// narrower strips near the tips where the circle is steepest.
type Rect = (i32, i32, i32, i32);

fn bands((x, y, w, h): Rect) -> Vec<Rect> {
    let r = h as f64 / 2.0;
    let steps = (h / 6).clamp(5, 14);
    let mut out = Vec::with_capacity(1 + 2 * steps as usize);
    let mut left = 1;
    // Sample at pixel centers, as the foreground coverage shader does.
    let center = ((r - (r * r - (r - 1.5).powi(2)).sqrt() - 0.5).ceil() as i32).max(1);
    for i in 1..=steps {
        let angle = std::f64::consts::FRAC_PI_2 * i as f64 / steps as f64;
        let right = ((r * (1.0 - angle.cos())).round() as i32).min(center);
        if right <= left {
            continue;
        }
        let reach = (r * r - (r - left as f64 - 0.5).powi(2)).sqrt();
        let top = ((r - reach - 0.5).ceil() as i32).max(1);
        if top == 1 {
            break;
        }
        out.push((x + left, y + top, right - left, h - 2 * top));
        out.push((x + w - right, y + top, right - left, h - 2 * top));
        left = right;
    }
    // Put the largest surface furthest back so its blur kernel samples
    // the desktop directly rather than the narrower cap surfaces.
    out.push((x + left, y + 1, w - 2 * left, h - 2));
    out
}

pub(super) unsafe fn place_behind(bar: HWND, x: i32, y: i32, w: i32, h: i32) -> bool {
    let hw = SURFACE.get();
    if hw.is_null() {
        return false;
    }
    if h < 4 || w < h || IsWindowVisible(bar) == 0 {
        hide();
        return true;
    }
    let rect = (x, y, w, h);
    if LAST.get() == Some(rect) && GetWindow(bar, GW_HWNDNEXT) == hw {
        return true;
    }
    let layout = bands(rect);
    let mut caps = CAPS.take();
    while caps.len() + 1 < layout.len() {
        let cap = create_surface();
        if cap.is_null() {
            CAPS.set(caps);
            reset();
            return false;
        }
        caps.push(cap);
    }
    for &extra in &caps[layout.len() - 1..] {
        ShowWindow(extra, SW_HIDE);
    }
    let mut batch = BeginDeferWindowPos(layout.len() as i32);
    let mut prev = bar;
    for (surface, (l, t, width, height)) in
        std::iter::once(hw).chain(caps.iter().copied()).zip(layout)
    {
        if batch.is_null() {
            break;
        }
        batch = DeferWindowPos(
            batch,
            surface,
            prev,
            l,
            t,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER,
        );
        prev = surface;
    }
    CAPS.set(caps);
    if batch.is_null() || EndDeferWindowPos(batch) == 0 {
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
    fn backdrop_bounds_stay_inside_the_capsule_at_every_scale() {
        for h in 4..=256 {
            for w in [h, 3 * h + 1, 1506] {
                let mut parts = bands((-35, 11, w, h));
                parts.sort_by_key(|p| p.0);
                let mut next = -34;
                for (x, y, width, height) in parts {
                    assert_eq!(x, next);
                    assert!(width > 0 && height > 0);
                    next += width;
                    for px in [x, x + width - 1] {
                        for py in [y, y + height - 1] {
                            let (d, _, _) = sdf_capsule(
                                px as f32 + 0.5,
                                py as f32 + 0.5,
                                -35.0,
                                11.0,
                                w as f32,
                                h as f32,
                            );
                            assert!(d <= 0.001, "{w}x{h} corner ({px}, {py}) outside by {d}");
                        }
                    }
                }
                assert_eq!(next, -35 + w - 1);
            }
        }
    }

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
            let make = |extra| {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | extra,
                    class.as_ptr(),
                    null(),
                    WS_POPUP,
                    120,
                    150,
                    320,
                    100,
                    null_mut(),
                    null_mut(),
                    hi,
                    null(),
                )
            };
            let bg = make(0);
            let bar = make(WS_EX_LAYERED);
            assert!(!bg.is_null() && !bar.is_null());
            ShowWindow(bg, SW_SHOWNOACTIVATE);
            let (dc, bmp, old, bits) = create_pargb_dib(null_mut(), 320, 100).unwrap();
            let foreground = std::slice::from_raw_parts_mut(bits, 320 * 100);
            for (i, pixel) in foreground.iter_mut().enumerate() {
                let (x, y) = ((i % 320) as f32 + 0.5, (i / 320) as f32 + 0.5);
                *pixel = if sdf_capsule(x, y, 0.0, 10.0, 320.0, 80.0).0 <= 0.0 {
                    0x605a_5b5e
                } else {
                    0
                };
            }
            let r = RECT {
                left: 120,
                top: 150,
                right: 440,
                bottom: 250,
            };
            assert!(commit_pargb_frame(bar, dc, r, 320, 100));
            ShowWindow(bar, SW_SHOWNOACTIVATE);
            configure(true);
            assert!(active() && place_behind(bar, 120, 160, 320, 80));
            assert_eq!(GetWindow(bar, GW_HWNDNEXT), SURFACE.get());
            let draw = |left, right| {
                let dc = GetDC(bg);
                for (x, color) in [(0, left), (160, right)] {
                    let brush = CreateSolidBrush(color);
                    FillRect(
                        dc,
                        &RECT {
                            left: x,
                            top: 0,
                            right: x + 160,
                            bottom: 100,
                        },
                        brush,
                    );
                    DeleteObject(brush as _);
                }
                // Single-pixel contrast markers inside the old bounding box but
                // outside the pill. A leaking DWM blur smears them into the fill.
                let corners = [(13, 12), (306, 12), (13, 87), (306, 87)];
                for (x, y) in corners {
                    SetPixel(dc, x, y, 0x00112233);
                }
                // A sharp black pixel on either cap must be blurred into its
                // surroundings, not merely covered by the translucent foreground.
                for x in [6, 313] {
                    SetPixel(dc, x, 50, 0);
                }
                GdiFlush();
                ReleaseDC(bg, dc);
                // A flush can complete before the compositor samples the new
                // scene. The acrylic surface can trail the exposed pixel by
                // several frames. Allow it to settle without repainting the bar.
                let screen = GetDC(null_mut());
                for _ in 0..12 {
                    DwmFlush();
                    if GetPixel(screen, 200, 154) == left { break; }
                }
                assert_eq!(GetPixel(screen, 200, 154), left);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
                loop {
                    DwmFlush();
                    let green = (GetPixel(screen, 279, 200) >> 8) & 255;
                    if (green > 160) == (left == 0x00ff00) || std::time::Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                let pixels = [240, 279, 320].map(|x| GetPixel(screen, x, 200));
                let markers = corners.map(|(x, y)| GetPixel(screen, 120 + x, 150 + y));
                let edges = [126, 433].map(|x| GetPixel(screen, x, 200));
                ReleaseDC(null_mut(), screen);
                assert!(
                    edges
                        .iter()
                        .all(|&c| (c & 255).max((c >> 8) & 255).max((c >> 16) & 255) > 145),
                    "unblurred edges: {edges:06x?}"
                );
                assert_eq!(
                    markers, [0x00112233; 4],
                    "native glass extends beyond the four rounded corners"
                );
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
            assert_eq!((actual.left, actual.top, actual.right, actual.bottom), {
                let (x, y, w, h) = bands((125, 163, 300, 70))[0];
                (x, y, x + w, y + h)
            });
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

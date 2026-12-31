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
    static MASK: RefCell<(i32,Vec<Rect>)> = const { RefCell::new((0,Vec::new())) };
    static SURFACE: Cell<HWND> = const { Cell::new(null_mut()) };
    static CAPS: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
    static LAST: Cell<Option<(i32, i32, i32, i32)>> = const { Cell::new(None) };
}

fn prefers_dwm(build: u32, setting: u32) -> bool {
    match setting {
        1 => true,  // Explicit real-time blur, subject to DWM/transparency support.
        2 => false, // Fixed translucent material without helper windows.
        _ => build >= 22000,
    }
}

pub(super) fn windows_build() -> u32 {
    static BUILD: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    let build = BUILD.get_or_init(|| unsafe {
        use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
        let mut buf = [0u16; 32];
        let mut bytes = std::mem::size_of_val(&buf) as u32;
        let ok = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").as_ptr(),
            wide("CurrentBuildNumber").as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        );
        if ok != 0 {
            return 0;
        }
        String::from_utf16_lossy(&buf).trim_end_matches('\0').parse().unwrap_or(0)
    });
    *build
}

pub(super) fn use_compositor() -> bool {
    prefers_dwm(windows_build(), opt(Opt::BlurMode))
}

pub(super) fn active() -> bool {
    !SURFACE.get().is_null()
}

pub(super) unsafe fn reset() {
    let hw = SURFACE.replace(null_mut());
    LAST.set(None);
    MASK.set((0, Vec::new()));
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
// Fall back to just the cached translucent mask when it is unavailable.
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
    if DwmIsCompositionEnabled(&mut composed) < 0 || composed == 0 || GetSystemMetrics(SM_REMOTESESSION) != 0 {
        return;
    }
    SURFACE.set(create_surface());
}

unsafe fn create_surface() -> HWND {
    // Resolve this optional export once. User32 stays loaded for the UI lifetime.
    static SET: std::sync::OnceLock<Option<SetComposition>> = std::sync::OnceLock::new();
    let Some(set) = *SET.get_or_init(|| {
        let proc = GetProcAddress(
            GetModuleHandleW(wide("user32.dll").as_ptr()),
            c"SetWindowCompositionAttribute".as_ptr().cast(),
        )?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, SetComposition>(proc))
    }) else {
        return null_mut();
    };
    let hi = GetModuleHandleW(null());
    static CLASS: std::sync::OnceLock<Vec<u16>> = std::sync::OnceLock::new();
    let cls = CLASS.get_or_init(|| {
        let name = wide("WinRust_Dock_Backdrop");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(backdrop_proc),
            hInstance: hi,
            lpszClassName: name.as_ptr(),
            ..zeroed()
        });
        name
    });
    // Supply only a compositor effect. A normal redirected client bitmap
    // can otherwise leave a solid rectangle behind the translucent foreground.
    let hw = CreateWindowExW(
        WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TRANSPARENT | WS_EX_TOPMOST,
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
    // Legacy blur can retain stale strips after a maximized window exits
    // on Windows 10. Prefer acrylic wherever the compositor accepts it.
    // The tint must have nonzero alpha. The Dock draws its own light fill.
    for mut policy in [
        Accent { state: 4, flags: 2, color: 0x01ff_ffff, animation: 0 },
        Accent { state: 3, flags: 0, color: 0, animation: 0 },
    ] {
        let attr = Attribute { id: 19, data: &mut policy, size: size_of::<Accent>() };
        if set(hw, &attr) != 0 {
            return hw;
        }
    }
    DestroyWindow(hw);
    null_mut()
}

// Some DWM builds ignore a popup's HRGN. Use disjoint horizontal strips:
// both rounded ends must sample the same background frame as the center.
// Separate narrow left/right windows can reuse stale pixels from the other end.
type Rect = (i32, i32, i32, i32);

fn bands((x, y, w, h): Rect) -> Vec<Rect> {
    let r = h as f64 / 2.0;
    let steps = (h / 12).clamp(4, 8);
    let mut out = Vec::with_capacity(1 + 2 * steps as usize);
    let mut top = 1;
    // Sample at pixel centers, as the foreground coverage shader does.
    let center = ((r - (r * r - (r - 1.5).powi(2)).sqrt() - 0.5).ceil() as i32).max(1);
    for i in 1..=steps {
        // Equal increments of squared vertical distance spread the radial
        // error evenly. Equal angles left large notches close to 45 degrees.
        let t = i as f64 / steps as f64;
        let dy2 = (r - 1.0).powi(2) * (1.0 - t) + (r - center as f64).powi(2) * t;
        let bottom = (r - dy2.sqrt()).round() as i32;
        if bottom <= top {
            continue;
        }
        let reach = (r * r - (r - top as f64 - 0.5).powi(2)).sqrt();
        let inset = ((r - reach - 0.5).ceil() as i32).max(1);
        if inset == 1 {
            break;
        }
        out.push((x + inset, y + top, w - 2 * inset, bottom - top));
        top = bottom;
    }
    for i in (0..out.len()).rev() {
        let (l, t, width, height) = out[i];
        out.push((l, y + h - (t - y) - height, width, height));
    }
    // DeferWindowPos walks front to back. Behind the other strips the
    // main surface can miss background updates on Windows 10.
    out.insert(0, (x + 1, y + top, w - 2, h - 2 * top));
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
    let last = LAST.get();
    let ordered = last.is_some() && GetWindow(bar, GW_HWNDNEXT) == hw && IsWindowVisible(hw) != 0;
    if last == Some(rect) && ordered {
        return true;
    }
    // Width changes on almost every magnification frame. Only the height
    // determines the insets. No per-frame trigonometry, allocations or HWND churn.
    let layout = MASK.with_borrow_mut(|m| {
        if m.0 != h || m.1.is_empty() {
            *m = (h, bands((0, 0, h, h)));
        }
        std::mem::take(&mut m.1)
    });
    let same_height = last.is_some_and(|r| r.3 == h);
    let flags = SWP_NOACTIVATE
        | SWP_NOOWNERZORDER
        | if ordered && same_height { SWP_NOZORDER } else { SWP_SHOWWINDOW }
        | if same_height && last.is_some_and(|r| r.0 == x && r.1 == y) { SWP_NOMOVE } else { 0 }
        | if same_height && last.is_some_and(|r| r.2 == w) { SWP_NOSIZE } else { 0 };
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
    for (surface, (l, t, width, height)) in std::iter::once(hw).chain(caps.iter().copied()).zip(layout.iter().copied())
    {
        if batch.is_null() {
            break;
        }
        batch = DeferWindowPos(batch, surface, prev, x + l, y + t, width + w - h, height, flags);
        prev = surface;
    }
    MASK.set((h, layout));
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
    fn compositor_is_optional_and_unknown_builds_keep_the_lightweight_mask() {
        for build in [0, 19045, 22000, 26100] {
            assert_eq!(prefers_dwm(build, 0), build >= 22000);
            assert!(prefers_dwm(build, 1));
            assert!(!prefers_dwm(build, 2));
            assert_eq!(prefers_dwm(build, 999), prefers_dwm(build, 0));
        }
    }

    #[test]
    fn magnification_keeps_the_same_end_caps_and_only_extends_the_middle() {
        for h in 4..=192 {
            let template = bands((0, 0, h, h));
            for w in [h, h + 1, h * 11, 3840] {
                let projected: Vec<_> =
                    template.iter().map(|&(x, y, span, height)| (-130 + x, 410 + y, span + w - h, height)).collect();
                assert_eq!(projected, bands((-130, 410, w, h)));
            }
        }
    }

    #[test]
    fn common_dpi_sizes_keep_unblurred_pixels_inside_the_soft_rim() {
        for h in [40, 48, 56, 64, 72, 84, 96, 112, 160] {
            let w = 10 * h;
            for (x, top, _, count) in bands((0, 0, w, h)) {
                for y in top..top + count {
                    // The pixel immediately outside each band is the deepest
                    // uncovered pixel on this scanline.
                    let (d, _, _) = sdf_capsule(x as f32 - 0.5, y as f32 + 0.5, 0., 0., w as f32, h as f32);
                    assert!(-d <= (h as f32 / 32.0).max(3.0), "h={h}, y={y}, depth={}", -d);
                }
            }
        }
    }

    #[test]
    fn backdrop_bounds_stay_inside_the_capsule_at_every_scale() {
        for h in 4..=256 {
            for w in [h, 3 * h + 1, 1506] {
                let mut parts = bands((-35, 11, w, h));
                assert_eq!((parts[0].0, parts[0].2), (-34, w - 2));
                assert!(parts.len() <= 17);
                parts.sort_by_key(|p| p.1);
                let mut next = 12;
                for (x, y, width, height) in parts {
                    assert_eq!(y, next);
                    assert!(width > 0 && height > 0);
                    next += height;
                    for px in [x, x + width - 1] {
                        for py in [y, y + height - 1] {
                            let (d, _, _) =
                                sdf_capsule(px as f32 + 0.5, py as f32 + 0.5, -35.0, 11.0, w as f32, h as f32);
                            assert!(d <= 0.001, "{w}x{h} corner ({px}, {py}) outside by {d}");
                        }
                    }
                }
                assert_eq!(next, 11 + h - 1);
            }
        }
    }

    #[test]
    #[ignore = "needs an unlocked local desktop with DWM and an interactive test surface"]
    fn compositor_tracks_background_without_repainting_the_dock() {
        unsafe {
            SetProcessDPIAware();
            check_compositor(320, 80);
            if GetSystemMetrics(SM_CXSCREEN) >= 1320 {
                check_compositor(1200, 56);
            }
        }
    }

    unsafe fn check_compositor(width: i32, height: i32) {
        let mid = width / 2;
        let pad = (100 - height) / 2;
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
                width,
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
        let (dc, bmp, old, bits) = create_pargb_dib(null_mut(), width, 100).unwrap();
        let foreground = std::slice::from_raw_parts_mut(bits, width as usize * 100);
        for (i, pixel) in foreground.iter_mut().enumerate() {
            let (x, y) = ((i % width as usize) as f32 + 0.5, (i / width as usize) as f32 + 0.5);
            *pixel =
                if sdf_capsule(x, y, 0.0, pad as f32, width as f32, height as f32).0 <= 0.0 { 0x605a_5b5e } else { 0 };
        }
        let r = RECT { left: 120, top: 150, right: 120 + width, bottom: 250 };
        assert!(commit_pargb_frame(bar, dc, r, width, 100));
        ShowWindow(bar, SW_SHOWNOACTIVATE);
        configure(true);
        if !transparency_enabled() {
            // The application must respect this setting. Separately exercise
            // an isolated compositor window, without altering the user's registry.
            assert!(!active(), "transparency is off, expected alpha-only fallback");
            eprintln!("Transparency disabled: fallback verified. Probing DWM on the test surface only.");
            SURFACE.set(create_surface());
        }
        assert!(active() && place_behind(bar, 120, 150 + pad, width, height));
        assert_eq!(GetWindow(bar, GW_HWNDNEXT), SURFACE.get());
        let draw = |left, right| {
            let dc = GetDC(bg);
            for (x, color) in [(0, left), (mid, right)] {
                let brush = CreateSolidBrush(color);
                FillRect(dc, &RECT { left: x, top: 0, right: x + mid, bottom: 100 }, brush);
                DeleteObject(brush as _);
            }
            // Single-pixel contrast markers inside the old bounding box but
            // outside the pill. A leaking DWM blur smears them into the fill.
            let a = height / 6;
            let b = width - 1 - a;
            let corners = [(a, pad + 2), (b, pad + 2), (a, 97 - pad), (b, 97 - pad)];
            for (x, y) in corners {
                SetPixel(dc, x, y, 0x00112233);
            }
            // A sharp black pixel on either cap must be blurred into its
            // surroundings, not merely covered by the translucent foreground.
            for x in [6, width - 7] {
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
                if GetPixel(screen, 200, 154) == left {
                    break;
                }
            }
            assert_eq!(GetPixel(screen, 200, 154), left);
            // Read every strip from one frame so a delayed cap cannot
            // borrow a passing result from the next frame.
            let rows = bands((120, 150 + pad, width, height));
            let shot = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, width, 100);
            let prev = SelectObject(shot, bitmap as _);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
            let ready = loop {
                DwmFlush();
                assert_ne!(BitBlt(shot, 0, 0, width, 100, screen, 120, 150, SRCCOPY | CAPTUREBLT), 0);
                if rows.iter().all(|&(_, y, _, h)| {
                    [mid - 40, mid + 40].iter().all(|&x| {
                        let c = GetPixel(shot, x, y - 150 + h / 2);
                        c != CLR_INVALID && ((c >> 8 & 255) > 160) == (left == 0x00ff00)
                    })
                }) {
                    break true;
                }
                if std::time::Instant::now() >= deadline {
                    break false;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            };
            let pixels = [mid - 40, mid - 1, mid + 40].map(|x| GetPixel(shot, x, 50));
            let markers = corners.map(|(x, y)| GetPixel(shot, x, y));
            let edges = [6, width - 7].map(|x| GetPixel(shot, x, 50));
            if !ready {
                for &(_, y, _, h) in &rows {
                    let colors = [mid - 40, mid + 40].map(|x| GetPixel(shot, x, y - 150 + h / 2));
                    eprintln!("strip y={y} h={h} got={colors:06x?} left={left:06x} right={right:06x}");
                }
            }
            SelectObject(shot, prev);
            DeleteObject(bitmap as _);
            DeleteDC(shot);
            ReleaseDC(null_mut(), screen);
            assert!(ready, "stale strip on {width}x{height}, {pixels:06x?}");
            for (edge, sample) in edges.into_iter().zip([pixels[0], pixels[2]]) {
                for shift in [0, 8, 16] {
                    assert!(
                        ((edge >> shift) & 255u32).abs_diff((sample >> shift) & 255u32) < 55,
                        "wrong cap color on {width}x{height}: {edges:06x?} vs {pixels:06x?}"
                    );
                }
            }
            assert!(
                edges.iter().all(|&c| (c & 255).max((c >> 8) & 255).max((c >> 16) & 255) > 145),
                "unblurred edges: {edges:06x?}"
            );
            assert_eq!(markers, [0x00112233; 4], "native glass extends beyond the four rounded corners");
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
        if width >= 1200 && std::env::var_os("WINRUST_GLASS_TIMING").is_some() {
            let bg_dc = GetDC(bg);
            for blur in [true, false, false, true] {
                configure(blur);
                if blur {
                    assert!(place_behind(bar, 120, 150 + pad, width, height));
                }
                let mut times = Vec::new();
                for i in 0..100 {
                    let start = std::time::Instant::now();
                    let brush = CreateSolidBrush(0x888888 + (i % 16) * 0x010101);
                    FillRect(bg_dc, &RECT { left: 0, top: 0, right: width, bottom: 100 }, brush);
                    DeleteObject(brush as _);
                    GdiFlush();
                    assert_eq!(DwmFlush(), 0);
                    if i >= 10 {
                        times.push(start.elapsed().as_micros());
                    }
                }
                times.sort_unstable();
                eprintln!(
                    "blur={blur} surfaces={} p50={}us p95={}us >20ms={}/90",
                    if blur { bands((120, 150 + pad, width, height)).len() } else { 0 },
                    times[45],
                    times[85],
                    times.iter().filter(|&&t| t > 20000).count()
                );
            }
            ReleaseDC(bg, bg_dc);
        }
        // Exercise the fast paths (position only, size only, both, no
        // change), then hide and reshow. Verify every strip, including caps.
        let check_bounds = |rect: (i32, i32, i32, i32)| {
            let (x, y, w, h) = rect;
            assert!(place_behind(bar, x, y, w, h));
            let expected = bands(rect);
            CAPS.with_borrow(|caps| {
                let mut previous = bar;
                for (i, surface) in std::iter::once(SURFACE.get()).chain(caps.iter().copied()).enumerate() {
                    if let Some(&(left, top, width, height)) = expected.get(i) {
                        assert_ne!(IsWindowVisible(surface), 0);
                        assert_eq!(GetWindow(previous, GW_HWNDNEXT), surface);
                        let mut actual = zeroed();
                        assert_ne!(GetWindowRect(surface, &mut actual), 0);
                        assert_eq!(
                            (actual.left, actual.top, actual.right, actual.bottom),
                            (left, top, left + width, top + height)
                        );
                        previous = surface;
                    } else {
                        assert_eq!(IsWindowVisible(surface), 0);
                    }
                }
                assert!(caps.len() + 1 >= expected.len());
            });
        };
        for rect in [
            (120, 150 + pad, width, height),
            (120, 150 + pad, width - 24, height),
            (130, 152 + pad, width - 24, height),
            (120, 150 + pad, width, height),
            (125, 163, 300, 70),
            (125, 163, 300, 70),
        ] {
            check_bounds(rect);
        }
        hide();
        assert_eq!(IsWindowVisible(SURFACE.get()), 0);
        CAPS.with_borrow(|caps| assert!(caps.iter().all(|&hw| IsWindowVisible(hw) == 0)));
        check_bounds((125, 163, 300, 70));
        check_bounds((120, 150 + pad, width, height));
        hide();
        configure(false);
        assert!(!active());
        SelectObject(dc, old);
        DeleteObject(bmp as _);
        DeleteDC(dc);
        DestroyWindow(bar);
        DestroyWindow(bg);
    }
}

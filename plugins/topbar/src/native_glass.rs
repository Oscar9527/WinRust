//! One clipped composition target under the foreground Dock. Older Windows
//! 10 builds retain the original fixed acrylic surfaces.
mod changes;
mod host;
use super::*;
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};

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
    data: *mut std::ffi::c_void,
    size: usize,
}

type SetComposition = unsafe extern "system" fn(HWND, *const Attribute) -> i32;
thread_local! {
    static CHANGES: RefCell<changes::Changes> = RefCell::new(changes::Changes::default());
    static QUEUED: Cell<bool> = const { Cell::new(false) };
    static HOST: RefCell<Option<host::Backdrop>> = const { RefCell::new(None) };
    static MASK: RefCell<(i32,Vec<Rect>)> = const { RefCell::new((0,Vec::new())) };
    static MATERIAL: Cell<u32> = const { Cell::new(0) };
    static SURFACE: Cell<HWND> = const { Cell::new(null_mut()) };
    static CAPS: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
    static LAST: Cell<Option<(i32, i32, i32, i32)>> = const { Cell::new(None) };
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum Failure {
    HighContrast,
    RemoteSession,
    Compositor,
}

thread_local! {
    static FAILURE: Cell<Option<(Failure, std::time::Instant)>> = const { Cell::new(None) };
}

pub(super) fn failure() -> Option<Failure> {
    FAILURE.get().map(|(reason, _)| reason)
}

// Select the renderer from Dock settings only. Auto also accounts for the
// cost of live acrylic on Windows 10. Shell personalization is unrelated.
fn prefers_dwm(build: u32, mode: u32) -> bool {
    match mode {
        1 => true,
        2 => false,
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

// The foreground path and the compositor use the same corner centers.
// Only the old segmented renderer needs a full semicircle at each end.
pub(super) fn corner_radius(height: f32) -> f32 {
    // Quarter-pixel radii keep the short cached tile bit-identical to a
    // full-width calculation even on 4K displays.
    (height * 0.27 * 4.0).round().max(4.0) * 0.25
}

pub(super) fn active() -> bool {
    !SURFACE.get().is_null()
}

pub(super) unsafe fn reset() {
    FAILURE.set(None);
    let hw = SURFACE.replace(null_mut());
    QUEUED.set(false);
    CHANGES.set(changes::Changes::default());
    drop(HOST.take());
    LAST.set(None);
    MATERIAL.set(0);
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

pub(super) unsafe fn window_event(w: HWND, event: u32) {
    if using_host() && LAST.get().is_some()
        && CHANGES.with(|state| state.try_borrow_mut().is_ok_and(|mut s| s.event(w, event))) {
        scene_changed();
    }
}

// A single outstanding timer bounds the cost of moving/resizing a window.
// Never restart it on each event: a long drag must continue to update.
unsafe fn scene_changed() {
    let hw = SURFACE.get();
    if !hw.is_null() && LAST.get().is_some() && !QUEUED.get() && using_host() {
        QUEUED.set(SetTimer(hw, 1, 32, None) != 0);
    }
}

unsafe extern "system" fn location_change(
    _: windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK, _: u32, w: HWND,
    object: i32, child: i32, _: u32, _: u32,
) {
    // Ignore caret movement, controls, hidden windows and the Dock itself.
    if object == 0 && child == 0 {
        window_event(w, EVENT_OBJECT_LOCATIONCHANGE);
    }
}

unsafe fn update_scene(bar: HWND, rect: Rect, resize: bool) -> bool {
    // A multi-window visual created on a hidden 1x1 HWND can stay empty
    // even after the compositor reports a successful update.
    let first = HOST.with_borrow(Option::is_none);
    if first {
        let Ok(host) = host::Backdrop::new(SURFACE.get()) else {
            click_status::event("glass-setup-failed");
            return false;
        };
        HOST.replace(Some(host));
    }
    let layout = LAST.get() != Some(rect);
    let ok = HOST.with_borrow_mut(|slot| slot.as_mut().is_some_and(|host| {
        if resize && host.resize(rect.2, rect.3).is_err() { return false; }
        let shared = host.shared_fallback();
        if host.update(bar, rect, layout).is_err() { return false; }
        if first || shared != host.shared_fallback() {
            click_status::event(if host.shared_fallback() { "glass-shared-fallback" } else { "glass-window-layers" });
        }
        true
    }));
    if !ok {
        click_status::event("glass-update-failed");
    }
    ok
}

unsafe extern "system" fn backdrop_proc(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER if wp == 1 && hw == SURFACE.get() => {
            KillTimer(hw, 1);
            QUEUED.set(false);
            let bar = BAR.load(Relaxed) as HWND;
            if !bar.is_null() && let Some(rect) = LAST.get() && !update_scene(bar, rect, false) {
                fallback(Failure::Compositor);
                InvalidateRect(bar, null(), 0);
            }
            0
        }
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_ERASEBKGND => 1,
        _ => DefWindowProcW(hw, msg, wp, lp),
    }
}

// These restrictions can change independently of Dock preferences. In
// particular, system transparency and high contrast are separate settings.
unsafe fn restriction() -> Option<Failure> {
    let mut hc = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    let enabled = SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, (&mut hc as *mut HIGHCONTRASTW).cast(), 0) != 0
        && hc.dwFlags & HCF_HIGHCONTRASTON != 0;
    if enabled { Some(Failure::HighContrast) }
    else { (GetSystemMetrics(SM_REMOTESESSION) != 0).then_some(Failure::RemoteSession) }
}

unsafe fn fallback(reason: Failure) {
    let changed = failure() != Some(reason);
    if active() {
        reset();
    }
    FAILURE.set(Some((reason, std::time::Instant::now())));
    if changed {
        settings::glass_status_changed();
    }
}

pub(super) unsafe fn configure() {
    let previous = (active(), failure());
    let mode = if dock() { opt(Opt::BlurMode) } else { 2 };
    configure_mode(windows_build(), mode);
    // Transitions into a fallback are reported by fallback() as they may
    // also occur later, while positioning the end caps.
    if failure().is_none() && previous != (active(), None) {
        settings::glass_status_changed();
    }
}

unsafe fn configure_mode(build: u32, mode: u32) {
    let reason = restriction();
    if reason == Some(Failure::HighContrast) {
        return fallback(Failure::HighContrast);
    }
    if !prefers_dwm(build, mode) {
        if active() || failure().is_some() {
            reset();
        }
        return;
    }
    if let Some(reason) = reason {
        return fallback(reason);
    }
    if !active() {
        // Version fixtures in policy tests must not change what APIs the
        // machine actually supports.
        let surface = if windows_build() >= 19041 { create_window() } else { create_surface() };
        if surface.is_null() {
            return fallback(Failure::Compositor);
        }
        SURFACE.set(surface);
        FAILURE.set(None);
    }
}

// Switching materials never changes the Dock's bounds, appbar registration
// or monitor subscriptions. Redraw just the bar if the material changed.
pub(super) unsafe fn refresh(bar: HWND) {
    if bar.is_null() {
        return;
    }
    let previous = (active(), failure());
    configure();
    if previous != (active(), failure()) {
        InvalidateRect(bar, null(), 0);
    }
}

// Personalization changes can arrive in bursts. Only a change of session
// or accessibility restrictions warrants rebuilding the material. An unrelated
// message must never restart a failed compositor request or reset its backoff.
pub(super) unsafe fn settings_changed(bar: HWND) {
    if !dock() { return; }
    let previous = failure().filter(|f| *f != Failure::Compositor);
    let next = restriction().filter(|f| *f == Failure::HighContrast
        || prefers_dwm(windows_build(), opt(Opt::BlurMode)));
    if previous != next {
        refresh(bar);
    }
}

// Use the existing status tick only after a failure. A temporarily busy DWM,
// remote disconnect or graphics reset must not require restarting the Dock.
pub(super) unsafe fn retry_if_needed(bar: HWND) {
    if FAILURE.get().is_some_and(|(_, since)| since.elapsed().as_secs() >= 15) {
        refresh(bar);
    }
}

unsafe fn create_window() -> HWND {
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
    CreateWindowExW(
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
    )
}

pub(super) fn using_host() -> bool {
    active() && MATERIAL.get() == 0
}

unsafe fn set_composition() -> Option<SetComposition> {
    // Resolve this optional export once. User32 stays loaded for the UI lifetime.
    static SET: std::sync::OnceLock<Option<SetComposition>> = std::sync::OnceLock::new();
    *SET.get_or_init(|| {
        let proc = GetProcAddress(
            GetModuleHandleW(wide("user32.dll").as_ptr()),
            c"SetWindowCompositionAttribute".as_ptr().cast(),
        )?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, SetComposition>(proc))
    })
}

unsafe fn create_surface() -> HWND {
    let Some(set) = set_composition() else { return null_mut() };
    let hw = create_window();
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
        // Avoid mixing two different blur kernels in one capsule.
        if MATERIAL.get() != 0 && MATERIAL.get() != policy.state {
            continue;
        }
        let attr = Attribute { id: 19, data: (&mut policy as *mut Accent).cast(), size: size_of::<Accent>() };
        if set(hw, &attr) != 0 {
            MATERIAL.set(policy.state);
            return hw;
        }
    }
    DestroyWindow(hw);
    null_mut()
}

// Some compositors blur the entire bounding rectangle even after SetWindowRgn.
// Cache a circular template and stretch it along the long axis of the Dock.
type Rect = (i32, i32, i32, i32);

fn bands((x, y, w, h): Rect) -> Vec<Rect> {
    let r = h as f64 / 2.0;
    // Extend each strip until its next uncovered pixel would sit inside
    // the clear part of the capsule. Keep any approximation in the soft rim.
    let inner = (r - (h as f64 / 32.0).max(3.0)).max(0.0).powi(2);
    let mut out = Vec::with_capacity(17);
    let mut top = 1;
    let center = ((r - (r * r - (r - 1.5).powi(2)).sqrt() - 0.5).ceil() as i32).max(1);
    while top < center {
        let reach = (r * r - (r - top as f64 - 0.5).powi(2)).sqrt();
        let inset = ((r - reach - 0.5).ceil() as i32).max(1);
        if inset == 1 {
            break;
        }
        let mut bottom = top + 1;
        let dx2 = (r - inset as f64 + 0.5).powi(2);
        while bottom < center && (r - bottom as f64 - 0.5).powi(2) + dx2 >= inner {
            bottom += 1;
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

// Keep the acrylic blur continuous across the full height of the Dock.
// Only the middle stretches when apps are added. Legacy blur sometimes leaves stale
// colours on very narrow windows, so keep full-width rows for that API.
fn project((l, t, width, height): Rect, (x, y, w, h): Rect, columns: bool) -> Rect {
    if !columns {
        return (x + l, y + t, width + w - h, height);
    }
    let extra = w - h;
    if t >= h / 2 {
        (x + t + extra, y + l, height, width)
    } else if t + height > h / 2 {
        (x + t, y + l, height + extra, width)
    } else {
        (x + t, y + l, height, width)
    }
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
    if using_host() {
        let resized = last.is_none_or(|old| (old.2, old.3) != (w, h));
        let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW;
        if !resized {
            flags |= SWP_NOSIZE;
        }
        if ordered {
            flags |= SWP_NOZORDER;
        }
        // A topmost popup can change our neighbours without changing the
        // sampled strip. Correct stacking without re-submitting the scene.
        let moved = last != Some(rect);
        if !moved { flags |= SWP_NOMOVE; }
        if IsWindowVisible(hw) != 0 { flags &= !SWP_SHOWWINDOW; }
        if SetWindowPos(hw, bar, x, y, w, h, flags) == 0 || (moved && !update_scene(bar, rect, resized)) {
            fallback(Failure::Compositor);
            return false;
        }
        LAST.set(Some(rect));
        return true;
    }
    // Hover animations leave the backplate stationary. App count and monitor
    // changes can still alter its width without invalidating the end caps.
    let layout = MASK.with_borrow_mut(|m| {
        if m.0 != h || m.1.is_empty() {
            *m = (h, bands((0, 0, h, h)));
        }
        std::mem::take(&mut m.1)
    });
    let same_height = last.is_some_and(|r| r.3 == h);
    let update_only = ordered && same_height;
    let columns = MATERIAL.get() == 4;
    let mut caps = CAPS.take();
    while caps.len() + 1 < layout.len() {
        let cap = create_surface();
        if cap.is_null() {
            CAPS.set(caps);
            fallback(Failure::Compositor);
            return false;
        }
        caps.push(cap);
    }
    for &extra in &caps[layout.len() - 1..] {
        ShowWindow(extra, SW_HIDE);
    }
    let mut batch = BeginDeferWindowPos(layout.len() as i32);
    let mut prev = bar;
    for (surface, part) in std::iter::once(hw).chain(caps.iter().copied()).zip(layout.iter().copied()) {
        if batch.is_null() {
            break;
        }
        let (px, py, width, height) = project(part, rect, columns);
        let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        if update_only && let Some(old) = last {
            flags |= SWP_NOZORDER;
            let (ox, oy, ow, oh) = project(part, old, columns);
            if (ox, oy) == (px, py) {
                flags |= SWP_NOMOVE;
            }
            if (ow, oh) == (width, height) {
                flags |= SWP_NOSIZE;
            }
            if flags & SWP_NOMOVE != 0 && flags & SWP_NOSIZE != 0 {
                continue;
            }
        } else {
            flags |= SWP_SHOWWINDOW;
        }
        batch = DeferWindowPos(batch, surface, prev, px, py, width, height, flags);
        prev = surface;
    }
    MASK.set((h, layout));
    CAPS.set(caps);
    if batch.is_null() || EndDeferWindowPos(batch) == 0 {
        fallback(Failure::Compositor);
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
    fn blur_choice_is_independent_of_shell_personalization() {
        for (build, auto) in [(0, false), (19045, false), (21999, false), (22000, true), (26100, true)] {
            assert_eq!(prefers_dwm(build, 0), auto);
            assert!(prefers_dwm(build, 1));
            assert!(!prefers_dwm(build, 2));
            assert_eq!(prefers_dwm(build, 999), auto);
        }
    }

    unsafe fn pump_composition() {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        DwmFlush();
    }

    fn placed(rect: Rect) -> Vec<Rect> {
        if using_host() {
            return vec![rect];
        }
        let h = rect.3;
        bands((0, 0, h, h)).into_iter().map(|part| project(part, rect, MATERIAL.get() == 4)).collect()
    }

    #[test]
    fn wider_docks_keep_the_same_end_caps_and_only_extend_the_middle() {
        for h in 4..=256 {
            let template = bands((0, 0, h, h));
            for w in [h, h + 1, h * 11, 3840] {
                let rect = (-130, 410, w, h);
                let old: Vec<_> = template.iter().map(|&p| project(p, rect, false)).collect();
                assert_eq!(old, bands(rect));
                let mut cols: Vec<_> = template.iter().map(|&p| project(p, rect, true)).collect();
                for (index, &part) in template.iter().enumerate() {
                    let (x, y, width, height) = cols[index];
                    let new = project(part, (-145, 410, w + 30, h), true);
                    assert_eq!((new.1, new.2, new.3), (y, width + if index == 0 { 30 } else { 0 }, height));
                    for px in [x, x + width - 1] {
                        for py in [y, y + height - 1] {
                            let d = sdf_capsule(px as f32 + 0.5, py as f32 + 0.5, -130., 410., w as f32, h as f32).0;
                            assert!(d <= 0.001, "h={h}, w={w}, d={d}");
                        }
                    }
                }
                cols.sort_unstable();
                let mut next = -129;
                for (x, y, width, height) in cols {
                    assert_eq!(x, next);
                    assert!(width > 0 && height > 0 && y > 410 && y + height < 410 + h);
                    next += width;
                }
                assert_eq!(next, -131 + w);
            }
        }
    }

    #[test]
    fn unblurred_pixels_stay_inside_the_soft_rim_at_every_scale() {
        for h in 4..=256 {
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

    // A solid brush looks smooth but fails the black/white change.
    // An alpha-only layer passes that check but preserves the fine stripes.
    unsafe fn check_stripe_contrast(bg: HWND, bar: HWND, w: i32, h: i32) {
        let y = GetSystemMetrics(SM_CYSCREEN) - 50 - h / 2 - 2;
        let flags = SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER;
        assert_ne!(SetWindowPos(bar, null_mut(), 120, y, 0, 0, flags), 0);
        assert_ne!(SetWindowPos(bg, null_mut(), 120, y, 0, 0, flags), 0);
        assert!(place_behind(bar, 120, y + (100 - h) / 2, w, h));
        let prev = BAR.swap(bar as isize, Relaxed);
        let source = || HOST.with_borrow(|host| host.as_ref().and_then(|h| h.layer(bg)));
        let initial = source().expect("test pattern must use a live per-window visual");
        // Dispatch the callbacks directly, as our test windows are in this
        // process and the production hook skips the Dock's own HWNDs.
        let other = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, wide("STATIC").as_ptr(), null(),
            WS_POPUP, 30, 40, 160, 32, null_mut(), null_mut(), GetModuleHandleW(null()), null(),
        );
        assert!(!other.is_null());
        ShowWindow(other, SW_SHOWNOACTIVATE);
        for _ in 0..24 {
            window_event(other, EVENT_OBJECT_SHOW);
            window_event(other, EVENT_OBJECT_LOCATIONCHANGE);
            window_event(other, EVENT_OBJECT_HIDE);
            window_event(bg, EVENT_OBJECT_LOCATIONCHANGE);
            window_event(bg, EVENT_OBJECT_NAMECHANGE);
        }
        DestroyWindow(other);
        assert!(!QUEUED.get(), "unrelated popup or unchanged placement queued an update");
        assert_ne!(SetWindowPos(bg, null_mut(), 121, y, 0, 0, flags), 0);
        window_event(bg, EVENT_OBJECT_LOCATIONCHANGE);
        assert!(QUEUED.get(), "a real move under the Dock must refresh the scene");
        assert!(update_scene(bar, LAST.get().unwrap(), false));
        assert_eq!(source(), Some(initial), "moving the source should retain its thumbnail");
        assert_ne!(SetWindowPos(bg, null_mut(), 120, y, 0, 0, flags), 0);
        window_event(bg, EVENT_OBJECT_LOCATIONCHANGE);
        for _ in 0..20 { scene_changed(); }
        assert!(QUEUED.get());
        let mut samples = [0; 4];
        for (i, sample) in samples.iter_mut().enumerate() {
            let dc = GetDC(bg);
            let step = if i < 2 { w } else { 4 };
            for x in (0..w).step_by(step as usize) {
                let shade = if (x / step + i as i32) % 2 == 0 { 0 } else { 0xffffff };
                let brush = CreateSolidBrush(shade);
                FillRect(dc, &RECT {left: x, top: 0, right: x + step, bottom: 100}, brush);
                DeleteObject(brush);
            }
            GdiFlush();
            ReleaseDC(bg, dc);
            for _ in 0..8 { pump_composition(); }
            let screen = GetDC(null_mut());
            *sample = (GetPixel(screen, 120 + w / 2, y + 50) & 255) as i32;
            ReleaseDC(null_mut(), screen);
        }
        BAR.store(prev, Relaxed);
        assert!(!QUEUED.get());
        assert!(samples[1] - samples[0] > 115, "opaque or stale background: {samples:?}");
        let mid = (samples[1] + samples[0]) / 2;
        assert!(samples[2..].iter().all(|v| (v - mid).abs() < 12), "sharp stripes: {samples:?}");
        assert_ne!(SetWindowPos(bg, null_mut(), 120, 150, 0, 0, flags), 0);
        assert_ne!(SetWindowPos(bar, null_mut(), 120, 150, 0, 0, flags), 0);
        assert!(place_behind(bar, 120, 150 + (100 - h) / 2, w, h));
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
        UpdateWindow(bg);
        let (dc, bmp, old, bits) = create_pargb_dib(null_mut(), width, 100).unwrap();
        let foreground = std::slice::from_raw_parts_mut(bits, width as usize * 100);
        let radius = if windows_build() >= 19041 { corner_radius(height as f32) } else { height as f32 * 0.5 };
        for (i, pixel) in foreground.iter_mut().enumerate() {
            let (x, y) = ((i % width as usize) as f32 + 0.5, (i / width as usize) as f32 + 0.5);
            *pixel =
                if sdf_rounded_rect(x, y, 0.0, pad as f32, width as f32, height as f32, radius).0 <= 0.0 {
                    0x605a_5b5e
                } else { 0 };
        }
        let r = RECT { left: 120, top: 150, right: 120 + width, bottom: 250 };
        assert!(commit_pargb_frame(bar, dc, r, width, 100));
        ShowWindow(bar, SW_SHOWNOACTIVATE);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let build = windows_build();
        configure_mode(build, 0);
        assert_eq!(active(), build >= 22000);
        // Exercise both automatic policies against this desktop's actual
        // compositor. These build inputs only affect the mode decision.
        configure_mode(19045, 0);
        assert!(!active());
        configure_mode(22000, 0);
        assert_eq!(failure(), None);
        assert!(active() && place_behind(bar, 120, 150 + pad, width, height));
        assert_eq!(using_host(), build >= 19041);
        let main_surface = SURFACE.get();
        let caps = CAPS.with_borrow(|v| v.clone());
        for (os, mode) in [(build, 1), (26100, 0), (22000, 0), (build, 1)] {
            configure_mode(os, mode);
            settings_changed(bar);
            assert!(place_behind(bar, 120, 150 + pad, width, height));
            assert_eq!(SURFACE.get(), main_surface);
            CAPS.with_borrow(|v| assert_eq!(v, &caps));
            assert_eq!(GetWindow(bar, GW_HWNDNEXT), main_surface);
        }
        eprintln!("Live blur, build={build}, surfaces={}", caps.len() + 1);
        let draw = |left, right| {
            let dc = GetDC(bg);
            for (x, color) in [(0, left), (mid, right)] {
                let brush = CreateSolidBrush(color);
                FillRect(dc, &RECT { left: x, top: 0, right: x + mid, bottom: 100 }, brush);
                DeleteObject(brush as _);
            }
            // Single-pixel contrast markers inside the old bounding box but
            // outside the pill. A leaking DWM blur smears them into the fill.
            let a = if using_host() { height / 20 } else { height / 6 };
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
                pump_composition();
                if GetPixel(screen, 200, 154) == left {
                    break;
                }
            }
            assert_eq!(GetPixel(screen, 200, 154), left);
            // Read every strip from one frame so a delayed cap cannot
            // borrow a passing result from the next frame.
            let rows = placed((120, 150 + pad, width, height));
            let shot = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, width, 100);
            let prev = SelectObject(shot, bitmap as _);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
            let ready = loop {
                pump_composition();
                assert_ne!(BitBlt(shot, 0, 0, width, 100, screen, 120, 150, SRCCOPY | CAPTUREBLT), 0);
                let filtered = !using_host() || {
                    let middle = GetPixel(shot, mid - 1, 50);
                    let a = GetPixel(shot, mid - 40, 50) & 255;
                    let b = GetPixel(shot, mid + 40, 50) & 255;
                    (middle & 255) > a.min(b) + 12 && (middle & 255) + 12 < a.max(b)
                };
                if filtered && rows.iter().all(|&(x, y, w, h)| {
                    let sample_x = x - 120 + w / 2;
                    let xs = if w > width / 2 { [mid - 40, mid + 40] } else { [sample_x; 2] };
                    xs.iter().all(|&px| {
                        let c = GetPixel(shot, px, y - 150 + h / 2);
                        let target = if px < mid { left } else { right };
                        c != CLR_INVALID
                            && [0, 8, 16]
                                .iter()
                                .all(|&shift| (((c >> shift) & 255u32) > 160) == (((target >> shift) & 255u32) > 0))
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
                for &(x, y, w, h) in &rows {
                    let color = GetPixel(shot, x - 120 + w / 2, y - 150 + h / 2);
                    eprintln!("surface x={x} y={y} w={w} h={h} got={color:06x} left={left:06x} right={right:06x}");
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
        // No capture thread or foreground repaint between background changes.
        for _ in 0..3 {
            let a = draw(0x0000ff, 0xff0000);
            let b = draw(0x00ff00, 0xffffff);
            eprintln!("red/blue={a:06x?}, green/white={b:06x?}");
            let red = |c: u32| (c & 255) as i32;
            let green = |c: u32| ((c >> 8) & 255) as i32;
            assert!(red(a[0]) > red(a[1]) + 12 && red(a[1]) > red(a[2]) + 12);
            assert!(green(b[1]) > green(a[1]) + 50);
        }
        if using_host() {
            check_stripe_contrast(bg, bar, width, height);
        }
        if width >= 1200 && std::env::var_os("WINRUST_GLASS_TIMING").is_some() {
            let bg_dc = GetDC(bg);
            for blur in [true, false, false, true] {
                configure_mode(build, if blur { 1 } else { 2 });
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
                    if blur { placed((120, 150 + pad, width, height)).len() } else { 0 },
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
            let expected = placed(rect);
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
        configure_mode(build, 2);
        assert!(!active());
        // Simulate a failed request and a burst of unrelated WM_SETTINGCHANGE.
        fallback(Failure::Compositor);
        let pending = FAILURE.get().unwrap();
        for _ in 0..12 {
            settings_changed(bar);
            retry_if_needed(bar);
        }
        assert_eq!(FAILURE.get(), Some(pending));
        assert!(!active());
        configure_mode(build, 2);
        assert_eq!(failure(), None);
        SelectObject(dc, old);
        DeleteObject(bmp as _);
        DeleteDC(dc);
        DestroyWindow(bar);
        DestroyWindow(bg);
    }
}

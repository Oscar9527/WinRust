//! Only the strip beneath the Dock is filtered. DWM supplies the live
//! visuals; their pixels never pass through the Dock process.
use super::{Attribute, HWND, Rect, set_composition, windows_build};
use std::{
    ffi::c_void,
    ptr::{null, null_mut},
};
use windows::{
    Win32::{
        Foundation::E_FAIL,
        Graphics::{
            Direct2D::Common::{D2D_RECT_F, D2D1_BORDER_MODE_HARD},
            DirectComposition::*,
        },
    },
    core::{Error, HRESULT, Interface, Result},
};
use windows_sys::Win32::{
    Foundation::{RECT, SIZE},
    Graphics::{Dwm::*, Gdi::*},
    System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::*,
    },
};

// DWM's optional shared-visual entry points are not part of the stable SDK.
// Resolve them at runtime and fail closed to the ordinary alpha layer.
// The multi-window update gained a flags parameter on Windows 11.
type Proc = unsafe extern "system" fn() -> isize;
type Create = unsafe extern "system" fn(HWND, *mut c_void, *mut *mut c_void, *mut isize) -> HRESULT;
type CreateDesktop = unsafe extern "system" fn(
    HWND,
    HWND,
    u32,
    *const DWM_THUMBNAIL_PROPERTIES,
    *mut c_void,
    *mut *mut c_void,
    *mut isize,
) -> HRESULT;
type Update10 = unsafe extern "system" fn(
    isize,
    *const HWND,
    u32,
    *const HWND,
    u32,
    *mut RECT,
    *mut SIZE,
) -> HRESULT;
type Update11 = unsafe extern "system" fn(
    isize,
    *const HWND,
    u32,
    *const HWND,
    u32,
    *mut RECT,
    *mut SIZE,
    u32,
) -> HRESULT;

#[derive(Default)]
struct Thumbnail(isize);
impl Drop for Thumbnail {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                DwmUnregisterThumbnail(self.0);
            }
        }
    }
}

fn unavailable() -> Error {
    Error::from_hresult(E_FAIL)
}

unsafe fn visual(raw: *mut c_void) -> Result<IDCompositionVisual> {
    if raw.is_null() {
        return Err(unavailable());
    }
    Ok(IDCompositionVisual::from_raw(raw))
}

pub(super) struct Backdrop {
    hook: HWINEVENTHOOK,
    world: Thumbnail,
    _wallpaper: Option<Thumbnail>,
    _target: IDCompositionTarget,
    device: IDCompositionDesktopDevice,
    rounded: IDCompositionRectangleClip,
    blur: IDCompositionGaussianBlurEffect,
    region: IDCompositionVisual2,
    scene: IDCompositionVisual2,
    wallpaper: Option<IDCompositionVisual>,
    shell: HWND,
    window: HWND,
    update: Proc,
}

impl Drop for Backdrop {
    fn drop(&mut self) {
        unsafe {
            UnhookWinEvent(self.hook);
        }
    }
}

// Soften fine detail without losing the broad colors beneath the Dock.
fn sigma(height: i32) -> f32 { (height as f32 / 15.).clamp(3.8, 7.) }

fn strip((x, y, w, h): Rect, m: RECT) -> RECT {
    let pad = (3. * sigma(h)).ceil() as i32;
    RECT {
        left: (x - pad).max(m.left),
        top: (y - pad).max(m.top),
        right: (x + w + pad).min(m.right),
        bottom: (y + h + pad).min(m.bottom),
    }
}

impl Backdrop {
    pub(super) unsafe fn new(window: HWND) -> Result<Self> {
        let lib = GetModuleHandleW(windows_sys::core::w!("dwmapi.dll"));
        if lib.is_null() {
            return Err(unavailable());
        }
        let ordinal = |n: usize| GetProcAddress(lib, n as _).ok_or_else(unavailable);
        let create = std::mem::transmute::<Proc, Create>(ordinal(163)?);
        let update = ordinal(164)?;
        // DWM requires the material's own HWND to opt out of live preview.
        // This affects only the empty backing HWND, not the foreground Dock.
        const WCA_EXCLUDED_FROM_LIVEPREVIEW: u32 = 13;
        let mut enabled = 1i32;
        let arg = Attribute {
            id: WCA_EXCLUDED_FROM_LIVEPREVIEW,
            data: (&mut enabled as *mut i32).cast(),
            size: size_of::<i32>(),
        };
        if set_composition().ok_or_else(unavailable)?(window, &arg) == 0 {
            return Err(unavailable());
        }

        let device: IDCompositionDesktopDevice = DCompositionCreateDevice3(None)?;
        let effects: IDCompositionDevice3 = device.cast()?;
        let target = device.CreateTargetForHwnd(windows::Win32::Foundation::HWND(window), false)?;
        let root = device.CreateVisual()?;
        let filter = device.CreateVisual()?;
        let region = device.CreateVisual()?;
        let rounded = device.CreateRectangleClip()?;
        let blur = effects.CreateGaussianBlurEffect()?;
        blur.SetBorderMode(D2D1_BORDER_MODE_HARD)?;
        // Bound the input before filtering. Clip the result once, so the
        // rounded ends share the same filter kernel as the middle.
        root.SetClip(&rounded)?;
        filter.SetEffect(&blur)?;
        filter.AddVisual(&region, true, None)?;
        root.AddVisual(&filter, true, None)?;
        let mut world = Thumbnail::default();
        let mut raw = null_mut();
        create(window, device.as_raw(), &mut raw, &mut world.0).ok()?;
        let view = visual(raw)?;
        let scene = device.CreateVisual()?;
        scene.AddVisual(&view, true, None)?;

        // The desktop plane can be separate from the window stack. Mirror
        // Explorer's shell window beneath it when the shell is available.
        let shell = GetShellWindow();
        let mut bounds = RECT::default();
        let (wallpaper, handle) = if !shell.is_null() && GetWindowRect(shell, &mut bounds) != 0 {
            let desktop = std::mem::transmute::<Proc, CreateDesktop>(ordinal(147)?);
            let rect = RECT {
                left: 0,
                top: 0,
                right: bounds.right - bounds.left,
                bottom: bounds.bottom - bounds.top,
            };
            const DWM_TNP_ENABLE3D: u32 = 0x04000000;
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION
                    | DWM_TNP_RECTSOURCE
                    | DWM_TNP_VISIBLE
                    | DWM_TNP_OPACITY
                    | DWM_TNP_ENABLE3D,
                rcSource: rect,
                rcDestination: rect,
                opacity: 255,
                fVisible: 1,
                ..Default::default()
            };
            let mut h = Thumbnail::default();
            let mut raw = null_mut();
            desktop(
                window,
                shell,
                2,
                &props,
                device.as_raw(),
                &mut raw,
                &mut h.0,
            )
            .ok()?;
            let v = visual(raw)?;
            region.AddVisual(&v, false, None)?;
            (Some(v), Some(h))
        } else {
            (None, None)
        };
        region.AddVisual(&scene, true, wallpaper.as_ref())?;
        target.SetRoot(&root)?;
        let hook = SetWinEventHook(
            EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_OBJECT_LOCATIONCHANGE,
            null_mut(),
            Some(super::location_change),
            0,
            0,
            WINEVENT_SKIPOWNPROCESS,
        );
        if hook.is_null() {
            return Err(unavailable());
        }
        Ok(Self {
            hook,
            world,
            _wallpaper: handle,
            _target: target,
            device,
            rounded,
            blur,
            region,
            scene,
            wallpaper,
            shell,
            window,
            update,
        })
    }

    // DWM tracks content changes itself. Its cached arrangement of windows
    // needs an explicit refresh after a move, show, hide or Z-order change.
    pub(super) unsafe fn update(&self, bar: HWND, rect: Rect, layout: bool) -> Result<RECT> {
        let (x, y, w, h) = rect;
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as _,
            ..Default::default()
        };
        let bounds = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        if GetMonitorInfoW(
            MonitorFromRect(&bounds, MONITOR_DEFAULTTONEAREST),
            &mut monitor,
        ) == 0
        {
            return Err(unavailable());
        }
        let area = strip(rect, monitor.rcMonitor);
        // Keep DWM's scene in monitor coordinates. Requesting only a
        // narrow source strip can leave the last rows stale after a new
        // window appears. The input clip below limits the Gaussian pass.
        let mut src = monitor.rcMonitor;
        let mut size = SIZE {
            cx: src.right - src.left,
            cy: src.bottom - src.top,
        };
        if size.cx <= 0 || size.cy <= 0 {
            return Err(unavailable());
        }
        let hide = [self.window, bar];
        let (id, exclude, count) = (self.world.0, hide.as_ptr(), hide.len() as u32);
        if windows_build() >= 22000 {
            let update = std::mem::transmute::<Proc, Update11>(self.update);
            update(id, null(), 0, exclude, count, &mut src, &mut size, 1).ok()?;
        } else {
            let update = std::mem::transmute::<Proc, Update10>(self.update);
            update(id, null(), 0, exclude, count, &mut src, &mut size).ok()?;
        }
        if size.cx != src.right - src.left
            || size.cy != src.bottom - src.top
            || area.left < src.left
            || area.top < src.top
            || area.right > src.right
            || area.bottom > src.bottom
        {
            return Err(unavailable());
        }
        // Content notifications do not alter the coordinate system or
        // require a new clip. Avoid resetting a live filter on every event.
        if !layout {
            self.device.Commit()?;
            return Ok(area);
        }
        self.scene.SetOffsetX2((src.left - x) as f32)?;
        self.scene.SetOffsetY2((src.top - y) as f32)?;
        if let Some(v) = &self.wallpaper {
            let mut r = RECT::default();
            if GetWindowRect(self.shell, &mut r) == 0 {
                return Err(unavailable());
            }
            v.SetOffsetX2((r.left - x) as f32)?;
            v.SetOffsetY2((r.top - y) as f32)?;
        }
        self.region.SetClip2(&D2D_RECT_F {
            left: (area.left - x) as f32,
            top: (area.top - y) as f32,
            right: (area.right - x) as f32,
            bottom: (area.bottom - y) as f32,
        })?;
        self.device.Commit()?;
        Ok(area)
    }

    pub(super) unsafe fn resize(&self, w: i32, h: i32) -> Result<()> {
        let c = &self.rounded;
        self.blur.SetStandardDeviation2(sigma(h))?;
        let r = (super::corner_radius(h as f32) - 1.).max(0.);
        c.SetLeft2(1.)?;
        c.SetRight2(w as f32 - 1.)?;
        c.SetTop2(1.)?;
        c.SetBottom2(h as f32 - 1.)?;
        c.SetTopLeftRadiusX2(r)?;
        c.SetTopLeftRadiusY2(r)?;
        c.SetTopRightRadiusX2(r)?;
        c.SetTopRightRadiusY2(r)?;
        c.SetBottomLeftRadiusX2(r)?;
        c.SetBottomLeftRadiusY2(r)?;
        c.SetBottomRightRadiusX2(r)?;
        c.SetBottomRightRadiusY2(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sampling_is_local_even_on_negative_monitors_and_at_the_lower_edge() {
        let monitor = RECT {
            left: -1920,
            top: -240,
            right: 0,
            bottom: 840,
        };
        let s = strip((-1800, 784, 1680, 56), monitor);
        assert_eq!((s.left, s.top, s.right, s.bottom), (-1812, 772, -108, 840));
        let s = strip((-1920, -240, 1920, 56), monitor);
        assert_eq!((s.left, s.top, s.right, s.bottom), (-1920, -240, 0, -172));
    }
}

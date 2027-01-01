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
type CreateSource = unsafe extern "system" fn(
    HWND,
    HWND,
    u32,
    *const DWM_THUMBNAIL_PROPERTIES,
    *mut c_void,
    *mut *mut c_void,
    *mut isize,
) -> HRESULT;
type Update10 = unsafe extern "system" fn(isize, *const HWND, u32, *const HWND, u32, *mut RECT, *mut SIZE) -> HRESULT;
type Update11 =
    unsafe extern "system" fn(isize, *const HWND, u32, *const HWND, u32, *mut RECT, *mut SIZE, u32) -> HRESULT;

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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Source {
    pub(super) window: HWND,
    pub(super) pid: u32,
    pub(super) bounds: Rect,
}
impl Source {
    fn same_surface(self, other: Self) -> bool {
        self.window == other.window
            && self.pid == other.pid
            && self.bounds.2 == other.bounds.2
            && self.bounds.3 == other.bounds.3
    }
}

#[derive(Clone)]
struct Layer {
    source: Source,
    container: IDCompositionVisual2,
    _handle: std::rc::Rc<Thumbnail>,
    offset: Option<(i32, i32)>,
}

unsafe fn thumbnail(
    create: CreateSource,
    device: &IDCompositionDesktopDevice,
    window: HWND,
    source: HWND,
    w: i32,
    h: i32,
) -> Result<(IDCompositionVisual, Thumbnail)> {
    const DWM_TNP_ENABLE3D: u32 = 0x04000000;
    let rect = RECT { left: 0, top: 0, right: w, bottom: h };
    let props = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_ENABLE3D,
        rcSource: rect,
        rcDestination: rect,
        opacity: 255,
        fVisible: 1,
        ..Default::default()
    };
    let mut handle = Thumbnail::default();
    let mut raw = null_mut();
    create(window, source, 2, &props, device.as_raw(), &mut raw, &mut handle.0).ok()?;
    Ok((visual(raw)?, handle))
}

pub(super) struct Backdrop {
    hook: HWINEVENTHOOK,
    source: CreateSource,
    layers: Vec<Layer>,
    world: Option<Thumbnail>,
    create: Option<Proc>,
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
    update: Option<Proc>,
}

impl Drop for Backdrop {
    fn drop(&mut self) {
        unsafe {
            UnhookWinEvent(self.hook);
        }
    }
}

// Soften fine detail without losing the broad colors beneath the Dock.
fn sigma(height: i32) -> f32 {
    (height as f32 / 15.).clamp(3.8, 7.)
}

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
        // The desktop-wide interface is optional and used for compatibility only.
        let create = ordinal(163).ok();
        let update = ordinal(164).ok();
        let source = std::mem::transmute::<Proc, CreateSource>(ordinal(147)?);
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
        let scene = device.CreateVisual()?;
        let shell = GetShellWindow();
        let mut bounds = RECT::default();
        let (wallpaper, handle) = if !shell.is_null() && GetWindowRect(shell, &mut bounds) != 0 {
            let (v, h) =
                thumbnail(source, &device, window, shell, bounds.right - bounds.left, bounds.bottom - bounds.top)?;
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
            source,
            layers: Vec::new(),
            world: None,
            create,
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
    pub(super) unsafe fn update(&mut self, bar: HWND, rect: Rect, layout: bool) -> Result<()> {
        let (x, y, w, h) = rect;
        let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as _, ..Default::default() };
        let bounds = RECT { left: x, top: y, right: x + w, bottom: y + h };
        if GetMonitorInfoW(MonitorFromRect(&bounds, MONITOR_DEFAULTTONEAREST), &mut monitor) == 0 {
            return Err(unavailable());
        }
        let area = strip(rect, monitor.rcMonitor);
        // Individual window visuals retain their live surfaces across text
        // edits. No desktop-wide mirror is attached in this path.
        let sources = super::CHANGES.with_borrow_mut(|state| state.snapshot(area, bar, self.window, self.shell));
        if !layout
            && self.world.is_none()
            && sources.as_ref().is_some_and(|list| list.iter().copied().eq(self.layers.iter().map(|l| l.source)))
        {
            return Ok(());
        }
        // Keep detached thumbnails alive until their replacements have
        // been submitted. Dropping them earlier can expose the wallpaper.
        let direct = sources.as_deref().ok_or_else(unavailable).and_then(|list| self.update_layers(list, x, y));
        let _retired = match direct {
            Ok(previous) => (previous, self.world.take()),
            Err(_) => {
                self.update_world(bar, area, monitor.rcMonitor, x, y)?;
                (std::mem::take(&mut self.layers), None)
            }
        };
        if !layout {
            self.device.Commit()?;
            return Ok(());
        }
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
        Ok(())
    }

    // Compatibility path for unsupported window visuals or deep stacks.
    unsafe fn update_world(&mut self, bar: HWND, area: RECT, monitor: RECT, x: i32, y: i32) -> Result<()> {
        if self.world.is_none() {
            let mut world = Thumbnail::default();
            let mut raw = null_mut();
            let create = std::mem::transmute::<Proc, Create>(self.create.ok_or_else(unavailable)?);
            create(self.window, self.device.as_raw(), &mut raw, &mut world.0).ok()?;
            let view = visual(raw)?;
            self.scene.RemoveAllVisuals()?;
            self.scene.AddVisual(&view, true, None)?;
            self.world = Some(world);
        }
        // Keep DWM's scene in monitor coordinates. Requesting only a
        // narrow source strip can leave the last rows stale after a new
        // window appears. The input clip below limits the Gaussian pass.
        let mut src = monitor;
        let mut size = SIZE { cx: src.right - src.left, cy: src.bottom - src.top };
        if size.cx <= 0 || size.cy <= 0 {
            return Err(unavailable());
        }
        let hide = [self.window, bar];
        let (id, exclude, count) = (self.world.as_ref().ok_or_else(unavailable)?.0, hide.as_ptr(), hide.len() as u32);
        let update = self.update.ok_or_else(unavailable)?;
        if windows_build() >= 22000 {
            let update = std::mem::transmute::<Proc, Update11>(update);
            update(id, null(), 0, exclude, count, &mut src, &mut size, 1).ok()?;
        } else {
            let update = std::mem::transmute::<Proc, Update10>(update);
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
        self.scene.SetOffsetX2((src.left - x) as f32)?;
        self.scene.SetOffsetY2((src.top - y) as f32)?;
        Ok(())
    }

    unsafe fn update_layers(&mut self, sources: &[Source], x: i32, y: i32) -> Result<Vec<Layer>> {
        // Bound both the number of thumbnails and the matching work for
        // deeply stacked transparent windows. Retry the local path as soon
        // as the stack becomes smaller.
        if sources.len() > 16 {
            return Err(unavailable());
        }
        let mut reorder = self.world.is_some() || self.layers.len() != sources.len();
        let mut next = Vec::with_capacity(sources.len());
        for (i, &source) in sources.iter().enumerate() {
            let (left, top, w, h) = source.bounds;
            let mut layer = if let Some((index, existing)) =
                self.layers.iter().enumerate().find(|(_, l)| l.source.same_surface(source))
            {
                reorder |= i != index;
                existing.clone()
            } else {
                reorder = true;
                let (v, handle) = thumbnail(self.source, &self.device, self.window, source.window, w, h)?;
                let container = self.device.CreateVisual()?;
                container.AddVisual(&v, true, None)?;
                Layer { source, container, _handle: std::rc::Rc::new(handle), offset: None }
            };
            let offset = (left - x, top - y);
            if layer.offset != Some(offset) {
                layer.container.SetOffsetX2(offset.0 as f32)?;
                layer.container.SetOffsetY2(offset.1 as f32)?;
                layer.offset = Some(offset);
            }
            layer.source = source;
            next.push(layer);
        }
        if reorder {
            self.scene.RemoveAllVisuals()?;
            if self.world.is_some() {
                self.scene.SetOffsetX2(0.)?;
                self.scene.SetOffsetY2(0.)?;
            }
            // With a null reference, TRUE inserts below all siblings.
            // EnumWindows supplies the frontmost surface first.
            for layer in &next {
                self.scene.AddVisual(&layer.container, true, None)?;
            }
        }
        Ok(std::mem::replace(&mut self.layers, next))
    }

    pub(super) fn shared_fallback(&self) -> bool {
        self.world.is_some()
    }

    #[cfg(test)]
    pub(super) fn layer(&self, w: HWND) -> Option<isize> {
        self.layers.iter().find(|layer| layer.source.window == w).map(|layer| layer._handle.0)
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
    fn moving_windows_reuse_a_surface_but_resizes_and_handle_reuse_do_not() {
        let s = Source { window: 42usize as HWND, pid: 1, bounds: (10, 50, 350, 400) };
        assert!(s.same_surface(Source { bounds: (0, -35, 350, 400), ..s }));
        assert!(!s.same_surface(Source { bounds: (10, 50, 351, 400), ..s }));
        assert!(!s.same_surface(Source { pid: 2, ..s }));
        assert!(!s.same_surface(Source { window: 44usize as HWND, ..s }));
    }

    #[test]
    fn sampling_is_local_even_on_negative_monitors_and_at_the_lower_edge() {
        let monitor = RECT { left: -1920, top: -240, right: 0, bottom: 840 };
        let s = strip((-1800, 784, 1680, 56), monitor);
        assert_eq!((s.left, s.top, s.right, s.bottom), (-1812, 772, -108, 840));
        let s = strip((-1920, -240, 1920, 56), monitor);
        assert_eq!((s.left, s.top, s.right, s.bottom), (-1920, -240, 0, -172));
    }
}

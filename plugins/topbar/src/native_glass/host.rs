//! One compositor visual supplies the whole Windows 11 backdrop. The foreground
//! remains a separate per-pixel layered window and owns all input.
use std::cell::RefCell;
use windows::{
    System::{DispatcherQueue, DispatcherQueueController},
    UI::Composition::{CompositionRoundedRectangleGeometry, Compositor, Desktop::DesktopWindowTarget, SpriteVisual},
    Win32::{
        Foundation::HWND,
        System::WinRT::{
            Composition::ICompositorDesktopInterop, CreateDispatcherQueueController, DQTAT_COM_STA,
            DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
        },
    },
    core::{Interface, Result},
};
use windows_numerics::Vector2;
use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute};

// A host brush can be replaced by a flat fill by the system. Retain a direct
// view of the desktop even in that case. The foreground supplies the tint.
pub(super) const HOST_ALPHA: f32 = 0.50;

thread_local! {
    // One queue per UI thread, shared across material and monitor changes.
    static QUEUE: RefCell<Option<DispatcherQueueController>> = const { RefCell::new(None) };
}

fn ensure_dispatcher() -> Result<()> {
    if DispatcherQueue::GetForCurrentThread().is_err() {
        let controller = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        QUEUE.replace(Some(controller));
    }
    Ok(())
}

pub(super) struct Backdrop {
    target: DesktopWindowTarget,
    visual: SpriteVisual,
    geometry: CompositionRoundedRectangleGeometry,
    compositor: Compositor,
}

impl Backdrop {
    pub(super) unsafe fn new(window: super::HWND) -> Result<Self> {
        let enabled = 1i32;
        unsafe {
            windows::core::HRESULT(DwmSetWindowAttribute(
                window,
                DWMWA_USE_HOSTBACKDROPBRUSH as u32,
                (&enabled as *const i32).cast(),
                size_of::<i32>() as u32,
            ))
            .ok()?;
        }
        Self::attach(window, |c, v| v.SetBrush(&c.CreateHostBackdropBrush()?))
    }

    fn attach(window: super::HWND, set_brush: impl FnOnce(&Compositor, &SpriteVisual) -> Result<()>) -> Result<Self> {
        ensure_dispatcher()?;
        let compositor = Compositor::new()?;
        let interop: ICompositorDesktopInterop = compositor.cast()?;
        let visual = compositor.CreateSpriteVisual()?;
        let geometry = compositor.CreateRoundedRectangleGeometry()?;
        let clip = compositor.CreateGeometricClipWithGeometry(&geometry)?;
        visual.SetClip(&clip)?;
        set_brush(&compositor, &visual)?;
        visual.SetOpacity(HOST_ALPHA)?;
        let target = unsafe { interop.CreateDesktopWindowTarget(HWND(window), false)? };
        target.SetRoot(&visual)?;
        Ok(Self { target, visual, geometry, compositor })
    }

    pub(super) fn resize(&self, width: i32, height: i32) -> Result<()> {
        // Inset the blur under the anti-aliased highlight. No integer region
        // cuts through the soft pixels of the foreground capsule.
        let size = Vector2 { X: width as f32, Y: height as f32 };
        let r = (size.Y - 2.0) * 0.5;
        self.geometry.SetOffset(Vector2 { X: 1.0, Y: 1.0 })?;
        self.geometry.SetSize(Vector2 { X: size.X - 2.0, Y: size.Y - 2.0 })?;
        self.geometry.SetCornerRadius(Vector2 { X: r, Y: r })?;
        self.visual.SetSize(size)
    }

    #[cfg(test)]
    pub(super) fn solid(window: super::HWND, color: windows::UI::Color) -> Result<Self> {
        Self::attach(window, |c, v| v.SetBrush(&c.CreateColorBrushWithColor(color)?))
    }
}

impl Drop for Backdrop {
    fn drop(&mut self) {
        let _ = self.target.Close();
        let _ = self.compositor.Close();
    }
}

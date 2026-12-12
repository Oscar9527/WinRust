//! Zero-copy 32bpp PARGB DIBSection + GDI+ layered rendering for RxFence and RxFenceGuide.
#![allow(unsafe_op_in_unsafe_fn)]
use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    ptr,
    sync::atomic::Ordering::Relaxed,
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT, SIZE},
    Graphics::{
        Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
            BLENDFUNCTION, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
            DeleteObject, GetDIBits, GetObjectW, HBITMAP, HDC, SelectObject,
        },
        GdiPlus::*,
    },
    UI::{
        Shell::{
            SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW,
            SHGSI_ICON, SHGSI_LARGEICON, SHGetStockIconInfo, SHSTOCKICONINFO, SIID_RECYCLER,
            SIID_RECYCLERFULL,
        },
        WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO, ULW_ALPHA, UpdateLayeredWindow},
    },
};
use winrust_common::style::{self, pal, ui_face};

use super::{model::ViewMode, rules::GuideLine};
use crate::ui::sc;

const PIXEL_FORMAT_32BPP_PARGB: i32 =
    (11 | (32 << 8) | PixelFormatAlpha | PixelFormatPAlpha | PixelFormatGDI) as i32;

pub const BTN_OPEN_FOLDER: i32 = 1;
pub const BTN_LOCK: i32 = 2;
pub const BTN_ROLL: i32 = 3;
pub const BTN_MENU: i32 = 4;
pub const BTN_VIEW: i32 = 5;

#[derive(Clone)]
pub struct RenderItem {
    pub label: String,
    pub size_text: String,
    pub path: PathBuf,
    pub dir: bool,
    pub is_bin: bool,
    pub rect: RECT,
    pub selected: bool,
    pub hovered: bool,
}

#[derive(Clone)]
pub struct RenderState {
    pub w: i32,
    pub h: i32,
    pub title_h: i32,
    pub title: String,
    pub view: ViewMode,
    pub is_portal: bool,
    pub rolled: bool,
    pub locked: bool,
    pub drop_hover: bool,
    pub hover_btn: i32,
    pub bg_color: u32,
    pub title_bg_color: u32,
    pub opacity: u8,
    pub title_opacity: u8,
    pub icon_px: i32,
    pub font_px: i32,
    pub items: Vec<RenderItem>,
    pub scroll_y: i32,
    pub content_h: i32,
    pub lasso: Option<RECT>,
}

pub fn argb(colorref: u32, alpha: u8) -> u32 {
    let r = colorref & 0xFF;
    let g = (colorref >> 8) & 0xFF;
    let b = (colorref >> 16) & 0xFF;
    (alpha as u32) << 24 | (r << 16) | (g << 8) | b
}

pub fn alpha_pct(pct: u8) -> u8 {
    ((pct.min(100) as u32 * 255 + 50) / 100) as u8
}

pub fn mix_rgb(a: u32, b: u32, t: f32) -> u32 {
    style::mix(a, b, t)
}

struct IconEntry {
    bmp: *mut GpBitmap,
}

impl Drop for IconEntry {
    fn drop(&mut self) {
        if !self.bmp.is_null() {
            unsafe { GdipDisposeImage(self.bmp as *mut GpImage) };
        }
    }
}

thread_local! {
    static ICON_CACHE: RefCell<HashMap<(String, bool, bool), IconEntry>> = RefCell::new(HashMap::new());
    static FENCE_DIB: RefCell<DibSurface> = const { RefCell::new(DibSurface::empty()) };
    static GUIDE_DIB: RefCell<DibSurface> = const { RefCell::new(DibSurface::empty()) };
    static FENCE_GDI_RES: RefCell<FenceGdiRes> = const { RefCell::new(FenceGdiRes::empty()) };
}

pub fn clear_icon_cache() {
    ICON_CACHE.with_borrow_mut(|m| m.clear());
    FENCE_DIB.with_borrow_mut(|d| *d = DibSurface::empty());
    GUIDE_DIB.with_borrow_mut(|d| *d = DibSurface::empty());
    FENCE_GDI_RES.with_borrow_mut(|r| *r = FenceGdiRes::empty());
}

unsafe fn hicon_to_pargb_bitmap(hicon: HICON) -> *mut GpBitmap {
    let mut ii: ICONINFO = std::mem::zeroed();
    let mut bmp: *mut GpBitmap = ptr::null_mut();
    if GetIconInfo(hicon, &mut ii) != 0 {
        if !ii.hbmColor.is_null() {
            let mut bm: BITMAP = std::mem::zeroed();
            if GetObjectW(ii.hbmColor as _, size_of::<BITMAP>() as i32, &mut bm as *mut _ as *mut _) != 0 {
                let w = bm.bmWidth;
                let h = bm.bmHeight.abs();
                if w > 0 && h > 0 {
                    let dc = CreateCompatibleDC(ptr::null_mut());
                    if !dc.is_null() {
                        let mut bi: BITMAPINFO = std::mem::zeroed();
                        bi.bmiHeader = BITMAPINFOHEADER {
                            biSize: size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: w,
                            biHeight: -h,
                            biPlanes: 1,
                            biBitCount: 32,
                            biCompression: BI_RGB,
                            ..std::mem::zeroed()
                        };
                        let px_bytes = (w as usize) * (h as usize) * 4;
                        let mut color_buf = vec![0u8; px_bytes];
                        let got = GetDIBits(
                            dc,
                            ii.hbmColor,
                            0,
                            h as u32,
                            color_buf.as_mut_ptr() as *mut _,
                            &mut bi,
                            DIB_RGB_COLORS,
                        );
                        if got > 0 {
                            let has_alpha = color_buf.chunks_exact(4).any(|px| px[3] != 0);
                            if has_alpha {
                                for px in color_buf.chunks_exact_mut(4) {
                                    let a = px[3] as u32;
                                    if a == 0 {
                                        px[0] = 0;
                                        px[1] = 0;
                                        px[2] = 0;
                                    } else if a < 255 {
                                        px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
                                        px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
                                        px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
                                    }
                                }
                            } else if !ii.hbmMask.is_null() {
                                let mut mask_buf = vec![0u8; px_bytes];
                                if GetDIBits(
                                    dc,
                                    ii.hbmMask,
                                    0,
                                    h as u32,
                                    mask_buf.as_mut_ptr() as *mut _,
                                    &mut bi,
                                    DIB_RGB_COLORS,
                                ) > 0
                                {
                                    for (cpx, mpx) in color_buf.chunks_exact_mut(4).zip(mask_buf.chunks_exact(4)) {
                                        if mpx[0] == 0 {
                                            cpx[3] = 255;
                                        } else {
                                            cpx[0] = 0;
                                            cpx[1] = 0;
                                            cpx[2] = 0;
                                            cpx[3] = 0;
                                        }
                                    }
                                } else {
                                    for cpx in color_buf.chunks_exact_mut(4) {
                                        cpx[3] = 255;
                                    }
                                }
                            } else {
                                for cpx in color_buf.chunks_exact_mut(4) {
                                    cpx[3] = 255;
                                }
                            }

                            if GdipCreateBitmapFromScan0(
                                w,
                                h,
                                0,
                                PIXEL_FORMAT_32BPP_PARGB,
                                ptr::null(),
                                &mut bmp,
                            ) == 0
                                && !bmp.is_null()
                            {
                                let lock_rect = Rect {
                                    X: 0,
                                    Y: 0,
                                    Width: w,
                                    Height: h,
                                };
                                let mut bd: BitmapData = std::mem::zeroed();
                                if GdipBitmapLockBits(
                                    bmp,
                                    &lock_rect,
                                    ImageLockModeWrite as u32,
                                    PIXEL_FORMAT_32BPP_PARGB,
                                    &mut bd,
                                ) == 0
                                    && !bd.Scan0.is_null()
                                {
                                    let row_bytes = (w as usize) * 4;
                                    let dst_base = bd.Scan0 as *mut u8;
                                    for row in 0..(h as usize) {
                                        let dst = dst_base.offset(row as isize * bd.Stride as isize);
                                        let src = color_buf.as_ptr().add(row * row_bytes);
                                        ptr::copy_nonoverlapping(src, dst, row_bytes);
                                    }
                                    GdipBitmapUnlockBits(bmp, &mut bd);
                                } else {
                                    GdipDisposeImage(bmp as *mut GpImage);
                                    bmp = ptr::null_mut();
                                }
                            }
                        }
                        DeleteDC(dc);
                    }
                }
            }
        }
        if !ii.hbmColor.is_null() {
            DeleteObject(ii.hbmColor as _);
        }
        if !ii.hbmMask.is_null() {
            DeleteObject(ii.hbmMask as _);
        }
    }
    if bmp.is_null() {
        GdipCreateBitmapFromHICON(hicon, &mut bmp);
    }
    bmp
}

unsafe fn load_icon_bitmap(path: &Path, is_dir: bool, is_bin: bool) -> *mut GpBitmap {
    let key = if is_bin {
        format!("__BIN__{}", crate::BIN_FULL.load(Relaxed))
    } else {
        path.to_string_lossy().into_owned()
    };
    if let Some(bmp) = ICON_CACHE.with_borrow(|m| m.get(&(key.clone(), is_dir, is_bin)).map(|e| e.bmp)) {
        return bmp;
    }

    let hicon = if is_bin {
        let mut si: SHSTOCKICONINFO = std::mem::zeroed();
        si.cbSize = size_of::<SHSTOCKICONINFO>() as u32;
        let id = if crate::BIN_FULL.load(Relaxed) == 2 {
            SIID_RECYCLERFULL
        } else {
            SIID_RECYCLER
        };
        if SHGetStockIconInfo(id, SHGSI_ICON | SHGSI_LARGEICON, &mut si) >= 0 {
            si.hIcon
        } else {
            ptr::null_mut()
        }
    } else {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let own = !is_dir && matches!(ext.as_str(), "exe" | "lnk" | "ico" | "url" | "scr");
        let mut fi: SHFILEINFOW = std::mem::zeroed();
        let wpath = crate::w(&path.to_string_lossy());
        let flags = SHGFI_ICON | SHGFI_LARGEICON | if own { 0 } else { SHGFI_USEFILEATTRIBUTES };
        let ok = SHGetFileInfoW(
            wpath.as_ptr(),
            if is_dir { 0x10 } else { 0x80 },
            &mut fi,
            size_of::<SHFILEINFOW>() as u32,
            flags,
        );
        if ok != 0 && !fi.hIcon.is_null() {
            fi.hIcon
        } else if own {
            let mut fi2: SHFILEINFOW = std::mem::zeroed();
            let ok2 = SHGetFileInfoW(
                wpath.as_ptr(),
                0x80,
                &mut fi2,
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
            );
            if ok2 != 0 { fi2.hIcon } else { ptr::null_mut() }
        } else {
            ptr::null_mut()
        }
    };

    if hicon.is_null() {
        return ptr::null_mut();
    }
    let bmp = hicon_to_pargb_bitmap(hicon);
    DestroyIcon(hicon);
    if bmp.is_null() {
        return ptr::null_mut();
    }
    ICON_CACHE.with_borrow_mut(|m| {
        if m.len() >= 256 {
            m.clear();
        }
        m.insert((key, is_dir, is_bin), IconEntry { bmp });
    });
    bmp
}

struct DibSurface {
    dc: HDC,
    bmp: HBITMAP,
    old: isize,
    bits: *mut u8,
    gpbmp: *mut GpBitmap,
    g: *mut GpGraphics,
    w: i32,
    h: i32,
}

impl DibSurface {
    const fn empty() -> Self {
        Self {
            dc: ptr::null_mut(),
            bmp: ptr::null_mut(),
            old: 0,
            bits: ptr::null_mut(),
            gpbmp: ptr::null_mut(),
            g: ptr::null_mut(),
            w: 0,
            h: 0,
        }
    }

    unsafe fn ensure(&mut self, w: i32, h: i32) -> bool {
        let (w, h) = (w.max(1), h.max(1));
        if !self.dc.is_null() && self.w == w && self.h == h && !self.bits.is_null() && !self.g.is_null() {
            ptr::write_bytes(self.bits, 0, (w as usize) * (h as usize) * 4);
            GdipResetClip(self.g);
            return true;
        }
        *self = Self::empty();
        let Some(next) = Self::new(w, h) else {
            return false;
        };
        *self = next;
        true
    }

    unsafe fn new(w: i32, h: i32) -> Option<Self> {
        let (w, h) = (w.max(1), h.max(1));
        let dc = CreateCompatibleDC(ptr::null_mut());
        if dc.is_null() {
            return None;
        }
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut bits: *mut std::ffi::c_void = ptr::null_mut();
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            if !bmp.is_null() {
                DeleteObject(bmp as _);
            }
            DeleteDC(dc);
            return None;
        }
        ptr::write_bytes(bits as *mut u8, 0, (w * h * 4) as usize);
        let old = SelectObject(dc, bmp as _) as isize;
        let mut gpbmp: *mut GpBitmap = ptr::null_mut();
        if GdipCreateBitmapFromScan0(w, h, w * 4, PIXEL_FORMAT_32BPP_PARGB, bits as *const u8, &mut gpbmp) != 0
            || gpbmp.is_null()
        {
            SelectObject(dc, old as _);
            DeleteObject(bmp as _);
            DeleteDC(dc);
            return None;
        }
        let mut g: *mut GpGraphics = ptr::null_mut();
        if GdipGetImageGraphicsContext(gpbmp as *mut GpImage, &mut g) != 0 || g.is_null() {
            GdipDisposeImage(gpbmp as *mut GpImage);
            SelectObject(dc, old as _);
            DeleteObject(bmp as _);
            DeleteDC(dc);
            return None;
        }
        GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
        GdipSetTextRenderingHint(g, TextRenderingHintAntiAliasGridFit);
        GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
        GdipSetCompositingMode(g, CompositingModeSourceOver);
        Some(Self {
            dc,
            bmp,
            old,
            bits: bits as *mut u8,
            gpbmp,
            g,
            w,
            h,
        })
    }

    unsafe fn commit(&self, hwnd: HWND) -> bool {
        let mut sz = SIZE {
            cx: self.w,
            cy: self.h,
        };
        let mut src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            hwnd,
            ptr::null_mut(),
            ptr::null(),
            &mut sz,
            self.dc,
            &mut src,
            0,
            &blend,
            ULW_ALPHA,
        ) != 0
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        unsafe {
            if !self.g.is_null() {
                GdipDeleteGraphics(self.g);
            }
            if !self.gpbmp.is_null() {
                GdipDisposeImage(self.gpbmp as *mut GpImage);
            }
            if !self.dc.is_null() {
                if self.old != 0 {
                    SelectObject(self.dc, self.old as _);
                }
                if !self.bmp.is_null() {
                    DeleteObject(self.bmp as _);
                }
                DeleteDC(self.dc);
            }
        }
    }
}

struct FenceGdiRes {
    key: u64,
    fam_ui: *mut GpFontFamily,
    f_title: *mut GpFont,
    f_label: *mut GpFont,
    fam_ico: *mut GpFontFamily,
    f_ico: *mut GpFont,
    fmt_left: *mut GpStringFormat,
    fmt_right: *mut GpStringFormat,
    fmt_center: *mut GpStringFormat,
    fmt_label: *mut GpStringFormat,
}

impl FenceGdiRes {
    const fn empty() -> Self {
        Self {
            key: 0,
            fam_ui: ptr::null_mut(),
            f_title: ptr::null_mut(),
            f_label: ptr::null_mut(),
            fam_ico: ptr::null_mut(),
            f_ico: ptr::null_mut(),
            fmt_left: ptr::null_mut(),
            fmt_right: ptr::null_mut(),
            fmt_center: ptr::null_mut(),
            fmt_label: ptr::null_mut(),
        }
    }

    unsafe fn ensure(&mut self, scale100: i32, font_px: i32) {
        use std::hash::{Hash, Hasher};
        let ui = ui_face();
        let ico = style::icon_face();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (scale100, font_px, ui, ico).hash(&mut h);
        let next_key = h.finish().max(1);
        if self.key == next_key && !self.f_title.is_null() {
            return;
        }
        *self = Self::empty();
        let (fam_ui, f_title) = make_font(ui, sc(14) as f32, true);
        let mut f_label: *mut GpFont = ptr::null_mut();
        if !fam_ui.is_null() {
            GdipCreateFont(fam_ui, font_px as f32, 0, UnitPixel, &mut f_label);
        }
        let (fam_ico, f_ico) = make_font(ico, sc(12) as f32, false);

        let mut fmt_left: *mut GpStringFormat = ptr::null_mut();
        GdipCreateStringFormat(0, 0, &mut fmt_left);
        GdipSetStringFormatAlign(fmt_left, StringAlignmentNear);
        GdipSetStringFormatLineAlign(fmt_left, StringAlignmentCenter);
        GdipSetStringFormatTrimming(fmt_left, StringTrimmingEllipsisCharacter);
        GdipSetStringFormatFlags(fmt_left, 0x1000); // StringFormatFlagsNoWrap

        let mut fmt_right: *mut GpStringFormat = ptr::null_mut();
        GdipCreateStringFormat(0, 0, &mut fmt_right);
        GdipSetStringFormatAlign(fmt_right, StringAlignmentFar);
        GdipSetStringFormatLineAlign(fmt_right, StringAlignmentCenter);
        GdipSetStringFormatTrimming(fmt_right, StringTrimmingEllipsisCharacter);
        GdipSetStringFormatFlags(fmt_right, 0x1000); // StringFormatFlagsNoWrap

        let mut fmt_center: *mut GpStringFormat = ptr::null_mut();
        GdipCreateStringFormat(0, 0, &mut fmt_center);
        GdipSetStringFormatAlign(fmt_center, StringAlignmentCenter);
        GdipSetStringFormatLineAlign(fmt_center, StringAlignmentCenter);

        let mut fmt_label: *mut GpStringFormat = ptr::null_mut();
        // Use the full cell width without the default extra glyph padding.
        GdipStringFormatGetGenericTypographic(&mut fmt_label);
        GdipSetStringFormatFlags(fmt_label, StringFormatFlagsLineLimit | StringFormatFlagsNoFitBlackBox);
        GdipSetStringFormatAlign(fmt_label, StringAlignmentCenter);
        GdipSetStringFormatLineAlign(fmt_label, StringAlignmentNear);
        GdipSetStringFormatTrimming(fmt_label, StringTrimmingEllipsisCharacter);

        self.key = next_key;
        self.fam_ui = fam_ui;
        self.f_title = f_title;
        self.f_label = f_label;
        self.fam_ico = fam_ico;
        self.f_ico = f_ico;
        self.fmt_left = fmt_left;
        self.fmt_right = fmt_right;
        self.fmt_center = fmt_center;
        self.fmt_label = fmt_label;
    }
}

impl Drop for FenceGdiRes {
    fn drop(&mut self) {
        unsafe {
            if !self.fmt_left.is_null() {
                GdipDeleteStringFormat(self.fmt_left);
            }
            if !self.fmt_right.is_null() {
                GdipDeleteStringFormat(self.fmt_right);
            }
            if !self.fmt_center.is_null() {
                GdipDeleteStringFormat(self.fmt_center);
            }
            if !self.fmt_label.is_null() {
                GdipDeleteStringFormat(self.fmt_label);
            }
            if !self.f_title.is_null() {
                GdipDeleteFont(self.f_title);
            }
            if !self.f_label.is_null() {
                GdipDeleteFont(self.f_label);
            }
            if !self.f_ico.is_null() {
                GdipDeleteFont(self.f_ico);
            }
            if !self.fam_ui.is_null() {
                GdipDeleteFontFamily(self.fam_ui);
            }
            if !self.fam_ico.is_null() {
                GdipDeleteFontFamily(self.fam_ico);
            }
        }
    }
}

unsafe fn make_round_path(x: f32, y: f32, w: f32, h: f32, d: f32) -> *mut GpPath {
    let mut path: *mut GpPath = ptr::null_mut();
    GdipCreatePath(FillModeAlternate, &mut path);
    if path.is_null() {
        return ptr::null_mut();
    }
    let d = d.min(w).min(h);
    if d <= 1.0 || style::style().square() {
        let mut rect = RectF {
            X: x,
            Y: y,
            Width: w,
            Height: h,
        };
        GdipAddPathRectangle(path, rect.X, rect.Y, rect.Width, rect.Height);
        let _ = &mut rect;
    } else {
        GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
    }
    path
}

unsafe fn fill_round(g: *mut GpGraphics, x: f32, y: f32, w: f32, h: f32, d: f32, color: u32) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let path = make_round_path(x, y, w, h, d);
    if path.is_null() {
        return;
    }
    let mut br: *mut GpSolidFill = ptr::null_mut();
    GdipCreateSolidFill(color, &mut br);
    if !br.is_null() {
        GdipFillPath(g, br as *mut GpBrush, path);
        GdipDeleteBrush(br as *mut GpBrush);
    }
    GdipDeletePath(path);
}

unsafe fn draw_round_stroke(
    g: *mut GpGraphics,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    d: f32,
    color: u32,
    width: f32,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let path = make_round_path(x, y, w, h, d);
    if path.is_null() {
        return;
    }
    let mut pen: *mut GpPen = ptr::null_mut();
    GdipCreatePen1(color, width, UnitPixel, &mut pen);
    if !pen.is_null() {
        GdipDrawPath(g, pen, path);
        GdipDeletePen(pen);
    }
    GdipDeletePath(path);
}

unsafe fn make_font(face: &str, px: f32, bold: bool) -> (*mut GpFontFamily, *mut GpFont) {
    let mut fam: *mut GpFontFamily = ptr::null_mut();
    let wface = crate::w(face);
    GdipCreateFontFamilyFromName(wface.as_ptr(), ptr::null_mut(), &mut fam);
    if fam.is_null() {
        let fb = crate::w("Segoe UI");
        GdipCreateFontFamilyFromName(fb.as_ptr(), ptr::null_mut(), &mut fam);
    }
    let mut font: *mut GpFont = ptr::null_mut();
    if !fam.is_null() {
        let fs = if bold { FontStyleBold } else { 0 };
        GdipCreateFont(fam, px, fs, UnitPixel, &mut font);
    }
    (fam, font)
}

unsafe fn draw_label(g: *mut GpGraphics, text: &str, font: *mut GpFont, fmt: *mut GpStringFormat, rect: RectF, ink: u32) {
    // A faint vertical shadow keeps white labels legible over bright wallpaper.
    if ink == style::rgb(255, 255, 255) {
        draw_text_gdip(g, text, font, fmt, RectF { Y: rect.Y + 1.0, ..rect }, argb(0, 80));
    }
    draw_text_gdip(g, text, font, fmt, rect, argb(ink, 255));
}

unsafe fn draw_text_gdip(
    g: *mut GpGraphics,
    text: &str,
    font: *mut GpFont,
    fmt: *mut GpStringFormat,
    rect: RectF,
    color: u32,
) {
    if font.is_null() || fmt.is_null() || text.is_empty() {
        return;
    }
    let wtext: Vec<u16> = text.encode_utf16().collect();
    let mut br: *mut GpSolidFill = ptr::null_mut();
    GdipCreateSolidFill(color, &mut br);
    if !br.is_null() {
        GdipDrawString(
            g,
            wtext.as_ptr(),
            wtext.len() as i32,
            font,
            &rect,
            fmt,
            br as *const GpBrush,
        );
        GdipDeleteBrush(br as *mut GpBrush);
    }
}

pub unsafe fn paint_fence(hwnd: HWND, st: &RenderState) -> bool {
    FENCE_DIB.with_borrow_mut(|surf| {
        if !surf.ensure(st.w, st.h) {
            return false;
        }
        FENCE_GDI_RES.with_borrow_mut(|res| {
            res.ensure(sc(100), st.font_px);
            paint_fence_into(hwnd, st, surf, res)
        })
    })
}

fn light_background(color: u32) -> bool {
    let (r, g, b) = (color & 255, (color >> 8) & 255, (color >> 16) & 255);
    299 * r + 587 * g + 114 * b >= 140_000
}

unsafe fn paint_fence_into(hwnd: HWND, st: &RenderState, surf: &DibSurface, res: &FenceGdiRes) -> bool {
    let g = surf.g;
    let p = pal();
    let light_theme = light_background(st.bg_color);
    let ink = |bg| if light_background(bg) { style::rgb(21, 27, 36) } else { style::rgb(255, 255, 255) };
    let text_col = ink(st.bg_color);
    let title_col = ink(st.title_bg_color);
    let rad = if style::style().square() { 0.0 } else { sc(14) as f32 };
    let w = st.w as f32;
    let h = st.h as f32;
    let title_h = st.title_h.min(st.h) as f32;

    // Minimum alpha of 2 keeps empty space inside the fence clickable on layered windows even at 0% opacity.
    let body_alpha = alpha_pct(st.opacity).max(2);
    let title_alpha = alpha_pct(st.title_opacity).max(if st.opacity == 0 { 2 } else { 18 });

    // Outer container path clips both title and content so corners stay smooth.
    let outer_path = make_round_path(0.5, 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0), rad);
    if !outer_path.is_null() {
        GdipSetClipPath(g, outer_path, CombineModeReplace);
    }

    // Body background.
    fill_round(
        g,
        0.0,
        0.0,
        w,
        h,
        0.0,
        argb(st.bg_color, body_alpha),
    );

    // Title bar background strip.
    fill_round(
        g,
        0.0,
        0.0,
        w,
        title_h,
        0.0,
        argb(st.title_bg_color, title_alpha),
    );
    if !st.rolled && st.h > st.title_h {
        let mut pen: *mut GpPen = ptr::null_mut();
        let sep_col = if light_theme { argb(p.line, 90) } else { argb(text_col, 24) };
        GdipCreatePen1(sep_col, 1.0, UnitPixel, &mut pen);
        if !pen.is_null() {
            GdipDrawLine(g, pen, 0.0, title_h, w, title_h);
            GdipDeletePen(pen);
        }
    }

    // Reused cached fonts & string formats.
    let (f_title, f_label, f_ico) = (res.f_title, res.f_label, res.f_ico);
    // Measure once per paint, including the selected font's line spacing.
    let mut line_height = 0.0;
    if !res.f_label.is_null() {
        GdipGetFontHeight(res.f_label, g, &mut line_height);
    }
    let two_lines = (2.0 * line_height).ceil().max((st.font_px * 2) as f32);
    let (fmt_left, fmt_right, fmt_center, fmt_label) = (res.fmt_left, res.fmt_right, res.fmt_center, res.fmt_label);

    // Title bar portal icon + text + buttons.
    let btn_sz = sc(24);
    let btn_gap = sc(2);
    let btn_y = (st.title_h - btn_sz) / 2;
    let mut right_x = st.w - sc(6);
    let mut btns: Vec<(i32, &str, RECT)> = Vec::new();
    let mut push_btn = |id: i32, glyph: &'static str| {
        let r = RECT {
            left: right_x - btn_sz,
            top: btn_y,
            right: right_x,
            bottom: btn_y + btn_sz,
        };
        btns.push((id, glyph, r));
        right_x -= btn_sz + btn_gap;
    };
    push_btn(BTN_MENU, "\u{E712}");
    push_btn(BTN_ROLL, if st.rolled { "\u{E70E}" } else { "\u{E70D}" });
    push_btn(BTN_LOCK, if st.locked { "\u{E72E}" } else { "\u{E785}" });
    push_btn(BTN_VIEW, if st.view == ViewMode::List { "\u{E80A}" } else { "\u{E8FD}" });
    if st.is_portal {
        push_btn(BTN_OPEN_FOLDER, "\u{E8A7}");
    }

    let mut title_left = sc(10);
    if st.is_portal {
        draw_text_gdip(
            g,
            "\u{E8B7}",
            f_ico,
            fmt_center,
            RectF {
                X: sc(8) as f32,
                Y: 0.0,
                Width: sc(18) as f32,
                Height: title_h,
            },
            argb(p.accent, 235),
        );
        title_left = sc(28);
    }

    let title_w = (right_x - sc(4) - title_left).max(10) as f32;
    draw_text_gdip(
        g,
        &st.title,
        f_title,
        fmt_left,
        RectF {
            X: title_left as f32,
            Y: 0.0,
            Width: title_w,
            Height: title_h,
        },
        argb(title_col, 255),
    );

    for (id, glyph, r) in btns {
        if st.hover_btn == id {
            fill_round(
                g,
                r.left as f32,
                r.top as f32,
                (r.right - r.left) as f32,
                (r.bottom - r.top) as f32,
                sc(6) as f32,
                argb(p.hover, 200),
            );
        }
        let col = if id == BTN_LOCK && st.locked {
            argb(p.accent, 245)
        } else if st.hover_btn == id {
            argb(title_col, 255)
        } else {
            argb(title_col, 190)
        };
        draw_text_gdip(
            g,
            glyph,
            f_ico,
            fmt_center,
            RectF {
                X: r.left as f32,
                Y: r.top as f32,
                Width: (r.right - r.left) as f32,
                Height: (r.bottom - r.top) as f32,
            },
            col,
        );
    }

    // Content area (items + scrollbar + lasso).
    if !st.rolled && st.h > st.title_h {
        let body_h = st.h - st.title_h;
        GdipSetClipRectI(g, 0, st.title_h, st.w, body_h, CombineModeIntersect);

        for item in &st.items {
            let r = item.rect;
            if r.bottom < st.title_h || r.top > st.h {
                continue;
            }
            let rw = (r.right - r.left) as f32;
            let rh = (r.bottom - r.top) as f32;
            let item_rad = if st.view == ViewMode::List { sc(6) as f32 } else { sc(8) as f32 };
            if item.selected {
                fill_round(
                    g,
                    r.left as f32 + 1.0,
                    r.top as f32 + 1.0,
                    rw - 2.0,
                    rh - 2.0,
                    item_rad,
                    argb(p.accent, if item.hovered { 95 } else { 72 }),
                );
                draw_round_stroke(
                    g,
                    r.left as f32 + 1.5,
                    r.top as f32 + 1.5,
                    rw - 3.0,
                    rh - 3.0,
                    item_rad,
                    argb(p.accent, 180),
                    1.0,
                );
            } else if item.hovered {
                fill_round(
                    g,
                    r.left as f32 + 1.0,
                    r.top as f32 + 1.0,
                    rw - 2.0,
                    rh - 2.0,
                    item_rad,
                    argb(p.text, 28),
                );
            }

            let bmp = load_icon_bitmap(&item.path, item.dir, item.is_bin);
            match st.view {
                ViewMode::Icons => {
                    let ix = r.left + (r.right - r.left - st.icon_px) / 2;
                    let iy = r.top + sc(6);
                    if !bmp.is_null() {
                        GdipDrawImageRectI(g, bmp as *mut GpImage, ix, iy, st.icon_px, st.icon_px);
                    }

                    let lbl_y = (iy + st.icon_px + sc(4)) as f32;
                    let lbl_h = (r.bottom as f32 - lbl_y - sc(2) as f32).max(sc(16) as f32);
                    let lbl_rect = RectF {
                        X: r.left as f32,
                        Y: lbl_y,
                        Width: rw,
                        Height: lbl_h.min(two_lines),
                    };
                    draw_label(g, &item.label, f_label, fmt_label, lbl_rect, text_col);
                }
                ViewMode::List => {
                    let ix = r.left + sc(6);
                    let iy = r.top + (r.bottom - r.top - st.icon_px) / 2;
                    if !bmp.is_null() {
                        GdipDrawImageRectI(g, bmp as *mut GpImage, ix, iy, st.icon_px, st.icon_px);
                    }
                    let show_size = !item.size_text.is_empty() && rw >= sc(160) as f32;
                    let size_reserve = if show_size { sc(64) } else { sc(8) };
                    let lbl_x = (ix + st.icon_px + sc(8)) as f32;
                    let lbl_w = (r.right as f32 - size_reserve as f32 - lbl_x).max(20.0);
                    let lbl_rect = RectF {
                        X: lbl_x,
                        Y: r.top as f32,
                        Width: lbl_w,
                        Height: rh,
                    };
                    draw_label(g, &item.label, f_label, fmt_left, lbl_rect, text_col);
                    if show_size {
                        let size_rect = RectF {
                            X: (r.right - sc(64)) as f32,
                            Y: r.top as f32,
                            Width: sc(56) as f32,
                            Height: rh,
                        };
                        let size_col = argb(text_col, 200);
                        draw_text_gdip(g, &item.size_text, f_label, fmt_right, size_rect, size_col);
                    }
                }
            }
        }

        // Lasso rectangle.
        if let Some(lr) = st.lasso {
            let lx = lr.left.min(lr.right) as f32;
            let ly = lr.top.min(lr.bottom) as f32;
            let lw = (lr.right - lr.left).abs() as f32;
            let lh = (lr.bottom - lr.top).abs() as f32;
            fill_round(g, lx, ly, lw, lh, 0.0, argb(p.accent, 55));
            draw_round_stroke(g, lx, ly, lw, lh, 0.0, argb(p.accent, 210), 1.0);
        }

        // Scrollbar when content overflows.
        if st.content_h > body_h && body_h > sc(24) {
            let track_h = (body_h - sc(8)) as f32;
            let thumb_h = ((body_h as f32 / st.content_h as f32) * track_h).max(sc(20) as f32);
            let max_scroll = (st.content_h - body_h).max(1) as f32;
            let ratio = (st.scroll_y as f32 / max_scroll).clamp(0.0, 1.0);
            let thumb_y = st.title_h as f32 + sc(4) as f32 + ratio * (track_h - thumb_h);
            let bar_w = sc(4) as f32;
            fill_round(
                g,
                w - bar_w - sc(3) as f32,
                thumb_y,
                bar_w,
                thumb_h,
                bar_w,
                argb(p.text, 95),
            );
        }
    }

    GdipResetClip(g);

    // Outer border (highlighted when OLE drag hovers over this fence).
    let (border_col, border_w) = if st.drop_hover {
        (argb(p.accent, 235), 2.0)
    } else if light_theme {
        (argb(p.line, if st.opacity == 0 { 80 } else { 110 }), 1.0)
    } else {
        (argb(text_col, if st.opacity == 0 { 36 } else { 46 }), 1.0)
    };
    if !outer_path.is_null() {
        let mut pen: *mut GpPen = ptr::null_mut();
        GdipCreatePen1(border_col, border_w, UnitPixel, &mut pen);
        if !pen.is_null() {
            GdipDrawPath(g, pen, outer_path);
            GdipDeletePen(pen);
        }
        GdipDeletePath(outer_path);
    }

    surf.commit(hwnd)
}

pub unsafe fn paint_guides(hwnd: HWND, ox: i32, oy: i32, w: i32, h: i32, guides: &[GuideLine]) {
    GUIDE_DIB.with_borrow_mut(|surf| {
        if !surf.ensure(w, h) {
            return;
        }
        let mut pen: *mut GpPen = ptr::null_mut();
        GdipCreatePen1(argb(pal().accent, 215), 1.5, UnitPixel, &mut pen);
        if !pen.is_null() {
            for gl in guides {
                if gl.horizontal {
                    let y = (gl.pos - oy) as f32;
                    GdipDrawLine(surf.g, pen, (gl.start - ox) as f32, y, (gl.end - ox) as f32, y);
                } else {
                    let x = (gl.pos - ox) as f32;
                    GdipDrawLine(surf.g, pen, x, (gl.start - oy) as f32, x, (gl.end - oy) as f32);
                }
            }
            GdipDeletePen(pen);
        }
        surf.commit(hwnd);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_labels_have_no_duplicate_shadow_on_transparent_surfaces() {
        unsafe {
            crate::ui::gdiplus_start();
            let mut res = FenceGdiRes::empty();
            res.ensure(100, 13);
            let surf = DibSurface::new(96, 48).unwrap();
            let rect = RectF { X: 4.0, Y: 2.0, Width: 82.0, Height: 42.0 };
            let ink = style::rgb(21, 27, 36);
            let pixels = || std::slice::from_raw_parts(surf.bits, 96 * 48 * 4).to_vec();
            draw_label(surf.g, "Adobe 文件", res.f_label, res.fmt_label, rect, ink);
            let actual = pixels();
            assert!(actual.iter().any(|&v| v != 0));
            GdipGraphicsClear(surf.g, 0);
            draw_text_gdip(surf.g, "Adobe 文件", res.f_label, res.fmt_label, rect, argb(ink, 255));
            assert_eq!(actual, pixels());
        }
    }

    #[test]
    fn hicon_to_pargb_preserves_transparent_background() {
        unsafe {
            crate::sh::init();
            crate::ui::gdiplus_start();
            let mut fi: SHFILEINFOW = std::mem::zeroed();
            let wdir = crate::w(r"C:\Windows");
            let ok = SHGetFileInfoW(
                wdir.as_ptr(),
                0x10,
                &mut fi,
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
            );
            assert!(ok != 0 && !fi.hIcon.is_null());
            let bmp = hicon_to_pargb_bitmap(fi.hIcon);
            DestroyIcon(fi.hIcon);
            assert!(!bmp.is_null());

            let mut w = 0u32;
            let mut h = 0u32;
            assert_eq!(GdipGetImageWidth(bmp as *mut GpImage, &mut w), 0);
            assert_eq!(GdipGetImageHeight(bmp as *mut GpImage, &mut h), 0);
            assert!(w >= 16 && h >= 16);

            let mut saw_transparent = false;
            let mut saw_opaque = false;
            for y in 0..h as i32 {
                for x in 0..w as i32 {
                    let mut argb_px = 0u32;
                    if GdipBitmapGetPixel(bmp, x, y, &mut argb_px) == 0 {
                        let a = (argb_px >> 24) & 0xFF;
                        if a == 0 {
                            saw_transparent = true;
                        } else if a > 0 {
                            saw_opaque = true;
                        }
                    }
                }
            }
            GdipDisposeImage(bmp as *mut GpImage);
            assert!(saw_transparent, "converted icon must keep transparent corner pixels instead of opaque black");
            assert!(saw_opaque, "converted icon must keep visible foreground pixels");
        }
    }

    #[test]
    fn dib_surface_ensure_reuses_allocation_for_same_size() {
        unsafe {
            crate::ui::gdiplus_start();
            let mut surf = DibSurface::empty();
            assert!(surf.ensure(64, 48));
            let (dc1, bmp1, g1) = (surf.dc, surf.bmp, surf.g);
            assert!(!dc1.is_null() && !bmp1.is_null() && !g1.is_null());
            *surf.bits = 0xAA;

            // Same size reuses existing DIBSection/DC/Graphics and clears pixel buffer.
            assert!(surf.ensure(64, 48));
            assert_eq!(surf.dc, dc1);
            assert_eq!(surf.bmp, bmp1);
            assert_eq!(surf.g, g1);
            assert_eq!(*surf.bits, 0);

            // Different size reallocates cleanly.
            assert!(surf.ensure(96, 64));
            assert_eq!((surf.w, surf.h), (96, 64));
            assert_ne!(surf.bmp, bmp1);
        }
    }
}

// Standalone Dock. Explorer owns the desktop, shortcuts, work area and system tray.
#![windows_subsystem = "windows"]
#![allow(unsafe_op_in_unsafe_fn)]
use std::{
    cell::{Cell, RefCell},
    mem::{size_of, zeroed},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
    ptr::{null, null_mut},
    thread,
    sync::Mutex,
    collections::HashMap,
    sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed},
};
#[macro_use]
extern crate winrust_common;
use winrust_common as i18n;
use winrust_common::style::{Style, card, on_accent, pal, rgb, style, ui_face};
const LEGACY_TASKBAR: bool = false;
mod app_click;
mod task_window;
use task_window::TaskWindow;
mod click_guard;
mod show_desktop;
mod click_status;
mod clip;
mod dock_blur;
mod native_glass;
mod native_taskbar;
mod overflow;
mod performance;
mod win_reveal;
mod widgets; // the mods' widgets on the bar
mod hist;
mod fly;
use fly::performance_panel as monitor;
mod quick;
mod tray;
mod tray_contrast;
mod status;
mod run;
mod shot;
mod lang;
mod settings;
mod second; // a bar on every other monitor
mod notif; // notifications under the calendar
mod thumbs;
mod volhud;
mod wmi;
use {tray::*, status::*, run::*, shot::*, lang::*, settings::*};
use windows::{
    Win32::{
        Media::Audio::{ERole, Endpoints::IAudioEndpointVolume, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eMultimedia, eRender},
        System::Com::{CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile, STGM},
        UI::Shell::{IShellLinkW, ShellLink},
    },
    core::{Interface, PCWSTR},
};
use windows_sys::Win32::{
    Foundation::*,
    Globalization::{GetDateFormatW, GetLocaleInfoW, GetTimeFormatW},
    Graphics::{
        Dwm::{DwmGetWindowAttribute, DwmSetWindowAttribute},
        Gdi::*,
        GdiPlus::{
            FillModeAlternate, FontStyleBold, FontStyleRegular, GdipAddPathArc, GdipCloneStringFormat, GdipClosePathFigure,
            GdipCreateBitmapFromScan0, GdipCreateFont, GdipCreateFontFamilyFromName, GdipCreateFromHDC, GdipCreatePath, GdipCreatePen1,
            GdipCreateSolidFill, GdipCreateStringFormat, GdipDeleteBrush, GdipDeleteFont, GdipDeleteFontFamily, GdipDeleteGraphics,
            GdipDeletePath, GdipDeletePen, GdipDeleteStringFormat, GdipDisposeImage, GdipDrawArc, GdipDrawImageRectRect,
            GdipDrawImageRectRectI, GdipDrawLine, GdipDrawString, GdipFillEllipse, GdipFillPath, GdipGetImageGraphicsContext,
            GdipGetImageHeight, GdipGetImageWidth, GdipLoadImageFromFile, GdipSetInterpolationMode, GdipSetPenEndCap, GdipSetPenStartCap,
            GdipSetPixelOffsetMode, GdipSetSmoothingMode, GdipSetStringFormatAlign, GdipSetStringFormatFlags,
            GdipSetStringFormatLineAlign, GdipSetStringFormatTrimming, GdipSetTextRenderingHint, GdipStringFormatGetGenericTypographic,
            GdiplusStartup, GdiplusStartupInput, GpBitmap, GpBrush, GpFont, GpFontFamily, GpGraphics, GpImage, GpPath, GpPen, GpSolidFill,
            GpStringFormat, InterpolationModeBilinear, InterpolationModeHighQualityBicubic, LineCapRound, PixelFormatAlpha, PixelFormatGDI,
            PixelFormatPAlpha, PixelOffsetModeHalf, RectF, SmoothingModeAntiAlias, StringAlignmentCenter, StringAlignmentFar,
            StringAlignmentNear, StringTrimmingEllipsisCharacter, StringTrimmingEllipsisWord, TextRenderingHintAntiAlias, UnitPixel,
        },
    },
    NetworkManagement::WiFi::*,
    Storage::Xps::PrintWindow,
    System::{
        LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW},
        Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
        SystemInformation::GetLocalTime,
        Threading::{OpenProcess, QueryFullProcessImageNameW, TerminateProcess},
    },
    UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};

/// A corner radius in logical px, 0 in the square styles.
fn rr(v: i32) -> i32 {
    if style().square() { 0 } else { sc(v) }
}
/// The bar sits at the top of the screen (by position setting or tiling theme).
fn at_top() -> bool {
    !vert() && (i18n::style::side() == i18n::style::Side::Top || style() == Style::Tiling)
}
/// The bar stands on the left or right edge of the screen (its "width" is bar_h(), it spans the screen height).
fn vert() -> bool {
    matches!(i18n::style::side(), i18n::style::Side::Left | i18n::style::Side::Right)
}
/// The floating dock (a pill along the top or bottom edge).
fn dock() -> bool {
    matches!(style(), Style::Dock | Style::Glass | Style::Clear) && !vert()
}
/// macOS-style translucent frosted glass backdrop.
pub(crate) fn glass() -> bool {
    style() == Style::Glass
}
/// Floating dock hover wave magnification: exclusive to Style::Glass ("苹果毛玻璃").
pub(crate) fn glass_magnify() -> bool {
    glass() && dock()
}
/// Fully transparent backdrop (no dark fill or glass blur; icons/text float directly over wallpaper/windows).
pub(crate) fn clear() -> bool {
    style() == Style::Clear
}
/// True when the bar paints into a 32-bit pre-multiplied ARGB surface with analytical SDF anti-aliasing.
pub(crate) fn pargb_bar() -> bool {
    matches!(style(), Style::Glass | Style::Clear) || (style() == Style::Dock && !vert())
}
const PIXEL_FORMAT_32BPP_PARGB: i32 = (11 | (32 << 8) | PixelFormatAlpha | PixelFormatPAlpha | PixelFormatGDI) as i32;

fn glass_layers_alpha(opacity_pct: u8) -> (u8, u8) {
    let frost = ((opacity_pct as u32 * 22) / 100).clamp(6, 48) as u8;
    let capsule = ((opacity_pct as u32 * 242) / 100).clamp(110, 248) as u8;
    (frost, capsule)
}
thread_local! {
    static LAYERED_MODE: Cell<u8> = const { Cell::new(0) }; // 0 = LWA_ALPHA, 1 = UpdateLayeredWindow
    static PAINTING_BAR: Cell<bool> = const { Cell::new(false) };
    static LAST_ULW_OK: Cell<bool> = const { Cell::new(false) };
    pub(crate) static PARGB_OVERRIDE: Cell<bool> = const { Cell::new(false) };
    static GLASS_DARK_BG: Cell<bool> = const { Cell::new(false) };
    static GLASS_DARK_T: Cell<f32> = const { Cell::new(0.0) };
    static GLASS_DARK_AT: Cell<u64> = const { Cell::new(0) };
    static GLASS_LUMA_EMA: Cell<f64> = const { Cell::new(-1.0) };
}
pub(crate) struct PargbGuard(bool);
impl PargbGuard {
    pub(crate) fn enter() -> Self {
        let prev = PARGB_OVERRIDE.replace(true);
        Self(prev)
    }
}
impl Drop for PargbGuard {
    fn drop(&mut self) {
        PARGB_OVERRIDE.set(self.0);
    }
}
pub(crate) fn glass_dark_bg() -> bool {
    GLASS_DARK_BG.get()
}
fn step_glass_dark_t(target_dark: bool, now: u64) -> (f32, bool) {
    let target = if target_dark { 1.0 } else { 0.0 };
    let cur = GLASS_DARK_T.get();
    if (cur - target).abs() <= 0.004 {
        GLASS_DARK_T.set(target);
        GLASS_DARK_AT.set(now);
        return (target, false);
    }
    let prev = GLASS_DARK_AT.replace(now);
    let dt = if prev == 0 { 16.0 } else { now.saturating_sub(prev).min(50) as f32 };
    let step = dt / 160.0;
    let next = if cur < target { (cur + step).min(target) } else { (cur - step).max(target) };
    GLASS_DARK_T.set(next);
    (next, (next - target).abs() > 0.004)
}
pub(crate) fn pargb_dc() -> bool {
    PARGB_OVERRIDE.get() || (PAINTING_BAR.get() && pargb_bar())
}
fn custom_color(index: usize) -> Option<u32> {
    i18n::style::custom_colors().map(|colors| colors[index]).filter(|&v| v != u32::MAX)
}

pub(crate) fn bar_ink() -> u32 {
    if let Some(color) = custom_color(5) { return color; }
    if !PAINTING_BAR.get() {
        return pal().text;
    }
    if clear() {
        rgb(255, 255, 255)
    } else if glass() {
        mix(rgb(18, 22, 30), rgb(255, 255, 255), GLASS_DARK_T.get())
    } else {
        pal().text
    }
}
pub(crate) fn bar_dim() -> u32 {
    if let Some(color) = custom_color(6) { return color; }
    if !PAINTING_BAR.get() {
        return mix(pal().dim, pal().text, 0.35);
    }
    if clear() {
        rgb(240, 244, 252)
    } else if glass() {
        mix(rgb(42, 48, 60), rgb(240, 244, 252), GLASS_DARK_T.get())
    } else {
        mix(pal().dim, pal().text, 0.35)
    }
}
struct PaintBarGuard;
impl Drop for PaintBarGuard {
    fn drop(&mut self) {
        PAINTING_BAR.set(false);
    }
}
/// Switches the main bar cleanly between UpdateLayeredWindow (Glass/Clear per-pixel AA capsules) and LWA_ALPHA (other themes),
/// and keeps the background live-glass capture thread in sync with Style::Glass.
pub(crate) unsafe fn apply_bar_backdrop(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let want: u8 = if pargb_bar() { 1 } else { 0 };
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if LAYERED_MODE.get() != want || (ex & WS_EX_LAYERED as isize) == 0 {
        // Reset Win32's internal layered mode before switching between LWA_ALPHA and UpdateLayeredWindow.
        if (ex & WS_EX_LAYERED as isize) != 0 {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_LAYERED as isize));
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_LAYERED as isize));
        LAYERED_MODE.set(want);
    }
    if want == 0 {
        apply_opacity(hwnd);
    }
    GLASS_LUMA_EMA.set(-1.0);
    GLASS_DARK_AT.set(0);
    native_glass::configure(glass() && dock() && native_glass::use_compositor());
    sync_live_capture_state(hwnd, true);
}
/// Transparent click-through margin around the visual dock pill `(left, top, right, bottom)`.
/// Holds soft 3D drop shadows without clipping and gives Style::Glass room for magnified icons to rise above the pill.
fn dock_pad() -> (i32, i32, i32, i32) {
    if !pargb_bar() || !dock() {
        return (0, 0, 0, 0);
    }
    if glass_magnify() {
        if at_top() {
            (sc(64), sc(14), sc(64), sc(52))
        } else {
            (sc(64), sc(52), sc(64), sc(14))
        }
    } else if clear() {
        (sc(2), sc(2), sc(2), sc(2))
    } else {
        (sc(10), sc(8), sc(10), sc(10))
    }
}
// Read only. The monitor work area already excludes native taskbars and appbars.
unsafe fn usable_screen() -> (i32, i32, i32, i32) {
    let area = BAR_WORK.get();
    if !LEGACY_TASKBAR && area.2 > area.0 && area.3 > area.1 {
        native_taskbar::available(area, (0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)))
    } else {
        (0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN))
    }
}

fn edge_coord(near: i32, far: i32, size: i32, gap: i32, start: bool) -> i32 {
    if start { near + gap } else { far - size - gap }
}

/// Window outer rect `(x, y, w, h)` in screen coordinates (includes transparent `dock_pad()` overhang).
unsafe fn bar_win_rect() -> (i32, i32, i32, i32) {
    if vert() {
        let (_, top, _, bottom) = usable_screen();
        return (bar_x(), top, bar_h(), bottom - top);
    }
    let (px, pw) = bar_x_w();
    let py = bar_y();
    let (pl, pt, pr, pb) = dock_pad();
    (px - pl, py - pt, pw + pl + pr, bar_h() + pt + pb)
}
/// Screen x of a side bar's current left edge, slid away by the show/hide animation.
unsafe fn bar_x() -> i32 {
    let (left, _, right, _) = usable_screen();
    edge_coord(left, right, bar_h(), -bar_off(), i18n::style::side() == i18n::style::Side::Left)
}
/// Top-left of the bar window now.
unsafe fn bar_pos() -> (i32, i32) {
    let (x, y, _, _) = bar_win_rect();
    (x, y)
}
/// Screen x of a popup of width `w` next to a side bar.
unsafe fn side_x(w: i32) -> i32 {
    let (left, _, right, _) = usable_screen();
    edge_coord(left, right, w, bar_h() + sc(8), i18n::style::side() == i18n::style::Side::Left)
}
/// Length of the bar's long axis: the screen height for a side bar, the width otherwise.
unsafe fn axis_len() -> i32 {
    let (l, t, r, b) = usable_screen();
    if vert() { b - t } else { r - l }
}
fn dock_gap_px(opt_val: u32) -> i32 {
    match opt_val {
        1 => 0,
        2 => 4,
        3 => 8,
        4 => 12,
        _ => 2,
    }
}
/// Gap between the floating dock and its screen edge.
fn dock_gap() -> i32 {
    if dock() { sc(dock_gap_px(opt(Opt::DockGap))) } else { 0 }
}
fn dock_x(screen_w: i32, bar_w: i32, align: u32, margin: i32) -> i32 {
    match align {
        1 => margin.min((screen_w - bar_w).max(0)),
        2 => (screen_w - bar_w - margin).max(0),
        _ => ((screen_w - bar_w) / 2).max(0),
    }
}
/// Extra horizontal padding inside the capsule tips of the floating dock so end buttons clear the rounded arc.
fn dock_end_pad() -> i32 {
    if dock() { sc(10) } else { 0 }
}
fn icon_compact_from_opt(v: u32) -> i32 {
    if v == 0 { 50 } else { (v as i32 - 1).clamp(0, 100) }
}
pub(crate) fn icon_compact_pct() -> i32 {
    icon_compact_from_opt(opt(Opt::IconCompact))
}
/// Returns unscaled `(gap, max_bw)` for app buttons based on compactness (`0..=100`, 50 = default).
fn icon_spacing_metrics(compact: i32, glass_dock: bool, bar_size: u8) -> (i32, i32) {
    let d = [-6, 0, 8][bar_size as usize % 3];
    let c = compact.clamp(0, 100);
    if glass_dock {
        let gap = if c <= 50 { (8 * (50 - c) + 2 * c + 25) / 50 } else { (2 * (100 - c) + 25) / 50 };
        let base_bw = if c <= 50 { (50 * (50 - c) + 40 * c + 25) / 50 } else { (40 * (100 - c) + 34 * (c - 50) + 25) / 50 };
        (gap, (base_bw + d).max(20))
    } else {
        let gap = if c <= 50 { (10 * (50 - c) + 4 * c + 25) / 50 } else { (4 * (100 - c) + 25) / 50 };
        let base_bw = if c <= 50 { (56 * (50 - c) + 44 * c + 25) / 50 } else { (44 * (100 - c) + 32 * (c - 50) + 25) / 50 };
        (gap, (base_bw + d).max(20))
    }
}
fn dock_ideal_width(left_w: i32, icons_w: i32, right_w: i32, inner_pad: i32, min_w: i32, max_w: i32) -> i32 {
    (left_w + icons_w + right_w + inner_pad).clamp(min_w, max_w.max(min_w))
}
/// Screen x and width of the bar: the whole screen, or the content-fitted dock along its edge.
unsafe fn bar_x_w() -> (i32, i32) {
    let (left, _, right, _) = usable_screen();
    let cx = right - left;
    if dock() {
        let end_pad = dock_end_pad();
        let gear_w = if opt(Opt::NoGear) != 0 { 0 } else { sc(GEAR_X.1 + 6) };
        let left_w = sc(GEAR_X.0) + end_pad + gear_w;
        let (gap_u, max_bw_u) = icon_spacing_metrics(icon_compact_pct(), glass_magnify(), i18n::style::bar_size());
        let gap = sc(gap_u);
        let max_bw = sc(max_bw_u);
        let total_n = primary_n().saturating_sub(first_button()) as i32 + lead_keys().len() as i32;
        let icons_w = (total_n * (max_bw + gap) - gap).max(0);
        let right_w = sc(6)
            + end_pad
            + clock_w()
            + sc(4)
            + sc(32) * power_keys().len() as i32
            + sc(4)
            + sys_w()
            + monitor::width()
            + widgets::width()
            + sc(24) * tray_count() as i32
            + sc(8);
        let min_w = (left_w + right_w + sc(60)).min(cx);
        let max_w = (cx - sc(24)).max(min_w);
        let w = dock_ideal_width(left_w, icons_w, right_w, sc(12), min_w, max_w);
        (left + dock_x(cx, w, opt(Opt::DockAlign), sc(8)), w)
    } else {
        (left, cx)
    }
}
/// Screen y of the bar's current top edge, slid away by the show/hide animation.
unsafe fn bar_y() -> i32 {
    if at_top() { bar_top() - bar_off() } else { bar_top() + bar_off() }
}
/// Screen y of a popup of height `h` next to the bar: above it, or below it when the bar is at the top.
unsafe fn pop_y(h: i32) -> i32 {
    if vert() { usable_screen().3 - sc(8) - h } else if at_top() { bar_top() + bar_h() + sc(8) } else { bar_top() - sc(8) - h }
}
const GOOD: u32 = winrust_common::style::GOOD;
const BAD: u32 = winrust_common::style::BAD;
const WARN: u32 = winrust_common::style::WARN;
const DOCK_READY: &str = concat!("WinRust.Dock.Ready.", env!("CARGO_PKG_VERSION"));
const CALLBACK: u32 = WM_APP + 1;
const WM_MOUSELEAVE: u32 = 0x02A3; // not exported under the enabled features
const NO_WINDOW: u32 = 0x0800_0000;
const BAR_H: i32 = 40;
// hit-test results. Buttons (Start, pins, windows) are >= 0 in left-to-right order; tray apps are TAPP + index.
const NONE: i32 = -1;
const SEARCH: i32 = -10;
const TASKVIEW: i32 = -14; // Task View button (virtual desktops), right of search (#83)
const CLOCK: i32 = -4;
const LANG: i32 = -6;
const WIFI_I: i32 = -7;
const VOL_I: i32 = -8;
const BAT_I: i32 = -9;
const TAPP: i32 = -1000;
const SHOWDESK: i32 = -13; // the thin strip right of the clock: show desktop (#87)
const GEAR: i32 = -12; // the gear at the left end: the bar's settings window
const GEAR_X: (i32, i32) = (6, 36); // its left edge and width, before scaling (sc() is applied where used)
const POW_R: i32 = -15; // Restart button next to the clock (#173)
const POW_S: i32 = -16; // Shut down button
const PERFORMANCE: i32 = -18;
const KEYB: i32 = -17; // touch keyboard button, in the same pill (#195)
// The right group: the language label, then one pill with the wifi, the volume and (on a laptop) the battery with its
// percentage. layout() adds these up and paint() draws them at the same offsets, so the group is as wide as it draws.
const SYS_LANG: i32 = 42; // the language label's slot
const SYS_WIFI: i32 = 32; // the wifi icon's slot
const SYS_VOL: i32 = 22; // the volume glyph
const SYS_BAT_W: i32 = 22; // the battery itself
const SYS_BAT_PCT: i32 = 40; // the percentage next to it
const SYS_BAT: i32 = SYS_BAT_W + 8 + SYS_BAT_PCT; // 70: the battery and the percentage
const SYS_END: i32 = 2; // air after the last icon, inside the pill
const CLOCK_PAD: i32 = 10; // air on each side of the clock block
const CLOCK_MIN: i32 = 72; // a short date ("1/1/2026") must not make the block hug its edges
const SYS_GRP: i32 = -11; // hover key of the one pill around wifi + volume + battery (they open the same panel)
const ALT_TAB: u32 = WM_APP + 11; // posted by the keyboard hook: Alt+Tab (wp 1 = Shift held: backwards)
const ALT_UP: u32 = WM_APP + 12; // posted by the keyboard hook: Alt released while switching (wp 1 = Esc: cancel)
static SWITCHING: AtomicBool = AtomicBool::new(false); // Alt+Tab switcher open (the hook thread reads it)
static FULLSCREEN: AtomicBool = AtomicBool::new(false);
static DESK_HIDE: AtomicBool = AtomicBool::new(false); // the desktop in front and the pointer away from the bar for 2 s
static BAR: AtomicIsize = AtomicIsize::new(0); // the bar window, for the hook thread
const WIN_NUM: u32 = WM_APP + 15; // posted by the keyboard hook: Win+1..9 (wp 0..8) = the n-th button of the bar
const WIN_X: u32 = WM_APP + 17; // posted by the keyboard hook: Win+X = our power-user menu (start_menu)
const TOAST: u32 = WM_APP + 20; // posted by notif::poll: new notifications wait in notif::FRESH
const LIVE_BG_MSG: u32 = WM_APP + 21; // posted by background Magnification worker when new blurred strip is ready
const NEXT_LANG: u32 = WM_APP + 16; // posted by the keyboard hook: Win+Space with no explorer (wp 1 = Shift held: previous layout)
const TILE_WINDOWS: u32 = WM_APP + 19; // posted by the keyboard hook: Ctrl+Alt+T
const VOLKEY: u32 = WM_APP + 14; // posted by the keyboard hook: a volume key (wp 0 up, 1 down, 2 mute)
const WIN_V: u32 = WM_APP + 18; // posted by the keyboard hook: Win+V with no explorer (our clipboard history, #171)
const SNIP: u32 = WM_APP + 13; // posted by the keyboard hook: PrtSc / Win+Shift+S with no explorer to handle them
static EXPLORER_UP: AtomicBool = AtomicBool::new(true); // explorer's taskbar exists (it handles PrtSc itself then); refreshed by the bar

struct Pin {
    lnk: Vec<u16>,
    target: String, // lower-case exe path, "" if unknown
    args: String,   // what the shortcut passes to it (browser profile), "" if none
    aumid: String,  // lower-case AppUserModelID the shortcut carries (a browser profile's own, #132), "" if none
    icon: HICON,
}
struct Btn {
    pin: Option<usize>,
    wins: Vec<HWND>,
    icon: HICON, // the window's icon for unpinned buttons, looked up on refresh, not every animation frame
    mon: isize, // the other monitor whose bar alone shows it; 0 = primary
}

/// One notification-area icon, as an app registered it through Shell_NotifyIcon (we own the "Shell_TrayWnd" they talk to).
struct TIcon {
    hwnd: HWND, // the app's callback window
    uid: u32,
    guid: [u8; 16], // zero unless the app identifies the icon by GUID
    icon: HICON,    // our own copy
    tone: Cell<Option<tray_contrast::Tone>>,
    cb: u32,        // uCallbackMessage
    ver: u32,       // NIM_SETVERSION value; >= 4 means the NOTIFYICON_VERSION_4 message format
    hidden: bool,
    tip: String,
    key: String, // owner exe file name, lower-case: what the "keep on the bar" choice is stored under
}
const WM_COPYDATA: u32 = 0x4A;
#[repr(C)]
struct Cds {
    dw: usize,
    cb: u32,
    p: *const u8,
}
static USAGE: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None); // launches per shortcut name, lower-case

fn appdata_file(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(name)
}

/// The bar's small settings: a number in a file of its own, 0 = the default. Read once, the paint code asks for them all the time.
#[derive(Clone, Copy)]
pub(crate) enum Opt { NoSearch, NoTaskView, NoGear, Keyboard, BigAltTab, HideDelay, SearchPill, FontPct, NoToasts, NoAltHover, ClickPreview, OwnMonitor, PrtScRegion, DockAlign, DockGap, IconCompact, ShowWindowsBar, ShowStart, NoMagnify, SystemStartPosition, GlassMode, StartTaskbar, NoPerformance, NoCpuSensor, DesktopRetry }
pub(crate) const OPTS: [(Opt, &str); 25] = [
    (Opt::NoSearch, "topbar-no-search.txt"),
    (Opt::NoTaskView, "topbar-no-taskview.txt"),
    (Opt::NoGear, "topbar-no-gear.txt"),
    (Opt::Keyboard, "topbar-keyboard.txt"),
    (Opt::BigAltTab, "topbar-big-alttab.txt"),
    (Opt::HideDelay, "topbar-hide-delay.txt"),
    (Opt::SearchPill, "topbar-search-pill.txt"),
    (Opt::FontPct, "topbar-font-percent.txt"),
    (Opt::NoToasts, "topbar-no-toasts.txt"),
    (Opt::NoAltHover, "topbar-no-alttab-hover.txt"),
    (Opt::ClickPreview, "topbar-click-preview.txt"),
    (Opt::OwnMonitor, "topbar-own-monitor.txt"),
    (Opt::PrtScRegion, "topbar-prtsc-region.txt"),
    (Opt::DockAlign, "topbar-dock-align.txt"),
    (Opt::DockGap, "topbar-dock-gap.txt"),
    (Opt::IconCompact, "topbar-icon-compact.txt"),
    (Opt::ShowWindowsBar, "topbar-show-windows-bar.txt"),
    (Opt::ShowStart, "topbar-show-start.txt"),
    (Opt::NoMagnify, "topbar-no-magnify.txt"),
    (Opt::SystemStartPosition, "topbar-system-start-position.txt"),
    (Opt::GlassMode, "topbar-glass-mode.txt"),
    (Opt::StartTaskbar, "topbar-start-taskbar.txt"),
    (Opt::NoPerformance, "topbar-no-performance.txt"),
    (Opt::NoCpuSensor, "topbar-no-cpu-sensor.txt"),
    (Opt::DesktopRetry, "topbar-win-d-retry.txt"),
];
static OPT_VALS: std::sync::OnceLock<[std::sync::atomic::AtomicU32; OPTS.len()]> = std::sync::OnceLock::new();

fn opt_vals() -> &'static [std::sync::atomic::AtomicU32; OPTS.len()] {
    OPT_VALS.get_or_init(|| OPTS.map(|(_, f)| std::fs::read_to_string(appdata_file(f)).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0).into()))
}

pub(crate) fn opt(o: Opt) -> u32 {
    opt_vals()[o as usize].load(Relaxed)
}

fn save_option(path: PathBuf, value: u32) -> bool {
    let result = if value == 0 {
        std::fs::remove_file(path).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
    } else {
        std::fs::write(path, value.to_string())
    };
    i18n::style::record_save_result(result.is_ok())
}

pub(crate) fn set_opt(o: Opt, v: u32) {
    if save_option(appdata_file(OPTS[o as usize].1), v) {
        opt_vals()[o as usize].store(v, Relaxed);
    }
}

fn uses(name: &str) -> u32 {
    USAGE
        .lock()
        .unwrap()
        .get_or_insert_with(|| std::fs::read_to_string(appdata_file("topbar-usage.txt")).unwrap_or_default().lines().filter_map(|l| l.rsplit_once('\t')).filter_map(|(k, n)| Some((k.to_string(), n.parse().ok()?))).collect())
        .get(name)
        .copied()
        .unwrap_or(0)
}
/// Counts one launch of the shortcut at `path` (by file name, so the same app pinned and in Start counts together).
fn bump(path: &str) {
    bump_name(&std::path::Path::new(path).file_stem().unwrap_or_default().to_string_lossy());
}
/// Counts one launch of the app called `name` (Start search ranks by it).
fn bump_name(name: &str) {
    let name = name.to_lowercase();
    uses(&name); // loads the file first
    let mut g = USAGE.lock().unwrap();
    let m = g.as_mut().unwrap();
    *m.entry(name).or_insert(0) += 1;
    let _ = std::fs::write(appdata_file("topbar-usage.txt"), m.iter().map(|(k, n)| format!("{k}\t{n}\n")).collect::<String>());
}
fn lnk_uses(lnk: &std::path::Path) -> u32 {
    uses(&lnk.file_stem().unwrap_or_default().to_string_lossy().to_lowercase())
}

thread_local! {
    static HOST: Cell<HWND> = const { Cell::new(null_mut()) };
    static SKIP: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) }; // windows their app took off the taskbar (ITaskbarList::DeleteTab)
    static TIPWND: Cell<HWND> = const { Cell::new(null_mut()) };
    static SWWND: Cell<HWND> = const { Cell::new(null_mut()) }; // the Alt+Tab switcher
    static SW: RefCell<(Vec<HWND>, usize)> = const { RefCell::new((Vec::new(), 0)) }; // its windows (z-order) and selection
    static TIP: RefCell<String> = const { RefCell::new(String::new()) };
    static PINS: RefCell<Vec<Pin>> = const { RefCell::new(Vec::new()) };
    static BTNS: RefCell<Vec<Btn>> = const { RefCell::new(Vec::new()) }; // [0] is always Start (pin None, no wins)
    static BUTTON_ORDER: RefCell<Vec<DragButton>> = const { RefCell::new(Vec::new()) };
    static TAPPS: RefCell<Vec<TIcon>> = const { RefCell::new(Vec::new()) };
    static SHOWN: RefCell<Option<Vec<String>>> = const { RefCell::new(None) }; // tray icons kept on the bar (by exe); None = none: every tray icon lives in the chevron flyout
    static TRAYFLY: Cell<HWND> = const { Cell::new(null_mut()) };
    static TF_ANIM: Cell<(u64, i32, i32)> = const { Cell::new((0, 0, 0)) }; // tray flyout: when it opened, its final x, y
    static FHOT: Cell<i32> = const { Cell::new(-1) };
    static HOT: Cell<i32> = const { Cell::new(NONE) };
    static ORDER: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) }; // unpinned windows in the order their buttons were added
    static HV: RefCell<HashMap<i32, (f32, u64)>> = RefCell::new(HashMap::new()); // hover fade per element: (0..1, last update ms)
    static BUSY: Cell<bool> = const { Cell::new(false) }; // a fade is still running: the painter asks for another frame
    static BAR_P: Cell<f32> = const { Cell::new(0.0) }; // bar slide: 0 = off screen, 1 = in place
    static BAR_T: Cell<u64> = const { Cell::new(0) };
    static BAR_ANIM_DIR: Cell<i8> = const { Cell::new(0) }; // 1 showing, -1 hiding, 0 idle
    static DESK_T: Cell<u64> = const { Cell::new(0) }; // last moment the bar had a reason to stay on the desktop
    static SCALE: Cell<f32> = const { Cell::new(1.0) };
    static FS_WND: Cell<isize> = const { Cell::new(0) }; // the window last seen fullscreen (fullscreen_now)
    static FS_OFF: Cell<u64> = const { Cell::new(0) }; // when a fullscreen window was last missing, ms (0 = it is there)
    static OLD_STATE: Cell<usize> = const { Cell::new(ABS_ALWAYSONTOP as usize) };
    static BAT: Cell<(i32, bool)> = const { Cell::new((-1, false)) }; // (percent or -1 = no battery, on AC)
    static VOL: Cell<(i32, bool)> = const { Cell::new((-1, false)) }; // (percent or -1 = unknown, muted)
    static WIFI: Cell<i32> = const { Cell::new(-1) }; // signal quality 0..100, -1 = not on wifi
    static INET: Cell<bool> = const { Cell::new(true) }; // Windows sees a way to the internet (any adapter)
    static TICK: Cell<u32> = const { Cell::new(0) };
    static TB_MSG: Cell<u32> = const { Cell::new(0) }; // "TaskbarCreated"
    static SH_MSG: Cell<u32> = const { Cell::new(0) }; // "SHELLHOOK": window events for the shell (we are the shell hook window without explorer)
    static EXP_TRAY: Cell<HWND> = const { Cell::new(null_mut()) }; // explorer's taskbar we registered with
    static FLASH: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) }; // windows asking for attention (FlashWindowEx) until activated (#129)
    static APP_FG: Cell<HWND> = const { Cell::new(null_mut()) }; // last foreground window that is not ours: the language button acts on it
    static LANG_TRY: Cell<(u32, usize, usize)> = const { Cell::new((0, 0, 0)) }; // (thread, layout before, layout asked for) of the last switch, checked by timer 7
    static BAR_WORK: Cell<(i32, i32, i32, i32)> = const { Cell::new((-1, -1, -1, -1)) }; // last work area reserved by place()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn sc(v: i32) -> i32 {
    (v as f32 * SCALE.get()) as i32
}
/// Taskbar symbols use the chosen size; slots and hit targets stay unchanged.
fn icon_sc(v: i32) -> i32 {
    sc((v as f32 * i18n::style::icon_size() as f32 / 100.0).round() as i32).max(1)
}
fn bar_h() -> i32 {
    let d = [-6, 0, 8][i18n::style::bar_size() as usize % 3]; // small / normal / large
    if glass_magnify() { sc(48 + d) } else if vert() { sc(60 + d) } else { sc(BAR_H + d) }
}
/// The width of the right group: exactly what paint() draws at those offsets. A wider slot was a hole between the
/// volume icon and the clock (and a click on empty space opened the battery panel).
fn sys_w() -> i32 {
    sc(SYS_LANG + SYS_WIFI + SYS_VOL + SYS_END + if BAT.get().0 >= 0 { SYS_BAT } else { 0 })
}
/// Width and height of `s` in the font `f` of `dc`.
unsafe fn text_size(dc: HDC, f: HFONT, s: &str) -> (i32, i32) {
    SelectObject(dc, f);
    let w = wide(s);
    let mut sz: SIZE = zeroed();
    GetTextExtentPoint32W(dc, w.as_ptr(), w.len() as i32 - 1, &mut sz);
    (sz.cx, sz.cy)
}
thread_local! {
    // The clock uses TIME_NOSECONDS. Width is needed on every hover frame.
    static CLOCK_TEXT: RefCell<Option<([u16; 5], ClockText)>> = const { RefCell::new(None) };
    static CLOCK_WIDTH: Cell<Option<([u16; 5], u64, i32)>> = const { Cell::new(None) };
}

fn clock_minute(t: &SYSTEMTIME) -> [u16; 5] {
    [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute]
}

fn clock_w() -> i32 {
    unsafe {
        let [_, f_small, _, f_bold] = bar_fonts();
        let font_key = FONTS.get().1;
        let mut t = zeroed();
        GetLocalTime(&mut t);
        let minute = clock_minute(&t);
        if let Some((when, fonts, width)) = CLOCK_WIDTH.get()
            && (when, fonts) == (minute, font_key)
        {
            return width;
        }
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() { return sc(CLOCK_MIN); }
        let (tm, dt) = &*clock_text_at(&t);
        let tw = text_size(dc, f_bold, &tm).0;
        let dw = text_size(dc, f_small, &dt).0;
        DeleteDC(dc);
        let width = clock_cell_w(tw, dw);
        if tw > 0 && dw > 0 {
            CLOCK_WIDTH.set(Some((minute, font_key, width)));
        }
        width
    }
}
/// The cell of the clock: the wider of its two lines plus the same air on both sides.
fn clock_cell_w(tw: i32, dw: i32) -> i32 {
    (tw.max(dw) + 2 * sc(CLOCK_PAD)).max(sc(CLOCK_MIN))
}
/// Screen y of the bar's top edge when it is in place (bottom of the primary monitor, or its top in the tiling style).
unsafe fn bar_top() -> i32 {
    let (_, top, _, bottom) = usable_screen();
    edge_coord(top, bottom, bar_h(), dock_gap(), at_top())
}

// ---------- taskbar / appbar ----------

const FCELL: i32 = 38;

/// (columns, window width, window height) for the current number of icons.
fn fly_size() -> (usize, i32, i32) {
    let n = over_idx().len().max(1);
    let cols = n.clamp(4,6);
    (cols, sc(FCELL) * cols as i32 + sc(16), sc(FCELL) * n.div_ceil(cols) as i32 + sc(16) + sc(26))
}

unsafe fn fly_bounds() -> (i32,i32,i32,i32) {
    let (_, fw, fh) = fly_size();
    let (bx, bw) = bar_x_w();
    let (l,t,r,b) = usable_screen();
    let cx = if vert() { t + layout(axis_len()).apps.0 } else { bx + layout(bw).apps.0 } + sc(12);
    let (x,y) = if vert() { (side_x(fw),cx-fh/2) } else { (cx-fw/2,pop_y(fh)) };
    (x.min(r-fw-sc(8)).max(l+sc(8)),y.min(b-fh-sc(8)).max(t+sc(8)),fw,fh)
}

unsafe fn refresh_flyout() {
    let w = TRAYFLY.get();
    if w.is_null() || IsWindowVisible(w)==0 {return;}
    let (x,y,fw,fh)=fly_bounds();
    let mut r=RECT::default();
    if GetWindowRect(w,&mut r)!=0 && (r.right-r.left!=fw || r.bottom-r.top!=fh) {
        TF_ANIM.set((TF_ANIM.get().0,x,y));
        SetWindowRgn(w, CreateRoundRectRgn(0,0,fw+1,fh+1,rr(12),rr(12)),1);
        SetWindowPos(w,null_mut(),x,y,fw,fh,SWP_NOACTIVATE|SWP_NOZORDER);
    }
    InvalidateRect(w,null(),0);
}

unsafe fn fly_toggle() {
    let w = TRAYFLY.get();
    if IsWindowVisible(w) != 0 {
        ShowWindow(w, SW_HIDE);
        InvalidateRect(BAR.load(Relaxed) as HWND, null(), 0); // the bar's chevron turns with it
        return;
    }
    KillTimer(w, 2);
    let (x,y,fw,fh) = fly_bounds();
    FHOT.set(-1);
    SetWindowRgn(w, CreateRoundRectRgn(0, 0, fw + 1, fh + 1, rr(12), rr(12)), 1);
    TF_ANIM.set((now_ms(), x, y));
    SetLayeredWindowAttributes(w, 0, 0, LWA_ALPHA); // tf_step fades it in
    SetWindowPos(w, HWND_TOPMOST, x, y + tf_slide(0.0), fw, fh, SWP_SHOWWINDOW);
    InvalidateRect(BAR.load(Relaxed) as HWND, null(), 0); // the bar's chevron turns with it
    SetTimer(w, 1, 15, None);
    overflow::refresh();
    SetForegroundWindow(w); // so that WM_ACTIVATE tells us when the user clicks elsewhere
}

/// How far the tray flyout still is from its place at opening progress `e` (0..1): it rises toward the bar's far side.
unsafe fn tf_slide(e: f32) -> i32 {
    let d = ((1.0 - e) * sc(14) as f32) as i32;
    if at_top() { -d } else { d }
}

/// Opening progress 0..1 of the tray flyout, eased, and of its icon `n` (each one starts 25 ms after the previous).
unsafe fn tf_progress(n: i32) -> f32 {
    let age = now_ms().saturating_sub(TF_ANIM.get().0) as f32;
    ease(((age - 25.0 * n as f32) / 200.0).clamp(0.0, 1.0))
}

unsafe extern "system" fn fly_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let cell_at = |lp: LPARAM| -> i32 {
        let (x, y) = ((lp & 0xffff) as i16 as i32 - sc(8), ((lp >> 16) & 0xffff) as i16 as i32 - sc(8));
        let (cols, _, _) = fly_size();
        let n = over_idx().len() as i32;
        if x < 0 || y < 0 || x >= sc(FCELL) * cols as i32 {
            return -1;
        }
        let i = (y / sc(FCELL)) * cols as i32 + x / sc(FCELL);
        if i < n { i } else { -1 }
    };
    if msg != 0 && msg == i18n::style::msg() {
        i18n::style::reload();
        evict_gp_font_cache();
        if ICON_LOAD_PX.get() != icon_load_px() {
            reload_icons();
        }
        if !glass_magnify() {
            MAG_ON.set(false);
            MAG_P.set(0.0);
        }
        InvalidateRect(hwnd, null(), 0);
        return 0;
    }
    match msg {
        WM_SHOWWINDOW if wp == 0 => {
            overflow::cancel_if_loading();
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let wdc = BeginPaint(hwnd, &mut ps);
            let mut r: RECT = zeroed();
            GetClientRect(hwnd, &mut r);
            // drawn off screen first: painting every animation frame straight to the window flickered (#199)
            let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, r.right, r.bottom));
            let screen_bmp = SelectObject(dc, bmp);
            fill(dc, r, pal().line, sc(12));
            fill(dc, RECT { left: 1, top: 1, right: r.right - 1, bottom: r.bottom - 1 }, pal().bg, sc(12));
            let (cols, _, _) = fly_size();
            let f = tip_font();
            let of = SelectObject(dc, f);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, pal().dim);
            let mut tip = String::new();
            let over = over_idx();
            TAPPS.with_borrow(|t| {
                for (n, ti) in over.iter().map(|&i| &t[i]).enumerate() {
                    let (x, y) = (sc(8) + (n % cols) as i32 * sc(FCELL), sc(8) + (n / cols) as i32 * sc(FCELL));
                    if FHOT.get() == n as i32 {
                        fill(dc, RECT { left: x, top: y, right: x + sc(FCELL), bottom: y + sc(FCELL) }, pal().hover, sc(6));
                        tip = ti.tip.clone();
                    }
                    if !ti.icon.is_null() {
                        // 16 logical px, the small-icon size apps make theirs for: any other size gets resampled and blurs
                        let bg = if FHOT.get() == n as i32 { pal().hover } else { pal().bg };
                        tray_contrast::draw(dc, ti, x + sc(19) - sc(16) / 2, y + sc(18) - sc(16) / 2, sc(16), bg, sc(4));
                    }
                }
            });
            if tip.is_empty() {
                tip = if over.is_empty() && overflow::loading() {
                    t!("Загрузка…","Loading…",ja:"読み込み中…",pt:"Carregando…",zh:"正在加载…").into()
                } else if over.is_empty() {
                    t!("Нет значков","No icons. Click to retry",ja:"アイコンなし",pt:"Sem ícones",zh:"未收到图标，点击重试").into()
                } else {
                    t!("Область уведомлений","Notification icons",ja:"通知アイコン",pt:"Área de notificação",zh:"托盘图标").into()
                };
            }
            let mut tr = RECT { left: sc(10), top: r.bottom - sc(26), right: r.right - sc(10), bottom: r.bottom - sc(4) };
            DrawTextW(dc, wide(&tip).as_ptr(), -1, &mut tr, DT_LEFT | DT_NOPREFIX | DT_SINGLELINE | DT_END_ELLIPSIS | DT_VCENTER);
            SelectObject(dc, of);
            DeleteObject(f);
            BitBlt(wdc, 0, 0, r.right, r.bottom, dc, 0, 0, SRCCOPY);
            SelectObject(dc, screen_bmp);
            DeleteObject(bmp);
            DeleteDC(dc);
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            if FHOT.replace(cell_at(lp)) != cell_at(lp) {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_MOUSELEAVE => {
            FHOT.set(-1);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            if !LEGACY_TASKBAR && msg == WM_LBUTTONDOWN && over_idx().is_empty() {
                overflow::refresh();
                refresh_flyout();
                return 0;
            }
            let i = cell_at(lp);
            let ti = over_idx().get(i.max(0) as usize).and_then(|&k| TAPPS.with_borrow(|t| t.get(k).map(|x| ((x.hwnd, x.uid, x.cb, x.ver), x.key.clone()))));
            if let (true, Some((t, key))) = (i >= 0, ti) {
                if msg == WM_MBUTTONDOWN {
                    toggle_shown(&key);
                    refresh_flyout();
                    let bar = BAR.load(Relaxed) as HWND;
                    sync_dock_size(bar);
                    InvalidateRect(bar,null(),0);
                } else {
                    // Keep the cell under the pointer for apps that only open on double-click.
                    // Activation by the first click still dismisses the panel immediately.
                    let left = msg == WM_LBUTTONDOWN;
                    let double = tray_click(t, left);
                    if !left || double || SetTimer(hwnd, 2, GetDoubleClickTime() + 30, None) == 0 {
                        ShowWindow(hwnd, SW_HIDE);
                        InvalidateRect(BAR.load(Relaxed) as HWND, null(), 0);
                    }
                }
            }
            0
        }
        WM_TIMER | WM_KEYDOWN | WM_ACTIVATE
            if (msg == WM_TIMER && wp == 2)
                || (msg == WM_KEYDOWN && wp == VK_ESCAPE as usize)
                || (msg == WM_ACTIVATE && wp & 0xffff == 0) => {
            KillTimer(hwnd, 2);
            ShowWindow(hwnd, SW_HIDE);
            InvalidateRect(BAR.load(Relaxed) as HWND, null(), 0); // the bar's chevron turns with it
            0
        }
        WM_TIMER => {
            let (_, x, y) = TF_ANIM.get();
            let e = tf_progress(0);
            SetLayeredWindowAttributes(hwnd, 0, (255.0 * e) as u8, LWA_ALPHA);
            SetWindowPos(hwnd, null_mut(), x, y + tf_slide(e), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            InvalidateRect(hwnd, null(), 0);
            if e >= 1.0 {
                KillTimer(hwnd, 1);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ---------- tray tooltip: a small popup under the icon after the mouse rests on it ----------

unsafe fn tip_font() -> HFONT {
    CreateFontW(-sc(12), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide(ui_face()).as_ptr())
}

unsafe extern "system" fn tip_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg != WM_PAINT {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let mut ps: PAINTSTRUCT = zeroed();
    let dc = BeginPaint(hwnd, &mut ps);
    let mut r: RECT = zeroed();
    GetClientRect(hwnd, &mut r);
    fill(dc, r, pal().line, sc(8));
    fill(dc, RECT { left: 1, top: 1, right: r.right - 1, bottom: r.bottom - 1 }, pal().bg, sc(8));
    let f = tip_font();
    let of = SelectObject(dc, f);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, pal().text);
    let mut tr = RECT { left: sc(8), top: sc(5), right: r.right - sc(8), bottom: r.bottom - sc(5) };
    TIP.with_borrow(|s| DrawTextW(dc, wide(s).as_ptr(), -1, &mut tr, DT_LEFT | DT_NOPREFIX | DT_WORDBREAK));
    SelectObject(dc, of);
    DeleteObject(f);
    EndPaint(hwnd, &ps);
    0
}

/// Tooltip text of a bar element ("" = none).
unsafe fn tip_text(h: i32) -> String {
    match h {
        SEARCH => "Search".into(),
        TASKVIEW => t!("Представление задач", "Task View", ja: "タスク ビュー", pt: "Visão de Tarefas").into(),
        POW_R => t!("Перезагрузка", "Restart", ja: "再起動", pt: "Reiniciar", zh: "重启").into(),
        POW_S => t!("Завершение работы", "Shut down", ja: "シャットダウン", pt: "Desligar", zh: "关机").into(),
        PERFORMANCE => performance::title().into(),
        KEYB => t!("Сенсорная клавиатура", "Touch keyboard", ja: "タッチ キーボード", pt: "Teclado virtual", zh: "触摸键盘").into(),
        0 => "Start".into(),
        TAPP => t!("Скрытые значки", "Hidden icons", ja: "隠れているインジケーター", pt: "Ícones ocultos", zh: "显示隐藏的图标").into(),
        GEAR => t!("Настройки панели", "Bar settings", ja: "バーの設定", pt: "Configurações da barra", zh: "任务栏设置").into(),
        SHOWDESK => t!("Показать рабочий стол", "Show desktop", ja: "デスクトップを表示", pt: "Mostrar a área de trabalho", zh: "显示桌面").into(),
        CLOCK => {
            let mut t: SYSTEMTIME = zeroed();
            GetLocalTime(&mut t);
            let mut b = [0u16; 80];
            let n = GetDateFormatW(0x0400, 2, &t, null(), b.as_mut_ptr(), 80).max(1) as usize - 1; // DATE_LONGDATE
            String::from_utf16_lossy(&b[..n])
        }
        LANG => tf!("Язык ввода: {}", "Input language: {}", ja: "入力言語: {}", pt: "Idioma de entrada: {}", zh: "输入语言：{}", layout_names(layouts().1).0),
        WIFI_I => match net() {
            Link::Wifi(q) => tf!("Wi‑Fi · сигнал {q}%", "Wi‑Fi · signal {q}%", ja: "Wi‑Fi · 信号 {q}%", pt: "Wi‑Fi · sinal {q}%", zh: "Wi‑Fi · 信号 {q}%"),
            Link::NoInternet(_) => t!("Wi‑Fi подключён, но интернета нет", "Wi‑Fi connected, no internet", ja: "Wi‑Fi 接続済み、インターネットなし", pt: "Wi‑Fi conectado, sem internet", zh: "Wi‑Fi 已连接，无 Internet").into(),
            Link::Cable => t!("Интернет по кабелю", "Internet over a cable", ja: "有線のインターネット", pt: "Internet por cabo", zh: "有线网络").into(),
            Link::Offline => t!("Нет подключения к сети", "Not connected", ja: "未接続", pt: "Não conectado", zh: "未连接").into(),
        },
        VOL_I => vol_tip(),
        BAT_I => match BAT.get() {
            (p, ac) if p >= 0 => format!("Battery {p}%{}", if ac { " · plugged in" } else { "" }),
            _ => String::new(),
        },
        t if t > TAPP && t < TAPP + 100 => bar_idx().get((t - TAPP - 1) as usize).and_then(|&i| TAPPS.with_borrow(|t| t.get(i).map(|i| i.tip.clone()))).unwrap_or_default(),
        i if i >= 1 => {
            let (wins, lnk) = BTNS.with_borrow(|b| b.get(i as usize).map(|b| (b.wins.clone(), b.pin.and_then(|p| PINS.with_borrow(|p2| p2.get(p).map(|x| wstr_of(&x.lnk))))))).unwrap_or_default();
            let title = |w: HWND| {
                let mut b = [0u16; 256];
                let n = GetWindowTextW(w, b.as_mut_ptr(), 256).max(0) as usize;
                String::from_utf16_lossy(&b[..n])
            };
            match (wins.first(), lnk) {
                (Some(&w), _) if wins.len() > 1 => format!("{}  (+{})", title(w), wins.len() - 1),
                (Some(&w), _) => title(w),
                (None, Some(l)) => std::path::Path::new(&l).file_stem().unwrap_or_default().to_string_lossy().into(),
                _ => String::new(),
            }
        }
        _ => String::new(),
    }
}

fn vol_tip() -> String {
    match VOL.get() {
        (v, false) if v >= 0 => tf!("Громкость {v}%", "Volume {v}%", ja: "音量 {v}%", pt: "Volume {v}%", zh: "音量 {v}%"),
        (_, true) => t!("Без звука", "Muted", ja: "消音", pt: "Sem áudio", zh: "已静音").into(),
        _ => t!("Громкость", "Volume", ja: "音量", pt: "Volume", zh: "音量").into(),
    }
}

/// Shows `s` in a small rounded popup above the bar, centered on screen x `cx`.
unsafe fn show_tip(s: String, cx: i32) {
    let tw = TIPWND.get();
    if s.is_empty() || tw.is_null() {
        return;
    }
    let (dc, f) = (GetDC(tw), tip_font());
    let of = SelectObject(dc, f);
    let mut r = RECT { left: 0, top: 0, right: sc(280), bottom: 0 };
    DrawTextW(dc, wide(&s).as_ptr(), -1, &mut r, DT_CALCRECT | DT_NOPREFIX | DT_WORDBREAK);
    SelectObject(dc, of);
    DeleteObject(f);
    ReleaseDC(tw, dc);
    let (w, h) = (r.right + sc(16), r.bottom + sc(10));
    TIP.set(s);
    SetWindowRgn(tw, CreateRoundRectRgn(0, 0, w + 1, h + 1, rr(8), rr(8)), 1);
    if vert() {
        let y = (cx - h / 2).min(GetSystemMetrics(SM_CYSCREEN) - h - sc(4)).max(sc(4));
        SetWindowPos(tw, HWND_TOPMOST, side_x(w), y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        InvalidateRect(tw, null(), 1);
        return;
    }
    let x = (cx - w / 2).min(GetSystemMetrics(SM_CXSCREEN) - w - sc(4)).max(sc(4));
    let mag_gap = if glass_magnify() { sc(34) } else { 0 };
    SetWindowPos(
        tw,
        HWND_TOPMOST,
        x,
        if at_top() { bar_top() + bar_h() - bar_off() + sc(6) + mag_gap } else { bar_top() + bar_off() - h - sc(6) - mag_gap },
        w,
        h,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    InvalidateRect(tw, null(), 1);
}

// ---------- Alt+Tab switcher: a grid of the open windows with live previews, most recently used first (#92) ----------

const SW_CLIP_TIMER: usize = 9;

thread_local! {
    static SW_MON: Cell<RECT> = const { Cell::new(RECT { left: 0, top: 0, right: 0, bottom: 0 }) }; // the monitor it is shown on
    static SW_CARDS: RefCell<(Vec<RECT>, Vec<isize>)> = const { RefCell::new((Vec::new(), Vec::new())) }; // card rects, DWM previews
    // where the pointer was when the switcher opened: a window appearing under a still pointer gets a WM_MOUSEMOVE,
    // which must not pick the card under it (#183, #116); None once the pointer really moved
    static SW_PT: Cell<Option<(i32, i32)>> = const { Cell::new(None) };
    // a game's cursor clip when the switcher opened, and its window: put back on close when we return to it
    static SW_CLIP: Cell<Option<(RECT, HWND)>> = const { Cell::new(None) };
}

unsafe fn cursor() -> (i32, i32) {
    let mut p: POINT = zeroed();
    GetCursorPos(&mut p);
    (p.x, p.y)
}

/// A clip smaller than the whole virtual desktop: a game (or another app) has confined the pointer.
unsafe fn clipped(c: &RECT) -> bool {
    c.left > GetSystemMetrics(SM_XVIRTUALSCREEN)
        || c.top > GetSystemMetrics(SM_YVIRTUALSCREEN)
        || c.right < GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN)
        || c.bottom < GetSystemMetrics(SM_YVIRTUALSCREEN) + GetSystemMetrics(SM_CYVIRTUALSCREEN)
}

unsafe fn alt_tab(back: bool) {
    let sw = SWWND.get();
    if IsWindowVisible(sw) == 0 {
        let mut v: Vec<HWND> = Vec::new();
        EnumWindows(Some(collect), &mut v as *mut _ as LPARAM); // z-order: the active window first, then the one before it
        // per monitor: only the windows on the active window's monitor (when there is another one to switch to), shown on that monitor
        let mut mon = RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: GetSystemMetrics(SM_CYSCREEN) };
        if i18n::style::alttab_per_monitor() && !v.is_empty() {
            let of = |w: HWND| MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST);
            let m0 = of(v[0]);
            let mut mi: MONITORINFO = zeroed();
            mi.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(m0, &mut mi) != 0 {
                let same: Vec<HWND> = v.iter().copied().filter(|&w| of(w) == m0).collect();
                if same.len() > 1 {
                    v = same;
                    mon = mi.rcMonitor;
                }
            }
        }
        let n = v.len();
        if n == 0 {
            return SWITCHING.store(false, Relaxed);
        }
        SW.set((v, if n == 1 { 0 } else if back { n - 1 } else { 1 }));
        SW_MON.set(mon);
        SW_PT.set(Some(cursor()));
        // a game in mouse-look clips the pointer to a pixel at its center and re-clips it while it keeps the focus, so the
        // pointer snaps back the moment it leaves the cards. Take the focus (as the system switcher does) so the game lets
        // the pointer go anywhere, and release the clip too in case it keeps it without the focus.
        let mut c: RECT = zeroed();
        let fg = GetForegroundWindow();
        SW_CLIP.set(None);
        if GetClipCursor(&mut c) != 0 && clipped(&c) {
            SW_CLIP.set(Some((c, fg)));
            ClipCursor(null());
            SetTimer(sw, SW_CLIP_TIMER, 10, None);
        }
        sw_layout(sw);
        if SW_CLIP.get().is_some() {
            let ex = GetWindowLongW(sw, GWL_EXSTYLE) as u32;
            SetWindowLongW(sw, GWL_EXSTYLE, (ex & !WS_EX_NOACTIVATE) as i32);
            force_fg(sw);
        }
    } else {
        SW.with_borrow_mut(|(v, i)| *i = if back { (*i + v.len() - 1) % v.len() } else { (*i + 1) % v.len() });
    }
    InvalidateRect(sw, null(), 0);
}

/// Sizes the switcher for its windows (centered on its monitor) and puts the live previews on the cards.
unsafe fn sw_layout(sw: HWND) {
    let mon = SW_MON.get();
    let (scr, sch) = (mon.right - mon.left, mon.bottom - mon.top);
    let pad = sc(thumbs::GAP) + sc(4);
    let wins = SW.with_borrow(|(v, _)| v.clone());
    let k = if opt(Opt::BigAltTab) != 0 { 5 } else { 3 }; // halves: bigger than the hover previews (#190)
    let (mut rects, tw, th) = thumbs::grid(wins.len(), scr * 9 / 10 - 2 * pad, sch * 8 / 10 - 2 * pad, sc(thumbs::CARD_W * k / 2), sc(thumbs::CARD_H * k / 2), sc(thumbs::GAP));
    rects.iter_mut().for_each(|r| *r = RECT { left: r.left + pad, top: r.top + pad, right: r.right + pad, bottom: r.bottom + pad });
    let (w, h) = (tw + 2 * pad, th + 2 * pad);
    SW_CARDS.with_borrow_mut(|(_, ids)| thumbs::unregister(sw, ids));
    SetWindowRgn(sw, CreateRoundRectRgn(0, 0, w + 1, h + 1, rr(18), rr(18)), 1);
    SetWindowPos(sw, HWND_TOPMOST, mon.left + (scr - w) / 2, mon.top + (sch - h) / 2, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    let ids = thumbs::register(sw, &wins, &rects);
    SW_CARDS.set((rects, ids));
}

/// Delete (or a click on ×) in the switcher: closes the selected window and takes it off the list.
unsafe fn alt_close() {
    let w = SW.with_borrow_mut(|(v, i)| {
        let w = v.get(*i).copied();
        if w.is_some() {
            v.remove(*i);
            *i = (*i).min(v.len().saturating_sub(1));
        }
        w
    });
    if let Some(w) = w {
        task_window::post_close(w);
    }
    if SW.with_borrow(|(v, _)| v.is_empty()) {
        alt_done(true);
        SWITCHING.store(false, Relaxed);
    } else {
        sw_layout(SWWND.get());
        InvalidateRect(SWWND.get(), null(), 0);
    }
}

/// Alt released: switch to the selected window (restored if minimized). Esc: just close.
unsafe fn alt_done(cancel: bool) {
    ShowWindow(SWWND.get(), SW_HIDE);
    KillTimer(SWWND.get(), SW_CLIP_TIMER);
    SW_CARDS.with_borrow_mut(|(r, ids)| {
        thumbs::unregister(SWWND.get(), ids);
        r.clear();
    });
    let (v, i) = SW.take();
    let target = v.get(i).copied().filter(|_| !cancel);
    if let Some(w) = target {
        if w as isize != FS_WND.get() {
            FS_LEFT.set(now_ms()); // the user left the fullscreen window: no settling wait (#269)
        }
        bring(w);
        let bar = BAR.load(Relaxed) as HWND;
        if !bar.is_null() {
            fs_update(bar);
        }
    }
    // we took the focus and made the switcher activatable because a game was clipping the pointer: put the style back,
    // return the focus to that game on Esc, and give it its mouse-look clip back when we stay on / return to it
    if let Some((c, fg)) = SW_CLIP.take() {
        let sw = SWWND.get();
        let ex = GetWindowLongW(sw, GWL_EXSTYLE) as u32;
        SetWindowLongW(sw, GWL_EXSTYLE, (ex | WS_EX_NOACTIVATE) as i32);
        if cancel {
            force_fg(fg);
        }
        if cancel || target == Some(fg) {
            ClipCursor(&c);
        }
    }
}

unsafe extern "system" fn sw_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xffff) as i16 as i32, (lp >> 16) as i16 as i32);
    let at = || SW_CARDS.with_borrow(|(r, _)| thumbs::card_at(r, x, y));
    if msg != 0 && msg == i18n::style::msg() {
        i18n::style::reload();
        evict_gp_font_cache();
        if ICON_LOAD_PX.get() != icon_load_px() {
            reload_icons();
        }
        if !glass_magnify() {
            MAG_ON.set(false);
            MAG_P.set(0.0);
        }
        InvalidateRect(hwnd, null(), 0);
        return 0;
    }
    match msg {
        WM_PAINT => SW.with_borrow(|(v, sel)| SW_CARDS.with_borrow(|(r, ids)| thumbs::paint(hwnd, v, r, ids, Some(*sel)))),
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as isize,
        // the pointer picks a card, a click switches to it, a middle click or × closes it, the wheel steps through
        WM_MOUSEMOVE => {
            if opt(Opt::NoAltHover) != 0 || SW_PT.get().is_some_and(|p| p == cursor()) {
                return 0;
            }
            SW_PT.set(None);
            if let Some(k) = at() {
                if SW.with_borrow_mut(|(_, i)| std::mem::replace(i, k)) != k {
                    InvalidateRect(hwnd, null(), 0);
                }
            }
        }
        WM_LBUTTONUP | WM_MBUTTONUP => {
            let Some(k) = at() else { return 0 };
            SW.with_borrow_mut(|(_, i)| *i = k);
            let c = SW_CARDS.with_borrow(|(r, _)| thumbs::close_rect(&r[k]));
            if msg == WM_MBUTTONUP || (x >= c.left && x < c.right && y >= c.top && y < c.bottom) {
                alt_close();
            } else {
                SWITCHING.store(false, Relaxed);
                if GetAsyncKeyState(VK_MENU as i32) < 0 {
                    keys(&[0xE8]); // Alt is still down: its release must not open the menu bar of the app we switch to
                }
                alt_done(false);
            }
        }
        WM_MOUSEWHEEL => alt_tab((wp >> 16) as i16 > 0),
        WM_TIMER if wp == SW_CLIP_TIMER => { ClipCursor(null()); }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

unsafe fn hide_tip(bar: HWND) {
    KillTimer(bar, 2);
    KillTimer(bar, 6);
    ShowWindow(TIPWND.get(), SW_HIDE);
}

unsafe fn set_state(hwnd: HWND, state: usize) {
    let mut ab: APPBARDATA = zeroed();
    ab.cbSize = size_of::<APPBARDATA>() as u32;
    ab.hWnd = hwnd;
    ab.lParam = state as isize;
    SHAppBarMessage(ABM_SETSTATE, &mut ab);
}

/// Hides the real taskbar and sets it to auto-hide so Windows gives its work-area strip back.
unsafe fn hide_taskbar() {
    set_state(tray()[0], ABS_AUTOHIDE as usize);
    for t in ours_to_hide() {
        ShowWindow(t, SW_HIDE);
    }
}

/// Explorer's taskbars the bar replaces: the other monitors' ones only while it has a bar of its own there.
unsafe fn ours_to_hide() -> Vec<HWND> {
    let mut t = tray();
    t.truncate(if second::enabled() { usize::MAX } else { 1 });
    t.retain(|t| !t.is_null());
    t
}

fn taskbar_state_file() -> PathBuf {
    appdata_file("topbar-taskbar-state.txt")
}

/// The taskbar mode (always on top / auto-hide bits) the user had before the bar hid it. It lives in a file so that
/// `--restore` (reshell's watchdog after a crash) puts back the user's own mode, not the Windows default.
fn saved_taskbar_state() -> Option<usize> {
    std::fs::read_to_string(taskbar_state_file()).ok()?.trim().parse().ok()
}

fn forget_taskbar_state() {
    let _ = std::fs::remove_file(taskbar_state_file());
}

/// At start: the mode to give back later. A file left by a crashed run wins (explorer's current mode is then our own
/// auto-hide); otherwise the current mode is the user's and is written down. Without explorer's taskbar: the default.
unsafe fn remember_taskbar_state() -> usize {
    if let Some(s) = saved_taskbar_state() {
        return s;
    }
    let tb = tray()[0];
    if tb.is_null() {
        return ABS_ALWAYSONTOP as usize;
    }
    let mut ab: APPBARDATA = zeroed();
    ab.cbSize = size_of::<APPBARDATA>() as u32;
    ab.hWnd = tb;
    let s = SHAppBarMessage(ABM_GETSTATE, &mut ab);
    let _ = std::fs::write(taskbar_state_file(), s.to_string());
    s
}

unsafe fn show_taskbar(state: usize) {
    set_state(tray()[0], state);
    for t in tray().into_iter().filter(|t| !t.is_null()) {
        ShowWindow(t, SW_SHOWNA);
    }
}

// explorer re-shows its taskbar on hover / restart; hide it again
unsafe fn hide_taskbar_if_shown() {
    if !LEGACY_TASKBAR { native_taskbar::sync(); return; }
    if LEGACY_TASKBAR && ours_to_hide().into_iter().any(|t| IsWindowVisible(t) != 0) {
        hide_taskbar();
    }
}

/// Strip width reserved on the primary monitor edge so maximized windows stay clear of the bar.
fn reserved_strip(autohide: bool, bar_h: i32, dock_gap: i32) -> i32 {
    if autohide { 0 } else { bar_h + dock_gap }
}

// Even nearly transparent shadow pixels intercept native taskbar clicks.
fn work_clip((x, y, w, h): (i32, i32, i32, i32), (l, t, r, b): (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    ((l - x).clamp(0, w), (t - y).clamp(0, h), (r - x).clamp(0, w), (b - y).clamp(0, h))
}

unsafe fn clip_to_work_area(hwnd: HWND, rect: (i32, i32, i32, i32)) {
    use windows_sys::Win32::Graphics::Gdi::{CreateRectRgn, CombineRgn, RGN_AND};
    let (l, t, r, b) = work_clip(rect, usable_screen());
    let region = CreateRectRgn(l, t, r, b);
    if region.is_null() { return; }
    if dock() && !pargb_bar() {
        let round = CreateRoundRectRgn(0, 0, rect.2 + 1, rect.3 + 1, bar_h(), bar_h());
        if !round.is_null() {
            CombineRgn(region, region, round, RGN_AND);
            DeleteObject(round);
        }
    }
    if SetWindowRgn(hwnd, region, 1) == 0 { DeleteObject(region); }
}

/// Places the bar along its chosen edge.
unsafe fn place(hwnd: HWND) {
    native_taskbar::sync();
    apply_bar_backdrop(hwnd);
    if LEGACY_TASKBAR {
        reserve_legacy_area(hwnd);
    } else {
        let mut r: RECT = zeroed();
        if SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut _ as _, 0) != 0 {
            BAR_WORK.set((r.left, r.top, r.right, r.bottom));
        }
    }
    let (wx, wy, ww, wh) = bar_win_rect();
    let (_, w) = bar_x_w();
    SetWindowPos(hwnd, null_mut(), wx, wy, ww, wh, SWP_NOACTIVATE | SWP_NOZORDER);
    // In PARGB mode (Dock, Glass, Clear), UpdateLayeredWindow's per-pixel alpha gives an SDF anti-aliased pill without a Win32 region;
    // otherwise disable Win11 8px corner rounding cleanly.
    let corner: i32 = if dock() || pargb_bar() { 1 } else { 0 }; // DWMWA_WINDOW_CORNER_PREFERENCE: do not round / default
    let _ = DwmSetWindowAttribute(hwnd, 33, &corner as *const i32 as _, 4);
    if LEGACY_TASKBAR {
        SetWindowRgn(hwnd, if dock() && !pargb_bar() { CreateRoundRectRgn(0, 0, w + 1, bar_h() + 1, bar_h(), bar_h()) } else { null_mut() }, 1);
    } else {
        clip_to_work_area(hwnd, (wx, wy, ww, wh));
    }
    InvalidateRect(hwnd, null(), 0);
    second::sync();
}

unsafe fn reserve_legacy_area(hwnd: HWND) {
    let (cx, cy) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    let mut ab: APPBARDATA = zeroed();
    ab.cbSize = size_of::<APPBARDATA>() as u32;
    ab.hWnd = hwnd;
    // the reserved strip: the bar itself plus the dock's gap under it (only 0 when auto-hide is enabled)
    let strip = reserved_strip(i18n::style::autohide(), bar_h(), dock_gap());
    if vert() {
        let left = i18n::style::side() == i18n::style::Side::Left;
        ab.uEdge = if left { ABE_LEFT } else { ABE_RIGHT };
        ab.rc = if left { RECT { left: 0, top: 0, right: strip, bottom: cy } } else { RECT { left: cx - strip, top: 0, right: cx, bottom: cy } };
        SHAppBarMessage(ABM_QUERYPOS, &mut ab);
        if left { ab.rc.left = sane_edge(ab.rc.left, cx) } else { ab.rc.right = cx - sane_edge(cx - ab.rc.right, cx) }
        if left { ab.rc.right = ab.rc.left + strip } else { ab.rc.left = ab.rc.right - strip }
    } else if at_top() {
        ab.uEdge = ABE_TOP;
        ab.rc = RECT { left: 0, top: 0, right: cx, bottom: strip };
        SHAppBarMessage(ABM_QUERYPOS, &mut ab);
        ab.rc.top = sane_edge(ab.rc.top, cy);
        ab.rc.bottom = ab.rc.top + strip;
    } else {
        ab.uEdge = ABE_BOTTOM;
        ab.rc = RECT { left: 0, top: cy - strip, right: cx, bottom: cy };
        SHAppBarMessage(ABM_QUERYPOS, &mut ab);
        ab.rc.bottom = cy - sane_edge(cy - ab.rc.bottom, cy);
        ab.rc.top = ab.rc.bottom - strip;
    }
    SHAppBarMessage(ABM_SETPOS, &mut ab);
    // No explorer (rs-shell / rust-explorer): nobody handles appbars, so set the work area ourselves. Without it maximized
    // windows slide under the bar and, covering the whole monitor, count as "fullscreen" and hide the bar.
    // Also with Explorer: it does not always honour the appbar when its own taskbar is hidden (#89).
    let work = if vert() { if ab.uEdge == ABE_LEFT { RECT { left: ab.rc.right, top: 0, right: cx, bottom: cy } } else { RECT { left: 0, top: 0, right: ab.rc.left, bottom: cy } } } else if at_top() { RECT { left: 0, top: ab.rc.bottom, right: cx, bottom: cy } } else { RECT { left: 0, top: 0, right: cx, bottom: ab.rc.top } };
    BAR_WORK.set((work.left, work.top, work.right, work.bottom));
    set_work_area(work);
}

/// How far from its screen edge the bar may sit after ABM_QUERYPOS (room left for other appbars). Explorer sometimes answers
/// with a far-off edge (a stale or huge appbar entry), and the work area then shrank to half the screen (#106): past a
/// quarter of the screen, or off it, the bar goes back to the edge.
fn sane_edge(offset: i32, size: i32) -> i32 {
    if (0..=size / 4).contains(&offset) { offset } else { 0 }
}

unsafe fn set_work_area(mut want: RECT) {
    if !LEGACY_TASKBAR { return; }
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(MonitorFromRect(&want, MONITOR_DEFAULTTONEAREST), &mut mi);
    let cur = mi.rcWork;
    if (cur.left, cur.top, cur.right, cur.bottom) != (want.left, want.top, want.right, want.bottom) {
        // SPIF_SENDCHANGE waits for every top-level window (took ~3 s, #94): set quietly and post the notice instead
        SystemParametersInfoW(SPI_SETWORKAREA, 0, &mut want as *mut _ as *mut _, 0);
        PostMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, SPI_SETWORKAREA as usize, 0);
        EnumWindows(Some(fit_maximized), &want as *const RECT as isize);
    }
}

/// Explorer and display changes can reset the work area after the bar has already claimed its edge.
unsafe fn work_area_drifted() -> bool {
    let want = BAR_WORK.get();
    if want.0 < 0 { return false; }
    let mut current: RECT = zeroed();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut current as *mut _ as *mut _, 0) != 0
        && (current.left, current.top, current.right, current.bottom) != want
}

/// Explorer can insist on its own work area and answer every correction with another change: maximized windows then
/// resized without end (#312). Three corrections a minute, then Explorer's answer stays until the minute is over.
fn drift_gate((start, n): (u64, u32), now: u64) -> ((u64, u32), bool) {
    if n == 0 || now.saturating_sub(start) > 60_000 { ((now, 1), true) } else { ((start, n.min(3) + 1), n < 3) }
}

unsafe fn may_fix_drift() -> bool {
    thread_local! { static GATE: Cell<(u64, u32)> = const { Cell::new((0, 0)) }; }
    let (next, ok) = drift_gate(GATE.get(), now_ms());
    GATE.set(next);
    ok
}

/// A window that was already maximized keeps its old height when the work area shrinks: trim it (size only, no restore).
unsafe extern "system" fn fit_maximized(h: HWND, lp: isize) -> i32 {
    let want = &*(lp as *const RECT);
    // the work area belongs to one monitor: a window maximized on another one would be cut to a sliver
    if IsWindowVisible(h) == 0 || IsZoomed(h) == 0 || MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) != MonitorFromRect(want, MONITOR_DEFAULTTONEAREST) {
        return 1;
    }
    let mut r: RECT = zeroed();
    GetWindowRect(h, &mut r);
    let f =GetSystemMetrics(SM_CXFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER); // a maximized window overhangs by its border
    let n = RECT { left: r.left.max(want.left - f), top: r.top.max(want.top - f), right: r.right.min(want.right + f), bottom: r.bottom.min(want.bottom + f) };
    if (n.left, n.top, n.right, n.bottom) != (r.left, r.top, r.right, r.bottom) && n.right > n.left && n.bottom > n.top {
        SetWindowPos(h, null_mut(), n.left, n.top, n.right - n.left, n.bottom - n.top, SWP_NOZORDER | SWP_NOACTIVATE);
    }
    fit_normal(h);
    1
}

/// Shrink `n` (a restore rectangle) into `work`, keeping it as large as still fits. Returns true if it changed.
fn clamp_rect(n: &mut RECT, work: RECT) -> bool {
    let maxw = work.right - work.left;
    let maxh = work.bottom - work.top;
    let nw = (n.right - n.left).min(maxw);
    let nh = (n.bottom - n.top).min(maxh);
    let x = n.left.max(work.left).min(work.right - nw);
    let y = n.top.max(work.top).min(work.bottom - nh);
    if (n.left, n.top, n.right, n.bottom) == (x, y, x + nw, y + nh) {
        return false;
    }
    *n = RECT { left: x, top: y, right: x + nw, bottom: y + nh };
    true
}

/// `rcNormalPosition` is in workspace coordinates: shifted by what bars take on the top and left.
fn workspace(work: RECT, monitor: RECT) -> RECT {
    let (dx, dy) = (work.left - monitor.left, work.top - monitor.top);
    RECT { left: work.left - dx, top: work.top - dy, right: work.right - dx, bottom: work.bottom - dy }
}

/// A window maximized while the work area was the whole monitor keeps that size as its restore rectangle, so
/// restoring it later leaves it past the screen edge and under the bar (#268). Clamp a maximized window's normal
/// placement into its monitor's work area; the next restore then lands inside it. Only maximized windows: a
/// borderless fullscreen game or a window spanning monitors is not zoomed and is left alone.
unsafe fn fit_normal(w: HWND) {
    if IsWindowVisible(w) == 0 || IsIconic(w) != 0 || IsZoomed(w) == 0 || IsHungAppWindow(w) != 0 {
        return;
    }
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut mi) == 0 {
        return;
    }
    let mut wp: WINDOWPLACEMENT = zeroed();
    wp.length = size_of::<WINDOWPLACEMENT>() as u32;
    if GetWindowPlacement(w, &mut wp) == 0 {
        return;
    }
    if clamp_rect(&mut wp.rcNormalPosition, workspace(mi.rcWork, mi.rcMonitor)) {
        wp.showCmd = 8; // SW_SHOWNA: SW_SHOWMAXIMIZED would steal the focus
        wp.flags |= 4; // WPF_ASYNCWINDOWPLACEMENT: a busy app must not stall the bar
        let _ = SetWindowPlacement(w, &wp);
    }
}

/// A window restored from maximized keeps the maximized frame (the monitor plus its invisible resize border), which
/// leaves it past the screen edge and under the bar (#268); being restored, fit_normal no longer sees it. Shrink exactly
/// that shape to the work area: larger than the monitor on both axes but by no more than the border. A window spanning
/// monitors or one genuinely larger is much bigger and left alone.
unsafe fn fit_restored(w: HWND) {
    let framed = GetWindowLongW(w, GWL_STYLE) as u32 & (WS_CAPTION | WS_THICKFRAME) == WS_CAPTION | WS_THICKFRAME;
    if !framed || IsWindowVisible(w) == 0 || IsIconic(w) != 0 || IsZoomed(w) != 0 || IsHungAppWindow(w) != 0 {
        return;
    }
    let mut r: RECT = zeroed();
    if GetWindowRect(w, &mut r) == 0 {
        return;
    }
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut mi) == 0 {
        return;
    }
    let (ww, wh) = (r.right - r.left, r.bottom - r.top);
    let (mw, mh) = (mi.rcMonitor.right - mi.rcMonitor.left, mi.rcMonitor.bottom - mi.rcMonitor.top);
    if ww < mw + 8 || wh < mh + 8 || ww > mw + 32 || wh > mh + 32 {
        return;
    }
    let work = mi.rcWork;
    SetWindowPos(w, null_mut(), work.left, work.top, work.right - work.left, work.bottom - work.top, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
}

// ---------- data: windows, pins, tray apps, volume, wifi, battery ----------

thread_local! {
    static EXE_CACHE: RefCell<HashMap<usize, (u32, String)>> = RefCell::new(HashMap::new()); // hwnd -> (pid, exe): refresh runs twice a second
}

unsafe fn exe_of(h: HWND) -> String {
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, &mut pid);
    if let Some(e) = EXE_CACHE.with_borrow(|c| c.get(&(h as usize)).filter(|(p, e)| *p == pid && !e.is_empty()).map(|(_, e)| e.clone())) {
        return e;
    }
    let p = OpenProcess(0x1000, 0, pid); // PROCESS_QUERY_LIMITED_INFORMATION
    if p.is_null() {
        return String::new();
    }
    let (mut b, mut n) = ([0u16; 520], 520u32);
    let ok = QueryFullProcessImageNameW(p, 0, b.as_mut_ptr(), &mut n);
    CloseHandle(p);
    let exe = if ok == 0 { String::new() } else { String::from_utf16_lossy(&b[..n as usize]).to_lowercase() };
    EXE_CACHE.with_borrow_mut(|c| {
        if c.len() > 512 {
            c.clear(); // closed windows never leave on their own
        }
        c.insert(h as usize, (pid, exe.clone()));
    });
    exe
}

unsafe fn task_candidate(h: HWND) -> bool {
    if IsWindowVisible(h) == 0 { return false; }
    let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    if ex & WS_EX_NOACTIVATE != 0
        || (ex & WS_EX_APPWINDOW == 0 && (ex & WS_EX_TOOLWINDOW != 0 || !GetWindow(h, GW_OWNER).is_null()))
        || SKIP.with_borrow(|s| s.contains(&h)) {
        return false;
    }
    let mut cls = [0u16; 32];
    let n = GetClassNameW(h, cls.as_mut_ptr(), 32);
    n > 0 && !task_window::is_surface(&cls[..n as usize])
}

unsafe extern "system" fn collect(h: HWND, lp: LPARAM) -> i32 {
    if !task_candidate(h) { return 1; }
    let mut cloaked = 0u32; // Suspended UWP windows and other desktops.
    DwmGetWindowAttribute(h, 14, &mut cloaked as *mut _ as *mut _, 4);
    if cloaked == 0 && GetWindowTextLengthW(h) > 0 {
        (*(lp as *mut Vec<HWND>)).push(h);
    }
    1
}

/// "%windir%\explorer.exe" -> "C:\Windows\explorer.exe" (unknown variables stay as they are).
/// A Run-box command ("cmd", "%appdata%", "control") as a real path the shell can draw an icon for: environment
/// variables expanded, a bare name looked up on PATH like Win+R does. Anything else comes back as it was.
unsafe fn resolve_cmd(s: &str) -> String {
    use windows_sys::Win32::Storage::FileSystem::SearchPathW;
    let e = expand_env(s);
    if e.contains(['\\', '/', ':']) {
        return e;
    }
    let mut b = [0u16; 520];
    let n = SearchPathW(null(), wide(&e).as_ptr(), wide(".exe").as_ptr(), b.len() as u32, b.as_mut_ptr(), null_mut()) as usize;
    if n > 0 && n < b.len() { String::from_utf16_lossy(&b[..n]) } else { e }
}

fn expand_env(s: &str) -> String {
    let parts: Vec<&str> = s.split('%').collect();
    let mut out = String::new();
    for (i, p) in parts.iter().enumerate() {
        match std::env::var(p) {
            // odd pieces sit between two '%': a variable name
            Ok(v) if i % 2 == 1 && i + 1 < parts.len() => out.push_str(&v),
            _ if i % 2 == 1 && i + 1 < parts.len() => out.push_str(&format!("%{p}%")),
            _ if i % 2 == 1 => out.push_str(&format!("%{p}")), // a lone '%' with nothing to close it
            _ => out.push_str(p),
        }
    }
    out
}

/// Target exe of a shortcut (lower-case), "" if it has none (e.g. Store apps).
unsafe fn lnk_target(lnk: &[u16]) -> String {
    (|| -> Option<String> {
        let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        sl.cast::<IPersistFile>().ok()?.Load(PCWSTR(lnk.as_ptr()), STGM(0)).ok()?;
        let mut b = [0u16; 520];
        sl.GetPath(&mut b, null_mut(), 0).ok()?;
        let path = String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0)?]);
        if !path.is_empty() {
            return Some(path.to_lowercase());
        }
        // shell links without a file target (the File Explorer pin) usually take their icon from the app's exe:
        // "%windir%\explorer.exe,0" -> match the app's windows by that exe
        let mut idx = 0;
        sl.GetIconLocation(&mut b, &mut idx).ok()?;
        let icon = String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0)?]);
        let icon = expand_env(&icon).to_lowercase();
        icon.ends_with(".exe").then_some(icon)
    })()
    .unwrap_or_default()
}

/// Target pixel size for loading app/pin icons: loaded at high resolution on Style::Glass so 1.88x magnification stays crisp.
fn icon_load_px() -> i32 {
    if glass() { (icon_px() * 2).min(sc(72)) } else { icon_px() }
}

/// The target's own icon: SHGetFileInfo on the .lnk adds the shortcut arrow, so that is only the fallback.
unsafe fn lnk_icon(lnk: &[u16], target: &str) -> HICON {
    let ic = item_icon(&resolve_cmd(&wstr_of(lnk)), icon_load_px());
    if !ic.is_null() {
        return ic;
    }
    let mut icon: HICON = null_mut();
    if !target.is_empty() {
        if glass() {
            ExtractIconExW(wide(target).as_ptr(), 0, &mut icon, null_mut(), 1);
        } else {
            ExtractIconExW(wide(target).as_ptr(), 0, null_mut(), &mut icon, 1);
        }
    }
    if icon.is_null() {
        let mut sfi: SHFILEINFOW = zeroed();
        let sz_flag = if glass() { SHGFI_LARGEICON } else { SHGFI_SMALLICON };
        SHGetFileInfoW(lnk.as_ptr(), 0, &mut sfi, size_of::<SHFILEINFOW>() as u32, SHGFI_ICON | sz_flag);
        icon = sfi.hIcon;
    }
    icon
}

/// Size app icons are drawn at. Icons are loaded at exactly this size:
/// a 32 px icon stretched by DrawIconEx comes out jagged.
fn icon_px() -> i32 {
    if glass_magnify() { icon_sc(34) } else { icon_sc(24) }
}

/// Icon of a file, shortcut (its target's icon, no arrow) or shell item ("shell:AppsFolder\<app id>") rendered by the
/// shell at exactly `px` pixels, the way Explorer gets its icons. Null if the shell has none.
unsafe fn item_icon(path: &str, px: i32) -> HICON {
    use windows::Win32::{
        Foundation::SIZE,
        UI::Shell::{IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_ICONONLY},
    };
    let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide(path).as_ptr()), None) else { return null_mut() };
    let Ok(f) = item.cast::<IShellItemImageFactory>() else { return null_mut() };
    let Ok(bmp) = f.GetImage(SIZE { cx: px, cy: px }, SIIGBF_ICONONLY) else { return null_mut() };
    let color = bmp.0 as HBITMAP;
    let mask = CreateBitmap(px, px, 1, 1, null()); // ignored: the 32-bit colour bitmap carries the alpha
    let mut ii = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
    let ic = CreateIconIndirect(&mut ii);
    DeleteObject(mask);
    DeleteObject(color);
    ic
}

thread_local! {
    static EXE_ICONS: RefCell<HashMap<String, HICON>> = RefCell::new(HashMap::new()); // crisp icons of running apps, by exe
    static FAILED_ICONS: RefCell<std::collections::HashSet<usize>> = RefCell::new(std::collections::HashSet::new());
    static ICON_LOAD_PX: Cell<i32> = const { Cell::new(0) };
}

/// Recreate cached app icons after the size or glass mode changes so they remain crisp.
unsafe fn reload_icons() {
    ICON_LOAD_PX.set(icon_load_px());
    PINS.with_borrow_mut(|pins| {
        for pin in pins.iter_mut() {
            let icon = lnk_icon(&pin.lnk, &pin.target);
            if icon.is_null() { continue; }
            if !pin.icon.is_null() {
                evict_icon_cache(pin.icon);
                DestroyIcon(pin.icon);
            }
            pin.icon = icon;
        }
    });
    // META borrows these handles. Invalidate it before destroying their owners.
    META.with_borrow_mut(|m| m.clear());
    FAILED_ICONS.with_borrow_mut(|m| m.clear());
    thumbs::clear_icon_cache();
    EXE_ICONS.with_borrow_mut(|icons| {
        for icon in icons.values() {
            if !icon.is_null() {
                evict_icon_cache(*icon);
                DestroyIcon(*icon);
            }
        }
        icons.clear();
    });
    refresh_buttons();
}

// Shell icons are owned here. Metadata, buttons on all monitors and open
// menus borrow them. Keep a small warm cache between app launches.
unsafe fn trim_shell_icons() {
    if EXE_ICONS.with_borrow(|m| m.len() <= 64) || fly::any_open() || SWITCHING.load(Relaxed) {
        return;
    }
    let mut live = std::collections::HashSet::new();
    META.with_borrow(|m| live.extend(m.values().map(|entry| entry.3)));
    BTNS.with_borrow(|buttons| live.extend(buttons.iter().map(|button| button.icon)));
    EXE_ICONS.with_borrow_mut(|icons| icons.retain(|_, icon| {
        if live.contains(icon) { return true; }
        evict_icon_cache(*icon);
        DestroyIcon(*icon);
        false
    }));
}

// A temporary shell failure must not become a permanent null cache entry.
unsafe fn cached_shell_icon(key: &str) -> HICON {
    if let Some(icon) = EXE_ICONS.with_borrow(|m| m.get(key).copied()) { return icon; }
    let icon = item_icon(key, icon_load_px());
    if !icon.is_null() {
        EXE_ICONS.with_borrow_mut(|m| { m.insert(key.to_owned(), icon); });
    }
    icon
}

// Called by the existing five-second refresh. Retry only broken entries,
// outside WM_PAINT. Window-owned icons must never be destroyed by the Dock.
unsafe fn retry_failed_icons() -> bool {
    let failed = FAILED_ICONS.take();
    let mut changed = !failed.is_empty();
    if changed {
        META.with_borrow_mut(|m| m.retain(|_, entry| !failed.contains(&(entry.3 as usize))));
        EXE_ICONS.with_borrow_mut(|m| m.retain(|_, icon| {
            if !failed.contains(&(*icon as usize)) { return true; }
            evict_icon_cache(*icon);
            DestroyIcon(*icon);
            false
        }));
    }
    PINS.with_borrow_mut(|pins| {
        for pin in pins.iter_mut().filter(|p| p.icon.is_null() || failed.contains(&(p.icon as usize))) {
            let fresh = lnk_icon(&pin.lnk, &pin.target);
            if fresh.is_null() { continue; }
            if !pin.icon.is_null() {
                evict_icon_cache(pin.icon);
                DestroyIcon(pin.icon);
            }
            pin.icon = fresh;
            changed = true;
        }
    });
    changed
}

unsafe fn button_icon(pin: HICON, running: HICON) -> HICON {
    if !pin.is_null() { pin }
    else if !running.is_null() { running }
    else { LoadIconW(null_mut(), IDI_APPLICATION) }
}

/// Icon of a running window for its bar button: its exe's icon at the exact size (cached), else what the window reports.
/// Apps run by a generic host (Store apps in ApplicationFrameHost, Java games in javaw, scripts in python...) would all
/// get the host's icon: those keep the window's own icon.
unsafe fn win_icon(w: HWND) -> HICON {
    let exe = exe_of(w);
    let own = |w| {
        let i = icon_of(w);
        if i.is_null() { LoadIconW(null_mut(), IDI_APPLICATION) } else { i } // never a blank button (#91)
    };
    if exe.is_empty() || is_host(&exe) {
        // a Store app lives in ApplicationFrameHost: the shell draws the icon of the app id of the frame's CoreWindow
        if exe.ends_with("applicationframehost.exe") {
            let ic = store_icon(w);
            if !ic.is_null() {
                return ic;
            }
        }
        return own(w);
    }
    let ic = cached_shell_icon(&exe);
    if ic.is_null() { own(w) } else { ic }
}

fn is_host(exe: &str) -> bool {
    const HOSTS: [&str; 8] = ["applicationframehost.exe", "javaw.exe", "java.exe", "pythonw.exe", "python.exe", "mmc.exe", "rundll32.exe", "dllhost.exe"];
    let name = exe.rsplit('\\').next().unwrap_or_default();
    HOSTS.contains(&name)
}

/// Icon of the Store app behind an ApplicationFrameHost window (cached by app id), null if it cannot be found.
unsafe fn store_icon(frame: HWND) -> HICON {
    use windows_sys::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
    let core = FindWindowExW(frame, null_mut(), wide("Windows.UI.Core.CoreWindow").as_ptr(), null());
    if core.is_null() {
        return null_mut();
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(core, &mut pid);
    let p = OpenProcess(windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if p.is_null() {
        return null_mut();
    }
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    let ok = GetApplicationUserModelId(p, &mut len, buf.as_mut_ptr()) == 0;
    CloseHandle(p);
    if !ok {
        return null_mut();
    }
    let id = format!(r"shell:AppsFolder\{}", wstr_of(&buf));
    cached_shell_icon(&id)
}

/// "c:\program files\windowsapps\claude_5.1.0.0_x64__pzs8\app\claude.exe" -> ("claude_pzs8", "app\claude.exe"):
/// the package family (name + publisher id, the same across versions) and the path inside the package folder.
fn msix_family(target: &str) -> Option<(String, String)> {
    let l = target.to_lowercase();
    let (_, tail) = l.split_once(r"\windowsapps\")?;
    let (folder, rest) = tail.split_once('\\')?;
    let parts: Vec<&str> = folder.split('_').collect(); // name_version_arch_resourceid_publisherid
    (parts.len() == 5).then(|| (format!("{}_{}", parts[0], parts[4]), rest.to_string()))
}

/// A pin of a Store (MSIX) app points into its versioned package folder, which is gone after every app update
/// ("Windows cannot find ...\Claude_5.11492.5.0_x64__...\claude.exe"). Re-points the .lnk to the installed version.
/// Returns the new target (lower-case), None if the target exists or is not in a package.
unsafe fn fix_msix_pin(lnk: &[u16], target: &str) -> Option<String> {
    use windows_sys::Win32::Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily};
    if target.is_empty() || std::path::Path::new(target).exists() {
        return None;
    }
    let (family, rest) = msix_family(target)?;
    let fam = wide(&family);
    let (mut count, mut len) = (0u32, 0u32);
    GetPackagesByPackageFamily(fam.as_ptr(), &mut count, null_mut(), &mut len, null_mut()); // sizes only
    if count == 0 {
        return None; // the app was uninstalled
    }
    let (mut names, mut buf) = (vec![null_mut::<u16>(); count as usize], vec![0u16; len as usize]);
    if GetPackagesByPackageFamily(fam.as_ptr(), &mut count, names.as_mut_ptr(), &mut len, buf.as_mut_ptr()) != 0 {
        return None;
    }
    let mut path = [0u16; 520];
    let mut plen = path.len() as u32;
    if GetPackagePathByFullName(names[0], &mut plen, path.as_mut_ptr()) != 0 {
        return None;
    }
    let new = std::path::Path::new(&wstr_of(&path)).join(&rest);
    if !new.exists() {
        return None;
    }
    let new = new.to_string_lossy().to_lowercase();
    let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
    let pf = sl.cast::<IPersistFile>().ok()?;
    pf.Load(PCWSTR(lnk.as_ptr()), STGM(0)).ok()?;
    sl.SetPath(PCWSTR(wide(&new).as_ptr())).ok()?;
    pf.Save(PCWSTR(lnk.as_ptr()), true).ok()?;
    Some(new)
}

fn pin_order_file() -> PathBuf {
    appdata_file("topbar-pin-order.txt")
}

/// The pins' current order, as the .lnk file names, one per line.
unsafe fn save_pin_order() {
    let text: String = PINS.with_borrow(|p| p.iter().map(|x| format!("{}
", std::path::Path::new(&wstr_of(&x.lnk)).file_name().unwrap_or_default().to_string_lossy())).collect());
    let _ = std::fs::write(pin_order_file(), text);
}

/// What makes two pins the same app: the target exe and its arguments, or the app id of a Store app (no file target).
/// ("", "") when neither is known.
unsafe fn pin_key(lnk: &[u16]) -> (String, String) {
    let target = lnk_target(lnk);
    if !target.is_empty() {
        return (target, lnk_args(lnk).to_lowercase());
    }
    let id = lnk_aumid(lnk).to_lowercase();
    (if id.is_empty() { id } else { format!("aumid:{id}") }, String::new())
}

/// The AppUserModelID a shortcut carries (Store and web app pins), "" if none.
unsafe fn lnk_aumid(lnk: &[u16]) -> String {
    use windows::{core::GUID, Win32::{Foundation::PROPERTYKEY, System::Com::{CoTaskMemFree, StructuredStorage::PropVariantToStringAlloc}, UI::Shell::PropertiesSystem::IPropertyStore}};
    (|| -> Option<String> {
        let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        sl.cast::<IPersistFile>().ok()?.Load(PCWSTR(lnk.as_ptr()), STGM(0)).ok()?;
        let ps: IPropertyStore = sl.cast().ok()?;
        let key = PROPERTYKEY { fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 }; // PKEY_AppUserModel_ID
        let v = ps.GetValue(&key).ok()?;
        let p = PropVariantToStringAlloc(&v).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    })()
    .unwrap_or_default()
}

unsafe fn proc_aumid(pid: u32) -> String {
    use windows_sys::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
    if pid == 0 {
        return String::new();
    }
    let p = OpenProcess(windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if p.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    let ok = GetApplicationUserModelId(p, &mut len, buf.as_mut_ptr()) == 0;
    CloseHandle(p);
    if ok { wstr_of(&buf).to_lowercase() } else { String::new() }
}

/// The AppUserModelID a window carries (Store apps, installed web apps), "" if none.
unsafe fn win_aumid(h: HWND) -> String {
    use windows::{core::GUID, Win32::{Foundation::{HWND as WHWND, PROPERTYKEY}, System::Com::{CoTaskMemFree, StructuredStorage::PropVariantToStringAlloc}, UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow}}};
    let prop = (|| -> Option<String> {
        let ps: IPropertyStore = SHGetPropertyStoreForWindow(WHWND(h)).ok()?;
        let key = PROPERTYKEY { fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 }; // PKEY_AppUserModel_ID
        let p = PropVariantToStringAlloc(&ps.GetValue(&key).ok()?).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    })()
    .unwrap_or_default()
    .to_lowercase();
    if !prop.is_empty() {
        return prop;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, &mut pid);
    let id = proc_aumid(pid);
    if !id.is_empty() {
        return id;
    }
    if exe_of(h).ends_with("applicationframehost.exe") {
        let core = FindWindowExW(h, null_mut(), wide("Windows.UI.Core.CoreWindow").as_ptr(), null());
        if !core.is_null() {
            let mut cpid = 0u32;
            GetWindowThreadProcessId(core, &mut cpid);
            return proc_aumid(cpid);
        }
    }
    String::new()
}

/// Taskbar pins the user removed from our bar: Windows still lists them in `FavoritesResolve`, they must not come back.
fn unpinned_file() -> PathBuf {
    appdata_file(r"topbar-taskband\unpinned.txt")
}

fn key_line(k: &(String, String)) -> String {
    format!("{}|{}", k.0, k.1)
}

/// Windows keeps every taskbar pin, in order, as serialized shortcuts in `Taskband\FavoritesResolve` (also those with no
/// .lnk in the TaskBar folder: Steam, Chrome app shortcuts, #93). Each one is written out as a .lnk of our own, named by
/// target and arguments so the name stays the same between runs. Returns (key = target + args, file) in the taskbar's order.
unsafe fn taskband_links() -> Vec<((String, String), PathBuf)> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RegGetValueW};
    let mut n = 0u32;
    let (key, val) = (wide(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Taskband"), wide("FavoritesResolve"));
    if RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), RRF_RT_REG_BINARY, null_mut(), null_mut(), &mut n) != 0 || n == 0 {
        return vec![];
    }
    let mut blob = vec![0u8; n as usize];
    if RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), RRF_RT_REG_BINARY, null_mut(), blob.as_mut_ptr().cast(), &mut n) != 0 {
        return vec![];
    }
    // every entry starts with the ShellLink header (size 0x4C + the shell link CLSID)
    const HEAD: [u8; 20] = [0x4C, 0, 0, 0, 0x01, 0x14, 0x02, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];
    let starts: Vec<usize> = (0..blob.len().saturating_sub(HEAD.len())).filter(|&i| blob[i..i + HEAD.len()] == HEAD).collect();
    let dir = appdata_file("topbar-taskband");
    let _ = std::fs::create_dir_all(&dir);
    // copies from an earlier run: a pin removed in Windows since must not linger
    std::fs::read_dir(&dir).into_iter().flatten().flatten().filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"))).for_each(|e| {
        let _ = std::fs::remove_file(e.path());
    });
    let tmp = dir.join("tmp.lnk");
    let gone: Vec<String> = std::fs::read_to_string(unpinned_file()).unwrap_or_default().lines().map(str::to_string).collect();
    let mut out = vec![];
    for (k, &a) in starts.iter().enumerate() {
        let b = starts.get(k + 1).copied().unwrap_or(blob.len());
        if std::fs::write(&tmp, &blob[a..b]).is_err() {
            continue;
        }
        let key = pin_key(&wide(&tmp.to_string_lossy()));
        if key.0.is_empty() || gone.contains(&key_line(&key)) {
            continue;
        }
        // most entries point at a .lnk (the pin's own in the TaskBar folder, or one in ImplicitAppShortcuts for a browser
        // profile): that file is the pin; one whose file is gone (File Explorer replaced by rust-explorer) is no pin at all.
        // The unpinned list holds the resolved key (unpin() reads it from that same file), so it is checked after resolving.
        if key.0.ends_with(".lnk") {
            let real = PathBuf::from(&key.0);
            let rk = pin_key(&wide(&real.to_string_lossy()));
            if real.is_file() && !rk.0.is_empty() && !gone.contains(&key_line(&rk)) {
                out.push((rk, real));
            }
            continue;
        }
        // a readable, stable file name: the exe's name (or the app id's) plus a hash of the whole key
        let base = key.0.strip_prefix("aumid:").unwrap_or_else(|| std::path::Path::new(&key.0).file_stem().and_then(|s| s.to_str()).unwrap_or(""));
        let stem: String = base.chars().map(|c| if c.is_alphanumeric() || "._-".contains(c) { c } else { '_' }).take(40).collect();
        let h = key_line(&key).bytes().fold(5381u32, |h, c| h.wrapping_mul(33) ^ c as u32);
        let file = dir.join(format!("{stem}-{h:08x}.lnk"));
        if std::fs::copy(&tmp, &file).is_ok() {
            out.push((key, file));
        }
    }
    let _ = std::fs::remove_file(tmp);
    out
}

/// Pinned apps (the .lnk files Windows keeps for the taskbar) with their icons and target exe.
unsafe fn load_pins() {
    let Some(appdata) = std::env::var_os("APPDATA") else { return };
    let dir = PathBuf::from(appdata).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar");
    let mut files: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"))).collect();
    files.sort();
    files.sort_by_key(|f| std::cmp::Reverse(lnk_uses(f))); // most used first (stable: ties stay alphabetical)
    // the Windows taskbar's own order (#90) and the pins that have no file in the folder (#93)
    let fav = taskband_links();
    let key_of = |f: &PathBuf| pin_key(&wide(&f.to_string_lossy()));
    let mut keys: Vec<_> = files.iter().map(key_of).collect();
    for (k, f) in &fav {
        if !keys.contains(k) {
            keys.push(k.clone());
            files.push(f.clone());
        }
    }
    let at: HashMap<PathBuf, usize> = files.iter().cloned().zip(&keys).map(|(f, k)| (f, fav.iter().position(|(fk, _)| fk == k).unwrap_or(usize::MAX))).collect();
    files.sort_by_key(|f| at[f]); // stable: pins the taskbar does not list keep the most-used order, after the listed ones
    // an order the user set (Move left / right) wins; pins not in it keep the order above, after the listed ones
    let order: Vec<String> = std::fs::read_to_string(pin_order_file()).unwrap_or_default().lines().map(|l| l.to_lowercase()).collect();
    files.sort_by_key(|f| order.iter().position(|n| *n == f.file_name().unwrap_or_default().to_string_lossy().to_lowercase()).unwrap_or(usize::MAX));
    for f in files {
        let lnk = wide(&f.to_string_lossy());
        let target = lnk_target(&lnk);
        let target = fix_msix_pin(&lnk, &target).unwrap_or(target);
        let icon = lnk_icon(&lnk, &target);
        let args = lnk_args(&lnk);
        let mut aumid = lnk_aumid(&lnk).to_lowercase();
        if aumid.is_empty() && !target.is_empty() {
            if let Some((_, id, _)) = i18n::launch::app_exec_link_aumid(&target) {
                aumid = id.to_lowercase();
            }
        }
        PINS.with_borrow_mut(|p| p.push(Pin { lnk, target, args, aumid, icon }));
    }

}

/// `...\app-1.0.9001\discord.exe` without the version folder: Squirrel apps (Discord, Slack...) move on every update.
fn unversioned(exe: &str) -> String {
    exe.split('\\').filter(|p| !p.strip_prefix("app-").is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()))).collect::<Vec<_>>().join(r"\")
}

/// A window of `exe` (with AppUserModelID `id`) belongs to a pin of another exe (#198): the same AppUserModelID, a pin of
/// Squirrel's launcher (`Update.exe --processStart App.exe`) or of an older version folder. All lower-case but `args`.
fn pin_of_other_exe(target: &str, args: &str, aumid: &str, exe: &str, id: &str) -> bool {
    if !aumid.is_empty() && aumid == id {
        return true;
    }
    let args = args.to_lowercase();
    if let (Some(dir), Some(at)) = (target.strip_suffix(r"\update.exe"), args.find("--processstart")) {
        let name = args[at + "--processstart".len()..].trim_start_matches(['=', ' ', '"']).split(['"', ' ']).next().unwrap_or("");
        return !name.is_empty() && exe.strip_prefix(dir).is_some_and(|r| r.starts_with('\\') && r.rsplit('\\').next() == Some(name));
    }
    !exe.is_empty() && unversioned(target) == unversioned(exe)
}

thread_local! {
    static PRIMARY_N: Cell<usize> = const { Cell::new(usize::MAX) };
}

/// A web-app shortcut may target a browser proxy while the actual window
/// belongs to the browser itself. Prefer its explicit ID over a generic pin.
fn window_pin(pins: &[Pin], exe: &str, id: &str) -> Option<usize> {
    let same_exe = |p: &Pin| !exe.is_empty() && p.target == exe;
    if !id.is_empty() {
        if let Some(i) = pins.iter().position(|p| same_exe(p) && p.aumid == id)
            .or_else(|| pins.iter().position(|p| p.aumid == id))
        {
            return Some(i);
        }
    }
    if pins.iter().any(same_exe) {
        return pins.iter().position(|p| same_exe(p) && (p.aumid.is_empty() || id.is_empty()));
    }
    pins.iter().position(|p| pin_of_other_exe(&p.target, &p.args, &p.aumid, exe, id))
}

// Use the same metadata for pin matching, grouping and painting. A second
// lookup can observe a different window if the app exits during refresh.
fn group_running_buttons(btns: &mut Vec<Btn>, loose: Vec<(HWND, String, String, HICON)>) {
    ORDER.with_borrow_mut(|order| {
        let mut rows: HashMap<_, _> = loose.iter().map(|row| (row.0, (row, false))).collect();
        order.retain(|w| {
            let Some((_, seen)) = rows.get_mut(w) else { return false };
            !std::mem::replace(seen, true)
        });
        for &(w, ..) in &loose {
            if let Some((_, seen)) = rows.get_mut(&w) {
                if !std::mem::replace(seen, true) { order.push(w); }
            }
        }
        let mut groups: HashMap<(&str, &str), usize> = HashMap::new();
        for &w in order.iter() {
            let (_, exe, id, icon) = rows[&w].0;
            // Hosted apps stay separate. Browser apps can share an exe but differ by AUMID.
            if !exe.is_empty() && !is_host(exe) {
                let i = *groups.entry((exe, id)).or_insert(btns.len());
                if i < btns.len() {
                    btns[i].wins.push(w);
                    continue;
                }
            }
            btns.push(Btn { pin: None, wins: vec![w], icon: *icon, mon: 0 });
        }
    });
}

fn refresh_buttons() {
    let mut wins: Vec<HWND> = Vec::new();
    unsafe { EnumWindows(Some(collect), &mut wins as *mut _ as LPARAM) };
    let mut btns = vec![Btn { pin: None, wins: vec![], icon: null_mut(), mon: 0 }];
    PINS.with_borrow(|pins| btns.extend((0..pins.len()).map(|i| Btn { pin: Some(i), wins: vec![], icon: null_mut(), mon: 0 })));
    let mut loose = Vec::new();
    for w in wins {
        let exe = unsafe { exe_of(w) };
        let (id, icon) = unsafe { win_meta(w) };
        let pin = PINS.with_borrow(|p| window_pin(p, &exe, &id));
        match pin {
            Some(i) => {
                let button = &mut btns[1 + i];
                if button.icon.is_null() { button.icon = icon; }
                button.wins.push(w);
            }
            None => loose.push((w, exe, id, icon)),
        }
    }
    // EnumWindows lists by z-order, so clicking a window would jump its button to the front: keep the order they first appeared in
    group_running_buttons(&mut btns, loose);
    let keys: Vec<DragButton> = btns.iter().skip(1).filter_map(key_for_button).collect();
    BUTTON_ORDER.with_borrow_mut(|order| {
        order.retain(|key| keys.contains(key));
        for key in &keys { if !order.contains(key) { order.push(key.clone()); } }
        btns[1..].sort_by_key(|b| key_for_button(b).and_then(|key| order.iter().position(|x| *x == key)).unwrap_or(usize::MAX));
    });
    let mut primary = btns.len();
    if opt(Opt::OwnMonitor) != 0 && second::enabled() {
        let of = |w: HWND| unsafe { MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST) } as isize;
        let main = unsafe { MonitorFromWindow(BAR.load(Relaxed) as HWND, MONITOR_DEFAULTTOPRIMARY) } as isize;
        (btns, primary) = by_monitor(btns, main, of);
    }
    prune_appearances(&btns);
    PRIMARY_N.set(primary);
    BTNS.set(btns);
}

/// One entry per button and monitor, so every index-based click, menu and preview sees only that bar's windows (#350).
/// The primary bar's entries come first (their number is returned); Start and pins stay on it even without windows.
fn by_monitor(btns: Vec<Btn>, main: isize, of: impl Fn(HWND) -> isize) -> (Vec<Btn>, usize) {
    // Take one monitor snapshot. A window can move between two Win32 calls.
    let monitors: Vec<_> = btns.iter().flat_map(|b| &b.wins).copied().map(of).collect();
    if monitors.iter().all(|&m| m == main) {
        let primary = btns.len();
        return (btns, primary);
    }
    let mut others: Vec<_> = monitors.iter().copied().filter(|&m| m != main).collect();
    others.sort();
    others.dedup();
    let (mut out, mut primary) = (Vec::new(), 0);
    for m in std::iter::once(main).chain(others) {
        let mut remaining = monitors.as_slice();
        for (i, b) in btns.iter().enumerate() {
            let (on, rest) = remaining.split_at(b.wins.len());
            remaining = rest;
            let wins: Vec<_> = b.wins.iter().zip(on).filter_map(|(&w, &at)| (at == m).then_some(w)).collect();
            // secondary bars draw Start and idle pins from the primary entries
            if !wins.is_empty() || (m == main && (i == 0 || b.pin.is_some())) {
                out.push(Btn { pin: b.pin, wins, icon: b.icon, mon: if m == main { 0 } else { m } });
            }
        }
        if m == main {
            primary = out.len();
        }
    }
    (out, primary)
}

/// How many of BTNS the primary bar shows.
fn primary_n() -> usize {
    PRIMARY_N.get().min(BTNS.with_borrow(|b| b.len()))
}

thread_local! {
    // hwnd -> (pid, when read, AppUserModelID, icon, stable): the AUMID is a COM call and a host app's icon up to two 15 ms
    // WM_GETICON round trips, too much for every refresh; re-read soon if missing, else keep for 60s
    static META: RefCell<HashMap<usize, (u32, u64, String, HICON, bool)>> = RefCell::new(HashMap::new());
}

fn meta_ttl_ms(_has_aumid: bool, has_real_icon: bool) -> u64 {
    if has_real_icon { 60_000 } else { 4_000 }
}

unsafe fn win_meta(w: HWND) -> (String, HICON) {
    let mut pid = 0u32;
    GetWindowThreadProcessId(w, &mut pid);
    let now = now_ms();
    if let Some(v) = META.with_borrow(|m| {
        m.get(&(w as usize))
            .filter(|e| e.0 == pid && now.saturating_sub(e.1) < meta_ttl_ms(!e.2.is_empty(), e.4))
            .map(|e| (e.2.clone(), e.3))
    }) {
        return v;
    }
    let id = win_aumid(w);
    let ic = win_icon(w);
    let def_ic = LoadIconW(null_mut(), IDI_APPLICATION);
    let stable = !ic.is_null() && ic != def_ic;
    META.with_borrow_mut(|m| {
        if m.len() > 512 {
            m.clear(); // closed windows never leave on their own
        }
        m.insert(w as usize, (pid, now, id.clone(), ic, stable));
    });
    (id, ic)
}

/// A minimized window that Windows left as a caption stub on the desktop (it sits at the bottom left with its restore /
/// maximize / close buttons) goes off screen, as explorer's taskbar would have done. Restoring it is unaffected.
unsafe fn hide_stub(w: HWND) {
    let mut r: RECT = zeroed();
    if IsIconic(w) != 0 && GetWindowRect(w, &mut r) != 0 && r.left > -30000 {
        SetWindowPos(w, null_mut(), -32000, -32000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

fn refresh() {
    refresh_windows();
    refresh_status();
}

/// The buttons: on window events (win_event) and every few seconds as a safety net.
fn refresh_windows() {
    refresh_buttons();
    if !LEGACY_TASKBAR { return; }
    BTNS.with_borrow(|b| b.iter().flat_map(|b| &b.wins).for_each(|&w| unsafe { hide_stub(w); fit_normal(w); fit_restored(w) }));
}

/// Everything polled once a second: battery, volume, wifi, explorer, dead tray icons.
fn refresh_status() {
    let n = TICK.get();
    TICK.set(n + 1);
    refresh_power_setting();
    unsafe {
        let mut p: SYSTEM_POWER_STATUS = zeroed();
        let ok = GetSystemPowerStatus(&mut p) != 0 && p.BatteryFlag & 128 == 0 && p.BatteryLifePercent <= 100;
        BAT.set(if ok { (p.BatteryLifePercent as i32, p.ACLineStatus == 1) } else { (-1, false) });
        read_volume();
        let up = !find_other("Shell_TrayWnd").is_null();
        if EXPLORER_UP.swap(up, Relaxed) && !up && LEGACY_TASKBAR {
            place(BAR.load(Relaxed) as HWND); // Explorer (started for Settings) is gone and took the reserved strip with it
            // icons that apps put into Explorer's (hidden) tray went with it: ask every app to register again, now with us.
            // The empty-tray check below misses this when some icons already reached the bar.
            announce();
        }
        if LEGACY_TASKBAR && !up && n % 4 == 1 && opt(Opt::NoToasts) == 0 {
            notif::poll(); // Explorer shows the pop-ups itself when it is there (#223)
        }
        if LEGACY_TASKBAR && TAPPS.with_borrow(|t| t.is_empty()) && n % 4 == 2 {
            announce(); // no icons yet (apps started before us, or explorer restarted): ask them to register again
        }
        if n % 3 == 0 {
            read_wifi();
        }
    }
    unsafe {
        // icons of apps that died without NIM_DELETE
        let removed = TAPPS.with_borrow_mut(|t| {
            let before = t.len();
            t.retain(|x| {
                let alive = IsWindow(x.hwnd) != 0;
                if !alive {
                    evict_icon_cache(x.icon);
                    DestroyIcon(x.icon);
                }
                alive
            });
            t.len() != before
        });
        if removed {
            if IsWindowVisible(TRAYFLY.get()) != 0 && over_idx().is_empty() { overflow::refresh(); }
            refresh_flyout();
        }
        if !LEGACY_TASKBAR { return; }
        // explorer re-raises its own Shell_TrayWnd now and then; ours must stay in front so apps keep finding it first
        SetWindowPos(HOST.get(), HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

// ---------- layout / hit-testing ----------

// ---------- Restart and Shut down on the bar (#173): one pill between the system group and the clock ----------

fn power_off_marker() -> PathBuf {
    appdata_file("topbar-no-power.txt")
}

/// The buttons of the pill; none when switched off in the bar's settings (#208), and the pill takes no room then.
fn power_keys() -> &'static [i32] {
    match (opt(Opt::Keyboard) != 0, power_shown()) {
        (true, true) => &[KEYB, POW_R, POW_S],
        (true, false) => &[KEYB],
        (false, true) => &[POW_R, POW_S],
        (false, false) => &[],
    }
}

// Layout, hit-testing and animation all consult this setting. Check the
// legacy marker once per status tick and immediately after a settings change.
static POWER_SHOWN: std::sync::OnceLock<AtomicBool> = std::sync::OnceLock::new();

fn refresh_power_setting() {
    let shown = !power_off_marker().exists();
    POWER_SHOWN.get_or_init(|| AtomicBool::new(shown)).store(shown, Relaxed);
}

pub(crate) fn power_shown() -> bool {
    POWER_SHOWN.get_or_init(|| AtomicBool::new(!power_off_marker().exists())).load(Relaxed)
}

pub(crate) fn set_power_shown(on: bool) {
    save_option(power_off_marker(), u32::from(!on));
    refresh_power_setting();
}

/// Restart or shut down after a confirmation, so a stray click does not end the session.
unsafe fn power_click(key: i32) {
    let (q, arg) = if key == POW_R {
        (t!("Перезагрузить компьютер?", "Restart the computer?", ja: "コンピューターを再起動しますか?", pt: "Reiniciar o computador?", zh: "要重启计算机吗？"), "/r")
    } else {
        (t!("Выключить компьютер?", "Shut down the computer?", ja: "コンピューターをシャットダウンしますか?", pt: "Desligar o computador?", zh: "要关闭计算机吗？"), "/s")
    };
    if MessageBoxW(BAR.load(Relaxed) as HWND, wide(q).as_ptr(), wide("WinRust").as_ptr(), MB_YESNO | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND) == IDYES {
        let _ = Command::new("shutdown.exe").args([arg, "/t", "0"]).creation_flags(NO_WINDOW).spawn();
    }
}

/// Right click on Restart (#270): Windows' own startup options hold Safe Mode (three kinds) and "disable driver signature
/// enforcement" for one boot, so nothing in the boot configuration has to be changed and put back.
pub(crate) unsafe fn restart_menu(x: i32) {
    let items = vec![
        fly::MItem::new(t!("Особые варианты загрузки", "Advanced startup", ja: "起動オプション", pt: "Inicialização avançada", zh: "高级启动")),
        fly::MItem::new(t!("Настройки UEFI (BIOS)", "UEFI (BIOS) settings", ja: "UEFI (BIOS) 設定", pt: "Configurações UEFI (BIOS)", zh: "UEFI (BIOS) 设置")),
    ];
    let sub = t!("Безопасный режим, отключение проверки драйверов", "Safe Mode, driver signature off", ja: "セーフ モード、ドライバー署名の無効化", pt: "Modo de segurança, assinatura de drivers", zh: "安全模式、禁用驱动签名");
    fly::menu(x, Some((null_mut(), "\u{E777}", t!("Перезагрузить в…", "Restart to…", ja: "再起動先…", pt: "Reiniciar em…", zh: "重启到…").to_string(), sub.to_string())), items, |i| {
        let args: &[&str] = if i == 0 { &["/r", "/o", "/t", "0"] } else { &["/r", "/fw", "/t", "0"] };
        let ok = Command::new("shutdown.exe").args(args).creation_flags(NO_WINDOW).status().is_ok_and(|s| s.success());
        if !ok {
            let t = t!("Windows отказала в такой перезагрузке (нужны UEFI и права администратора)", "Windows refused this restart (it needs UEFI and administrator rights)", ja: "この再起動は拒否されました (UEFI と管理者権限が必要です)", pt: "O Windows recusou (precisa de UEFI e direitos de administrador)", zh: "Windows 拒绝了此重启（需要 UEFI 和管理员权限）");
            MessageBoxW(BAR.load(Relaxed) as HWND, wide(t).as_ptr(), wide("WinRust").as_ptr(), MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND);
        }
    });
}

/// Leave the desktop and all file windows alone when closing the Dock.
pub(crate) fn close_bar() {
    unsafe { PostMessageW(BAR.load(Relaxed) as HWND, WM_CLOSE, 0, 0); }
}

/// Draws the power buttons; `cell(start, len)` is the button's rectangle along the bar.
unsafe fn paint_power(dc: HDC, l: &Layout, hot: i32, f_glyph: HFONT, cell: impl Fn(i32, i32) -> RECT) {
    let pill = cell(l.power.0, l.power.1 - l.power.0);
    if !glass() && !clear() {
        if pargb_dc() {
            fill_a(dc, pill, pal().hover, 150, sc(8));
        } else {
            fill(dc, pill, mix(pal().bg, pal().hover, 0.6), sc(8));
        }
    }
    let prev_f = SelectObject(dc, f_glyph);
    for (i, &k) in power_keys().iter().enumerate() {
        let rc = cell(l.power.0 + i as i32 * sc(32), sc(32));
        glow(dc, k, hot == k, rc, mix(pal().bg, pal().hover, 0.6), mix(pal().hover, pal().accent, 0.35), sc(8));
        text(dc, match k { POW_R => "\u{E777}", POW_S => "\u{E7E8}", _ => "\u{E765}" }, rc, bar_ink(), DT_CENTER);
    }
    SelectObject(dc, prev_f);
}

/// The buttons that share the row with Start and the apps, without the hidden ones (#277).
fn lead_keys() -> &'static [i32] {
    if opt(Opt::SearchPill) != 0 && opt(Opt::NoSearch) == 0 && !vert() {
        // the wide search field takes four slots (#228)
        return if opt(Opt::NoTaskView) == 0 { &[SEARCH, SEARCH, SEARCH, SEARCH, TASKVIEW] } else { &[SEARCH; 4] };
    }
    match (opt(Opt::NoSearch) == 0, opt(Opt::NoTaskView) == 0) {
        (true, true) => &[SEARCH, TASKVIEW],
        (true, false) => &[SEARCH],
        (false, true) => &[TASKVIEW],
        (false, false) => &[],
    }
}

fn first_button() -> usize {
    usize::from(opt(Opt::ShowStart) == 0)
}

pub(crate) unsafe fn toggle_start() {
    if win_reveal::panel_foreground() { keys(&[VK_ESCAPE]); } else { keys(&[VK_LWIN]); }
}

/// Resolve the same visible slot for painting and hit testing.
fn slot_key(i: i32, lead: &[i32], first: usize) -> i32 {
    // Index zero is the optional native Start button.
    lead.get(i as usize).copied().unwrap_or(i - lead.len() as i32 + first as i32)
}

/// The gear, search and Task View; `dx` offsets shift Gear / Search / Task View when `Style::Glass` expands.
unsafe fn paint_lead_shifted(dc: HDC, l: &Layout, hot: i32, f_glyph: HFONT, cell: impl Fn(i32, i32) -> RECT, gear_dx: i32, search_dx: i32, tv_dx: i32) {
    let prev_f = SelectObject(dc, f_glyph);
    let all = [
        (GEAR, (opt(Opt::NoGear) == 0).then_some(l.gear_x + gear_dx), sc(GEAR_X.1), "\u{E713}"),
        (SEARCH, l.lead_pos(SEARCH).map(|x| x + search_dx), l.bw, "\u{E721}"),
        (TASKVIEW, l.lead_pos(TASKVIEW).map(|x| x + tv_dx), l.bw, "\u{E7C4}"),
    ];
    for (k, at, len, glyph) in all {
        let Some(at) = at else { continue };
        let slots = lead_keys().iter().filter(|&&x| x == k).count() as i32;
        if slots > 1 {
            let rc = cell(at, slots * (l.bw + l.gap) - l.gap);
            if glass() && hot != k {
                let (c, a) = if GLASS_DARK_BG.get() { (rgb(255, 255, 255), 38) } else { (rgb(18, 24, 38), 22) };
                fill_a(dc, rc, c, a, sc(16));
            }
            glow(dc, k, hot == k, rc, mix(pal().bg, pal().hover, 0.7), pal().hover, sc(16));
            let lead_dim = if clear() || glass() { bar_dim() } else { pal().dim };
            text(dc, glyph, RECT { right: rc.left + sc(36), ..rc }, lead_dim, DT_CENTER);
            SelectObject(dc, bar_fonts()[0]);
            let at = RECT { left: rc.left + sc(38), right: rc.right - sc(8), ..rc };
            text(dc, t!("Поиск", "Search", ja: "検索", pt: "Pesquisar", zh: "搜索"), at, lead_dim, DT_LEFT);
            SelectObject(dc, f_glyph);
            continue;
        }
        let rc = cell(at, len);
        glow(dc, k, hot == k, rc, pal().bg, pal().hover, sc(8));
        text(dc, glyph, rc, if hot == k || glass() { bar_ink() } else if clear() { bar_dim() } else { mix(pal().dim, pal().text, 0.5) }, DT_CENTER);
    }
    SelectObject(dc, prev_f);
}

struct Layout {
    gear_x: i32,  // Style/Bar settings gear: far left normally, or right of Start when start_left is on
    x0: i32,      // first slot of the main group: Search, Task View, then Start (unless start_left) and apps
    bw: i32,
    gap: i32,
    power: (i32, i32),
    apps: (i32, i32),
    sys: (i32, i32),
    lead: i32, // how many slots the row gives to search and Task View
    perf: (i32, i32),
    wid: (i32, i32), // the mods' widgets, between the tray icons and the system group
    clock: (i32, i32),
}

impl Layout {
    fn btn_pos(&self, i: i32) -> i32 {
        self.x0 + (i + self.lead - first_button() as i32) * (self.bw + self.gap)
    }

    /// Where a lead button (search, Task View) starts; None when it is hidden.
    fn lead_pos(&self, key: i32) -> Option<i32> {
        lead_keys().iter().position(|&k| k == key).map(|i| self.x0 + i as i32 * (self.bw + self.gap))
    }
}

#[derive(Clone, PartialEq, Eq)]
enum DragButton { Pin(Vec<u16>), Window(isize) }
struct ButtonDrag {
    button: DragButton, start_x: i32, start_y: i32, moved: bool, foreground: HWND,
    task: Option<app_click::WindowIdentity>,
}
thread_local! { static BUTTON_DRAG: RefCell<Option<ButtonDrag>> = const { RefCell::new(None) }; }

// Crossing the drag threshold alone isn't a reorder. An icon rises under the
// pointer as it grows, so a click can travel several pixels on the other axis.
fn reorder_intent(dx: i32, dy: i32, vertical: bool, threshold: i32, other_slot: bool) -> bool {
    let along = if vertical { dy } else { dx };
    other_slot && along.abs() >= threshold
}

unsafe fn update_button_drag(hwnd: HWND, x: i32, y: i32) -> bool {
    let Some((from, dx, dy, moved)) = BUTTON_DRAG.with_borrow(|d| {
        d.as_ref().map(|d| (d.button.clone(), x - d.start_x, y - d.start_y, d.moved))
    }) else { return false };
    let to = drag_target(hwnd, x, y);
    let other = to.as_ref().is_some_and(|key| *key != from);
    if !moved && !reorder_intent(dx, dy, vert(), sc(6), other) {
        return false;
    }
    if let Some(to) = to.filter(|key| *key != from) {
        if reorder_buttons(from, to) {
            BUTTON_DRAG.with_borrow_mut(|d| {
                if let Some(d) = d { d.moved = true; }
            });
            return true;
        }
    }
    moved
}

fn move_item<T>(items: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from >= items.len() || to >= items.len() || from == to { return false; }
    let item = items.remove(from);
    items.insert(to, item);
    true
}

fn button_key(index: i32) -> Option<DragButton> {
    if index < 1 { return None; }
    BTNS.with_borrow(|b| b.get(index as usize).and_then(key_for_button))
}

fn pressed_index(key: &DragButton) -> Option<i32> {
    BTNS.with_borrow(|buttons| buttons.iter().take(PRIMARY_N.get()).enumerate().skip(1).find_map(|(i, b)| {
        let same = match key {
            DragButton::Window(w) => b.wins.contains(&(*w as HWND)),
            DragButton::Pin(_) => key_for_button(b).as_ref() == Some(key),
        };
        same.then_some(i as i32)
    }))
}

fn key_for_button(button: &Btn) -> Option<DragButton> {
    match button.pin {
        Some(i) => PINS.with_borrow(|pins| pins.get(i).map(|p| DragButton::Pin(p.lnk.clone()))),
        None => button.wins.first().map(|w| DragButton::Window(*w as isize)),
    }
}

fn save_button_order() {
    BUTTON_ORDER.with_borrow(|order| {
        let pins = order.iter().filter_map(|key| match key { DragButton::Pin(path) => Some(std::path::Path::new(&wstr_of(path)).file_name().unwrap_or_default().to_string_lossy().into_owned()), _ => None }).collect::<Vec<_>>().join("\n");
        let _ = std::fs::write(appdata_file("topbar-pin-order.txt"), pins);
    });
}

fn reorder_buttons(from: DragButton, to: DragButton) -> bool {
    let changed = BUTTON_ORDER.with_borrow_mut(|order| {
        if let (Some(from), Some(to)) = (order.iter().position(|x| *x == from), order.iter().position(|x| *x == to)) {
            move_item(order, from, to)
        } else {
            false
        }
    });
    if changed {
        let pins: Vec<Vec<u16>> = BUTTON_ORDER.with_borrow(|order| order.iter().filter_map(|key| match key { DragButton::Pin(path) => Some(path.clone()), _ => None }).collect());
        PINS.with_borrow_mut(|items| items.sort_by_key(|item| pins.iter().position(|p| *p == item.lnk).unwrap_or(usize::MAX)));
        refresh_buttons();
    }
    changed
}

unsafe fn drag_target(hwnd: HWND, x: i32, y: i32) -> Option<DragButton> {
    let mut rect: RECT = zeroed();
    GetClientRect(hwnd, &mut rect);
    let (pl, _, pr, _) = dock_pad();
    let (axis, length) = if vert() { (y, rect.bottom) } else { (x - pl, (rect.right - pl - pr).max(1)) };
    // Use the same expanded slot boundaries as painting and click hit-testing.
    if !vert() && glass_magnify() {
        if let Some(key) = LAST_WAVE.with_borrow(|wave| {
            wave.as_ref().and_then(|(_, _, slots)| wave_hit(slots, axis as f32, true))
        }) {
            return button_key(key);
        }
    }
    let layout = layout(length);
    let count = primary_n() as i32;
    let lead = layout.lead - first_button() as i32; // the same slots as Layout::btn_pos
    drag_slot(axis, layout.x0, layout.bw, layout.gap, count, layout.apps.0, lead).and_then(button_key)
}

/// The button under `axis`: button i sits in slot i + `lead` from x0 (Layout::btn_pos); Start (0) is never a target.
fn drag_slot(axis: i32, x0: i32, bw: i32, gap: i32, count: i32, apps_left: i32, lead: i32) -> Option<i32> {
    if count <= 1 || bw <= 0 || gap < 0 || axis < x0 || axis >= apps_left { return None; }
    Some(((axis - x0 + gap / 2) / (bw + gap) - lead).clamp(1, count - 1))
}

fn button_width(avail: i32, count: i32, gap: i32, min_bw: i32, max_bw: i32) -> i32 {
    (((avail.max(0) + gap) / count.max(1)) - gap).clamp(min_bw, max_bw)
}

fn layout(w: i32) -> Layout {
    let (gap_u, max_bw_u) = icon_spacing_metrics(icon_compact_pct(), glass_magnify(), i18n::style::bar_size());
    let gap = sc(gap_u);
    let end_pad = dock_end_pad();
    let clock = (w - sc(6) - end_pad - clock_w(), w - sc(6) - end_pad);
    let power = (clock.0 - sc(4) - sc(32) * power_keys().len() as i32, clock.0 - sc(4));
    let sys = (power.0 - sc(4) - sys_w(), power.0 - sc(4));
    let widget_width = widgets::width();
    let tray_width = sc(24) * tray_count() as i32;
    let gear_w = if opt(Opt::NoGear) != 0 { 0 } else { sc(GEAR_X.1 + 6) };
    let left_start = sc(GEAR_X.0) + end_pad;
    let btns_len = primary_n().saturating_sub(first_button()) as i32;
    let lead = lead_keys().len() as i32;
    let total_n = btns_len + lead; // + the search and Task View slots
    let min_buttons = (total_n * (sc(16) + gap) - gap).max(0);
    let room = sys.0 - widget_width - tray_width - sc(8) - left_start - gear_w - min_buttons;
    let perf = (sys.0 - monitor::fitted_width(room), sys.0);
    let wid = (perf.0 - widget_width, perf.0);
    let apps = (wid.0 - tray_width, wid.0);
    let right_edge = apps.0 - sc(8); // keep the button group clear of the tray on the right
    let bw = button_width(
        right_edge - left_start - gear_w,
        total_n,
        gap,
        sc(16),
        sc(max_bw_u),
    );
    let group_w = (total_n * (bw + gap) - gap).max(0);
    // ...but never so far right that the windows' buttons run into the tray: then the whole row shifts left
    let right_limit = right_edge - group_w;
    let gear_x = left_start;
    let left_min = gear_x + gear_w;
    let centered = if dock() {
        left_min + ((right_edge - left_min - group_w) / 2).max(0)
    } else {
        (w - group_w) / 2
    };
    let x0 = if i18n::style::align_left() { 0 } else { centered }.min(right_limit).max(left_min); // clear of the gear (and Start if pinned left)
    Layout { lead, gear_x, x0, bw, gap, power, apps, sys, perf, wid, clock }
}

unsafe fn hit(hwnd: HWND, x: i32, y: i32) -> i32 {
    let mut r: RECT = zeroed();
    GetClientRect(hwnd, &mut r);
    let (pl, pt, pr, pb) = dock_pad();
    // a side bar runs the same layout along its height
    let (x, l, ly, ph) = if vert() {
        (y, layout(r.bottom), 0, r.right)
    } else {
        let lx = x - pl;
        let ly = y - pt;
        let pw = (r.right - pl - pr).max(1);
        let ph = (r.bottom - pt - pb).max(1);
        let l = layout(pw);
        if glass_magnify() {
            let wave = LAST_WAVE.with_borrow(|w| w.clone());
            if let Some((left_exp, right_exp, slots)) = wave {
                let ldx = left_exp.round() as i32;
                let rdx = right_exp.round() as i32;
                if lx < -ldx || lx >= pw + rdx {
                    return NONE;
                }
                let fx = lx as f32;
                let in_bar_y = ly >= 0 && ly < ph;
                if let Some(k) = wave_hit(&slots, fx, in_bar_y) {
                    return k;
                }
                if !in_bar_y {
                    return NONE;
                }
                let rx = lx - rdx;
                if rx >= l.clock.1 { return if LEGACY_TASKBAR { SHOWDESK } else { NONE }; }
                if rx >= l.clock.0 { return CLOCK; }
                if rx >= l.power.0 { return power_keys().get(((rx - l.power.0) / sc(32)) as usize).copied().unwrap_or(NONE); }
                if rx >= l.sys.0 {
                    let d = rx - l.sys.0;
                    let (lw, ww) = (sc(SYS_LANG), sc(SYS_WIFI));
                    return if d < lw { LANG } else if d < lw + ww { WIFI_I } else if d < lw + ww + sc(SYS_VOL) { VOL_I } else if BAT.get().0 >= 0 { BAT_I } else { NONE };
                }
                if rx >= l.perf.0 { return PERFORMANCE; }
                if rx >= l.wid.0 { return NONE; }
                if rx >= l.apps.0 { return TAPP + (rx - l.apps.0) / sc(24); }
                let kx = lx + ldx;
                if opt(Opt::NoGear) == 0 && kx < l.gear_x + sc(GEAR_X.1) {
                    return GEAR;
                }
                return NONE;
            }
        }
        if lx < 0 || lx >= pw || (!glass_magnify() && (ly < 0 || ly >= ph)) {
            return NONE;
        }
        (lx, l, ly, ph)
    };
    let _ = (ly, ph);
    if opt(Opt::NoGear) == 0 && x < l.gear_x + sc(GEAR_X.1) {
        return GEAR;
    }
    if x >= l.clock.1 {
        return if LEGACY_TASKBAR { SHOWDESK } else { NONE };
    }
    if x >= l.clock.0 {
        return CLOCK;
    }
    if x >= l.power.0 {
        return power_keys().get(((x - l.power.0) / sc(32)) as usize).copied().unwrap_or(NONE);
    }
    if x >= l.sys.0 {
        let d = x - l.sys.0;
        let (lw, ww) = (sc(SYS_LANG), sc(SYS_WIFI));
        return if d < lw { LANG } else if d < lw + ww { WIFI_I } else if d < lw + ww + sc(SYS_VOL) { VOL_I } else if BAT.get().0 >= 0 { BAT_I } else { NONE };
    }
    if x >= l.perf.0 { return PERFORMANCE; }
    if x >= l.wid.0 {
        return NONE; // a widget is text only
    }
    if x >= l.apps.0 {
        return TAPP + (x - l.apps.0) / sc(24);
    }
    let n = primary_n().saturating_sub(first_button()) as i32 + l.lead;
    let (d, i) = (x - l.x0, (x - l.x0) / (l.bw + l.gap));
    if d < 0 || d % (l.bw + l.gap) >= l.bw || i >= n { NONE } else { slot_key(i, lead_keys(), first_button()) }
}

// ---------- animation ----------

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        (x + (y - x) * t) as u32
    };
    ch(0) | ch(8) << 8 | ch(16) << 16
}

fn ease(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn now_instant_ms() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() * 1000.0 + 1000.0
}

unsafe fn now_ms() -> u64 {
    now_instant_ms() as u64
}

/// Eased 0..1 hover value of one element: glides toward `on` (1) / off (0) instead of jumping. Sets BUSY while it moves,
/// the painter then schedules another frame.
unsafe fn hv(key: i32, on: bool) -> f32 {
    let now = now_ms();
    let target = if on { 1.0 } else { 0.0 };
    let v = HV.with_borrow_mut(|m| {
        let e = m.entry(key).or_insert((0.0, now));
        let dt = now.saturating_sub(e.1).min(50) as f32; // a long pause must not make the first frame jump
        e.1 = now;
        e.0 = if e.0 < target { (e.0 + dt / 130.0).min(target) } else { (e.0 - dt / 180.0).max(target) };
        e.0
    });
    if v != target {
        BUSY.set(true);
    }
    ease(v)
}

unsafe fn fill_bar_state(dc: HDC, r: RECT, th: f32, ta: f32, tp: f32, from: u32, to: u32, active_bg: u32, rad: i32) {
    if pargb_dc() {
        if clear() {
            let c = if tp > 0.0 {
                mix(rgb(255, 255, 255), pal().accent, 0.55 * tp)
            } else if ta > th {
                mix(rgb(255, 255, 255), pal().accent, 0.30)
            } else {
                rgb(255, 255, 255)
            };
            let a = ((th * 68.0).max(ta * 88.0).max(tp * 125.0)).round().clamp(0.0, 255.0) as u8;
            fill_a(dc, r, c, a, rad);
        } else if glass() {
            let c = if tp > 0.0 {
                pal().accent
            } else if ta > th {
                mix(rgb(255, 255, 255), pal().accent, 0.24)
            } else {
                rgb(255, 255, 255)
            };
            let a = ((th * 86.0).max(ta * 108.0).max(tp * 145.0)).round().clamp(0.0, 255.0) as u8;
            fill_a(dc, r, c, a, rad);
        } else {
            let c = mix(mix(mix(from, to, th), active_bg, ta), pal().accent, 0.5 * tp);
            let a = ((th * 220.0).max(ta * 235.0).max(tp * 245.0)).round().clamp(0.0, 255.0) as u8;
            fill_a(dc, r, c, a, rad);
        }
    } else {
        fill(dc, r, mix(mix(mix(from, to, th), active_bg, ta), pal().accent, 0.5 * tp), rad);
    }
}

/// Rounded highlight that fades in and out; `from` is the colour it sits on. A click also flashes it in the accent colour.
pub(crate) unsafe fn glow(dc: HDC, key: i32, on: bool, r: RECT, from: u32, to: u32, rad: i32) {
    let t = hv(key, on);
    let p = press_t(key);
    if t > 0.01 || p > 0.0 {
        if pargb_dc() {
            fill_bar_state(dc, r, t, 0.0, p, from, to, to, rad);
        } else {
            fill(dc, r, mix(mix(from, to, t), pal().accent, 0.5 * p), rad);
        }
    }
}

/// Translucent rounded highlight for layered glass flyouts: fills `base_a + (hover_a - base_a) * t`.
pub(crate) unsafe fn glow_a(dc: HDC, key: i32, on: bool, r: RECT, base_col: u32, hover_col: u32, base_a: u8, hover_a: u8, rad: i32) {
    let t = hv(key, on);
    let p = press_t(key);
    if pargb_dc() {
        let mut col = mix(base_col, hover_col, t);
        let mut a = base_a as f32 + (hover_a as f32 - base_a as f32) * t;
        if p > 0.0 {
            col = mix(col, pal().accent, 0.35 * p);
            a = a.max(hover_a as f32 + 30.0 * p);
        }
        let a_u8 = a.round().clamp(0.0, 255.0) as u8;
        if a_u8 > 0 {
            fill_a(dc, r, col, a_u8, rad);
        }
    } else {
        glow(dc, key, on, r, base_col, hover_col, rad);
    }
}

thread_local! {
    static PRESS: Cell<(i32, u64)> = const { Cell::new((i32::MIN, 0)) }; // last clicked element and when
    static BOUNCE: Cell<(i32, u64)> = const { Cell::new((i32::MIN, 0)) }; // clicked icon bounce on Style::Glass
    static SEEN: RefCell<HashMap<isize, u64>> = RefCell::new(HashMap::new()); // when each taskbar button first showed
    static MAG_ON: Cell<bool> = const { Cell::new(false) };
    static MAG_TARGET_X: Cell<f32> = const { Cell::new(0.0) };
    static MAG_X: Cell<f32> = const { Cell::new(0.0) };
    static MAG_P: Cell<f32> = const { Cell::new(0.0) };
    static MAG_T: Cell<f64> = const { Cell::new(0.0) };
    static LAST_WAVE: RefCell<Option<(f32, f32, Vec<(i32, f32, f32)>)>> = const { RefCell::new(None) };
}

struct DockWave {
    scales: Vec<f32>,
    centers: Vec<f32>,
    half_widths: Vec<f32>,
    left_exp: f32,
    right_exp: f32,
}

/// Resolves a point `fx` against exact non-overlapping `(key, x0, x1)` wave intervals; negative keys (`SEARCH`, `TASKVIEW`) only match inside the bar body.
fn wave_hit(slots: &[(i32, f32, f32)], fx: f32, in_bar_y: bool) -> Option<i32> {
    slots
        .iter()
        .find(|&&(k, x0, x1)| fx >= x0 && fx < x1 && (in_bar_y || k >= 0))
        .map(|&(k, _, _)| k)
}

/// Computes elastic macOS Dock magnification with symmetric, zero-ripple expansion around the center strip.
#[allow(clippy::too_many_arguments)]
fn compute_dock_wave(
    base_centers: &[f32],
    is_app: &[bool],
    slot_step: f32,
    base_icon: f32,
    cursor_x: f32,
    radius: f32,
    max_extra: f32,
    strength: f32,
    max_left: f32,
    max_right: f32,
) -> DockWave {
    let n = base_centers.len();
    if n == 0 || strength <= 0.0 || slot_step <= 0.0 {
        return DockWave {
            scales: vec![1.0; n],
            centers: base_centers.to_vec(),
            half_widths: vec![0.5 * slot_step; n],
            left_exp: 0.0,
            right_exp: 0.0,
        };
    }
    let mut scales = Vec::with_capacity(n);
    let mut dws = Vec::with_capacity(n);
    let mut raw_total = 0.0f32;
    for i in 0..n {
        let sc_i = if is_app.get(i).copied().unwrap_or(false) {
            magnify_scale(base_centers[i] - cursor_x, radius, max_extra, strength)
        } else {
            1.0
        };
        let dw_i = (base_icon * (sc_i - 1.0) * 0.78).max(0.0);
        raw_total += dw_i;
        scales.push(sc_i);
        dws.push(dw_i);
    }
    let max_l = max_left.max(0.0);
    let max_r = max_right.max(0.0);
    let total_exp = raw_total.min(max_l + max_r);
    let mut left_exp = (0.5 * total_exp).min(max_l);
    let right_exp = (total_exp - left_exp).min(max_r);
    left_exp = (total_exp - right_exp).min(max_l);
    let scale_dw = if raw_total > 1e-4 { (left_exp + right_exp) / raw_total } else { 0.0 };

    let mut centers = Vec::with_capacity(n);
    let mut half_widths = Vec::with_capacity(n);
    let mut acc_dw = 0.0f32;
    for i in 0..n {
        let eff_dw = dws[i] * scale_dw;
        centers.push(base_centers[i] - left_exp + acc_dw + 0.5 * eff_dw);
        half_widths.push(0.5 * (slot_step + eff_dw));
        acc_dw += eff_dw;
    }
    DockWave { scales, centers, half_widths, left_exp, right_exp }
}

/// Two damped macOS-style icon bounces over 640 ms (`0.0..=1.0`).
fn dock_bounce(elapsed_ms: f32) -> f32 {
    if !(0.0..640.0).contains(&elapsed_ms) {
        return 0.0;
    }
    let t = elapsed_ms / 640.0;
    (2.0 * std::f32::consts::PI * t).sin().abs() * (-2.4 * t).exp()
}

unsafe fn bounce_offset(key: i32) -> i32 {
    if !glass_magnify() || key < 0 {
        return 0;
    }
    let (k, t0) = BOUNCE.get();
    if k != key {
        return 0;
    }
    let dt = now_ms().saturating_sub(t0) as f32;
    if dt >= 640.0 {
        return 0;
    }
    BUSY.set(true);
    (dock_bounce(dt) * sc(14) as f32).round() as i32
}

/// Smooth macOS Dock cosine-bell magnification curve: 1.0 outside `radius`, peaking at `1.0 + max_extra * strength`.
fn magnify_scale(dist: f32, radius: f32, max_extra: f32, strength: f32) -> f32 {
    if strength <= 0.0 || radius <= 0.0 {
        return 1.0;
    }
    let d = dist.abs();
    if d >= radius {
        return 1.0;
    }
    1.0 + max_extra * strength.clamp(0.0, 1.0) * 0.5 * (1.0 + (std::f32::consts::PI * d / radius).cos())
}

/// Deadband + backlash filter for horizontal Dock magnification cursor target:
/// absorbs sub-threshold mouse sensor tremor while tracking continuous slides 1:1.
fn debounce_mag_target(prev: f32, raw: f32, half_band: f32) -> f32 {
    let d = raw - prev;
    if d.abs() <= half_band {
        prev
    } else {
        raw - d.signum() * (half_band * 0.5)
    }
}

/// Advances macOS hover wave animation for Style::Glass; returns `(cursor_x_in_pill, eased_strength)`.
unsafe fn step_magnify() -> (f32, f32) {
    if !glass_magnify() || opt(Opt::NoMagnify) != 0 {
        MAG_ON.set(false);
        MAG_P.set(0.0);
        return (0.0, 0.0);
    }
    let now = now_instant_ms();
    let prev = MAG_T.replace(now);
    let dt = if prev == 0.0 { 16.0 } else { (now - prev).clamp(0.5, 50.0) as f32 };
    let target = if MAG_ON.get() { 1.0 } else { 0.0 };
    let p = MAG_P.get();
    let next_p = if p < target { (p + dt / 150.0).min(target) } else { (p - dt / 200.0).max(target) };
    MAG_P.set(next_p);
    let tx = MAG_TARGET_X.get();
    let mx = MAG_X.get();
    let next_x = if !MAG_ON.get() {
        mx
    } else {
        let k = 1.0 - (-dt / 38.0).exp();
        if (tx - mx).abs() < 0.15 { tx } else { mx + (tx - mx) * k }
    };
    MAG_X.set(next_x);
    if next_p != target || (MAG_ON.get() && (tx - next_x).abs() >= 0.15) {
        BUSY.set(true);
    }
    (next_x, ease(next_p))
}

/// Marks `key` as just clicked / dropped on: its highlight flashes and its icon squeezes for a moment.
unsafe fn press(key: i32) {
    let now = now_ms();
    PRESS.set((key, now));
    if glass_magnify() && key >= 0 {
        BOUNCE.set((key, now));
    }
}

/// 1.0 right after the click, easing to 0 over 320 ms (keeps the painter running meanwhile).
unsafe fn press_t(key: i32) -> f32 {
    let (k, t0) = PRESS.get();
    let t = now_ms().saturating_sub(t0) as f32 / 320.0;
    if k != key || t >= 1.0 {
        return 0.0;
    }
    BUSY.set(true);
    (1.0 - t) * (1.0 - t)
}

fn appearance_key(b: &Btn) -> isize {
    b.pin.map(|p| -(p as isize) - 1).or_else(|| b.wins.first().map(|&w| w as isize)).unwrap_or(0)
}

// Keep the first-paint timestamp across refreshes, including secondary bars.
// Forget removed buttons before Windows can reuse their handles.
fn prune_appearances(btns: &[Btn]) {
    SEEN.with_borrow_mut(|seen| {
        if seen.is_empty() { return; }
        if btns.len() <= 32 {
            seen.retain(|key, _| btns.iter().any(|b| appearance_key(b) == *key));
        } else {
            let live: std::collections::HashSet<_> = btns.iter().map(appearance_key).collect();
            seen.retain(|key, _| live.contains(key));
        }
    });
}

/// 0..1 over 260 ms after a taskbar button first appears: new windows pop in instead of snapping into place.
unsafe fn appear(key: isize) -> f32 {
    let now = now_ms();
    let t0 = SEEN.with_borrow_mut(|m| *m.entry(key).or_insert(now));
    let t = now.saturating_sub(t0) as f32 / 260.0;
    if t >= 1.0 {
        return 1.0;
    }
    BUSY.set(true);
    ease(t)
}

/// How far the bar sits below its place: it rises in at start and drops out of the way (and back) when a fullscreen
/// window takes the screen.
fn bar_off() -> i32 {
    ((1.0 - ease(BAR_P.get())) * (bar_h() + dock_gap()) as f32) as i32
}

unsafe fn bar_anim(hwnd: HWND) {
    BAR_T.set(now_ms());
    let hide = FULLSCREEN.load(Relaxed) || DESK_HIDE.load(Relaxed);
    BAR_ANIM_DIR.set(if hide { -1 } else { 1 });
    SetTimer(hwnd, 5, 10, None);
}

unsafe fn bar_step(hwnd: HWND) {
    if native_taskbar::yielded() { KillTimer(hwnd, 5); BAR_ANIM_DIR.set(0); return; }
    // hides for a fullscreen game or video, or when DESK_HIDE is active (auto-hide or dock covered by foreground window)
    let target = if FULLSCREEN.load(Relaxed) || DESK_HIDE.load(Relaxed) { 0.0 } else { 1.0 };
    if target == 0.0 {
        LIVE_CAP_PAUSED.store(true, Relaxed);
    }
    let now = now_ms();
    let dt = now.saturating_sub(BAR_T.replace(now)).min(50) as f32;
    let p = BAR_P.get();
    let p = if p < target { (p + dt / 380.0).min(target) } else { (p - dt / 240.0).max(target) };
    BAR_P.set(p);
    let shown = p > 0.0 && IsWindowVisible(hwnd) == 0;
    if shown {
        monitor::sync(hwnd);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        if glass() {
            sync_live_capture_state(hwnd, true);
        }
    } else if target == 0.0 && LIVE_CAP.get().is_some() {
        sync_live_capture_state(hwnd, false);
    }
    // on top of the other topmost windows only when it comes back; sliding away must not raise it over a fullscreen game
    let z_flag = if shown { 0 } else { SWP_NOZORDER };
    let ulw_sync = if dock() && !vert() {
        let (px, py, nw, nh) = bar_win_rect();
        let mut r: RECT = zeroed();
        let got = GetWindowRect(hwnd, &mut r) != 0;
        let changed = !got || r.left != px || r.top != py || (r.right - r.left) != nw || (r.bottom - r.top) != nh;
        let sized = !got || (r.right - r.left) != nw || (r.bottom - r.top) != nh;
        SetWindowPos(hwnd, HWND_TOPMOST, px, py, nw, nh, SWP_NOACTIVATE | z_flag);
        if changed && !LEGACY_TASKBAR {
            clip_to_work_area(hwnd, (px, py, nw, nh));
        } else if sized && !pargb_bar() {
            SetWindowRgn(hwnd, CreateRoundRectRgn(0, 0, nw + 1, nh + 1, nh, nh), 1);
        }
        if changed && pargb_bar() {
            InvalidateRect(hwnd, null(), 0);
        }
        changed || shown || (p == 1.0 && target == 1.0)
    } else {
        let (px, py) = bar_pos();
        let mut r: RECT = zeroed();
        let got = GetWindowRect(hwnd, &mut r) != 0;
        let changed = !got || r.left != px || r.top != py;
        SetWindowPos(hwnd, HWND_TOPMOST, px, py, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | z_flag);
        if changed && !LEGACY_TASKBAR { clip_to_work_area(hwnd, bar_win_rect()); }
        changed || shown || (p == 1.0 && target == 1.0)
    };
    if pargb_bar() && p > 0.0 && ulw_sync && IsWindowVisible(hwnd) != 0 {
        paint_bar_core(hwnd, None);
        ValidateRect(hwnd, null());
    }
    if p == target {
        KillTimer(hwnd, 5);
        BAR_ANIM_DIR.set(0);
        if p == 0.0 {
            native_glass::hide();
            ShowWindow(hwnd, SW_HIDE); // not just moved away: a hidden bar cannot cover a game
            sync_live_capture_state(hwnd, false);
        } else if glass() {
            sync_live_capture_state(hwnd, true);
        }
    }
}

/// True when the foreground window covers the whole primary monitor (game, F11 video, presentation).
/// A maximized window does not: the bar's reserved strip keeps it below the bar.
unsafe fn fullscreen_now(bar: HWND) -> bool {
    fg_covers(bar).is_some_and(|m| (m.left, m.top) == (0, 0))
}

fn is_non_fullscreen_class(cls: &str) -> bool {
    matches!(
        cls,
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "ApplicationManager_ImmersiveShellWindow"
            | "Shell_LightDismissOverlay"
            | "Shell_InputSwitchTopLevelWindow"
            | "ForegroundStaging"
            | "XamlExplorerHostIslandWindow"
            | "MultitaskingViewFrame"
            | "TaskSwitcherWnd"
            | "TaskSwitcherOverlayWnd"
            | "RustExplorer"
            | "RxChrome"
            | "WinRustClip"
            | "WinRustBarSettings"
            | "WinRustFence"
            | "WinRustFenceGuide"
            | "WinRustFenceEdit"
            | "topbar"
            | "topbar_fly"
            | "topbar_trayfly"
            | "topbar_alttab"
            | "topbar_preview"
            | "topbar_tip"
            | "topbar_volhud"
            | "topbar_glass_bg"
            | "topbar_second"
    )
}

/// The monitor the foreground window covers whole, if it covers one.
unsafe fn fg_covers(bar: HWND) -> Option<RECT> {
    if fly::any_open() && !monitor::pinned() {
        return None;
    }
    let fg = GetForegroundWindow();
    if fg.is_null() || fg == bar || IsWindowVisible(fg) == 0 {
        return None;
    }
    let mut fg_pid = 0u32;
    GetWindowThreadProcessId(fg, &mut fg_pid);
    if fg_pid == std::process::id() {
        return None;
    }
    let mut cls = [0u16; 64];
    let n = GetClassNameW(fg, cls.as_mut_ptr(), 64).max(0) as usize;
    let cls_s = String::from_utf16_lossy(&cls[..n]);
    if is_non_fullscreen_class(&cls_s) {
        return None; // the desktop itself or our own shell/fence/overlay UI is never "fullscreen"
    }
    let mut cloaked = 0u32;
    if DwmGetWindowAttribute(fg, 14, &mut cloaked as *mut _ as *mut _, 4) == 0 && cloaked != 0 {
        return None;
    }
    let fg_ex = GetWindowLongW(fg, GWL_EXSTYLE) as u32;
    if (fg_ex & WS_EX_LAYERED) != 0 {
        if (fg_ex & WS_EX_TRANSPARENT) != 0 {
            return None;
        }
        let (mut alpha, mut flags) = (255u8, 0u32);
        if GetLayeredWindowAttributes(fg, null_mut(), &mut alpha, &mut flags) != 0 && (flags & LWA_ALPHA) != 0 && alpha < 16 {
            return None;
        }
    }
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST), &mut mi);
    let m = mi.rcMonitor;
    // A fullscreen game brought back with Alt+Tab gets the foreground while still minimized and only then switches the screen
    // over: if the bar stayed on top then, the game lost fullscreen again. The window that was fullscreen counts as such
    // while it comes back, and so does any Direct3D game Windows itself reports as fullscreen.
    let mut quns = 0;
    if windows_sys::Win32::UI::Shell::SHQueryUserNotificationState(&mut quns) >= 0 && quns == 3 {
        return Some(m); // QUNS_RUNNING_D3D_FULL_SCREEN
    }
    if IsIconic(fg) != 0 {
        return (fg as isize == FS_WND.get()).then_some(m);
    }
    let mut r: RECT = zeroed();
    GetWindowRect(fg, &mut r);
    let caption = GetWindowLongW(fg, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION;
    let fs = covers_monitor(r, m, caption, IsZoomed(fg) != 0);
    // the snipping overlay covers the screen for a moment: the bar sliding away under it flickered (#224)
    let exe = if fs { exe_of(fg).to_lowercase() } else { String::new() };
    if exe.ends_with("\\snippingtool.exe") || exe.ends_with("\\screenclippinghost.exe") {
        return None;
    }
    if fs {
        FS_WND.set(fg as isize);
        FS_IS_OVERLAY.set(is_task_view_or_switcher_window(fg));
    }
    fs.then_some(m)
}

/// A game switching into fullscreen leaves the screen without any foreground window for a moment, again and again until it
/// settles: the bar must not come back in that moment (it would land on top and knock the game out of fullscreen, which then
/// tries again, in a loop). So the bar returns only once fullscreen has been gone for 1.5 s without a break.
unsafe fn fs_settled(now_fs: bool) -> bool {
    if now_fs {
        FS_OFF.set(0);
        return true;
    }
    if !FULLSCREEN.load(Relaxed) {
        FS_IS_OVERLAY.set(false);
        return false;
    }
    if FS_IS_OVERLAY.replace(false) {
        FS_OFF.set(0);
        return false;
    }
    if now_ms().saturating_sub(FS_LEFT.get()) < 1500 {
        FS_OFF.set(0);
        return false;
    }
    // the same window back with a frame (video left fullscreen) or gone: no game switching, no wait (#269)
    let w = FS_WND.get() as HWND;
    if !w.is_null() && (IsWindow(w) == 0 || (GetForegroundWindow() == w && IsIconic(w) == 0 && GetWindowLongW(w, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION)) {
        FS_OFF.set(0);
        return false;
    }
    let now = now_ms();
    if FS_OFF.get() == 0 {
        FS_OFF.set(now);
    }
    if now.saturating_sub(FS_OFF.get()) < 1500 {
        return true;
    }
    FS_OFF.set(0);
    false
}

/// A framed maximized window overhangs the monitor by its border and is not fullscreen (#88); but a game in "borderless
/// window" mode that keeps its caption style while sized to the monitor (SDL, GLFW, Dota 2 and others) is. Such a window
/// can sit a pixel past the monitor edge (Minecraft: 1921 wide on a 1920 monitor), so it has to "cover", not "equal".
fn covers_monitor(r: RECT, m: RECT, caption: bool, zoomed: bool) -> bool {
    if zoomed {
        // A maximized app with a custom title bar can now occupy the full
        // monitor too. Keep edge reveal available for those windows.
        return false;
    }
    if caption && (r.left < m.left - 1 || r.top < m.top - 1) {
        return false; // its border overhangs: a framed window sized like a maximized one (Firefox after restore, #237)
    }
    r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
}

/// The hidden icons are open, or a menu (a tray app's) is: auto-hide waits (#345).
unsafe fn tray_in_use() -> bool {
    IsWindowVisible(TRAYFLY.get()) != 0 || IsWindowVisible(FindWindowW(wide("#32768").as_ptr(), null())) != 0
}

#[allow(clippy::too_many_arguments)]
fn pointer_over_bar(pt_x: i32, pt_y: i32, sw: i32, sh: i32, is_vert: bool, is_left: bool, is_top: bool, is_dock: bool, bx: i32, bw: i32, bh: i32, gap: i32, bar_p: f32) -> bool {
    let in_x = pt_x >= 0 && pt_x < sw;
    let in_y = pt_y >= 0 && pt_y < sh;
    if is_vert {
        if !in_y {
            return false;
        }
        if is_left {
            (pt_x >= 0 && pt_x <= 1) || (pt_x >= 0 && pt_x < bh && bar_p > 0.0)
        } else {
            (pt_x >= sw - 2 && pt_x < sw) || (pt_x >= sw - bh && pt_x < sw && bar_p > 0.0)
        }
    } else if is_top {
        if !in_x {
            return false;
        }
        (pt_y >= 0 && pt_y <= 1) || (bar_p > 0.0 && pt_y >= 0 && pt_y < bh + gap && (!is_dock || (pt_x >= bx - 12 && pt_x < bx + bw + 12)))
    } else {
        if !in_x {
            return false;
        }
        (pt_y >= sh - 2 && pt_y < sh) || (bar_p > 0.0 && pt_y >= sh - bh - gap && pt_y < sh && (!is_dock || (pt_x >= bx - 12 && pt_x < bx + bw + 12)))
    }
}

unsafe fn bar_covered(hwnd: HWND) -> bool {
    if fly::any_open() && !monitor::pinned() {
        return false;
    }
    let fg = GetForegroundWindow();
    if fg.is_null() || fg == hwnd || IsWindowVisible(fg) == 0 || IsIconic(fg) != 0 {
        return false;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(fg, &mut pid);
    if pid == std::process::id() {
        return false;
    }
    let mut cls = [0u16; 64];
    let n = GetClassNameW(fg, cls.as_mut_ptr(), 64).max(0) as usize;
    let cls_s = String::from_utf16_lossy(&cls[..n]);
    if is_non_fullscreen_class(&cls_s) {
        return false;
    }
    let mut cloaked = 0u32;
    if DwmGetWindowAttribute(fg, 14, &mut cloaked as *mut _ as *mut _, 4) == 0 && cloaked != 0 {
        return false;
    }
    let ex = GetWindowLongW(fg, GWL_EXSTYLE) as u32;
    if (ex & WS_EX_LAYERED) != 0 {
        if (ex & WS_EX_TRANSPARENT) != 0 {
            return false;
        }
        let (mut alpha, mut flags) = (255u8, 0u32);
        if GetLayeredWindowAttributes(fg, null_mut(), &mut alpha, &mut flags) != 0 && (flags & LWA_ALPHA) != 0 && alpha < 16 {
            return false;
        }
    }
    let fr = frame(fg);
    let (bx, by, bw, bh) = if vert() {
        let (l, t, r, b) = usable_screen();
        (edge_coord(l, r, bar_h(), 0, i18n::style::side() == i18n::style::Side::Left), t, bar_h(), b - t)
    } else {
        let (px, pw) = bar_x_w();
        (px, bar_top(), pw, bar_h())
    };
    fr.right > bx && fr.left < bx + bw && fr.bottom > by && fr.top < by + bh
}

fn should_desk_hide(mode: i18n::style::AutoHide, covered: bool, fs: bool, elapsed_ms: u64, delay_ms: u64) -> bool {
    match mode {
        i18n::style::AutoHide::Off => false,
        i18n::style::AutoHide::Always => !fs && elapsed_ms >= delay_ms,
        i18n::style::AutoHide::Smart => covered && !fs && elapsed_ms >= delay_ms,
    }
}

unsafe fn pointer_over_dock() -> bool {
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let (left, top, right, bottom) = usable_screen();
    let (sw, sh) = (right - left, bottom - top);
    let (bx, bw) = bar_x_w();
    pointer_over_bar(
        pt.x - left,
        pt.y - top,
        sw,
        sh,
        vert(),
        i18n::style::side() == i18n::style::Side::Left,
        at_top(),
        dock() && !vert(),
        bx - left,
        bw,
        bar_h(),
        dock_gap(),
        BAR_P.get(),
    )
}

unsafe fn fs_update(hwnd: HWND) {
    let reveal = win_reveal::active(hwnd);
    let was_yielded = native_taskbar::yielded();
    let yielded = native_taskbar::handoff(reveal);
    second::update(hwnd, reveal);
    if yielded {
        if !was_yielded || IsWindowVisible(hwnd) != 0 {
            KillTimer(hwnd, 5);
            BAR_ANIM_DIR.set(0);
            BAR_P.set(0.0);
            LIVE_CAP_PAUSED.store(true, Relaxed);
            native_glass::hide();
            SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, SWP_HIDEWINDOW | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE | SWP_NOSIZE);
            sync_live_capture_state(hwnd, false);
        }
        if !FS_POLL.replace(true) { SetTimer(hwnd, 3, 250, None); }
        return;
    }
    if was_yielded { DESK_T.set(now_ms()); }
    let fs = if reveal {
        FS_OFF.set(0);
        FS_IS_OVERLAY.set(false);
        false
    } else {
        fs_settled(fullscreen_now(hwnd))
    };
    // Skip cursor and layout work unless the pointer can affect auto-hide.
    let now = now_ms();
    let mode = i18n::style::autohide_mode();
    let ah = mode != i18n::style::AutoHide::Off;
    let covered = if mode == i18n::style::AutoHide::Smart { bar_covered(hwnd) } else { false };
    let want_auto = match mode {
        i18n::style::AutoHide::Off => false,
        i18n::style::AutoHide::Always => true,
        i18n::style::AutoHide::Smart => covered,
    };
    if reveal || fs || !want_auto || (fly::any_open() && !monitor::pinned()) || pointer_over_dock() || tray_in_use() {
        DESK_T.set(now);
    }
    let delay = match opt(Opt::HideDelay) { 0 => 2000, ms => ms as u64 }; // #321
    let desk = should_desk_hide(mode, covered, fs, now.saturating_sub(DESK_T.get()), delay);
    if DESK_HIDE.swap(desk, Relaxed) != desk {
        bar_anim(hwnd);
    }
    if FULLSCREEN.swap(fs, Relaxed) != fs {
        if fs {
            fly::close_now();
            hide_tip(hwnd);
            volhud::hide();
            thumbs::hide_preview();
        }
        bar_anim(hwnd);
    }
    let want_hidden = fs || desk;
    let want_dir = if want_hidden { -1 } else { 1 };
    let mismatch = (want_hidden && (BAR_P.get() > 0.0 || IsWindowVisible(hwnd) != 0))
        || (!want_hidden && (BAR_P.get() < 1.0 || IsWindowVisible(hwnd) == 0));
    if mismatch && BAR_ANIM_DIR.get() != want_dir {
        bar_anim(hwnd);
    }
    // the 250 ms watch is only needed while the pointer decides (auto-hide, bar away); otherwise
    // the foreground event, ABN_FULLSCREENAPP and the 1 s tick call this
    let poll = reveal || ah || DESK_HIDE.load(Relaxed) || FULLSCREEN.load(Relaxed) || FS_OFF.get() != 0;
    if FS_POLL.replace(poll) != poll {
        if poll {
            SetTimer(hwnd, 3, 250, None);
        } else {
            KillTimer(hwnd, 3);
        }
    }
}

thread_local! {
    static FS_LEFT: Cell<u64> = const { Cell::new(0) }; // when Alt+Tab last picked another window than the fullscreen one
    static FS_POLL: Cell<bool> = const { Cell::new(true) }; // timer 3 runs (set in main)
    static FS_IS_OVERLAY: Cell<bool> = const { Cell::new(false) };
}

fn bar_needs_recovery(visible: bool, cur_rect: (i32, i32, i32, i32), want_rect: (i32, i32, i32, i32), buried: bool, ulw_ok: bool) -> bool {
    !visible || cur_rect != want_rect || buried || !ulw_ok
}

unsafe fn is_bar_buried(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    if (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_TOPMOST as isize) == 0 {
        return true;
    }
    let own_pid = std::process::id();
    let mut cur = GetWindow(hwnd, GW_HWNDPREV);
    for _ in 0..48 {
        if cur.is_null() {
            break;
        }
        if IsWindowVisible(cur) != 0 {
            let mut pid = 0u32;
            GetWindowThreadProcessId(cur, &mut pid);
            if pid != own_pid {
                let mut cloaked = 0u32;
                let is_cloaked = DwmGetWindowAttribute(cur, 14, &mut cloaked as *mut _ as *mut _, 4) == 0 && cloaked != 0;
                let mut r: RECT = zeroed();
                if !is_cloaked && GetWindowRect(cur, &mut r) != 0 && r.right > r.left && r.bottom > r.top {
                    let ex = GetWindowLongPtrW(cur, GWL_EXSTYLE);
                    if (ex & WS_EX_TOPMOST as isize) == 0 {
                        return true;
                    }
                }
            }
        }
        cur = GetWindow(cur, GW_HWNDPREV);
    }
    false
}

/// A bar that should be on screen but is hidden, buried, off its edge or missing an ULW surface is put back (#287).
unsafe fn keep_in_place(hwnd: HWND) {
    if native_taskbar::yielded() || win_reveal::protect_shell() { return; }
    if FULLSCREEN.load(Relaxed) || DESK_HIDE.load(Relaxed) {
        return;
    }
    if BAR_P.get() < 1.0 {
        if BAR_ANIM_DIR.get() != 1 {
            bar_anim(hwnd);
        }
        return;
    }
    let mut r: RECT = zeroed();
    let got = GetWindowRect(hwnd, &mut r) != 0;
    let cur = if got { (r.left, r.top, r.right - r.left, r.bottom - r.top) } else { (0, 0, 0, 0) };
    let want = bar_win_rect();
    let vis = IsWindowVisible(hwnd) != 0;
    let overlay = fly::any_open() || is_task_view_or_switcher_active();
    let buried = !overlay && is_bar_buried(hwnd);
    let ulw_ok = !pargb_bar() || LAST_ULW_OK.get();
    if !bar_needs_recovery(vis, cur, want, buried, ulw_ok) {
        return;
    }
    if !vis {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    if cur != want {
        place(hwnd);
    }
    if (buried || !vis) && !fullscreen_now(hwnd) && !is_task_view_or_switcher_active() {
        SetWindowPos(hwnd, HWND_TOPMOST, want.0, want.1, want.2, want.3, SWP_NOACTIVATE);
    }
    if pargb_bar() {
        paint_bar_core(hwnd, None);
        ValidateRect(hwnd, null());
    }
}

thread_local! { static DRAG_OVER: Cell<i32> = const { Cell::new(NONE) }; }

/// Something dragged from another window and held over an app button brings that app forward (#265).
// shortcut: polled by the 1 s tick, so 1-2 s; an OLE drop target if that feels slow
unsafe fn drag_hover(hwnd: HWND) {
    let mut p = POINT { x: 0, y: 0 };
    GetCursorPos(&mut p);
    // our own presses are in BUTTON_DRAG: not a drag from outside
    let held = GetAsyncKeyState(VK_LBUTTON as i32) < 0 && BUTTON_DRAG.with_borrow(|d| d.is_none()) && WindowFromPoint(p) == hwnd;
    let mut h = NONE;
    if held {
        ScreenToClient(hwnd, &mut p);
        h = hit(hwnd, p.x, p.y);
    }
    if DRAG_OVER.replace(h) != h || button_key(h).is_none() { return; }
    let w = BTNS.with_borrow(|b| b.get(h as usize).and_then(|b| b.wins.first().copied()));
    if let Some(w) = w.filter(|&w| GetForegroundWindow() != w) { bring(w); }
}

/// SetForegroundWindow that also works when the request comes from a keyboard hook (we have not "received input" then).
unsafe fn force_fg(hw: HWND) {
    winrust_common::fg::force(hw);
}

thread_local! {
    // windows topbar itself minimized while maximized: they must come back maximized even if the placement flags lost it (#268)
    static WAS_MAX: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
}

/// Records that `w` is being minimized from a maximized state, so `bring` returns it maximized.
unsafe fn note_minimize(w: HWND) {
    WAS_MAX.with_borrow_mut(|v| {
        v.retain(|&x| x != w && IsWindow(x) != 0);
        if IsZoomed(w) != 0 {
            v.push(w);
        }
    });
}

/// The task button represents an owner even when a modal dialog has
/// disabled it. A newly opened dialog may never have been active yet.
unsafe fn activation_target(owner: HWND) -> HWND {
    if IsWindowEnabled(owner) != 0 {
        return owner;
    }
    unsafe fn usable(w: HWND) -> bool {
        !w.is_null() && IsWindowVisible(w) != 0 && IsWindowEnabled(w) != 0
            && GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE == 0
    }
    for popup in [GetLastActivePopup(owner), GetWindow(owner, GW_ENABLEDPOPUP)] {
        if popup != owner && usable(popup) { return popup; }
    }
    // A nested modal can disable the first dialog before either receives focus.
    // Only search if the normal popup queries failed on a disabled owner.
    unsafe extern "system" fn owned(candidate: HWND, data: LPARAM) -> i32 {
        let (root, found) = &mut *(data as *mut (HWND, HWND));
        let mut parent = GetWindow(candidate, GW_OWNER);
        if parent.is_null() || !usable(candidate) { return 1; }
        for _ in 0..32 {
            if parent == *root {
                *found = candidate;
                return 0;
            }
            parent = GetWindow(parent, GW_OWNER);
            if parent.is_null() { break; }
        }
        1
    }
    let mut search = (owner, owner);
    EnumWindows(Some(owned), (&mut search as *mut (HWND, HWND)) as LPARAM);
    search.1
}

/// Do not synchronously wait for the application to process a restore request.
unsafe fn restore_for_activation(w: HWND) {
    let remembered = WAS_MAX.with_borrow_mut(|v| v.iter().position(|&x| x == w).map(|i| { v.swap_remove(i); }));
    if IsIconic(w) == 0 { return; }
    let mut wp: WINDOWPLACEMENT = zeroed();
    wp.length = size_of::<WINDOWPLACEMENT>() as u32;
    let placed = GetWindowPlacement(w, &mut wp) != 0;
    let was_max = remembered.is_some() || (placed && wp.flags & WPF_RESTORETOMAXIMIZED != 0);
    // Route a normal restore through the application's system command handler,
    // including custom frames which reject a direct change of show state.
    if (!was_max || (placed && wp.flags & WPF_RESTORETOMAXIMIZED != 0))
        && GetWindowThreadProcessId(w, null_mut()) != windows_sys::Win32::System::Threading::GetCurrentThreadId()
        && PostMessageW(w, WM_SYSCOMMAND, SC_RESTORE as usize, 0) != 0 {
        click_status::event("restore-command");
        return;
    }
    let command = if was_max { SW_SHOWMAXIMIZED } else { SW_RESTORE };
    show_app_window(w, command);
}

unsafe fn show_app_window(w: HWND, command: SHOW_WINDOW_CMD) {
    if GetWindowThreadProcessId(w, null_mut()) == windows_sys::Win32::System::Threading::GetCurrentThreadId() {
        ShowWindow(w, command);
    } else {
        ShowWindowAsync(w, command);
    }
}

/// Keyboard switchers may not have received input. Direct clicks instead use
/// app_click's asynchronous request and verification.
pub(crate) unsafe fn bring(w: HWND) {
    if w.is_null() || IsWindow(w) == 0 {
        return;
    }
    restore_for_activation(w);
    // Restore the owner first; its dialog may be hidden while minimized.
    let target = activation_target(w);
    if GetForegroundWindow() != target {
        force_fg(target);
        // A different process may still own the foreground after the request.
        // Only retry if focus has not moved to the app or one of its dialogs.
        if GetForegroundWindow() != target && GetAncestor(GetForegroundWindow(), GA_ROOTOWNER) != w
            && IsWindow(target) != 0 && IsWindowEnabled(target) != 0 && IsWindowVisible(target) != 0 {
            SwitchToThisWindow(target, 1);
        }
    }
}

/// Fills `r` (right / bottom exclusive) in colour `c`; `rad` > 0 rounds the corners (rad = corner diameter), anti-aliased
pub(crate) unsafe fn create_pargb_dib(wdc: HDC, w: i32, h: i32) -> Option<(HDC, HBITMAP, HGDIOBJ, *mut u32)> {
    let (w, h) = (w.max(1), h.max(1));
    let dc = CreateCompatibleDC(wdc);
    if dc.is_null() {
        return None;
    }
    let mut bi: BITMAPINFO = zeroed();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..zeroed()
    };
    let mut bits: *mut std::ffi::c_void = null_mut();
    let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bmp.is_null() || bits.is_null() {
        if !bmp.is_null() {
            DeleteObject(bmp as _);
        }
        DeleteDC(dc);
        return None;
    }
    std::ptr::write_bytes(bits as *mut u8, 0, (w * h * 4) as usize);
    let old = SelectObject(dc, bmp as _);
    Some((dc, bmp, old, bits as *mut u32))
}

unsafe fn add_round_path(path: *mut GpPath, x: f32, y: f32, w: f32, h: f32, rad: f32) {
    let d = rad.min(w).min(h).max(1.0);
    GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
    GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
    GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
    GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
    GdipClosePathFigure(path);
}

fn colorref_argb(c: u32, alpha: u8) -> u32 {
    (alpha as u32) << 24 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255)
}

/// Draws a filled rounded (or square) rectangle with explicit alpha using GDI+ so PARGB buffers keep their alpha channel.
pub(crate) unsafe fn fill_a(dc: HDC, r: RECT, c: u32, alpha: u8, rad: i32) {
    let rad = if style().square() { 0 } else { rad };
    let (w, h) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    if w <= 0.0 || h <= 0.0 || alpha == 0 {
        return;
    }
    let (fg_dc, fg_gp) = FRAME_GP.get();
    let shared = fg_dc == dc && !fg_gp.is_null();
    let mut g: *mut GpGraphics = if shared { fg_gp } else { null_mut() };
    if !shared && (GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null()) {
        let b = CreateSolidBrush(c);
        if rad <= 0 {
            FillRect(dc, &r, b);
        } else {
            let (ob, op) = (SelectObject(dc, b), SelectObject(dc, GetStockObject(NULL_PEN)));
            RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, rad, rad);
            SelectObject(dc, ob);
            SelectObject(dc, op);
        }
        DeleteObject(b);
        return;
    }
    if !shared {
        GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
    }
    let mut br: *mut GpSolidFill = null_mut();
    GdipCreateSolidFill(colorref_argb(c, alpha), &mut br);
    if rad <= 0 {
        let mut rect_path: *mut GpPath = null_mut();
        GdipCreatePath(FillModeAlternate, &mut rect_path);
        let (x, y) = (r.left as f32, r.top as f32);
        GdipAddPathArc(rect_path, x, y, 0.1, 0.1, 180.0, 90.0);
        GdipAddPathArc(rect_path, x + w - 0.1, y, 0.1, 0.1, 270.0, 90.0);
        GdipAddPathArc(rect_path, x + w - 0.1, y + h - 0.1, 0.1, 0.1, 0.0, 90.0);
        GdipAddPathArc(rect_path, x, y + h - 0.1, 0.1, 0.1, 90.0, 90.0);
        GdipClosePathFigure(rect_path);
        GdipFillPath(g, br as *mut GpBrush, rect_path);
        GdipDeletePath(rect_path);
    } else {
        let mut path: *mut GpPath = null_mut();
        GdipCreatePath(FillModeAlternate, &mut path);
        add_round_path(path, r.left as f32, r.top as f32, w, h, rad as f32);
        GdipFillPath(g, br as *mut GpBrush, path);
        GdipDeletePath(path);
    }
    GdipDeleteBrush(br as *mut GpBrush);
    if !shared {
        GdipDeleteGraphics(g);
    }
}

/// Filled rectangle with corners rounded to diameter `rad`; small shapes use GDI+ because GDI's RoundRect is unsmoothed.
/// through GDI+. Plain GDI for square boxes and when GDI+ is not available.
unsafe fn fill(dc: HDC, r: RECT, c: u32, rad: i32) {
    if pargb_dc() {
        fill_a(dc, r, c, 255, rad);
        return;
    }
    let rad = if style().square() { 0 } else { rad };
    let (w, h) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let mut g: *mut GpGraphics = null_mut();
    if rad <= 0 || GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        let b = CreateSolidBrush(c);
        if rad <= 0 {
            FillRect(dc, &r, b);
        } else {
            let (ob, op) = (SelectObject(dc, b), SelectObject(dc, GetStockObject(NULL_PEN)));
            RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, rad, rad);
            SelectObject(dc, ob);
            SelectObject(dc, op);
        }
        DeleteObject(b);
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    GdipSetPixelOffsetMode(g, PixelOffsetModeHalf); // pixel i spans [i, i+1): straight edges stay crisp
    let mut path: *mut GpPath = null_mut();
    GdipCreatePath(FillModeAlternate, &mut path);
    add_round_path(path, r.left as f32, r.top as f32, w, h, rad as f32);
    let mut br: *mut GpSolidFill = null_mut();
    GdipCreateSolidFill(colorref_argb(c, 255), &mut br); // COLORREF -> ARGB
    GdipFillPath(g, br as *mut GpBrush, path);
    GdipDeleteBrush(br as *mut GpBrush);
    GdipDeletePath(path);
    GdipDeleteGraphics(g);
}

struct CanvasDib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
}
impl CanvasDib {
    const fn empty() -> Self {
        Self { dc: null_mut(), bmp: null_mut(), old: null_mut(), bits: null_mut(), w: 0, h: 0 }
    }
    unsafe fn ensure(&mut self, wdc: HDC, w: i32, h: i32) -> Option<(HDC, *mut u32)> {
        let (w, h) = (w.max(1), h.max(1));
        if self.dc.is_null() || self.w != w || self.h != h {
            *self = Self::empty();
            let (dc, bmp, old, bits) = create_pargb_dib(wdc, w, h)?;
            *self = Self { dc, bmp, old, bits, w, h };
        }
        Some((self.dc, self.bits))
    }
}
impl Drop for CanvasDib {
    fn drop(&mut self) {
        unsafe {
            if !self.dc.is_null() {
                if !self.old.is_null() {
                    SelectObject(self.dc, self.old);
                }
                if !self.bmp.is_null() {
                    DeleteObject(self.bmp as _);
                }
                DeleteDC(self.dc);
            }
        }
    }
}

struct TextScratch {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    cap_w: i32,
    cap_h: i32,
    cov: Vec<u8>,
}
impl TextScratch {
    const fn empty() -> Self {
        Self { dc: null_mut(), bmp: null_mut(), old: null_mut(), bits: null_mut(), cap_w: 0, cap_h: 0, cov: Vec::new() }
    }
    unsafe fn ensure(&mut self, ref_dc: HDC, need_w: i32, need_h: i32) -> bool {
        if self.dc.is_null() || need_w > self.cap_w || need_h > self.cap_h {
            let cov = std::mem::take(&mut self.cov);
            let w = need_w.max(self.cap_w).max(64);
            let h = need_h.max(self.cap_h).max(32);
            *self = Self::empty();
            let Some((dc, bmp, old, bits)) = create_pargb_dib(ref_dc, w, h) else {
                self.cov = cov;
                return false;
            };
            *self = Self { dc, bmp, old, bits, cap_w: w, cap_h: h, cov };
        }
        let stride = self.cap_w as usize;
        for y in 0..need_h as usize {
            std::ptr::write_bytes(self.bits.add(y * stride), 0, need_w as usize);
        }
        true
    }
}
impl Drop for TextScratch {
    fn drop(&mut self) {
        unsafe {
            if !self.dc.is_null() {
                if !self.old.is_null() {
                    SelectObject(self.dc, self.old);
                }
                if !self.bmp.is_null() {
                    DeleteObject(self.bmp as _);
                }
                DeleteDC(self.dc);
            }
        }
    }
}

struct CachedIcon {
    w: i32,
    h: i32,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    gp_bmp: *mut GpBitmap,
    scaled_sz: i32,
    s_dc: HDC,
    s_bmp: HBITMAP,
    s_old: HGDIOBJ,
    last_used: u64,
}
impl CachedIcon {
    unsafe fn clear_scaled(&mut self) {
        if !self.s_dc.is_null() {
            if !self.s_old.is_null() {
                SelectObject(self.s_dc, self.s_old);
            }
            if !self.s_bmp.is_null() {
                DeleteObject(self.s_bmp as _);
            }
            DeleteDC(self.s_dc);
        }
        self.s_dc = null_mut();
        self.s_bmp = null_mut();
        self.s_old = null_mut();
        self.scaled_sz = 0;
    }
}
impl Drop for CachedIcon {
    fn drop(&mut self) {
        unsafe {
            if !self.gp_bmp.is_null() {
                GdipDisposeImage(self.gp_bmp as *mut GpImage);
            }
            self.clear_scaled();
            if !self.dc.is_null() {
                if !self.old.is_null() {
                    SelectObject(self.dc, self.old);
                }
                if !self.bmp.is_null() {
                    DeleteObject(self.bmp as _);
                }
                DeleteDC(self.dc);
            }
        }
    }
}

thread_local! {
    static CANVAS_DIB: RefCell<CanvasDib> = const { RefCell::new(CanvasDib::empty()) };
    pub(crate) static FRAME_GP: Cell<(HDC, *mut GpGraphics)> = const { Cell::new((null_mut(), null_mut())) };
    pub(crate) static TEXT_NO_SHADOW: Cell<bool> = const { Cell::new(false) };
    static GP_TEXT_RES: RefCell<GpTextCache> = RefCell::new(GpTextCache::empty());
    static TEXT_SCRATCH: RefCell<TextScratch> = const { RefCell::new(TextScratch::empty()) };
    static ICON_CACHE: RefCell<HashMap<usize, CachedIcon>> = RefCell::new(HashMap::new());
    static ICON_USE_SEQ: Cell<u64> = const { Cell::new(0) };
}

pub(crate) struct TextNoShadowGuard(bool);
impl TextNoShadowGuard {
    pub(crate) fn enter() -> Self {
        Self(TEXT_NO_SHADOW.replace(true))
    }
}
impl Drop for TextNoShadowGuard {
    fn drop(&mut self) {
        TEXT_NO_SHADOW.set(self.0);
    }
}

struct CachedGpFont {
    height: i32,
    weight: i32,
    fam: *mut GpFontFamily,
    font: *mut GpFont,
    is_icon: bool,
}
impl Drop for CachedGpFont {
    fn drop(&mut self) {
        unsafe {
            if !self.font.is_null() {
                GdipDeleteFont(self.font);
            }
            if !self.fam.is_null() {
                GdipDeleteFontFamily(self.fam);
            }
        }
    }
}

struct GpTextCache {
    fonts: HashMap<usize, CachedGpFont>,
    fmt_typo: *mut GpStringFormat,
    fmt_icon: *mut GpStringFormat,
}
impl GpTextCache {
    fn empty() -> Self {
        Self { fonts: HashMap::new(), fmt_typo: null_mut(), fmt_icon: null_mut() }
    }
    unsafe fn ensure_fmts(&mut self) -> (*mut GpStringFormat, *mut GpStringFormat) {
        if self.fmt_typo.is_null() {
            let mut base: *mut GpStringFormat = null_mut();
            if GdipStringFormatGetGenericTypographic(&mut base) == 0 && !base.is_null() {
                GdipCloneStringFormat(base, &mut self.fmt_typo);
                GdipDeleteStringFormat(base);
            }
            if self.fmt_typo.is_null() {
                GdipCreateStringFormat(0, 0, &mut self.fmt_typo);
            }
        }
        if self.fmt_icon.is_null() {
            GdipCreateStringFormat(0x1000, 0, &mut self.fmt_icon);
        }
        (self.fmt_typo, self.fmt_icon)
    }
}
impl Drop for GpTextCache {
    fn drop(&mut self) {
        unsafe {
            self.fonts.clear();
            if !self.fmt_typo.is_null() {
                GdipDeleteStringFormat(self.fmt_typo);
            }
            if !self.fmt_icon.is_null() {
                GdipDeleteStringFormat(self.fmt_icon);
            }
        }
    }
}

pub(crate) fn evict_gp_font_cache() {
    GP_TEXT_RES.with_borrow_mut(|c| c.fonts.clear());
}

pub(crate) struct FrameGpGuard;
impl Drop for FrameGpGuard {
    fn drop(&mut self) {
        let (_, gp) = FRAME_GP.replace((null_mut(), null_mut()));
        if !gp.is_null() {
            unsafe {
                GdipDeleteGraphics(gp);
            }
        }
    }
}

pub(crate) fn evict_icon_cache(ic: HICON) {
    if !ic.is_null() {
        ICON_CACHE.with_borrow_mut(|m| {
            m.remove(&(ic as usize));
        });
    }
}

unsafe fn draw_text_glass(dc: HDC, s: &str, r: RECT, c: u32, flags: u32) {
    draw_text_glass_raw(dc, s, r, c, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
}

#[inline(always)]
fn mul_div255(v: u32, a: u32) -> u32 {
    let t = v * a + 128;
    (t + (t >> 8)) >> 8
}

fn is_icon_glyph_text(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|ch| ('\u{E000}'..='\u{F8FF}').contains(&ch) || ch.is_whitespace())
}

unsafe fn draw_text_gp(dc: HDC, s: &str, r: RECT, c: u32, raw_flags: u32) -> bool {
    let (fg_dc, gp) = FRAME_GP.get();
    if fg_dc != dc || gp.is_null() || s.is_empty() {
        return false;
    }
    let hfont = GetCurrentObject(dc, OBJ_FONT as u32) as HFONT;
    if hfont.is_null() {
        return false;
    }
    let mut lf: LOGFONTW = zeroed();
    if GetObjectW(hfont as _, size_of::<LOGFONTW>() as i32, &mut lf as *mut _ as *mut _) <= 0 {
        return false;
    }
    let key = hfont as usize;
    let mut drawn = false;
    GP_TEXT_RES.with_borrow_mut(|cache| {
        let need_new = cache
            .fonts
            .get(&key)
            .is_none_or(|e| e.height != lf.lfHeight || e.weight != lf.lfWeight || e.font.is_null());
        if need_new {
            cache.fonts.remove(&key);
            if cache.fonts.len() >= 64 {
                cache.fonts.clear();
            }
            let len = lf.lfFaceName.iter().position(|&ch| ch == 0).unwrap_or(lf.lfFaceName.len());
            let mut fam: *mut GpFontFamily = null_mut();
            let face_name = String::from_utf16_lossy(&lf.lfFaceName[..len]);
            let is_icon = face_name.eq_ignore_ascii_case("Segoe MDL2 Assets") || face_name.eq_ignore_ascii_case("Segoe Fluent Icons");
            GdipCreateFontFamilyFromName(lf.lfFaceName.as_ptr(), null_mut(), &mut fam);
            if fam.is_null() {
                GdipCreateFontFamilyFromName(wide("Segoe UI").as_ptr(), null_mut(), &mut fam);
            }
            let mut gp_font: *mut GpFont = null_mut();
            if !fam.is_null() {
                let em_px = lf.lfHeight.abs().max(1) as f32;
                let fst = if lf.lfWeight >= 600 { FontStyleBold } else { FontStyleRegular };
                GdipCreateFont(fam, em_px, fst, UnitPixel, &mut gp_font);
            }
            if gp_font.is_null() {
                if !fam.is_null() {
                    GdipDeleteFontFamily(fam);
                }
                return;
            }
            cache.fonts.insert(key, CachedGpFont { height: lf.lfHeight, weight: lf.lfWeight, fam, font: gp_font, is_icon });
        }
        let Some(entry) = cache.fonts.get(&key) else { return };
        let gp_font = entry.font;
        let is_icon = entry.is_icon;
        if is_icon && !is_icon_glyph_text(s) {
            return;
        }
        let (fmt_typo, fmt_icon) = cache.ensure_fmts();
        let fmt = if is_icon { fmt_icon } else { fmt_typo };
        if fmt.is_null() {
            return;
        }
        let halign = if (raw_flags & DT_CENTER) != 0 {
            StringAlignmentCenter
        } else if (raw_flags & DT_RIGHT) != 0 {
            StringAlignmentFar
        } else {
            StringAlignmentNear
        };
        let valign = if (raw_flags & DT_VCENTER) != 0 { StringAlignmentCenter } else { StringAlignmentNear };
        let wrap = (raw_flags & DT_WORDBREAK) != 0;
        let trim = if (raw_flags & DT_WORD_ELLIPSIS) != 0 {
            StringTrimmingEllipsisWord
        } else {
            StringTrimmingEllipsisCharacter
        };
        GdipSetStringFormatAlign(fmt, halign);
        GdipSetStringFormatLineAlign(fmt, valign);
        if !is_icon {
            GdipSetStringFormatFlags(fmt, if wrap { 0x2000 } else { 0x1000 });
            GdipSetStringFormatTrimming(fmt, trim);
        }

        let wtext: Vec<u16> = s.encode_utf16().collect();
        let cr = c & 0xFF;
        let cg = (c >> 8) & 0xFF;
        let cb = (c >> 16) & 0xFF;
        let light_ink = (cr * 77 + cg * 150 + cb * 29) > (160 << 8);
        let drop_shadow = !TEXT_NO_SHADOW.get() && light_ink && (clear() || glass());
        let rect = RectF {
            X: r.left as f32,
            Y: r.top as f32,
            Width: (r.right - r.left).max(1) as f32,
            Height: (r.bottom - r.top).max(1) as f32,
        };
        if drop_shadow {
            let mut sh_br: *mut GpSolidFill = null_mut();
            GdipCreateSolidFill(0x6E00_0000, &mut sh_br);
            if !sh_br.is_null() {
                let sh_rc = RectF { Y: rect.Y + 1.0, ..rect };
                GdipDrawString(gp, wtext.as_ptr(), wtext.len() as i32, gp_font, &sh_rc, fmt, sh_br as *const GpBrush);
                GdipDeleteBrush(sh_br as *mut GpBrush);
            }
        }
        let argb_col = 0xFF00_0000 | (cr << 16) | (cg << 8) | cb;
        let mut br: *mut GpSolidFill = null_mut();
        GdipCreateSolidFill(argb_col, &mut br);
        if !br.is_null() {
            GdipDrawString(gp, wtext.as_ptr(), wtext.len() as i32, gp_font, &rect, fmt, br as *const GpBrush);
            GdipDeleteBrush(br as *mut GpBrush);
            drawn = true;
        }
    });
    drawn
}

unsafe fn draw_text_glass_raw(dc: HDC, s: &str, r: RECT, c: u32, raw_flags: u32) {
    let (rw, rh) = (r.right - r.left, r.bottom - r.top);
    if rw <= 0 || rh <= 0 || s.is_empty() {
        return;
    }
    if draw_text_gp(dc, s, r, c, raw_flags) {
        return;
    }
    let font = GetCurrentObject(dc, OBJ_FONT as u32);
    let w = wide(s);
    TEXT_SCRATCH.with_borrow_mut(|scratch| {
        if !scratch.ensure(dc, rw, rh) {
            return;
        }
        let tdc = scratch.dc;
        let of = SelectObject(tdc, font);
        SetBkMode(tdc, TRANSPARENT as i32);
        SetTextColor(tdc, 0x00FF_FFFF);
        let mut lr = RECT { left: 0, top: 0, right: rw, bottom: rh };
        DrawTextW(tdc, w.as_ptr(), -1, &mut lr, raw_flags);
        let cr = (c & 0xFF) as u32;
        let cg = ((c >> 8) & 0xFF) as u32;
        let cb = ((c >> 16) & 0xFF) as u32;
        let light_ink = (cr * 77 + cg * 150 + cb * 29) > (160 << 8);
        let drop_shadow = !TEXT_NO_SHADOW.get() && light_ink && (clear() || glass());
        let stride = scratch.cap_w as usize;
        let rw_us = rw as usize;
        let rh_us = rh as usize;
        let bits = scratch.bits;
        if drop_shadow {
            scratch.cov.resize(rw_us * rh_us, 0);
            for y in 0..rh_us {
                let srow = y * stride;
                let crow = y * rw_us;
                for x in 0..rw_us {
                    let p = *bits.add(srow + x);
                    scratch.cov[crow + x] = if p == 0 {
                        0
                    } else {
                        ((((p >> 16) & 0xFF) * 77 + ((p >> 8) & 0xFF) * 150 + (p & 0xFF) * 29) >> 8) as u8
                    };
                }
            }
            for y in 0..rh_us {
                let srow = y * stride;
                let crow = y * rw_us;
                for x in 0..rw_us {
                    let fa = scratch.cov[crow + x] as u32;
                    let sa = if y > 0 { mul_div255(scratch.cov[crow - rw_us + x] as u32, 135) } else { 0 };
                    if fa == 0 && sa == 0 {
                        continue;
                    }
                    let out_a = fa + mul_div255(sa, 255 - fa);
                    *bits.add(srow + x) = if out_a == 0 {
                        0
                    } else {
                        (out_a << 24) | (mul_div255(cr, fa) << 16) | (mul_div255(cg, fa) << 8) | mul_div255(cb, fa)
                    };
                }
            }
        } else {
            for y in 0..rh_us {
                let srow = y * stride;
                for x in 0..rw_us {
                    let px = bits.add(srow + x);
                    let p = *px;
                    if p == 0 {
                        continue;
                    }
                    let a = (((p >> 16) & 0xFF) * 77 + ((p >> 8) & 0xFF) * 150 + (p & 0xFF) * 29) >> 8;
                    *px = if a == 0 {
                        0
                    } else {
                        (a << 24) | (mul_div255(cr, a) << 16) | (mul_div255(cg, a) << 8) | mul_div255(cb, a)
                    };
                }
            }
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        GdiAlphaBlend(dc, r.left, r.top, rw, rh, tdc, 0, 0, rw, rh, blend);
        SelectObject(tdc, of);
    });
}

pub(crate) unsafe fn text(dc: HDC, s: &str, mut r: RECT, c: u32, flags: u32) {
    if pargb_dc() {
        draw_text_glass(dc, s, r, c, flags);
        return;
    }
    SetTextColor(dc, c);
    let w = wide(s);
    DrawTextW(dc, w.as_ptr(), -1, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
}

unsafe fn decode_icon_pargb(dc: HDC, ic: HICON, fallback_sz: i32) -> Option<CachedIcon> {
    let (mut src_w, mut src_h) = (fallback_sz, fallback_sz);
    let mut ii: ICONINFO = zeroed();
    if GetIconInfo(ic, &mut ii) != 0 {
        if !ii.hbmColor.is_null() {
            let mut bm: BITMAP = zeroed();
            if GetObjectW(ii.hbmColor as _, size_of::<BITMAP>() as i32, &mut bm as *mut _ as *mut _) > 0 && bm.bmWidth > 0 && bm.bmHeight > 0 {
                src_w = bm.bmWidth;
                src_h = bm.bmHeight;
            }
            DeleteObject(ii.hbmColor as _);
        }
        if !ii.hbmMask.is_null() {
            DeleteObject(ii.hbmMask as _);
        }
    }
    let (tdc, bmp, old, bits) = create_pargb_dib(dc, src_w, src_h)?;
    let drawn = DrawIconEx(tdc, 0, 0, ic, src_w, src_h, 0, null_mut(), DI_NORMAL) != 0;
    GdiFlush();
    let pxs = std::slice::from_raw_parts_mut(bits, (src_w * src_h) as usize);
    let any_alpha = pxs.iter().any(|&p| (p >> 24) != 0);
    if any_alpha {
        let needs_premul = pxs.iter().any(|&p| {
            let a = (p >> 24) & 0xFF;
            a < 255 && (((p >> 16) & 0xFF) > a || ((p >> 8) & 0xFF) > a || (p & 0xFF) > a)
        });
        if needs_premul {
            for px in pxs.iter_mut() {
                let p = *px;
                let a = (p >> 24) & 0xFF;
                *px = if a == 0 {
                    0
                } else if a < 255 {
                    let r = (((p >> 16) & 0xFF) * a + 127) / 255;
                    let g = (((p >> 8) & 0xFF) * a + 127) / 255;
                    let b = ((p & 0xFF) * a + 127) / 255;
                    (a << 24) | (r << 16) | (g << 8) | b
                } else {
                    p
                };
            }
        }
    } else if let Some((mdc, mbmp, mold, mbits)) = drawn.then(|| create_pargb_dib(dc, src_w, src_h)).flatten() {
        let mpxs = std::slice::from_raw_parts_mut(mbits, (src_w * src_h) as usize);
        mpxs.fill(0x00FF_FFFF);
        DrawIconEx(mdc, 0, 0, ic, src_w, src_h, 0, null_mut(), DI_MASK);
        GdiFlush();
        for (cp, &mp) in pxs.iter_mut().zip(mpxs.iter()) {
            let a = 255u32.saturating_sub(mp & 0xFF);
            *cp = if a == 0 {
                0
            } else {
                let p = *cp;
                let r = (((p >> 16) & 0xFF) * a + 127) / 255;
                let g = (((p >> 8) & 0xFF) * a + 127) / 255;
                let b = ((p & 0xFF) * a + 127) / 255;
                (a << 24) | (r << 16) | (g << 8) | b
            };
        }
        SelectObject(mdc, mold);
        DeleteObject(mbmp as _);
        DeleteDC(mdc);
    }
    if !drawn || !pxs.iter().any(|p| p >> 24 != 0) {
        SelectObject(tdc, old);
        DeleteObject(bmp as _);
        DeleteDC(tdc);
        return None;
    }
    let mut gp_bmp: *mut GpBitmap = null_mut();
    if GdipCreateBitmapFromScan0(src_w, src_h, src_w * 4, PIXEL_FORMAT_32BPP_PARGB, bits as *mut u8, &mut gp_bmp) != 0 {
        gp_bmp = null_mut();
    }
    Some(CachedIcon {
        w: src_w,
        h: src_h,
        dc: tdc,
        bmp,
        old,
        gp_bmp,
        scaled_sz: 0,
        s_dc: null_mut(),
        s_bmp: null_mut(),
        s_old: null_mut(),
        last_used: 0,
    })
}

pub(crate) unsafe fn draw_icon(dc: HDC, x: i32, y: i32, ic: HICON, sz: i32) {
    if ic.is_null() || sz <= 0 {
        return;
    }
    if !pargb_dc() {
        if DrawIconEx(dc, x, y, ic, sz, sz, 0, null_mut(), DI_NORMAL) == 0 {
            FAILED_ICONS.with_borrow_mut(|m| { m.insert(ic as usize); });
            DrawIconEx(dc, x, y, LoadIconW(null_mut(), IDI_APPLICATION), sz, sz, 0, null_mut(), DI_NORMAL);
        }
        return;
    }
    let key = ic as usize;
    let seq = ICON_USE_SEQ.get().wrapping_add(1);
    ICON_USE_SEQ.set(seq);
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    ICON_CACHE.with_borrow_mut(|cache| {
        if !cache.contains_key(&key) {
            if cache.len() >= 256 {
                if let Some(oldest) = cache.iter().min_by_key(|(_, v)| v.last_used).map(|(&k, _)| k) {
                    cache.remove(&oldest);
                }
            }
            if let Some(decoded) = decode_icon_pargb(dc, ic, sz) {
                cache.insert(key, decoded);
            } else {
                FAILED_ICONS.with_borrow_mut(|m| { m.insert(key); });
                DrawIconEx(dc, x, y, LoadIconW(null_mut(), IDI_APPLICATION), sz, sz, 0, null_mut(), DI_NORMAL);
                return;
            }
        }
        let Some(entry) = cache.get_mut(&key) else { return };
        entry.last_used = seq;
        if entry.w == sz && entry.h == sz {
            if GdiAlphaBlend(dc, x, y, sz, sz, entry.dc, 0, 0, sz, sz, blend) != 0 { return; }
        }
        if entry.scaled_sz == sz && !entry.s_dc.is_null() {
            if GdiAlphaBlend(dc, x, y, sz, sz, entry.s_dc, 0, 0, sz, sz, blend) != 0 { return; }
        }
        if !BUSY.get() && !entry.gp_bmp.is_null() {
            entry.clear_scaled();
            if let Some((sdc, sbmp, sold, scaled)) = create_pargb_dib(dc, sz, sz) {
                let mut sg: *mut GpGraphics = null_mut();
                if GdipCreateFromHDC(sdc, &mut sg) == 0 && !sg.is_null() {
                    GdipSetInterpolationMode(sg, InterpolationModeHighQualityBicubic);
                    GdipSetPixelOffsetMode(sg, PixelOffsetModeHalf);
                    let status = GdipDrawImageRectRectI(sg, entry.gp_bmp as *mut GpImage, 0, 0, sz, sz, 0, 0, entry.w, entry.h, UnitPixel, null(), 0, null_mut());
                    GdipDeleteGraphics(sg);
                    GdiFlush();
                    if status == 0 && std::slice::from_raw_parts(scaled, (sz * sz) as usize).iter().any(|p| p >> 24 != 0) {
                        entry.scaled_sz = sz;
                        entry.s_dc = sdc;
                        entry.s_bmp = sbmp;
                        entry.s_old = sold;
                        if GdiAlphaBlend(dc, x, y, sz, sz, entry.s_dc, 0, 0, sz, sz, blend) == 0 {
                            GdiAlphaBlend(dc, x, y, sz, sz, entry.dc, 0, 0, entry.w, entry.h, blend);
                        }
                        return;
                    }
                }
                SelectObject(sdc, sold);
                DeleteObject(sbmp as _);
                DeleteDC(sdc);
            }
        }
        if !entry.gp_bmp.is_null() {
            let (fg_dc, fg_gp) = FRAME_GP.get();
            if fg_dc == dc && !fg_gp.is_null() {
                if GdipDrawImageRectRectI(fg_gp, entry.gp_bmp as *mut GpImage, x, y, sz, sz, 0, 0, entry.w, entry.h, UnitPixel, null(), 0, null_mut()) == 0 { return; }
            }
            let mut g: *mut GpGraphics = null_mut();
            if GdipCreateFromHDC(dc, &mut g) == 0 && !g.is_null() {
                GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
                GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
                let status = GdipDrawImageRectRectI(g, entry.gp_bmp as *mut GpImage, x, y, sz, sz, 0, 0, entry.w, entry.h, UnitPixel, null(), 0, null_mut());
                GdipDeleteGraphics(g);
                if status == 0 { return; }
            }
        }
        GdiAlphaBlend(dc, x, y, sz, sz, entry.dc, 0, 0, entry.w, entry.h, blend);
    });
}

/// Subpixel floating-point icon draw for animated macOS Dock magnification (eliminates odd/even 1px edge wobble).
unsafe fn draw_icon_f(dc: HDC, x: f32, y: f32, ic: HICON, sz: f32) {
    if ic.is_null() || sz <= 0.0 {
        return;
    }
    if !pargb_dc() || (!BUSY.get() && (sz - sz.round()).abs() < 0.01 && (x - x.round()).abs() < 0.01 && (y - y.round()).abs() < 0.01) {
        draw_icon(dc, x.round() as i32, y.round() as i32, ic, sz.round() as i32);
        return;
    }
    let key = ic as usize;
    let seq = ICON_USE_SEQ.get().wrapping_add(1);
    ICON_USE_SEQ.set(seq);
    let sz_i = sz.round().max(1.0) as i32;
    let mut fallback = false;
    ICON_CACHE.with_borrow_mut(|cache| {
        if !cache.contains_key(&key) {
            if cache.len() >= 256 {
                if let Some(oldest) = cache.iter().min_by_key(|(_, v)| v.last_used).map(|(&k, _)| k) {
                    cache.remove(&oldest);
                }
            }
            if let Some(decoded) = decode_icon_pargb(dc, ic, sz_i) {
                cache.insert(key, decoded);
            } else {
                fallback = true;
                return;
            }
        }
        let Some(entry) = cache.get_mut(&key) else {
            fallback = true;
            return;
        };
        entry.last_used = seq;
        if !entry.gp_bmp.is_null() {
            let (fg_dc, fg_gp) = FRAME_GP.get();
            if fg_dc == dc && !fg_gp.is_null() {
                if GdipDrawImageRectRect(fg_gp, entry.gp_bmp as *mut GpImage, x, y, sz, sz, 0.0, 0.0, entry.w as f32, entry.h as f32, UnitPixel, null(), 0, null_mut()) == 0 { return; }
            }
            let mut g: *mut GpGraphics = null_mut();
            if GdipCreateFromHDC(dc, &mut g) == 0 && !g.is_null() {
                GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
                GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
                let status = GdipDrawImageRectRect(g, entry.gp_bmp as *mut GpImage, x, y, sz, sz, 0.0, 0.0, entry.w as f32, entry.h as f32, UnitPixel, null(), 0, null_mut());
                GdipDeleteGraphics(g);
                if status == 0 { return; }
            }
        }
        fallback = true;
    });
    if fallback {
        draw_icon(dc, x.round() as i32, y.round() as i32, ic, sz_i);
    }
}

/// Downsamples a `sw x sh` 32bpp BGRA byte slice (with `stride` bytes per row) by 2x2 integer block averaging into `dst` (alpha pinned to 255).
fn downsample_bgra_2x_bytes(src: &[u8], sw: usize, sh: usize, stride: usize, dst: &mut Vec<u8>) -> (usize, usize) {
    if sw == 0 || sh == 0 || stride < sw * 4 || src.len() < (sh - 1) * stride + sw * 4 {
        dst.clear();
        return (0, 0);
    }
    let bw = (sw / 2).max(1);
    let bh = (sh / 2).max(1);
    dst.resize(bw * bh * 4, 0);
    for y in 0..bh {
        let sy0 = y * 2;
        let sy1 = (sy0 + 1).min(sh - 1);
        let row0 = sy0 * stride;
        let row1 = sy1 * stride;
        let drow = y * bw;
        for x in 0..bw {
            let sx0 = (x * 2) * 4;
            let sx1 = ((x * 2 + 1).min(sw - 1)) * 4;
            let b = (src[row0 + sx0] as u32 + src[row0 + sx1] as u32 + src[row1 + sx0] as u32 + src[row1 + sx1] as u32 + 2) >> 2;
            let g = (src[row0 + sx0 + 1] as u32 + src[row0 + sx1 + 1] as u32 + src[row1 + sx0 + 1] as u32 + src[row1 + sx1 + 1] as u32 + 2) >> 2;
            let r = (src[row0 + sx0 + 2] as u32 + src[row0 + sx1 + 2] as u32 + src[row1 + sx0 + 2] as u32 + src[row1 + sx1 + 2] as u32 + 2) >> 2;
            let off = (drow + x) * 4;
            dst[off] = b as u8;
            dst[off + 1] = g as u8;
            dst[off + 2] = r as u8;
            dst[off + 3] = 255;
        }
    }
    (bw, bh)
}

// The compositor already averages 2x2 screen pixels. Average once more before
// filtering. Three boxes at 4px/texel keep the old ~11px Gaussian falloff.
fn blur_live_strip(src: &[u8], w: usize, h: usize, small: &mut Vec<u8>, out: &mut Vec<u8>, tmp: &mut Vec<u8>) -> (usize, usize) {
    let (bw, bh) = downsample_bgra_2x_bytes(src, w, h, w * 4, small);
    dock_blur::blur(small, bw, bh, out, tmp);
    boost_vibrancy_bgra(out, 1.18, 0.0);
    (bw, bh)
}

/// Three-pass separable sliding-window box blur writing into caller-owned `cur` and `tmp` scratch buffers.
pub(crate) fn box_blur_rgba_into(src: &[u8], w: usize, h: usize, radius: usize, cur: &mut Vec<u8>, tmp: &mut Vec<u8>) {
    if w == 0 || h == 0 || src.len() != w * h * 4 {
        cur.clear();
        return;
    }
    cur.clear();
    cur.extend_from_slice(src);
    if radius == 0 {
        return;
    }
    tmp.resize(cur.len(), 0);
    let win = (2 * radius + 1) as u32;
    let half = win / 2;
    let exact_fast = win <= 1024;
    let recip = (1u64 << 32) / win as u64 + 1;
    let div_win = |v: u32| -> u8 {
        if exact_fast {
            ((((v + half) as u64) * recip) >> 32).min(255) as u8
        } else {
            ((v + half) / win).min(255) as u8
        }
    };
    let row_bytes = w * 4;
    let mut col_sums = vec![0u32; row_bytes];
    for _ in 0..3 {
        for y in 0..h {
            let row = y * w;
            let mut sum = [0u32; 4];
            for dx in -(radius as isize)..=(radius as isize) {
                let sx = dx.clamp(0, w as isize - 1) as usize;
                let off = (row + sx) * 4;
                for c in 0..4 {
                    sum[c] += cur[off + c] as u32;
                }
            }
            for x in 0..w {
                let dst = (row + x) * 4;
                for c in 0..4 {
                    tmp[dst + c] = div_win(sum[c]);
                }
                let old_x = x.saturating_sub(radius);
                let new_x = (x + radius + 1).min(w - 1);
                let old_off = (row + old_x) * 4;
                let new_off = (row + new_x) * 4;
                for c in 0..4 {
                    sum[c] = sum[c] + cur[new_off + c] as u32 - cur[old_off + c] as u32;
                }
            }
        }
        // Cache-friendly row-streaming vertical pass (sequential reads/writes across `row_bytes` for prefetch/SIMD)
        let r0_factor = (radius + 1) as u32;
        for i in 0..row_bytes {
            col_sums[i] = (tmp[i] as u32) * r0_factor;
        }
        for dy in 1..=radius {
            let off = dy.min(h - 1) * row_bytes;
            let src_row = &tmp[off..off + row_bytes];
            for i in 0..row_bytes {
                col_sums[i] += src_row[i] as u32;
            }
        }
        for y in 0..h {
            let dst_off = y * row_bytes;
            let dst_row = &mut cur[dst_off..dst_off + row_bytes];
            for i in 0..row_bytes {
                dst_row[i] = div_win(col_sums[i]);
            }
            let old_y = y.saturating_sub(radius);
            let new_y = (y + radius + 1).min(h - 1);
            if old_y != new_y {
                let old_row = &tmp[old_y * row_bytes..old_y * row_bytes + row_bytes];
                let new_row = &tmp[new_y * row_bytes..new_y * row_bytes + row_bytes];
                for i in 0..row_bytes {
                    col_sums[i] = col_sums[i] + new_row[i] as u32 - old_row[i] as u32;
                }
            }
        }
    }
}

/// Three-pass separable sliding-window box blur (approximates Gaussian blur) on 4-byte BGRA pixels.
fn box_blur_rgba(src: &[u8], w: usize, h: usize, radius: usize) -> Vec<u8> {
    if w == 0 || h == 0 || radius == 0 || src.len() != w * h * 4 {
        return src.to_vec();
    }
    let mut cur = Vec::with_capacity(src.len());
    let mut tmp = Vec::with_capacity(src.len());
    box_blur_rgba_into(src, w, h, radius, &mut cur, &mut tmp);
    cur
}

fn live_capture_rect(wx: i32, wy: i32, win_w: i32, win_h: i32, pill_y: i32, pill_h: i32, is_dock: bool, pad: i32, sw: i32, sh: i32) -> (i32, i32, i32, i32) {
    let (top_y, h) = if is_dock { (wy + pill_y, pill_h) } else { (wy, win_h) };
    let x0 = (wx - pad).max(0);
    let y0 = (top_y - pad).max(0);
    let x1 = (wx + win_w + pad).min(sw.max(1));
    let y1 = (top_y + h + pad).min(sh.max(1));
    (x0, y0, (x1 - x0).max(1), (y1 - y0).max(1))
}

struct BackdropView<'a> {
    pixels: &'a [u8],
    bw: i32,
    bh: i32,
    origin_x: f32,
    origin_y: f32,
    scale_x: f32,
    scale_y: f32,
}

#[inline]
fn sample_glass_row(b: &BackdropView<'_>, u: f32, v: f32, dy: f32) -> [f32; 3] {
    if b.bw <= 0 || b.bh <= 0 || b.pixels.len() < (b.bw * b.bh * 4) as usize {
        return [238.0, 244.0, 252.0];
    }
    let width = b.bw as usize;
    let u = u.clamp(0.0, (b.bw - 1) as f32);
    let x = u as usize;
    let next = (x + 1).min(width - 1);
    let tx = u - x as f32;
    let channel = |c: usize, y: f32| {
        let y = y.clamp(0.0, (b.bh - 1) as f32);
        let row = y as usize;
        let ty = y - row as f32;
        let lerp = |r: usize| {
            let a = b.pixels[(r * width + x) * 4 + c] as f32;
            let z = b.pixels[(r * width + next) * 4 + c] as f32;
            a + (z - a) * tx
        };
        let top = lerp(row);
        top + (lerp((row + 1).min(b.bh as usize - 1)) - top) * ty
    };
    [channel(2, v - dy), channel(1, v), channel(0, v + dy)]
}

pub(crate) struct WallRaw {
    pub(crate) sw: i32,
    pub(crate) sh: i32,
    pub(crate) bw: i32,
    pub(crate) bh: i32,
    pub(crate) pixels: Vec<u8>,
}

pub(crate) static WALL_RAW: Mutex<Option<std::sync::Arc<WallRaw>>> = Mutex::new(None);

pub(crate) fn fill_strip_from_wall(wall: Option<&WallRaw>, cx: i32, cy: i32, _cw: i32, _ch: i32, bw: usize, bh: usize, down: &mut Vec<u8>) {
    down.resize(bw * bh * 4, 0);
    let Some(w) = wall.filter(|w| w.bw > 0 && w.bh > 0 && w.sw > 0 && w.sh > 0 && w.pixels.len() >= (w.bw * w.bh * 4) as usize) else {
        for px in down.chunks_exact_mut(4) {
            px.copy_from_slice(&[246, 236, 228, 255]);
        }
        return;
    };
    let sx_scale = w.bw as f32 / w.sw as f32;
    let sy_scale = w.bh as f32 / w.sh as f32;
    for y in 0..bh {
        let scr_y = cy as f32 + y as f32 * 2.0 + 1.0;
        let wy = ((scr_y * sy_scale).round() as i32).clamp(0, w.bh - 1) as usize;
        let srow = wy * w.bw as usize;
        let drow = y * bw;
        for x in 0..bw {
            let scr_x = cx as f32 + x as f32 * 2.0 + 1.0;
            let wx_i = ((scr_x * sx_scale).round() as i32).clamp(0, w.bw - 1) as usize;
            let soff = (srow + wx_i) * 4;
            let doff = (drow + x) * 4;
            down[doff] = w.pixels[soff];
            down[doff + 1] = w.pixels[soff + 1];
            down[doff + 2] = w.pixels[soff + 2];
            down[doff + 3] = 255;
        }
    }
}

const PRINT_SENTINEL: u32 = 0xFE5A_A55A;

#[allow(clippy::too_many_arguments)]
pub(crate) fn composite_window_into_strip(win_pxs: &[u32], win_w: i32, win_h: i32, win_x: i32, win_y: i32, vis_rect: RECT, cx: i32, cy: i32, bw: usize, bh: usize, down: &mut [u8]) -> bool {
    composite_window_into_strip_with_sentinel(win_pxs, win_w, win_h, win_x, win_y, vis_rect, cx, cy, bw, bh, down, 0)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn composite_window_into_strip_with_sentinel(
    win_pxs: &[u32], win_w: i32, win_h: i32, win_x: i32, win_y: i32, vis_rect: RECT, cx: i32, cy: i32, bw: usize, bh: usize, down: &mut [u8], sentinel: u32,
) -> bool {
    if win_w <= 0 || win_h <= 0 || bw == 0 || bh == 0 || win_pxs.len() < (win_w * win_h) as usize || down.len() < bw * bh * 4 {
        return false;
    }
    let ox0 = vis_rect.left.max(cx).max(win_x);
    let oy0 = vis_rect.top.max(cy).max(win_y);
    let ox1 = vis_rect.right.min(cx + bw as i32 * 2).min(win_x + win_w);
    let oy1 = vis_rect.bottom.min(cy + bh as i32 * 2).min(win_y + win_h);
    if ox1 <= ox0 || oy1 <= oy0 {
        return false;
    }
    let mut any_drawn = false;
    'scan: for sy in (oy0..oy1).step_by(4) {
        let row = (sy - win_y) as usize * win_w as usize;
        for sx in (ox0..ox1).step_by(4) {
            if win_pxs[row + (sx - win_x) as usize] != sentinel {
                any_drawn = true;
                break 'scan;
            }
        }
    }
    if !any_drawn {
        return false;
    }
    let dx0 = ((ox0 - cx) / 2).clamp(0, bw as i32 - 1) as usize;
    let dx1 = ((ox1 - cx + 1) / 2).clamp(0, bw as i32) as usize;
    let dy0 = ((oy0 - cy) / 2).clamp(0, bh as i32 - 1) as usize;
    let dy1 = ((oy1 - cy + 1) / 2).clamp(0, bh as i32) as usize;
    for dy in dy0..dy1 {
        let sy_base = cy + dy as i32 * 2;
        let ly0 = (sy_base.clamp(oy0, oy1 - 1) - win_y) as usize;
        let ly1 = ((sy_base + 1).clamp(oy0, oy1 - 1) - win_y) as usize;
        let r0 = ly0 * win_w as usize;
        let r1 = ly1 * win_w as usize;
        let drow = dy * bw;
        for dx in dx0..dx1 {
            let sx_base = cx + dx as i32 * 2;
            let lx0 = (sx_base.clamp(ox0, ox1 - 1) - win_x) as usize;
            let lx1 = ((sx_base + 1).clamp(ox0, ox1 - 1) - win_x) as usize;
            let p00 = win_pxs[r0 + lx0];
            let p10 = win_pxs[r0 + lx1];
            let p01 = win_pxs[r1 + lx0];
            let p11 = win_pxs[r1 + lx1];
            let (b, g, r) = if sentinel != 0 && (p00 == sentinel || p10 == sentinel || p01 == sentinel || p11 == sentinel) {
                let mut sb = 0u32;
                let mut sg = 0u32;
                let mut sr = 0u32;
                let mut cnt = 0u32;
                for p in [p00, p10, p01, p11] {
                    if p != sentinel {
                        sb += p & 0xFF;
                        sg += (p >> 8) & 0xFF;
                        sr += (p >> 16) & 0xFF;
                        cnt += 1;
                    }
                }
                if cnt == 0 {
                    continue;
                }
                ((sb + cnt / 2) / cnt, (sg + cnt / 2) / cnt, (sr + cnt / 2) / cnt)
            } else {
                let b = ((p00 & 0xFF) + (p10 & 0xFF) + (p01 & 0xFF) + (p11 & 0xFF) + 2) >> 2;
                let g = (((p00 >> 8) & 0xFF) + ((p10 >> 8) & 0xFF) + ((p01 >> 8) & 0xFF) + ((p11 >> 8) & 0xFF) + 2) >> 2;
                let r = (((p00 >> 16) & 0xFF) + ((p10 >> 16) & 0xFF) + ((p01 >> 16) & 0xFF) + ((p11 >> 16) & 0xFF) + 2) >> 2;
                (b, g, r)
            };
            let off = (drow + dx) * 4;
            down[off] = b as u8;
            down[off + 1] = g as u8;
            down[off + 2] = r as u8;
            down[off + 3] = 255;
        }
    }
    true
}

struct OverlapCollect {
    cx: i32,
    cy: i32,
    cw: i32,
    ch: i32,
    own_pid: u32,
    out: Vec<(HWND, RECT, RECT)>,
}

fn is_shell_switcher_class(cls: &str) -> bool {
    matches!(
        cls,
        "MultitaskingViewFrame"
            | "XamlExplorerHostIslandWindow"
            | "TaskSwitcherWnd"
            | "TaskSwitcherOverlayWnd"
            | "ForegroundStaging"
            | "Shell_InputSwitchTopLevelWindow"
            | "Shell_LightDismissOverlay"
            | "topbar_alttab"
            | "topbar_preview"
    )
}

unsafe fn is_task_view_or_switcher_window(w: HWND) -> bool {
    if w.is_null() || IsWindow(w) == 0 {
        return false;
    }
    let mut cls = [0u16; 64];
    let n = GetClassNameW(w, cls.as_mut_ptr(), 64).max(0) as usize;
    let cls_s = String::from_utf16_lossy(&cls[..n]);
    if is_shell_switcher_class(&cls_s) {
        return true;
    }
    if cls_s == "Windows.UI.Core.CoreWindow" {
        let mut r: RECT = zeroed();
        if GetWindowRect(w, &mut r) != 0 {
            let mut mi: MONITORINFO = zeroed();
            mi.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut mi) != 0 {
                return covers_monitor(r, mi.rcMonitor, false, false);
            }
        }
    }
    false
}

unsafe fn is_task_view_or_switcher_active() -> bool {
    SWITCHING.load(Relaxed)
        || (!SWWND.get().is_null() && IsWindowVisible(SWWND.get()) != 0)
        || is_task_view_or_switcher_window(GetForegroundWindow())
}

pub(crate) unsafe fn collect_overlapping_windows(cx: i32, cy: i32, cw: i32, ch: i32) -> Vec<(HWND, RECT, RECT)> {
    unsafe extern "system" fn each(w: HWND, lp: LPARAM) -> i32 {
        let st = &mut *(lp as *mut OverlapCollect);
        if IsWindowVisible(w) == 0 || IsIconic(w) != 0 || IsHungAppWindow(w) != 0 {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, &mut pid);
        if pid == st.own_pid {
            return 1;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(w, 14, &mut cloaked as *mut _ as *mut _, 4) == 0 && cloaked != 0 {
            return 1;
        }
        let ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
        let mut is_opaque = (ex & WS_EX_LAYERED) == 0;
        if (ex & WS_EX_LAYERED) != 0 {
            if (ex & WS_EX_TRANSPARENT) != 0 {
                return 1;
            }
            let (mut alpha, mut flags) = (255u8, 0u32);
            if GetLayeredWindowAttributes(w, null_mut(), &mut alpha, &mut flags) != 0 {
                if (flags & LWA_ALPHA) != 0 && alpha < 16 {
                    return 1;
                }
                is_opaque = (flags & LWA_ALPHA) != 0 && alpha == 255 && (flags & LWA_COLORKEY) == 0;
            }
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(w, cls.as_mut_ptr(), 64).max(0) as usize;
        let cls_s = String::from_utf16_lossy(&cls[..n]);
        if is_shell_switcher_class(&cls_s)
            || matches!(
                cls_s.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "ApplicationManager_ImmersiveShellWindow"
                    | "NativeHWNDHost"
                    | "EdgeUiInputTopWndClass"
                    | "EdgeUiInputWndClass"
                    | "TaskListThumbnailWnd"
                    | "SysShadow"
                    | "tooltips_class32"
                    | "#32768"
                    | "IME"
                    | "MSCTFIME UI"
            )
            || is_task_view_or_switcher_window(w)
        {
            return 1;
        }
        let mut wr: RECT = zeroed();
        if GetWindowRect(w, &mut wr) == 0 || wr.right <= wr.left || wr.bottom <= wr.top {
            return 1;
        }
        let fr = frame(w);
        if fr.right <= st.cx || fr.left >= st.cx + st.cw || fr.bottom <= st.cy || fr.top >= st.cy + st.ch {
            return 1;
        }
        st.out.push((w, wr, fr));
        if st.out.len() >= 4 || (is_opaque && fr.left <= st.cx && fr.top <= st.cy && fr.right >= st.cx + st.cw && fr.bottom >= st.cy + st.ch) {
            return 0;
        }
        1
    }
    let mut state = OverlapCollect {
        cx,
        cy,
        cw,
        ch,
        own_pid: std::process::id(),
        out: Vec::with_capacity(4),
    };
    EnumWindows(Some(each), &mut state as *mut _ as LPARAM);
    state.out.reverse();
    state.out
}

struct PrintDib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
}
impl PrintDib {
    const fn empty() -> Self {
        Self { dc: null_mut(), bmp: null_mut(), old: null_mut(), bits: null_mut(), w: 0, h: 0 }
    }
    unsafe fn ensure(&mut self, w: i32, h: i32) -> Option<(HDC, *mut u32)> {
        if w <= 0 || h <= 0 || w > 8192 || h > 8192 {
            return None;
        }
        if self.dc.is_null() || self.w != w || self.h != h {
            *self = Self::empty();
            let (dc, bmp, old, bits) = create_pargb_dib(null_mut(), w, h)?;
            *self = Self { dc, bmp, old, bits, w, h };
        }
        Some((self.dc, self.bits))
    }
}
impl Drop for PrintDib {
    fn drop(&mut self) {
        unsafe {
            if !self.dc.is_null() {
                if !self.old.is_null() {
                    SelectObject(self.dc, self.old);
                }
                if !self.bmp.is_null() {
                    DeleteObject(self.bmp as _);
                }
                DeleteDC(self.dc);
            }
        }
    }
}

struct ReadyBackdrop {
    cap_x: i32,
    cap_y: i32,
    cap_w: i32,
    cap_h: i32,
    bw: i32,
    bh: i32,
    blur: Vec<u8>,
    rev: u64,
}
struct LiveCapShared {
    enabled: bool,
    dock_hwnd: isize,
    want_rect: (i32, i32, i32, i32),
    nudge_seq: u64,
    quit: bool,
    ready: Option<Option<ReadyBackdrop>>,
}

static LIVE_CAP: std::sync::OnceLock<std::sync::Arc<(Mutex<LiveCapShared>, std::sync::Condvar)>> = std::sync::OnceLock::new();
static LIVE_CAP_STARTED: AtomicBool = AtomicBool::new(false);
static LIVE_CAP_PAUSED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static LIVE_READY: RefCell<Option<ReadyBackdrop>> = const { RefCell::new(None) };
    static LAST_LIVE_RECT: Cell<(i32, i32, i32, i32)> = const { Cell::new((0, 0, 0, 0)) };
}

fn live_cap_hub() -> &'static std::sync::Arc<(Mutex<LiveCapShared>, std::sync::Condvar)> {
    LIVE_CAP.get_or_init(|| {
        std::sync::Arc::new((
            Mutex::new(LiveCapShared {
                enabled: false,
                dock_hwnd: 0,
                want_rect: (0, 0, 0, 0),
                nudge_seq: 0,
                quit: false,
                ready: None,
            }),
            std::sync::Condvar::new(),
        ))
    })
}

fn live_cap_wait_ms(has_overlap: bool, active: bool) -> u64 {
    if active {
        45
    } else if has_overlap {
        360
    } else {
        500
    }
}

pub(crate) fn blend_bgra_ema(prev: &mut Vec<u8>, next: &[u8], alpha_num: u32, alpha_den: u32) {
    if prev.len() != next.len() || alpha_den == 0 || alpha_num >= alpha_den {
        prev.clear();
        prev.extend_from_slice(next);
        return;
    }
    let inv = alpha_den - alpha_num;
    let half = alpha_den / 2;
    for (p, &n) in prev.iter_mut().zip(next.iter()) {
        *p = (((*p as u32 * inv) + (n as u32 * alpha_num) + half) / alpha_den) as u8;
    }
}

unsafe fn run_live_capture_worker() {
    let hub = live_cap_hub();
    let mut print_dib = PrintDib::empty();
    let mut spare = PrintDib::empty();
    let mut small = Vec::new();
    let mut previous = Vec::new();
    let mut down = Vec::new();
    let mut tmp = Vec::new();
    let mut last_blur: Vec<u8> = Vec::new();
    let mut smooth_blur: Vec<u8> = Vec::new();
    let mut was_live = false;
    let mut has_overlap = false;
    let mut empty_streak: u8 = 0;
    let mut settle_ticks: u8 = 0;
    let mut output_size = (0, 0);
    let mut active_until: u64 = 0;
    let mut last_rect = (0, 0, 0, 0);
    let mut rev = 0u64;
    let mut last_seq = 0u64;

    loop {
        let (dock_hwnd, rect) = {
            let (lock, cv) = &**hub;
            let mut g = lock.lock().unwrap();
            loop {
                if g.quit {
                    return;
                }
                if g.enabled && g.want_rect.2 > 0 && g.want_rect.3 > 0 {
                    if g.nudge_seq != last_seq {
                        // Coalesce rapid bursts (window show/cloak/focus transitions) for 16ms so DWM isn't hammered.
                        let (ng, _res) = cv.wait_timeout(g, std::time::Duration::from_millis(16)).unwrap();
                        g = ng;
                        if g.quit {
                            return;
                        }
                        if g.enabled && g.want_rect.2 > 0 && g.want_rect.3 > 0 {
                            last_seq = g.nudge_seq;
                            break (g.dock_hwnd, g.want_rect);
                        }
                        continue;
                    }
                    // Confirm disappearance quickly even after a long idle period.
                    let active = now_ms() < active_until || settle_ticks > 0 || (was_live && empty_streak == 1);
                    let wait_ms = live_cap_wait_ms(has_overlap, active);
                    let (ng, _res) = cv.wait_timeout(g, std::time::Duration::from_millis(wait_ms)).unwrap();
                    g = ng;
                    if g.quit {
                        return;
                    }
                    if g.enabled && g.want_rect.2 > 0 && g.want_rect.3 > 0 {
                        last_seq = g.nudge_seq;
                        break (g.dock_hwnd, g.want_rect);
                    }
                } else {
                    previous.clear();
                    settle_ticks = 0;
                    print_dib = PrintDib::empty();
                    spare = PrintDib::empty();
                    g = cv.wait(g).unwrap();
                }
            }
        };
        if LIVE_CAP_PAUSED.load(Relaxed) {
            continue;
        }
        let (cx, cy, cw, ch) = rect;
        let windows = collect_overlapping_windows(cx, cy, cw, ch);
        has_overlap = !windows.is_empty();
        if has_overlap {
            empty_streak = 0;
        } else {
            empty_streak = empty_streak.saturating_add(1);
            if empty_streak == 2 {
                print_dib = PrintDib::empty();
                spare = PrintDib::empty();
            }
            if empty_streak >= 2 && was_live {
                was_live = false;
                settle_ticks = 0;
                smooth_blur.clear();
                last_blur.clear();
                active_until = now_ms().saturating_add(180);
                last_rect = (0, 0, 0, 0);
                previous.clear();
                {
                    let (lock, _) = &**hub;
                    let mut g = lock.lock().unwrap();
                    if g.quit || !g.enabled {
                        continue;
                    }
                    g.ready = Some(None);
                }
                if dock_hwnd != 0 {
                    PostMessageW(dock_hwnd as HWND, LIVE_BG_MSG, 0, 0);
                }
            }
            continue;
        }
        let mut composited = false;
        let bw = (cw / 2).max(1) as usize;
        let bh = (ch / 2).max(1) as usize;
        let wall = WALL_RAW.lock().unwrap().clone();
        fill_strip_from_wall(wall.as_deref(), cx, cy, cw, ch, bw, bh, &mut down);
        for (w, wr, fr) in windows {
            if LIVE_CAP_PAUSED.load(Relaxed) {
                break;
            }
            let ww = wr.right - wr.left;
            let wh = wr.bottom - wr.top;
            // Two overlapping windows of different sizes used to allocate and
            // destroy full-size DIBs on every poll. Bound the spare to 16 MiB.
            if (print_dib.w, print_dib.h) != (ww, wh) && print_dib.w * print_dib.h <= 4096 * 1024 {
                std::mem::swap(&mut print_dib, &mut spare);
            }
            let Some((dc, bits)) = print_dib.ensure(ww, wh) else {
                continue;
            };
            let y0 = (fr.top.max(cy) - wr.top).clamp(0, wh);
            let y1 = (fr.bottom.min(cy + ch) - wr.top).clamp(y0, wh);
            if y1 > y0 {
                std::slice::from_raw_parts_mut(bits.add((y0 * ww) as usize), ((y1 - y0) * ww) as usize).fill(PRINT_SENTINEL);
            }
            if PrintWindow(w, dc, 2) == 0 {
                continue;
            }
            let win_pxs = std::slice::from_raw_parts(bits, (ww * wh) as usize);
            if composite_window_into_strip_with_sentinel(win_pxs, ww, wh, wr.left, wr.top, fr, cx, cy, bw, bh, &mut down, PRINT_SENTINEL) {
                composited = true;
            }
        }
        if LIVE_CAP_PAUSED.load(Relaxed) || !composited {
            // Transient PrintWindow failure while overlapping: keep the previous LIVE_READY intact instead of flashing wallpaper.
            continue;
        }
        // Compare the complete strip. A sparse hash can miss narrow moving
        // edges indefinitely. Swap buffers on change instead of copying.
        if was_live && last_rect == rect && down == previous {
            if settle_ticks == 0 || smooth_blur.len() != last_blur.len() {
                continue;
            }
            if settle_ticks == 1 {
                smooth_blur.copy_from_slice(&last_blur);
            } else {
                blend_bgra_ema(&mut smooth_blur, &last_blur, 6, 10);
            }
            settle_ticks -= 1;
        } else {
            active_until = now_ms().saturating_add(300);
            output_size = blur_live_strip(&down, bw, bh, &mut small, &mut last_blur, &mut tmp);
            std::mem::swap(&mut previous, &mut down);
            if !was_live || last_rect != rect || smooth_blur.len() != last_blur.len() {
                smooth_blur.clear();
                smooth_blur.extend_from_slice(&last_blur);
                settle_ticks = 0;
            } else {
                blend_bgra_ema(&mut smooth_blur, &last_blur, 6, 10);
                settle_ticks = 2;
            }
            was_live = true;
            last_rect = rect;
        }
        rev = rev.wrapping_add(1).max(1);
        let rb = ReadyBackdrop {
            cap_x: cx,
            cap_y: cy,
            cap_w: cw,
            cap_h: ch,
            bw: output_size.0 as i32,
            bh: output_size.1 as i32,
            blur: smooth_blur.clone(),
            rev,
        };
        {
            let (lock, _) = &**hub;
            let mut g = lock.lock().unwrap();
            if g.quit || !g.enabled || g.want_rect != rect || g.dock_hwnd != dock_hwnd {
                previous.clear();
                continue;
            }
            g.ready = Some(Some(rb));
        }
        if dock_hwnd != 0 {
            PostMessageW(dock_hwnd as HWND, LIVE_BG_MSG, 0, 0);
        }
    }
}

fn ensure_live_capture_thread() {
    if !LIVE_CAP_STARTED.swap(true, Relaxed) {
        let _ = live_cap_hub();
        thread::spawn(|| unsafe { run_live_capture_worker() });
    }
}

unsafe fn update_live_capture_rect(hwnd: HWND, rect: (i32, i32, i32, i32), enabled: bool, nudge: bool) {
    LAST_LIVE_RECT.set(rect);
    let hub = live_cap_hub();
    let (lock, cv) = &**hub;
    let should_notify = {
        let mut g = lock.lock().unwrap();
        let changed = g.enabled != enabled || g.want_rect != rect || g.dock_hwnd != hwnd as isize;
        if changed {
            g.ready = None;
        }
        g.enabled = enabled;
        g.dock_hwnd = hwnd as isize;
        g.want_rect = rect;
        if changed || nudge {
            g.nudge_seq = g.nudge_seq.wrapping_add(1);
            true
        } else {
            false
        }
    };
    if should_notify {
        cv.notify_one();
    }
    if enabled {
        ensure_live_capture_thread();
    }
}

unsafe fn sync_live_capture_state(hwnd: HWND, nudge: bool) {
    if !glass() || native_glass::active() || (dock() && !vert() && native_glass::lightweight()) {
        LIVE_CAP_PAUSED.store(true, Relaxed);
        LIVE_READY.with_borrow_mut(|r| *r = None);
        LAST_LIVE_RECT.set((0, 0, 0, 0));
        if LIVE_CAP.get().is_some() {
            update_live_capture_rect(hwnd, (0, 0, 0, 0), false, false);
        }
        return;
    }
    let paused = FULLSCREEN.load(Relaxed)
        || DESK_HIDE.load(Relaxed)
        || is_task_view_or_switcher_active()
        || IsWindowVisible(hwnd) == 0;
    LIVE_CAP_PAUSED.store(paused, Relaxed);
    let enabled = !hwnd.is_null() && !paused;
    let mut rect = (0, 0, 0, 0);
    if enabled {
        let mut wr: RECT = zeroed();
        if GetWindowRect(hwnd, &mut wr) != 0 {
            let win_w = (wr.right - wr.left).max(1);
            let win_h = (wr.bottom - wr.top).max(1);
            let (_, pt, _, pb) = dock_pad();
            let is_dock = dock() && !vert();
            let pill_h = if is_dock { (win_h - pt - pb).max(1) } else { win_h };
            let pill_y = if is_dock { pt } else { 0 };
            let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN).max(1), GetSystemMetrics(SM_CYSCREEN).max(1));
            let pad = if is_dock { sc(14) } else { 0 };
            rect = live_capture_rect(wr.left, wr.top, win_w, win_h, pill_y, pill_h, is_dock, pad, sw, sh);
        }
    }
    update_live_capture_rect(hwnd, rect, enabled && rect.2 > 0 && rect.3 > 0, nudge);
}

struct BlurWall {
    checked_ms: u64,
    generation: u64,
    stamp: (Option<PathBuf>, Option<std::time::SystemTime>),
    sw: i32,
    sh: i32,
    bw: i32,
    bh: i32,
    pixels: Vec<u8>,
}
thread_local! {
    static BLUR_WALL: RefCell<Option<BlurWall>> = const { RefCell::new(None) };
}

/// Exact analytical signed-distance field to a rounded rectangle `[rx..rx+rw] x [ry..ry+rh]` with corner radius `rad`.
/// Returns `(signed_distance, unit_normal_x, unit_normal_y)` where negative distance is inside.
pub(crate) fn sdf_rounded_rect(px: f32, py: f32, rx: f32, ry: f32, rw: f32, rh: f32, rad: f32) -> (f32, f32, f32) {
    let r = rad.clamp(0.5, 0.5 * rw.min(rh));
    let cx = rx + 0.5 * rw;
    let cy = ry + 0.5 * rh;
    let hx = (0.5 * rw - r).max(0.0);
    let hy = (0.5 * rh - r).max(0.0);
    let dx = px - cx;
    let dy = py - cy;
    let qx = dx.abs() - hx;
    let qy = dy.abs() - hy;
    let ax = qx.max(0.0);
    let ay = qy.max(0.0);
    let out_len = (ax * ax + ay * ay).sqrt();
    let d = out_len + qx.max(qy).min(0.0) - r;
    let (nx, ny) = if out_len > 1e-4 {
        (dx.signum() * ax / out_len, dy.signum() * ay / out_len)
    } else if qx > qy {
        (if dx >= 0.0 { 1.0 } else { -1.0 }, 0.0)
    } else {
        (0.0, if dy >= 0.0 { 1.0 } else { -1.0 })
    };
    (d, nx, ny)
}

/// Exact analytical signed-distance field to a full capsule `[rx..rx+rw] x [ry..ry+rh]`.
fn sdf_capsule(px: f32, py: f32, rx: f32, ry: f32, rw: f32, rh: f32) -> (f32, f32, f32) {
    sdf_rounded_rect(px, py, rx, ry, rw, rh, 0.5 * rw.min(rh))
}

/// Applies Apple-style chroma vibrancy boost (`sat > 1.0`) and gentle luma lift on a 4-byte BGRA buffer.
pub(crate) fn boost_vibrancy_bgra(pixels: &mut [u8], sat: f32, lift: f32) {
    for px in pixels.chunks_exact_mut(4) {
        let b = px[0] as f32;
        let g = px[1] as f32;
        let r = px[2] as f32;
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let sr = (luma + (r - luma) * sat).clamp(0.0, 255.0);
        let sg = (luma + (g - luma) * sat).clamp(0.0, 255.0);
        let sb = (luma + (b - luma) * sat).clamp(0.0, 255.0);
        px[2] = (sr + (255.0 - sr) * lift).round().clamp(0.0, 255.0) as u8;
        px[1] = (sg + (255.0 - sg) * lift).round().clamp(0.0, 255.0) as u8;
        px[0] = (sb + (255.0 - sb) * lift).round().clamp(0.0, 255.0) as u8;
    }
}

/// Bilinear sample of `[r, g, b]` in `0.0..=255.0` from a 4-byte BGRA buffer.
#[inline]
pub(crate) fn sample_bgra_bilinear(pixels: &[u8], bw: i32, bh: i32, u: f32, v: f32) -> [f32; 3] {
    if bw <= 0 || bh <= 0 || pixels.len() < (bw * bh * 4) as usize {
        return [238.0, 244.0, 252.0];
    }
    let fu = u.clamp(0.0, (bw - 1) as f32);
    let fv = v.clamp(0.0, (bh - 1) as f32);
    let x0 = fu.floor() as i32;
    let y0 = fv.floor() as i32;
    let x1 = (x0 + 1).min(bw - 1);
    let y1 = (y0 + 1).min(bh - 1);
    let tx = fu - x0 as f32;
    let ty = fv - y0 as f32;
    let row0 = y0 * bw;
    let row1 = y1 * bw;
    let i00 = ((row0 + x0) * 4) as usize;
    let i10 = ((row0 + x1) * 4) as usize;
    let i01 = ((row1 + x0) * 4) as usize;
    let i11 = ((row1 + x1) * 4) as usize;
    let w00 = (1.0 - tx) * (1.0 - ty);
    let w10 = tx * (1.0 - ty);
    let w01 = (1.0 - tx) * ty;
    let w11 = tx * ty;
    let ch = |o: usize| {
        pixels[i00 + o] as f32 * w00
            + pixels[i10 + o] as f32 * w10
            + pixels[i01 + o] as f32 * w01
            + pixels[i11 + o] as f32 * w11
    };
    [ch(2), ch(1), ch(0)]
}

pub(crate) unsafe fn with_blurred_wallpaper<R>(sw: i32, sh: i32, f: impl FnOnce(&[u8], i32, i32) -> R) -> Option<R> {
    BLUR_WALL.with_borrow_mut(|slot| {
        let now = now_ms();
        if let Some(w) = slot.as_mut().filter(|w| (w.sw, w.sh) == (sw, sh)) {
            if now.saturating_sub(w.checked_ms) < 1000 {
                return (!w.pixels.is_empty()).then(|| f(&w.pixels, w.bw, w.bh));
            }
            w.checked_ms = now;
        }
        let stamp = winrust_common::wallpaper::stamp();
        if !slot.as_ref().is_some_and(|w| w.stamp == stamp && (w.sw, w.sh) == (sw, sh)) {
            let generation = key_of((&stamp, sw, sh));
            let mut wall_raw = None;
            let bw = (sw / 2).max(1);
            let bh = (sh / 2).max(1);
            let mut pixels: Vec<u8> = Vec::new();
            if let Some(path) = winrust_common::wallpaper::source_path() {
                let mut img: *mut GpImage = null_mut();
                if GdipLoadImageFromFile(wide(&path.to_string_lossy()).as_ptr(), &mut img) == 0 && !img.is_null() {
                    let (mut iw, mut ih) = (0u32, 0u32);
                    GdipGetImageWidth(img, &mut iw);
                    GdipGetImageHeight(img, &mut ih);
                    if iw > 0 && ih > 0 {
                        let (rw, rh) = (iw as f32 / sw.max(1) as f32, ih as f32 / sh.max(1) as f32);
                        let (cw, ch) = if rw > rh {
                            ((sw.max(1) as f32 * rh).round().max(1.0) as i32, ih as i32)
                        } else {
                            (iw as i32, (sh.max(1) as f32 * rw).round().max(1.0) as i32)
                        };
                        let (sx, sy) = (((iw as i32 - cw) / 2).max(0), ((ih as i32 - ch) / 2).max(0));
                        let mut raw = vec![0u8; (bw * bh * 4) as usize];
                        let mut src_bmp: *mut GpBitmap = null_mut();
                        if GdipCreateBitmapFromScan0(bw, bh, bw * 4, PIXEL_FORMAT_32BPP_PARGB, raw.as_mut_ptr(), &mut src_bmp) == 0 && !src_bmp.is_null() {
                            let mut g: *mut GpGraphics = null_mut();
                            if GdipGetImageGraphicsContext(src_bmp as *mut GpImage, &mut g) == 0 && !g.is_null() {
                                GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
                                GdipDrawImageRectRectI(g, img, 0, 0, bw, bh, sx, sy, cw, ch, UnitPixel, null(), 0, null_mut());
                                GdipDeleteGraphics(g);
                            }
                            GdipDisposeImage(src_bmp as *mut GpImage);
                            pixels = box_blur_rgba(&raw, bw as usize, bh as usize, 5);
                            wall_raw = Some(std::sync::Arc::new(WallRaw { sw, sh, bw, bh, pixels: raw }));
                            boost_vibrancy_bgra(&mut pixels, 1.18, 0.0);
                        }
                    }
                    GdipDisposeImage(img);
                }
            }
            *WALL_RAW.lock().unwrap() = wall_raw;
            *slot = Some(BlurWall { checked_ms: now, generation, stamp, sw, sh, bw, bh, pixels });
        }
        let w = slot.as_ref()?;
        (!w.pixels.is_empty()).then(|| f(&w.pixels, w.bw, w.bh))
    })
}

#[inline]
pub(crate) fn pack_pargb(r: f32, g: f32, b: f32, a: f32) -> u32 {
    let alpha = (a.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    if alpha == 0 {
        return 0;
    }
    let pr = ((r.clamp(0.0, 255.0) * alpha as f32) / 255.0 + 0.5) as u32;
    let pg = ((g.clamp(0.0, 255.0) * alpha as f32) / 255.0 + 0.5) as u32;
    let pb = ((b.clamp(0.0, 255.0) * alpha as f32) / 255.0 + 0.5) as u32;
    (alpha << 24) | (pr << 16) | (pg << 8) | pb
}

pub(crate) fn colorref_rgb(c: u32) -> [f32; 3] {
    [(c & 0xFF) as f32, ((c >> 8) & 0xFF) as f32, ((c >> 16) & 0xFF) as f32]
}

fn glass_dark_from_luma(avg: f64, prev_dark: bool) -> bool {
    if prev_dark { avg < 162.0 } else { avg < 128.0 }
}

struct GlassBgCache {
    key: u64,
    pixels: Vec<u32>,
    dark_bg: bool,
}
thread_local! {
    static GLASS_BG_CACHE: RefCell<GlassBgCache> = const { RefCell::new(GlassBgCache { key: 0, pixels: Vec::new(), dark_bg: false }) };
}

fn bg_cache_key(win_w: i32, win_h: i32, pill_x: i32, pill_y: i32, pill_w: i32, pill_h: i32, wx: i32, wy: i32, backdrop_gen: u64) -> u64 {
    let p = pal();
    key_of((
        [
            win_w,
            win_h,
            pill_x,
            pill_y,
            pill_w,
            pill_h,
            if glass() { wx } else { 0 },
            if glass() { wy } else { 0 },
        ],
        (
            style().name(),
            i18n::style::bar_opacity(),
            dock() && !vert(),
            vert(),
            i18n::style::side() == i18n::style::Side::Left,
            [p.bg, p.text, p.line],
            backdrop_gen,
        ),
    ))
}

// The DWM backdrop is live. Only the tint, rim and shadow have identical
// horizontal cross-sections between the two semicircles. Keep one center
// column so magnification can resize the pill without rebuilding its pixels.
fn paint_static_layer(pxs: &mut [u32], width: i32, height: i32, x: i32, y: i32, w: i32, h: i32, docked: bool, native: bool) {
    let cap = (h + 1) / 2;
    let pad = (3.6 * (sc(4) as f32).max(2.0) + 1.0).ceil() as i32;
    let left = x + cap;
    let right = x + w - cap;
    let compact = docked && left >= 0 && left < right && right <= width && width > 2 * (cap + pad) + 1;
    let (stride, origin, span) = if compact {
        (2 * (cap + pad) + 1, pad, 2 * cap + 1)
    } else { (width, x, w) };
    let key = bg_cache_key(stride, height, origin, y, span, h, 0, 0,
        key_of(("static", native, docked, sc(2), sc(4))));
    GLASS_BG_CACHE.with_borrow_mut(|cache| {
        let len = stride as usize * height as usize;
        if cache.key != key || cache.pixels.len() != len {
            if cache.pixels.capacity() > len * 2 || cache.pixels.capacity() < len {
                cache.pixels = vec![0; len];
            } else {
                cache.pixels.resize(len, 0);
            }
            raster_static_layer(&mut cache.pixels, stride, height, origin, y, span, h, docked, native);
            cache.key = key;
            cache.dark_bg = false;
        }
        if !compact {
            pxs.copy_from_slice(&cache.pixels);
            return;
        }
        let (l, r, mid) = (left as usize, right as usize, stride as usize / 2);
        let nl = l.min(mid);
        let nr = (width as usize - r).min(mid);
        for (row, src) in pxs.chunks_exact_mut(width as usize).zip(cache.pixels.chunks_exact(stride as usize)) {
            row[..l - nl].fill(0);
            row[l - nl..l].copy_from_slice(&src[mid - nl..mid]);
            row[l..r].fill(src[mid]);
            row[r..r + nr].copy_from_slice(&src[mid + 1..mid + 1 + nr]);
            row[r + nr..].fill(0);
        }
    });
}

// A small transition covers fractional pixels around both semicircles.
// The straight span keeps its exact single-pixel top and bottom edges.
fn glass_coverage(d: f32, nx: f32, ny: f32) -> f32 {
    let width = (nx.abs() + ny.abs()).clamp(1.0, std::f32::consts::SQRT_2);
    (0.5 - d / width).clamp(0.0, 1.0)
}

fn glass_edge_tint(d: f32, nx: f32, ny: f32, h: f32) -> f32 {
    let depth = (h / 32.0).max(3.0);
    let t = (1.0 + d / (depth * 1.6)).clamp(0.0, 1.0);
    (nx * ny).abs() * 1.6 * t * t * (3.0 - 2.0 * t)
}

fn raster_static_layer(pxs: &mut [u32], win_w: i32, win_h: i32, x: i32, y: i32, w: i32, h: i32, is_dock: bool, native: bool) {
    let (rx, ry, rw, rh) = (x as f32, y as f32, w as f32, h as f32);
    pxs.fill(0);
    let opacity = i18n::style::bar_opacity().clamp(15, 100) as f32 / 100.0;
    let opacity = if native { 0.25 + 0.22 * opacity } else if is_dock && glass() { 0.80 * opacity } else { opacity };
    let bg_top = if native { colorref_rgb(mix(pal().bg, rgb(255, 255, 255), 0.42)) } else { colorref_rgb(mix(pal().bg, pal().text, 0.055)) };
    let bg_bot = colorref_rgb(pal().bg);
    let line_rgb = if native { custom_color(1).map(colorref_rgb).unwrap_or([255.0; 3]) } else { colorref_rgb(pal().line) };
    let sh_off_y = sc(2) as f32;
    let sh_sigma = (sc(4) as f32).max(2.0);
    let sh_r = 3.6 * sh_sigma + 1.0;
    let (x0, x1, y0, y1) = if is_dock {
        let x0 = ((rx - sh_r).floor() as i32).clamp(0, win_w);
        let x1 = ((rx + rw + sh_r).ceil() as i32).clamp(x0, win_w);
        let y0 = ((ry - sh_r).floor() as i32).clamp(0, win_h);
        let y1 = ((ry + rh + sh_off_y + sh_r).ceil() as i32).clamp(y0, win_h);
        (x0, x1, y0, y1)
    } else {
        (0, win_w, 0, win_h)
    };
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let vt = ((py - ry) / rh).clamp(0.0, 1.0);
        let sheent = (1.0 - vt / 0.42).clamp(0.0, 1.0);
        let base = [
            bg_bot[0] + (bg_top[0] - bg_bot[0]) * sheent,
            bg_bot[1] + (bg_top[1] - bg_bot[1]) * sheent,
            bg_bot[2] + (bg_top[2] - bg_bot[2]) * sheent,
        ];
        let row = (y * win_w) as usize;
        for x in x0..x1 {
            let px_c = x as f32 + 0.5;
            let (d, nx, ny) = sdf_capsule(px_c, py, rx, ry, rw, rh);
            let cov = glass_coverage(d, nx, ny);
            let sh_a = if d <= -sh_off_y {
                0.34
            } else {
                let (d_sh, _, _) = sdf_capsule(px_c, py - sh_off_y, rx, ry, rw, rh);
                let sh_d = d_sh.max(0.0) / sh_sigma;
                if sh_d < 3.6 { 0.34 * (-0.5 * sh_d * sh_d).exp() } else { 0.0 }
            };
            if cov <= 0.0 && sh_a <= 0.002 {
                continue;
            }
            let rim = (1.0 - (d + 0.5).abs() / 0.95).clamp(0.0, 1.0) * 0.72;
            let r = base[0] + (line_rgb[0] - base[0]) * rim;
            let g = base[1] + (line_rgb[1] - base[1]) * rim;
            let b = base[2] + (line_rgb[2] - base[2]) * rim;
            let fg_a = if native {
                (opacity + (1.0 - opacity) * rim.max(glass_edge_tint(d, nx, ny, rh))) * cov
            } else { opacity * cov };
            // A shadow under the translucent interior would darken the live view.
            let sh_a = sh_a * (1.0 - cov);
            let out_a = fg_a + sh_a * (1.0 - fg_a);
            pxs[row + x as usize] = if out_a <= 0.002 {
                0
            } else {
                let s = fg_a / out_a;
                pack_pargb(r * s, g * s, b * s, out_a)
            };
        }
    }
}

/// Paints the anti-aliased capsule / full-bar background into the 32bpp PARGB buffer without 1-bit GDI/GDI+ clipping.
unsafe fn paint_pargb_bg(bits: *mut u32, win_w: i32, win_h: i32, pill_x: i32, pill_y: i32, pill_w: i32, pill_h: i32, wx: i32, wy: i32) {
    if bits.is_null() || win_w <= 0 || win_h <= 0 || pill_w <= 0 || pill_h <= 0 {
        return;
    }
    let pxs = std::slice::from_raw_parts_mut(bits, (win_w * win_h) as usize);
    let is_dock = dock() && !vert();
    let (rx, ry, rw, rh) = (pill_x as f32, pill_y as f32, pill_w as f32, pill_h as f32);

    if clear() {
        if !is_dock {
            pxs.fill(0x0100_0000);
            return;
        }
        let key = bg_cache_key(win_w, win_h, pill_x, pill_y, pill_w, pill_h, wx, wy, 0);
        let hit = GLASS_BG_CACHE.with_borrow(|c| {
            if c.key == key && c.pixels.len() == pxs.len() {
                pxs.copy_from_slice(&c.pixels);
                true
            } else {
                false
            }
        });
        if hit {
            return;
        }
        pxs.fill(0);
        let x0 = (rx.floor() as i32 - 1).clamp(0, win_w);
        let x1 = ((rx + rw).ceil() as i32 + 1).clamp(x0, win_w);
        let y0 = (ry.floor() as i32 - 1).clamp(0, win_h);
        let y1 = ((ry + rh).ceil() as i32 + 1).clamp(y0, win_h);
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let row = (y * win_w) as usize;
            for x in x0..x1 {
                let (d, _, _) = sdf_capsule(x as f32 + 0.5, py, rx, ry, rw, rh);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.05 {
                    pxs[row + x as usize] = 0x0100_0000;
                }
            }
        }
        GLASS_BG_CACHE.with_borrow_mut(|c| {
            c.key = key;
            c.dark_bg = false;
            c.pixels.clear();
            c.pixels.extend_from_slice(pxs);
        });
        return;
    }

    // A single cached translucent foreground. Do not fall through to
    // PrintWindow capture when compositor blur is deliberately disabled.
    if glass() && is_dock && native_glass::lightweight() {
        GLASS_DARK_BG.set(false);
        GLASS_DARK_T.set(0.0);
        paint_static_layer(pxs, win_w, win_h, pill_x, pill_y, pill_w, pill_h, true, false);
        return;
    }
    let native = native_glass::active() && glass() && is_dock;
    if native {
        let bar = BAR.load(Relaxed) as HWND;
        if native_glass::place_behind(bar, wx + pill_x, wy + pill_y, pill_w, pill_h) {
            GLASS_DARK_BG.set(false);
            GLASS_DARK_T.set(0.0);
        } else {
            sync_live_capture_state(bar, true);
        }
    }
    let native = native && native_glass::active();
    if !glass() || native {
        paint_static_layer(pxs, win_w, win_h, pill_x, pill_y, pill_w, pill_h, is_dock, native);
        return;
    }

    // Style::Glass — real-time blurred desktop/window backdrop with Liquid Glass edge refraction
    let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN).max(1), GetSystemMetrics(SM_CYSCREEN).max(1));
    let (frost_alpha, capsule_alpha) = glass_layers_alpha(i18n::style::bar_opacity());
    let frost_top = frost_alpha as f32 / 255.0;
    let frost_bot = frost_top * 0.35;
    let base_cap = capsule_alpha as f32 / 255.0;
    let refract_w = (rh * 0.28).clamp(6.0, 14.0);
    let refract_shift = sc(9) as f32;
    let sh_off_y = sc(3) as f32;
    let sh_sigma = (sc(5) as f32).max(2.5);
    let fallback_bg = colorref_rgb(pal().bg);

    let _ = with_blurred_wallpaper(sw, sh, |_, _, _| ());
    let wall_gen = BLUR_WALL.with_borrow(|slot| slot.as_ref().map_or(0, |w| w.generation));
    let pad = if is_dock { sc(14) } else { 0 };
    let want_rect = live_capture_rect(wx, wy, win_w, win_h, pill_y, pill_h, is_dock, pad, sw, sh);
    let bar = BAR.load(Relaxed) as HWND;
    if !bar.is_null() && LAST_LIVE_RECT.get() != want_rect {
        let enabled = !FULLSCREEN.load(Relaxed) && IsWindowVisible(bar) != 0;
        update_live_capture_rect(bar, want_rect, enabled, false);
    }
    let live_rev = LIVE_READY.with_borrow(|r| r.as_ref().filter(|rb| !rb.blur.is_empty()).map_or(0, |rb| rb.rev));
    if live_rev == 0 && BLUR_WALL.with_borrow(|slot| slot.as_ref().is_none_or(|w| w.pixels.is_empty())) {
        // Until a usable frame arrives, show the actual desktop through the
        // capsule. An opaque fallback colour looks like a frozen grey bar.
        GLASS_DARK_BG.set(false);
        GLASS_DARK_T.set(0.0);
        paint_static_layer(pxs, win_w, win_h, pill_x, pill_y, pill_w, pill_h, is_dock, false);
        return;
    }
    let backdrop_gen = if live_rev != 0 { key_of(("live", live_rev)) } else { wall_gen };
    let key = bg_cache_key(win_w, win_h, pill_x, pill_y, pill_w, pill_h, wx, wy, backdrop_gen);
    let hit = GLASS_BG_CACHE.with_borrow(|c| {
        if c.key == key && c.pixels.len() == pxs.len() {
            pxs.copy_from_slice(&c.pixels);
            if GLASS_DARK_AT.get() == 0 {
                GLASS_DARK_BG.set(c.dark_bg);
                GLASS_DARK_T.set(if c.dark_bg { 1.0 } else { 0.0 });
                GLASS_DARK_AT.set(now_ms());
            } else if c.dark_bg != GLASS_DARK_BG.get() {
                GLASS_DARK_BG.set(c.dark_bg);
                GLASS_DARK_AT.set(now_ms());
            }
            true
        } else {
            false
        }
    });
    if hit {
        return;
    }
    pxs.fill(0);
    if live_rev != 0 {
        LIVE_READY.with_borrow(|slot| {
            let view = slot.as_ref().filter(|rb| !rb.blur.is_empty()).map(|rb| BackdropView {
                pixels: &rb.blur,
                bw: rb.bw,
                bh: rb.bh,
                // Align pixel centers, including odd capture sizes.
                origin_x: rb.cap_x as f32 + 0.5 * rb.cap_w as f32 / rb.bw as f32,
                origin_y: rb.cap_y as f32 + 0.5 * rb.cap_h as f32 / rb.bh as f32,
                scale_x: rb.bw as f32 / rb.cap_w.max(1) as f32,
                scale_y: rb.bh as f32 / rb.cap_h.max(1) as f32,
            });
            paint_glass_pixels(pxs, view.as_ref(), win_w, win_h, is_dock, rx, ry, rw, rh, wx, wy, frost_top, frost_bot, base_cap, refract_w, refract_shift, sh_off_y, sh_sigma, fallback_bg);
        });
    } else {
        BLUR_WALL.with_borrow(|slot| {
            let view = slot.as_ref().filter(|w| !w.pixels.is_empty()).map(|w| BackdropView {
                pixels: &w.pixels,
                bw: w.bw,
                bh: w.bh,
                origin_x: 0.5 * sw as f32 / w.bw as f32,
                origin_y: 0.5 * sh as f32 / w.bh as f32,
                scale_x: w.bw as f32 / sw as f32,
                scale_y: w.bh as f32 / sh as f32,
            });
            paint_glass_pixels(pxs, view.as_ref(), win_w, win_h, is_dock, rx, ry, rw, rh, wx, wy, frost_top, frost_bot, base_cap, refract_w, refract_shift, sh_off_y, sh_sigma, fallback_bg);
        });
    }
    GLASS_BG_CACHE.with_borrow_mut(|c| {
        c.key = key;
        c.dark_bg = GLASS_DARK_BG.get();
        c.pixels.clear();
        c.pixels.extend_from_slice(pxs);
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_glass_pixels(
    pxs: &mut [u32], backdrop: Option<&BackdropView<'_>>, win_w: i32, win_h: i32, is_dock: bool, rx: f32, ry: f32, rw: f32, rh: f32, wx: i32, wy: i32,
    frost_top: f32, frost_bot: f32, base_cap: f32, refract_w: f32, refract_shift: f32, sh_off_y: f32, sh_sigma: f32, fallback_bg: [f32; 3],
) {
    let tint = custom_color(0).map(colorref_rgb);
    let line = custom_color(1).map(colorref_rgb).unwrap_or([255.0; 3]);
    let is_vert = vert();
    let is_left = i18n::style::side() == i18n::style::Side::Left;
    let is_top = at_top();
    let glass_rad = 0.5 * rw.min(rh);
    let mut luma_sum = 0.0f64;
    let mut luma_cnt = 0u64;
    let sh_r = 3.6 * sh_sigma + 1.0;
    let (x0, x1, y0, y1) = if is_dock {
        let x0 = ((rx - sh_r).floor() as i32).clamp(0, win_w);
        let x1 = ((rx + rw + sh_r).ceil() as i32).clamp(x0, win_w);
        let y0 = ((ry - sh_r).floor() as i32).clamp(0, win_h);
        let y1 = ((ry + rh + sh_off_y + sh_r).ceil() as i32).clamp(y0, win_h);
        (x0, x1, y0, y1)
    } else {
        (0, win_w, 0, win_h)
    };

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let vt = if is_dock { ((py - ry) / rh).clamp(0.0, 1.0) } else { (py / win_h as f32).clamp(0.0, 1.0) };
        let frost_w = frost_top * (1.0 - vt) + frost_bot * vt;
        let sheen = (1.0 - vt / 0.32).clamp(0.0, 1.0);
        let sheen_add = 18.0 * sheen * sheen;
        let row = (y * win_w) as usize;
        // The straight span of the capsule has identical distance, normal and
        // shadow along a scanline. Only the two end caps need the full SDF.
        let geometry = |px_c: f32| {
            let (d, nx, ny) = sdf_rounded_rect(px_c, py, rx, ry, rw, rh, glass_rad);
            let cov = glass_coverage(d, nx, ny);
            let sh_a = if d <= -sh_off_y {
                0.36
            } else {
                let (d_sh, _, _) = sdf_rounded_rect(px_c, py - sh_off_y, rx, ry, rw, rh, glass_rad);
                let sh_d = d_sh.max(0.0) / sh_sigma;
                if sh_d < 3.6 { 0.36 * (-0.5 * sh_d * sh_d).exp() } else { 0.0 }
            };
            (d, nx, ny, cov, sh_a * (1.0 - cov))
        };
        let center = if is_dock { geometry(rx + rw * 0.5) } else { (-10.0, 0.0, 0.0, 1.0, 0.0) };
        for x in x0..x1 {
            let px_c = x as f32 + 0.5;
            let straight = is_dock && px_c >= rx + glass_rad && px_c <= rx + rw - glass_rad;
            let (d, nx, ny, cov, sh_a) = if straight || !is_dock { center } else { geometry(px_c) };
            if cov <= 0.0 && sh_a <= 0.002 {
                continue;
            }
            if cov <= 0.0 {
                pxs[row + x as usize] = pack_pargb(0.0, 0.0, 0.0, sh_a);
                continue;
            }
            let scr_x = wx as f32 + px_c;
            let scr_y = wy as f32 + py;
            let (bg, edge_lift) = if let Some(b) = backdrop {
                if is_dock && d > -refract_w && d < 0.0 {
                    let edge_t = (1.0 - (-d / refract_w)).clamp(0.0, 1.0);
                    let bend = edge_t * edge_t;
                    let shift = bend * refract_shift;
                    let disp = bend * 0.9;
                    let sx = scr_x - nx * shift;
                    let sy = scr_y - ny * shift;
                    if straight {
                        // Only vertical displacement here. Reuse horizontal weights and
                        // read one channel per displaced coordinate instead of three.
                        let u = (sx - b.origin_x) * b.scale_x;
                        let v = (sy - b.origin_y) * b.scale_y;
                        (sample_glass_row(b, u, v, ny * disp * b.scale_y), bend * 18.0)
                    } else {
                        let cr = sample_bgra_bilinear(b.pixels, b.bw, b.bh, (sx - nx * disp - b.origin_x) * b.scale_x, (sy - ny * disp - b.origin_y) * b.scale_y)[0];
                        let cg = sample_bgra_bilinear(b.pixels, b.bw, b.bh, (sx - b.origin_x) * b.scale_x, (sy - b.origin_y) * b.scale_y)[1];
                        let cb = sample_bgra_bilinear(b.pixels, b.bw, b.bh, (sx + nx * disp - b.origin_x) * b.scale_x, (sy + ny * disp - b.origin_y) * b.scale_y)[2];
                        ([cr, cg, cb], bend * 18.0)
                    }
                } else {
                    let u = (scr_x - b.origin_x) * b.scale_x;
                    let v = (scr_y - b.origin_y) * b.scale_y;
                    (sample_bgra_bilinear(b.pixels, b.bw, b.bh, u, v), 0.0)
                }
            } else {
                (fallback_bg, 0.0)
            };
            if cov > 0.5 {
                luma_sum += 0.2126 * bg[0] as f64 + 0.7152 * bg[1] as f64 + 0.0722 * bg[2] as f64;
                luma_cnt += 1;
            }
            let hash = ((x as u32).wrapping_mul(73856093) ^ (y as u32).wrapping_mul(19349663)) & 0xFF;
            let grain = (hash as f32 / 255.0 - 0.5) * 2.0;
            let mut r = bg[0] + (252.0 - bg[0]) * frost_w + sheen_add + edge_lift + grain;
            let mut g = bg[1] + (253.0 - bg[1]) * frost_w + sheen_add + edge_lift + grain;
            let mut b = bg[2] + (255.0 - bg[2]) * frost_w + sheen_add + edge_lift + grain;

            if let Some([tr, tg, tb]) = tint {
                r += (tr - r) * 0.42;
                g += (tg - g) * 0.42;
                b += (tb - b) * 0.42;
            }
            let rim_spec = if is_dock {
                let rim_band = (1.0 - (d + 0.85).abs() / 1.35).clamp(0.0, 1.0);
                if rim_band > 0.0 {
                    let ny_top = (-ny).max(0.0);
                    let nx_abs = nx.abs();
                    let ny_bot = ny.max(0.0);
                    let dir_w = (0.28
                        + ny_top * ny_top.sqrt().sqrt() * 0.72
                        + nx_abs * nx_abs.sqrt() * 0.48
                        + ny_bot * ny_bot.sqrt() * 0.36)
                        .min(1.0);
                    let spec = rim_band * dir_w;
                    r += (line[0] - r) * (spec * 0.90);
                    g += (line[1] - g) * (spec * 0.90);
                    b += (line[2] - b) * (spec * 0.90);
                    if d > -0.85 {
                        let outer_dark = (1.0 - d.abs() / 0.85).clamp(0.0, 1.0) * 0.22;
                        r += (16.0 - r) * outer_dark;
                        g += (22.0 - g) * outer_dark;
                        b += (34.0 - b) * outer_dark;
                    }
                    spec
                } else {
                    0.0
                }
            } else {
                let rim_dist = if is_vert {
                    if is_left { (win_w - 1 - x) as f32 } else { x as f32 }
                } else if is_top {
                    (win_h - 1 - y) as f32
                } else {
                    y as f32
                };
                let rim = (1.0 - rim_dist / 1.4).clamp(0.0, 1.0) * 0.72;
                r += (line[0] - r) * rim;
                g += (line[1] - g) * rim;
                b += (line[2] - b) * rim;
                rim
            };

            let fg_a = base_cap.max(rim_spec * 0.92) * cov;
            let out_a = fg_a + sh_a * (1.0 - fg_a);
            pxs[row + x as usize] = if out_a <= 0.002 {
                0
            } else {
                let s = fg_a / out_a;
                pack_pargb(r * s, g * s, b * s, out_a)
            };
        }
    }
    let dark = if luma_cnt > 0 {
        let avg = luma_sum / luma_cnt as f64;
        let prev_ema = GLASS_LUMA_EMA.get();
        let ema = if prev_ema < 0.0 { avg } else { prev_ema * 0.65 + avg * 0.35 };
        GLASS_LUMA_EMA.set(ema);
        glass_dark_from_luma(ema, GLASS_DARK_BG.get())
    } else {
        false
    };
    if GLASS_DARK_AT.get() == 0 {
        GLASS_DARK_BG.set(dark);
        GLASS_DARK_T.set(if dark { 1.0 } else { 0.0 });
        GLASS_DARK_AT.set(now_instant_ms() as u64);
    } else if dark != GLASS_DARK_BG.get() {
        GLASS_DARK_BG.set(dark);
        GLASS_DARK_AT.set(now_instant_ms() as u64);
    }
}

unsafe fn icon_of(h: HWND) -> HICON {
    if IsHungAppWindow(h) == 0 {
        for which in [1usize, 2] {
            // ICON_BIG, ICON_SMALL2
            let mut r = 0usize;
            SendMessageTimeoutW(h, WM_GETICON, which, 0, SMTO_ABORTIFHUNG, 15, &mut r);
            if r != 0 {
                return r as HICON;
            }
        }
    }
    let c = GetClassLongPtrW(h, GCLP_HICON);
    (if c != 0 { c } else { GetClassLongPtrW(h, GCLP_HICONSM) }) as HICON
}

/// The app window the user is typing in: the foreground window, or, while our own bar / panel / menu holds the
/// foreground (after a right click, a closed Start...), the last app window that had it.
unsafe fn app_window() -> HWND {
    let fg = GetForegroundWindow();
    let mut pid = 0u32;
    GetWindowThreadProcessId(fg, &mut pid);
    if !fg.is_null() && pid != std::process::id() {
        APP_FG.set(fg);
        return fg;
    }
    let last = APP_FG.get();
    if IsWindow(last) != 0 { last } else { fg }
}

thread_local! {
    static WIN_DIRTY: Cell<bool> = const { Cell::new(false) }; // a window refresh is already scheduled (timer 8)
}

/// Repaints (GDI+, the costly part) only when something shown changed; `tick`: every 10th tick anyway as a safety net.
/// Resizes and re-centers the floating dock when its contents (windows, tray icons, widgets) change width.
unsafe fn sync_dock_size(hwnd: HWND) {
    if !dock() || vert() || hwnd.is_null() || FULLSCREEN.load(Relaxed) || DESK_HIDE.load(Relaxed) {
        return;
    }
    let (nx, ny, nw, nh) = bar_win_rect();
    let mut r: RECT = zeroed();
    if GetWindowRect(hwnd, &mut r) == 0 {
        return;
    }
    if r.left != nx || r.top != ny || (r.right - r.left) != nw || (r.bottom - r.top) != nh {
        SetWindowPos(hwnd, HWND_TOPMOST, nx, ny, nw, nh, SWP_NOACTIVATE | SWP_NOZORDER);
        if !LEGACY_TASKBAR {
            clip_to_work_area(hwnd, (nx, ny, nw, nh));
        } else if !pargb_bar() {
            SetWindowRgn(hwnd, CreateRoundRectRgn(0, 0, nw + 1, nh + 1, nh, nh), 1);
        }
        sync_live_capture_state(hwnd, true);
        InvalidateRect(hwnd, null(), 0);
    }
}

unsafe fn repaint_if_changed(hwnd: HWND, tick: bool) {
    let (last, quiet) = SIG.get();
    let s = view_sig();
    if s != last || (tick && quiet >= 10) {
        SIG.set((s, 0));
        sync_dock_size(hwnd);
        InvalidateRect(hwnd, null(), 0);
        second::invalidate();
    } else if tick {
        SIG.set((s, quiet + 1));
    }
}

/// Window events (WINEVENT_OUTOFCONTEXT: delivered on the bar's thread inside GetMessageW). Instead of enumerating every
/// window twice a second, the bar looks again ~30 ms after something that can change a button happened.
unsafe extern "system" fn win_event(_: windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK, ev: u32, w: HWND, id: i32, child: i32, _: u32, _: u32) {
    if id != 0 || child != 0 || w.is_null() {
        return; // only whole windows (not carets, cursors, parts of controls)
    }
    let bar = BAR.load(Relaxed) as HWND;
    if bar.is_null() {
        return;
    }
    if matches!(ev, 0x0003 | 0x0016 | 0x0017) {
        show_desktop::window_event(bar, ev, w);
    }
    if ev == 0x8001 {
        EXE_CACHE.with_borrow_mut(|m| m.remove(&(w as usize)));
    }
    // A SearchHost CoreWindow can start monitor-sized and would otherwise
    // be discarded by the task-switcher filter before Search gets focus.
    if !LEGACY_TASKBAR && matches!(ev, 0x8002 | 0x8003 | 0x8017 | 0x8018)
        && GetAncestor(w, GA_PARENT) == GetDesktopWindow() {
        if matches!(ev, 0x8002 | 0x8018) { win_reveal::showing(bar, w); }
        // Uncloaking can follow the only foreground event for a reused HWND.
        if win_reveal::shell_visibility_changed(w) { fs_update(bar); }
    }
    if !matches!(ev, 0x0003 | 0x8001) && is_task_view_or_switcher_window(w) {
        return;
    }
    // A browser can assign the app ID after creating its window. Forget
    // startup metadata on show/destruction, including reused HWNDs.
    if matches!(ev, 0x8001 | 0x8002) {
        META.with_borrow_mut(|m| m.remove(&(w as usize)));
    }
    let known = || BTNS.with_borrow(|b| b.iter().any(|b| b.wins.contains(&w)));
    let top = || GetAncestor(w, GA_PARENT) == GetDesktopWindow();
    let relevant = match ev {
        0x0003 => {
            APP_FG.set(w); // the foreground hook skips this process
            if HOT.get() > 0 && GetCapture() != bar { app_click::hover(bar, HOT.get()); }
            app_click::foreground_changed(w);
            fs_update(bar); // EVENT_SYSTEM_FOREGROUND: the active button and fullscreen may change
            true
        }
        0x8001 => known(),           // destroyed: it can no longer be asked anything, but it may be one of ours
        0x800C => !known() && top(), // title set: a window with no title had no button yet
        _ => top() || known(),       // created, shown, hidden, cloaked, uncloaked, minimized, restored
    };
    if relevant && !WIN_DIRTY.replace(true) {
        let delay = if is_task_view_or_switcher_active() { 200 } else { 60 };
        SetTimer(bar, 8, delay, None);
    }
}

/// Hash of everything the bar paints from polled state.
unsafe fn view_sig() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    BTNS.with_borrow(|buttons| {
        for b in buttons {
            (b.pin, b.icon as usize, b.wins.len()).hash(&mut h);
            for &w in &b.wins {
                (w as usize, IsIconic(w)).hash(&mut h);
            }
        }
    });
    (GetForegroundWindow() as usize, BAT.get(), VOL.get(), WIFI.get(), INET.get(), EXPLORER_UP.load(Relaxed), power_shown(), clock_texts(), lang_name()).hash(&mut h);
    TAPPS.with_borrow(|t| t.iter().for_each(|x| (x.hwnd as usize, x.uid, x.icon as usize, x.hidden, &x.tip).hash(&mut h)));
    h.finish()
}

type ClockText = std::rc::Rc<(String, String)>;

unsafe fn clock_text_at(t: &SYSTEMTIME) -> ClockText {
    let minute = clock_minute(t);
    if let Some(text) = CLOCK_TEXT.with_borrow(|slot| {
        slot.as_ref().filter(|(when, _)| *when == minute).map(|(_, text)| text.clone())
    }) {
        return text;
    }
    let text = ClockText::new(format_clock(0x0400, t)); // LOCALE_USER_DEFAULT
    if !text.0.is_empty() && !text.1.is_empty() {
        CLOCK_TEXT.set(Some((minute, text.clone())));
    }
    text
}

unsafe fn clock_texts() -> ClockText {
    let mut t = zeroed();
    GetLocalTime(&mut t);
    clock_text_at(&t)
}

fn reset_clock_cache() {
    CLOCK_WIDTH.set(None);
    CLOCK_TEXT.set(None);
}

#[cfg(test)]
/// The time and the date as `locale` (an LCID) formats them: short time without seconds, short date.
unsafe fn clock_texts_of(locale: u32) -> (String, String) {
    let mut t: SYSTEMTIME = zeroed();
    GetLocalTime(&mut t);
    format_clock(locale, &t)
}

unsafe fn format_clock(locale: u32, t: &SYSTEMTIME) -> (String, String) {
    let (mut a, mut b) = ([0u16; 40], [0u16; 40]);
    let n = GetTimeFormatW(locale, 2, t, null(), a.as_mut_ptr(), 40).max(1) as usize - 1; // TIME_NOSECONDS
    let m = GetDateFormatW(locale, 1, t, null(), b.as_mut_ptr(), 40).max(1) as usize - 1; // DATE_SHORTDATE
    (String::from_utf16_lossy(&a[..n]), String::from_utf16_lossy(&b[..m]))
}

/// The side bar: the same layout as the bottom one, run along the height (top to bottom: gear, search, Start, pins and windows,
/// tray, system, clock), icons only.
unsafe fn paint_vert(dc: HDC, cr: RECT, fonts: [HFONT; 4]) {
    let [f_txt, f_small, f_glyph, f_bold] = fonts;
    let l = layout(cr.bottom);
    let fg = GetForegroundWindow();
    let (lft, rgt) = (sc(6), cr.right - sc(6));
    let cx = (lft + rgt) / 2;
    let left = i18n::style::side() == i18n::style::Side::Left;
    let hot = HOT.get();
    let active_bg = mix(pal().active, pal().accent, 0.12);
    let cell = |y: i32, len: i32| RECT { left: lft, top: y, right: rgt, bottom: y + len };

    paint_lead_shifted(dc, &l, hot, f_glyph, cell, 0, 0, 0);

    BTNS.with_borrow(|btns| {
        for (i, b) in btns.iter().take(PRIMARY_N.get()).enumerate().skip(first_button()) {
            let y = l.btn_pos(i as i32);
            let r = cell(y, l.bw);
            let mid = y + l.bw / 2;
            let act = b.wins.contains(&fg);
            let att = !act && FLASH.with_borrow(|f| b.wins.iter().any(|w| f.contains(w))); // flashing: lit until it is activated
            let (th, ta, tp) = (hv(i as i32, hot == i as i32), hv(2000 + i as i32, act), press_t(i as i32));
            if th > 0.01 || ta > 0.01 || tp > 0.0 {
                fill_bar_state(dc, r, th, ta, tp, pal().bg, pal().hover, active_bg, sc(8));
            }
            if att {
                if pargb_dc() {
                    fill_a(dc, r, pal().accent, 110, sc(8));
                } else {
                    fill(dc, r, mix(pal().bg, pal().accent, 0.4), sc(8));
                }
            }
            if i == 0 {
                let t = ((icon_sc(8) as f32) * (1.0 + 0.12 * th) * (1.0 - 0.2 * tp)) as i32;
                let g = sc(1).max(1);
                let tint = [mix(pal().accent, bar_ink(), 0.35), mix(pal().accent, bar_ink(), 0.15), mix(pal().accent, bar_ink(), 0.15), pal().accent];
                for (k, (dx, dy)) in [(-1, -1), (0, -1), (-1, 0), (0, 0)].into_iter().enumerate() {
                    let (px, py) = (cx + if dx < 0 { -t - g } else { g }, mid + if dy < 0 { -t - g } else { g });
                    fill(dc, RECT { left: px, top: py, right: px + t, bottom: py + t }, tint[k], sc(3));
                }
                continue;
            }
            let ic = match b.pin {
                Some(p) => PINS.with_borrow(|pins| pins.get(p).map_or(null_mut(), |p| p.icon)),
                None => b.icon,
            };
            let ic = button_icon(ic, b.icon);
            let key = appearance_key(b);
            let isz = (icon_px().min(l.bw - sc(6)) as f32 * (1.0 - 0.18 * tp) * (0.55 + 0.45 * appear(key))) as i32;
            if !ic.is_null() {
                draw_icon(dc, cx - isz / 2, mid - isz / 2, ic, isz);
            }
            if !b.wins.is_empty() {
                // the running-app pill stands on the edge facing the screen's border
                let min = b.wins.iter().all(|&w| IsIconic(w) != 0);
                let pl = sc(6) + (sc(12) as f32 * ta) as i32;
                let col = if act || att { pal().accent } else if min { mix(bar_dim(), pal().bg, 0.45) } else if clear() || glass() { bar_dim() } else { pal().dim };
                let px = if left { sc(1) } else { cr.right - sc(4) };
                fill(dc, RECT { left: px, top: mid - pl / 2, right: px + sc(3), bottom: mid + pl / 2 }, col, sc(3));
            }
        }
    });

    if pargb_dc() {
        let (c, a) = if clear() { (rgb(255, 255, 255), 95) } else if glass() { (rgb(24, 28, 36), 42) } else { (pal().line, 180) };
        fill_a(dc, RECT { left: cx - sc(9), top: l.apps.0 - sc(5), right: cx + sc(9), bottom: l.apps.0 - sc(5) + 1 }, c, a, 0);
    } else {
        fill(dc, RECT { left: cx - sc(9), top: l.apps.0 - sc(5), right: cx + sc(9), bottom: l.apps.0 - sc(5) + 1 }, pal().line, 0);
    }

    {
        glow(dc, TAPP, hot == TAPP, cell(l.apps.0, sc(24)), pal().bg, pal().hover, sc(8));
        let turn = ease(hv(TF_KEY, IsWindowVisible(TRAYFLY.get()) != 0));
        chevron(dc, cx, l.apps.0 + sc(12), icon_sc(5), if left { 90.0 } else { 270.0 } + 180.0 * turn, mix(bar_ink(), pal().accent, turn));
    }
    SelectObject(dc, f_txt);
    let bar = bar_idx();
    TAPPS.with_borrow(|t| {
        for (k, &ix) in bar.iter().enumerate() {
            let (i, ti) = (k + 1, &t[ix]);
            let y = l.apps.0 + i as i32 * sc(24);
            glow(dc, TAPP + i as i32, hot == TAPP + i as i32, cell(y, sc(24)), pal().bg, pal().hover, sc(8));
            if !ti.icon.is_null() {
                let size = icon_sc(16);
                tray_contrast::draw(dc, ti, cx - size / 2, y + (sc(24) - size) / 2, size, tray_contrast::bar_bg(), sc(2));
            }
        }
    });

    monitor::paint_bar(dc, cell(l.perf.0, l.perf.1 - l.perf.0), hot);
    paint_power(dc, &l, hot, f_glyph, cell);
    glow(dc, LANG, hot == LANG, cell(l.sys.0, sc(SYS_LANG)), pal().bg, pal().hover, sc(8));
    let grp = cell(l.sys.0 + sc(SYS_LANG + 2), l.sys.1 - l.sys.0 - sc(SYS_LANG + 2));
    let (tg, pg) = (hv(SYS_GRP, matches!(hot, WIFI_I | VOL_I | BAT_I) || fly::is_open(fly::Kind::Quick)), press_t(WIFI_I).max(press_t(VOL_I)).max(press_t(BAT_I)));
    if tg > 0.01 || pg > 0.0 {
        fill_bar_state(dc, grp, tg, 0.0, pg, pal().bg, pal().hover, pal().hover, sc(8));
    }
    SelectObject(dc, f_txt);
    text(dc, &lang_name(), cell(l.sys.0, sc(SYS_LANG)), bar_ink(), DT_CENTER);
    let y0 = l.sys.0 + sc(SYS_LANG);
    net_icon(dc, cx, y0 + sc(SYS_WIFI) / 2, icon_sc(17), f_glyph);
    SelectObject(dc, f_glyph);
    let (vol, muted) = VOL.get();
    let vg = if muted || vol == 0 { "\u{E74F}" } else if vol < 34 { "\u{E993}" } else if vol < 67 { "\u{E994}" } else { "\u{E995}" };
    let y1 = y0 + sc(SYS_WIFI);
    text(dc, vg, cell(y1, sc(SYS_VOL)), if muted { BAD } else { bar_ink() }, DT_CENTER);
    let (pct, ac) = BAT.get();
    if pct >= 0 {
        let col = if ac { GOOD } else if pct <= 15 { BAD } else { bar_ink() };
        let (bw, bh) = (icon_sc(SYS_BAT_W), icon_sc(11));
        let (bx, by) = (cx - bw / 2 - sc(1), y1 + sc(SYS_VOL));
        fill(dc, RECT { left: bx, top: by, right: bx + bw, bottom: by + bh }, col, sc(4));
        if pargb_dc() {
            let (ic, ia) = if clear() { (rgb(255, 255, 255), 45) } else if glass() { (rgb(242, 245, 250), 200) } else { (mix(pal().bg, pal().hover, tg), 220) };
            fill_a(dc, RECT { left: bx + sc(1), top: by + sc(1), right: bx + bw - sc(1), bottom: by + bh - sc(1) }, ic, ia, sc(3));
        } else {
            fill(dc, RECT { left: bx + sc(1), top: by + sc(1), right: bx + bw - sc(1), bottom: by + bh - sc(1) }, mix(pal().bg, pal().hover, tg), sc(3));
        }
        let fw = ((bw - sc(4)) * pct / 100).max(sc(1));
        fill(dc, RECT { left: bx + sc(2), top: by + sc(2), right: bx + sc(2) + fw, bottom: by + bh - sc(2) }, col, sc(2));
        fill(dc, RECT { left: bx + bw + sc(1), top: by + sc(3), right: bx + bw + sc(3), bottom: by + bh - sc(3) }, col, sc(1));
        SelectObject(dc, f_small);
        text(dc, &format!("{pct}%"), cell(y1 + sc(SYS_VOL + SYS_BAT_W + 8), sc(18)), bar_ink(), DT_CENTER);
    }

    let cb = cell(l.clock.0, l.clock.1 - l.clock.0);
    glow(dc, CLOCK, hot == CLOCK || fly::is_open(fly::Kind::Cal), cb, pal().bg, pal().hover, sc(8));
    let (tm, dt) = &*clock_texts();
    let mid = (cb.top + cb.bottom) / 2;
    SelectObject(dc, f_bold);
    text(dc, &tm, RECT { left: cb.left, top: cb.top, right: cb.right, bottom: mid + sc(1) }, bar_ink(), DT_CENTER);
    SelectObject(dc, f_small);
    text(dc, &dt, RECT { left: cb.left, top: mid - sc(1), right: cb.right, bottom: cb.bottom }, bar_dim(), DT_CENTER);
}

thread_local! {
    static BG: Cell<(HDC, HBITMAP, u64)> = const { Cell::new((null_mut(), null_mut(), 0)) }; // cached background layer and its key
    static FONTS: Cell<([HFONT; 4], u64)> = const { Cell::new(([null_mut(); 4], 0)) };
}

fn key_of(v: impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish() | 1 // never 0, the "empty" key
}

/// The bar's background for this size, side and style, redrawn only when one of them changes.
unsafe fn bg_layer(wdc: HDC, cr: RECT) -> HDC {
    let h = cr.bottom;
    let p = pal();
    let key = key_of((cr.right, h, vert(), at_top(), i18n::style::side() == i18n::style::Side::Left, style().light(), format!("{:?}", style()), [p.bg, p.text, p.line, p.accent], SCALE.get().to_bits()));
    let (mut dc, mut bmp, k) = BG.get();
    if k == key && !dc.is_null() {
        return dc;
    }
    if dc.is_null() {
        dc = CreateCompatibleDC(wdc);
    }
    if !bmp.is_null() {
        DeleteObject(bmp);
    }
    bmp = CreateCompatibleBitmap(wdc, cr.right, h);
    SelectObject(dc, bmp); // the DC's first bitmap is the stock 1x1 one: nothing to give back
    BG.set((dc, bmp, key));
    // frosted-glass look: a hairline on top, a faint light catch under it, then the panel colour fading in
    let lit = mix(pal().bg, pal().text, 0.045);
    if vert() {
        fill(dc, cr, pal().bg, 0);
    } else {
        for y in 0..h {
            fill(dc, RECT { left: 0, top: y, right: cr.right, bottom: y + 1 }, mix(lit, pal().bg, (y as f32 / sc(18) as f32).min(1.0)), 0);
        }
    }
    winrust_common::style::backdrop(dc, cr, sc(100) as f32 / 100.0);
    if vert() {
        // the hairline faces the windows
        let x = if i18n::style::side() == i18n::style::Side::Left { cr.right - 1 } else { 0 };
        fill(dc, RECT { left: x, top: 0, right: x + 1, bottom: h }, pal().line, 0);
    }
    let edge = if at_top() { h - 1 } else { 0 }; // the hairline faces the windows
    if !vert() {
        fill(dc, RECT { left: 0, top: edge, right: cr.right, bottom: edge + 1 }, pal().line, 0);
    }
    if !at_top() && !vert() {
        fill(dc, RECT { left: 0, top: 1, right: cr.right, bottom: 2 }, mix(pal().bg, pal().text, 0.08), 0);
    }
    dc
}

fn bar_fonts_key(scale: f32, ui: &str, icon: &str, icon_size: u8) -> u64 {
    key_of((scale.to_bits(), ui, icon, icon_size))
}

/// The bar's four fonts, made again only when the scale, icon size or style's faces change.
unsafe fn bar_fonts() -> [HFONT; 4] {
    let icon_size = i18n::style::icon_size();
    let pct = match opt(Opt::FontPct) { 0 => 100, p => p as i32 }; // text only (#240)
    let key = bar_fonts_key(SCALE.get(), ui_face(), winrust_common::style::icon_face(), icon_size) ^ pct as u64;
    let (fonts, k) = FONTS.get();
    if k == key {
        return fonts;
    }
    evict_gp_font_cache();
    fonts.iter().filter(|f| !f.is_null()).for_each(|&f| {
        DeleteObject(f);
    });
    let (face, gface) = (wide(ui_face()), wide(winrust_common::style::icon_face()));
    let font = |f: &[u16], px: i32, wt: i32| CreateFontW(-sc(px), 0, 0, 0, wt, 0, 0, 0, 1, 0, 0, 5, 0, f.as_ptr());
    let icon_px = (16.0 * icon_size as f32 / 100.0).round() as i32;
    let fonts = [
        font(&face, ((13 * pct + 50) / 100).max(10), 500),
        font(&face, ((12 * pct + 50) / 100).max(9), 400),
        font(&gface, icon_px, 400),
        font(&face, (13 * pct / 100).max(11), 600),
    ];
    FONTS.set((fonts, key));
    fonts
}

struct ScreenDcGuard(HDC);
impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                ReleaseDC(null_mut(), self.0);
            }
        }
    }
}

unsafe fn commit_pargb_frame(hwnd: HWND, dc: HDC, wr: RECT, w: i32, h: i32) -> bool {
    let mut dst = POINT { x: wr.left, y: wr.top };
    let mut sz = SIZE { cx: w, cy: h };
    let mut src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let mut ok = UpdateLayeredWindow(hwnd, null_mut(), &mut dst, &mut sz, dc, &mut src, 0, &blend, ULW_ALPHA) != 0;
    if !ok {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if (ex & WS_EX_LAYERED as isize) != 0 {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_LAYERED as isize));
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_LAYERED as isize));
        LAYERED_MODE.set(1);
        ok = UpdateLayeredWindow(hwnd, null_mut(), &mut dst, &mut sz, dc, &mut src, 0, &blend, ULW_ALPHA) != 0;
    }
    LAST_ULW_OK.set(ok);
    ok
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let wdc = BeginPaint(hwnd, &mut ps);
    paint_bar_core(hwnd, Some(wdc));
    EndPaint(hwnd, &ps);
}

unsafe fn paint_bar_core(hwnd: HWND, paint_dc: Option<HDC>) {
    if PAINTING_BAR.get() {
        return;
    }
    if paint_dc.is_none() && !pargb_bar() {
        return;
    }
    PAINTING_BAR.set(true);
    let _paint_bar_guard = PaintBarGuard;
    let _sdc_guard = ScreenDcGuard(if paint_dc.is_none() { GetDC(null_mut()) } else { null_mut() });
    let wdc = match paint_dc {
        Some(dc) => dc,
        None => {
            if _sdc_guard.0.is_null() {
                LAST_ULW_OK.set(false);
                return;
            }
            _sdc_guard.0
        }
    };
    let mut cr: RECT = zeroed();
    GetClientRect(hwnd, &mut cr);
    let (_, _, want_w, want_h) = bar_win_rect();
    if dock() && !vert() && !FULLSCREEN.load(Relaxed) && !DESK_HIDE.load(Relaxed) && (cr.right != want_w || cr.bottom != want_h) {
        sync_dock_size(hwnd);
        GetClientRect(hwnd, &mut cr);
    }
    let mut wr: RECT = zeroed();
    GetWindowRect(hwnd, &mut wr);
    let h = cr.bottom;
    if cr.right <= 0 || h <= 0 {
        if pargb_bar() {
            LAST_ULW_OK.set(false);
        }
        return;
    }
    let (pl, pt, pr, pb) = dock_pad();
    let (ox, oy) = (pl, pt);
    let pw = (cr.right - pl - pr).max(1);
    let ph = (h - pt - pb).max(1);
    BUSY.set(false);

    let is_vert = vert();
    let l = layout(if is_vert { h } else { pw });
    let (mag_x, mag_s) = if is_vert { (0.0, 0.0) } else { step_magnify() };
    let leads = lead_keys();
    let base_isz = icon_px().min(l.bw - sc(6)) as f32;

    let (slot_keys, base_centers, wave) = if !is_vert {
        let count = BTNS.with_borrow(|btns| btns.len().min(PRIMARY_N.get()));
        let group_slots = (count as i32 + l.lead - first_button() as i32).max(0);
        let mut keys = Vec::with_capacity(group_slots as usize);
        let mut centers = Vec::with_capacity(group_slots as usize);
        let mut is_app = Vec::with_capacity(group_slots as usize);
        for slot in 0..group_slots {
            let k = slot_key(slot, leads, first_button());
            keys.push(k);
            centers.push((l.x0 + slot * (l.bw + l.gap) + l.bw / 2) as f32);
            is_app.push(k >= 0 && (k as usize) < count);
        }
        let slot_step = (l.bw + l.gap).max(1) as f32;
        let wave = if glass_magnify() && mag_s > 0.001 && !centers.is_empty() {
            let mag_rad = slot_step * 3.0;
            let max_left = (pl - sc(8)).max(0) as f32;
            let max_right = (pr - sc(8)).max(0) as f32;
            let w = compute_dock_wave(&centers, &is_app, slot_step, base_isz, mag_x, mag_rad, 0.88, mag_s, max_left, max_right);
            let hit_slots: Vec<(i32, f32, f32)> = keys
                .iter()
                .enumerate()
                .map(|(idx, &k)| (k, w.centers[idx] - w.half_widths[idx], w.centers[idx] + w.half_widths[idx]))
                .collect();
            LAST_WAVE.set(Some((w.left_exp, w.right_exp, hit_slots)));
            w
        } else {
            LAST_WAVE.set(None);
            DockWave { scales: vec![1.0; centers.len()], centers: centers.clone(), half_widths: vec![0.5 * slot_step; centers.len()], left_exp: 0.0, right_exp: 0.0 }
        };
        (keys, centers, wave)
    } else {
        LAST_WAVE.set(None);
        (Vec::new(), Vec::new(), DockWave { scales: Vec::new(), centers: Vec::new(), half_widths: Vec::new(), left_exp: 0.0, right_exp: 0.0 })
    };

    let left_dx = -wave.left_exp.round() as i32;
    let right_dx = wave.right_exp.round() as i32;
    let (dc, bmp, old, persistent) = if pargb_bar() {
        let Some((d, bits)) = CANVAS_DIB.with_borrow_mut(|c| c.ensure(wdc, cr.right, h)) else {
            LAST_ULW_OK.set(false);
            return;
        };
        let pill_x = pl + left_dx;
        let pill_w = pw - left_dx + right_dx;
        if glass() {
            let (_, dark_anim) = step_glass_dark_t(GLASS_DARK_BG.get(), now_ms());
            if dark_anim {
                BUSY.set(true);
            }
        }
        paint_pargb_bg(bits, cr.right, h, pill_x, pt, pill_w, ph, wr.left, wr.top);
        if glass() {
            let target_t = if GLASS_DARK_BG.get() { 1.0 } else { 0.0 };
            if (GLASS_DARK_T.get() - target_t).abs() > 0.004 {
                BUSY.set(true);
            }
        }
        let mut gp: *mut GpGraphics = null_mut();
        if GdipCreateFromHDC(d, &mut gp) == 0 && !gp.is_null() {
            GdipSetSmoothingMode(gp, SmoothingModeAntiAlias);
            GdipSetPixelOffsetMode(gp, PixelOffsetModeHalf);
            GdipSetTextRenderingHint(gp, TextRenderingHintAntiAlias);
            let interp = if glass_magnify() && mag_s > 0.001 && BUSY.get() {
                InterpolationModeBilinear
            } else {
                InterpolationModeHighQualityBicubic
            };
            GdipSetInterpolationMode(gp, interp);
            FRAME_GP.set((d, gp));
        }
        (d, null_mut(), null_mut(), true)
    } else {
        let (d, b) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cr.right, h));
        let o = SelectObject(d, b);
        // the background (gradient, facets, hairlines) is the same every frame: drawn once per size / style, then copied
        BitBlt(d, 0, 0, cr.right, h, bg_layer(wdc, cr), 0, 0, SRCCOPY);
        (d, b, o, false)
    };
    let _frame_gp_guard = FrameGpGuard;
    SetBkMode(dc, TRANSPARENT as i32);
    let [f_txt, f_small, f_glyph, f_bold] = bar_fonts();
    let of = SelectObject(dc, f_txt);

    'horiz: {

    if is_vert {
        paint_vert(dc, cr, [f_txt, f_small, f_glyph, f_bold]);
        break 'horiz;
    }
    let fg = GetForegroundWindow();
    let (top, bot) = (oy + sc(4), oy + ph - sc(4));
    let mid = (top + bot) / 2;
    let cell = |x: i32, w: i32| RECT { left: ox + x, top, right: ox + x + w, bottom: bot };
    let hot = HOT.get();
    let active_bg = mix(pal().active, pal().accent, 0.12); // the focused app's button: a hint of the accent, not plain grey
    let lead_dx = |target: i32| {
        slot_keys
            .iter()
            .position(|&k| k == target)
            .map_or(left_dx, |idx| (wave.centers[idx] - base_centers[idx]).round() as i32)
    };

    paint_lead_shifted(dc, &l, hot, f_glyph, cell, left_dx, lead_dx(SEARCH), lead_dx(TASKVIEW));

    // Start, pinned apps, open windows (center) — drawn sorted by magnification so larger hovered icons sit on top
    let icon_space = win_reveal::icon_space(wr, oy + ph);
    BTNS.with_borrow(|btns| {
        let count = btns.len().min(PRIMARY_N.get());
        let mut items: Vec<(usize, f32, f32)> = (first_button()..count)
            .map(|i| {
                if let Some(pos) = slot_keys.iter().position(|&k| k == i as i32) {
                    (i, wave.scales[pos], wave.centers[pos])
                } else {
                    (i, 1.0, l.btn_pos(i as i32) as f32 + 0.5 * l.bw as f32)
                }
            })
            .collect();
        if glass_magnify() && mag_s > 0.001 {
            items.sort_by_key(|&(_, scale, _)| (scale * 1000.0) as i32);
        }
        for (i, scale, local_cx_f) in items {
            let b = &btns[i];
            let draw_cx_f = ox as f32 + local_cx_f;
            let draw_cx = draw_cx_f.round() as i32;
            let r = RECT { left: draw_cx - l.bw / 2, top, right: draw_cx + l.bw / 2, bottom: bot };
            let act = b.wins.contains(&fg);
            let att = !act && FLASH.with_borrow(|f| b.wins.iter().any(|w| f.contains(w))); // flashing: lit until it is activated
            let (th, ta, tp) = (hv(i as i32, hot == i as i32), hv(2000 + i as i32, act), press_t(i as i32));
            if !glass_magnify() && (th > 0.01 || ta > 0.01 || tp > 0.0) {
                fill_bar_state(dc, r, th, ta, tp, pal().bg, pal().hover, active_bg, sc(8));
            }
            if att {
                if pargb_dc() {
                    fill_a(dc, r, pal().accent, 110, sc(8));
                } else {
                    fill(dc, r, mix(pal().bg, pal().accent, 0.4), sc(8));
                }
            }
            let lift_f = if glass_magnify() && scale > 1.0 {
                (base_isz * (scale - 1.0)).max(0.0) * 0.82
            } else {
                0.0
            };
            let bounce = bounce_offset(i as i32);
            let y_shift_f = if at_top() {
                lift_f + bounce as f32 + if glass_magnify() { 0.0 } else { sc(1) as f32 * th }
            } else {
                -lift_f - bounce as f32 - if glass_magnify() { 0.0 } else { sc(1) as f32 * th }
            };
            if i == 0 {
                let lift = lift_f.round() as i32;
                // Windows logo in four tiles, lit from the top left; participates in Style::Glass wave & bounce
                let max_t = if glass_magnify() { icon_sc(22) } else { ((l.bw - sc(6)) / 2).max(2) };
                let base_t = if glass_magnify() { icon_sc(11) } else { icon_sc(8) };
                let t = (((base_t as f32) * scale * (1.0 + 0.08 * th) * (1.0 - 0.16 * tp)).round() as i32).min(max_t);
                let g = (sc(1) as f32 * scale.sqrt()).round().max(1.0) as i32;
                let logo_mid = mid + if at_top() { lift + bounce } else { -lift - bounce };
                let (logo_top, logo_size) = icon_space.fit(draw_cx_f, (logo_mid - t - g) as f32, (2 * (t + g)) as f32, (2 * (base_t + g)) as f32);
                let t = (logo_size as i32 / 2 - g).max(1);
                let logo_mid = logo_top.round() as i32 + t + g;
                let tint = [mix(pal().accent, bar_ink(), 0.35), mix(pal().accent, bar_ink(), 0.15), mix(pal().accent, bar_ink(), 0.15), pal().accent];
                for (k, (dx, dy)) in [(-1, -1), (0, -1), (-1, 0), (0, 0)].into_iter().enumerate() {
                    let (px, py) = (draw_cx + if dx < 0 { -t - g } else { g }, logo_mid + if dy < 0 { -t - g } else { g });
                    fill(dc, RECT { left: px, top: py, right: px + t, bottom: py + t }, tint[k], sc(3));
                }
                continue;
            }
            let ic = match b.pin {
                Some(p) => PINS.with_borrow(|pins| pins.get(p).map_or(null_mut(), |p| p.icon)),
                None => b.icon,
            };
            let ic = button_icon(ic, b.icon);
            let key = appearance_key(b);
            // squeezes on click, grows in when new, smoothly magnifies on Style::Glass hover
            let isz_f = base_isz * scale * (1.0 - 0.14 * tp) * (0.55 + 0.45 * appear(key));
            if !ic.is_null() {
                if glass_magnify() && mag_s > 0.001 {
                    let y = mid as f32 - 0.5 * isz_f - sc(2) as f32 + y_shift_f;
                    let (icon_y, size) = icon_space.fit(draw_cx_f, y, isz_f, base_isz);
                    draw_icon_f(dc, draw_cx_f - 0.5 * size, icon_y, ic, size);
                } else {
                    let isz = isz_f.round() as i32;
                    let y = mid - isz / 2 - sc(2) + y_shift_f.round() as i32;
                    let (icon_y, _) = icon_space.fit(draw_cx_f, y as f32, isz as f32, isz as f32);
                    draw_icon(dc, draw_cx - isz / 2, icon_y.round() as i32, ic, isz);
                }
            }
            if !b.wins.is_empty() {
                let min = b.wins.iter().all(|&w| IsIconic(w) != 0);
                if glass_magnify() {
                    // macOS Dock indicator dot centered beneath the icon
                    let ds = sc(4);
                    let dot_y = oy + ph - sc(5);
                    let dot_col = if GLASS_DARK_BG.get() { rgb(255, 255, 255) } else { rgb(28, 32, 42) };
                    let dot_a = if act || att { 235 } else if min { 115 } else { 195 };
                    fill_a(dc, RECT { left: draw_cx - ds / 2, top: dot_y, right: draw_cx + ds / 2, bottom: dot_y + ds }, dot_col, dot_a, ds);
                } else {
                    let pw_ind = (sc(6) + (sc(12) as f32 * ta) as i32).min((l.bw - sc(4)).max(sc(4))); // the running-app pill stretches when its window is active
                    let py = bot - sc(4);
                    let col = if act || att { pal().accent } else if min { mix(bar_dim(), pal().bg, 0.45) } else if clear() || glass() { bar_dim() } else { pal().dim };
                    fill(dc, RECT { left: draw_cx - pw_ind / 2, top: py, right: draw_cx + pw_ind / 2, bottom: py + sc(3) }, col, sc(3));
                    if b.wins.len() > 1 {
                        // a second, shorter pill: more than one window behind this button
                        fill(dc, RECT { left: draw_cx + pw_ind / 2 + sc(2), top: py, right: draw_cx + pw_ind / 2 + sc(5), bottom: py + sc(3) }, col, sc(3));
                    }
                }
            }
        }
    });

    // a hairline between the app buttons and the tray side
    if pargb_dc() {
        let (c, a) = if clear() {
            (rgb(255, 255, 255), 95)
        } else if glass() {
            if GLASS_DARK_BG.get() { (rgb(255, 255, 255), 55) } else { (rgb(24, 28, 36), 42) }
        } else {
            (pal().line, 180)
        };
        fill_a(dc, RECT { left: ox + l.apps.0 + right_dx - sc(5), top: mid - sc(9), right: ox + l.apps.0 + right_dx - sc(5) + 1, bottom: mid + sc(9) }, c, a, 0);
    } else {
        fill(dc, RECT { left: ox + l.apps.0 + right_dx - sc(5), top: mid - sc(9), right: ox + l.apps.0 + right_dx - sc(5) + 1, bottom: mid + sc(9) }, pal().line, 0);
    }

    // tray apps
    let rcell = |x: i32, w: i32| cell(x + right_dx, w);
    {
        glow(dc, TAPP, hot == TAPP, rcell(l.apps.0, sc(24)), pal().bg, pal().hover, sc(8));
        SelectObject(dc, f_glyph);
        let open_tf = IsWindowVisible(TRAYFLY.get()) != 0;
        let turn = ease(hv(TF_KEY, open_tf)); // the chevron turns over as the flyout opens, and back
        let cc = rcell(l.apps.0, sc(24));
        chevron(dc, (cc.left + cc.right) / 2, mid, icon_sc(5), if at_top() { 180.0 } else { 0.0 } + 180.0 * turn, mix(bar_ink(), pal().accent, turn));
    }
    SelectObject(dc, f_txt);
    let bar = bar_idx();
    TAPPS.with_borrow(|t| {
        for (k, &ix) in bar.iter().enumerate() {
            let (i, ti) = (k + 1, &t[ix]);
            let x = l.apps.0 + i as i32 * sc(24);
            glow(dc, TAPP + i as i32, hot == TAPP + i as i32, rcell(x, sc(24)), pal().bg, pal().hover, sc(8));
            if !ti.icon.is_null() {
                let size = icon_sc(16);
                tray_contrast::draw(dc, ti, ox + x + right_dx + (sc(24) - size) / 2, mid - size / 2, size, tray_contrast::bar_bg(), sc(2));
            }
        }
    });

    widgets::paint(dc, ox + l.wid.0 + right_dx, top, bot);
    monitor::paint_bar(dc, rcell(l.perf.0, l.perf.1 - l.perf.0), hot);
    // system group: language on its own, then one pill for wifi + volume + battery (like Windows 11: they open one panel)
    paint_power(dc, &l, hot, f_glyph, rcell);
    let sys_x = l.sys.0;
    let tb = rcell(sys_x, l.sys.1 - sys_x);
    glow(dc, LANG, hot == LANG, rcell(sys_x, sc(SYS_LANG)), pal().bg, pal().hover, sc(8));
    let grp = RECT { left: tb.left + sc(SYS_LANG + 2), top, right: tb.right, bottom: bot };
    let (tg, pg) = (hv(SYS_GRP, matches!(hot, WIFI_I | VOL_I | BAT_I) || fly::is_open(fly::Kind::Quick)), press_t(WIFI_I).max(press_t(VOL_I)).max(press_t(BAT_I)));
    if tg > 0.01 || pg > 0.0 {
        fill_bar_state(dc, grp, tg, 0.0, pg, pal().bg, pal().hover, pal().hover, sc(8));
    }
    let x_wifi = sys_x + sc(SYS_LANG);
    SelectObject(dc, f_txt);
    text(dc, &lang_name(), rcell(sys_x, sc(SYS_LANG)), bar_ink(), DT_CENTER);
    net_icon(dc, ox + x_wifi + right_dx + sc(SYS_WIFI) / 2, mid, icon_sc(17), f_glyph);
    SelectObject(dc, f_glyph);
    let (vol, muted) = VOL.get();
    let vg = if muted || vol == 0 { "\u{E74F}" } else if vol < 34 { "\u{E993}" } else if vol < 67 { "\u{E994}" } else { "\u{E995}" };
    let xv = x_wifi + sc(SYS_WIFI);
    text(dc, vg, rcell(xv, sc(SYS_VOL)), if muted { BAD } else { bar_ink() }, DT_CENTER);
    let (pct, ac) = BAT.get();
    if pct >= 0 {
        let bat_local = xv + sc(SYS_VOL);
        let x = ox + bat_local + right_dx;
        let col = if ac { GOOD } else if pct <= 15 { BAD } else { bar_ink() };
        let (bw, bh) = (icon_sc(SYS_BAT_W), icon_sc(11));
        let by = mid - bh / 2;
        fill(dc, RECT { left: x, top: by, right: x + bw, bottom: by + bh }, col, sc(4)); // outline
        if pargb_dc() {
            let (ic, ia) = if clear() { (rgb(255, 255, 255), 45) } else if glass() { (rgb(242, 245, 250), 200) } else { (mix(pal().bg, pal().hover, tg), 220) };
            fill_a(dc, RECT { left: x + sc(1), top: by + sc(1), right: x + bw - sc(1), bottom: by + bh - sc(1) }, ic, ia, sc(3));
        } else {
            fill(dc, RECT { left: x + sc(1), top: by + sc(1), right: x + bw - sc(1), bottom: by + bh - sc(1) }, mix(pal().bg, pal().hover, tg), sc(3));
        }
        let fw = ((bw - sc(4)) * pct / 100).max(sc(1));
        fill(dc, RECT { left: x + sc(2), top: by + sc(2), right: x + sc(2) + fw, bottom: by + bh - sc(2) }, col, sc(2));
        fill(dc, RECT { left: x + bw + sc(1), top: by + sc(3), right: x + bw + sc(3), bottom: by + bh - sc(3) }, col, sc(1)); // terminal nub
        SelectObject(dc, f_txt);
        text(dc, &format!("{pct}%"), rcell(bat_local + bw + sc(8), sc(SYS_BAT_PCT)), bar_ink(), DT_LEFT);
    }

    // time (semibold) over the date (dimmed); the cell is as wide as the wider line, so both get the same air
    let cb = rcell(l.clock.0, l.clock.1 - l.clock.0);
    glow(dc, CLOCK, hot == CLOCK || fly::is_open(fly::Kind::Cal), cb, pal().bg, pal().hover, sc(8));
    let (tm, dt) = &*clock_texts();
    SelectObject(dc, f_bold);
    text(dc, &tm, RECT { left: cb.left, top: cb.top, right: cb.right, bottom: mid + sc(1) }, bar_ink(), DT_CENTER);
    SelectObject(dc, f_small);
    text(dc, &dt, RECT { left: cb.left, top: mid - sc(1), right: cb.right, bottom: cb.bottom }, bar_dim(), DT_CENTER);
    }

    drop(_frame_gp_guard);
    if pargb_bar() {
        commit_pargb_frame(hwnd, dc, wr, cr.right, h);
    } else {
        BitBlt(wdc, 0, 0, cr.right, h, dc, 0, 0, SRCCOPY);
    }
    SelectObject(dc, of);
    if !persistent {
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
    }
    if BUSY.get() {
        SetTimer(hwnd, 4, 10, None); // next animation frame (~64Hz+ under 15.6ms timer tick)
    } else {
        KillTimer(hwnd, 4);
    }
}

// ---------- input ----------

/// Presses the keys in order, releases them in reverse (e.g. Win+A).
unsafe fn keys(vks: &[u16]) {
    let send = |vk: u16, up: bool| {
        let mut i: INPUT = zeroed();
        i.r#type = INPUT_KEYBOARD;
        i.Anonymous.ki.wVk = vk;
        i.Anonymous.ki.dwFlags = if up { KEYEVENTF_KEYUP } else { 0 };
        SendInput(1, &i, size_of::<INPUT>() as i32);
    };
    vks.iter().for_each(|&v| send(v, false));
    vks.iter().rev().for_each(|&v| send(v, true));
}

/// Releases a Win key with an unassigned key tap before it (so no Start opens): one SendInput call, so no real key lands in
/// between. false = Windows took nothing or only a part.
unsafe fn win_release(vk: u16) -> bool {
    let key = |vk: u16, flags: u32| {
        let mut i: INPUT = zeroed();
        i.r#type = INPUT_KEYBOARD;
        i.Anonymous.ki.wVk = vk;
        i.Anonymous.ki.dwFlags = flags;
        i
    };
    let v = [key(0xE8, 0), key(0xE8, KEYEVENTF_KEYUP), key(vk, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY)];
    SendInput(v.len() as u32, v.as_ptr(), size_of::<INPUT>() as i32) == v.len() as u32
}

// Never convert a folder close into a process-wide request to Explorer.
unsafe fn close_window(w: HWND) {
    let Some(task) = TaskWindow::capture(w) else { return };
    if PostMessageW(w, WM_CLOSE, 0, 0) == 0 && GetLastError() == ERROR_ACCESS_DENIED && task.can_end() {
        ShellExecuteW(null_mut(), wide("runas").as_ptr(), wide("taskkill.exe").as_ptr(), wide(&format!("/PID {}",task.pid)).as_ptr(), null(), SW_HIDE);
    }
}

/// App id of the Store app a .lnk of a pin points into (its package folder), None for anything else.
unsafe fn msix_app_id(lnk: &str) -> Option<String> {
    let (family, _) = msix_family(&lnk_target(&wide(lnk)))?;
    let prefix = format!("{family}!").to_lowercase();
    fly::apps_folder()
        .into_iter()
        .map(|a| a.1)
        .find(|id| id.to_lowercase().starts_with(&prefix))
        .or_else(|| i18n::launch::find_app_exec_alias_for_family(&family).map(|(id, _)| id))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActivateReq {
    aumid: String,
    alias: Option<String>,
    args: String,
    workdir: Option<String>,
}

fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| matches!(c, ' ' | '\t' | '"' | '\n' | '\r')) {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                if backslashes > 0 {
                    out.push_str(&"\\".repeat(backslashes));
                    backslashes = 0;
                }
                out.push(ch);
            }
        }
    }
    if backslashes > 0 {
        out.push_str(&"\\".repeat(backslashes * 2));
    }
    out.push('"');
    out
}

fn build_activate_args(aumid: &str, alias: Option<&str>, args: &str, workdir: Option<&str>) -> String {
    let mut parts = vec!["--activate-aumid".to_string(), quote_win_arg(aumid)];
    if let Some(al) = alias.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push("--alias".into());
        parts.push(quote_win_arg(al));
    }
    if !args.trim().is_empty() {
        parts.push("--args".into());
        parts.push(quote_win_arg(args.trim()));
    }
    if let Some(wd) = workdir.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push("--workdir".into());
        parts.push(quote_win_arg(wd));
    }
    parts.join(" ")
}

fn parse_activate_args(argv: &[String]) -> Option<ActivateReq> {
    let mut i = argv.iter().position(|a| a == "--activate-aumid")?;
    let aumid = argv.get(i + 1)?.trim().to_string();
    if aumid.is_empty() {
        return None;
    }
    i += 2;
    let mut req = ActivateReq { aumid, alias: None, args: String::new(), workdir: None };
    while i < argv.len() {
        match argv[i].as_str() {
            "--alias" if i + 1 < argv.len() => {
                let s = argv[i + 1].trim();
                if !s.is_empty() {
                    req.alias = Some(s.to_string());
                }
                i += 2;
            }
            "--args" if i + 1 < argv.len() => {
                req.args = argv[i + 1].clone();
                i += 2;
            }
            "--workdir" if i + 1 < argv.len() => {
                let s = argv[i + 1].trim();
                if !s.is_empty() {
                    req.workdir = Some(s.to_string());
                }
                i += 2;
            }
            _ => i += 1,
        }
    }
    Some(req)
}

/// Starts a Store / MSIX app by its AUMID (optionally passing launch arguments).
unsafe fn activate_app(aumid: &str, args: &str) -> bool {
    use windows::Win32::UI::Shell::{ACTIVATEOPTIONS, ApplicationActivationManager, IApplicationActivationManager};
    let Ok(m) = CoCreateInstance::<_, IApplicationActivationManager>(&ApplicationActivationManager, None, CLSCTX_ALL) else {
        return false;
    };
    let aumid_w = wide(aumid);
    let args_w = (!args.trim().is_empty()).then(|| wide(args.trim()));
    let arg_ptr = args_w.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));
    match m.ActivateApplication(PCWSTR(aumid_w.as_ptr()), arg_ptr, ACTIVATEOPTIONS(0)) {
        Ok(pid) => {
            if pid != 0 {
                AllowSetForegroundWindow(pid);
            }
            true
        }
        Err(_) => false,
    }
}

/// Activates a UWP/MSIX packaged app inside the current (preferably medium-IL) process.
unsafe fn activate_packaged_in_process(req: &ActivateReq) -> bool {
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    AllowSetForegroundWindow(u32::MAX);
    // When a shortcut targets an AppExecutionAlias (e.g. chatgpt-desktop.exe), running the alias in medium IL
    // preserves argv[0] so multi-persona MSIX apps open the right app flavor instead of the default AUMID persona.
    if let Some(alias) = req.alias.as_deref() {
        let wd = req.workdir.as_deref();
        if i18n::launch::program_with_args(alias, &req.args, wd) || i18n::launch::shell_execute_direct(alias, &req.args, wd) {
            return true;
        }
    }
    if activate_app(&req.aumid, &req.args) {
        return true;
    }
    // ShellAppRuntime may have just been spawned; retry activation briefly.
    std::thread::sleep(std::time::Duration::from_millis(250));
    if activate_app(&req.aumid, &req.args) {
        return true;
    }
    let shell_uri = format!(r"shell:AppsFolder\{}", req.aumid);
    i18n::launch::shell_execute_direct(&shell_uri, "", None)
}

/// Working directory of a shortcut ("" if none).
unsafe fn lnk_workdir(lnk: &[u16]) -> String {
    (|| -> Option<String> {
        let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        sl.cast::<IPersistFile>().ok()?.Load(PCWSTR(lnk.as_ptr()), STGM(0)).ok()?;
        let mut b = [0u16; 520];
        sl.GetWorkingDirectory(&mut b).ok()?;
        Some(wstr_of(&b))
    })()
    .unwrap_or_default()
}

/// True when `aumid` identifies an MSIX/Store package rather than a plain Win32 app id (Chrome, VSCode, etc.).
fn is_packaged_aumid(aumid: &str, target: &str) -> bool {
    let id = aumid.trim();
    if id.is_empty() {
        return false;
    }
    target.is_empty() || msix_family(target).is_some() || (id.contains('!') && id.contains('_'))
}

/// Opens a file, shortcut, URI or program with the desktop user's normal token: the bar itself may run elevated (see the
/// launcher), and everything started from it must not inherit that.
unsafe fn open(path: &[u16]) {
    let n = path.iter().position(|&c| c == 0).unwrap_or(path.len());
    let p = String::from_utf16_lossy(&path[..n]);
    // A launcher click does not activate the bar. Pass its input right on (#207).
    AllowSetForegroundWindow(u32::MAX); // ASFW_ANY
    let lower = p.to_lowercase();
    let is_lnk = lower.ends_with(".lnk");
    if is_lnk {
        bump(&p);
    }
    if lower.starts_with("ms-settings:") {
        return i18n::settings::open(&p); // needs Explorer as shell: it is started for the time Settings is open
    }
    let (target, args, workdir, aumid_prop) = if is_lnk {
        (lnk_target(path), lnk_args(path), lnk_workdir(path), lnk_aumid(path))
    } else {
        (String::new(), String::new(), String::new(), String::new())
    };
    let wd_opt = (!workdir.is_empty()).then_some(workdir.as_str());

    let mut alias_exe: Option<String> = None;
    let aumid = if let Some(rest) = p.get(r"shell:appsfolder\".len()..).filter(|_| lower.starts_with(r"shell:appsfolder\")) {
        Some(rest.to_string())
    } else if is_lnk && !target.is_empty() {
        if let Some((_, id, _)) = i18n::launch::app_exec_link_aumid(&target) {
            alias_exe = Some(target.clone());
            Some(id)
        } else if is_packaged_aumid(&aumid_prop, &target) {
            Some(aumid_prop)
        } else {
            msix_app_id(&p)
        }
    } else if is_lnk {
        if is_packaged_aumid(&aumid_prop, &target) {
            Some(aumid_prop)
        } else {
            msix_app_id(&p)
        }
    } else {
        i18n::launch::app_exec_link_aumid(&p).map(|(_, id, _)| {
            alias_exe = Some(p.clone());
            id
        })
    };

    if let Some(id) = aumid {
        let alias = alias_exe.or_else(|| i18n::launch::find_app_exec_alias_for_aumid(&id).map(|pb| pb.to_string_lossy().into_owned()));
        if i18n::launch::is_elevated() {
            if let Ok(me) = std::env::current_exe() {
                let cmd_args = build_activate_args(&id, alias.as_deref(), &args, wd_opt);
                if i18n::launch::spawn_unelevated(&me.to_string_lossy(), &cmd_args, wd_opt) {
                    return;
                }
            }
        }
        let req = ActivateReq { aumid: id.clone(), alias, args: args.clone(), workdir: wd_opt.map(str::to_string) };
        if activate_packaged_in_process(&req) {
            return;
        }
        let uri = format!(r"shell:AppsFolder\{id}");
        if i18n::launch::open_shell_item(&uri, "", None) {
            return;
        }
    }

    if is_lnk && !target.is_empty() && i18n::launch::is_program(&target) {
        if i18n::launch::program_with_args(&target, &args, wd_opt) {
            return;
        }
    }
    if i18n::launch::is_program(&p) {
        if i18n::launch::program(&p) {
            return;
        }
    }
    i18n::launch::open_shell_item(&p, "", wd_opt);
}

/// Starts the disk cleaner (rs-du, installed next to the task manager) elevated: it reads the raw volume.
/// Right-click menu of an app button, like the Windows taskbar's jump list: pin / unpin, close, end process.
fn wstr_of(w: &[u16]) -> String {
    String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())])
}

/// "1 окно", "3 окна", "5 окон"; "1 window", "2 windows"; "3 个窗口" (no plural in Chinese).
fn windows_ru(n: usize) -> String {
    use i18n::Lang;
    let w = match lang!() {
        Lang::En | Lang::Cs => if n == 1 { "window" } else { "windows" },
        Lang::Pt => if n == 1 { "janela" } else { "janelas" },
        Lang::Ja => "ウィンドウ",
        Lang::Zh => "个窗口",
        Lang::Ru => match (n % 10, n % 100) {
            (1, x) if x != 11 => "окно",
            (2..=4, x) if !(12..=14).contains(&x) => "окна",
            _ => "окон",
        },
    };
    format!("{n} {w}")
}

/// Right-click menu of an app button, like the Windows 11 jump list: the app on top, its windows (when there are several),
/// open / pin / Start, then close and end process in red.
unsafe fn app_menu(hwnd: HWND, h: i32) {
    #[derive(Clone, Copy)]
    enum A {
        Win(HWND),
        Open,
        Pin,
        Left,
        Right,
        Monitor,
        Close,
        Kill,
    }
    let (wins, pin, bicon) = BTNS.with_borrow(|b| b.get(h as usize).map(|b| (b.wins.clone(), b.pin, b.icon)).unwrap_or((vec![], None, null_mut())));
    // Menu callbacks can run after a task exits and its HWND is reused.
    let tasks: Vec<_> = wins.iter().filter_map(|&w| TaskWindow::capture(w)).collect();
    let exe = wins.first().map(|&w| exe_of(w)).unwrap_or_default();
    let (lnk, picon) = pin.and_then(|p| PINS.with_borrow(|p2| p2.get(p).map(|x| (wstr_of(&x.lnk), x.icon)))).unwrap_or_default();
    let launch = if lnk.is_empty() { exe.clone() } else { lnk.clone() };
    let stem = std::path::Path::new(&launch).file_stem().unwrap_or_default().to_string_lossy().to_string();
    let name: String = stem.chars().take(1).flat_map(char::to_uppercase).chain(stem.chars().skip(1)).collect();
    let sub = match (wins.len(), pin.is_some()) {
        (0, _) => t!("Закреплено · не запущено", "Pinned · not running", ja: "固定済み · 未起動", pt: "Fixado · não está em execução", zh: "已固定 · 未运行").to_string(),
        (n, true) => tf!("Закреплено · {}", "Pinned · {}", ja: "固定済み · {}", pt: "Fixado · {}", zh: "已固定 · {}", windows_ru(n)),
        (n, false) => tf!("Запущено · {}", "Running · {}", ja: "実行中 · {}", pt: "Em execução · {}", zh: "运行中 · {}", windows_ru(n)),
    };
    let icon = if picon.is_null() { bicon } else { picon };
    let mut items: Vec<(fly::MItem, A)> = Vec::new();
    if wins.len() > 1 {
        for &w in wins.iter().take(6) {
            let mut b = [0u16; 256];
            let n = GetWindowTextW(w, b.as_mut_ptr(), 256).max(0) as usize;
            items.push((fly::MItem { icon: icon_of(w), ..fly::MItem::new(String::from_utf16_lossy(&b[..n])) }, A::Win(w)));
        }
    }
    if !launch.is_empty() {
        let it = fly::MItem::new(if wins.is_empty() { t!("Открыть", "Open", ja: "開く", pt: "Abrir", zh: "打开") } else { t!("Новое окно", "New window", ja: "新しいウィンドウ", pt: "Nova janela", zh: "新建窗口") });
        items.push((if items.is_empty() { it } else { it.sep() }, A::Open));
    }
    if pin.is_some() {
        items.push((fly::MItem::new(t!("Открепить от панели", "Unpin from the bar", ja: "バーから固定を外す", pt: "Desafixar da barra", zh: "从任务栏取消固定")), A::Pin));
    } else if !exe.is_empty() {
        items.push((fly::MItem::new(t!("Закрепить на панели", "Pin to the bar", ja: "バーに固定する", pt: "Fixar na barra", zh: "固定到任务栏")), A::Pin));
    }
    if let Some(p) = pin.filter(|_| !lnk.is_empty()) {
        let n = PINS.with_borrow(|p| p.len());
        if p > 0 {
            items.push((fly::MItem::new(if vert() { t!("Выше", "Move up", ja: "上へ移動", pt: "Mover para cima", zh: "上移") } else { t!("Сдвинуть влево", "Move left", ja: "左へ移動", pt: "Mover para a esquerda", zh: "左移") }), A::Left));
        }
        if p + 1 < n {
            items.push((fly::MItem::new(if vert() { t!("Ниже", "Move down", ja: "下へ移動", pt: "Mover para baixo", zh: "下移") } else { t!("Сдвинуть вправо", "Move right", ja: "右へ移動", pt: "Mover para a direita", zh: "右移") }), A::Right));
        }
    }
    if !wins.is_empty() {
        if GetSystemMetrics(SM_CMONITORS) > 1 {
            items.push((fly::MItem::new(t!("На следующий монитор", "Move to the next monitor", ja: "次のモニターへ移動", pt: "Mover para o próximo monitor", zh: "移到下一个显示器")), A::Monitor));
        }
        items.push((fly::MItem::new(if wins.len() > 1 { t!("Закрыть все окна", "Close all windows", ja: "すべてのウィンドウを閉じる", pt: "Fechar todas as janelas", zh: "关闭所有窗口") } else { t!("Закрыть окно", "Close window", ja: "ウィンドウを閉じる", pt: "Fechar janela", zh: "关闭窗口") }).hint("Alt+F4").sep(), A::Close));
        if tasks.len() == wins.len() && tasks.iter().all(|t| t.can_end()) {
            items.push((fly::MItem::new(t!("Завершить процесс", "End process", ja: "プロセスを終了", pt: "Finalizar processo", zh: "结束进程")).danger(), A::Kill));
        }
    }
    let acts: Vec<A> = items.iter().map(|x| x.1).collect();
    let items = items.into_iter().map(|x| x.0).collect();
    let first_pid = tasks.first().filter(|t| Some(&t.hwnd) == wins.first()).map_or(0, |t| t.pid);
    fly::menu(tip_cx(&bar_layout(hwnd), h), Some((icon, "", name, sub)), items, move |i| {
        match acts.get(i).copied() {
            Some(A::Win(w)) => {
                if tasks.iter().any(|t| t.hwnd == w && t.current()) { app_click::raise(w); }
            }
            Some(A::Open) => open(&wide(&launch)),
            Some(A::Pin) => {
                // by path, not by the index seen when the menu opened: PINS may have changed meanwhile
                match PINS.with_borrow(|p| p.iter().position(|x| !lnk.is_empty() && wstr_of(&x.lnk) == lnk)) {
                    Some(p) => unpin(p),
                    None if lnk.is_empty() => pin_exe(&exe, &proc_args(first_pid)),
                    None => {}
                }
                refresh_buttons(); // the buttons hold indices into PINS: a stale one would index past the end on the next paint
            }
            Some(a @ (A::Left | A::Right)) => {
                // by path again; the new order is saved and load_pins takes it
                if let Some(p) = PINS.with_borrow(|p| p.iter().position(|x| wstr_of(&x.lnk) == lnk)) {
                    let to = if matches!(a, A::Left) { p.wrapping_sub(1) } else { p + 1 };
                    if PINS.with_borrow_mut(|v| (to < v.len()).then(|| v.swap(p, to))).is_some() {
                        let pins: Vec<DragButton> = PINS.with_borrow(|v| v.iter().map(|p| DragButton::Pin(p.lnk.clone())).collect());
                        BUTTON_ORDER.with_borrow_mut(|order| {
                            let mut pins = pins.into_iter();
                            for entry in order.iter_mut() { if matches!(entry, DragButton::Pin(_)) { if let Some(pin) = pins.next() { *entry = pin; } } }
                        });
                        save_pin_order();
                        refresh_buttons();
                    }
                }
            }
            Some(A::Monitor) => tasks.iter().filter(|t| t.current()).for_each(|t| next_monitor(t.hwnd)),
            Some(A::Close) => tasks.iter().filter(|t| t.current()).for_each(|t| close_window(t.hwnd)),
            Some(A::Kill) => {
                let mut pids: Vec<u32> = tasks.iter().filter(|t| t.can_end()).map(|t| t.pid).collect();
                pids.sort_unstable();
                pids.dedup(); // several windows of one app: one kill (and at most one UAC prompt), not one per window
                for pid in pids {
                    let p = OpenProcess(1, 0, pid); // PROCESS_TERMINATE; works on elevated apps when the bar itself runs elevated
                    let valid = || tasks.iter().any(|t| t.pid == pid && t.can_end());
                    if valid() && (p.is_null() || TerminateProcess(p, 1) == 0) && valid() {
                        ShellExecuteW(null_mut(), wide("runas").as_ptr(), wide("taskkill.exe").as_ptr(), wide(&format!("/F /PID {pid}")).as_ptr(), null(), SW_HIDE);
                    }
                    if !p.is_null() {
                        CloseHandle(p);
                    }
                }
            }
            None => {}
        }
        InvalidateRect(BAR.load(Relaxed) as HWND, null(), 0);
    });
}

/// Where a window goes on monitor `to`: the same place as on `from`, pulled in if it would hang over the edge.
fn same_spot(r: RECT, from: [i32; 4], to: [i32; 4]) -> (i32, i32) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let at = |off: i32, len: i32, lo: i32, hi: i32| (lo + off).min(hi - len).max(lo);
    (at(r.left - from[0], w, to[0], to[2]), at(r.top - from[1], h, to[1], to[3]))
}

/// Every monitor (l, t, r, b), left to right.
unsafe fn monitors() -> Vec<[i32; 4]> {
    let mut v = second::others();
    v.push([0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)]);
    v.sort_unstable();
    v
}

/// The same spot, as a share of the monitor, on the monitor after the one holding (x, y). None with a single monitor.
fn next_spot((x, y): (i32, i32), mons: &[[i32; 4]]) -> Option<(i32, i32)> {
    let i = mons.iter().position(|m| x >= m[0] && x < m[2] && y >= m[1] && y < m[3])?;
    let (a, b) = (mons[i], *mons.get((i + 1) % mons.len()).filter(|_| mons.len() > 1)?);
    let part = |v: i32, a0: i32, a1: i32, b0: i32, b1: i32| b0 + ((v - a0) as i64 * (b1 - b0) as i64 / (a1 - a0).max(1) as i64) as i32;
    Some((part(x, a[0], a[2], b[0], b[2]), part(y, a[1], a[3], b[1], b[3])))
}

thread_local! { static DRAG_HOOK: Cell<HHOOK> = const { Cell::new(null_mut()) }; }

/// Only while a window is being dragged (#314): a middle click carries the pointer, and the window with it, to the next monitor.
unsafe extern "system" fn drag_hook(n: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if n >= 0 && (w == WM_MBUTTONDOWN as usize || w == WM_MBUTTONUP as usize) {
        let p = (*(l as *const MSLLHOOKSTRUCT)).pt;
        if let Some((x, y)) = next_spot((p.x, p.y), &monitors()) {
            if w == WM_MBUTTONDOWN as usize {
                SetCursorPos(x, y);
            }
            return 1; // the window under the pointer never sees the click
        }
    }
    CallNextHookEx(null_mut(), n, w, l)
}

unsafe fn drag_watch(on: bool) {
    let old = DRAG_HOOK.replace(null_mut());
    if !old.is_null() {
        UnhookWindowsHookEx(old);
    }
    if on && GetSystemMetrics(SM_CMONITORS) > 1 {
        DRAG_HOOK.set(SetWindowsHookExW(WH_MOUSE_LL, Some(drag_hook), GetModuleHandleW(null()), 0));
    }
}

/// Moves a window to the next monitor, left to right and round again (#314); a maximized one stays maximized.
unsafe fn next_monitor(w: HWND) {
    let mons = monitors();
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut mi);
    let i = mons.iter().position(|m| (m[0], m[1]) == (mi.rcMonitor.left, mi.rcMonitor.top)).unwrap_or(0);
    let (from, to) = (mons[i], mons[(i + 1) % mons.len()]);
    let (zoomed, iconic) = (IsZoomed(w) != 0, IsIconic(w) != 0);
    if zoomed || iconic {
        ShowWindow(w, SW_RESTORE);
    }
    let zoomed = zoomed || IsZoomed(w) != 0; // minimized while maximized
    if iconic && zoomed {
        ShowWindow(w, SW_RESTORE);
    }
    let mut r: RECT = zeroed();
    GetWindowRect(w, &mut r);
    let (x, y) = same_spot(r, from, to);
    SetWindowPos(w, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    if zoomed {
        ShowWindow(w, SW_MAXIMIZE);
    }
    bring(w);
}

fn pin_dir() -> PathBuf {
    appdata_file(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar")
}

unsafe fn unpin(i: usize) {
    let Some(p) = PINS.with_borrow_mut(|p| (i < p.len()).then(|| p.remove(i))) else { return };
    let n = p.lnk.iter().position(|&c| c == 0).unwrap_or(p.lnk.len());
    // remembered, or the next start would bring it back from the Windows taskbar's list
    let key = pin_key(&p.lnk);
    if !key.0.is_empty() {
        let mut t = std::fs::read_to_string(unpinned_file()).unwrap_or_default();
        t.push_str(&key_line(&key));
        t.push('\n');
        let _ = std::fs::create_dir_all(appdata_file("topbar-taskband"));
        let _ = std::fs::write(unpinned_file(), t);
    }
    let _ = std::fs::remove_file(String::from_utf16_lossy(&p.lnk[..n]));
    evict_icon_cache(p.icon);
    DestroyIcon(p.icon);
}

/// Arguments of a shortcut ("" if none).
unsafe fn lnk_args(lnk: &[u16]) -> String {
    (|| -> Option<String> {
        let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        sl.cast::<IPersistFile>().ok()?.Load(PCWSTR(lnk.as_ptr()), STGM(0)).ok()?;
        let mut b = [0u16; 2048];
        sl.GetArguments(&mut b).ok()?;
        Some(wstr_of(&b))
    })()
    .unwrap_or_default()
}

/// What a running process was started with, minus the exe (e.g. `--profile-directory="Profile 2"`).
fn proc_args(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    // the PEB first (microseconds); WMI only for a process that cannot be opened for reading
    let cl = winrust_common::proc::cmdline(pid).or_else(|| wmi::string(r"root\cimv2", &format!("SELECT CommandLine FROM Win32_Process WHERE ProcessId={pid}"), "CommandLine"));
    let cl = cl.map(|c| c.trim().to_string()).unwrap_or_default();
    let rest = match cl.strip_prefix('"') {
        Some(r) => r.split_once('"').map_or("", |x| x.1),
        None => cl.split_once(' ').map_or("", |x| x.1),
    };
    rest.trim().to_string()
}

/// Pins an app: a shortcut to its exe (with `args`) in the folder where Windows keeps taskbar pins.
/// A dropped .lnk is copied as it is, so its arguments (browser profile) and icon stay. Already pinned (same target and
/// arguments) = nothing.
unsafe fn pin_exe(path: &str, args: &str) {
    let is_lnk = path.to_lowercase().ends_with(".lnk");
    // targets are compared with exe_of(), which is lower-case
    let exe = if is_lnk { lnk_target(&wide(path)) } else { path.to_lowercase() };
    let args = if is_lnk { lnk_args(&wide(path)) } else { args.to_string() };
    let exe = exe.as_str();
    if exe.is_empty() || PINS.with_borrow(|p| p.iter().any(|p| p.target == exe && p.args == args)) {
        return;
    }
    let stem = std::path::Path::new(if is_lnk { path } else { exe }).file_stem().unwrap_or_default().to_string_lossy().to_string();
    let name: String = stem.chars().enumerate().map(|(i, c)| if i == 0 { c.to_ascii_uppercase() } else { c }).collect();
    let _ = std::fs::create_dir_all(pin_dir());
    // a free name: two pins of one exe with different arguments (two browser profiles) must not overwrite each other
    let Some(file) = (1..).map(|n| pin_dir().join(if n == 1 { format!("{name}.lnk") } else { format!("{name} ({n}).lnk") })).find(|p| !p.exists()) else { return };
    let lnk = wide(&file.to_string_lossy());
    let ok = if is_lnk && std::fs::copy(path, &file).is_ok() {
        Some(())
    } else {
        (|| -> Option<()> {
            let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            sl.SetPath(PCWSTR(wide(exe).as_ptr())).ok()?;
            if !args.is_empty() {
                sl.SetArguments(PCWSTR(wide(&args).as_ptr())).ok()?;
            }
            sl.cast::<IPersistFile>().ok()?.Save(PCWSTR(lnk.as_ptr()), true).ok()
        })()
    };
    if ok.is_some() {
        // pinned again: no longer on the unpinned list
        let line = key_line(&(exe.to_string(), args.to_lowercase()));
        if let Ok(t) = std::fs::read_to_string(unpinned_file()) {
            let _ = std::fs::write(unpinned_file(), t.lines().filter(|l| *l != line).map(|l| format!("{l}\n")).collect::<String>());
        }
        let icon = lnk_icon(&lnk, exe);
        PINS.with_borrow_mut(|p| p.push(Pin { lnk, target: exe.to_string(), args, aumid: String::new(), icon }));
    }
}

/// Pin files dropped anywhere on the Dock.
unsafe fn on_drop(hwnd: HWND, hd: HDROP) {
    let mut pt: POINT = zeroed();
    DragQueryPoint(hd, &mut pt);
    let n = DragQueryFileW(hd, u32::MAX, null_mut(), 0);
    let files: Vec<String> = (0..n)
        .map(|i| {
            let len = DragQueryFileW(hd, i, null_mut(), 0) as usize;
            let mut b = vec![0u16; len + 1];
            DragQueryFileW(hd, i, b.as_mut_ptr(), b.len() as u32);
            String::from_utf16_lossy(&b[..len])
        })
        .collect();
    DragFinish(hd);
    let h = hit(hwnd, pt.x, pt.y);
    press(if h == NONE { 0 } else { h });
    files.iter().for_each(|f| pin_exe(f, ""));
    refresh_buttons();
    InvalidateRect(hwnd, null(), 0);
}

/// The junk remover (purge, installed on request): lists what it would delete and asks for YES in its own elevated console.
pub(crate) fn purge_installed() -> bool {
    std::env::var_os("ProgramFiles").is_some_and(|pf| PathBuf::from(pf).join(r"purge\purge.exe").is_file())
}

unsafe fn open_purge() {
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        let exe = PathBuf::from(pf).join(r"purge\purge.exe");
        ShellExecuteW(null_mut(), wide("runas").as_ptr(), wide(&exe.to_string_lossy()).as_ptr(), wide("--ask").as_ptr(), null(), SW_SHOWNORMAL);
    }
}

unsafe fn open_cleaner() {
    let Some(pf) = std::env::var_os("ProgramFiles") else { return };
    let exe = PathBuf::from(pf).join(r"rtaskmgr\rs-du.exe");
    if exe.is_file() {
        ShellExecuteW(null_mut(), wide("runas").as_ptr(), wide(&exe.to_string_lossy()).as_ptr(), wide("C: --clean --ask").as_ptr(), null(), SW_SHOWNORMAL);
    }
}

/// Right click on Start: the Win+X menu (Explorer's own is gone with the bar).
unsafe fn start_menu() {
    let bar = BAR.load(Relaxed) as HWND;
    // (label in ru/en/ja/pt/zh, target); "!" targets are actions of ours, the rest goes through `open`
    let tools: [(&str, &str, &str, &str, &str, &str); 16] = [
        ("Центр мобильности", "Mobility Center", "モビリティ センター", "Central de Mobilidade", "移动中心", "mblctr.exe"),
        ("Приложения и возможности", "Apps and Features", "アプリと機能", "Aplicativos e Recursos", "应用和功能", "ms-settings:appsfeatures"),
        ("Электропитание", "Power Options", "電源オプション", "Opções de Energia", "电源选项", "powercfg.cpl"),
        ("Просмотр событий", "Event Viewer", "イベント ビューアー", "Visualizador de Eventos", "事件查看器", "eventvwr.msc"),
        ("Система", "System", "システム", "Sistema", "系统", "ms-settings:about"),
        ("Диспетчер устройств", "Device Manager", "デバイス マネージャー", "Gerenciador de Dispositivos", "设备管理器", "devmgmt.msc"),
        ("Сетевые подключения", "Network Connections", "ネットワーク接続", "Conexões de Rede", "网络连接", "ms-settings:network"),
        ("Управление дисками", "Disk Management", "ディスクの管理", "Gerenciamento de Disco", "磁盘管理", "diskmgmt.msc"),
        ("Управление компьютером", "Computer Management", "コンピューターの管理", "Gerenciamento do Computador", "计算机管理", "compmgmt.msc"),
        ("Терминал", "Terminal", "ターミナル", "Terminal", "终端", "!term"),
        ("Диспетчер задач", "Task Manager", "タスク マネージャー", "Gerenciador de Tarefas", "任务管理器", "taskmgr.exe"),
        ("Параметры", "Settings", "設定", "Configurações", "设置", "ms-settings:"),
        ("Проводник", "File Explorer", "エクスプローラー", "Explorador de Arquivos", "文件资源管理器", "shell:MyComputerFolder"),
        ("Выполнить", "Run", "ファイル名を指定して実行", "Executar", "运行", "!run"),
        ("Рабочий стол", "Desktop", "デスクトップ", "Área de Trabalho", "桌面", "!desktop"),
        ("Представление задач", "Task View", "タスク ビュー", "Visão de Tarefas", "任务视图", "!taskview"),
    ];
    let power = [("Блокировка", "Lock", "ロック", "Bloquear", "锁定", "!lock"), ("Сон", "Sleep", "スリープ", "Suspender", "睡眠", "!sleep"), ("Гибернация", "Hibernate", "休止状態", "Hibernar", "休眠", "!hibernate"), ("Перезагрузка", "Restart", "再起動", "Reiniciar", "重启", "!restart"), ("Завершение работы", "Shut down", "シャットダウン", "Desligar", "关机", "!shutdown")];
    let mut items = Vec::new();
    let mut targets = Vec::new();
    for (i, (ru, en, ja, pt, zh, to)) in tools.iter().chain(power.iter()).enumerate() {
        let it = fly::MItem::new(t!(*ru, *en, ja: *ja, pt: *pt, zh: *zh));
        items.push(if i == tools.len() { it.sep() } else { it });
        targets.push(*to);
    }
    let head = (null_mut(), "\u{E700}", t!("Пуск", "Start", ja: "開始", pt: "Iniciar", zh: "启动").to_string(), String::new());
    fly::menu(tip_cx(&bar_layout(bar), 0), Some(head), items, move |i| {
        let Some(&to) = targets.get(i) else { return };
        let quiet = |c: &mut Command| { let _ = c.creation_flags(NO_WINDOW).spawn(); };
        match to {
            "!term" => {
                let wt = std::env::var_os("LOCALAPPDATA").map(|b| PathBuf::from(b).join(r"Microsoft\WindowsApps\wt.exe")).filter(|p| p.is_file());
                open(&wide(if wt.is_some() { "wt.exe" } else { "powershell.exe" }));
            }
            "!run" => run_box(),
            "!desktop" => if LEGACY_TASKBAR { winrust_common::desktop::toggle() } else { show_desktop::manual() },
            "!taskview" => keys(&[VK_LWIN, VK_TAB]), // virtual desktops (#83)
            "!lock" => quiet(Command::new("rundll32.exe").args(["user32.dll,LockWorkStation"])),
            "!sleep" => fly::sleep_now(),
            "!hibernate" => quiet(Command::new("shutdown").arg("/h")),
            "!restart" => quiet(Command::new("shutdown").args(["/r", "/t", "0"])),
            "!shutdown" => quiet(Command::new("shutdown").args(["/s", "/t", "0"])),
            _ => open(&wide(to)),
        }
    });
    // Windows' own letters (#321): Win+X, U, U shuts down
    fly::menu_keys(&["f", "o", "v", "y", "m", "w", "k", "g", "i", "t", "n", "e", "r", "d", "", "", "us", "ur", "uu"]);
}

/// Puts the open, not minimized windows side by side in the work area.
/// A window dropped with the pointer on the screen edge snaps (Windows 11 style): left / right edge = that half of the monitor's
/// work area, top edge = maximized. Only resizable windows; without Explorer nothing else does this.
unsafe extern "system" fn snap_proc(_: windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK, ev: u32, w: HWND, id: i32, _: i32, _: u32, _: u32) {
    if id != 0 || w.is_null() {
        return;
    }
    drag_watch(ev == 0x000A);
    if ev == 0x000A {
        // the drag starts: its size, so that the end can tell a move (magnet) from a resize (left alone)
        let r = frame(w);
        DRAG_SIZE.set((r.right - r.left, r.bottom - r.top));
        return;
    }
    if IsWindowVisible(w) == 0 || IsZoomed(w) != 0 {
        return;
    }
    if stick() && !edge_snap(w) {
        let r = frame(w);
        if DRAG_SIZE.get() == (r.right - r.left, r.bottom - r.top) {
            magnet_window(w, r);
        }
        return;
    }
    if GetWindowLongW(w, GWL_STYLE) as u32 & WS_THICKFRAME == 0 {
        return;
    }
    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) == 0 {
        return;
    }
    let (m, a) = (mi.rcMonitor, mi.rcWork);
    let half = (a.right - a.left) / 2;
    if pt.y <= m.top + 1 {
        ShowWindow(w, SW_MAXIMIZE);
    } else if pt.x <= m.left + 1 {
        SetWindowPos(w, null_mut(), a.left, a.top, half, a.bottom - a.top, SWP_NOZORDER | SWP_NOACTIVATE);
    } else if pt.x >= m.right - 2 {
        SetWindowPos(w, null_mut(), a.left + half, a.top, half, a.bottom - a.top, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

// ---------- window magnet (#133): a dragged window that ends near a screen edge or another window's edge sticks to it ----------

thread_local! {
    static DRAG_SIZE: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
}
static STICK: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0xFF); // 0 off, 1 on, 0xFF not read yet

fn stick_file() -> PathBuf {
    appdata_file("topbar-stick.txt")
}

pub(crate) fn stick() -> bool {
    if STICK.load(Relaxed) == 0xFF {
        STICK.store(std::fs::read_to_string(stick_file()).is_ok_and(|s| s.trim() == "1") as u8, Relaxed);
    }
    STICK.load(Relaxed) == 1
}

pub(crate) fn set_stick(on: bool) {
    STICK.store(on as u8, Relaxed);
    let _ = std::fs::write(stick_file(), if on { "1" } else { "0" });
}

/// Would the edge snap above take this drop (the pointer on a screen edge)?
unsafe fn edge_snap(w: HWND) -> bool {
    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut mi) != 0
        && GetWindowLongW(w, GWL_STYLE) as u32 & WS_THICKFRAME != 0
        && (pt.y <= mi.rcMonitor.top + 1 || pt.x <= mi.rcMonitor.left + 1 || pt.x >= mi.rcMonitor.right - 2)
}

/// The window's visible frame (without the invisible resize borders Windows 10/11 add around it).
unsafe fn frame(w: HWND) -> RECT {
    let mut r: RECT = zeroed();
    if DwmGetWindowAttribute(w, 9, &mut r as *mut _ as *mut _, size_of::<RECT>() as u32) != 0 {
        GetWindowRect(w, &mut r); // DWMWA_EXTENDED_FRAME_BOUNDS failed
    }
    r
}

/// How far to move `r` so that its nearest edge within `d` px lands on one of the edges (0 when none is that close).
/// `xs`/`ys`: the vertical / horizontal lines it may stick to.
fn magnet(r: RECT, xs: &[i32], ys: &[i32], d: i32) -> (i32, i32) {
    let best = |a: i32, b: i32, es: &[i32]| es.iter().flat_map(|&e| [e - a, e - b]).filter(|v| v.abs() <= d).min_by_key(|v| v.abs()).unwrap_or(0);
    (best(r.left, r.right, xs), best(r.top, r.bottom, ys))
}

unsafe fn magnet_window(w: HWND, r: RECT) {
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut mi) == 0 {
        return;
    }
    let a = mi.rcWork;
    let (mut xs, mut ys) = (vec![a.left, a.right], vec![a.top, a.bottom]);
    // the other windows' edges: only those beside this one (overlapping along the other axis), so a far window does not pull
    let mut v: Vec<HWND> = Vec::new();
    EnumWindows(Some(collect), &mut v as *mut _ as LPARAM);
    for o in v.into_iter().filter(|&o| o != w && IsIconic(o) == 0 && IsZoomed(o) == 0) {
        let f = frame(o);
        if f.top < r.bottom && f.bottom > r.top {
            xs.extend([f.left, f.right]);
        }
        if f.left < r.right && f.right > r.left {
            ys.extend([f.top, f.bottom]);
        }
    }
    let (dx, dy) = magnet(r, &xs, &ys, sc(14));
    if (dx, dy) != (0, 0) {
        let mut wr: RECT = zeroed();
        GetWindowRect(w, &mut wr);
        SetWindowPos(w, null_mut(), wr.left + dx, wr.top + dy, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// Win+1..9: opens the n-th app button's pin, or brings its window up (a second press on the only window minimizes it,
/// with several windows each press moves on to the next one).
unsafe fn win_num(n: usize) {
    let Some((wins, pin)) = BTNS.with_borrow(|b| b.get(n + 1).map(|b| (b.wins.clone(), b.pin))) else { return };
    if wins.is_empty() {
        if let Some(l) = pin.and_then(|p| PINS.with_borrow(|p2| p2.get(p).map(|x| x.lnk.clone()))) {
            open(&l);
        }
        return;
    }
    let i = wins.iter().position(|&w| w == GetForegroundWindow());
    let w = i.map_or(wins[0], |i| wins[(i + 1) % wins.len()]);
    if wins.len() == 1 && i.is_some() {
        note_minimize(w);
        ShowWindow(w, SW_MINIMIZE);
    } else {
        bring(w);
        let bar = BAR.load(Relaxed) as HWND;
        if !bar.is_null() {
            fs_update(bar);
        }
    }
}

unsafe fn tile_windows() {
    let wins: Vec<HWND> = BTNS.with_borrow(|b| b.iter().flat_map(|b| b.wins.iter().copied()).filter(|&w| IsIconic(w) == 0).collect());
    if wins.is_empty() {
        return;
    }
    let mut wa: RECT = zeroed();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut _, 0);
    for &w in &wins {
        ShowWindow(w, SW_RESTORE); // a maximized window ignores tiling
    }
    TileWindows(null_mut(), MDITILE_VERTICAL, &wa, wins.len() as u32, wins.as_ptr());
}

/// A startup window can disappear during the window-event debounce. Re-find
/// the pin on its original monitor; an old index could now point to another app.
unsafe fn resolve_app_click(index: i32) -> Option<i32> {
    let (pin, mon, stale, empty) = BTNS.with_borrow(|buttons| {
        let b = buttons.get(index as usize)?;
        Some((b.pin, b.mon, b.wins.iter().any(|&w| IsWindow(w) == 0 || IsWindowVisible(w) == 0), b.wins.is_empty()))
    })?;
    let Some(pin) = pin else {
        if !stale { return Some(index); }
        // A group can lose its first window before the queued refresh. Resolve
        // by a surviving member, never by the slot its replacement happened to take.
        let member = BTNS.with_borrow(|b| b[index as usize].wins.iter().copied()
            .find(|&w| IsWindow(w) != 0 && IsWindowVisible(w) != 0))?;
        refresh_buttons();
        return BTNS.with_borrow(|buttons| buttons.iter()
            .position(|b| b.mon == mon && b.wins.contains(&member)).map(|i| i as i32));
    };
    if !stale && !empty {
        return Some(index);
    }
    // An app may publish its window identity after its icon. Only recheck
    // missing IDs on an unmatched app click, not on every background poll.
    if empty && PINS.with_borrow(|p| p.get(pin).is_some_and(|p| !p.aumid.is_empty())) {
        META.with_borrow_mut(|m| m.retain(|_, entry| !entry.2.is_empty()));
    } else if !stale && !WIN_DIRTY.get() {
        return Some(index);
    }
    refresh_buttons();
    BTNS.with_borrow(|buttons| {
        buttons.iter().position(|b| b.pin == Some(pin) && b.mon == mon)
            .map(|i| i as i32)
    })
}

unsafe fn click(h: i32, left: bool, mid: bool) {
    click_from(h, left, mid, GetForegroundWindow());
}

unsafe fn click_from(h: i32, left: bool, mid: bool, pressed_foreground: HWND) {
    app_click::cancel();
    match h {
        SEARCH if left => keys(&[VK_LWIN, VK_S]),
        // virtual desktops (#83). Task View lives in explorer's shell: without it Win+Tab does nothing (#120), so the button
        // opens our window grid instead (the Alt+Tab one: click a card, arrows + Enter, Esc or the button again closes)
        TASKVIEW if left && !find_other("Shell_TrayWnd").is_null() => keys(&[VK_LWIN, VK_TAB]),
        TASKVIEW if left => {
            if IsWindowVisible(SWWND.get()) != 0 {
                SWITCHING.store(false, Relaxed);
                alt_done(true);
            } else {
                SWITCHING.store(true, Relaxed);
                alt_tab(false);
            }
        }
        // left: the language picker; right: straight to the next one (Win+Space is explorer's, gone under rs-shell)
        LANG if left => lang_menu(BAR.load(Relaxed) as HWND),
        LANG => next_lang(BAR.load(Relaxed) as HWND, false),
        WIFI_I => fly::toggle_click(if left { fly::Kind::Quick } else { fly::Kind::Wifi }), // right click: the network list
        VOL_I | BAT_I => fly::toggle_click(fly::Kind::Quick),
        CLOCK if left => fly::toggle_click(fly::Kind::Cal),
        CLOCK => {
            // right click: like Windows 11, a menu with the date and time and notification settings (#126)
            let items = vec![
                fly::MItem::new(t!("Настройка даты и времени", "Adjust date and time", ja: "日付と時刻を調整する", pt: "Ajustar data e hora")),
                fly::MItem::new(t!("Параметры уведомлений", "Notification settings", ja: "通知の設定", pt: "Configurações de notificação")),
            ];
            fly::menu(tip_cx(&bar_layout(BAR.load(Relaxed) as HWND), CLOCK), None, items, |i| {
                if i == 0 {
                    // the classic applet opens at once with or without Explorer; the Settings page needs Explorer started first
                    let _ = Command::new("control.exe").arg("timedate.cpl").creation_flags(NO_WINDOW).spawn();
                } else {
                    open(&wide("ms-settings:notifications"));
                }
            });
        }
        SHOWDESK if LEGACY_TASKBAR && left => winrust_common::desktop::toggle(),
        POW_R | POW_S if left => power_click(h),
        POW_R => restart_menu(tip_cx(&bar_layout(BAR.load(Relaxed) as HWND), POW_R)),
        PERFORMANCE if left => fly::toggle_click(fly::Kind::Performance),
        PERFORMANCE if !mid => monitor::menu_at(tip_cx(&bar_layout(BAR.load(Relaxed) as HWND), PERFORMANCE)),
        KEYB if left => fly::touch_keyboard(),
        GEAR => bar_settings(),
        TAPP..=-900 => {
            let slot = (h - TAPP) as usize;
            if slot == 0 {
                if left {
                    fly_toggle();
                } else if !mid {
                    open(&wide("ms-settings:taskbar"));
                }
            } else if mid {
                if let Some(k) = bar_idx().get(slot - 1).and_then(|&i| TAPPS.with_borrow(|t| t.get(i).map(|x| x.key.clone()))) {
                    toggle_shown(&k); // back into the flyout
                }
            } else {
                let ti = bar_idx().get(slot - 1).and_then(|&i| TAPPS.with_borrow(|t| t.get(i).map(|x| (x.hwnd, x.uid, x.cb, x.ver))));
                if let Some(ti) = ti { tray_click(ti, left); }
            }
        }
        0 if left => toggle_start(),
        0 => start_menu(),
        1.. => {
            let h = if left {
                let Some(index) = resolve_app_click(h) else { click_status::event("stale-button"); return };
                index
            } else { h };
            let (wins, lnk) = BTNS.with_borrow(|b| b.get(h as usize).map(|b| (b.wins.clone(), b.pin.and_then(|p| PINS.with_borrow(|p2| p2.get(p).map(|x| x.lnk.clone()))))).unwrap_or_default());
            match (wins.first(), left) {
                // not running: launch the pinned app (a Store app may have updated since the pins were loaded)
                (None, true) => lnk.iter().for_each(|l| {
                    click_status::event("launch");
                    PINS.with_borrow_mut(|p| p.iter_mut().filter(|x| x.lnk == *l).for_each(|x| x.target = fix_msix_pin(l, &x.target).unwrap_or(std::mem::take(&mut x.target))));
                    open(l)
                }),
                (Some(&w), false) => close_window(w), // right / middle click
                // several windows of one app: pick which one (the same list the right-click menu opens with)
                (Some(_), true) if wins.len() > 1 => {
                    click_status::event("window-picker");
                    let bar = BAR.load(Relaxed) as HWND;
                    if opt(Opt::ClickPreview) == 0 || !thumbs::show_preview(h, tip_cx(&bar_layout(bar), h)) {
                        app_menu(bar, h); // (#358)
                    }
                }
                (Some(&w), true) => {
                    thumbs::hide_preview();
                    // like the Windows taskbar: the active app's button minimizes it, a minimized one restores, any other raises
                    let fg = GetForegroundWindow();
                    if w == pressed_foreground && (fg == w || fg.is_null()) && IsIconic(w) == 0 && IsWindowEnabled(w) != 0 && !app_click::covered(w) {
                        click_status::event("minimize");
                        note_minimize(w);
                        show_app_window(w, SW_MINIMIZE);
                    } else {
                        app_click::raise(w);
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

#[repr(C)]
struct ShellHookInfo {
    hwnd: HWND,
    rc: RECT,
}

/// HSHELL_GETMINRECT: a window is minimizing / restoring and asks where its taskbar button is: the shrink animation
/// flies there instead of to the bottom left corner of the screen.
unsafe fn min_rect(info: *mut ShellHookInfo, bar: HWND) {
    let (w, l) = ((*info).hwnd, bar_layout(bar));
    let exe = exe_of(w);
    let i = BTNS.with_borrow(|b| b.iter().position(|b| b.wins.contains(&w)).or_else(|| b.iter().position(|b| !exe.is_empty() && b.wins.first().is_some_and(|&x| exe_of(x) == exe))));
    let x = match i {
        Some(i) => l.btn_pos(i as i32),
        None => (l.x0 + l.apps.0) / 2, // no button (yet): the middle of the bar
    };
    if vert() {
        let left = bar_x() + sc(4);
        (*info).rc = RECT { left, top: x, right: left + bar_h() - sc(8), bottom: x + l.bw };
        return;
    }
    let (top, x) = (bar_top() + sc(4), x + bar_x_w().0);
    (*info).rc = RECT { left: x, top, right: x + l.bw, bottom: top + bar_h() - sc(8) };
}

/// Screen x of the middle of a bar element, for its tooltip and menus.
unsafe fn tip_cx(l: &Layout, h: i32) -> i32 {
    // along the bar: screen x for a bottom bar, screen y for a side bar
    (if vert() { 0 } else { bar_x_w().0 }) + match h {
        GEAR => l.gear_x + sc(GEAR_X.1 / 2),
        SEARCH | TASKVIEW => l.lead_pos(h).unwrap_or(l.x0) + l.bw / 2,
        CLOCK => (l.clock.0 + l.clock.1) / 2,
        SHOWDESK => l.clock.1 + sc(3),
        PERFORMANCE => (l.perf.0 + l.perf.1) / 2,
        POW_R | POW_S | KEYB => l.power.0 + power_keys().iter().position(|&k| k == h).unwrap_or(0) as i32 * sc(32) + sc(16),
        LANG => l.sys.0 + sc(21),
        WIFI_I => l.sys.0 + sc(58),
        VOL_I => l.sys.0 + sc(90),
        BAT_I => l.sys.0 + sc(130),
        t if (TAPP..TAPP + 100).contains(&t) => l.apps.0 + (t - TAPP) * sc(24) + sc(12),
        i => l.btn_pos(i) + l.bw / 2,
    }
}

unsafe fn bar_layout(hwnd: HWND) -> Layout {
    let mut r: RECT = zeroed();
    GetClientRect(hwnd, &mut r);
    if vert() {
        layout(r.bottom)
    } else {
        let (pl, _, pr, _) = dock_pad();
        layout((r.right - pl - pr).max(1))
    }
}

/// Registers the bar as an appbar with explorer (again after explorer restarts: its list starts empty).
unsafe fn appbar_new(hwnd: HWND) {
    let mut ab: APPBARDATA = zeroed();
    ab.cbSize = size_of::<APPBARDATA>() as u32;
    ab.hWnd = hwnd;
    ab.uCallbackMessage = CALLBACK;
    SHAppBarMessage(ABM_NEW, &mut ab);
    EXP_TRAY.set(tray()[0]);
}

unsafe fn recover_after_display_reset(hwnd: HWND) {
    native_glass::reset();
    let sdc = GetDC(null_mut());
    if !sdc.is_null() {
        SCALE.set(GetDeviceCaps(sdc, LOGPIXELSX as i32) as f32 / 96.0);
        ReleaseDC(null_mut(), sdc);
    }
    GLASS_BG_CACHE.with_borrow_mut(|c| *c = GlassBgCache { key: 0, pixels: Vec::new(), dark_bg: false });
    GLASS_LUMA_EMA.set(-1.0);
    GLASS_DARK_AT.set(0);
    LIVE_READY.with_borrow_mut(|r| *r = None);
    LAST_LIVE_RECT.set((0, 0, 0, 0));
    place(hwnd);
    if !native_taskbar::yielded() && !FULLSCREEN.load(Relaxed) && !DESK_HIDE.load(Relaxed) {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        if pargb_bar() {
            paint_bar_core(hwnd, None);
            ValidateRect(hwnd, null());
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if matches!(msg, WM_SETTINGCHANGE | WM_TIMECHANGE | WM_FONTCHANGE | WM_DPICHANGED) {
        reset_clock_cache();
    }
    if LEGACY_TASKBAR && msg != 0 && msg == SH_MSG.get() {
        if wp == 5 && lp != 0 {
            min_rect(lp as *mut ShellHookInfo, hwnd); // HSHELL_GETMINRECT
            return 1;
        }
        let w = lp as HWND;
        match wp {
            0x8006 => FLASH.with_borrow_mut(|f| if !f.contains(&w) { f.push(w) }), // HSHELL_FLASH
            4 | 0x8004 | 2 => FLASH.with_borrow_mut(|f| f.retain(|&x| x != w)), // activated (HSHELL_WINDOWACTIVATED / RUDEAPPACTIVATED), destroyed
            _ => return 0,
        }
        InvalidateRect(hwnd, null(), 0);
        second::invalidate();
        return 0;
    }
    if msg != 0 && msg == TB_MSG.get() {
        if !LEGACY_TASKBAR {
            overflow::shell_changed();
            if HOST.get().is_null() { place(hwnd); }
            return 0;
        }
        // also our own announce(): act only when explorer's taskbar is a new window (explorer restarted / came back)
        let t = tray()[0];
        if !t.is_null() && t != EXP_TRAY.get() {
            appbar_new(hwnd);
            hide_taskbar();
            place(hwnd);
        }
        return 0;
    }
    if msg != 0 && msg == i18n::style::msg() {
        i18n::style::reload();
        evict_gp_font_cache();
        if ICON_LOAD_PX.get() != icon_load_px() {
            reload_icons();
        }
        if !glass_magnify() {
            MAG_ON.set(false);
            MAG_P.set(0.0);
        }
        place(hwnd);
        bar_anim(hwnd);
        InvalidateRect(hwnd, null(), 0);
        return 0;
    }
    match msg {
        WM_PAINT => paint(hwnd),
        WM_SHOWWINDOW => {
            if wp == 0 {
                native_glass::hide();
            } else if native_glass::active() {
                InvalidateRect(hwnd, null(), 0);
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_ERASEBKGND => return 1,
        WM_TIMER if wp == 2 => {
            KillTimer(hwnd, 2);
            let h = HOT.get();
            if h != NONE && !fly::any_open() && !win_reveal::protect_shell() {
                let cx = tip_cx(&bar_layout(hwnd), h);
                // an app button with windows shows their live previews (#92), anything else its tip
                if !thumbs::show_preview(h, cx) {
                    thumbs::hide_preview();
                    show_tip(tip_text(h), cx);
                }
            }
        }
        WM_TIMER if wp == 6 => { KillTimer(hwnd, 6); hide_tip(hwnd); }
        WM_TIMER if wp == win_reveal::SAMPLE_TIMER => win_reveal::sample(hwnd),
        WM_TIMER if wp == win_reveal::POSITION_TIMER => win_reveal::position(hwnd),
        WM_TIMER if wp == win_reveal::RESTORE_TIMER => win_reveal::restore(hwnd, false),
        WM_TIMER if wp == win_reveal::MENU_TIMER => win_reveal::finish_menu(hwnd),
        WM_TIMER if wp == 3 => fs_update(hwnd),
        WM_TIMER if wp == 7 => {
            KillTimer(hwnd, 7);
            let (tid, before, next) = LANG_TRY.get();
            if GetKeyboardLayout(tid) as usize == before && !EXPLORER_UP.load(Relaxed) {
                // no explorer, so no system switcher to fall back on: ask the app's top-level window as well (some apps
                // only listen there, not on the focused child)
                PostMessageW(app_window(), WM_INPUTLANGCHANGEREQUEST, 0, next as isize);
            } else if GetKeyboardLayout(tid) as usize == before {
                let w = app_window();
                if GetForegroundWindow() != w {
                    force_fg(w); // Win+Space switches the window in front: put the app back there first
                }
                keys(&[VK_LWIN, VK_SPACE]); // the app ignored the request: the system switcher always works (with explorer)
            }
            InvalidateRect(hwnd, null(), 0); // the label shows the new language right away
        }
        WM_TIMER if wp == 4 => {
            InvalidateRect(hwnd, null(), 0);
        }
        WM_TIMER if wp == 5 => bar_step(hwnd),
        ALT_TAB => alt_tab(wp == 1),
        WIN_NUM => win_num(wp),
        WIN_X => start_menu(),
        WIN_V => {
            let (x, w) = bar_x_w();
            hist::show(hwnd, x + w / 2);
        }
        0x031D if LEGACY_TASKBAR => hist::on_update(hwnd), // WM_CLIPBOARDUPDATE
        NEXT_LANG => next_lang(hwnd, wp == 1),
        TILE_WINDOWS if LEGACY_TASKBAR => tile_windows(),
        ALT_UP if wp == 2 => alt_close(),
        ALT_UP => alt_done(wp == 1),
        TOAST => {
            let text = notif::FRESH.lock().unwrap().drain(..).map(|n| format!("{}\n{}", n.app, n.text)).collect::<Vec<_>>().join("\n\n");
            if !text.is_empty() && !fly::any_open() {
                show_tip(text, tip_cx(&bar_layout(hwnd), CLOCK));
                SetTimer(hwnd, 6, 6000, None);
            }
        }
        SNIP if wp == 1 && opt(Opt::PrtScRegion) == 0 => screenshot_notice(hwnd),
        SNIP if wp == 2 => clip_notice(hwnd),
        SNIP => clip::start(),
        VOLKEY => {
            if wp == 3 {
                read_volume();
                let (v, m) = VOL.get();
                volhud::show(v, m);
                fly::invalidate_quick();
                InvalidateRect(hwnd, null(), 0);
            } else {
                if wp == 2 { toggle_mute() } else { add_volume(if wp == 0 { 4 } else { -4 }) }
                KillTimer(hwnd, 2);
                hide_tip(hwnd);
                let (v, m) = VOL.get();
                volhud::show(v, m);
                fly::invalidate_quick();
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_DROPFILES => on_drop(hwnd, wp as HDROP),
        LIVE_BG_MSG => {
            if native_glass::active() {
                return 0;
            }
            if let Some(hub) = LIVE_CAP.get() {
                if let Some(opt_rb) = hub.0.lock().unwrap().ready.take() {
                    LIVE_READY.with_borrow_mut(|slot| *slot = opt_rb);
                    InvalidateRect(hwnd, null(), 0);
                }
            }
        }
        performance::UPDATED => monitor::updated(hwnd),
        WM_TIMER if monitor::is_timer(wp) => monitor::timer(hwnd, wp),
        WM_INPUT => {
            show_desktop::input(hwnd, lp);
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_TIMER if wp == show_desktop::TIMER => show_desktop::check(hwnd),
        WM_TIMER if wp == app_click::TIMER => app_click::check(hwnd),
        WM_TIMER if wp == overflow::REDRAW => overflow::redraw(hwnd),
        WM_TIMER if wp == overflow::TIMER => overflow::tick(hwnd),
        WM_TIMER if wp == 8 => {
            // window events since the last look (win_event): one refresh for the whole burst
            KillTimer(hwnd, 8);
            WIN_DIRTY.set(false);
            hide_taskbar_if_shown();
            refresh_windows();
            repaint_if_changed(hwnd, false);
            if glass() {
                sync_live_capture_state(hwnd, !is_task_view_or_switcher_active());
            }
        }
        WM_TIMER => {
            hide_taskbar_if_shown();
            if work_area_drifted() && (!LEGACY_TASKBAR || may_fix_drift()) { place(hwnd); }
            refresh_status();
            monitor::sync(hwnd);
            if widgets::poll() {
                // a mod's widget text changed (a file date check, once a second); this tick may run on another window
                let bar = BAR.load(Relaxed) as HWND;
                sync_dock_size(bar);
                InvalidateRect(bar, null(), 0);
            }
            if TICK.get() % 5 == 0 {
                let repaired = retry_failed_icons();
                refresh_windows(); // safety net for a window event the hook did not report
                trim_shell_icons();
                if repaired { InvalidateRect(hwnd, null(), 0); second::invalidate(); }
            }
            fs_update(hwnd); // style switches (auto-hide, dock) take effect without a window event
            drag_hover(hwnd);
            keep_in_place(hwnd);
            sync_dock_size(hwnd);
            repaint_if_changed(hwnd, true);
        }
        WM_MOUSEMOVE => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = (lp >> 16) as i16 as i32;
            if update_button_drag(hwnd, x, y) {
                hide_tip(hwnd);
                InvalidateRect(hwnd, null(), 0);
                return 0;
            }
            let h = hit(hwnd, x, y);
            if GetCapture() != hwnd { app_click::hover(hwnd, h); }
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            let mut mag_dirty = false;
            if glass_magnify() && opt(Opt::NoMagnify) == 0 {
                let (pl, pt, _, _) = dock_pad();
                let lx = x - pl;
                let ly = y - pt;
                let l = bar_layout(hwnd);
                let was_on = MAG_ON.get();
                let (left_exp, right_exp) = LAST_WAVE.with_borrow(|w| w.as_ref().map_or((0.0, 0.0), |w| (w.0, w.1)));
                let left_pad = if was_on { sc(10) } else { sc(4) };
                let right_pad = if was_on { 0 } else { sc(6) };
                let min_x = l.x0 - left_exp.round() as i32 - left_pad;
                let max_x = l.apps.0 + right_exp.round() as i32 - right_pad;
                let y_pad_out = if was_on { sc(52) } else { sc(44) };
                let y_pad_in = if was_on { sc(12) } else { sc(8) };
                let in_y = if at_top() { ly >= -y_pad_in && ly <= bar_h() + y_pad_out } else { ly >= -y_pad_out && ly <= bar_h() + y_pad_in };
                let in_strip = in_y && lx >= min_x && lx <= max_x;
                if in_strip {
                    let fx = lx as f32;
                    if !was_on {
                        MAG_ON.set(true);
                        if MAG_P.get() < 0.02 {
                            MAG_X.set(fx);
                        }
                        MAG_TARGET_X.set(fx);
                        mag_dirty = true;
                    } else {
                        let prev_tx = MAG_TARGET_X.get();
                        let next_tx = debounce_mag_target(prev_tx, fx, sc(1) as f32 + 0.5);
                        if (next_tx - prev_tx).abs() > 1e-3 {
                            MAG_TARGET_X.set(next_tx);
                            mag_dirty = true;
                        }
                    }
                } else if MAG_ON.replace(false) {
                    mag_dirty = true;
                }
            } else if MAG_ON.replace(false) {
                mag_dirty = true;
            }
            if HOT.replace(h) != h {
                hide_tip(hwnd);
                if h != NONE {
                    SetTimer(hwnd, 2, 450, None);
                }
                mag_dirty = true;
            }
            if mag_dirty {
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_MOUSELEAVE => {
            app_click::leave(hwnd);
            hide_tip(hwnd);
            HOT.set(-1);
            MAG_ON.set(false);
            InvalidateRect(hwnd, null(), 0);
        }
        WM_MOUSEWHEEL => {
            add_volume(if (wp >> 16) as i16 > 0 { 2 } else { -2 }); // wheel anywhere on the bar = volume
            press(VOL_I); // the speaker flashes so it is clear what the wheel changed
            KillTimer(hwnd, 2);
            hide_tip(hwnd);
            if !fly::any_open() {
                let (v, m) = VOL.get();
                volhud::show(v, m);
            }
            InvalidateRect(hwnd, null(), 0);
        }
        WM_MOUSEACTIVATE => {
            if (lp >> 16) as u16 as u32 == WM_LBUTTONDOWN {
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt) != 0 && ScreenToClient(hwnd, &mut pt) != 0 {
                    return app_click::button_activation(hwnd, hit(hwnd, pt.x, pt.y));
                }
            }
            return MA_NOACTIVATE as isize;
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = (lp >> 16) as i16 as i32;
            let h = hit(hwnd, x, y);
            if msg == WM_LBUTTONDOWN {
                if let Some(button) = button_key(h) {
                    click_status::event("press");
                    BUTTON_DRAG.set(Some(ButtonDrag {
                        button, start_x: x, start_y: y, moved: false, foreground: app_click::begin_press(hwnd, h),
                        task: app_click::pressed_task(h),
                    }));
                    SetCapture(hwnd);
                    hide_tip(hwnd);
                    press(h);
                    InvalidateRect(hwnd, null(), 0);
                    return 0;
                }
            }
            let x = if vert() { (lp >> 16) as i16 as i32 } else { x }; // position along the bar
            hide_tip(hwnd);
            thumbs::hide_preview();
            if h != NONE {
                press(h);
            }
            if msg == WM_RBUTTONDOWN && h >= 1 && win_reveal::defer_menu(hwnd, h) {
                return 0;
            }
            // Passive buttons can skip WM_MOUSEACTIVATE. Hand the actual click
            // to our surface before the flyout captures its backdrop.
            if msg == WM_RBUTTONDOWN && win_reveal::panel_foreground() {
                SetForegroundWindow(hwnd);
            }
            if (h == NONE || h == GEAR) && msg == WM_RBUTTONDOWN {
                let anchor = if h == GEAR {
                    tip_cx(&bar_layout(hwnd), GEAR)
                } else if vert() {
                    x
                } else {
                    (x - dock_pad().0) + bar_x_w().0
                };
                fly::context_menu(anchor); // right click on an empty spot or the settings gear
            } else if h >= 1 && msg == WM_RBUTTONDOWN {
                app_menu(hwnd, h);
            } else {
                click(h, msg == WM_LBUTTONDOWN, msg == WM_MBUTTONDOWN);
            }
            InvalidateRect(hwnd, null(), 0);
        }
        WM_LBUTTONUP => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = (lp >> 16) as i16 as i32;
            let drag = BUTTON_DRAG.take();
            if let Some(drag) = drag {
                ReleaseCapture();
                if drag.moved {
                    click_status::event("reorder");
                    if let Some(to) = drag_target(hwnd, x, y) { reorder_buttons(drag.button, to); }
                    save_button_order();
                } else {
                    // Magnification and window events can move the slot underneath a stationary pointer.
                    let target = hit(hwnd, x, y);
                    let across = if vert() { x - drag.start_x } else { y - drag.start_y };
                    let small = (x - drag.start_x).abs() < sc(6) && (y - drag.start_y).abs() < sc(6);
                    if let Some(w) = drag.task.filter(|_| small).and_then(|task| task.replacement()) {
                        click_status::event("release-replaced");
                        thumbs::hide_preview();
                        app_click::raise(w);
                    } else if across.abs() < bar_h() && button_key(target).as_ref() == Some(&drag.button) {
                        click_status::event("release");
                        click_from(target, true, false, drag.foreground);
                    } else if small {
                        if let Some(original) = pressed_index(&drag.button) {
                            click_status::event("release-rebound");
                            click_from(original, true, false, drag.foreground);
                        } else { click_status::event("button-gone"); }
                    } else { click_status::event("release-outside"); }
                }
                InvalidateRect(hwnd, null(), 0);
            }
            app_click::finish(hwnd);
            if HOT.get() == NONE { app_click::leave(hwnd); } else { app_click::hover(hwnd, HOT.get()); }
        }
        WM_CAPTURECHANGED => {
            if let Some(d) = BUTTON_DRAG.take() {
                click_status::event("capture-lost");
                if d.moved { save_button_order(); }
                app_click::finish(hwnd);
            }
        }
        CALLBACK if LEGACY_TASKBAR => {
            if wp == ABN_FULLSCREENAPP as usize {
                fs_update(hwnd);
            } else if wp == ABN_POSCHANGED as usize && may_fix_drift() {
                place(hwnd);
            }
        }
        WM_DISPLAYCHANGE | 0x031E => recover_after_display_reset(hwnd),
        0x0218 if wp == 7 || wp == 18 => recover_after_display_reset(hwnd),
        WM_SETTINGCHANGE if wp == SPI_SETDESKWALLPAPER as usize => {
            BLUR_WALL.with_borrow_mut(|slot| *slot = None);
            if glass() {
                InvalidateRect(hwnd, null(), 0);
                sync_live_capture_state(hwnd, true);
            }
        }
        WM_SETTINGCHANGE if wp == SPI_SETWORKAREA as usize => {
            if work_area_drifted() && (!LEGACY_TASKBAR || may_fix_drift()) { place(hwnd); }
        }
        WM_SETTINGCHANGE if glass() && dock() => {
            let was_native = native_glass::active();
            native_glass::configure(native_glass::use_compositor());
            if was_native != native_glass::active() {
                sync_live_capture_state(hwnd, true);
                InvalidateRect(hwnd, null(), 0);
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_DESTROY => {
            show_desktop::listen(hwnd, false);
            monitor::shutdown(hwnd);
            RemovePropW(hwnd, wide(DOCK_READY).as_ptr());
            app_click::cancel();
            win_reveal::restore(hwnd, true);
            overflow::finish(hwnd);
            native_taskbar::restore(std::process::id());
            native_glass::reset();
            if let Some(hub) = LIVE_CAP.get() {
                {
                    let mut g = hub.0.lock().unwrap();
                    g.quit = true;
                    g.enabled = false;
                }
                hub.1.notify_all();
            }
            CANVAS_DIB.with_borrow_mut(|c| *c = CanvasDib::empty());
            TEXT_SCRATCH.with_borrow_mut(|s| *s = TextScratch::empty());
            ICON_CACHE.with_borrow_mut(|m| m.clear());
            volhud::destroy();
            thumbs::clear_icon_cache();
            LIVE_READY.with_borrow_mut(|r| *r = None);
            GLASS_BG_CACHE.with_borrow_mut(|c| *c = GlassBgCache { key: 0, pixels: Vec::new(), dark_bg: false });
            if LEGACY_TASKBAR {
                let mut ab: APPBARDATA = zeroed();
                ab.cbSize = size_of::<APPBARDATA>() as u32;
                ab.hWnd = hwnd;
                SHAppBarMessage(ABM_REMOVE, &mut ab);
                set_work_area(RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: GetSystemMetrics(SM_CYSCREEN) }); // ours: give the strip back
                show_taskbar(OLD_STATE.get());
                forget_taskbar_state();
                DestroyWindow(HOST.replace(null_mut()));
                announce(); // icons go back to explorer's tray
            }
            second::release();
            PostQuitMessage(0);
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

fn main() {
    unsafe {
        if native_taskbar::guard_mode() { return; }
        if std::env::args().any(|a| a == "--restore") {
            if !LEGACY_TASKBAR { SetProcessDPIAware(); native_taskbar::restore(0); return; }
            show_taskbar(saved_taskbar_state().unwrap_or(ABS_ALWAYSONTOP as usize));
            forget_taskbar_state();
            set_work_area(RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: GetSystemMetrics(SM_CYSCREEN) }); // a killed bar's reserved strip
            second::restore_work_areas();
            announce(); // a killed bar took its tray icons with it; apps re-register with explorer
            return;
        }
        let argv: Vec<String> = std::env::args().collect();
        if let Some(req) = parse_activate_args(&argv) {
            let ok = activate_packaged_in_process(&req);
            std::process::exit(if ok { 0 } else { 1 });
        }
        if std::env::args().any(|a| a == "--shot") {
            SetProcessDPIAware();
            let (mut tok, mut inp): (usize, GdiplusStartupInput) = (0, zeroed());
            inp.GdiplusVersion = 1;
            GdiplusStartup(&mut tok, &inp, null_mut());
            screenshot();
            return;
        }
        if std::env::args().nth(1).as_deref() == Some("--dump-fly") {
            let kind = std::env::args().nth(2).unwrap_or_else(|| "quick".into());
            let dark = std::env::args().nth(3).as_deref() == Some("dark");
            let out = std::env::args().nth(4).unwrap_or_else(|| "fly.bmp".into());
            SetProcessDPIAware();
            let (mut tok, mut inp): (usize, GdiplusStartupInput) = (0, zeroed());
            inp.GdiplusVersion = 1;
            GdiplusStartup(&mut tok, &inp, null_mut());
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let ok = match kind.as_str() {
                "volhud" => volhud::dump_hud_bmp(if dark { 37 } else { 75 }, false, dark, &out),
                "volhud_mute" => volhud::dump_hud_bmp(0, true, dark, &out),
                _ => fly::dump_fly_bmp(&kind, dark, &out),
            };
            std::process::exit(if ok { 0 } else { 1 });
        }
        // `topbar --preview quick|wifi`: one flyout on its own (no bar, no hooks), to look at a style change; the process is closed by hand
        if let Some(p) = std::env::args().skip_while(|a| a != "--preview").nth(1) {
            SetProcessDPIAware();
            let (mut tok, mut inp): (usize, GdiplusStartupInput) = (0, zeroed());
            inp.GdiplusVersion = 1;
            GdiplusStartup(&mut tok, &inp, null_mut());
            fly::init(GetModuleHandleW(null()));
            fly::PREVIEW.store(true, Relaxed);
            let kind = match p.as_str() {
                "wifi" => fly::Kind::Wifi,
                "performance" => fly::Kind::Performance,
                _ => fly::Kind::Quick,
            };
            fly::toggle(kind);
            let mut msg: MSG = zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            performance::cpu_sensor::on_exit();
            return;
        }
        // Atomic single-instance guard (FindWindow alone raced when two launchers started us at once); the handle lives until exit.
        let m = windows_sys::Win32::System::Threading::CreateMutexW(null(), 0, wide("Local\\topbar-single").as_ptr());
        if m.is_null() || GetLastError() == ERROR_ALREADY_EXISTS || !FindWindowW(wide("topbar").as_ptr(), null()).is_null() {
            return; // already running
        }
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if !LEGACY_TASKBAR { i18n::style::prefer_glass_dock(); }
        if LEGACY_TASKBAR {
            // Without explorer nobody hides minimized windows: they sit as small caption stubs at the bottom left of the screen.
            // ARW_HIDE moves them off screen (this session only: fWinIni 0 does not touch the saved setting).
            let mut mm: MINIMIZEDMETRICS = zeroed();
            mm.cbSize = size_of::<MINIMIZEDMETRICS>() as u32;
            if SystemParametersInfoW(SPI_GETMINIMIZEDMETRICS, mm.cbSize, &mut mm as *mut _ as *mut _, 0) != 0 {
                mm.iArrange |= ARW_HIDE as i32;
                SystemParametersInfoW(SPI_SETMINIMIZEDMETRICS, mm.cbSize, &mut mm as *mut _ as *mut _, 0);
            }
        }
        let (mut gtok, mut gin): (usize, GdiplusStartupInput) = (0, zeroed());
        gin.GdiplusVersion = 1;
        GdiplusStartup(&mut gtok, &gin, null_mut()); // anti-aliased shapes; fill() falls back to GDI if this failed
        TB_MSG.set(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()));
        SH_MSG.set(RegisterWindowMessageW(wide("SHELLHOOK").as_ptr()));
        SetProcessDPIAware();
        let dc = GetDC(null_mut());
        SCALE.set(GetDeviceCaps(dc, LOGPIXELSX as i32) as f32 / 96.0);
        ReleaseDC(null_mut(), dc);
        SHOWN.set(std::fs::read_to_string(appdata_file("topbar-tray.txt")).ok().map(|s| s.lines().map(str::to_string).collect()));
        load_pins();
        fly::init(GetModuleHandleW(null()));
        if LEGACY_TASKBAR {
            thread::spawn(winrust_common::eco::auto_loop); // efficiency mode for background CPU hogs while the Game profile is on
            thread::spawn(winrust_common::mem::auto_loop); // standby purge when memory runs short, switched on from the task manager's Speed page
        }
        let hi = GetModuleHandleW(null());
        let class = wide("topbar");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hi, hCursor: LoadCursorW(null_mut(), IDC_ARROW), lpszClassName: class.as_ptr(), ..zeroed() };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, GetSystemMetrics(SM_CXSCREEN), bar_h(), null_mut(), null_mut(), hi, null());
        if LEGACY_TASKBAR {
            // Our own Shell_TrayWnd (hidden, topmost, so apps find it before explorer's): apps register their tray icons here.
            let tc = wide("Shell_TrayWnd");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(tray_proc), hInstance: hi, lpszClassName: tc.as_ptr(), ..zeroed() });
            HOST.set(CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, tc.as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), hi, null()));
            // The bar may run elevated while apps and explorer do not; UIPI would drop their messages to us (icon data, appbar callbacks).
            ChangeWindowMessageFilterEx(HOST.get(), WM_COPYDATA, MSGFLT_ALLOW, null_mut());
            // ITaskbarList::HrInit reads the task band from this property of the first Shell_TrayWnd, which is ours: without it
            // HrInit failed (E_NOTIMPL) for every app while the bar ran. DeleteTab / AddTab then come here (tray_proc).
            SetPropW(HOST.get(), wide("TaskbandHWND").as_ptr(), HOST.get());
            ChangeWindowMessageFilterEx(HOST.get(), SH_MSG.get(), MSGFLT_ALLOW, null_mut());
            ChangeWindowMessageFilterEx(hwnd, CALLBACK, MSGFLT_ALLOW, null_mut());
        }
        ChangeWindowMessageFilterEx(hwnd, TB_MSG.get(), MSGFLT_ALLOW, null_mut()); // explorer restarted (it runs unelevated)
        // files dragged from a normal-rights app onto the (elevated) bar: Start button = add to Start, elsewhere = pin
        DragAcceptFiles(hwnd, 1);
        for m in [WM_DROPFILES, 0x49 /* WM_COPYGLOBALDATA */, WM_COPYDATA] {
            ChangeWindowMessageFilterEx(hwnd, m, MSGFLT_ALLOW, null_mut());
        }
        let fc = wide("topbar_trayfly");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(fly_proc), hInstance: hi, hCursor: LoadCursorW(null_mut(), IDC_ARROW), lpszClassName: fc.as_ptr(), ..zeroed() });
        TRAYFLY.set(CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED, fc.as_ptr(), null(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), hi, null()));
        let tipc = wide("topbar_tip");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(tip_proc), hInstance: hi, lpszClassName: tipc.as_ptr(), ..zeroed() });
        TIPWND.set(CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, tipc.as_ptr(), null(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), hi, null()));
        volhud::init(hi);
        let swc = wide("topbar_alttab");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(sw_proc), hInstance: hi, lpszClassName: swc.as_ptr(), ..zeroed() });
        SWWND.set(CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, swc.as_ptr(), null(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), hi, null()));
        let pvc = wide("topbar_preview");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(thumbs::pv_proc), hInstance: hi, hCursor: LoadCursorW(null_mut(), IDC_ARROW), lpszClassName: pvc.as_ptr(), ..zeroed() });
        thumbs::PVWND.set(CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, pvc.as_ptr(), null(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), hi, null()));
        if LEGACY_TASKBAR {
            OLD_STATE.set(remember_taskbar_state());
            appbar_new(hwnd);
            // Without explorer nobody is the "taskman" window, so Windows treats minimized windows as loose icons and leaves
            // them as caption stubs on the desktop. Becoming that window (what explorer's taskbar does) makes them hide properly
            // and gets us HSHELL_GETMINRECT. Only when explorer's taskbar is absent: with it running its own registration stays.
            if find_other("Shell_TrayWnd").is_null() {
                if let Some(f) = GetProcAddress(GetModuleHandleW(wide("user32.dll").as_ptr()), b"SetTaskmanWindow\0".as_ptr()) {
                    std::mem::transmute::<_, unsafe extern "system" fn(HWND) -> i32>(f)(hwnd);
                }
            }
            // window events for the shell (minimize target, HSHELL_FLASH): also next to explorer, whose taskbar we hide
            RegisterShellHookWindow(hwnd);
            hide_taskbar();
        }
        place(hwnd);
        refresh();
        BAR.store(hwnd as isize, Relaxed);
        show_desktop::sync();
        sync_dock_size(hwnd);
        if LEGACY_TASKBAR { announce(); }
        monitor::sync(hwnd);
        SetTimer(hwnd, 1, 1000, None); // status poll; windows come from win_event
        if LEGACY_TASKBAR { hist::init(hwnd); }
        bar_anim(hwnd); // the bar slides in (it starts hidden above the screen)
        SetTimer(hwnd, 3, 250, None); // fullscreen watch
        if LEGACY_TASKBAR {
            windows_sys::Win32::UI::Accessibility::SetWinEventHook(0x000A, 0x000B, null_mut(), Some(snap_proc), 0, 0, 0); // EVENT_SYSTEM_MOVESIZESTART..END
        }
        // foreground, minimize start/end, create..hide, name, cloaked/uncloaked (2 = WINEVENT_SKIPOWNPROCESS). Not
        // LOCATIONCHANGE: it fires for every caret and cursor move; a fullscreen switch comes as ABN_FULLSCREENAPP and the 1 s tick
        for (a, b) in [(0x0003, 0x0003), (0x0016, 0x0017), (0x8000, 0x8003), (0x800C, 0x800C), (0x8017, 0x8018)] {
            windows_sys::Win32::UI::Accessibility::SetWinEventHook(a, b, null_mut(), Some(win_event), 0, 0, 2);
        }
        {
            thread::spawn(|| {
                let callback: HOOKPROC = Some(kb_hook);
                // every key waits for this thread: a game using all cores must not delay it (#308)
                windows_sys::Win32::System::Threading::SetThreadPriority(windows_sys::Win32::System::Threading::GetCurrentThread(), 15); // THREAD_PRIORITY_TIME_CRITICAL
                // Standalone Dock only needs input observation during focus verification.
                let (mut hook, refresh_hook) = if LEGACY_TASKBAR {
                    (SetWindowsHookExW(WH_KEYBOARD_LL, callback, GetModuleHandleW(null()), 0),
                     SetTimer(null_mut(), 0, 30_000, None))
                } else { (null_mut(), 0) };
                let mut m: MSG = zeroed();
                click_guard::ready();
                while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
                    if click_guard::dispatch(&m) { continue; }
                    if m.message == WM_TIMER && refresh_hook != 0 && m.wParam == refresh_hook {
                        let new = SetWindowsHookExW(WH_KEYBOARD_LL, callback, GetModuleHandleW(null()), 0);
                        if !new.is_null() {
                            if !hook.is_null() {
                                UnhookWindowsHookEx(hook);
                            }
                            hook = new;
                        }
                    }
                }
            });
        }
        // Visibility cannot identify a running build, especially during fullscreen or Start.
        SetPropW(hwnd, wide(DOCK_READY).as_ptr(), std::process::id() as usize as _);
        let mut m: MSG = zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        performance::cpu_sensor::on_exit();
    }
}

#[cfg(test)]
mod pin_match_tests {
    use super::{Pin, pin_of_other_exe, window_pin};

    #[test]
    fn a_web_app_id_beats_the_browsers_generic_exe_match() {
        let pin = |exe: &str, id: &str| Pin {
            lnk: vec![], target: exe.into(), args: String::new(), aumid: id.into(), icon: std::ptr::null_mut(),
        };
        let pins = [pin("chrome.exe", ""), pin("chrome_proxy.exe", "web.gemini"), pin("chrome.exe", "profile.work")];
        assert_eq!(window_pin(&pins, "chrome.exe", "web.gemini"), Some(1));
        assert_eq!(window_pin(&pins, "chrome.exe", "profile.work"), Some(2));
        assert_eq!(window_pin(&pins, "chrome.exe", ""), Some(0));
        assert_eq!(window_pin(&pins, "chrome.exe", "other"), Some(0));
        assert_eq!(window_pin(&pins[1..], "chrome.exe", "other"), None);
    }

    #[test]
    fn windows_find_their_pin_across_exes() {
        let up = r"c:\users\a\appdata\local\discord\update.exe";
        let app = r"c:\users\a\appdata\local\discord\app-1.0.9002\discord.exe";
        assert!(pin_of_other_exe(up, "--processStart Discord.exe", "", app, ""));
        assert!(pin_of_other_exe(up, "--processStart=\"Discord.exe\"", "", app, ""));
        assert!(pin_of_other_exe(r"c:\users\a\appdata\local\discord\app-1.0.9001\discord.exe", "", "", app, ""));
        assert!(pin_of_other_exe(r"c:\x\launcher.exe", "", "com.app", app, "com.app"));
        assert!(!pin_of_other_exe(up, "--processStart Slack.exe", "", app, ""));
        assert!(!pin_of_other_exe(r"c:\x\launcher.exe", "", "", app, ""));
        assert!(!pin_of_other_exe("", "", "", app, ""));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dock_respects_native_taskbar_on_all_edges() {
        assert_eq!(super::edge_coord(48, 1080, 60, 8, true), 56);
        assert_eq!(super::edge_coord(0, 1032, 60, 8, false), 964);
        assert_eq!(super::edge_coord(80, 1920, 60, 0, true), 80);
        assert_eq!(super::edge_coord(0, 1840, 60, 0, false), 1780);
    }

    #[test]
    fn dock_width_adapts_to_content_and_clamps_to_screen() {
        // Few items stay compact instead of stretching with big empty wings.
        assert_eq!(super::dock_ideal_width(58, 180, 220, 16, 320, 1896), 474);
        // Ultra-wide screen does not add artificial emptiness around moderate icons.
        assert_eq!(super::dock_ideal_width(58, 560, 280, 16, 320, 3816), 914);
        // Many windows clamp cleanly inside monitor bounds.
        assert_eq!(super::dock_ideal_width(58, 2200, 300, 16, 320, 1896), 1896);
    }

    #[test]
    fn button_width_uses_actual_available_space() {
        // Dock width with ~650 px left between gear and tray: 13 buttons still get full-sized slots.
        assert_eq!(super::button_width(650, 13, 4, 16, 44), 44);
        assert_eq!(super::button_width(500, 13, 4, 16, 44), 34);
        assert_eq!(super::button_width(120, 13, 4, 16, 44), 16);
    }

    #[test]
    fn reserved_strip_includes_dock_unless_autohide() {
        assert_eq!(super::reserved_strip(false, 40, 0), 40);
        assert_eq!(super::reserved_strip(false, 40, 8), 48);
        assert_eq!(super::reserved_strip(true, 40, 8), 0);
    }

    #[test]
    fn dock_never_autohides_when_autohide_disabled() {
        use super::i18n::style::AutoHide;
        assert!(!super::should_desk_hide(AutoHide::Off, true, false, 10_000, 2_000));
        assert!(!super::should_desk_hide(AutoHide::Always, false, false, 1_999, 2_000));
        assert!(super::should_desk_hide(AutoHide::Always, false, false, 2_000, 2_000));
        assert!(!super::should_desk_hide(AutoHide::Always, false, true, 10_000, 2_000));
        assert!(!super::should_desk_hide(AutoHide::Smart, false, false, 10_000, 2_000));
        assert!(!super::should_desk_hide(AutoHide::Smart, true, false, 1_999, 2_000));
        assert!(super::should_desk_hide(AutoHide::Smart, true, false, 2_000, 2_000));
    }

    #[test]
    fn work_area_fights_end() {
        let mut g = (0, 0);
        let ok: Vec<bool> = (0..5).map(|i| { let (n, ok) = super::drift_gate(g, 1000 + i); g = n; ok }).collect();
        assert_eq!(ok, [true, true, true, false, false]);
        assert!(super::drift_gate(g, 70_000).1);
    }

    #[test]
    fn magnet_picks_the_nearest_edge_within_reach() {
        let r = windows_sys::Win32::Foundation::RECT { left: 105, top: 50, right: 505, bottom: 350 };
        assert_eq!(super::magnet(r, &[100, 900], &[0, 1000], 14), (-5, 0)); // left edge to 100
        assert_eq!(super::magnet(r, &[512, 100], &[], 14), (-5, 0)); // 105->100 (5) beats 505->512 (7)
        assert_eq!(super::magnet(r, &[515], &[340], 14), (10, -10)); // right edge to 515, bottom to 340
        assert_eq!(super::magnet(r, &[130, 0], &[80], 14), (0, 0)); // nothing close enough
    }

    #[test]
    fn a_far_off_appbar_edge_goes_back_to_the_screen_edge() {
        assert_eq!(super::sane_edge(48, 1080), 48); // another bar below ours: stack above it
        assert_eq!(super::sane_edge(540, 1080), 0); // half the screen (#106)
        assert_eq!(super::sane_edge(-20, 1080), 0);
    }

    #[test]
    fn task_view_classes_and_meta_ttl_match_expectations() {
        assert!(super::is_shell_switcher_class("MultitaskingViewFrame"));
        assert!(super::is_shell_switcher_class("XamlExplorerHostIslandWindow"));
        assert!(super::is_shell_switcher_class("topbar_alttab"));
        assert!(!super::is_shell_switcher_class("Chrome_WidgetWin_1"));
        assert_eq!(super::meta_ttl_ms(true, true), 60_000);
        assert_eq!(super::meta_ttl_ms(true, false), 4_000);
        assert_eq!(super::meta_ttl_ms(false, false), 4_000);
        assert_eq!(super::meta_ttl_ms(false, true), 60_000);
    }

    #[test]
    #[ignore = "manual GDI timing comparison on an interactive Windows desktop"]
    fn clock_width_timing() {
        use super::*;
        let run = |cold: bool| {
            let start = std::time::Instant::now();
            for _ in 0..5000 {
                if cold { CLOCK_WIDTH.set(None); }
                std::hint::black_box(clock_w());
            }
            start.elapsed()
        };
        clock_w();
        eprintln!("5000 widths: forced remeasure {:?}, cached {:?}", run(true), run(false));
        assert!(CLOCK_WIDTH.get().is_some());
    }

    #[test]
    fn clock_text_reuses_one_minute_and_refreshes_after_settings_changes() {
        use super::*;
        unsafe {
            let mut t: SYSTEMTIME = zeroed();
            GetLocalTime(&mut t);
            t.wHour = 23;
            t.wMinute = 59;
            let first = clock_text_at(&t);
            assert_eq!(*first, format_clock(0x0400, &t));
            t.wSecond = (t.wSecond + 1) % 60;
            assert!(ClockText::ptr_eq(&first, &clock_text_at(&t)));
            t.wMinute = 58;
            let other = clock_text_at(&t);
            assert!(!ClockText::ptr_eq(&first, &other));
            t.wDay = if t.wDay == 1 { 2 } else { 1 };
            let day = clock_text_at(&t);
            assert!(!ClockText::ptr_eq(&other, &day));
            assert_eq!(*day, format_clock(0x0400, &t));
            reset_clock_cache();
            assert!(!ClockText::ptr_eq(&day, &clock_text_at(&t)));
        }
    }

    #[test]
    fn power_setting_refreshes_in_isolated_profile() {
        use super::*;
        const CHILD: &str = "WINRUST_POWER_TEST_PROFILE";
        if let Some(profile) = std::env::var_os(CHILD) {
            let marker = power_off_marker();
            assert_eq!(marker.parent(), Some(std::path::Path::new(&profile)));
            assert!(!marker.exists());
            assert!(power_shown());
            set_power_shown(false);
            assert!(!power_shown() && marker.exists());
            set_power_shown(true);
            assert!(power_shown() && !marker.exists());
            std::fs::write(&marker, "1").unwrap();
            assert!(power_shown());
            refresh_power_setting();
            assert!(!power_shown());
            std::fs::remove_file(marker).unwrap();
            refresh_power_setting();
            assert!(power_shown());
            return;
        }
        let profile = std::env::temp_dir().join(format!("winrust-power-test-{}", std::process::id()));
        std::fs::create_dir(&profile).unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::power_setting_refreshes_in_isolated_profile"])
            .env(CHILD, &profile).env("APPDATA", &profile)
            .creation_flags(NO_WINDOW).output().unwrap();
        let report = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && report.contains("1 passed"), "{report}");
        std::fs::remove_dir(profile).unwrap();
    }

    #[test]
    #[ignore = "read-only timing comparison using local Windows settings"]
    fn status_lookup_timing() {
        use super::*;
        let measure = |cold| {
            let start = std::time::Instant::now();
            for _ in 0..5000 {
                let power = if cold { !power_off_marker().exists() } else { power_shown() };
                std::hint::black_box(power);
                unsafe {
                    if cold { std::hint::black_box(clock_texts_of(0x0400)); }
                    else { std::hint::black_box(clock_texts()); }
                }
            }
            start.elapsed()
        };
        refresh_power_setting();
        assert_eq!(power_shown(), !power_off_marker().exists());
        eprintln!("5000 status lookups: uncached {:?}, cached {:?}", measure(true), measure(false));
    }

    #[test]
    fn clock_width_cache_tracks_date_minute_and_font() {
        use super::*;
        unsafe {
            let mut t: SYSTEMTIME = zeroed();
            GetLocalTime(&mut t);
            let minute = clock_minute(&t);
            t.wSecond = (t.wSecond + 1) % 60;
            assert_eq!(minute, clock_minute(&t));
            t.wMinute = (t.wMinute + 1) % 60;
            assert_ne!(minute, clock_minute(&t));
            t.wMinute = minute[4];
            t.wDay = t.wDay % 28 + 1;
            assert_ne!(minute, clock_minute(&t));
            let old = SCALE.replace(1.0);
            let w = clock_w();
            assert_eq!(w, clock_w());
            SCALE.set(2.0);
            assert!(clock_w() > w);
            SCALE.set(old);
            CLOCK_WIDTH.set(None);
        }
    }

    /// The clock cell is measured from the time and the date in the bar's own fonts, so the air around the block is the
    /// same in every language, and the date of a locale still fits (no ellipsis, no clipped slash).
    #[test]
    fn clock_cell_fits_every_locale() {
        use super::*;
        const LOCALES: [(u32, &str); 5] = [(0x0409, "en-US"), (0x0419, "ru-RU"), (0x0411, "ja-JP"), (0x0416, "pt-BR"), (0x0804, "zh-CN")];
        unsafe {
            SCALE.set(2.0); // the 200 % case, the tightest one: everything else scales with it
            let [_, f_date, _, f_time] = bar_fonts(); // the fonts the bar paints the clock with
            let dc = CreateCompatibleDC(null_mut());
            for (locale, name) in LOCALES {
                let (tm, dt) = clock_texts_of(locale);
                let (tw, dw) = (text_size(dc, f_time, &tm).0, text_size(dc, f_date, &dt).0);
                let w = clock_cell_w(tw, dw);
                assert!(tw <= w - 2 * sc(CLOCK_PAD), "{name}: the time {tm} does not fit its cell");
                assert!(dw <= w - 2 * sc(CLOCK_PAD), "{name}: the date {dt} does not fit its cell");
                assert!(w >= sc(CLOCK_MIN), "{name}: the cell is narrower than the minimum");
            }
            DeleteDC(dc);
        }
    }

    /// The right group ends where its last icon ends: a wider slot was the hole between the volume icon and the clock
    /// (and a battery panel under a click on empty space).
    #[test]
    fn system_group_is_as_wide_as_it_draws() {
        use super::*;
        BAT.set((-1, false)); // a desktop: no battery in the group
        assert_eq!(sys_w(), SYS_LANG + SYS_WIFI + SYS_VOL + SYS_END);
        BAT.set((80, false));
        assert_eq!(sys_w(), SYS_LANG + SYS_WIFI + SYS_VOL + SYS_BAT + SYS_END);
        BAT.set((-1, false));
    }

    #[test]
    fn borderless_games_count_as_fullscreen() {
        use super::{RECT, covers_monitor};
        let m = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        assert!(covers_monitor(m, m, false, false)); // plain borderless / exclusive fullscreen
        assert!(covers_monitor(m, m, true, false)); // borderless window that kept its caption style
        // Minecraft (SDL_app): caption style, not maximized, sized one pixel past the monitor — still fullscreen
        assert!(covers_monitor(RECT { left: 0, top: 0, right: 1921, bottom: 1080 }, m, true, false));
        assert!(!covers_monitor(RECT { left: -8, top: -8, right: 1928, bottom: 1088 }, m, true, true)); // framed maximized window (#88)
        assert!(!covers_monitor(m, m, true, true)); // a maximized window is never a game
        assert!(!covers_monitor(m, m, false, true)); // maximized with a custom title bar
        assert!(!covers_monitor(RECT { left: -8, top: -8, right: 1928, bottom: 1088 }, m, true, false)); // same, IsZoomed false (#237)
        assert!(!covers_monitor(RECT { left: 0, top: 0, right: 1920, bottom: 1032 }, m, false, false)); // leaves the bar's strip
    }

    #[test]
    fn a_middle_click_goes_round_the_monitors() {
        let m = [[0, 0, 1000, 1000], [1000, 0, 3000, 500]];
        assert_eq!(super::next_spot((500, 500), &m), Some((2000, 250)));
        assert_eq!(super::next_spot((2000, 250), &m), Some((500, 500)));
        assert_eq!(super::next_spot((500, 500), &m[..1]), None);
    }

    #[test]
    fn a_window_keeps_its_place_on_the_next_monitor() {
        let r = |l, t, rr, b| super::RECT { left: l, top: t, right: rr, bottom: b };
        let (a, b) = ([0, 0, 1920, 1080], [1920, 0, 3200, 1024]);
        assert_eq!(super::same_spot(r(100, 50, 900, 650), a, b), (2020, 50));
        assert_eq!(super::same_spot(r(1200, 600, 1900, 1070), a, b), (2500, 554)); // pulled in
        assert_eq!(super::same_spot(r(0, 0, 1920, 1080), a, b), (1920, 0)); // bigger than the monitor: its corner
    }

    #[test]
    fn slots_skip_start_without_leaving_a_gap() {
        use super::{SEARCH, TASKVIEW, slot_key};
        let row = |lead: &[i32]| (0..4).map(|i| slot_key(i, lead, 1)).collect::<Vec<_>>();
        assert_eq!(row(&[SEARCH, TASKVIEW]), [SEARCH, TASKVIEW, 1, 2]);
        assert_eq!(row(&[TASKVIEW]), [TASKVIEW, 1, 2, 3]);
        assert_eq!(row(&[]), [1, 2, 3, 4]);
        assert_eq!(slot_key(0, &[], 0), 0);
        assert_eq!(slot_key(1, &[SEARCH], 0), 0);
        assert_eq!(slot_key(2, &[SEARCH], 0), 1);
    }

    #[test]
    fn pinned_and_running_items_can_be_reordered_together() {
        use super::DragButton::{Pin, Window};
        let mut items = vec![Pin(vec![1]), Window(42), Pin(vec![2])];
        assert!(super::move_item(&mut items, 0, 1));
        assert!(matches!(items.as_slice(), [Window(42), Pin(_), Pin(_)]));
        assert!(super::move_item(&mut items, 2, 0));
        assert!(matches!(items.as_slice(), [Pin(_), Window(42), Pin(_)]));
    }
    #[test]
    fn a_click_that_drifts_inside_chatgpt_is_not_a_reorder() {
        use super::reorder_intent;
        for vertical in [false, true] {
            let (along, across) = if vertical { (0, 10) } else { (10, 0) };
            assert!(!reorder_intent(across, along, vertical, 6, true));
            assert!(!reorder_intent(along, across, vertical, 6, false));
            assert!(!reorder_intent(3, -4, vertical, 6, true));
            assert!(reorder_intent(-along, -across, vertical, 6, true));
        }
        assert!(!reorder_intent(0, -6, false, 5, false));
    }

    #[test]
    fn drag_accepts_gaps_and_edges_without_targeting_start() {
        assert_eq!(super::drag_slot(208, 100, 40, 4, 5, 400, 1), Some(1));
        assert_eq!(super::drag_slot(232, 100, 40, 4, 5, 400, 1), Some(2));
        assert_eq!(super::drag_slot(399, 100, 40, 4, 5, 400, 1), Some(4));
        assert_eq!(super::drag_slot(400, 100, 40, 4, 5, 400, 1), None);
        // search and Task View before Start: the first button after Start is three slots in
        assert_eq!(super::drag_slot(100 + 3 * 44, 100, 40, 4, 5, 400, 2), Some(1));
    }
    #[test]
    fn network_icon_state() {
        use super::{INET, Link, WIFI, arcs_lit, net};
        let at = |q: i32, inet: bool| {
            WIFI.set(q);
            INET.set(inet);
            net()
        };
        assert!(at(80, true) == Link::Wifi(80));
        assert!(at(80, false) == Link::NoInternet(80)); // wifi without a way out: the warning icon
        assert!(at(-1, true) == Link::Cable);
        assert!(at(-1, false) == Link::Offline); // nothing at all: the crossed-out wifi icon
        assert_eq!((arcs_lit(0), arcs_lit(40), arcs_lit(100)), (1, 2, 3));
    }

    #[test]
    fn bar_fonts_key_changes_with_icon_size() {
        let a = super::bar_fonts_key(1.0, "Segoe UI Variable", "Segoe Fluent Icons", 60);
        let b = super::bar_fonts_key(1.0, "Segoe UI Variable", "Segoe Fluent Icons", 100);
        assert_ne!(a, b);
    }

    #[test]
    fn glass_layers_alpha_clamps_and_scales() {
        assert_eq!(super::glass_layers_alpha(100), (22, 242));
        assert_eq!(super::glass_layers_alpha(0), (6, 110));
        assert_eq!(super::glass_layers_alpha(255), (48, 248));
        let (f40, c40) = super::glass_layers_alpha(40);
        assert!(f40 >= 6 && f40 < 22 && c40 >= 110 && c40 < 242);
    }

    #[test]
    fn box_blur_smooths_impulse_and_preserves_alpha() {
        let mut src = vec![0u8; 9 * 9 * 4];
        let mid = (4 * 9 + 4) * 4;
        src[mid..mid + 4].copy_from_slice(&[200, 100, 50, 255]);
        let out = super::box_blur_rgba(&src, 9, 9, 2);
        assert_eq!(out.len(), src.len());
        assert!(out[mid + 3] < 255 && out[mid + 3] > 0);
        assert!(out[0 + 3] < out[mid + 3]);
        // Uniform block stays identical.
        let uni = vec![120u8; 7 * 7 * 4];
        assert_eq!(super::box_blur_rgba(&uni, 7, 7, 2), uni);
    }

    #[test]
    fn dock_gap_and_align_positions() {
        assert_eq!(super::dock_gap_px(0), 2);
        assert_eq!(super::dock_gap_px(1), 0);
        assert_eq!(super::dock_gap_px(2), 4);
        assert_eq!(super::dock_gap_px(3), 8);
        assert_eq!(super::dock_gap_px(4), 12);
        assert_eq!(super::dock_x(1920, 600, 0, 8), 660);
        assert_eq!(super::dock_x(1920, 600, 1, 8), 8);
        assert_eq!(super::dock_x(1920, 600, 2, 8), 1312);
        assert_eq!(super::dock_x(500, 600, 2, 8), 0);
    }

    #[test]
    fn mix_blends() {
        assert_eq!(super::mix(super::rgb(0, 0, 0), super::rgb(200, 100, 50), 0.0), super::rgb(0, 0, 0));
        assert_eq!(super::mix(super::rgb(0, 0, 0), super::rgb(200, 100, 50), 1.0), super::rgb(200, 100, 50));
        assert_eq!(super::mix(super::rgb(0, 0, 0), super::rgb(200, 100, 50), 0.5), super::rgb(100, 50, 25));
    }

    #[test]
    fn msix_family_from_package_path() {
        let f = super::msix_family(r"C:\Program Files\WindowsApps\Claude_5.11492.5.0_x64__pzs8sxrjxfjjc\app\claude.exe");
        assert_eq!(f, Some(("claude_pzs8sxrjxfjjc".into(), r"app\claude.exe".into())));
        assert_eq!(super::msix_family(r"C:\Program Files\Steam\steam.exe"), None);
        assert!(super::is_packaged_aumid("OpenAI.Codex_2p2nqsd0c76g0!App", r"C:\Users\Administrator\AppData\Local\Microsoft\WindowsApps\chatgpt-desktop.exe"));
        assert!(super::is_packaged_aumid("SomeApp_12345!App", ""));
        assert!(!super::is_packaged_aumid("Chrome", r"C:\Program Files\Google\Chrome\Application\chrome.exe"));
        assert!(!super::is_packaged_aumid("com.squirrel.Discord.Discord", r"C:\Users\me\AppData\Local\Discord\Update.exe"));
    }

    #[test]
    fn stale_claude_pin_resolves_to_installed_version() {
        // real system check: skipped where the Claude package is not installed (CI)
        let old = r"c:\program files\windowsapps\claude_5.11492.5.0_x64__pzs8sxrjxfjjc\app\claude.exe";
        let Some((fam, _)) = super::msix_family(old) else { panic!() };
        let mut n = 0u32;
        let mut len = 0u32;
        unsafe { windows_sys::Win32::Storage::Packaging::Appx::GetPackagesByPackageFamily(super::wide(&fam).as_ptr(), &mut n, std::ptr::null_mut(), &mut len, std::ptr::null_mut()) };
        if n == 0 {
            return;
        }
        let tmp = std::env::temp_dir().join("topbar-msix-test.lnk");
        let _ = std::fs::remove_file(&tmp);
        unsafe {
            use windows::Win32::System::Com::*;
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let sl: windows::Win32::UI::Shell::IShellLinkW = CoCreateInstance(&windows::Win32::UI::Shell::ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            sl.SetPath(windows::core::PCWSTR(super::wide(old).as_ptr())).unwrap();
            windows::core::Interface::cast::<IPersistFile>(&sl).unwrap().Save(windows::core::PCWSTR(super::wide(&tmp.to_string_lossy()).as_ptr()), true).unwrap();
            let lnk = super::wide(&tmp.to_string_lossy());
            let new = super::fix_msix_pin(&lnk, old).expect("re-pointed");
            assert!(std::path::Path::new(&new).exists() && new.ends_with(r"\app\claude.exe"), "{new}");
            assert_eq!(super::lnk_target(&lnk), new);
        }
        let _ = std::fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod env_tests {
    #[test]
    fn expands_known_variables_only() {
        let windir = std::env::var("windir").unwrap();
        assert_eq!(super::expand_env(r"%windir%\explorer.exe"), format!(r"{windir}\explorer.exe"));
        assert_eq!(super::expand_env(r"%no_such_var_x%\a.exe"), r"%no_such_var_x%\a.exe");
        assert_eq!(super::expand_env("100% sure"), "100% sure");
    }
}

#[cfg(test)]
mod restore_rect_tests {
    use super::*;

    #[test]
    fn maximized_restore_rect_fits_under_a_top_bar() {
        let m = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let work = workspace(RECT { top: 40, ..m }, m);
        let mut n = RECT { left: -8, top: -8, right: 1928, bottom: 1088 };
        assert!(clamp_rect(&mut n, work));
        assert_eq!((n.left, n.top, n.right, n.bottom), (0, 0, 1920, 1040));
        assert!(!clamp_rect(&mut n, work));
    }
}

#[cfg(test)]
mod monitor_tests {
    use super::*;

    #[test]
    fn running_buttons_preserve_order_and_distinguish_hosted_apps() {
        let row = |n: usize, exe: &str, id: &str| (n as HWND, exe.to_owned(), id.to_owned(), n as HICON);
        let mut buttons = Vec::new();
        ORDER.set(vec![2 as HWND, 99 as HWND, 1 as HWND, 2 as HWND]);
        group_running_buttons(&mut buttons, vec![
            row(1, "browser.exe", "a"), row(2, "browser.exe", "a"), row(3, "browser.exe", "b"),
            row(4, "java.exe", ""), row(5, "java.exe", ""), row(6, "", ""), row(7, "", ""),
        ]);
        assert_eq!(buttons.len(), 6);
        assert_eq!(buttons[0].wins, [2 as HWND, 1 as HWND]);
        assert_eq!(buttons[0].icon, 2 as HICON);
        assert_eq!(buttons[1].wins, [3 as HWND]);
        assert!(!ORDER.take().contains(&(99 as HWND)));
    }

    #[test]
    fn refresh_regression_moving_window_is_assigned_once() {
        let calls = Cell::new(0);
        let w = 73 as HWND;
        let b = Btn { pin: None, wins: vec![w], icon: null_mut(), mon: 0 };
        let start = Btn { pin: None, wins: vec![], icon: null_mut(), mon: 0 };
        let (out, primary) = by_monitor(vec![start, b], 1, |_| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 { 2 } else { 1 }
        });
        assert_eq!(calls.get(), 1);
        assert_eq!(primary, 1);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].mon, 2);
        assert_eq!(out[1].wins, [w]);
    }

    #[test]
    fn refresh_regression_churn_keeps_existing_animation_times() {
        SEEN.with_borrow_mut(|seen| {
            seen.insert(-1, 13);
            for k in 1..=512 { seen.insert(k, 42); }
        });
        unsafe { appear(1); }
        let mut buttons = vec![Btn { pin: Some(0), wins: vec![], icon: null_mut(), mon: 0 }];
        buttons.extend((1..=40).map(|n| Btn { pin: None, wins: vec![n as HWND], icon: null_mut(), mon: 2 }));
        prune_appearances(&buttons);
        assert_eq!(SEEN.with_borrow(|m| m.len()), 41);
        prune_appearances(&buttons[..2]);
        SEEN.with_borrow(|seen| {
            assert_eq!(seen.len(), 2);
            assert_eq!(seen.get(&-1), Some(&13));
            assert_eq!(seen.get(&1), Some(&42));
        });
    }

    #[test]
    fn each_bar_gets_its_own_windows() {
        let h = |n: usize| n as HWND;
        let b = |pin, wins: Vec<HWND>| Btn { pin, wins, icon: null_mut(), mon: 0 };
        // window numbers double as their monitor: 1 = primary, 2 = the other one
        let (out, primary) = by_monitor(vec![b(None, vec![]), b(Some(0), vec![h(2)]), b(None, vec![h(1), h(2)])], 1, |w| w as isize);
        let got: Vec<(isize, usize)> = out.iter().map(|b| (b.mon, b.wins.len())).collect();
        assert_eq!(primary, 3); // Start, the idle pin, the loose app
        assert_eq!(got, [(0, 0), (0, 0), (0, 1), (2, 1), (2, 1)]);
    }
}

#[cfg(test)]
mod icon_recovery_tests {
    use super::*;

    #[test]
    fn destroyed_and_fully_transparent_icons_never_enter_bitmap_cache() {
        unsafe {
            let stale = CopyIcon(LoadIconW(null_mut(), IDI_APPLICATION));
            assert!(!stale.is_null());
            DestroyIcon(stale);
            assert!(decode_icon_pargb(null_mut(), stale, 24).is_none());
            let empty = CreateIcon(null_mut(), 16, 16, 1, 1, [255u8; 32].as_ptr(), [0u8; 32].as_ptr());
            assert!(!empty.is_null());
            assert!(decode_icon_pargb(null_mut(), empty, 16).is_none());
            DestroyIcon(empty);
            assert!(decode_icon_pargb(null_mut(), button_icon(null_mut(), null_mut()), 32).is_some());
        }
    }

    #[test]
    fn shell_icon_churn_preserves_metadata_and_secondary_buttons() {
        unsafe {
            let make_icon = || {
                let icon = CopyIcon(LoadIconW(null_mut(), IDI_APPLICATION));
                assert!(!icon.is_null());
                icon
            };
            let (meta, secondary) = (make_icon(), make_icon());
            META.with_borrow_mut(|m| { m.insert(1, (1, 0, String::new(), meta, true)); });
            BTNS.with_borrow_mut(|v| v.push(Btn { pin: None, wins: vec![], icon: secondary, mon: 2 }));
            EXE_ICONS.with_borrow_mut(|m| {
                m.insert("meta".into(), meta);
                m.insert("secondary".into(), secondary);
            });
            for _ in 0..10 {
                EXE_ICONS.with_borrow_mut(|m| {
                    for i in 0..64 { m.insert(i.to_string(), make_icon()); }
                });
                trim_shell_icons();
                EXE_ICONS.with_borrow(|m| {
                    assert_eq!(m.len(), 2);
                    assert_eq!(m["meta"], meta);
                    assert_eq!(m["secondary"], secondary);
                });
            }
            META.with_borrow_mut(|m| m.clear());
            BTNS.with_borrow_mut(|v| v.clear());
            for icon in EXE_ICONS.take().into_values() { DestroyIcon(icon); }
        }
    }

    #[test]
    fn reload_invalidates_borrowed_window_icons_before_the_next_refresh() {
        unsafe {
            let icon = CopyIcon(LoadIconW(null_mut(), IDI_APPLICATION));
            assert!(!icon.is_null());
            META.with_borrow_mut(|m| { m.insert(usize::MAX, (1, now_ms(), String::new(), icon, true)); });
            EXE_ICONS.with_borrow_mut(|m| { m.insert("reload-test".into(), icon); });
            reload_icons();
            assert!(META.with_borrow(|m| !m.contains_key(&usize::MAX)));
            assert!(EXE_ICONS.with_borrow(|m| !m.contains_key("reload-test")));
        }
    }

    #[test]
    fn retry_evicts_only_broken_handles_and_their_metadata() {
        unsafe {
            let live = LoadIconW(null_mut(), IDI_APPLICATION);
            let failed = CopyIcon(live);
            META.with_borrow_mut(|m| {
                m.insert(1, (1, 0, String::new(), failed, true));
                m.insert(2, (2, 0, String::new(), live, true));
            });
            EXE_ICONS.with_borrow_mut(|m| { m.insert("broken".into(), failed); });
            FAILED_ICONS.with_borrow_mut(|set| { set.insert(failed as usize); });
            assert!(retry_failed_icons());
            assert!(!retry_failed_icons());
            assert!(EXE_ICONS.with_borrow(|m| !m.contains_key("broken")));
            META.with_borrow_mut(|m| {
                assert!(!m.contains_key(&1));
                assert_eq!(m.remove(&2).unwrap().3, live);
            });
            assert_eq!(button_icon(null_mut(), live), live);
        }
    }

    #[test]
    fn standalone_dock_reserves_a_clickable_chevron() {
        assert_eq!(tray_count(), 1);
        let l = layout(1400);
        assert_eq!(l.apps.1 - l.apps.0, sc(24));
        assert_eq!(l.apps.1, l.wid.0);
    }
}

#[cfg(test)]
mod sdf_glass_magnify_tests {
    #[test]
    #[ignore = "timing comparison of the animated Dock tint"]
    fn animated_tint_timing() {
        use super::*;
        let (width, height) = (1408, 122);
        let mut frame = vec![0; width * height];
        let mut run = |compact| {
            let start = std::time::Instant::now();
            for n in 0..64 {
                let x = 64 - n;
                if compact {
                    paint_static_layer(&mut frame, 1408, 122, x, 52, 1408 - 2*x, 56, true, true);
                } else {
                    raster_static_layer(&mut frame, 1408, 122, x, 52, 1408 - 2*x, 56, true, true);
                }
                std::hint::black_box(&frame);
            }
            start.elapsed()
        };
        let full = run(false);
        let compact = run(true);
        let bytes = GLASS_BG_CACHE.with_borrow(|c| c.pixels.capacity() * 4);
        eprintln!("64 tint frames: full {full:?}, compact {compact:?}, cache {} -> {bytes} bytes", frame.len()*4);
        assert!(bytes < frame.len());
    }

    #[test]
    fn compact_tint_is_pixel_identical_across_sizes_and_magnification() {
        use super::*;
        let old = SCALE.get();
        for scale in [1.0, 1.25, 1.5, 2.0] {
            SCALE.set(scale);
            for native in [false, true] {
                for (width, x, w, y, h) in [
                    (1408, 64, 1280, 52, 56), (1408, 1, 1406, 52, 56),
                    (1408, -5, 1418, 13, 55), (1408, 7, 1320, 13, 55),
                    (321, 12, 297, -3, 41), (320, 12, 40, 4, 61), (70, 0, 70, 0, 60),
                    (2560, 0, 2560, 0, 100), (100, -90, 290, 0, 50),
                ] {
                    let height = 122;
                    let mut full = vec![0; (width * height) as usize];
                    let mut actual = vec![0xff123456; full.len()];
                    raster_static_layer(&mut full, width, height, x, y, w, h, true, native);
                    paint_static_layer(&mut actual, width, height, x, y, w, h, true, native);
                    assert_eq!(actual.iter().zip(&full).position(|(a, b)| a != b), None,
                        "scale={scale} native={native} width={width} x={x} w={w} h={h}");
                    if width == 1408 {
                        assert!(GLASS_BG_CACHE.with_borrow(|c| c.pixels.capacity()) < full.len() / 4);
                    }
                }
            }
        }
        SCALE.set(old);
    }

    #[test]
    fn shadow_cannot_intercept_native_taskbar_clicks() {
        assert_eq!(super::work_clip((249, 740, 1038, 107), (0, 0, 1536, 834)), (0, 0, 1038, 94));
        assert_eq!(super::work_clip((-8, 20, 600, 80), (0, 40, 1920, 1080)), (8, 20, 600, 80));
    }

    #[test]
    fn rounded_glass_edges_are_smooth_and_the_shadow_stays_outside() {
        use super::*;
        let n = std::f32::consts::FRAC_1_SQRT_2;
        assert!(glass_coverage(0.6, n, n) > 0.0);
        assert_eq!(glass_coverage(0.6, 0.0, 1.0), 0.0);
        assert_eq!(glass_coverage(-0.8, n, n), 1.0);
        assert!(glass_edge_tint(-1.0, n, n, 56.0) > glass_edge_tint(-2.0, n, n, 56.0));
        assert_eq!(glass_edge_tint(-6.0, n, n, 56.0), 0.0);
        let mut pxs = vec![0; 200 * 80];
        raster_static_layer(&mut pxs, 200, 80, 10, 12, 180, 56, true, true);
        let alpha = (pxs[40 * 200 + 100] >> 24) as f32 / 255.0;
        assert!((alpha - (0.25 + 0.22 * i18n::style::bar_opacity() as f32 / 100.0)).abs() < 0.005);
    }

    #[test]
    fn sdf_capsule_reports_interior_boundary_and_normals() {
        // Horizontal capsule [10..110] x [20..60], height=40 -> radius=20.
        let (dc, _, _) = super::sdf_capsule(60.0, 40.0, 10.0, 20.0, 100.0, 40.0);
        assert!((dc + 20.0).abs() < 1e-4, "center d={dc}");
        let (dt, nxt, nyt) = super::sdf_capsule(60.0, 20.0, 10.0, 20.0, 100.0, 40.0);
        assert!(dt.abs() < 1e-4 && nxt.abs() < 1e-4 && (nyt + 1.0).abs() < 1e-4);
        let (dl, nxl, nyl) = super::sdf_capsule(10.0, 40.0, 10.0, 20.0, 100.0, 40.0);
        assert!(dl.abs() < 1e-4 && (nxl + 1.0).abs() < 1e-4 && nyl.abs() < 1e-4);
        let (dout, nxo, nyo) = super::sdf_capsule(5.0, 40.0, 10.0, 20.0, 100.0, 40.0);
        assert!((dout - 5.0).abs() < 1e-4 && (nxo.hypot(nyo) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn boost_vibrancy_preserves_grey_and_saturates_color() {
        let mut grey = [120u8, 120, 120, 255];
        super::boost_vibrancy_bgra(&mut grey, 1.72, 0.0);
        assert_eq!(grey, [120, 120, 120, 255]);

        let mut color = [60u8, 110, 190, 255];
        let orig_spread = color[2] as i32 - color[0] as i32;
        super::boost_vibrancy_bgra(&mut color, 1.72, 0.04);
        let new_spread = color[2] as i32 - color[0] as i32;
        assert!(new_spread > orig_spread, "spread {orig_spread} -> {new_spread}");
        assert_eq!(color[3], 255);
    }

    #[test]
    fn magnify_scale_peaks_and_decays_smoothly() {
        assert_eq!(super::magnify_scale(0.0, 80.0, 0.88, 0.0), 1.0);
        assert_eq!(super::magnify_scale(80.0, 80.0, 0.88, 1.0), 1.0);
        assert_eq!(super::magnify_scale(120.0, 80.0, 0.88, 1.0), 1.0);
        let peak = super::magnify_scale(0.0, 80.0, 0.88, 1.0);
        let mid = super::magnify_scale(40.0, 80.0, 0.88, 1.0);
        assert!((peak - 1.88).abs() < 1e-5);
        assert!((mid - 1.44).abs() < 1e-5);
        assert!(peak > mid && mid > 1.0);
    }

    #[test]
    fn dock_wave_expands_without_overlap_and_anchors_hovered_icon() {
        let base: Vec<f32> = (0..7).map(|i| 100.0 + i as f32 * 42.0).collect();
        let apps = vec![true; 7];
        let wave = super::compute_dock_wave(&base, &apps, 42.0, 34.0, base[3], 42.0 * 2.85, 0.88, 1.0, 60.0, 60.0);
        assert!((wave.scales[3] - 1.88).abs() < 1e-4);
        assert!((wave.centers[3] - base[3]).abs() < 1e-3, "hovered center drifted: {} vs {}", wave.centers[3], base[3]);
        assert!((wave.left_exp - wave.right_exp).abs() < 1e-3);
        assert!(wave.left_exp > 10.0 && wave.left_exp <= 60.0 && wave.right_exp <= 60.0);
        for i in 0..base.len() - 1 {
            let need = 0.5 * 34.0 * (wave.scales[i] + wave.scales[i + 1]);
            assert!(wave.centers[i + 1] - wave.centers[i] >= need, "overlap at {i}");
        }
    }

    #[test]
    fn dock_bounce_peaks_twice_and_settles() {
        assert_eq!(super::dock_bounce(-10.0), 0.0);
        let p1 = super::dock_bounce(160.0);
        let p2 = super::dock_bounce(480.0);
        assert!(p1 > 0.3 && p2 > 0.05 && p1 > p2);
        assert_eq!(super::dock_bounce(640.0), 0.0);
    }

    #[test]
    fn icon_compact_metrics_scale_monotonically() {
        assert_eq!(super::icon_compact_from_opt(0), 50);
        assert_eq!(super::icon_compact_from_opt(1), 0);
        assert_eq!(super::icon_compact_from_opt(101), 100);
        assert_eq!(super::icon_spacing_metrics(50, true, 1), (2, 40));
        assert_eq!(super::icon_spacing_metrics(50, false, 1), (4, 44));
        let (g0, w0) = super::icon_spacing_metrics(0, true, 1);
        let (g100, w100) = super::icon_spacing_metrics(100, true, 1);
        assert!(g0 > 2 && g100 == 0 && w0 > 40 && w100 < 40);
    }

    #[test]
    fn dock_wave_hit_intervals_never_overlap_taskview_and_first_app() {
        use super::{SEARCH, TASKVIEW, compute_dock_wave, wave_hit};
        let keys = [SEARCH, SEARCH, SEARCH, SEARCH, TASKVIEW, 1, 2, 3];
        let is_app: Vec<bool> = keys.iter().map(|&k| k >= 0).collect();
        let slot_step = 42.0;
        let base: Vec<f32> = (0..keys.len()).map(|i| 120.0 + i as f32 * slot_step).collect();
        // Cursor hovered right over TASKVIEW (index 4), causing neighboring App 1 (index 5) to magnify strongly too.
        let wave = compute_dock_wave(&base, &is_app, slot_step, 34.0, base[4], slot_step * 2.85, 0.88, 1.0, 56.0, 56.0);
        for i in 0..keys.len() - 1 {
            let end_i = wave.centers[i] + wave.half_widths[i];
            let start_next = wave.centers[i + 1] - wave.half_widths[i + 1];
            assert!((end_i - start_next).abs() < 1e-3, "gap/overlap between slot {i} and {}: {end_i} vs {start_next}", i + 1);
        }
        let hit_slots: Vec<(i32, f32, f32)> = keys
            .iter()
            .enumerate()
            .map(|(i, &k)| (k, wave.centers[i] - wave.half_widths[i], wave.centers[i] + wave.half_widths[i]))
            .collect();
        assert_eq!(wave_hit(&hit_slots, wave.centers[4], true), Some(TASKVIEW));
        assert_eq!(wave_hit(&hit_slots, wave.centers[5], true), Some(1));
        assert_eq!(wave_hit(&hit_slots, wave.centers[2], true), Some(SEARCH));
        assert_eq!(wave_hit(&hit_slots, wave.centers[4], false), None); // TASKVIEW does not intercept clicks above the pill
    }

    #[test]
    fn dock_wave_interior_slide_has_zero_pill_jitter() {
        use super::{SEARCH, TASKVIEW, compute_dock_wave, wave_hit};
        let keys = [SEARCH, SEARCH, TASKVIEW, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let is_app: Vec<bool> = keys.iter().map(|&k| k >= 0).collect();
        let slot_step = 42.0;
        let base: Vec<f32> = (0..keys.len()).map(|i| 120.0 + i as f32 * slot_step).collect();
        let radius = slot_step * 3.0;
        let mut min_left = f32::INFINITY;
        let mut max_left = f32::NEG_INFINITY;
        let start_x = base[6]; // app 4 (well inside [3..9] for radius = 3*slot_step)
        let end_x = base[9]; // app 7
        let steps = ((end_x - start_x) / 0.5).round() as usize;
        for step in 0..=steps {
            let cx = start_x + step as f32 * 0.5;
            let wave = compute_dock_wave(&base, &is_app, slot_step, 34.0, cx, radius, 0.88, 1.0, 56.0, 56.0);
            assert!((wave.left_exp - wave.right_exp).abs() < 1e-4, "asymmetric at {cx}: {} vs {}", wave.left_exp, wave.right_exp);
            min_left = min_left.min(wave.left_exp);
            max_left = max_left.max(wave.left_exp);
            for i in 0..keys.len() - 1 {
                let need = 0.5 * 34.0 * (wave.scales[i] + wave.scales[i + 1]);
                assert!(wave.centers[i + 1] - wave.centers[i] >= need, "overlap at {i} for cx={cx}");
                let end_i = wave.centers[i] + wave.half_widths[i];
                let start_next = wave.centers[i + 1] - wave.half_widths[i + 1];
                assert!((end_i - start_next).abs() < 1e-3, "gap/overlap between {i} and {} at cx={cx}", i + 1);
            }
            let hit_slots: Vec<(i32, f32, f32)> = keys
                .iter()
                .enumerate()
                .map(|(i, &k)| (k, wave.centers[i] - wave.half_widths[i], wave.centers[i] + wave.half_widths[i]))
                .collect();
            for (i, &k) in keys.iter().enumerate() {
                assert_eq!(wave_hit(&hit_slots, wave.centers[i], true), Some(k));
            }
        }
        assert!(max_left - min_left < 1e-3, "pill width rippled during interior slide: min={min_left}, max={max_left}");
    }

    #[test]
    fn debounce_mag_target_absorbs_micro_jitter_and_tracks_slides() {
        use super::debounce_mag_target;
        let band = 1.5;
        let p0 = 200.0;
        assert_eq!(debounce_mag_target(p0, 200.8, band), p0);
        assert_eq!(debounce_mag_target(p0, 198.7, band), p0);
        assert_eq!(debounce_mag_target(p0, 201.5, band), p0);
        let p1 = debounce_mag_target(p0, 205.0, band);
        assert!((p1 - (205.0 - 0.75)).abs() < 1e-4);
        let p2 = debounce_mag_target(p1, 210.0, band);
        assert!((p2 - (210.0 - 0.75)).abs() < 1e-4);
        // Micro-rebound within backlash stays locked
        assert_eq!(debounce_mag_target(p2, p2 - 1.0, band), p2);
    }

    #[test]
    fn downsample_bgra_2x_bytes_averages_2x2_blocks() {
        // 3x3 odd image with stride 16 (4-byte padding per row) and arbitrary alpha bytes.
        let mut src = vec![0u8; 3 * 16];
        let mut put = |x: usize, y: usize, b: u8, g: u8, r: u8, a: u8| {
            let o = y * 16 + x * 4;
            src[o..o + 4].copy_from_slice(&[b, g, r, a]);
        };
        put(0, 0, 30, 20, 10, 0);
        put(1, 0, 50, 40, 30, 128);
        put(2, 0, 200, 100, 50, 99);
        put(0, 1, 70, 60, 50, 200);
        put(1, 1, 90, 80, 70, 255);
        put(2, 1, 200, 100, 50, 1);
        put(0, 2, 80, 40, 0, 50);
        put(1, 2, 80, 40, 0, 50);
        put(2, 2, 20, 60, 120, 77);
        let mut dst = Vec::new();
        let (bw, bh) = super::downsample_bgra_2x_bytes(&src, 3, 3, 16, &mut dst);
        assert_eq!((bw, bh), (1, 1));
        assert_eq!(dst, vec![60, 50, 40, 255]);
    }

    #[test]
    fn straight_edge_refraction_matches_three_bilinear_samples() {
        let pixels: Vec<u8> = (0..9 * 5 * 4).map(|n| (n * 73) as u8).collect();
        let b = super::BackdropView {
            pixels: &pixels, bw: 9, bh: 5, origin_x: 0.0, origin_y: 0.0, scale_x: 0.25, scale_y: 0.25,
        };
        for (u, v, dy) in [(-1.0, 0.1, -0.3), (4.25, 2.6, 0.2), (8.5, 4.0, 0.4)] {
            let got = super::sample_glass_row(&b, u, v, dy);
            for (c, y) in [v - dy, v, v + dy].into_iter().enumerate() {
                let expected = super::sample_bgra_bilinear(&pixels, 9, 5, u, y)[c];
                assert!((got[c] - expected).abs() < 0.001);
            }
        }
    }

    #[test]
    fn live_blur_keeps_the_screen_space_soft_edge() {
        // A black-to-white step. Compare the reconstructed profile at screen
        // pixel centers, including the tails, against the half-size filter.
        let (w, h) = (96, 24);
        let mut strip = vec![255; w * h * 4];
        for row in strip.chunks_exact_mut(w * 4) {
            for px in row[..w * 2].chunks_exact_mut(4) {
                px[..3].fill(0);
            }
        }
        let reference = super::box_blur_rgba(&strip, w, h, 5);
        let (mut small, mut out, mut tmp) = (vec![], vec![], vec![]);
        let size = super::blur_live_strip(&strip, w, h, &mut small, &mut out, &mut tmp);
        assert_eq!(size, (48, 12));
        for x in 0..192 {
            let px = x as f32 + 0.5;
            let old = super::sample_bgra_bilinear(&reference, 96, 24, px * 0.5 - 0.5, 6.0)[0];
            let new = super::sample_bgra_bilinear(&out, 48, 12, px * 0.25 - 0.5, 3.0)[0];
            assert!((old - new).abs() <= 6.0, "x={x}, old={old}, new={new}");
        }
    }

    #[test]
    fn box_blur_rgba_into_matches_box_blur_rgba() {
        let mut src = vec![0u8; 24 * 10 * 4];
        for (i, b) in src.iter_mut().enumerate() {
            *b = ((i * 73 + 19) % 256) as u8;
        }
        let expected = super::box_blur_rgba(&src, 24, 10, 4);
        let mut cur = Vec::new();
        let mut tmp = Vec::new();
        super::box_blur_rgba_into(&src, 24, 10, 4, &mut cur, &mut tmp);
        assert_eq!(cur, expected);
    }

    #[test]
    fn mul_div255_is_exact_for_all_bytes() {
        for v in 0..=255u32 {
            for a in 0..=255u32 {
                assert_eq!(super::mul_div255(v, a), (v * a + 127) / 255, "v={v}, a={a}");
            }
        }
    }

    #[test]
    fn box_blur_fast_matches_naive_exact_across_radii() {
        fn naive_blur(src: &[u8], w: usize, h: usize, radius: usize) -> Vec<u8> {
            let mut cur = src.to_vec();
            let mut tmp = vec![0u8; cur.len()];
            let win = (2 * radius + 1) as u32;
            let half = win / 2;
            for _ in 0..3 {
                for y in 0..h {
                    for x in 0..w {
                        let mut sum = [0u32; 4];
                        for dx in -(radius as isize)..=(radius as isize) {
                            let sx = (x as isize + dx).clamp(0, w as isize - 1) as usize;
                            let off = (y * w + sx) * 4;
                            for c in 0..4 {
                                sum[c] += cur[off + c] as u32;
                            }
                        }
                        let dst = (y * w + x) * 4;
                        for c in 0..4 {
                            tmp[dst + c] = ((sum[c] + half) / win).min(255) as u8;
                        }
                    }
                }
                for y in 0..h {
                    for x in 0..w {
                        let mut sum = [0u32; 4];
                        for dy in -(radius as isize)..=(radius as isize) {
                            let sy = (y as isize + dy).clamp(0, h as isize - 1) as usize;
                            let off = (sy * w + x) * 4;
                            for c in 0..4 {
                                sum[c] += tmp[off + c] as u32;
                            }
                        }
                        let dst = (y * w + x) * 4;
                        for c in 0..4 {
                            cur[dst + c] = ((sum[c] + half) / win).min(255) as u8;
                        }
                    }
                }
            }
            cur
        }
        let mut src = vec![0u8; 31 * 17 * 4];
        for (i, b) in src.iter_mut().enumerate() {
            *b = ((i * 137 + 41) % 256) as u8;
        }
        let mut cur = Vec::new();
        let mut tmp = Vec::new();
        for radius in [1usize, 2, 5, 14] {
            super::box_blur_rgba_into(&src, 31, 17, radius, &mut cur, &mut tmp);
            assert_eq!(cur, naive_blur(&src, 31, 17, radius), "radius={radius}");
        }
    }

    #[test]
    fn glass_dark_from_luma_uses_hysteresis() {
        assert!(super::glass_dark_from_luma(127.0, false));
        assert!(!super::glass_dark_from_luma(128.0, false));
        assert!(!super::glass_dark_from_luma(150.0, false));
        assert!(super::glass_dark_from_luma(150.0, true));
        assert!(super::glass_dark_from_luma(161.9, true));
        assert!(!super::glass_dark_from_luma(162.0, true));
    }

    #[test]
    fn paint_glass_pixels_samples_live_strip_and_skips_padding() {
        // Window is 260x100 with generous transparent padding around pill [40..220] x [30..78].
        let (win_w, win_h) = (260, 100);
        let mut pxs = vec![0u32; (win_w * win_h) as usize];
        // Bright backdrop strip anchored at screen (500, 900)
        let light_strip = vec![240u8; 40 * 20 * 4];
        let light_view = super::BackdropView {
            pixels: &light_strip,
            bw: 40,
            bh: 20,
            origin_x: 500.0,
            origin_y: 900.0,
            scale_x: 40.0 / 280.0,
            scale_y: 20.0 / 80.0,
        };
        super::GLASS_LUMA_EMA.set(-1.0);
        super::GLASS_DARK_BG.set(false);
        super::paint_glass_pixels(&mut pxs, Some(&light_view), win_w, win_h, true, 40.0, 30.0, 180.0, 48.0, 500, 880, 0.08, 0.03, 0.9, 10.0, 8.0, 3.0, 5.0, [228.0, 236.0, 246.0]);
        assert!(!super::glass_dark_from_luma(240.0, false));
        assert!(!super::GLASS_DARK_BG.get());
        // Top padding row (y = 2) and side margin (x = 5) remain untouched 0
        assert_eq!(pxs[2 * win_w as usize + 100], 0);
        assert_eq!(pxs[50 * win_w as usize + 5], 0);
        // Center of pill has non-zero alpha and bright RGB
        let mid = pxs[54 * win_w as usize + 130];
        assert!((mid >> 24) > 200);

        // Dark backdrop strip switches GLASS_DARK_BG to true (reset EMA so single-frame test sees dark strip cleanly)
        let mut dark_strip = vec![0u8; 40 * 20 * 4];
        for px in dark_strip.chunks_exact_mut(4) {
            px.copy_from_slice(&[35, 25, 20, 255]);
        }
        let dark_view = super::BackdropView {
            pixels: &dark_strip,
            ..light_view
        };
        pxs.fill(0);
        super::GLASS_LUMA_EMA.set(-1.0);
        super::paint_glass_pixels(&mut pxs, Some(&dark_view), win_w, win_h, true, 40.0, 30.0, 180.0, 48.0, 500, 880, 0.08, 0.03, 0.9, 10.0, 8.0, 3.0, 5.0, [228.0, 236.0, 246.0]);
        assert!(super::GLASS_DARK_BG.get());
    }

    #[test]
    fn step_glass_dark_t_interpolates_smoothly() {
        super::GLASS_DARK_T.set(0.0);
        super::GLASS_DARK_AT.set(1000);
        let (t1, anim1) = super::step_glass_dark_t(true, 1040);
        assert!(anim1 && t1 > 0.24 && t1 < 0.26, "t1={t1}");
        let (t2, anim2) = super::step_glass_dark_t(true, 1250);
        assert!(anim2 && t2 > 0.55 && t2 < 0.58, "t2={t2}");
        let (t3, anim3) = super::step_glass_dark_t(true, 1400);
        assert!((t3 <= 1.0) && t3 > t2);
        if anim3 {
            let (t4, anim4) = super::step_glass_dark_t(true, 1600);
            assert!(!anim4 && (t4 - 1.0).abs() < 1e-4);
        }
    }

    #[test]
    fn live_cap_wait_ms_paces_active_overlap_and_idle() {
        assert_eq!(super::live_cap_wait_ms(true, true), 45);
        assert_eq!(super::live_cap_wait_ms(false, true), 45);
        assert_eq!(super::live_cap_wait_ms(true, false), 360);
        assert_eq!(super::live_cap_wait_ms(false, false), 500);
    }

    #[test]
    fn sentinel_accepts_pure_black_window_and_skips_untouched_strip() {
        use windows_sys::Win32::Foundation::RECT;
        let vis = RECT { left: 0, top: 0, right: 16, bottom: 8 };
        let mut down = vec![123u8; 8 * 4 * 4];
        let untouched = vec![super::PRINT_SENTINEL; 16 * 8];
        assert!(!super::composite_window_into_strip_with_sentinel(&untouched, 16, 8, 0, 0, vis, 0, 0, 8, 4, &mut down, super::PRINT_SENTINEL));
        assert_eq!(&down[0..4], &[123, 123, 123, 123]);

        // Pure black RGB(0,0,0) must NOT be misclassified as blank under PRINT_SENTINEL
        let pure_black = vec![0xFF00_0000u32; 16 * 8];
        assert!(super::composite_window_into_strip_with_sentinel(&pure_black, 16, 8, 0, 0, vis, 0, 0, 8, 4, &mut down, super::PRINT_SENTINEL));
        assert_eq!(&down[0..4], &[0, 0, 0, 255]);
        let zero_black = vec![0u32; 16 * 8];
        assert!(super::composite_window_into_strip_with_sentinel(&zero_black, 16, 8, 0, 0, vis, 0, 0, 8, 4, &mut down, super::PRINT_SENTINEL));
        assert_eq!(&down[0..4], &[0, 0, 0, 255]);
    }

    #[test]
    fn blend_bgra_ema_smooths_and_converges() {
        let mut prev = vec![0u8, 100, 200, 255];
        let next = vec![100u8, 200, 0, 255];
        super::blend_bgra_ema(&mut prev, &next, 6, 10);
        assert_eq!(prev, vec![60, 160, 80, 255]);
        super::blend_bgra_ema(&mut prev, &next, 6, 10);
        assert_eq!(prev, vec![84, 184, 32, 255]);
        let diff_size = vec![10u8, 20];
        super::blend_bgra_ema(&mut prev, &diff_size, 6, 10);
        assert_eq!(prev, diff_size);
    }

    #[test]
    fn pointer_over_bar_respects_dock_horizontal_bounds() {
        use super::pointer_over_bar;
        // Bottom floating dock at x=[460..1460], h=48, gap=6 on 1920x1080 screen
        assert!(!pointer_over_bar(100, 1050, 1920, 1080, false, false, false, true, 460, 1000, 48, 6, 1.0));
        assert!(pointer_over_bar(960, 1050, 1920, 1080, false, false, false, true, 460, 1000, 48, 6, 1.0));
        // Touching the 2 px bottom edge wakes/holds across primary monitor width, and ignores other monitors
        assert!(pointer_over_bar(100, 1079, 1920, 1080, false, false, false, true, 460, 1000, 48, 6, 0.0));
        assert!(pointer_over_bar(100, 1078, 1920, 1080, false, false, false, true, 460, 1000, 48, 6, 0.0));
        assert!(!pointer_over_bar(2050, 1079, 1920, 1080, false, false, false, true, 460, 1000, 48, 6, 0.0));
        // Full-width bottom bar holds across width while visible
        assert!(pointer_over_bar(100, 1050, 1920, 1080, false, false, false, false, 0, 1920, 40, 0, 1.0));
    }

    #[test]
    fn print_window_composites_overlapping_window_over_wall_and_skips_blank() {
        use std::mem::zeroed;
        use std::ptr::null_mut;
        use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
        use windows_sys::Win32::Graphics::Gdi::*;
        use windows_sys::Win32::Storage::Xps::PrintWindow;
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        unsafe extern "system" fn pw_test_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            match msg {
                WM_ERASEBKGND | 0x0318 /* WM_PRINTCLIENT */ => {
                    let mut cr: RECT = zeroed();
                    GetClientRect(h, &mut cr);
                    let br = CreateSolidBrush(0x00CC_8833);
                    FillRect(wp as HDC, &cr, br);
                    DeleteObject(br as _);
                    1
                }
                WM_PAINT => {
                    let mut ps: PAINTSTRUCT = zeroed();
                    let hdc = BeginPaint(h, &mut ps);
                    let mut cr: RECT = zeroed();
                    GetClientRect(h, &mut cr);
                    let br = CreateSolidBrush(0x00CC_8833);
                    FillRect(hdc, &cr, br);
                    DeleteObject(br as _);
                    EndPaint(h, &ps);
                    0
                }
                _ => DefWindowProcW(h, msg, wp, lp),
            }
        }
        unsafe {
            let hi = GetModuleHandleW(std::ptr::null());
            let cls = super::wide("topbar_pw_test");
            let br = CreateSolidBrush(0x00CC_8833); // COLORREF: R=0x33(51), G=0x88(136), B=0xCC(204)
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(pw_test_proc), hInstance: hi, hbrBackground: br, lpszClassName: cls.as_ptr(), ..zeroed() });
            let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, cls.as_ptr(), std::ptr::null(), WS_POPUP, 140, 140, 80, 60, null_mut(), null_mut(), hi, null_mut());
            assert!(!hwnd.is_null());
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            UpdateWindow(hwnd);
            let wdc = GetDC(hwnd);
            let fr = RECT { left: 0, top: 0, right: 80, bottom: 60 };
            FillRect(wdc, &fr, br);
            ReleaseDC(hwnd, wdc);

            let mut dib = super::PrintDib::empty();
            let (dc, bits) = dib.ensure(80, 60).expect("PrintDib");
            let mut ok = PrintWindow(hwnd, dc, 2);
            if ok == 0 || (*bits.add(30 * 80 + 40) & 0x00FF_FFFF) == 0 {
                // Locked / non-composited desktop session yields opaque black from DWM PW_RENDERFULLCONTENT; fall back to WM_PRINT.
                ok = PrintWindow(hwnd, dc, 0);
            }
            assert_ne!(ok, 0, "PrintWindow failed");
            let win_pxs = std::slice::from_raw_parts(bits, 80 * 60);

            // Blue-ish wallpaper base covering a wider strip (100..260 x 140..200) -> 80x30 half-res
            let mut wall_px = vec![0u8; 80 * 30 * 4];
            for px in wall_px.chunks_exact_mut(4) {
                px.copy_from_slice(&[20, 220, 40, 255]); // green wallpaper [B=20, G=220, R=40]
            }
            let wall = super::WallRaw { sw: 160, sh: 60, bw: 80, bh: 30, pixels: wall_px };
            // Strip anchored at (100, 140) 160x60; shift wall mapping check with direct fill_strip_from_wall
            let mut down = Vec::new();
            super::fill_strip_from_wall(Some(&wall), 100, 140, 160, 60, 80, 30, &mut down);
            let vis = RECT { left: 140, top: 140, right: 220, bottom: 200 };
            let did = super::composite_window_into_strip(win_pxs, 80, 60, 140, 140, vis, 100, 140, 80, 30, &mut down);
            assert!(did);

            // Left wing outside window (x=110 -> dx=5) stays wallpaper green; center inside window (x=180 -> dx=40) gets PrintWindow cyan [204,136,51]
            let wing_off = (15 * 80 + 5) * 4;
            let mid_off = (15 * 80 + 40) * 4;
            let wing = &down[wing_off..wing_off + 4];
            let mid = &down[mid_off..mid_off + 4];
            println!("PrintWindow composite wing={wing:?}, mid={mid:?}");
            assert_eq!(wing, &[20, 220, 40, 255]);
            assert_eq!(mid, &[204, 136, 51, 255]);

            // All-zero failed PrintWindow buffer must be skipped and preserve wallpaper
            let blank = vec![0u32; 80 * 60];
            super::fill_strip_from_wall(Some(&wall), 100, 140, 160, 60, 80, 30, &mut down);
            assert!(!super::composite_window_into_strip(&blank, 80, 60, 140, 140, vis, 100, 140, 80, 30, &mut down));
            assert_eq!(&down[mid_off..mid_off + 4], &[20, 220, 40, 255]);

            DestroyWindow(hwnd);
            UnregisterClassW(cls.as_ptr(), hi);
            DeleteObject(br as _);
        }
    }

    #[test]
    fn frame_gp_and_alpha_blend_interleave_cleanly() {
        use std::mem::zeroed;
        use std::ptr::null_mut;
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Gdi::*;
        use windows_sys::Win32::Graphics::GdiPlus::*;
        unsafe {
            let (mut tok, mut inp): (usize, GdiplusStartupInput) = (0, zeroed());
            inp.GdiplusVersion = 1;
            GdiplusStartup(&mut tok, &inp, null_mut());
            let mut canvas = super::CanvasDib::empty();
            let (dc, bits) = canvas.ensure(null_mut(), 64, 64).expect("canvas");
            let mut gp: *mut GpGraphics = null_mut();
            assert_eq!(GdipCreateFromHDC(dc, &mut gp), 0);
            GdipSetSmoothingMode(gp, SmoothingModeAntiAlias);
            GdipSetPixelOffsetMode(gp, PixelOffsetModeHalf);
            super::FRAME_GP.set((dc, gp));
            super::fill_a(dc, RECT { left: 4, top: 4, right: 24, bottom: 24 }, super::rgb(255, 0, 0), 255, 4);

            // Alpha-blend a green square into a different rect while FRAME_GP is live
            let (sdc, sbmp, sold, sbits) = super::create_pargb_dib(dc, 16, 16).expect("scratch");
            std::slice::from_raw_parts_mut(sbits, 16 * 16).fill(0xFF00_FF00);
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            GdiAlphaBlend(dc, 36, 36, 16, 16, sdc, 0, 0, 16, 16, blend);
            SelectObject(sdc, sold);
            DeleteObject(sbmp as _);
            DeleteDC(sdc);

            super::FRAME_GP.set((null_mut(), null_mut()));
            GdipDeleteGraphics(gp);
            let pxs = std::slice::from_raw_parts(bits, 64 * 64);
            let red_px = pxs[14 * 64 + 14];
            let green_px = pxs[44 * 64 + 44];
            assert!(((red_px >> 16) & 0xFF) > 240 && ((red_px >> 24) & 0xFF) == 255, "red_px={red_px:#x}");
            assert_eq!(green_px, 0xFF00_FF00, "green_px={green_px:#x}");
        }
    }

    #[test]
    fn activate_args_round_trip_with_spaces_and_optional_fields() {
        let cmd = super::build_activate_args(
            "OpenAI.Codex_2p2nqsd0c76g0!App",
            Some(r"C:\Users\My User\AppData\Local\Microsoft\WindowsApps\chatgpt-desktop.exe"),
            r#"--flag "val with spaces""#,
            Some(r"C:\Program Files\My Dir\"),
        );
        // Simulate CommandLineToArgvW / std::env::args splitting via Windows ShellAPI or manual verification
        assert!(cmd.contains("--activate-aumid OpenAI.Codex_2p2nqsd0c76g0!App"));
        assert!(cmd.contains(r#"--alias "C:\Users\My User\AppData\Local\Microsoft\WindowsApps\chatgpt-desktop.exe""#));
        assert!(cmd.contains(r#"--workdir "C:\Program Files\My Dir\\""#));

        let argv = vec![
            "topbar.exe".into(),
            "--activate-aumid".into(),
            "OpenAI.Codex_2p2nqsd0c76g0!App".into(),
            "--alias".into(),
            r"C:\Users\My User\AppData\Local\Microsoft\WindowsApps\chatgpt-desktop.exe".into(),
            "--args".into(),
            r#"--flag "val with spaces""#.into(),
            "--workdir".into(),
            r"C:\Program Files\My Dir\".into(),
        ];
        let parsed = super::parse_activate_args(&argv).expect("parsed request");
        assert_eq!(parsed.aumid, "OpenAI.Codex_2p2nqsd0c76g0!App");
        assert_eq!(parsed.alias.as_deref(), Some(r"C:\Users\My User\AppData\Local\Microsoft\WindowsApps\chatgpt-desktop.exe"));
        assert_eq!(parsed.args, r#"--flag "val with spaces""#);
        assert_eq!(parsed.workdir.as_deref(), Some(r"C:\Program Files\My Dir\"));

        let min_argv = vec!["topbar.exe".into(), "--activate-aumid".into(), "Pkg_123!App".into()];
        let min_parsed = super::parse_activate_args(&min_argv).expect("minimal parsed");
        assert_eq!(min_parsed.aumid, "Pkg_123!App");
        assert_eq!(min_parsed.alias, None);
        assert_eq!(min_parsed.args, "");
        assert_eq!(min_parsed.workdir, None);
    }

    #[test]
    fn icon_glyph_text_guard_rejects_normal_labels() {
        assert!(super::is_icon_glyph_text("\u{E713}"));
        assert!(super::is_icon_glyph_text("\u{E74F}"));
        assert!(!super::is_icon_glyph_text("CHS"));
        assert!(!super::is_icon_glyph_text("ENG"));
        assert!(!super::is_icon_glyph_text("中文"));
        assert!(!super::is_icon_glyph_text(""));
    }

    #[test]
    fn non_fullscreen_classes_cover_desktop_fences_and_overlays() {
        for cls in [
            "Progman",
            "WorkerW",
            "Shell_TrayWnd",
            "Shell_LightDismissOverlay",
            "Shell_InputSwitchTopLevelWindow",
            "RustExplorer",
            "RxChrome",
            "WinRustFence",
            "WinRustFenceGuide",
            "WinRustFenceEdit",
            "topbar_fly",
            "topbar_alttab",
        ] {
            assert!(super::is_non_fullscreen_class(cls), "{cls} should not trigger fullscreen hide");
        }
        for cls in ["Chrome_WidgetWin_1", "SDL_app", "UnrealWindow", "UnityWndClass"] {
            assert!(!super::is_non_fullscreen_class(cls), "{cls} should be checked normally");
        }
    }

    #[test]
    fn stationary_click_follows_its_window_after_slot_and_group_changes() {
        use super::*;
        let btn = |wins| Btn { pin: None, wins, icon: null_mut(), mon: 0 };
        BTNS.set(vec![btn(vec![]), btn(vec![77 as HWND]), btn(vec![3 as HWND, 2 as HWND]), btn(vec![8 as HWND])]);
        PRIMARY_N.set(3);
        assert_eq!(pressed_index(&DragButton::Window(2)), Some(2));
        assert_eq!(pressed_index(&DragButton::Window(8)), None);
        assert_eq!(pressed_index(&DragButton::Window(1)), None);
        PRIMARY_N.set(usize::MAX);
        BTNS.set(Vec::new());
    }

    #[test]
    fn bar_needs_recovery_catches_hidden_buried_wrong_rect_and_ulw_failure() {
        let r = (100, 1000, 800, 48);
        assert!(!super::bar_needs_recovery(true, r, r, false, true));
        assert!(super::bar_needs_recovery(false, r, r, false, true));
        assert!(super::bar_needs_recovery(true, (100, 1000, 790, 48), r, false, true));
        assert!(super::bar_needs_recovery(true, r, r, true, true));
        assert!(super::bar_needs_recovery(true, r, r, false, false));
    }

    #[test]
    #[ignore = "requires a foreground-capable interactive Windows desktop"]
    fn dock_click_rebinds_a_closed_splash_to_the_new_main_window() {
        use super::*;
        unsafe {
            let hi = GetModuleHandleW(null());
            let class = wide("Static");
            let make = |ex| {
                let w = CreateWindowExW(ex, class.as_ptr(), wide("Dock launch test").as_ptr(),
                    WS_POPUP | WS_CAPTION, 180, 180, 260, 140, null_mut(), null_mut(), hi, null());
                assert!(!w.is_null());
                ShowWindow(w, SW_SHOWNOACTIVATE);
                w
            };
            let splash = make(0);
            let main = make(0);
            // Leave a normal, activatable window behind the task so that
            // minimizing it does not hand the desktop to an unrelated app.
            let cover = make(0);
            SetWindowTextW(cover, wide("").as_ptr());
            force_fg(cover);
            assert_eq!(GetForegroundWindow(), cover);
            PINS.set(vec![Pin {
                lnk: wide("Dock launch test.lnk"), target: exe_of(main), args: String::new(),
                aumid: String::new(), icon: null_mut(),
            }]);
            BTNS.set(vec![
                Btn { pin: None, wins: vec![], icon: null_mut(), mon: 0 },
                Btn { pin: Some(0), wins: vec![splash], icon: null_mut(), mon: 0 },
            ]);
            DestroyWindow(splash);
            click(1, true, false);
            let activated = GetForegroundWindow() == main;
            force_fg(cover);
            click(1, true, false);
            let raised_again = GetForegroundWindow() == main;
            click(1, true, false);
            let minimized = IsIconic(main) != 0;
            assert_eq!(GetForegroundWindow(), cover, "test setup: minimize must reveal the cover");
            click(1, true, false);
            let restored = IsIconic(main) == 0;
            let focused = GetForegroundWindow() == main;
            DestroyWindow(cover);
            DestroyWindow(main);
            let retry = resolve_app_click(1);
            BTNS.set(Vec::new());
            PINS.set(Vec::new());
            assert_eq!(retry, Some(1), "a stale pin must still reach its launch action");
            assert!(activated, "Dock used the closed startup window instead of the new main window");
            assert!(raised_again && minimized && restored && focused, "raise={raised_again}, minimize={minimized}, restore={restored}, foreground={focused}");
        }
    }

    #[test]
    #[ignore = "requires a foreground-capable interactive Windows desktop"]
    fn dock_click_raises_the_enabled_dialog_before_first_manual_activation() {
        use super::*;
        unsafe {
            let class = wide("WinRust_Activation_Test");
            let hi = GetModuleHandleW(null());
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: hi,
                lpszClassName: class.as_ptr(),
                ..zeroed()
            });
            let make = |owner| {
                let w = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_POPUP | WS_CAPTION,
                    180, 180, 260, 140, owner, null_mut(), hi, null());
                assert!(!w.is_null());
                ShowWindow(w, SW_SHOWNOACTIVATE);
                w
            };
            let main = make(null_mut());
            let dialog = make(main);
            EnableWindow(main, 0);
            let cover = make(null_mut());
            force_fg(cover);
            assert_eq!(GetForegroundWindow(), cover);
            BTNS.set(vec![
                Btn { pin: None, wins: vec![], icon: null_mut(), mon: 0 },
                Btn { pin: None, wins: vec![main], icon: null_mut(), mon: 0 },
            ]);
            click(1, true, false);
            let activated = GetForegroundWindow() == dialog;
            let nested = make(dialog);
            EnableWindow(dialog, 0);
            force_fg(cover);
            click(1, true, false);
            let nested_activated = GetForegroundWindow() == nested;
            EnableWindow(dialog, 1);
            DestroyWindow(nested);
            EnableWindow(main, 1);
            DestroyWindow(dialog);
            DestroyWindow(cover);
            DestroyWindow(main);
            BTNS.set(Vec::new());
            assert!(nested_activated, "Dock did not find the nested dialog");
            assert!(activated, "Dock left the disabled owner's dialog behind the covering window");
        }
    }

    #[test]
    fn pargb_commit_self_heals_layered_window_surface() {
        use std::mem::zeroed;
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Gdi::*;
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        unsafe {
            let hi = GetModuleHandleW(null());
            let cls = super::wide("topbar_ulw_heal_test");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: hi,
                lpszClassName: cls.as_ptr(),
                ..zeroed()
            };
            RegisterClassW(&wc);
            let hw = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                cls.as_ptr(),
                null(),
                WS_POPUP,
                16,
                16,
                64,
                32,
                null_mut(),
                null_mut(),
                hi,
                null(),
            );
            assert!(!hw.is_null());
            // Put window into LWA_ALPHA layered mode first so the initial UpdateLayeredWindow call fails.
            SetLayeredWindowAttributes(hw, 0, 255, LWA_ALPHA);
            let sdc = GetDC(null_mut());
            let (dc, bmp, old, bits) = super::create_pargb_dib(sdc, 64, 32).expect("pargb dib");
            std::slice::from_raw_parts_mut(bits, 64 * 32).fill(0x8020_4080);
            let wr = RECT { left: 16, top: 16, right: 80, bottom: 48 };
            let ok = super::commit_pargb_frame(hw, dc, wr, 64, 32);
            assert!(ok, "commit_pargb_frame should reset WS_EX_LAYERED and succeed");
            assert!(super::LAST_ULW_OK.get());
            SelectObject(dc, old);
            DeleteObject(bmp as _);
            DeleteDC(dc);
            ReleaseDC(null_mut(), sdc);
            DestroyWindow(hw);
            UnregisterClassW(cls.as_ptr(), hi);
        }
    }
}

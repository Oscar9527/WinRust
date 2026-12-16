// Own flyouts instead of the stock Windows ones: Start (search + all apps + power), Wi-Fi, volume, battery
// (+ brightness), calendar. One popup window; what it shows depends on `Kind`.
use super::*;
use std::sync::Mutex;
use std::{
    collections::HashMap,
    sync::atomic::{AtomicI32, Ordering::Relaxed},
};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Quick,
    Audio,
    Wifi,
    Cal,
    Start,
    Menu, // right-click menu of the bar
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    VolSlide,
    BrightSlide,
    Mute,
    AudioMore,
    AudioBack,
    AudioPick(usize),
    WifiSwitch,
    Tile(u8),
    WifiMore,
    Net(usize),
    NetOff, // the connected network's Disconnect button (shown on hover)
    Ctx(u8), // an item of the Wi-Fi panel's right-click menu
    Settings(&'static str),
    Menu(u8),
    CalPrev,
    CalNext,
    CalToday,
    Note(u32), // dismiss this notification
    NoteOpen(u32), // read it in full (#339)
    NoteClear,
    App(usize), // index into the filtered list
    Power(u8),  // 0 lock, 1 sleep, 2 restart, 3 shut down
    Media(u8),  // quick settings' player: 0 previous, 1 play / pause, 2 next
    Keyboard,   // the on-screen keyboard button in the Start search field
    StartAllToggle, // switch between Win11 pinned grid and All apps list
    StartRec(usize), // recommended / frequent app card in Start
    StartUnpin(usize), // hover remove badge on Start pinned tile
    StartPinToggle(usize), // inline pin/unpin button in All apps / search rows
    StartAddFile, // "+ Add" button in Start Pinned header
}

/// The touch keyboard (TabTip), else the classic on-screen keyboard. Windows opens it by itself only for the Explorer shell.
pub fn touch_keyboard() {
    let tip = std::env::var_os("CommonProgramFiles").map(|p| std::path::PathBuf::from(p).join(r"microsoft shared\ink\TabTip.exe"));
    let exe = tip.filter(|p| p.is_file()).unwrap_or_else(|| "osk.exe".into());
    let _ = std::process::Command::new(exe).spawn();
}

struct Net {
    ssid: String,
    q: i32,
    secure: bool,
    profile: Option<String>,
    connected: bool,
    auth: i32,
    g: windows_sys::core::GUID, // the adapter that sees it
}

struct Conn {
    ssid: String,
    auth: i32,
    q: i32,
    rx: u32, // Mbps
    tx: u32,
    phy: &'static str,
}

fn auth_name(a: i32) -> &'static str {
    match a {
        1 => t!("Открытая", "Open", ja: "オープン", pt: "Aberta", zh: "开放"),
        2 => "WEP",
        3 => "WPA",
        4 => "WPA‑Personal",
        6 => "WPA2",
        7 => "WPA2‑Personal",
        8 => "WPA3",
        9 => "WPA3‑Personal",
        _ => t!("Защищено", "Secured", ja: "保護あり", pt: "Protegida", zh: "已加密"),
    }
}

fn phy_name(t: i32) -> &'static str {
    match t {
        7 => "Wi‑Fi 4",
        8 => "Wi‑Fi 5",
        10 => "Wi‑Fi 6",
        11 => "Wi‑Fi 7",
        4..=6 => "802.11a/b/g",
        _ => "Wi‑Fi",
    }
}

static APPS: Mutex<Vec<(String, Vec<u16>)>> = Mutex::new(Vec::new()); // Start menu shortcuts: (name, .lnk path)
pub static PREVIEW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false); // `--preview`: stays open without focus
static BRIGHT: AtomicI32 = AtomicI32::new(-1); // -1 = no controllable display (desktop PC)
const ROWS: usize = 7;
const START_COLS: usize = 4;
const START_ROWS: usize = 3;
const START_PAGE: usize = START_COLS * START_ROWS;

struct FlyDib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
}
impl FlyDib {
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
impl Drop for FlyDib {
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

struct FlyBackdrop {
    cap_x: i32,
    cap_y: i32,
    cap_w: i32,
    cap_h: i32,
    bw: i32,
    bh: i32,
    blur: Vec<u8>,
}

thread_local! {
    static FLY: Cell<Option<Kind>> = const { Cell::new(None) };
    static FH: Cell<HWND> = const { Cell::new(null_mut()) };
    static DEACT: Cell<(Option<Kind>, u64)> = const { Cell::new((None, 0)) }; // panel closed by losing focus, and when
    static CAL: Cell<(i32, i32)> = const { Cell::new((2026, 1)) };
    static NETS: RefCell<Vec<Net>> = const { RefCell::new(Vec::new()) };
    static CONN: RefCell<Option<Conn>> = const { RefCell::new(None) };
    static PASS: RefCell<Option<(usize, String)>> = const { RefCell::new(None) };
    static NOTE: RefCell<String> = const { RefCell::new(String::new()) };
    static CONNECTING: RefCell<Option<(String, u64)>> = const { RefCell::new(None) }; // the network being joined and since when: its row animates
    static CTX: RefCell<Option<(String, i32, i32, u64)>> = const { RefCell::new(None) }; // Wi-Fi right-click menu: network (by name: the list reorders), x, y (px), opened at
    static QUERY: RefCell<String> = const { RefCell::new(String::new()) };
    static SCROLL: Cell<usize> = const { Cell::new(0) };
    static SELALL: Cell<bool> = const { Cell::new(false) }; // Ctrl+A in the search: the next key replaces the query
    static ICONS: RefCell<HashMap<Vec<u16>, HICON>> = RefCell::new(HashMap::new()); // by path: the app list is reloaded and reordered
    static START_TILE_ICONS: RefCell<HashMap<Vec<u16>, HICON>> = RefCell::new(HashMap::new()); // 36px icons for Win11 Start tiles
    static START_ALL: Cell<bool> = const { Cell::new(false) }; // false = Win11 pinned grid + recommended; true = all apps list
    static START_GRAB: Cell<Option<(usize, (i32, i32), (i32, i32))>> = const { Cell::new(None) }; // Start grid drag: (index in pinned, down, cur)
    static IN_DIALOG: Cell<bool> = const { Cell::new(false) }; // true while GetOpenFileNameW is open so WM_ACTIVATE keeps Start open
    static SEL: Cell<usize> = const { Cell::new(0) }; // Start: the row/tile Enter opens (arrow keys move it)
    static OVER: Cell<Option<Act>> = const { Cell::new(None) };
    static DRAG: Cell<u8> = const { Cell::new(0) }; // 0 none, 1 volume slider, 2 brightness slider
    static MENU_X: Cell<i32> = const { Cell::new(0) };
    static CONFIRM: Cell<i32> = const { Cell::new(-1) };
    static FIN: Cell<(i32, i32)> = const { Cell::new((0, 0)) }; // where the open flyout rests (screen top-left of window)
    static T0: Cell<u64> = const { Cell::new(0) }; // when it started opening
    static JUST: RefCell<(String, u64)> = const { RefCell::new((String::new(), 0)) }; // the app pinned last and when: its row pulses
    static GHOST: Cell<(HWND, u64, (i32, i32))> = const { Cell::new((null_mut(), 0, (0, 0))) }; // the closing flyout: window, start, position
    static FLY_DIB: RefCell<FlyDib> = const { RefCell::new(FlyDib::empty()) };
    static GHOST_DIB: RefCell<FlyDib> = const { RefCell::new(FlyDib::empty()) };
    static FLY_BG: RefCell<Option<FlyBackdrop>> = const { RefCell::new(None) };
    static FLY_BG_REV: Cell<u64> = const { Cell::new(0) };
    static FLY_SHELL_CACHE: RefCell<FlyShellCache> = const { RefCell::new(FlyShellCache { key: 0, pixels: Vec::new() }) };
    static FLY_FONTS: Cell<([HFONT; 8], u64)> = const { Cell::new(([null_mut(); 8], 0)) };
    static FLY_ALPHA: Cell<u8> = const { Cell::new(0) };
    static FLY_DARK_BG: Cell<bool> = const { Cell::new(false) };
    static SEL_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static AUDIO_OUTS: RefCell<Vec<AudioOut>> = const { RefCell::new(Vec::new()) };
    static GHOST_START: Cell<bool> = const { Cell::new(false) };
    static GHOST_MOTION: Cell<u32> = const { Cell::new(0) };
    static GHOST_GLASS: Cell<bool> = const { Cell::new(false) };
    static FORCE_GLASS: Cell<bool> = const { Cell::new(false) };
}

struct FlyShellCache {
    key: u64,
    pixels: Vec<u32>,
}

fn fly_shell_cache_key(
    win_w: i32,
    win_h: i32,
    pad: i32,
    body_w: i32,
    body_h: i32,
    rad_bits: u32,
    dark: bool,
    clear_mode: bool,
    fin: (i32, i32),
    bg_rev: u64,
) -> u64 {
    key_of(([win_w, win_h, pad, body_w, body_h, fin.0, fin.1], (rad_bits, dark, clear_mode, bg_rev)))
}

unsafe fn fly_fonts() -> [HFONT; 8] {
    let ui = ui_face();
    let ico = winrust_common::style::icon_face();
    let key = key_of((SCALE.get().to_bits(), ui, ico));
    let (fonts, k) = FLY_FONTS.get();
    if k == key && !fonts[0].is_null() {
        return fonts;
    }
    evict_gp_font_cache();
    for &f in &fonts {
        if !f.is_null() {
            DeleteObject(f);
        }
    }
    let (face, gface) = (wide(ui), wide(ico));
    let mk = |f: &[u16], px: i32, wt: i32| CreateFontW(-sc(px), 0, 0, 0, wt, 0, 0, 0, 1, 0, 0, 5, 0, f.as_ptr());
    let next = [
        mk(&face, 13, 400),  // f_txt
        mk(&face, 12, 400),  // f_small
        mk(&gface, 16, 400), // f_glyph
        mk(&face, 16, 700),  // f_title
        mk(&face, 12, 400),  // f_tile_app
        mk(&face, 13, 600),  // f_semi
        mk(&gface, 11, 400), // f_gs
        mk(&face, 13, 600),  // f_label
    ];
    FLY_FONTS.set((next, key));
    next
}

fn fly_glass() -> bool {
    FORCE_GLASS.get() || glass() || clear()
}
fn fly_pad() -> i32 {
    if fly_glass() { sc(12) } else { 0 }
}

fn dark_surface(apple_glass: bool, sampled_dark: bool) -> bool {
    !apple_glass && sampled_dark
}

fn fly_dark() -> bool {
    fly_glass() && dark_surface(glass(), FLY_DARK_BG.get())
}
fn fly_text() -> u32 {
    if fly_dark() { rgb(248, 250, 255) } else if fly_glass() { rgb(20, 24, 34) } else { pal().text }
}
fn fly_dim() -> u32 {
    if fly_dark() { rgb(204, 214, 230) } else if fly_glass() { rgb(78, 90, 112) } else { pal().dim }
}
fn fly_accent() -> u32 {
    if fly_dark() { rgb(64, 167, 227) } else if fly_glass() { rgb(20, 91, 190) } else { pal().accent }
}
fn tile_tint(id: u8) -> u32 {
    match id {
        0 => rgb(42, 171, 238),
        1 => rgb(52, 120, 246),
        2 => rgb(255, 149, 0),
        3 => rgb(48, 176, 199),
        4 => rgb(52, 199, 89),
        5 => rgb(175, 82, 222),
        6 => rgb(48, 209, 88),
        7 => rgb(108, 99, 255),
        _ => rgb(90, 200, 250),
    }
}
fn win_dims(k: Kind) -> (i32, i32) {
    let pad = fly_pad();
    (sc(size(k).0) + 2 * pad, sc(size(k).1) + 2 * pad)
}

fn shift(rc: RECT, d: i32) -> RECT {
    RECT { left: rc.left + d, top: rc.top + d, right: rc.right + d, bottom: rc.bottom + d }
}

unsafe fn commit_fly_dib(hw: HWND, pos: Option<POINT>, dib: &FlyDib, alpha: u8) {
    if dib.dc.is_null() || dib.w <= 0 || dib.h <= 0 {
        return;
    }
    let mut pt = pos.unwrap_or_default();
    let mut sz = SIZE { cx: dib.w, cy: dib.h };
    let mut src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: AC_SRC_ALPHA as u8 };
    UpdateLayeredWindow(hw, null_mut(), if pos.is_some() { &mut pt } else { null_mut() }, &mut sz, dib.dc, &mut src, 0, &blend, ULW_ALPHA);
}

unsafe fn capture_fly_backdrop(fx: i32, fy: i32, fw: i32, fh: i32) {
    if !fly_glass() || fw <= 0 || fh <= 0 {
        FLY_BG.with_borrow_mut(|b| *b = None);
        return;
    }
    let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN).max(1), GetSystemMetrics(SM_CYSCREEN).max(1));
    let _ = with_blurred_wallpaper(sw, sh, |_, _, _| ());
    let bw = (fw / 2).max(1) as usize;
    let bh = (fh / 2).max(1) as usize;
    let mut down = Vec::new();
    {
        let wall = WALL_RAW.lock().unwrap().clone();
        fill_strip_from_wall(wall.as_deref(), fx, fy, fw, fh, bw, bh, &mut down);
    }
    if glass() {
        let windows = collect_overlapping_windows(fx, fy, fw, fh);
        let mut pdc: HDC = null_mut();
        let mut pbmp: HBITMAP = null_mut();
        let mut pold: HGDIOBJ = null_mut();
        let mut pw_w = 0;
        let mut pw_h = 0;
        let mut pbits: *mut u32 = null_mut();
        for (w, wr, fr) in windows.into_iter().take(3) {
            let ww = wr.right - wr.left;
            let wh = wr.bottom - wr.top;
            if ww <= 0 || wh <= 0 || ww > 8192 || wh > 8192 {
                continue;
            }
            if pdc.is_null() || pw_w != ww || pw_h != wh {
                if !pdc.is_null() {
                    SelectObject(pdc, pold);
                    DeleteObject(pbmp as _);
                    DeleteDC(pdc);
                    pdc = null_mut();
                }
                if let Some((dc, bmp, old, bits)) = create_pargb_dib(null_mut(), ww, wh) {
                    pdc = dc;
                    pbmp = bmp;
                    pold = old;
                    pbits = bits;
                    pw_w = ww;
                    pw_h = wh;
                } else {
                    continue;
                }
            }
            let y0 = (fr.top.max(fy) - wr.top).clamp(0, wh);
            let y1 = (fr.bottom.min(fy + fh) - wr.top).clamp(y0, wh);
            if y1 > y0 {
                std::ptr::write_bytes(pbits.add((y0 * ww) as usize), 0, ((y1 - y0) * ww) as usize);
            }
            if windows_sys::Win32::Storage::Xps::PrintWindow(w, pdc, 2) == 0 {
                continue;
            }
            let win_pxs = std::slice::from_raw_parts(pbits, (ww * wh) as usize);
            let _ = composite_window_into_strip(win_pxs, ww, wh, wr.left, wr.top, fr, fx, fy, bw, bh, &mut down);
        }
        if !pdc.is_null() {
            SelectObject(pdc, pold);
            DeleteObject(pbmp as _);
            DeleteDC(pdc);
        }
    }
    let mut blur = Vec::new();
    let mut tmp = Vec::new();
    box_blur_rgba_into(&down, bw, bh, 14, &mut blur, &mut tmp);
    boost_vibrancy_bgra(&mut blur, 1.35, 0.0);
    let mut luma_sum = 0.0f64;
    let mut luma_cnt = 0usize;
    for px in blur.chunks_exact(4).step_by(4) {
        luma_sum += 0.2126 * px[2] as f64 + 0.7152 * px[1] as f64 + 0.0722 * px[0] as f64;
        luma_cnt += 1;
    }
    let avg_luma = if luma_cnt > 0 { luma_sum / luma_cnt as f64 } else { 200.0 };
    FLY_DARK_BG.set(avg_luma < 145.0);
    FLY_BG_REV.set(FLY_BG_REV.get().wrapping_add(1).max(1));
    FLY_BG.with_borrow_mut(|slot| {
        *slot = Some(FlyBackdrop {
            cap_x: fx,
            cap_y: fy,
            cap_w: fw,
            cap_h: fh,
            bw: bw as i32,
            bh: bh as i32,
            blur,
        });
    });
}

unsafe fn paint_fly_glass_shell(bits: *mut u32, win_w: i32, win_h: i32, pad: i32, body_w: i32, body_h: i32, rad: f32) {
    if bits.is_null() || win_w <= 0 || win_h <= 0 || body_w <= 0 || body_h <= 0 {
        return;
    }
    let pxs = std::slice::from_raw_parts_mut(bits, (win_w * win_h) as usize);
    let dark = fly_dark();
    let clear_mode = clear();
    let fin = FIN.get();
    let bg_rev = FLY_BG_REV.get();
    let shell_key = fly_shell_cache_key(win_w, win_h, pad, body_w, body_h, rad.to_bits(), dark, clear_mode, fin, bg_rev);
    let cache_hit = FLY_SHELL_CACHE.with_borrow(|c| {
        if c.key == shell_key && c.pixels.len() == pxs.len() {
            pxs.copy_from_slice(&c.pixels);
            true
        } else {
            false
        }
    });
    if cache_hit {
        return;
    }
    pxs.fill(0);
    let (rx, ry, rw, rh) = (pad as f32, pad as f32, body_w as f32, body_h as f32);
    let sh_off_y = sc(5) as f32;
    let sh_sigma = (sc(7) as f32).max(2.5);
    let sh_peak = if dark { 0.38 } else { 0.22 };
    let start_shell = FLY.get() == Some(Kind::Start);
    let apple_glass = glass();
    let body_alpha = match (clear_mode, dark) {
        _ if start_shell => 1.0,
        _ if apple_glass => 0.95,
        (true, true) => 0.72,
        (false, true) => 0.80,
        (true, false) => 0.74,
        (false, false) => 0.82,
    };
    let refract_w = (sc(12) as f32).min(rad * 0.65);
    let refract_shift = sc(5) as f32;
    let wx = fin.0;
    let wy = fin.1;

    FLY_BG.with_borrow(|bg_slot| {
        let bg = bg_slot.as_ref().filter(|b| !b.blur.is_empty());
        for y in 0..win_h {
            let py = y as f32 + 0.5;
            let vt = ((py - ry) / rh).clamp(0.0, 1.0);
            let frost_w = if dark {
                0.26 * (1.0 - vt) + 0.36 * vt
            } else {
                0.38 * (1.0 - vt) + 0.48 * vt
            };
            let frost_w = if apple_glass { 0.90 } else if start_shell { 0.79 } else { frost_w };
            let sheen = (1.0 - vt / 0.28).clamp(0.0, 1.0);
            let sheen_add = if dark { 14.0 * sheen * sheen } else { 10.0 * sheen * sheen };
            let row = (y * win_w) as usize;
            for x in 0..win_w {
                let px_c = x as f32 + 0.5;
                let (d, nx, ny) = sdf_rounded_rect(px_c, py, rx, ry, rw, rh, rad);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                let sh_a = if d <= -sh_off_y {
                    sh_peak
                } else {
                    let (d_sh, _, _) = sdf_rounded_rect(px_c, py - sh_off_y, rx, ry, rw, rh, rad);
                    let sh_d = d_sh.max(0.0) / sh_sigma;
                    if sh_d < 3.6 { sh_peak * (-0.5 * sh_d * sh_d).exp() } else { 0.0 }
                };
                if cov <= 0.0 && sh_a <= 0.002 {
                    continue;
                }
                if cov <= 0.0 {
                    pxs[row + x as usize] = pack_pargb(0.0, 0.0, 0.0, sh_a);
                    continue;
                }
                let scr_x = wx as f32 + px_c;
                let scr_y = wy as f32 + py;
                let (sample, edge_lift) = if let Some(b) = bg {
                    let sx_scale = b.bw as f32 / b.cap_w.max(1) as f32;
                    let sy_scale = b.bh as f32 / b.cap_h.max(1) as f32;
                    if d > -refract_w && d < 0.0 {
                        let edge_t = (1.0 - (-d / refract_w)).clamp(0.0, 1.0);
                        let bend = edge_t * edge_t;
                        let shift = bend * refract_shift;
                        let disp = bend * 0.9;
                        let sx = scr_x - nx * shift;
                        let sy = scr_y - ny * shift;
                        let sr = sample_bgra_bilinear(&b.blur, b.bw, b.bh, (sx - nx * disp - b.cap_x as f32) * sx_scale, (sy - ny * disp - b.cap_y as f32) * sy_scale)[0];
                        let sg = sample_bgra_bilinear(&b.blur, b.bw, b.bh, (sx - b.cap_x as f32) * sx_scale, (sy - b.cap_y as f32) * sy_scale)[1];
                        let sb = sample_bgra_bilinear(&b.blur, b.bw, b.bh, (sx + nx * disp - b.cap_x as f32) * sx_scale, (sy + ny * disp - b.cap_y as f32) * sy_scale)[2];
                        ([sr, sg, sb], bend * if dark { 14.0 } else { 10.0 })
                    } else {
                        (
                            sample_bgra_bilinear(&b.blur, b.bw, b.bh, (scr_x - b.cap_x as f32) * sx_scale, (scr_y - b.cap_y as f32) * sy_scale),
                            0.0,
                        )
                    }
                } else if dark {
                    ([24.0f32, 34.0, 46.0], 0.0)
                } else {
                    ([240.0f32, 245.0, 252.0], 0.0)
                };
                let hash = ((x as u32).wrapping_mul(73856093) ^ (y as u32).wrapping_mul(19349663)) & 0xFF;
                let grain = (hash as f32 / 255.0 - 0.5) * 2.0;
                let base_tint = if dark { [22.0f32, 31.0, 42.0] } else { [246.0f32, 249.0, 254.0] };
                let mut r = sample[0] * (1.0 - frost_w) + base_tint[0] * frost_w + sheen_add + edge_lift + grain;
                let mut g = sample[1] * (1.0 - frost_w) + base_tint[1] * frost_w + sheen_add + edge_lift + grain;
                let mut bl = sample[2] * (1.0 - frost_w) + base_tint[2] * frost_w + sheen_add + edge_lift + grain;
                // Directional liquid glass specular rim
                let rim_band = (1.0 - (d + 0.85).abs() / 1.35).clamp(0.0, 1.0);
                if rim_band > 0.0 {
                    let ny_top = (-ny).max(0.0);
                    let nx_abs = nx.abs();
                    let ny_bot = ny.max(0.0);
                    let dir_w = (0.28 + ny_top * ny_top.sqrt().sqrt() * 0.72 + nx_abs * nx_abs.sqrt() * 0.48 + ny_bot * ny_bot.sqrt() * 0.36).min(1.0);
                    let spec = rim_band * dir_w * if dark { 0.42 } else { 0.78 };
                    r += (255.0 - r) * spec;
                    g += (255.0 - g) * spec;
                    bl += (255.0 - bl) * spec;
                    if d > -0.85 {
                        let outer_dark = (1.0 - d.abs() / 0.85).clamp(0.0, 1.0) * if dark { 0.28 } else { 0.14 };
                        r += (16.0 - r) * outer_dark;
                        g += (22.0 - g) * outer_dark;
                        bl += (34.0 - bl) * outer_dark;
                    }
                }
                let fg_a = body_alpha * cov;
                let out_a = fg_a + sh_a * (1.0 - fg_a);
                pxs[row + x as usize] = if out_a <= 0.002 {
                    0
                } else {
                    let s = fg_a / out_a;
                    pack_pargb(r * s, g * s, bl * s, out_a)
                };
            }
        }
    });
    FLY_SHELL_CACHE.with_borrow_mut(|c| {
        c.key = shell_key;
        c.pixels.clear();
        c.pixels.extend_from_slice(pxs);
    });
}

/// January..December in the UI language; Japanese and Chinese name the month by its number (see `month_title`).
fn month_name(m: i32) -> &'static str {
    [
        t!("Январь", "January", ja: "1月", pt: "Janeiro", zh: "1月"),
        t!("Февраль", "February", ja: "2月", pt: "Fevereiro", zh: "2月"),
        t!("Март", "March", ja: "3月", pt: "Março", zh: "3月"),
        t!("Апрель", "April", ja: "4月", pt: "Abril", zh: "4月"),
        t!("Май", "May", ja: "5月", pt: "Maio", zh: "5月"),
        t!("Июнь", "June", ja: "6月", pt: "Junho", zh: "6月"),
        t!("Июль", "July", ja: "7月", pt: "Julho", zh: "7月"),
        t!("Август", "August", ja: "8月", pt: "Agosto", zh: "8月"),
        t!("Сентябрь", "September", ja: "9月", pt: "Setembro", zh: "9月"),
        t!("Октябрь", "October", ja: "10月", pt: "Outubro", zh: "10月"),
        t!("Ноябрь", "November", ja: "11月", pt: "Novembro", zh: "11月"),
        t!("Декабрь", "December", ja: "12月", pt: "Dezembro", zh: "12月"),
    ][(m.clamp(1, 12) - 1) as usize]
}

/// The calendar header: "Сентябрь 2026", "2026年9月".
fn month_title(y: i32, m: i32) -> String {
    match winrust_common::lang!() {
        winrust_common::Lang::Ja | winrust_common::Lang::Zh => format!("{y}年{m}月"),
        _ => format!("{} {y}", month_name(m)),
    }
}

/// Weekday initials of the calendar's first row, Monday first.
fn weekday_initials() -> [&'static str; 7] {
    [
        t!("Пн", "Mo", ja: "月", pt: "seg", zh: "一"),
        t!("Вт", "Tu", ja: "火", pt: "ter", zh: "二"),
        t!("Ср", "We", ja: "水", pt: "qua", zh: "三"),
        t!("Чт", "Th", ja: "木", pt: "qui", zh: "四"),
        t!("Пт", "Fr", ja: "金", pt: "sex", zh: "五"),
        t!("Сб", "Sa", ja: "土", pt: "sáb", zh: "六"),
        t!("Вс", "Su", ja: "日", pt: "dom", zh: "日"),
    ]
}

// ---------- data ----------

/// Background: collects the Start menu shortcuts once.
pub fn load_apps() {
    fn walk(dir: &std::path::Path, depth: u8, out: &mut Vec<(String, Vec<u16>)>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() && depth < 4 {
                walk(&p, depth + 1, out);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                let name = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
                if !name.to_lowercase().contains("uninstall") {
                    out.push((name, wide(&p.to_string_lossy())));
                }
            }
        }
    }
    let mut v = Vec::new();
    for (var, sub) in [("ProgramData", r"Microsoft\Windows\Start Menu\Programs"), ("APPDATA", r"Microsoft\Windows\Start Menu\Programs")] {
        if let Some(b) = std::env::var_os(var) {
            walk(&PathBuf::from(b).join(sub), 0, &mut v);
        }
    }
    // Store apps (Settings, Calculator, Terminal, Photos...) have no .lnk: the shell's Apps folder lists them
    let have: std::collections::HashSet<String> = v.iter().map(|a| a.0.to_lowercase()).collect();
    for (name, id) in apps_folder() {
        let ok = id.contains('!') || id.to_lowercase().ends_with(".exe") || id.starts_with("Microsoft.Windows."); // apps, not docs / web links
        if ok && !have.contains(&name.to_lowercase()) && !name.to_lowercase().contains("uninstall") {
            v.push((name, wide(&format!(r"shell:AppsFolder\{id}"))));
        }
    }
    // the classic panels Windows' own search finds and neither list above has (#307)
    let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    for (name, file) in [
        (t!("Программы и компоненты", "Programs and Features", ja: "プログラムと機能", pt: "Programas e Recursos", zh: "程序和功能"), "appwiz.cpl"),
        (t!("Диспетчер устройств", "Device Manager", ja: "デバイス マネージャー", pt: "Gerenciador de Dispositivos", zh: "设备管理器"), "devmgmt.msc"),
        (t!("Управление дисками", "Disk Management", ja: "ディスクの管理", pt: "Gerenciamento de Disco", zh: "磁盘管理"), "diskmgmt.msc"),
        (t!("Сетевые подключения", "Network Connections", ja: "ネットワーク接続", pt: "Conexões de Rede", zh: "网络连接"), "ncpa.cpl"),
        (t!("Свойства системы", "System Properties", ja: "システムのプロパティ", pt: "Propriedades do Sistema", zh: "系统属性"), "sysdm.cpl"),
    ] {
        v.push((name.to_string(), wide(&format!(r"{sys}\System32\{file}"))));
    }
    v.sort_by_key(|a| a.0.to_lowercase());
    v.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0));
    // a row for every Start menu folder with several apps in it (#273): "group:<folder>" opens and closes it
    let mut count = std::collections::BTreeMap::<String, u32>::new();
    v.iter().filter_map(|a| group_of(&wstr(&a.1)).map(str::to_string)).for_each(|g| *count.entry(g).or_default() += 1);
    v.extend(count.into_iter().filter(|c| c.1 > 1).map(|(g, _)| { let id = wide(&format!("{GROUP}{g}")); (g, id) }));
    v.sort_by_key(|a| a.0.to_lowercase());
    *APPS.lock().unwrap() = v;
}

const GROUP: &str = "group:";
static OPEN_GROUP: Mutex<String> = Mutex::new(String::new());

/// The Start menu folder a shortcut sits in (the first one below "Programs").
fn group_of(path: &str) -> Option<&str> {
    path.split_once(r"\Start Menu\Programs\")?.1.split_once('\\').map(|p| p.0)
}

/// The list with nothing typed: `first` (the pinned apps), then loose apps and folders A to Z; the open folder's apps under it.
fn grouped(paths: &[String], first: Vec<usize>, open: &str) -> Vec<usize> {
    let has_row = |g: &str| paths.iter().any(|p| p.strip_prefix(GROUP) == Some(g));
    let mut v = first;
    let pinned = v.len();
    for i in 0..paths.len() {
        if v[..pinned].contains(&i) || group_of(&paths[i]).is_some_and(has_row) {
            continue;
        }
        v.push(i);
        if let Some(g) = paths[i].strip_prefix(GROUP).filter(|g| *g == open) {
            let own: Vec<usize> = (0..paths.len()).filter(|&k| group_of(&paths[k]) == Some(g) && !v[..pinned].contains(&k)).collect();
            v.extend(own);
        }
    }
    v
}

/// (display name, app id) of everything in the shell's Apps folder (what the Windows Start menu lists).
pub fn apps_folder() -> Vec<(String, String)> {
    use windows::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SHGetKnownFolderItem, SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING},
    };
    let mut out = vec![];
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); // this runs on its own thread
        let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) else { return out };
        let Ok(en) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
        loop {
            let mut items = [None];
            let mut got = 0u32;
            if en.Next(&mut items, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(it) = items[0].take() else { break };
            let name = |k: SIGDN| {
                it.GetDisplayName(k).ok().map(|p| {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const _));
                    s
                })
            };
            if let (Some(n), Some(id)) = (name(SIGDN_NORMALDISPLAY), name(SIGDN_PARENTRELATIVEPARSING)) {
                out.push((n, id));
            }
        }
    }
    out
}

const EN_KEYS: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,.`";
const RU_KEYS: &str = "йцукенгшщзхъфывапролджэячсмитьбюё";

/// The same keys typed in the other layout: "сркщьу" -> "chrome", "ntktuhfv" -> "телеграм".
fn flip_layout(q: &str) -> String {
    let (en, ru): (Vec<char>, Vec<char>) = (EN_KEYS.chars().collect(), RU_KEYS.chars().collect());
    q.chars().map(|c| en.iter().position(|&x| x == c).map(|i| ru[i]).or_else(|| ru.iter().position(|&x| x == c).map(|i| en[i])).unwrap_or(c)).collect()
}

/// How well an app name matches the query (both lower-case): 0 the name starts with it, 1 a word does, 2 the word
/// initials do ("vsc" = Visual Studio Code), 3 it is somewhere inside; None = no match.
fn score(name: &str, q: &str) -> Option<u8> {
    if q.is_empty() {
        return None;
    }
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
    if name.starts_with(q) {
        Some(0)
    } else if words.iter().any(|w| w.starts_with(q)) {
        Some(1)
    } else if q.chars().count() >= 2 && initials.starts_with(q) {
        Some(2)
    } else if name.contains(q) {
        Some(3)
    } else {
        None
    }
}

// ---------- apps pinned to the Start panel (persisted in topbar-start.txt; seeded once on first run) ----------

static PINNED: Mutex<Vec<String>> = Mutex::new(Vec::new()); // paths of .lnk / .exe / shell: items, in exact display order
static PINNED_INIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn pin_file() -> PathBuf {
    appdata_file("topbar-start.txt")
}

/// Parses `topbar-start.txt`: returns `(initialized, items)` distinguishing an uninitialized empty file from `# pinned`.
fn parse_pinned_text(s: &str) -> (bool, Vec<String>) {
    let mut init = false;
    let mut items = Vec::new();
    for raw in s.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line == "# pinned" {
            init = true;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        init = true;
        if !items.iter().any(|x: &String| x.eq_ignore_ascii_case(line)) {
            items.push(line.to_string());
        }
    }
    (init, items)
}

fn pinned_save(items: &[String]) {
    PINNED_INIT.store(true, Relaxed);
    let mut out = String::from("# pinned\n");
    for item in items {
        out.push_str(item);
        out.push('\n');
    }
    let f = pin_file();
    if let Some(par) = f.parent() {
        let _ = std::fs::create_dir_all(par);
    }
    let _ = std::fs::write(f, out);
}

fn pinned_load() {
    let content = std::fs::read_to_string(pin_file()).unwrap_or_default();
    let (init, items) = parse_pinned_text(&content);
    PINNED_INIT.store(init, Relaxed);
    *PINNED.lock().unwrap() = items;
}

fn wstr(w: &[u16]) -> String {
    String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())])
}

pub fn start_pinned(path: &str) -> bool {
    PINNED.lock().unwrap().iter().any(|p| p.eq_ignore_ascii_case(path))
}

fn move_pinned_order(list: &mut Vec<String>, from: usize, to: usize) -> bool {
    if from >= list.len() || to >= list.len() || from == to {
        return false;
    }
    let item = list.remove(from);
    list.insert(to, item);
    true
}

fn start_pin_move(from: usize, to: usize) -> bool {
    let mut p = PINNED.lock().unwrap();
    if move_pinned_order(&mut p, from, to) {
        pinned_save(&p);
        true
    } else {
        false
    }
}

fn start_pin_remove_at(idx: usize) -> bool {
    let mut p = PINNED.lock().unwrap();
    if idx < p.len() {
        p.remove(idx);
        pinned_save(&p);
        true
    } else {
        false
    }
}

fn start_pin_to_front(path: &str) -> bool {
    let mut p = PINNED.lock().unwrap();
    if let Some(pos) = p.iter().position(|x| x.eq_ignore_ascii_case(path)) {
        if pos > 0 {
            let item = p.remove(pos);
            p.insert(0, item);
            pinned_save(&p);
            return true;
        }
    }
    false
}

/// Files dropped on the open Start panel are added to it; the panel stays open and the new row pulses.
unsafe fn on_files(hw: HWND, hd: HDROP) {
    let n = DragQueryFileW(hd, u32::MAX, null_mut(), 0);
    let mut added = vec![];
    for i in 0..n {
        let len = DragQueryFileW(hd, i, null_mut(), 0) as usize;
        let mut b = vec![0u16; len + 1];
        DragQueryFileW(hd, i, b.as_mut_ptr(), b.len() as u32);
        let path = String::from_utf16_lossy(&b[..len]);
        if start_pin(&path) {
            added.push(std::path::Path::new(&path).file_stem().unwrap_or_default().to_string_lossy().to_string());
        }
    }
    DragFinish(hd);
    note(&match added.len() {
        0 => t!("Уже в Пуске", "Already in Start", ja: "すでにスタートにあります", pt: "Já está no Iniciar", zh: "已在开始菜单中").to_string(),
        1 => format!("Added to Start: {}", added[0]),
        n => format!("Added {n} items to Start"),
    });
    KillTimer(hw, 6);
    InvalidateRect(hw, null(), 0);
    force_fg(hw); // active again, so a later click elsewhere closes it as usual
}

/// Adds the app to the Start panel unless it is already there (a drop on the Start button). true = it was added.
pub fn start_pin(path: &str) -> bool {
    if start_pinned(path) {
        return false;
    }
    start_toggle(path);
    JUST.set((path.to_string(), unsafe { now_ms() }));
    true
}

pub fn is_open(k: Kind) -> bool {
    FLY.get() == Some(k)
}

pub(crate) unsafe fn invalidate_quick() {
    let hw = FH.get();
    if FLY.get() == Some(Kind::Quick) && !hw.is_null() {
        InvalidateRect(hw, null(), 0);
    }
}

pub fn any_open() -> bool {
    FLY.get().is_some()
}

/// Short status line shown at the bottom of the open panel (Start: "Added to Start: ...").
pub fn note(s: &str) {
    NOTE.set(s.to_string());
}

/// Adds the app to the Start panel, or removes it when it is already there.
pub fn start_toggle(path: &str) {
    let mut p = PINNED.lock().unwrap();
    match p.iter().position(|x| x.eq_ignore_ascii_case(path)) {
        Some(i) => drop(p.remove(i)),
        None => p.push(path.to_string()),
    }
    pinned_save(&p);
}

static EXE_GEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Programs that have no Start menu shortcut (a loose loliland.exe): asks rust-search for .exe files matching what is typed
/// and adds them to the app list, where the normal ranking picks them up. Debounced; the panel repaints when they arrive.
fn find_loose_exes(hw: HWND) {
    let q = QUERY.with_borrow(|q| q.trim().to_string());
    let gen_ = EXE_GEN.fetch_add(1, Relaxed) + 1;
    let rs = PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_default()).join(r"rs-search\rs.exe");
    if q.chars().count() < 2 || !rs.is_file() {
        return;
    }
    let hw = hw as isize;
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        if EXE_GEN.load(Relaxed) != gen_ {
            return; // typed on: a newer search is coming
        }
        // straight to the service's pipe: no rs.exe process per query (and no full disk scan when the service is down)
        let found = winrust_common::search::ask_all(&q);
        let mut apps = APPS.lock().unwrap();
        let mut added = false;
        for line in found.iter().filter(|l| l.to_lowercase().ends_with(".exe")).take(12) {
            let w = wide(line);
            if apps.iter().any(|a| a.1 == w) {
                continue;
            }
            let name = std::path::Path::new(line).file_stem().unwrap_or_default().to_string_lossy().to_string();
            apps.push((name, w));
            added = true;
        }
        drop(apps);
        if added {
            unsafe { InvalidateRect(hw as HWND, null(), 0) };
        }
    });
}

fn filtered() -> Vec<usize> {
    let q = QUERY.with_borrow(|q| q.to_lowercase());
    let mut apps = APPS.lock().unwrap();
    if q.is_empty() {
        let pinned = PINNED.lock().unwrap();
        // nothing pinned yet: every app, like Windows' "All apps" (an empty Start read as "no apps found", #72)
        // nothing typed: what the user pinned (an app that is not a Start menu shortcut joins the list on demand), then the
        // rest, so one pinned app does not hide all the others (#273)
        let v: Vec<usize> = pinned
            .iter()
            .map(|p| {
                let w = wide(p);
                apps.iter().position(|a| a.1 == w).unwrap_or_else(|| {
                    let stem = std::path::Path::new(p).file_stem().unwrap_or_default().to_string_lossy().to_string();
                    let name: String = stem.chars().take(1).flat_map(char::to_uppercase).chain(stem.chars().skip(1)).collect();
                    apps.push((name, w));
                    apps.len() - 1
                })
            })
            .collect();
        let paths: Vec<String> = apps.iter().map(|a| wstr(&a.1)).collect();
        return grouped(&paths, v, &OPEN_GROUP.lock().unwrap());
    }
    // typed in the wrong layout: those matches come after the direct ones
    let fq = flip_layout(&q);
    let mut v: Vec<(u8, u32, usize)> = apps
        .iter()
        .enumerate()
        .filter(|(_, a)| !wstr(&a.1).starts_with(GROUP))
        .filter_map(|(i, a)| {
            let n = a.0.to_lowercase();
            let s = score(&n, &q).or_else(|| score(&n, &fq).map(|s| s + 4))?;
            Some((s, u32::MAX - uses(&n), i))
        })
        .collect();
    v.sort_unstable(); // best match, then most launched, then alphabetical (the list is sorted by name)
    v.into_iter().map(|x| x.2).collect()
}

/// The built-in panel through the video driver (`\\.\LCD`, what Windows' own slider talks to): needs no admin rights and no
/// PowerShell. IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS 0x230498 answers (policy, AC %, DC %); IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS
/// 0x23049C takes the same three bytes (policy 3: both). No panel (a desktop PC) = the open fails.
fn lcd_io(code: u32, input: Option<[u8; 3]>) -> Option<[u8; 3]> {
    use windows_sys::Win32::{
        Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
        System::IO::DeviceIoControl,
    };
    unsafe {
        let h = CreateFileW(wide(r"\\.\LCD").as_ptr(), 0xC000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut());
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let (mut out, mut n) = ([0u8; 3], 0u32);
        let ok = match input {
            Some(i) => DeviceIoControl(h, code, i.as_ptr().cast(), 3, null_mut(), 0, &mut n, null_mut()),
            None => DeviceIoControl(h, code, null(), 0, out.as_mut_ptr().cast(), 3, &mut n, null_mut()),
        } != 0;
        CloseHandle(h);
        ok.then_some(out)
    }
}

fn read_brightness() {
    std::thread::spawn(|| {
        let ac = unsafe {
            let mut s: windows_sys::Win32::System::Power::SYSTEM_POWER_STATUS = zeroed();
            windows_sys::Win32::System::Power::GetSystemPowerStatus(&mut s) != 0 && s.ACLineStatus == 1
        };
        let v = lcd_io(0x23_0498, None).map(|b| if ac { b[1] } else { b[2] } as i32).filter(|v| *v <= 100).or_else(|| {
            // no answer from the driver: WMI (some panels only show up there)
            crate::wmi::int(r"root\WMI", "SELECT CurrentBrightness FROM WmiMonitorBrightness", "CurrentBrightness")
        });
        BRIGHT.store(v.unwrap_or(-1), Relaxed);
    });
}

fn set_brightness(v: i32) {
    std::thread::spawn(move || {
        let b = v.clamp(0, 100) as u8;
        if lcd_io(0x23_049C, Some([3, b, b])).is_none() {
            crate::wmi::set_brightness(b);
        }
    });
}

/// Runs `f` for every Wi-Fi adapter with one open WLAN handle.
unsafe fn for_each_wlan(mut f: impl FnMut(HANDLE, &windows_sys::core::GUID)) {
    let (mut h, mut ver) = (null_mut(), 0u32);
    if WlanOpenHandle(2, null(), &mut ver, &mut h) != 0 {
        return;
    }
    let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
    if WlanEnumInterfaces(h, null(), &mut list) == 0 {
        let l = &*list;
        for i in 0..l.dwNumberOfItems as usize {
            f(h, &(*l.InterfaceInfo.as_ptr().add(i)).InterfaceGuid);
        }
        WlanFreeMemory(list as *const _);
    }
    WlanCloseHandle(h, null());
}

/// Runs `f` with an open WLAN handle for the adapter `g`.
unsafe fn with_iface<T>(g: &windows_sys::core::GUID, f: impl FnOnce(HANDLE, &windows_sys::core::GUID) -> T) -> Option<T> {
    let (mut h, mut ver) = (null_mut(), 0u32);
    if WlanOpenHandle(2, null(), &mut ver, &mut h) != 0 {
        return None;
    }
    let r = f(h, g);
    WlanCloseHandle(h, null());
    Some(r)
}

/// The visible networks and the current connection of one adapter.
/// Windows 11 24H2 hides the networks around while location access is off for desktop apps (#279).
static NO_ACCESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

unsafe fn read_one(h: HANDLE, g: &windows_sys::core::GUID) -> (Vec<Net>, Option<Conn>) {
    {
        let mut out: Vec<Net> = Vec::new();
        let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = null_mut();
        let err = WlanGetAvailableNetworkList(h, g, 0, null(), &mut list);
        NO_ACCESS.store(err == ERROR_ACCESS_DENIED, Relaxed);
        if err == 0 {
            let l = &*list;
            for i in 0..l.dwNumberOfItems as usize {
                let n = &*l.Network.as_ptr().add(i);
                let ssid = String::from_utf8_lossy(&n.dot11Ssid.ucSSID[..n.dot11Ssid.uSSIDLength as usize]).to_string();
                if ssid.is_empty() {
                    continue;
                }
                let pn = String::from_utf16_lossy(&n.strProfileName[..n.strProfileName.iter().position(|&c| c == 0).unwrap_or(0)]);
                let net = Net { ssid, q: n.wlanSignalQuality as i32, secure: n.bSecurityEnabled != 0, profile: (n.dwFlags & 2 != 0 && !pn.is_empty()).then_some(pn), connected: n.dwFlags & 1 != 0, auth: n.dot11DefaultAuthAlgorithm as i32, g: *g };
                match out.iter_mut().find(|o| o.ssid == net.ssid) {
                    Some(o) if o.q < net.q => *o = net,
                    Some(_) => {}
                    None => out.push(net),
                }
            }
            WlanFreeMemory(list as *const _);
        }
        out.sort_by_key(|n| (!n.connected, -n.q));
        let (mut size, mut data) = (0u32, null_mut());
        let conn = (WlanQueryInterface(h, g, wlan_intf_opcode_current_connection, null(), &mut size, &mut data, null_mut()) == 0).then(|| {
            let at = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
            let a = &at.wlanAssociationAttributes;
            let ssid = String::from_utf8_lossy(&a.dot11Ssid.ucSSID[..a.dot11Ssid.uSSIDLength as usize]).to_string();
            let c = Conn { ssid, auth: at.wlanSecurityAttributes.dot11AuthAlgorithm as i32, q: a.wlanSignalQuality as i32, rx: a.ulRxRate / 1000, tx: a.ulTxRate / 1000, phy: phy_name(a.dot11PhyType as i32) };
            WlanFreeMemory(data);
            c
        });
        // the network we are on can be missing from the scan list (hidden / not rescanned yet): show it anyway
        if let Some(c) = &conn {
            match out.iter().position(|n| n.ssid == c.ssid) {
                Some(i) => {
                    out[i].connected = true;
                    out.swap(0, i);
                }
                None => out.insert(0, Net { ssid: c.ssid.clone(), q: c.q, secure: c.auth != 1, profile: Some(c.ssid.clone()), connected: true, auth: c.auth, g: *g }),
            }
        }
        (out, conn)
    }
}

unsafe fn read_nets() {
    let mut nets: Vec<Net> = vec![];
    let mut conn: Option<Conn> = None;
    for_each_wlan(|h, g| {
        let (o, c) = read_one(h, g);
        for n in o {
            // one entry per network: the adapter that is connected to it, else the one with the better signal
            match nets.iter_mut().find(|x| x.ssid == n.ssid) {
                Some(x) if (n.connected && !x.connected) || (!x.connected && x.q < n.q) => *x = n,
                Some(_) => {}
                None => nets.push(n),
            }
        }
        if conn.is_none() {
            conn = c;
        }
    });
    nets.sort_by_key(|n| (!n.connected, -n.q));
    nets.truncate(7);
    NETS.set(nets);
    CONN.set(conn);
    // the joining animation ends when the network shows up as connected, or gives up after 25 s
    let on = NETS.with_borrow(|n| n.iter().find(|n| n.connected).map(|n| n.ssid.clone()));
    if let Some((ssid, t0)) = CONNECTING.with_borrow(|c| c.clone()) {
        if on.as_deref() == Some(ssid.as_str()) {
            CONNECTING.set(None);
            NOTE.set(String::new());
        } else if now_ms().saturating_sub(t0) > 25_000 {
            CONNECTING.set(None);
            NOTE.set(tf!("Не удалось подключиться к «{ssid}»", "Could not connect to “{ssid}”", ja: "「{ssid}」に接続できませんでした", pt: "Não foi possível conectar a “{ssid}”", zh: "无法连接到“{ssid}”"));
        }
    }
}

unsafe fn start_connecting(ssid: &str) {
    CONNECTING.set(Some((ssid.to_string(), now_ms())));
    NOTE.set(String::new());
}

/// Deletes the saved profile of `ssid` (Windows drops the connection if it is the current one).
unsafe fn forget(ssid: &str) {
    let Some(p) = NETS.with_borrow(|n| n.iter().find(|n| n.ssid == ssid).and_then(|n| n.profile.clone())) else { return };
    let w = wide(&p);
    let mut ok = false;
    for_each_wlan(|h, g| ok |= WlanDeleteProfile(h, g, w.as_ptr(), null()) == 0);
    NOTE.set(if ok { tf!("Сеть «{ssid}» забыта", "Forgot “{ssid}”", ja: "「{ssid}」を削除しました", pt: "“{ssid}” esquecida", zh: "已忘记“{ssid}”") } else { tf!("Не удалось забыть «{ssid}»", "Could not forget “{ssid}”", ja: "「{ssid}」を削除できませんでした", pt: "Não foi possível esquecer “{ssid}”", zh: "无法忘记“{ssid}”") });
    read_nets();
}

unsafe fn wifi_connect(profile: &str, g: &windows_sys::core::GUID) {
    let p = wide(profile);
    with_iface(g, |h, g| {
        let params = WLAN_CONNECTION_PARAMETERS { wlanConnectionMode: wlan_connection_mode_profile, strProfile: p.as_ptr(), pDot11Ssid: null_mut(), pDesiredBssidList: null_mut(), dot11BssType: dot11_BSS_type_any, dwFlags: 0 };
        WlanConnect(h, g, &params, null());
    });
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Saves a profile for a new network and connects. shortcut: only open and WPA/WPA2/WPA3 personal (password) networks; enterprise ones go to Windows settings.
unsafe fn wifi_join(n: &Net, pass: &str) {
    let (auth, key) = match n.auth {
        1 => ("open", String::new()),
        4 => ("WPAPSK", pass.into()),
        7 => ("WPA2PSK", pass.into()),
        _ => ("WPA3SAE", pass.into()),
    };
    let sec = if auth == "open" {
        "<authEncryption><authentication>open</authentication><encryption>none</encryption><useOneX>false</useOneX></authEncryption>".to_string()
    } else {
        format!("<authEncryption><authentication>{auth}</authentication><encryption>AES</encryption><useOneX>false</useOneX></authEncryption><sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>", esc(&key))
    };
    let name = esc(&n.ssid);
    let xml = format!("<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{name}</name><SSIDConfig><SSID><name>{name}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>auto</connectionMode><MSM><security>{sec}</security></MSM></WLANProfile>");
    let x = wide(&xml);
    let mut reason = 0u32;
    let ok = with_iface(&n.g, |h, g| WlanSetProfile(h, g, 0, x.as_ptr(), null(), 1, null_mut(), &mut reason) == 0).unwrap_or(false);
    if ok {
        wifi_connect(&n.ssid, &n.g);
        start_connecting(&n.ssid);
    } else {
        NOTE.set(t!("Не удалось сохранить сеть (неверный формат пароля?)", "Could not save the network (wrong password format?)", ja: "ネットワークを保存できませんでした (パスワードの形式が違いませんか?)", pt: "Não foi possível salvar a rede (formato de senha errado?)", zh: "无法保存网络（密码格式有误？）").into());
    }
}

// ---------- geometry ----------

const CAL_H: i32 = 340; // the month
const NOTES_H: i32 = 40 + 56 * crate::notif::ROWS as i32 + 8; // the notifications below it (#126)

/// The dismiss button of notification row `i`.
fn note_x(w: i32, i: i32) -> RECT {
    r(w - 48, CAL_H + 48 + 56 * i, w - 20, CAL_H + 76 + 56 * i)
}

fn start_skip_entry(name: &str, path: &str) -> bool {
    let low = name.to_lowercase();
    let plow = path.to_lowercase();
    if path.starts_with(GROUP) {
        return true;
    }
    low.contains("uninstall")
        || low == "accessibility"
        || low == "accessories"
        || low == "administrative tools"
        || low.contains("documentation")
        || low.contains("readme")
        || low.contains("help")
        || low.contains("application verifier")
        || low.contains("odbc")
        || low.contains("iscsi")
        || low.contains("hyper-v")
        || low.contains("windows 传真")
        || low.contains("windows 内存诊断")
        || low.contains("windows 备份")
        || low.contains("windows 安全中心")
        || low.contains("windows 管理工具")
        || low.contains("windows fax")
        || low.contains("windows memory")
        || low.contains("windows backup")
        || low.contains("windows tools")
        || low.contains("windows security")
        || plow.ends_with(".cpl")
        || plow.ends_with(".msc")
}

/// Seeds up to `limit` clean default pinned apps on first initialization, preferring existing pins, Dock pins, and frequent apps.
fn start_seed_indices(
    apps: &[(String, String)],
    pinned: &[String],
    dock_targets: &[String],
    usage_fn: impl Fn(&str) -> u32,
    limit: usize,
) -> Vec<usize> {
    let mut out = Vec::new();
    for p in pinned {
        if let Some(idx) = apps.iter().position(|(_, ap)| ap.eq_ignore_ascii_case(p)) {
            if !out.contains(&idx) {
                out.push(idx);
            }
        }
    }
    let mut cands: Vec<(u8, u32, usize)> = apps
        .iter()
        .enumerate()
        .filter(|(i, (name, path))| !out.contains(i) && !start_skip_entry(name, path))
        .map(|(i, (name, path))| {
            let nlow = name.to_lowercase();
            let u = usage_fn(&nlow);
            let on_dock = dock_targets.iter().any(|t| !t.is_empty() && path.eq_ignore_ascii_case(t));
            let priority = if u > 0 { 0 } else if on_dock { 1 } else if path.starts_with("shell:") { 2 } else { 3 };
            (priority, u32::MAX - u, i)
        })
        .collect();
    cands.sort_unstable();
    for (_, _, i) in cands {
        if out.len() >= limit {
            break;
        }
        out.push(i);
    }
    out
}

/// Resolves user-pinned paths strictly in `PINNED` order without automatic backfilling.
fn resolve_pinned_indices(apps: &[(String, String)], pinned: &[String]) -> Vec<usize> {
    let mut out = Vec::new();
    for p in pinned {
        if let Some(idx) = apps.iter().position(|(_, ap)| ap.eq_ignore_ascii_case(p)) {
            if !out.contains(&idx) {
                out.push(idx);
            }
        }
    }
    out
}

/// Logical `(left, top, right, bottom)` of Start pinned grid slot `slot_i` (`0..START_PAGE`).
fn start_slot_rect(slot_i: usize) -> (i32, i32, i32, i32) {
    let col = (slot_i % START_COLS) as i32;
    let row = (slot_i / START_COLS) as i32;
    let left = 24 + col * 96;
    let top = 108 + row * 96;
    (left, top, left + 90, top + 90)
}

/// True when Start grid drag moved far enough to count as a reorder rather than a launch click.
fn start_dragging(g: (usize, (i32, i32), (i32, i32))) -> bool {
    (g.2.0 - g.1.0).abs().max((g.2.1 - g.1.1).abs()) > sc(6)
}

/// Returns the valid index in `PINNED` (`scroll + slot_i < count`) beneath client coordinates `(mx, my)`.
fn start_slot_under(mx: i32, my: i32, count: usize, scroll: usize) -> Option<usize> {
    if count == 0 || mx < sc(18) || mx > sc(408) || my < sc(104) || my > sc(396) {
        return None;
    }
    for slot_i in 0..START_PAGE {
        let idx = scroll + slot_i;
        if idx >= count {
            break;
        }
        let (l, t, rr, b) = start_slot_rect(slot_i);
        if mx >= sc(l - 4) && mx < sc(rr + 4) && my >= sc(t - 4) && my < sc(b + 4) {
            return Some(idx);
        }
    }
    let col = ((mx - sc(24)) / sc(96)).clamp(0, START_COLS as i32 - 1) as usize;
    let row = ((my - sc(108)) / sc(96)).clamp(0, START_ROWS as i32 - 1) as usize;
    let idx = scroll + row * START_COLS + col;
    if idx < count { Some(idx) } else { Some(count - 1) }
}

/// Pick up to four apps for the frequent column, excluding pinned items.
fn start_recommended_indices(
    apps: &[(String, String)],
    exclude: &[usize],
    usage_fn: impl Fn(&str) -> u32,
) -> Vec<usize> {
    let mut ranked: Vec<(u8, u32, usize)> = apps
        .iter()
        .enumerate()
        .filter(|(i, (name, path))| !start_skip_entry(name, path) && !exclude.contains(i))
        .map(|(i, (name, _))| {
            let u = usage_fn(&name.to_lowercase());
            (if u > 0 { 0 } else { 1 }, u32::MAX - u, i)
        })
        .collect();
    ranked.sort_unstable();
    let mut out: Vec<usize> = ranked.into_iter().take(4).map(|x| x.2).collect();
    if out.len() < 4 {
        for &i in exclude {
            if out.len() >= 4 {
                break;
            }
            if !out.contains(&i) {
                out.push(i);
            }
        }
    }
    out
}

fn start_grid_move(cur: usize, len: usize, cols: usize, vk: u32) -> usize {
    if len == 0 || cols == 0 {
        return 0;
    }
    let cur = cur.min(len - 1);
    match vk as u16 {
        VK_LEFT => cur.saturating_sub(1),
        VK_RIGHT => (cur + 1).min(len - 1),
        VK_UP => cur.saturating_sub(cols),
        VK_DOWN => (cur + cols).min(len - 1),
        _ => cur,
    }
}

fn start_view_is_grid() -> bool {
    !START_ALL.get() && QUERY.with_borrow(|q| q.is_empty())
}

fn start_pinned_list() -> Vec<usize> {
    let mut apps = APPS.lock().unwrap();
    if !PINNED_INIT.load(Relaxed) && !apps.is_empty() {
        let pairs: Vec<(String, String)> = apps.iter().map(|(n, p)| (n.clone(), wstr(p))).collect();
        let dock_targets: Vec<String> = PINS.with_borrow(|p| p.iter().map(|x| x.target.clone()).collect());
        let seed_idx = start_seed_indices(&pairs, &[], &dock_targets, uses, 12);
        let seed_paths: Vec<String> = seed_idx.into_iter().filter_map(|i| pairs.get(i).map(|x| x.1.clone())).collect();
        let mut pinned = PINNED.lock().unwrap();
        if !PINNED_INIT.load(Relaxed) {
            *pinned = seed_paths;
            pinned_save(&pinned);
        }
    }
    let pinned = PINNED.lock().unwrap();
    for p in pinned.iter() {
        let w = wide(p);
        if !apps.iter().any(|a| a.1 == w) {
            let stem = std::path::Path::new(p).file_stem().unwrap_or_default().to_string_lossy().to_string();
            let name: String = stem.chars().take(1).flat_map(char::to_uppercase).chain(stem.chars().skip(1)).collect();
            apps.push((name, w));
        }
    }
    let pairs: Vec<(String, String)> = apps.iter().map(|(n, p)| (n.clone(), wstr(p))).collect();
    resolve_pinned_indices(&pairs, &pinned)
}

fn start_recommended_list() -> Vec<usize> {
    let pinned = start_pinned_list();
    let apps = APPS.lock().unwrap();
    let pairs: Vec<(String, String)> = apps.iter().map(|(n, p)| (n.clone(), wstr(p))).collect();
    start_recommended_indices(&pairs, &pinned, uses)
}

fn active_start_list() -> Vec<usize> {
    if start_view_is_grid() {
        start_pinned_list()
    } else {
        filtered()
    }
}

const QUICK_W: i32 = 376;

fn audio_rows_h() -> i32 {
    let rows = AUDIO_OUTS.with_borrow(|l| l.len().clamp(1, 6) as i32);
    58 + rows * 52 + 130
}

fn size(k: Kind) -> (i32, i32) {
    match k {
        Kind::Quick => (QUICK_W, SL_TOP + 20 + SL_ROW * sliders() + MEDIA_H + 16),
        Kind::Audio => (QUICK_W, audio_rows_h()),
        Kind::Cal => (330, CAL_H + NOTES_H),
        Kind::Wifi => (360, wifi_rows().2),
        Kind::Start => (704, 464),
        Kind::Menu => (MW, menu_rows().1),
    }
}

/// Wi-Fi panel rows in logical px: (top, bottom) per network (the connected one is a taller card),
/// y of the "Other networks" label, and the panel height.
fn wifi_rows() -> (Vec<(i32, i32)>, Option<i32>, i32) {
    NETS.with_borrow(|n| {
        let (mut y, mut rows, mut label) = (64, vec![], None);
        for net in n.iter() {
            if net.connected {
                rows.push((y, y + 60));
                y += 74;
            } else {
                if label.is_none() {
                    label = Some(y);
                    y += 26;
                }
                rows.push((y, y + 46));
                y += 46;
            }
        }
        (rows, label, y + if n.is_empty() { 70 } else { 10 } + 44)
    })
}

/// Quick settings: how many slider rows (volume, plus brightness on a laptop).
const TILES: u8 = 9; // a 3x3 grid

// the tiles can be dragged into another order (#166)
thread_local! {
    static ORDER: Cell<Option<[u8; TILES as usize]>> = const { Cell::new(None) }; // tile ids by place, read on first use
    // the tile the button went down on, where it went down and where the pointer is now (client px)
    static TILE_GRAB: Cell<Option<(u8, (i32, i32), (i32, i32))>> = const { Cell::new(None) };
    static TILE_POS: Cell<[(f32, f32); TILES as usize]> = const { Cell::new([(0.0, 0.0); TILES as usize]) }; // where each is drawn, unscaled
    static TILE_T: Cell<u64> = const { Cell::new(0) }; // when they were last drawn
}

fn order_file() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(r"WinRust\tiles.txt")
}

/// The saved order; unknown and repeated ids are skipped and tiles it does not name follow in their usual order.
fn parse_order(s: &str) -> [u8; TILES as usize] {
    let mut v: Vec<u8> = vec![];
    for id in s.split_whitespace().filter_map(|w| w.parse().ok()).chain(0..TILES) {
        if id < TILES && !v.contains(&id) {
            v.push(id);
        }
    }
    std::array::from_fn(|i| v[i])
}

/// The dragged tile takes the target's place; the ones in between move up.
fn moved(mut o: [u8; TILES as usize], tile: u8, onto: u8) -> [u8; TILES as usize] {
    let at = |id: u8| o.iter().position(|&x| x == id);
    if let (Some(a), Some(b)) = (at(tile), at(onto)) {
        if a < b { o[a..=b].rotate_left(1) } else { o[b..=a].rotate_right(1) }
    }
    o
}

fn order() -> [u8; TILES as usize] {
    ORDER.get().unwrap_or_else(|| {
        let o = parse_order(&std::fs::read_to_string(order_file()).unwrap_or_default());
        ORDER.set(Some(o));
        o
    })
}

fn set_order(o: [u8; TILES as usize]) {
    ORDER.set(Some(o));
    let f = order_file();
    let _ = f.parent().map(std::fs::create_dir_all);
    let _ = std::fs::write(f, o.map(|i| i.to_string()).join(" "));
}

/// Telegram Bento slot bounds `(left, top, right, bottom)` in logical px for slot place `p in 0..9`.
fn slot_rect(p: usize) -> (i32, i32, i32, i32) {
    match p {
        0 => (16, 56, 182, 124),
        1 => (194, 56, 360, 124),
        2..=5 => {
            let l = 20 + 84 * (p as i32 - 2);
            (l, 140, l + 84, 210)
        }
        _ => {
            let l = 20 + 112 * (p as i32 - 6);
            (l, 218, l + 112, 288)
        }
    }
}

/// Slot index `0..9` currently occupied by tile `id`.
fn tile_place(id: u8) -> usize {
    order().iter().position(|&x| x == id).unwrap_or(0)
}

/// Logical bounds `(left, top, right, bottom)` of tile `id`.
fn tile_rect(id: u8) -> (i32, i32, i32, i32) {
    slot_rect(tile_place(id))
}

/// Logical RECT for the tile's corner "more" chevron button, matching Hero vs compact tile geometry.
fn more_rect(id: u8) -> Option<RECT> {
    let _ = more(id)?;
    let p = tile_place(id);
    let (l, t, rr, _) = slot_rect(p);
    if p < 2 {
        Some(r(rr - 34, t + 22, rr - 10, t + 46))
    } else {
        let cx = (l + rr) / 2;
        Some(r(cx + 9, t + 4, cx + 27, t + 22))
    }
}

/// The tile whose place is under client point `x, y`.
fn tile_under(x: i32, y: i32) -> Option<u8> {
    (0..TILES).find(|&i| {
        let (l, t, rr, b) = tile_rect(i);
        let rc = r(l, t, rr, b);
        x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
    })
}

/// The pointer went far enough from where the button went down for a drag, not a click.
fn dragging(g: (u8, (i32, i32), (i32, i32))) -> bool {
    let (_, (dx, dy), (x, y)) = g;
    (x - dx).abs().max((y - dy).abs()) > sc(4)
}

/// One step of a glide toward `to`: frame-rate independent, about 90% of the way in 160 ms.
fn glide(from: f32, to: f32, dt: f32) -> f32 {
    if dt > 100.0 { to } else { to + (from - to) * (-dt / 70.0).exp() }
}

/// Where each tile is drawn this frame, unscaled: the dragged one under the pointer, the others gliding to the places
/// they would take if it were dropped now; after the drop it glides into its new place.
unsafe fn tiles_drawn() -> [(i32, i32); TILES as usize] {
    let now = now_ms();
    let dt = now.saturating_sub(TILE_T.replace(now)) as f32; // a long gap (the panel just opened) snaps them in place
    let grab = TILE_GRAB.get().filter(|&g| dragging(g));
    let o = match grab {
        Some((t, _, (x, y))) => tile_under(x, y).map_or(order(), |u| moved(order(), t, u)),
        None => order(),
    };
    let mut pos = TILE_POS.get();
    for (id, p) in pos.iter_mut().enumerate() {
        let to = match grab {
            Some((t, (dx, dy), (x, y))) if t as usize == id => {
                let (l, tp, _, _) = tile_rect(t);
                let s = sc(100) as f32 / 100.0;
                (l as f32 + (x - dx) as f32 / s, tp as f32 + (y - dy) as f32 / s)
            }
            _ => {
                let (l, tp, _, _) = slot_rect(o.iter().position(|&x| x as usize == id).unwrap_or(0));
                (l as f32, tp as f32)
            }
        };
        if grab.is_some_and(|g| g.0 as usize == id) {
            *p = to;
        } else {
            *p = (glide(p.0, to.0, dt), glide(p.1, to.1, dt));
            if (p.0 - to.0).abs() > 0.3 || (p.1 - to.1).abs() > 0.3 {
                BUSY.set(true);
            } else {
                *p = to;
            }
        }
    }
    TILE_POS.set(pos);
    pos.map(|(x, y)| (x.round() as i32, y.round() as i32))
}
const SL_TOP: i32 = 306; // top of the Telegram-style sliders card (12px under Group 2 card at y=294)
const SL_ROW: i32 = 58; // each slider block: header row + slim capsule bar
const MEDIA_H: i32 = 66; // player card height

/// The player card: under the sliders card.
fn media_card(w: i32) -> RECT {
    let t = SL_TOP + 20 + SL_ROW * sliders();
    r(16, t, w - 16, t + MEDIA_H)
}

fn sliders() -> i32 {
    if BRIGHT.load(Relaxed) >= 0 { 2 } else { 1 }
}

const CTX_W: i32 = 196; // right-click menu width, logical px
const CTX_ROW: i32 = 34;

/// The right-click menu's items for a network: (label, what it does: 0 connect, 1 disconnect, 2 forget, 3 known networks).
fn ctx_items(ssid: &str) -> Vec<(&'static str, u8)> {
    NETS.with_borrow(|n| {
        let Some(n) = n.iter().find(|n| n.ssid == ssid) else { return vec![] };
        let mut v = vec![if n.connected { (t!("Отключиться", "Disconnect", ja: "切断", pt: "Desconectar", zh: "断开连接"), 1) } else { (t!("Подключиться", "Connect", ja: "接続", pt: "Conectar", zh: "连接"), 0) }];
        if n.profile.is_some() {
            v.push((t!("Забыть сеть", "Forget network", ja: "ネットワークを削除", pt: "Esquecer rede", zh: "忘记网络"), 2));
        }
        v.push((t!("Известные сети…", "Known networks…", ja: "既知のネットワーク…", pt: "Redes conhecidas…", zh: "已知网络…"), 3));
        v
    })
}

fn ctx_rects() -> Vec<(RECT, Act)> {
    CTX.with_borrow(|c| match c {
        Some((ssid, x, y, _)) => (0..ctx_items(ssid).len() as i32).map(|j| (RECT { left: x + sc(6), top: y + sc(6 + CTX_ROW * j), right: x + sc(CTX_W - 6), bottom: y + sc(6 + CTX_ROW * (j + 1)) }, Act::Ctx(j as u8))).collect(),
        None => vec![],
    })
}

fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
    RECT { left: sc(l), top: sc(t), right: sc(rr), bottom: sc(b) }
}

/// The tile's corner button: Wi-Fi's network list, the settings pages of Bluetooth and the hotspot.
fn more(tile: u8) -> Option<Act> {
    match tile {
        0 => Some(Act::WifiMore),
        1 => Some(Act::Settings("ms-settings:bluetooth")),
        6 => Some(Act::Settings("ms-settings:network-mobilehotspot")),
        _ => None,
    }
}

fn rects(k: Kind) -> Vec<(RECT, Act)> {
    let (w, h) = size(k);
    match k {
        Kind::Quick => {
            let mut v = vec![];
            for i in 0..TILES {
                let (tl, tt, tr, tb) = tile_rect(i);
                v.push((r(tl, tt, tr, tb), Act::Tile(i)));
                if let (Some(a), Some(mr)) = (more(i), more_rect(i)) {
                    v.push((mr, a));
                }
            }
            let mc = media_card(w);
            for j in 0..3u8 {
                let x = mc.right - sc(12 + 34 * (3 - j as i32));
                v.push((RECT { left: x, top: mc.top + sc(18), right: x + sc(30), bottom: mc.top + sc(48) }, Act::Media(j)));
            }
            let mut y = SL_TOP + 4;
            if BRIGHT.load(Relaxed) >= 0 {
                v.push((r(64, y + 24, w - 26, y + 54), Act::BrightSlide));
                y += SL_ROW;
            }
            v.push((r(26, y + 24, 56, y + 54), Act::Mute));
            v.push((r(64, y + 24, w - 72, y + 54), Act::VolSlide));
            v.push((r(w - 64, y + 25, w - 24, y + 53), Act::AudioMore));
            v.push((r(w - 48, 14, w - 16, 46), Act::Settings("ms-settings:")));
            v
        }
        Kind::Audio => {
            let mut v = vec![(r(16, 14, 48, 46), Act::AudioBack)];
            let rows = AUDIO_OUTS.with_borrow(|l| l.len().clamp(1, 6));
            for i in 0..rows {
                let top = 58 + 52 * i as i32;
                v.push((r(20, top + 3, w - 20, top + 49), Act::AudioPick(i)));
            }
            let y_sl = 58 + rows.max(1) as i32 * 52 + 12;
            v.push((r(26, y_sl + 13, 56, y_sl + 43), Act::Mute));
            v.push((r(64, y_sl + 13, w - 26, y_sl + 43), Act::VolSlide));
            let y_link = y_sl + 56 + 10;
            v.push((r(16, y_link, w - 16, y_link + 36), Act::Settings("ms-settings:sound")));
            v
        }
        Kind::Cal => {
            let mut v = vec![(r(w - 84, 10, w - 52, 42), Act::CalPrev), (r(w - 48, 10, w - 16, 42), Act::CalNext), (r(16, 10, w - 100, 42), Act::CalToday)];
            if let Some(list) = crate::notif::LIST.lock().unwrap().as_ref().filter(|l| !l.is_empty()) {
                v.push((r(w - 110, CAL_H + 6, w - 16, CAL_H + 34), Act::NoteClear));
                v.extend(list.iter().take(crate::notif::ROWS).enumerate().flat_map(|(i, n)| {
                    let top = CAL_H + 40 + 56 * i as i32;
                    [(r(14, top, w - 14, top + 50), Act::NoteOpen(n.id)), (note_x(w, i as i32), Act::Note(n.id))]
                }));
            }
            v
        }
        Kind::Wifi => {
            let rows = wifi_rows().0;
            let mut v: Vec<_> = rows.iter().enumerate().map(|(i, &(t, b))| (r(12, t, w - 12, b), Act::Net(i))).collect();
            if let Some(i) = NETS.with_borrow(|n| n.iter().position(|n| n.connected)) {
                let (t, b) = rows[i];
                v.push((r(w - 12 - 108, t + 14, w - 24, b - 14), Act::NetOff));
            }
            v.push((r(w - 58, 18, w - 16, 42), Act::WifiSwitch));
            v.push((r(12, h - 44, w - 84, h - 8), Act::Settings("ms-settings:network-wifi")));
            v.push((r(w - 80, h - 44, w - 12, h - 8), Act::Settings("ms-settings:network-vpn"))); // #340
            v.extend(ctx_rects()); // last: on top of the rows
            v
        }
        Kind::Menu => {
            menu_rows().0.into_iter().enumerate().map(|(i, (t, b))| (r(6, t, w - 6, b), Act::Menu(i as u8))).collect()
        }
        Kind::Start => {
            let mut v = vec![];
            if start_view_is_grid() {
                let pinned = start_pinned_list();
                let s = SCROLL.get();
                for slot_i in 0..START_PAGE {
                    if s + slot_i >= pinned.len() {
                        break;
                    }
                    let (left, top, right, bottom) = start_slot_rect(slot_i);
                    v.push((r(left, top, right, bottom), Act::App(s + slot_i)));
                    v.push((r(right - 22, top + 4, right - 4, top + 22), Act::StartUnpin(s + slot_i)));
                }
                let recs = start_recommended_list();
                for idx in 0..recs.len().min(4) {
                    let top = 109 + idx as i32 * 72;
                    v.push((r(438, top, w - 24, top + 62), Act::StartRec(idx)));
                }
                v.push((r(320, 72, 401, 98), Act::StartAddFile));
                v.push((r(w - 146, 18, w - 24, 60), Act::StartAllToggle));
            } else {
                let f = filtered();
                let s = SCROLL.get();
                let apps = APPS.lock().unwrap();
                for i in 0..ROWS {
                    if s + i >= f.len() {
                        break;
                    }
                    let top = 104 + 42 * i as i32;
                    v.push((r(20, top, w - 20, top + 40), Act::App(s + i)));
                    let is_group = apps.get(f[s + i]).is_some_and(|a| wstr(&a.1).starts_with(GROUP));
                    if !is_group {
                        v.push((r(w - 102, top + 7, w - 28, top + 33), Act::StartPinToggle(s + i)));
                    }
                }
                drop(apps);
                if QUERY.with_borrow(|q| q.is_empty()) {
                    v.push((r(w - 104, 69, w - 24, 95), Act::StartAllToggle));
                }
            }
            v.extend((0..4u8).map(|i| {
                let left = w - 24 - 4 * 40 + 40 * i as i32;
                (r(left, h - 47, left + 36, h - 11), Act::Power(i))
            }));
            let end = if start_view_is_grid() { w - 158 } else { w - 24 };
            v.push((r(end - 40, 22, end - 6, 56), Act::Keyboard));
            v
        }
    }
}

fn act_at(k: Kind, x: i32, y: i32) -> Option<(RECT, Act)> {
    rects(k).into_iter().rev().find(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
}

// ---------- open / close ----------

pub fn init(hi: HINSTANCE) {
    pinned_load();
    unsafe {
        let class = wide("topbar_fly");
        let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: hi, hCursor: LoadCursorW(null_mut(), IDC_ARROW), lpszClassName: class.as_ptr(), ..zeroed() };
        RegisterClassW(&wc);
    }
}

/// One row of a menu flyout: a label (with a window's icon when it stands for a window), a dim keyboard hint on the right,
/// a dot when it is the current choice, red when it destroys something, a separator line above it when `sep`.
pub struct MItem {
    pub icon: HICON,
    pub label: String,
    pub hint: std::borrow::Cow<'static, str>,
    pub on: bool,
    pub danger: bool,
    pub sep: bool,
}

impl MItem {
    pub fn new(label: impl Into<String>) -> Self {
        MItem { icon: null_mut(), label: label.into(), hint: "".into(), on: false, danger: false, sep: false }
    }
    pub fn hint(mut self, h: impl Into<std::borrow::Cow<'static, str>>) -> Self {
        self.hint = h.into();
        self
    }
    pub fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
    pub fn sep(mut self) -> Self {
        self.sep = true;
        self
    }
}

type Pick = Box<dyn FnOnce(usize)>;
thread_local! {
    static MITEMS: RefCell<Vec<MItem>> = const { RefCell::new(Vec::new()) };
    static MHEAD: RefCell<Option<(HICON, &'static str, String, String)>> = const { RefCell::new(None) }; // icon (or a glyph when null), title, subtitle
    static MPICK: RefCell<Option<Pick>> = const { RefCell::new(None) };
    static MKEYS: RefCell<(String, &'static [&'static str])> = const { RefCell::new((String::new(), &[])) };
}
const MW: i32 = 272; // menu width
const MROW: i32 = 38;
const MHEAD_H: i32 = 58;

/// Menu flyout above the bar, centered on screen x `cx`. `pick` gets the index of the chosen item (not called on cancel).
/// A right click while a menu is open replaces it.
pub fn menu(cx: i32, head: Option<(HICON, &'static str, String, String)>, items: Vec<MItem>, pick: impl FnOnce(usize) + 'static) {
    if is_open(Kind::Menu) {
        close_now();
    }
    MITEMS.set(items);
    MHEAD.set(head);
    MPICK.set(Some(Box::new(pick)));
    MKEYS.set((String::new(), &[]));
    MENU_X.set(if vert() { cx } else { cx - sc(MW) / 2 }); // along a side bar it holds the anchor y
    toggle(Kind::Menu);
}

/// Letters that pick an item of the menu just opened, by its index ("" = none, two letters = typed one after the other).
pub fn menu_keys(keys: &'static [&'static str]) {
    // shown after the name: the letters were there but nothing told which (#321)
    MITEMS.with_borrow_mut(|items| {
        for (it, k) in items.iter_mut().zip(keys).filter(|(_, k)| !k.is_empty()) {
            it.label += &format!(" ({})", k.to_uppercase());
        }
    });
    MKEYS.set((String::new(), keys));
}

/// (top, bottom) of each menu item in logical px, and the panel height.
fn menu_rows() -> (Vec<(i32, i32)>, i32) {
    let mut y = if MHEAD.with_borrow(|h| h.is_some()) { MHEAD_H + 9 } else { 6 };
    // a long menu on a small or scaled screen gets lower rows instead of running off it
    let row = MITEMS.with_borrow(|m| {
        let seps = m.iter().filter(|i| i.sep).count() as i32;
        let room = (unsafe { GetSystemMetrics(SM_CYSCREEN) } - bar_h() - sc(24)) * 100 / sc(100).max(1);
        ((room - y - 6 - 9 * seps) / (m.len() as i32).max(1)).clamp(22, MROW)
    });
    let rows = MITEMS.with_borrow(|m| {
        m.iter()
            .map(|it| {
                if it.sep {
                    y += 9;
                }
                y += row;
                (y - row, y)
            })
            .collect()
    });
    (rows, y + 6)
}

/// Right-click menu of an empty spot of the bar.
pub fn context_menu(x: i32) {
    let pu = crate::purge_installed();
    let mut items = vec![
        MItem::new(t!("Параметры Windows", "Windows Settings", ja: "Windows の設定", pt: "Configurações do Windows", zh: "Windows 设置")).hint("Win+I"),
        MItem::new(t!("Персонализация", "Personalization", ja: "個人用設定", pt: "Personalização", zh: "个性化")),
        MItem::new(t!("Диспетчер задач", "Task Manager", ja: "タスク マネージャー", pt: "Gerenciador de Tarefas", zh: "任务管理器")).hint("Ctrl+Shift+Esc").sep(),
        MItem::new(t!("Чистильщик диска", "Disk Cleaner", ja: "ディスク クリーナー", pt: "Limpador de Disco", zh: "磁盘清理")),
        MItem::new(t!("Безопасное извлечение устройств", "Safely remove hardware", ja: "ハードウェアの安全な取り外し", pt: "Remover hardware com segurança", zh: "安全删除硬件")),
        MItem::new(t!("Автоматически скрывать панель", "Auto-hide taskbar", ja: "タスクバーを自動的に隠す", pt: "Ocultar barra automaticamente", zh: "自动隐藏任务栏")).on(i18n::style::autohide()),
        MItem::new(t!("Настройки панели", "Bar settings", ja: "バーの設定", pt: "Configurações da barra", zh: "任务栏设置")),
        MItem::new(t!("Закрыть панель", "Close the bar", ja: "バーを閉じる", pt: "Fechar a barra", zh: "退出 Dock")).danger().sep(),
    ];
    if pu {
        items.insert(7, MItem::new(t!("Удалить мусор Windows (необратимо)", "Remove Windows junk (irreversible)", ja: "Windows の不要なものを削除 (元に戻せません)", pt: "Remover lixo do Windows (irreversível)", zh: "删除 Windows 垃圾文件（不可恢复）")).danger());
    }
    menu(x, None, items, move |i| unsafe {
        let i = if pu && i == 7 { 99 } else if pu && i > 7 { i - 1 } else { i };
        match i {
            0 => open(&wide("ms-settings:")),
            1 => open(&wide("ms-settings:personalization")),
            // with rtaskmgr-win32 installed this is our task manager; a full path because explorer.exe does not search PATH
            2 => open(&wide(&format!(r"{}\System32\taskmgr.exe", std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())))),
            3 => open_cleaner(),
            99 => crate::open_purge(),
            // Explorer's tray icon is gone with its taskbar; this is the dialog behind it (#303)
            4 => _ = Command::new("rundll32.exe").args(["shell32.dll,Control_RunDLL", "hotplug.dll"]).spawn(),
            5 => {
                i18n::style::set_autohide(!i18n::style::autohide());
                crate::relook(true);
            }
            6 => crate::bar_settings(),
            _ => crate::close_bar(), // quits the bar, brings the Windows taskbar back
        }
    });
}

/// Starts the fade-out of the open flyout (it stays as a ghost window until the fade ends).
pub fn close() {
    let h = FH.replace(null_mut());
    let was_start = FLY.replace(None) == Some(Kind::Start);
    if was_start { unsafe { win_reveal::close_backdrop(); } }
    START_GRAB.set(None);
    IN_DIALOG.set(false);
    if h.is_null() {
        return;
    }
    unsafe {
        repaint_bar(); // the search pill drops the typed text
        kill_ghost();
        if fly_glass() {
            FLY_DIB.with_borrow_mut(|fd| {
                GHOST_DIB.with_borrow_mut(|gd| {
                    if !fd.dc.is_null() && fd.w > 0 && fd.h > 0 {
                        std::mem::swap(&mut *fd, &mut *gd);
                        GHOST_GLASS.set(true);
                    } else {
                        GHOST_GLASS.set(false);
                    }
                });
            });
        } else {
            GHOST_GLASS.set(false);
        }
        let motion = if was_start { opt(Opt::StartMotion) } else { 0 };
        GHOST_START.set(was_start);
        GHOST_MOTION.set(motion);
        GHOST.set((h, now_ms(), FIN.get()));
        if motion == 2 { kill_ghost(); return; }
        SetWindowLongPtrW(h, GWL_EXSTYLE, GetWindowLongPtrW(h, GWL_EXSTYLE) | WS_EX_TRANSPARENT as isize);
        KillTimer(h, 1);
        KillTimer(h, 2);
        SetTimer(h, 3, 15, None);
    }
}

/// Closes without the fade (another flyout replaces it, or a fullscreen app needs the screen).
pub fn close_now() {
    close();
    unsafe { kill_ghost() };
}

// A native shell panel can arrive before or after WM_ACTIVATE. Retire both
// the live launcher and a closing animation without touching other flyouts.
pub(super) unsafe fn yield_to_shell() {
    if is_open(Kind::Start) {
        close_now();
    } else if GHOST_START.get() {
        kill_ghost();
    }
}

unsafe fn kill_ghost() {
    GHOST_START.set(false);
    GHOST_GLASS.set(false);
    let (g, _, _) = GHOST.replace((null_mut(), 0, (0, 0)));
    if !g.is_null() {
        DestroyWindow(g);
    }
}

/// One frame of a flyout fade: opening rises up from the bar while fading in, closing fades out while sinking back down.
unsafe fn anim_step(hw: HWND) {
    let now = now_ms();
    let (g, gt0, gpos) = GHOST.get();
    if hw == g {
        let t = (now.saturating_sub(gt0) as f32 / 150.0).min(1.0);
        let q = t * t;
        let gy = gpos.1 + if GHOST_MOTION.get() == 0 { (q * sc(12) as f32) as i32 } else { 0 };
        if GHOST_GLASS.get() {
            let a = ((1.0 - q) * 255.0).round().clamp(0.0, 255.0) as u8;
            GHOST_DIB.with_borrow(|gd| commit_fly_dib(hw, Some(POINT { x: gpos.0, y: gy }), gd, a));
        } else {
            SetLayeredWindowAttributes(hw, 0, ((1.0 - q) * 255.0) as u8, LWA_ALPHA);
            SetWindowPos(hw, null_mut(), gpos.0, gy, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        if t >= 1.0 {
            kill_ghost();
        }
    } else if hw == FH.get() {
        let start = is_open(Kind::Start);
        let motion = if start { opt(Opt::StartMotion) } else { 0 };
        let t = if motion == 2 { 1.0 } else { (now.saturating_sub(T0.get()) as f32 / 220.0).min(1.0) };
        let p = 1.0 - (1.0 - t).powi(3);
        let (x, y) = FIN.get();
        if start && !PREVIEW.load(Relaxed) { win_reveal::custom_backdrop(p); }
        let dy = if motion != 0 { 0 } else if start {
            // A small overshoot settles back at the exact hit-test origin.
            let tail = 1.0 - t;
            (tail * tail * (1.8 * tail - 0.8) * sc(36) as f32).round() as i32
        } else { ((1.0 - p) * sc(14) as f32).round() as i32 };
        if fly_glass() {
            let a = if t >= 1.0 { 255 } else { (p * 255.0).round().clamp(1.0, 255.0) as u8 };
            FLY_ALPHA.set(a);
            let ready = FLY.get().is_some_and(|k| {
                let (ew, eh) = win_dims(k);
                let ok = FLY_DIB.with_borrow(|fd| !fd.dc.is_null() && fd.w == ew && fd.h == eh);
                if !ok {
                    paint_hwnd_dib(hw, k);
                }
                FLY_DIB.with_borrow(|fd| {
                    if !fd.dc.is_null() && fd.w == ew && fd.h == eh {
                        commit_fly_dib(hw, Some(POINT { x, y: y + dy }), fd, a);
                        true
                    } else {
                        false
                    }
                })
            });
            if !ready {
                InvalidateRect(hw, null(), 0);
            }
        } else {
            SetLayeredWindowAttributes(hw, 0, (p * 255.0) as u8, LWA_ALPHA);
            SetWindowPos(hw, null_mut(), x, y + dy, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        if t >= 1.0 {
            KillTimer(hw, 3);
        }
    } else {
        KillTimer(hw, 3);
    }
}

/// toggle() for a click on the panel's own bar button. The click can deactivate the panel first (closing it), and a
/// plain toggle then opened it again with its animation (#140): a panel of this kind closed that way just now stays closed.
pub fn toggle_click(k: Kind) {
    let (dk, t) = DEACT.replace((None, 0));
    if dk == Some(k) && unsafe { now_ms() }.saturating_sub(t) < 400 {
        return;
    }
    toggle(k);
}

/// What is typed into Start's search while it is open: the bar's search pill shows it (#228).
pub(crate) fn typed() -> Option<String> {
    (FLY.get() == Some(Kind::Start)).then(|| QUERY.with_borrow(|q| q.clone()))
}

/// Puts the just opened Start panel over the bar's search pill, its left edge at screen `x` (#228).
pub(crate) fn move_over_pill(x: i32) {
    let (bw, bh) = (sc(size(Kind::Start).0), sc(size(Kind::Start).1));
    let pad = fly_pad();
    let bx = x.min(unsafe { GetSystemMetrics(SM_CXSCREEN) } - bw - sc(8)).max(sc(8));
    let wx = bx - pad;
    let wy = FIN.get().1;
    FIN.set((wx, wy));
    unsafe {
        if fly_glass() {
            capture_fly_backdrop(wx, wy, bw + 2 * pad, bh + 2 * pad);
            SetWindowPos(FH.get(), null_mut(), wx, wy + sc(14), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            InvalidateRect(FH.get(), null(), 0);
        } else {
            SetWindowPos(FH.get(), null_mut(), wx, wy + sc(14), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

unsafe fn repaint_bar() {
    InvalidateRect(crate::BAR.load(Relaxed) as HWND, null(), 0);
}

/// Moves the just opened panel next to another monitor's bar (`bar`, screen coordinates).
pub(crate) fn move_to_bar(k: Kind, bar: RECT, top: bool) {
    if !is_open(k) {
        return;
    }
    let (w, h) = (sc(size(k).0), sc(size(k).1));
    let pad = fly_pad();
    let bx = if k == Kind::Start { (bar.left + bar.right - w) / 2 } else { bar.right - w - sc(8) };
    let by = if top { bar.bottom + sc(8) } else { bar.top - sc(8) - h };
    let (wx, wy) = (bx - pad, by - pad);
    FIN.set((wx, wy));
    unsafe {
        if fly_glass() {
            capture_fly_backdrop(wx, wy, w + 2 * pad, h + 2 * pad);
            SetWindowPos(FH.get(), null_mut(), wx, wy + sc(14), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            InvalidateRect(FH.get(), null(), 0);
        } else {
            SetWindowPos(FH.get(), null_mut(), wx, wy + sc(14), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

pub fn toggle(k: Kind) {
    // The panel counts as open only while its window is alive: Alt+F4 (or anything else destroying the window behind our
    // back) leaves the state saying "open", and then every Win press would only "close" a dead window and never open a new
    // one — the button looks dead until the bar restarts.
    if FLY.get() == Some(k) && unsafe { IsWindow(FH.get()) } != 0 {
        return close();
    }
    // No debounce here: a Win press right after the panel closed (or while it is still fading out) must open it. The bar is
    // WS_EX_NOACTIVATE, so the click that closes the panel never comes back as a second toggle of its own.
    close();
    unsafe {
        HV.with_borrow_mut(|m| m.retain(|k, _| *k < 1_000_000)); // flyout keys are >= 1_000_000: no stale glow from the last panel
        CTX.set(None);
        QUERY.set(String::new());
        SELALL.set(false);
        START_ALL.set(false);
        SEL_ACTIVE.set(false);
        START_GRAB.set(None);
        IN_DIALOG.set(false);
        SCROLL.set(0);
        SEL.set(0);
        PASS.set(None);
        NOTE.set(String::new());
        CONFIRM.set(-1);
        OVER.set(None);
        let mut t: SYSTEMTIME = zeroed();
        GetLocalTime(&mut t);
        CAL.set((t.wYear as i32, t.wMonth as i32));
        match k {
            Kind::Wifi => {
                for_each_wlan(|h, g| _ = WlanScan(h, g, null(), null(), null()));
                read_nets();
            }
            Kind::Quick => {
                read_brightness();
                read_nets();
                AUDIO_OUTS.set(list_audio_outputs());
                crate::quick::refresh();
            }
            Kind::Audio => {
                AUDIO_OUTS.set(list_audio_outputs());
            }
            Kind::Cal => crate::notif::refresh(),
            Kind::Start => {
                pinned_load(); // the search card (rs-launcher) can add to this list from another process
                std::thread::spawn(load_apps); // apps installed since the last open show up (the panel repaints every second)
            }
            _ => {}
        }
        let (w, h) = (sc(size(k).0), sc(size(k).1));
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let x = if vert() {
            side_x(w)
        } else if dock() {
            let (bx, bw) = bar_x_w();
            let raw = match k {
                Kind::Start => if i18n::style::start_left() || i18n::style::align_left() { bx } else { bx + (bw - w) / 2 },
                Kind::Menu => MENU_X.get(),
                _ => bx + bw - w,
            };
            raw.min(sw - w - sc(8)).max(sc(8))
        } else {
            match k {
                Kind::Start => if i18n::style::start_left() || i18n::style::align_left() { sc(8) } else { (sw - w) / 2 },
                Kind::Menu => MENU_X.get().min(sw - w - sc(8)).max(sc(8)),
                _ => sw - w - sc(8),
            }
        };
        let class = wide("topbar_fly");
        // min/max, not clamp: a page taller than the screen (the bar page at 150 %) made clamp panic and the menu never
        // showed on a side bar (#271)
        let fy = if vert() && k == Kind::Menu { (MENU_X.get() - h / 2).min(GetSystemMetrics(SM_CYSCREEN) - h - sc(8)).max(sc(8)) } else { pop_y(h) }; // above the bar (below it at the top of the screen)
        let pad = fly_pad();
        let (x, fy) = if k == Kind::Start {
            let (l, t, r, b) = usable_screen();
            let bottom = if at_top() || vert() { b - sc(12) } else { b - dock_gap() - sc(106).max(bar_h() + sc(40)) };
            let top = t + if at_top() && !vert() { dock_gap() + sc(106) } else { sc(12) };
            let y = if opt(Opt::SystemStartPosition) == 0 { (t + b - h) / 2 } else if at_top() { top } else { bottom - h };
            ((l + r - w) / 2, y.min(bottom - h).max(top.min(b - h - sc(8))).max(t))
        } else { (x, fy) };
        let (win_x, win_y, win_w, win_h) = (x - pad, fy - pad, w + 2 * pad, h + 2 * pad);
        let motion = if k == Kind::Start { opt(Opt::StartMotion) } else { 0 };
        let lift = if motion == 0 { sc(if k == Kind::Start { 36 } else { 14 }) } else { 0 };
        FIN.set((win_x, win_y));
        T0.set(now_ms());
        let glass_mode = fly_glass();
        if glass_mode {
            capture_fly_backdrop(win_x, win_y, win_w, win_h);
            FLY_ALPHA.set(if PREVIEW.load(Relaxed) || motion == 2 { 255 } else { 16 });
        }
        let hw = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED, class.as_ptr(), null(), WS_POPUP, win_x, win_y + lift, win_w, win_h, null_mut(), null_mut(), GetModuleHandleW(null()), null());
        if hw.is_null() {
            if k == Kind::Start { keys(&[VK_CONTROL, VK_ESCAPE]); }
            return;
        }
        if !glass_mode {
            SetLayeredWindowAttributes(hw, 0, 0, LWA_ALPHA); // starts invisible, anim_step fades it in
            SetWindowRgn(hw, CreateRoundRectRgn(0, 0, win_w + 1, win_h + 1, rr(16), rr(16)), 1);
        }
        if k == Kind::Start {
            // accept file drops (an app dragged onto the panel is added to Start); the bar may be elevated, so lift UIPI for them
            DragAcceptFiles(hw, 1);
            for m in [WM_DROPFILES, 0x49 /* WM_COPYGLOBALDATA */, WM_COPYDATA] {
                ChangeWindowMessageFilterEx(hw, m, MSGFLT_ALLOW, null_mut());
            }
        }
        FH.set(hw);
        FLY.set(Some(k));
        if glass_mode {
            paint_hwnd_dib(hw, k);
            FLY_DIB.with_borrow(|fd| {
                commit_fly_dib(hw, Some(POINT { x: win_x, y: win_y + lift }), fd, FLY_ALPHA.get().max(1));
            });
        }
        T0.set(now_ms());
        ShowWindow(hw, SW_SHOW);
        force_fg(hw);
        if k == Kind::Start {
            place_ime(hw);
        }
        SetTimer(hw, 1, 1000, None);
        if motion == 2 || SetTimer(hw, 3, 15, None) == 0 { T0.set(now_ms().saturating_sub(220)); anim_step(hw); }
    }
}

// ---------- actions ----------

unsafe fn slide(a: Act, x: i32, rect: RECT) {
    let f = ((x - rect.left - sc(8)) as f32 / (rect.right - rect.left - sc(16)) as f32).clamp(0.0, 1.0);
    if a == Act::VolSlide {
        set_volume((f * 100.0).round() as i32);
    } else {
        BRIGHT.store(((f * 100.0) as i32).max(1), Relaxed);
    }
}

/// Wi-Fi radio on/off (the Wi-Fi tile), software radio of every adapter (first PHY of each).
unsafe fn wifi_radio(on: bool) {
    crate::quick::set_wifi(on, move || unsafe { wifi_radio_wlan(on) });
}

/// The adapter's own software radio switch (the fallback): it cannot undo what Windows' radio manager switched off.
unsafe fn wifi_radio_wlan(on: bool) {
    for_each_wlan(|h, g| {
        let s = WLAN_PHY_RADIO_STATE { dwPhyIndex: 0, dot11SoftwareRadioState: if on { dot11_radio_state_on } else { dot11_radio_state_off }, dot11HardwareRadioState: dot11_radio_state_on };
        WlanSetInterface(h, g, wlan_intf_opcode_radio_state, size_of::<WLAN_PHY_RADIO_STATE>() as u32, &s as *const _ as *const _, null());
    });
}

/// Starts app index `ai` from `APPS` and counts the launch.
unsafe fn launch_app_idx(ai: usize) -> bool {
    let Some(app) = APPS.lock().unwrap().get(ai).cloned() else { return false };
    if let Some(g) = wstr(&app.1).strip_prefix(GROUP) {
        let mut open = OPEN_GROUP.lock().unwrap();
        *open = if *open == g { String::new() } else { g.to_string() };
        InvalidateRect(FH.get(), null(), 0);
        return false; // the panel stays
    }
    if wstr(&app.1).starts_with("shell:") {
        bump_name(&app.0); // open() counts only .lnk files
    }
    open(&app.1);
    true
}

/// Starts the i-th visible Start item (either pinned grid or filtered list). false = no such row/tile.
unsafe fn launch(i: usize) -> bool {
    let Some(&ai) = active_start_list().get(i) else { return false };
    launch_app_idx(ai)
}

/// Right-click menu of app index `ai` in `APPS`: open, run as administrator, open location, pin/unpin.
unsafe fn app_menu_for_idx(hw: HWND, ai: usize, x: i32, y: i32) {
    let Some(lnk) = APPS.lock().unwrap().get(ai).map(|a| a.1.clone()) else { return };
    let m = CreatePopupMenu();
    let path = wstr(&lnk);
    if path.starts_with(GROUP) {
        DestroyMenu(m);
        return;
    }
    let file = !path.starts_with("shell:"); // Store apps have no file to run elevated or to show in a folder
    let is_pin = start_pinned(&path);
    let can_front = is_pin && PINNED.lock().unwrap().first().is_some_and(|p| !p.eq_ignore_ascii_case(&path));
    let pin_label = if is_pin { t!("Убрать из закреплённых", "Remove from Pinned", ja: "ピン留めを外す", pt: "Remover dos fixados", zh: "从已固定移除") } else { t!("Закрепить в Пуске", "Pin to Start", ja: "スタートにピン留め", pt: "Fixar no Iniciar", zh: "固定到开始菜单") };
    let menu = [
        (1, t!("Открыть", "Open", ja: "開く", pt: "Abrir", zh: "打开")),
        (2, t!("Запуск от имени администратора", "Run as administrator", ja: "管理者として実行", pt: "Executar como administrador", zh: "以管理员身份运行")),
        (3, t!("Расположение файла", "Open file location", ja: "ファイルの場所を開く", pt: "Abrir local do arquivo", zh: "打开文件所在位置")),
        (4, pin_label),
    ];
    for (id, label) in menu {
        if file || id == 1 || id == 4 {
            AppendMenuW(m, MF_STRING, id, wide(label).as_ptr());
        }
    }
    if can_front {
        AppendMenuW(m, MF_STRING, 5, wide(t!("Переместить в начало", "Move to top", ja: "先頭に移動", pt: "Mover para o início", zh: "移到最前")).as_ptr());
    }
    let mut pt = POINT { x, y };
    ClientToScreen(hw, &mut pt);
    let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hw, null());
    DestroyMenu(m);
    match cmd {
        1 => _ = launch_app_idx(ai),
        2 => {
            ShellExecuteW(null_mut(), wide("runas").as_ptr(), lnk.as_ptr(), null(), null(), SW_SHOWNORMAL);
        }
        3 => {
            let p = String::from_utf16_lossy(&lnk[..lnk.len().saturating_sub(1)]);
            winrust_common::reveal(&p);
        }
        4 => {
            start_toggle(&path);
            let max_s = start_pinned_list().len().saturating_sub(START_PAGE).div_ceil(START_COLS) * START_COLS;
            SCROLL.set(SCROLL.get().min(max_s));
            return; // stay open, the list just changed
        }
        5 => {
            start_pin_to_front(&path);
            SCROLL.set(0);
            return;
        }
        _ => return,
    }
    close();
}

/// Right-click menu of the i-th visible Start item.
unsafe fn app_menu(hw: HWND, i: usize, x: i32, y: i32) {
    let Some(&ai) = active_start_list().get(i) else { return };
    app_menu_for_idx(hw, ai, x, y);
}

unsafe fn run_act(a: Act, rect: RECT, x: i32) {
    match a {
        Act::VolSlide | Act::BrightSlide => {
            DRAG.set(if a == Act::VolSlide { 1 } else { 2 });
            SetCapture(FH.get());
            slide(a, x, rect);
        }
        Act::WifiMore => toggle(Kind::Wifi),
        Act::AudioMore => toggle(Kind::Audio),
        Act::AudioBack => toggle(Kind::Quick),
        Act::AudioPick(i) => {
            let id = AUDIO_OUTS.with_borrow(|l| l.get(i).map(|d| d.id.clone()));
            if let Some(id) = id {
                set_default_audio_output(&id);
                AUDIO_OUTS.set(list_audio_outputs());
            }
        }
        Act::WifiSwitch => wifi_radio(WIFI.get() < 0 && NETS.with_borrow(|n| n.is_empty())),
        Act::Tile(i) => match i {
            0 => wifi_radio(WIFI.get() < 0),
            5 => {
                close();
                keys(&[VK_LWIN, VK_CONTROL, b'L' as u16]); // live captions
            }
            1 => match crate::quick::bluetooth() {
                Some(on) => crate::quick::set(false, !on),
                None => {
                    // no answer from the radio list (still reading, or Windows hides it from us): do not sit silent, show Windows' page
                    crate::quick::refresh();
                    NOTE.set(t!("Нет данных о Bluetooth, открываю параметры", "No Bluetooth state, opening Settings", ja: "Bluetooth の状態を取得できません。設定を開きます", pt: "Sem estado do Bluetooth, abrindo as Configurações", zh: "无法获取蓝牙状态，正在打开设置").into());
                    open(&wide("ms-settings:bluetooth"));
                    close();
                }
            },
            2 => crate::quick::set(true, !crate::quick::airplane().unwrap_or(false)),
            3 => {
                let mut pt: POINT = zeroed();
                GetCursorPos(&mut pt);
                let (nar, mag) = (crate::quick::running("Narrator.exe"), crate::quick::running("Magnify.exe"));
                let (sticky, filter) = (crate::quick::sticky_keys(), crate::quick::filter_keys());
                let items = vec![
                    MItem::new(t!("Экранный диктор", "Narrator", ja: "ナレーター", pt: "Narrador", zh: "讲述人")).hint("Win+Ctrl+Enter").on(nar),
                    MItem::new(t!("Экранная лупа", "Magnifier", ja: "拡大鏡", pt: "Lupa", zh: "放大镜")).hint("Win +/Esc").on(mag),
                    MItem::new(t!("Залипание клавиш", "Sticky keys", ja: "固定キー機能", pt: "Teclas de Aderência", zh: "粘滞键")).on(sticky).sep(),
                    MItem::new(t!("Фильтрация ввода", "Filter keys", ja: "フィルター キー機能", pt: "Teclas de Filtro", zh: "筛选键")).on(filter),
                ];
                menu(pt.x, None, items, move |i| match i {
                    0 => keys(&[VK_LWIN, VK_CONTROL, VK_RETURN]),
                    1 => keys(if mag { &[VK_LWIN, VK_ESCAPE] } else { &[VK_LWIN, VK_OEM_PLUS] }),
                    2 => crate::quick::set_keys(false, !sticky),
                    _ => crate::quick::set_keys(true, !filter),
                });
            }
            4 => crate::quick::set_energy_saver(!crate::quick::energy_saver()),
            6 => match crate::quick::hotspot() {
                Some(on) => crate::quick::set_hotspot(!on),
                None => {
                    NOTE.set(t!("Нет подключения к интернету для раздачи, открываю параметры", "No internet connection to share, opening Settings", ja: "共有できるインターネット接続がありません。設定を開きます", pt: "Sem conexão com a internet para compartilhar, abrindo as Configurações", zh: "没有可共享的互联网连接，正在打开设置").into());
                    open(&wide("ms-settings:network-mobilehotspot"));
                    close();
                }
            },
            7 => {
                if !crate::quick::set_night_light(!crate::quick::night_light().unwrap_or(false)) {
                    open(&wide("ms-settings:nightlight")); // no state of its own yet (never set up) or an unknown layout
                    close();
                }
            }
            8 => {
                close();
                let _ = std::process::Command::new("DisplaySwitch.exe").spawn(); // Win+P's own panel; it needs no Explorer
            }
            _ => {}
        },
        Act::Media(j) => {
            if crate::quick::MEDIA.lock().unwrap().is_some() {
                crate::quick::media(j);
            }
        }
        Act::Mute => toggle_mute(),
        Act::Menu(i) => {
            close();
            if let Some(pick) = MPICK.take() {
                pick(i as usize);
            }
        }
        Act::Settings(u) => {
            open(&wide(u));
            close();
        }
        Act::Keyboard => touch_keyboard(), // the panel stays open: the keys go to its search field
        Act::CalPrev | Act::CalNext => {
            let (mut y, mut m) = CAL.get();
            m += if a == Act::CalNext { 1 } else { -1 };
            (y, m) = if m < 1 { (y - 1, 12) } else if m > 12 { (y + 1, 1) } else { (y, m) };
            CAL.set((y, m));
        }
        Act::Note(id) => crate::notif::dismiss(id),
        Act::NoteOpen(id) => crate::notif::open(id),
        Act::NoteClear => crate::notif::clear(),
        Act::CalToday => {
            let mut t: SYSTEMTIME = zeroed();
            GetLocalTime(&mut t);
            CAL.set((t.wYear as i32, t.wMonth as i32));
        }
        Act::Net(i) => {
            let n = NETS.with_borrow(|n| n.get(i).map(|n| (n.connected, n.profile.clone(), n.auth, n.secure, n.ssid.clone(), n.g)));
            let Some((connected, profile, auth, secure, ssid, iface)) = n else { return };
            if connected {
                // the card is information; its Disconnect button is the action
            } else if let Some(p) = profile {
                wifi_connect(&p, &iface);
                start_connecting(&ssid);
            } else if !secure {
                NETS.with_borrow(|l| wifi_join(&l[i], ""));
            } else if matches!(auth, 4 | 7 | 8 | 9) {
                PASS.set(Some((i, String::new())));
            } else {
                open(&wide("ms-settings:network-wifi"));
                close();
            }
        }
        Act::NetOff => {
            for_each_wlan(|h, g| _ = WlanDisconnect(h, g, null()));
            NOTE.set(t!("Отключено", "Disconnected", ja: "切断", pt: "Desconectado", zh: "已断开").into());
        }
        Act::Ctx(j) => {
            let Some((ssid, ..)) = CTX.take() else { return };
            match ctx_items(&ssid).get(j as usize).map(|i| i.1) {
                Some(0) => {
                    if let Some(i) = NETS.with_borrow(|n| n.iter().position(|n| n.ssid == ssid)) {
                        run_act(Act::Net(i), rect, x);
                    }
                }
                Some(1) => run_act(Act::NetOff, rect, x),
                Some(2) => forget(&ssid),
                Some(3) => {
                    open(&wide("ms-settings:network-wifisettings"));
                    close();
                }
                _ => {}
            }
        }
        Act::App(i) => {
            if launch(i) {
                close();
            }
        }
        Act::StartAllToggle => {
            START_ALL.set(!START_ALL.get());
            SCROLL.set(0);
            SEL.set(0);
        }
        Act::StartRec(i) => {
            if let Some(&ai) = start_recommended_list().get(i) {
                if launch_app_idx(ai) {
                    close();
                }
            }
        }
        Act::StartUnpin(i) => {
            let list = start_pinned_list();
            let removed = list
                .get(i)
                .and_then(|&ai| APPS.lock().unwrap().get(ai).map(|a| wstr(&a.1)))
                .is_some_and(|p| {
                    if start_pinned(&p) {
                        start_toggle(&p);
                        true
                    } else {
                        false
                    }
                });
            if !removed {
                start_pin_remove_at(i);
            }
            let max_s = start_pinned_list().len().saturating_sub(START_PAGE).div_ceil(START_COLS) * START_COLS;
            SCROLL.set(SCROLL.get().min(max_s));
        }
        Act::StartPinToggle(i) => {
            let list = active_start_list();
            if let Some(&ai) = list.get(i) {
                let path = APPS.lock().unwrap().get(ai).map(|a| wstr(&a.1));
                if let Some(p) = path.filter(|s| !s.starts_with(GROUP)) {
                    let was = start_pinned(&p);
                    start_toggle(&p);
                    if !was {
                        JUST.set((p, now_ms()));
                    }
                }
            }
        }
        Act::StartAddFile => {
            use windows_sys::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_NODEREFERENCELINKS, OFN_PATHMUSTEXIST, OPENFILENAMEW};
            let hw = FH.get();
            IN_DIALOG.set(true);
            SetWindowPos(hw, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            let filter: Vec<u16> = "应用与快捷方式 (*.exe;*.lnk)\0*.exe;*.lnk\0所有文件 (*.*)\0*.*\0\0".encode_utf16().collect();
            let mut file_buf = [0u16; 1024];
            let mut ofn: OPENFILENAMEW = zeroed();
            ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
            ofn.hwndOwner = hw;
            ofn.lpstrFilter = filter.as_ptr();
            ofn.lpstrFile = file_buf.as_mut_ptr();
            ofn.nMaxFile = file_buf.len() as u32;
            ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_NODEREFERENCELINKS;
            let picked = GetOpenFileNameW(&mut ofn) != 0;
            IN_DIALOG.set(false);
            if IsWindow(hw) != 0 {
                SetWindowPos(hw, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                force_fg(hw);
            }
            if picked {
                let path = wstr(&file_buf);
                if !path.is_empty() {
                    if start_pin(&path) {
                        let stem = std::path::Path::new(&path).file_stem().unwrap_or_default().to_string_lossy().to_string();
                        note(&format!("{}: {}", t!("已固定", "Pinned", ja: "ピン留め済み", pt: "Fixado", zh: "已固定"), stem));
                    } else {
                        note(t!("已经在列表中", "Already pinned", ja: "すでに固定されています", pt: "Já fixado", zh: "已经在已固定列表中"));
                    }
                }
            }
        }
        Act::Power(p) => {
            if p >= 2 && CONFIRM.get() != p as i32 {
                CONFIRM.set(p as i32); // first click only arms it
                return;
            }
            close();
            match p {
                0 => {
                    let _ = Command::new("rundll32.exe").args(["user32.dll,LockWorkStation"]).creation_flags(NO_WINDOW).spawn();
                }
                1 => {
                    // on its own thread: the call returns only after wake-up
                    std::thread::spawn(|| sleep_now());
                }
                2 => {
                    let _ = Command::new("shutdown").args(["/r", "/t", "0"]).creation_flags(NO_WINDOW).spawn();
                }
                _ => {
                    let _ = Command::new("shutdown").args(["/s", "/t", "0"]).creation_flags(NO_WINDOW).spawn();
                }
            }
        }
    }
}

pub use winrust_common::power::sleep_now;

// ---------- painting ----------

/// A slim Telegram-style 14px capsule slider with crisp 18px circular thumb and zero halo at 0%.
unsafe fn track_capsule(dc: HDC, rc: RECT, frac: f32, muted: bool) {
    let f = frac.clamp(0.0, 1.0);
    let h = sc(14);
    let top = (rc.top + rc.bottom - h) / 2;
    let bar = RECT { left: rc.left, top, right: rc.right, bottom: top + h };
    let bar_w = (bar.right - bar.left).max(h);
    let glass_mode = fly_glass();
    let dark = fly_dark();
    if glass_mode {
        fill_a(dc, bar, if dark { rgb(255, 255, 255) } else { rgb(24, 38, 58) }, if dark { 32 } else { 22 }, h);
    } else {
        fill(dc, bar, mix(card(), pal().text, 0.12), h);
    }
    let fill_w = if muted || f <= 0.005 {
        0
    } else {
        (h as f32 + (bar_w - h) as f32 * f).round() as i32
    };
    if fill_w > 0 {
        let filled = RECT { left: bar.left, top: bar.top, right: (bar.left + fill_w).min(bar.right), bottom: bar.bottom };
        let fill_col = fly_accent();
        if glass_mode {
            fill_a(dc, filled, fill_col, 240, h);
        } else {
            fill(dc, filled, fill_col, h);
        }
    }
    let ks = sc(18);
    let kr = ks / 2;
    let kx = if fill_w > 0 {
        (bar.left + fill_w - h / 2).clamp(bar.left + kr, bar.right - kr)
    } else {
        bar.left + kr
    };
    let ky = (bar.top + bar.bottom) / 2;
    if glass_mode {
        fill_a(dc, RECT { left: kx - kr - 1, top: ky - kr, right: kx + kr + 1, bottom: ky + kr + sc(2) }, rgb(0, 0, 0), if dark { 78 } else { 42 }, ks + 2);
        fill_a(dc, RECT { left: kx - kr, top: ky - kr, right: kx + kr, bottom: ky + kr }, rgb(255, 255, 255), 255, ks);
    } else {
        fill(dc, RECT { left: kx - kr - 1, top: ky - kr, right: kx + kr + 1, bottom: ky + kr + sc(2) }, mix(card(), 0, 0.22), ks + 2);
        fill(dc, RECT { left: kx - kr, top: ky - kr, right: kx + kr, bottom: ky + kr }, if style().light() { rgb(255, 255, 255) } else { mix(pal().text, card(), 0.04) }, ks);
    }
}

/// Layered adaptive Telegram/Apple glass card surface, falling back to `surface()` on non-glass themes.
unsafe fn card_surface(dc: HDC, rc: RECT, base: u32, rad: i32, active: bool) {
    if fly_dark() {
        let border_col = if active { mix(rgb(255, 255, 255), fly_accent(), 0.45) } else { rgb(255, 255, 255) };
        fill_a(dc, rc, border_col, if active { 74 } else { 28 }, rad);
        let fill_col = if active { mix(rgb(36, 52, 70), fly_accent(), 0.34) } else { rgb(255, 255, 255) };
        fill_a(dc, inset(rc, 1), fill_col, if active { 145 } else { 18 }, (rad - 2).max(2));
    } else if fly_glass() {
        let border_col = if active { mix(rgb(255, 255, 255), fly_accent(), 0.35) } else { rgb(255, 255, 255) };
        fill_a(dc, rc, border_col, if active { 210 } else { 155 }, rad);
        let fill_col = if active { mix(rgb(255, 255, 255), fly_accent(), 0.16) } else { rgb(255, 255, 255) };
        fill_a(dc, inset(rc, 1), fill_col, if active { 195 } else { 128 }, (rad - 2).max(2));
    } else {
        surface(dc, rc, base, rad);
    }
}

/// 36px high-DPI icon cached for Win11 Start pinned tiles, falling back to standard app icon.
unsafe fn start_tile_icon(lnk: &[u16]) -> HICON {
    START_TILE_ICONS.with_borrow_mut(|m| {
        *m.entry(lnk.to_vec()).or_insert_with(|| {
            let ic = item_icon(&resolve_cmd(&wstr(lnk)), sc(36));
            if !ic.is_null() {
                ic
            } else {
                let t = lnk_target(lnk);
                lnk_icon(lnk, &t)
            }
        })
    })
}

/// A raised rounded surface: a hairline edge (a soft shadow on the light style) around `base`.
unsafe fn surface(dc: HDC, rc: RECT, base: u32, rad: i32) {
    let light = style().light();
    if light {
        fill(dc, RECT { top: rc.top + sc(1), bottom: rc.bottom + sc(2), ..rc }, mix(pal().bg, pal().dim, 0.16), rad);
    }
    fill(dc, rc, if light { mix(pal().bg, pal().line, 0.9) } else { mix(base, pal().text, 0.07) }, rad);
    fill(dc, RECT { left: rc.left + 1, top: rc.top + 1, right: rc.right - 1, bottom: rc.bottom - 1 }, base, rad - 2);
}

fn inset(rc: RECT, d: i32) -> RECT {
    RECT { left: rc.left + d, top: rc.top + d, right: rc.right - d, bottom: rc.bottom - d }
}

unsafe fn paint_hwnd_dib(hw: HWND, k: Kind) -> bool {
    let dc = GetDC(hw);
    let ok = paint_to_dib(dc, k);
    ReleaseDC(hw, dc);
    ok
}

unsafe fn paint_to_dib(wdc: HDC, k: Kind) -> bool {
    let (win_w, win_h) = win_dims(k);
    let pad = fly_pad();
    let (w, h) = size(k);
    let Some((dc, bits)) = FLY_DIB.with_borrow_mut(|fd| fd.ensure(wdc, win_w, win_h)) else {
        return false;
    };
    paint_fly_glass_shell(bits, win_w, win_h, pad, sc(w), sc(h), sc(22) as f32);
    let mut gp: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut gp) == 0 && !gp.is_null() {
        GdipSetSmoothingMode(gp, SmoothingModeAntiAlias);
        GdipSetPixelOffsetMode(gp, PixelOffsetModeHalf);
        GdipSetTextRenderingHint(gp, TextRenderingHintAntiAlias);
        GdipSetInterpolationMode(gp, InterpolationModeHighQualityBicubic);
        FRAME_GP.set((dc, gp));
    }
    let _pargb_guard = PargbGuard::enter();
    let _frame_gp_guard = FrameGpGuard;
    render_fly_contents(dc, k, true, pad);
    // GDI fallback drawing (notably without GDI+ at startup) can clear the
    // alpha byte. Restore opacity only inside the solid body, never its rim.
    drop(_frame_gp_guard);
    if k == Kind::Start {
        GdiFlush();
        let body = std::slice::from_raw_parts_mut(bits, (win_w * win_h) as usize);
        for row in body.chunks_exact_mut(win_w as usize).skip((pad + sc(22)) as usize).take(sc(h - 44) as usize) {
            for pixel in &mut row[(pad + 1) as usize..(win_w - pad - 1) as usize] {
                if *pixel >> 24 == 0 { *pixel |= 0xff00_0000; }
            }
        }
    }
    true
}

unsafe fn paint(hw: HWND, k: Kind) {
    let mut ps: PAINTSTRUCT = zeroed();
    let wdc = BeginPaint(hw, &mut ps);
    BUSY.set(false);
    let glass_mode = fly_glass();
    if glass_mode {
        if paint_to_dib(wdc, k) {
            FLY_DIB.with_borrow(|fd| commit_fly_dib(hw, None, fd, FLY_ALPHA.get().max(1)));
        }
    } else {
        let mut cr: RECT = zeroed();
        GetClientRect(hw, &mut cr);
        let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cr.right, cr.bottom));
        let old = SelectObject(dc, bmp);
        fill(dc, cr, if style().light() { mix(pal().bg, pal().dim, 0.3) } else { mix(pal().bg, pal().text, 0.12) }, sc(16));
        fill(dc, inset(cr, 1), pal().bg, sc(16));
        winrust_common::style::backdrop(dc, inset(cr, 1), sc(100) as f32 / 100.0);
        render_fly_contents(dc, k, false, 0);
        BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
    }
    if BUSY.get() {
        SetTimer(hw, 2, 16, None); // next animation frame
    } else {
        KillTimer(hw, 2);
    }
    EndPaint(hw, &ps);
}

unsafe fn render_fly_contents(dc: HDC, k: Kind, glass_mode: bool, pad: i32) {
    let _no_shadow = TextNoShadowGuard::enter();
    let (w, h) = size(k);
    let rp = |l: i32, t: i32, rr: i32, b: i32| RECT { left: sc(l) + pad, top: sc(t) + pad, right: sc(rr) + pad, bottom: sc(b) + pad };

    SetBkMode(dc, TRANSPARENT as i32);
    let [f_txt, f_small, f_glyph, f_title, f_tile_app, f_semi, f_gs, f_label] = fly_fonts();
    let card = card();
    let ink_text = fly_text();
    let ink_dim = fly_dim();
    let ink_acc = fly_accent();
    let dark = fly_dark();
    let of = SelectObject(dc, f_txt);
    let over = OVER.get();
    let hot = |a: Act| over == Some(a);
    // hover highlight that fades; the key is the element's position (flyout keys start at 1_000_000)
    let g = |a: Act, rc: RECT, from: u32, to: u32, rad: i32| {
        let key = rc.top * 4096 + rc.left + 1_000_000;
        if glass_mode {
            glow_a(dc, key, hot(a), rc, rgb(255, 255, 255), rgb(255, 255, 255), 0, if dark { 42 } else { 96 }, rad);
        } else {
            glow(dc, key, hot(a), rc, from, to, rad);
        }
    };
    let (vol, muted) = VOL.get();

    match k {
        Kind::Quick => {
            let rs = rects(k);
            // Compact header: title + optional battery pill + circular Settings button
            SelectObject(dc, f_title);
            text(dc, t!("Центр управления", "Control Center", ja: "コントロールセンター", pt: "Central de Controle", zh: "控制中心"), rp(20, 14, 210, 46), ink_text, DT_LEFT);
            let (pct, ac) = BAT.get();
            if pct >= 0 {
                let pill = rp(w - 134, 16, w - 56, 44);
                card_surface(dc, pill, card, sc(28), false);
                SelectObject(dc, f_glyph);
                text(dc, if ac { "\u{E83E}" } else { "\u{E83F}" }, rp(w - 128, 16, w - 104, 44), if ac { GOOD } else if pct <= 15 { BAD } else { ink_text }, DT_CENTER);
                SelectObject(dc, f_semi);
                text(dc, &format!("{pct}%"), rp(w - 102, 16, w - 62, 44), ink_text, DT_LEFT);
            }
            let gear = rp(w - 48, 14, w - 16, 46);
            card_surface(dc, gear, card, sc(32), false);
            g(Act::Settings("ms-settings:"), inset(gear, 1), card, rgb(255, 255, 255), sc(30));
            SelectObject(dc, f_glyph);
            text(dc, "\u{E713}", gear, ink_text, DT_CENTER);

            // Group 2 unified Bento container behind slots 2..=8
            let grp2 = rp(16, 136, w - 16, 294);
            card_surface(dc, grp2, card, sc(20), false);
            let sep_g2 = rp(32, 214, w - 32, 215);
            if glass_mode {
                fill_a(dc, sep_g2, ink_text, 22, 0);
            } else {
                fill(dc, sep_g2, pal().line, 0);
            }

            let q = WIFI.get();
            let ssid = NETS.with_borrow(|n| n.iter().find(|n| n.connected).map(|n| n.ssid.clone()));
            let wsub = match (q >= 0, ssid) {
                (true, Some(s)) => s,
                (true, None) => t!("Подключено", "Connected", ja: "接続済み", pt: "Conectado", zh: "已连接").into(),
                _ if NETS.with_borrow(|n| n.is_empty()) => t!("Выкл.", "Off", ja: "オフ", pt: "Desligado", zh: "已关闭").into(),
                _ => t!("Не подключено", "Not connected", ja: "未接続", pt: "Não conectado", zh: "未连接").into(),
            };
            let (bt, air, acc, eco) = (crate::quick::bluetooth(), crate::quick::airplane(), crate::quick::accessibility_on(), crate::quick::energy_saver());
            let onoff = |b: Option<bool>| match b {
                Some(true) => t!("Вкл.", "On", ja: "オン", pt: "Ligado", zh: "已开启").to_string(),
                Some(false) => t!("Выкл.", "Off", ja: "オフ", pt: "Desligado", zh: "已关闭").to_string(),
                None => t!("Нет", "None", ja: "なし", pt: "Nenhum", zh: "无").to_string(),
            };
            let (hot_st, night) = (crate::quick::hotspot(), crate::quick::night_light());
            let states = [q >= 0, bt == Some(true), air == Some(true), acc, eco, false, hot_st == Some(true), night == Some(true), false];
            let tiles = [
                ("\u{E701}", "Wi‑Fi".to_string(), wsub),
                ("\u{E702}", t!("Bluetooth", "Bluetooth", ja: "Bluetooth", pt: "Bluetooth", zh: "蓝牙").to_string(), onoff(bt)),
                ("\u{E709}", t!("Авиарежим", "Airplane mode", ja: "機内モード", pt: "Modo avião", zh: "飞行模式").to_string(), onoff(air)),
                ("\u{E776}", t!("Доступ", "Accessibility", ja: "アクセシビリティ", pt: "Acessibilidade", zh: "辅助功能").to_string(), onoff(Some(acc))),
                ("\u{E945}", t!("Энергия", "Energy saver", ja: "省エネ", pt: "Economia", zh: "节能模式").to_string(), onoff(Some(eco))),
                ("\u{E7F0}", t!("Субтитры", "Live captions", ja: "ライブ キャプション", pt: "Legendas", zh: "实时字幕").to_string(), String::new()),
                ("\u{E704}", t!("Точка доступа", "Mobile hotspot", ja: "ホットスポット", pt: "Hotspot", zh: "移动热点").to_string(), onoff(hot_st)),
                ("\u{E708}", t!("Ночной свет", "Night light", ja: "夜間モード", pt: "Luz noturna", zh: "夜间模式").to_string(), onoff(night)),
                ("\u{E7F4}", t!("Экран", "Project", ja: "表示", pt: "Projetar", zh: "投影").to_string(), String::new()),
            ];
            let drawn = tiles_drawn();
            let lifted = TILE_GRAB.get().filter(|&g| dragging(g)).map(|g| g.0 as usize);
            let mut ids: Vec<usize> = (0..tiles.len()).filter(|&i| Some(i) != lifted).collect();
            ids.extend(lifted);
            for i in ids {
                let (glyph, label, sub) = &tiles[i];
                let (tl, tt) = drawn[i];
                let p_slot = tile_place(i as u8);
                let (sl_l, sl_t, sl_r, sl_b) = slot_rect(p_slot);
                let (tw, th) = (sl_r - sl_l, sl_b - sl_t);
                let full = rp(tl, tt, tl + tw, tt + th);
                if lifted == Some(i) {
                    let sh = RECT { left: full.left - sc(2), top: full.top + sc(4), right: full.right + sc(2), bottom: full.bottom + sc(8) };
                    if glass_mode {
                        fill_a(dc, sh, rgb(0, 0, 0), 54, sc(18));
                    } else {
                        fill(dc, sh, mix(pal().bg, 0, if style().light() { 0.12 } else { 0.5 }), sc(18));
                    }
                }
                let on = states[i];
                let tint = tile_tint(i as u8);
                let base = if on { mix(card, tint, 0.16) } else { card };
                if p_slot < 2 {
                    // Hero connectivity card (166x68): 38x38 vibrant circular badge + title/sub + circular > chevron
                    card_surface(dc, full, base, sc(18), on);
                    g(Act::Tile(i as u8), inset(full, 1), base, rgb(255, 255, 255), sc(17));
                    let badge = RECT { left: full.left + sc(12), top: full.top + sc(15), right: full.left + sc(50), bottom: full.top + sc(53) };
                    if glass_mode {
                        fill_a(dc, badge, if on { tint } else { ink_text }, if on { 242 } else if dark { 32 } else { 20 }, sc(38));
                    } else {
                        fill(dc, badge, if on { tint } else { mix(card, pal().text, 0.08) }, sc(38));
                    }
                    let ink = if on { rgb(255, 255, 255) } else { ink_text };
                    if i == 0 {
                        wifi_glyph(dc, (badge.left + badge.right) / 2, (badge.top + badge.bottom) / 2 - sc(1), sc(15), if q >= 0 { arcs_lit(q) } else { 0 }, ink, mix(ink, if on { tint } else { card }, 0.55), if q < 0 { 1 } else { 0 });
                    } else {
                        SelectObject(dc, f_glyph);
                        text(dc, glyph, badge, ink, DT_CENTER);
                    }
                    let tr_r = if more(i as u8).is_some() { full.right - sc(38) } else { full.right - sc(10) };
                    SelectObject(dc, f_label);
                    text(dc, label.as_str(), RECT { left: badge.right + sc(10), top: full.top + sc(14), right: tr_r, bottom: full.top + sc(34) }, ink_text, DT_LEFT | DT_END_ELLIPSIS);
                    SelectObject(dc, f_small);
                    text(dc, sub, RECT { left: badge.right + sc(10), top: full.top + sc(34), right: tr_r, bottom: full.top + sc(52) }, if on { ink_acc } else { ink_dim }, DT_LEFT | DT_END_ELLIPSIS);
                    if let Some(m) = more(i as u8) {
                        let mr = RECT { left: full.right - sc(34), top: full.top + sc(22), right: full.right - sc(10), bottom: full.top + sc(46) };
                        if glass_mode {
                            fill_a(dc, mr, ink_text, if dark { 24 } else { 14 }, sc(24));
                        } else {
                            fill(dc, mr, mix(card, pal().text, 0.07), sc(24));
                        }
                        g(m, mr, base, rgb(255, 255, 255), sc(24));
                        SelectObject(dc, f_gs);
                        text(dc, "\u{E76C}", mr, ink_dim, DT_CENTER);
                    }
                } else {
                    // Compact Telegram circular icon button inside Group 2 card
                    if lifted == Some(i) {
                        card_surface(dc, full, base, sc(16), on);
                    }
                    g(Act::Tile(i as u8), inset(full, 2), card, rgb(255, 255, 255), sc(14));
                    let cx = (full.left + full.right) / 2;
                    let badge = RECT { left: cx - sc(19), top: full.top + sc(7), right: cx + sc(19), bottom: full.top + sc(45) };
                    if glass_mode {
                        fill_a(dc, badge, if on { tint } else { ink_text }, if on { 240 } else if dark { 28 } else { 16 }, sc(38));
                    } else {
                        fill(dc, badge, if on { tint } else { mix(card, pal().text, 0.08) }, sc(38));
                    }
                    let ink = if on { rgb(255, 255, 255) } else { ink_text };
                    if i == 0 {
                        wifi_glyph(dc, (badge.left + badge.right) / 2, (badge.top + badge.bottom) / 2 - sc(1), sc(15), if q >= 0 { arcs_lit(q) } else { 0 }, ink, mix(ink, if on { tint } else { card }, 0.55), if q < 0 { 1 } else { 0 });
                    } else {
                        SelectObject(dc, f_glyph);
                        text(dc, glyph, badge, ink, DT_CENTER);
                    }
                    if let Some(m) = more(i as u8) {
                        let mr = RECT { left: cx + sc(9), top: full.top + sc(4), right: cx + sc(27), bottom: full.top + sc(22) };
                        if glass_mode {
                            fill_a(dc, mr, ink_text, if dark { 26 } else { 18 }, sc(18));
                        }
                        g(m, mr, card, rgb(255, 255, 255), sc(18));
                        SelectObject(dc, f_gs);
                        text(dc, "\u{E76C}", mr, ink_dim, DT_CENTER);
                    }
                    SelectObject(dc, if on { f_semi } else { f_tile_app });
                    text(dc, label.as_str(), RECT { left: full.left + sc(4), top: full.top + sc(48), right: full.right - sc(4), bottom: full.top + sc(66) }, if on { ink_acc } else { ink_text }, DT_CENTER | DT_END_ELLIPSIS);
                }
            }
            // Group 3: unified Telegram inset-grouped sliders card
            let n = sliders();
            let s_card = rp(16, SL_TOP, w - 16, SL_TOP + 8 + SL_ROW * n);
            card_surface(dc, s_card, card, sc(20), false);
            if n > 1 {
                let sep_sl = rp(32, SL_TOP + 4 + SL_ROW, w - 32, SL_TOP + 4 + SL_ROW + 1);
                if glass_mode {
                    fill_a(dc, sep_sl, ink_text, 22, 0);
                } else {
                    fill(dc, sep_sl, pal().line, 0);
                }
            }
            let mut y = SL_TOP + 4;
            let b = BRIGHT.load(Relaxed);
            if b >= 0 {
                SelectObject(dc, f_label);
                text(dc, t!("Яркость", "Brightness", ja: "明るさ", pt: "Brilho", zh: "亮度"), rp(28, y + 6, w - 78, y + 24), ink_text, DT_LEFT);
                SelectObject(dc, f_semi);
                text(dc, &format!("{b}%"), rp(w - 76, y + 6, w - 26, y + 24), ink_dim, DT_RIGHT);
                let b_ico = rp(26, y + 24, 56, y + 54);
                if glass_mode {
                    fill_a(dc, b_ico, ink_text, if dark { 22 } else { 14 }, sc(30));
                }
                SelectObject(dc, f_glyph);
                text(dc, "\u{E706}", b_ico, ink_dim, DT_CENTER);
                let sr = shift(rs.iter().find(|(_, a)| *a == Act::BrightSlide).unwrap().0, pad);
                track_capsule(dc, sr, b as f32 / 100.0, false);
                y += SL_ROW;
            }
            SelectObject(dc, f_label);
            text(dc, t!("Звук", "Sound", ja: "サウンド", pt: "Som", zh: "音量"), rp(28, y + 6, 108, y + 24), ink_text, DT_LEFT);
            SelectObject(dc, f_small);
            let out_name = AUDIO_OUTS.with_borrow(|l| l.iter().find(|d| d.default).map(|d| short_audio_name(&d.name))).unwrap_or_default();
            let v_txt = if muted {
                t!("Без звука", "Muted", ja: "ミュート", pt: "Mudo", zh: "静音").to_string()
            } else if out_name.is_empty() {
                format!("{}%", vol.max(0))
            } else {
                format!("{out_name} · {}%", vol.max(0))
            };
            text(dc, &v_txt, rp(108, y + 6, w - 26, y + 24), if muted { BAD } else { ink_dim }, DT_RIGHT | DT_END_ELLIPSIS);
            let mute_rc = rp(26, y + 24, 56, y + 54);
            if glass_mode {
                fill_a(dc, mute_rc, if muted { BAD } else { ink_text }, if muted { 36 } else if dark { 22 } else { 14 }, sc(30));
            }
            g(Act::Mute, mute_rc, card, rgb(255, 255, 255), sc(30));
            SelectObject(dc, f_glyph);
            text(dc, if muted || vol == 0 { "\u{E74F}" } else { "\u{E767}" }, mute_rc, if muted { BAD } else { ink_text }, DT_CENTER);
            let vr = shift(rs.iter().find(|(_, a)| *a == Act::VolSlide).unwrap().0, pad);
            track_capsule(dc, vr, if muted { 0.0 } else { vol.max(0) as f32 / 100.0 }, muted);
            let audio_btn = shift(rs.iter().find(|(_, a)| *a == Act::AudioMore).unwrap().0, pad);
            if glass_mode {
                fill_a(dc, audio_btn, ink_text, if dark { 26 } else { 16 }, sc(28));
            } else {
                fill(dc, audio_btn, mix(card, pal().text, 0.07), sc(28));
            }
            g(Act::AudioMore, audio_btn, card, rgb(255, 255, 255), sc(28));
            SelectObject(dc, f_glyph);
            text(dc, "\u{E7F6}", RECT { left: audio_btn.left + sc(3), right: audio_btn.right - sc(12), ..audio_btn }, ink_text, DT_CENTER);
            SelectObject(dc, f_gs);
            text(dc, "\u{E76C}", RECT { left: audio_btn.right - sc(16), right: audio_btn.right - sc(4), ..audio_btn }, ink_dim, DT_CENTER);

            // Group 4: Telegram Media Player card
            let mc = shift(media_card(w), pad);
            let m = crate::quick::MEDIA.lock().unwrap().clone();
            let art_playing = m.as_ref().is_some_and(|x| x.playing);
            card_surface(dc, mc, card, sc(20), art_playing);
            let art = RECT { left: mc.left + sc(12), top: mc.top + sc(12), right: mc.left + sc(54), bottom: mc.bottom - sc(12) };
            if glass_mode {
                fill_a(dc, art, if art_playing { ink_acc } else { ink_text }, if art_playing { 64 } else if dark { 28 } else { 16 }, sc(14));
            } else {
                fill(dc, art, if art_playing { mix(card, pal().accent, 0.16) } else { mix(card, pal().text, 0.08) }, sc(14));
            }
            SelectObject(dc, f_glyph);
            text(dc, "\u{E8D6}", art, if art_playing { ink_acc } else { ink_dim }, DT_CENTER);
            let tr = RECT { left: art.right + sc(12), top: mc.top + sc(12), right: mc.right - sc(12 + 34 * 3 + 4), bottom: mc.top + sc(33) };
            SelectObject(dc, f_semi);
            match &m {
                Some(m) => {
                    text(dc, if m.title.is_empty() { t!("Без названия", "Untitled", ja: "タイトルなし", pt: "Sem título", zh: "无标题") } else { m.title.as_str() }, tr, ink_text, DT_LEFT | DT_END_ELLIPSIS);
                    SelectObject(dc, f_small);
                    text(dc, &m.artist, RECT { top: tr.bottom, bottom: tr.bottom + sc(18), ..tr }, ink_dim, DT_LEFT | DT_END_ELLIPSIS);
                }
                None => text(dc, t!("Ничего не воспроизводится", "Nothing playing", ja: "再生中のメディアはありません", pt: "Nada em reprodução", zh: "没有正在播放的内容"), RECT { bottom: mc.bottom - sc(12), ..tr }, ink_dim, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS),
            }
            SelectObject(dc, f_glyph);
            for (rc, a) in rs.iter().filter(|(_, a)| matches!(a, Act::Media(_))) {
                let Act::Media(j) = *a else { continue };
                let rcp = shift(*rc, pad);
                if j == 1 {
                    fill_a(dc, rcp, if art_playing { ink_acc } else { ink_text }, if art_playing { 48 } else if dark { 24 } else { 14 }, sc(30));
                }
                if m.is_some() {
                    g(*a, rcp, card, rgb(255, 255, 255), sc(30));
                }
                let glyph = match j { 0 => "\u{E892}", 2 => "\u{E893}", _ if art_playing => "\u{E769}", _ => "\u{E768}" };
                text(dc, glyph, rcp, if m.is_some() { ink_text } else { ink_dim }, DT_CENTER);
            }
        }
        Kind::Audio => {
            let rs = rects(k);
            let back = shift(rs.iter().find(|(_, a)| *a == Act::AudioBack).unwrap().0, pad);
            card_surface(dc, back, card, sc(32), false);
            g(Act::AudioBack, inset(back, 1), card, rgb(255, 255, 255), sc(30));
            SelectObject(dc, f_gs);
            text(dc, "\u{E76B}", back, ink_text, DT_CENTER);
            SelectObject(dc, f_title);
            text(dc, t!("Устройства вывода", "Sound output", ja: "サウンド出力", pt: "Saída de som", zh: "选择声音输出设备"), rp(58, 14, w - 16, 46), ink_text, DT_LEFT);

            let rows = AUDIO_OUTS.with_borrow(|l| l.len().clamp(1, 6) as i32);
            card_surface(dc, rp(16, 58, w - 16, 58 + rows * 52), card, sc(20), false);
            AUDIO_OUTS.with_borrow(|outs| {
                if outs.is_empty() {
                    SelectObject(dc, f_txt);
                    text(dc, t!("Активных устройств вывода не найдено", "No active output devices", ja: "出力デバイスが見つかりません", pt: "Nenhum dispositivo de saída", zh: "未找到可用音频输出设备"), rp(24, 62, w - 24, 106), ink_dim, DT_LEFT);
                } else {
                    let picks: Vec<_> = rs.iter().filter(|(_, a)| matches!(a, Act::AudioPick(_))).copied().collect();
                    let n_picks = picks.len();
                    for (idx, &(rc, a)) in picks.iter().enumerate() {
                        let Act::AudioPick(i) = a else { continue };
                        let Some(dev) = outs.get(i) else { continue };
                        let rcp = shift(rc, pad);
                        if dev.default {
                            fill_a(dc, rcp, ink_acc, if dark { 42 } else { 24 }, sc(14));
                        }
                        g(a, inset(rcp, 1), card, rgb(255, 255, 255), sc(13));
                        if idx + 1 < n_picks {
                            let sep = RECT { left: pad + sc(68), top: rcp.bottom + sc(3), right: pad + sc(w - 28), bottom: rcp.bottom + sc(4) };
                            if glass_mode {
                                fill_a(dc, sep, ink_text, 22, 0);
                            } else {
                                fill(dc, sep, pal().line, 0);
                            }
                        }
                        let low = dev.name.to_lowercase();
                        let glyph = if low.contains("headphone") || low.contains("ear") || low.contains("airpod") || low.contains("耳机") || low.contains("bluetooth") || low.contains("蓝牙") {
                            "\u{E7F5}"
                        } else {
                            "\u{E7F6}"
                        };
                        let cy = (rcp.top + rcp.bottom) / 2;
                        let badge = RECT { left: rcp.left + sc(10), top: cy - sc(17), right: rcp.left + sc(44), bottom: cy + sc(17) };
                        if glass_mode {
                            fill_a(dc, badge, if dev.default { ink_acc } else { ink_text }, if dev.default { 240 } else if dark { 28 } else { 18 }, sc(34));
                        } else {
                            fill(dc, badge, if dev.default { ink_acc } else { mix(card, pal().text, 0.08) }, sc(34));
                        }
                        SelectObject(dc, f_glyph);
                        text(dc, glyph, badge, if dev.default { rgb(255, 255, 255) } else { ink_text }, DT_CENTER);
                        SelectObject(dc, if dev.default { f_semi } else { f_txt });
                        text(dc, &dev.name, RECT { left: badge.right + sc(12), top: rcp.top, right: rcp.right - sc(42), bottom: rcp.bottom }, if dev.default { ink_acc } else { ink_text }, DT_LEFT | DT_END_ELLIPSIS);
                        if dev.default {
                            let chk = RECT { left: rcp.right - sc(32), top: cy - sc(11), right: rcp.right - sc(10), bottom: cy + sc(11) };
                            fill_a(dc, chk, ink_acc, 240, sc(22));
                            SelectObject(dc, f_gs);
                            text(dc, "\u{E73E}", chk, rgb(255, 255, 255), DT_CENTER);
                        }
                    }
                }
            });

            let y_sl = 58 + rows * 52 + 12;
            card_surface(dc, rp(16, y_sl, w - 16, y_sl + 56), card, sc(20), false);
            let mute_rc = shift(rs.iter().find(|(_, a)| *a == Act::Mute).unwrap().0, pad);
            if glass_mode {
                fill_a(dc, mute_rc, if muted { BAD } else { ink_text }, if muted { 36 } else if dark { 22 } else { 14 }, sc(30));
            }
            g(Act::Mute, mute_rc, card, rgb(255, 255, 255), sc(30));
            SelectObject(dc, f_glyph);
            text(dc, if muted || vol == 0 { "\u{E74F}" } else { "\u{E767}" }, mute_rc, if muted { BAD } else { ink_text }, DT_CENTER);
            let vr = shift(rs.iter().find(|(_, a)| *a == Act::VolSlide).unwrap().0, pad);
            track_capsule(dc, vr, if muted { 0.0 } else { vol.max(0) as f32 / 100.0 }, muted);

            if let Some(&(sr, sa)) = rs.iter().find(|(_, a)| matches!(a, Act::Settings(_))) {
                let srp = shift(sr, pad);
                card_surface(dc, srp, card, sc(18), false);
                g(sa, inset(srp, 1), pal().bg, rgb(255, 255, 255), sc(17));
                SelectObject(dc, f_semi);
                text(dc, t!("Дополнительные параметры звука", "More sound settings", ja: "サウンドの詳細設定", pt: "Mais configurações de som", zh: "更多声音设置"), RECT { left: srp.left + sc(14), ..srp }, ink_acc, DT_LEFT);
                SelectObject(dc, f_gs);
                text(dc, "\u{E76C}", RECT { left: srp.right - sc(32), ..srp }, ink_dim, DT_CENTER);
            }
        }
        Kind::Cal => {
            let (y, m) = CAL.get();
            SelectObject(dc, f_title);
            text(dc, &month_title(y, m), rp(16, 10, w - 100, 42), ink_text, DT_LEFT);
            SelectObject(dc, f_glyph);
            text(dc, "\u{E70E}", rp(w - 84, 10, w - 52, 42), ink_text, DT_CENTER);
            text(dc, "\u{E70D}", rp(w - 48, 10, w - 16, 42), ink_text, DT_CENTER);
            SelectObject(dc, f_small);
            for (i, d) in weekday_initials().iter().enumerate() {
                text(dc, d, rp(18 + 42 * i as i32, 54, 60 + 42 * i as i32, 78), ink_dim, DT_CENTER);
            }
            let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
            let yy = if m < 3 { y - 1 } else { y };
            let first = ((yy + yy / 4 - yy / 100 + yy / 400 + t[m as usize - 1] + 1) % 7 + 6) % 7; // Monday = 0
            let dim = match m {
                2 => if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 { 29 } else { 28 },
                4 | 6 | 9 | 11 => 30,
                _ => 31,
            };
            let mut now: SYSTEMTIME = zeroed();
            GetLocalTime(&mut now);
            SelectObject(dc, f_txt);
            for d in 1..=dim {
                let (col, row) = ((first + d - 1) % 7, (first + d - 1) / 7);
                let cell = rp(18 + 42 * col, 84 + 40 * row, 60 + 42 * col, 120 + 40 * row);
                let today = now.wYear as i32 == y && now.wMonth as i32 == m && now.wDay as i32 == d;
                if today {
                    fill(dc, cell, ink_acc, sc(18));
                }
                text(dc, &d.to_string(), cell, if today { on_accent() } else { ink_text }, DT_CENTER);
            }
            // notifications
            let sep_rc = rp(16, CAL_H - 2, w - 16, CAL_H - 1);
            if glass_mode {
                fill_a(dc, sep_rc, ink_text, 28, 0);
            } else {
                fill(dc, sep_rc, pal().line, 0);
            }
            SelectObject(dc, f_semi);
            text(dc, t!("Уведомления", "Notifications", ja: "通知", pt: "Notificações", zh: "通知"), rp(20, CAL_H + 6, w - 120, CAL_H + 34), ink_text, DT_LEFT);
            let list = crate::notif::LIST.lock().unwrap().clone();
            match list.as_deref() {
                Some([_, ..]) => {
                    let clear = rp(w - 110, CAL_H + 6, w - 16, CAL_H + 34);
                    g(Act::NoteClear, clear, pal().bg, rgb(255, 255, 255), sc(8));
                    SelectObject(dc, f_small);
                    text(dc, t!("Очистить", "Clear all", ja: "すべて消去", pt: "Limpar tudo", zh: "全部清除"), clear, ink_dim, DT_CENTER);
                    for (i, n) in list.iter().flatten().take(crate::notif::ROWS).enumerate() {
                        let top = CAL_H + 40 + 56 * i as i32;
                        let nrc = rp(14, top, w - 14, top + 50);
                        card_surface(dc, nrc, card, sc(10), false);
                        g(Act::NoteOpen(n.id), nrc, card, if glass_mode { rgb(255, 255, 255) } else { mix(card, pal().text, 0.06) }, sc(10));
                        SelectObject(dc, f_label);
                        text(dc, &n.app, rp(24, top + 6, w - 56, top + 24), ink_text, DT_LEFT | DT_END_ELLIPSIS);
                        SelectObject(dc, f_small);
                        text(dc, &n.text, rp(24, top + 26, w - 56, top + 44), ink_dim, DT_LEFT | DT_END_ELLIPSIS);
                        let x = shift(note_x(w, i as i32), pad);
                        g(Act::Note(n.id), x, card, rgb(255, 255, 255), sc(14));
                        SelectObject(dc, f_gs);
                        text(dc, "\u{E711}", x, ink_dim, DT_CENTER);
                    }
                }
                other => {
                    SelectObject(dc, f_small);
                    let msg = if other.is_some() { t!("Новых уведомлений нет", "No new notifications", ja: "新しい通知はありません", pt: "Nenhuma notificação nova", zh: "没有新通知") } else { t!("Windows не отдаёт уведомления", "Windows does not share notifications", ja: "Windows が通知を共有していません", pt: "O Windows não compartilha as notificações", zh: "Windows 未提供通知") };
                    text(dc, msg, rp(16, CAL_H + 72, w - 16, CAL_H + 100), ink_dim, DT_CENTER);
                }
            }
        }
        Kind::Wifi => {
            let on = NETS.with_borrow(|n| !n.is_empty()) || WIFI.get() >= 0;
            let state = net();
            let note = NOTE.with_borrow(|n| n.clone());
            let sub = if !note.is_empty() {
                Some((note, ink_dim))
            } else if NO_ACCESS.load(Relaxed) {
                Some((t!("Список сетей: включите геолокацию в Windows", "Turn on Windows location to see networks", ja: "一覧には Windows の位置情報が必要です", pt: "Ative a localização para ver as redes", zh: "请开启 Windows 定位以查看网络").into(), ink_dim))
            } else {
                match state {
                    Link::Wifi(_) => None,
                    Link::NoInternet(_) => Some((t!("Подключено, но интернета нет", "Connected, no internet", ja: "接続済み、インターネットなし", pt: "Conectado, sem internet", zh: "已连接，无 Internet").to_string(), WARN)),
                    Link::Cable => Some((t!("Интернет по кабелю", "Online over a cable", ja: "有線でオンライン", pt: "Online por cabo", zh: "有线联网").into(), ink_dim)),
                    Link::Offline if on => Some((t!("Не подключено", "Not connected", ja: "未接続", pt: "Não conectado", zh: "未连接").into(), ink_dim)),
                    Link::Offline => Some((t!("Выключен", "Turned off", ja: "オフ", pt: "Desligado", zh: "已关闭").into(), ink_dim)),
                }
            };
            SelectObject(dc, f_title);
            match &sub {
                Some((s, c)) => {
                    text(dc, "Wi‑Fi", rp(18, 13, w - 76, 33), ink_text, DT_LEFT);
                    SelectObject(dc, f_small);
                    text(dc, s, rp(18, 33, w - 76, 51), *c, DT_LEFT);
                }
                None => text(dc, "Wi‑Fi", rp(18, 18, w - 76, 42), ink_text, DT_LEFT),
            }
            // switch: track fades to accent, white knob glides across
            let sw = rp(w - 58, 18, w - 16, 42);
            let ts = ease(hv(1_500_000, on));
            let swh = sw.bottom - sw.top;
            fill(dc, sw, mix(mix(card, ink_text, 0.18), ink_acc, ts), swh);
            let kr = swh / 2 - sc(2);
            let kx = sw.left + swh / 2 + ((sw.right - sw.left - swh) as f32 * ts) as i32;
            let ky = (sw.top + sw.bottom) / 2;
            fill(dc, RECT { left: kx - kr, top: ky - kr, right: kx + kr, bottom: ky + kr }, rgb(255, 255, 255), 2 * kr);
            let rs = rects(k);
            let pass = PASS.with_borrow(|p| p.clone());
            if let Some((i, p)) = pass {
                let name = NETS.with_borrow(|n| n.get(i).map(|n| n.ssid.clone()).unwrap_or_default());
                SelectObject(dc, f_txt);
                text(dc, &tf!("Пароль для «{name}»", "Password for “{name}”", ja: "「{name}」のパスワード", pt: "Senha de “{name}”", zh: "“{name}”的密码"), rp(18, 62, w - 18, 84), ink_text, DT_LEFT);
                fill(dc, rp(16, 90, w - 16, 128), ink_acc, sc(10));
                fill(dc, rp(18, 92, w - 18, 126), card, sc(8));
                let dots = "•".repeat(p.chars().count());
                text(dc, &dots, rp(30, 90, w - 30, 128), ink_text, DT_LEFT);
                if now_ms() / 530 % 2 == 0 {
                    let mut tr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                    let wd = wide(&dots);
                    DrawTextW(dc, wd.as_ptr(), -1, &mut tr, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
                    let cx = pad + sc(30) + tr.right - tr.left + sc(2);
                    fill(dc, RECT { left: cx, top: pad + sc(100), right: cx + sc(2), bottom: pad + sc(118) }, ink_acc, 0);
                }
                BUSY.set(true);
                SelectObject(dc, f_small);
                text(dc, t!("Enter — подключиться · Esc — отмена", "Enter — connect · Esc — cancel", ja: "Enter — 接続 · Esc — キャンセル", pt: "Enter — conectar · Esc — cancelar", zh: "Enter — 连接 · Esc — 取消"), rp(18, 136, w - 18, 156), ink_dim, DT_LEFT);
            } else {
                let (rows, label, _) = wifi_rows();
                let conn = CONN.with_borrow(|c| c.as_ref().map(|c| (c.q, c.phy, c.rx, c.tx)));
                let joining = CONNECTING.with_borrow(|c| c.as_ref().map(|c| c.0.clone()));
                let age = now_ms().saturating_sub(T0.get()) as f32;
                let now = now_ms();
                NETS.with_borrow(|nets| {
                    if nets.is_empty() {
                        SelectObject(dc, f_txt);
                        text(dc, if on { t!("Рядом нет сетей", "No networks nearby", ja: "近くにネットワークがありません", pt: "Nenhuma rede por perto", zh: "附近没有网络") } else { t!("Включите Wi‑Fi, чтобы увидеть сети", "Turn Wi‑Fi on to see networks", ja: "ネットワークを表示するには Wi‑Fi をオンにしてください", pt: "Ative o Wi‑Fi para ver as redes", zh: "开启 Wi‑Fi 以查看网络") }, rp(18, 70, w - 18, 110), ink_dim, DT_LEFT);
                    }
                    if let Some(ly) = label {
                        SelectObject(dc, f_small);
                        text(dc, t!("Другие сети", "Other networks", ja: "その他のネットワーク", pt: "Outras redes", zh: "其他网络"), rp(20, ly + 2, w - 16, ly + 22), ink_dim, DT_LEFT);
                    }
                    let others: Vec<usize> = (0..nets.len()).filter(|&i| !nets[i].connected).collect();
                    if let (Some(&a), Some(&b)) = (others.first(), others.last()) {
                        card_surface(dc, rp(12, rows[a].0, w - 12, rows[b].1), card, sc(14), false);
                    }
                    for (i, n) in nets.iter().enumerate() {
                        let rc = shift(rs[i].0, pad);
                        let t = ease(((age - 40.0 * i as f32) / 220.0).clamp(0.0, 1.0));
                        if t < 1.0 {
                            BUSY.set(true);
                        }
                        let ink = |c: u32| if glass_mode { c } else { mix(card, c, t) };
                        let busy = joining.as_deref() == Some(n.ssid.as_str());
                        if n.connected {
                            card_surface(dc, rc, card, sc(14), true);
                        } else if others.last() != Some(&i) {
                            let hrc = RECT { left: rc.left + sc(48), top: rc.bottom - 1, right: rc.right - sc(14), bottom: rc.bottom };
                            if glass_mode {
                                fill_a(dc, hrc, ink_text, 24, 0);
                            } else {
                                fill(dc, hrc, mix(card, pal().text, 0.08), 0);
                            }
                        }
                        let open = hot(Act::Net(i)) || (n.connected && hot(Act::NetOff));
                        g(Act::Net(i), RECT { left: rc.left + sc(4), top: rc.top + sc(4), right: rc.right - sc(4), bottom: rc.bottom - sc(4) }, card, if glass_mode { rgb(255, 255, 255) } else { mix(card, pal().text, 0.045) }, sc(10));
                        let lit = if busy { BUSY.set(true); (now / 230 % 4) as i32 } else { arcs_lit(n.q) };
                        let online = !matches!(state, Link::NoInternet(_));
                        let cy = (rc.top + rc.bottom) / 2;
                        let arc = if n.connected || busy { ink_acc } else { ink_text };
                        wifi_glyph(dc, rc.left + sc(26), cy - sc(1), sc(16), lit, ink(arc), ink(mix(ink_dim, card, 0.55)), if n.connected && !online { 2 } else { 0 });
                        let saved = n.profile.is_some();
                        let (sub, sub_c) = if busy {
                            (format!("{}{}", t!("Подключение", "Connecting", ja: "接続中", pt: "Conectando", zh: "正在连接"), &"...."[..(now / 400 % 4) as usize]), ink_acc)
                        } else if n.connected {
                            let q = conn.map(|c| c.0).unwrap_or(n.q);
                            match conn {
                                _ if !online => (t!("Подключено, без интернета", "Connected, no internet", ja: "接続済み、インターネットなし", pt: "Conectado, sem internet", zh: "已连接，无 Internet").into(), WARN),
                                Some((_, _, rx, tx)) if open => (format!("↓{rx} ↑{tx} {} · {}", t!("Мбит/с", "Mbps", ja: "Mbps", pt: "Mbps", zh: "Mbps"), auth_name(n.auth)), ink_dim),
                                Some((_, phy, ..)) => (format!("{} · {phy} · {q}%", t!("Подключено", "Connected", ja: "接続済み", pt: "Conectado", zh: "已连接")), ink_dim),
                                None => (format!("{} · {q}%", t!("Подключено", "Connected", ja: "接続済み", pt: "Conectado", zh: "已连接")), ink_dim),
                            }
                        } else if !n.secure {
                            (t!("Открытая сеть", "Open network", ja: "オープン ネットワーク", pt: "Rede aberta", zh: "开放网络").into(), WARN)
                        } else if saved {
                            (t!("Сохранена", "Saved", ja: "保存済み", pt: "Salva", zh: "已保存").into(), ink_dim)
                        } else {
                            (String::new(), ink_dim)
                        };
                        let right = rc.right - sc(118);
                        SelectObject(dc, if n.connected { f_semi } else { f_txt });
                        if sub.is_empty() {
                            text(dc, &n.ssid, RECT { left: rc.left + sc(48), right, ..rc }, ink(ink_text), DT_LEFT);
                        } else {
                            text(dc, &n.ssid, RECT { left: rc.left + sc(48), top: cy - sc(19), right, bottom: cy + sc(1) }, ink(ink_text), DT_LEFT);
                            SelectObject(dc, f_small);
                            text(dc, &sub, RECT { left: rc.left + sc(48), top: cy, right, bottom: cy + sc(18) }, ink(sub_c), DT_LEFT);
                        }
                        if busy {
                            let (l, rr) = (rc.left + sc(48), rc.right - sc(16));
                            let span = rr - l;
                            let p = (now % 1300) as f32 / 1300.0;
                            let a = l + ((span as f32) * (ease(p) * 1.3 - 0.3)) as i32;
                            let b = a + span * 3 / 10;
                            fill(dc, RECT { left: l, top: rc.bottom - sc(5), right: rr, bottom: rc.bottom - sc(3) }, mix(card, ink_acc, 0.18), sc(2));
                            fill(dc, RECT { left: a.max(l), top: rc.bottom - sc(5), right: b.min(rr), bottom: rc.bottom - sc(3) }, ink_acc, sc(2));
                        }
                        if n.connected {
                            if open {
                                if let Some(&(ob, _)) = rs.iter().find(|(_, a)| *a == Act::NetOff) {
                                    let obp = shift(ob, pad);
                                    g(Act::NetOff, obp, card, mix(card, BAD, 0.14), obp.bottom - obp.top);
                                    SelectObject(dc, f_semi);
                                    text(dc, t!("Отключиться", "Disconnect", ja: "切断", pt: "Desconectar", zh: "断开连接"), obp, if hot(Act::NetOff) { BAD } else { ink_dim }, DT_CENTER);
                                }
                            } else {
                                SelectObject(dc, f_glyph);
                                text(dc, "\u{E73E}", RECT { left: rc.right - sc(44), right: rc.right - sc(14), ..rc }, ink(ink_acc), DT_CENTER);
                            }
                        } else if open && !busy {
                            SelectObject(dc, f_semi);
                            let action = if saved || !n.secure { t!("Подключить", "Connect", ja: "接続", pt: "Conectar", zh: "连接") } else { t!("Ввести пароль", "Enter password", ja: "パスワードを入力", pt: "Digite a senha", zh: "输入密码") };
                            text(dc, action, RECT { left: rc.right - sc(130), right: rc.right - sc(16), ..rc }, ink_acc, DT_RIGHT);
                        } else if n.secure && !busy {
                            SelectObject(dc, f_gs);
                            text(dc, "\u{E72E}", RECT { left: rc.right - sc(42), right: rc.right - sc(14), ..rc }, ink(mix(ink_dim, card, 0.35)), DT_CENTER);
                        }
                    }
                });
            }
            if let Some(&(lr, la)) = rs.iter().find(|(_, a)| matches!(a, Act::Settings(_))) {
                let lrp = shift(lr, pad);
                g(la, lrp, pal().bg, rgb(255, 255, 255), sc(10));
                SelectObject(dc, f_txt);
                text(dc, t!("Параметры сети", "Network settings", ja: "ネットワーク設定", pt: "Configurações de rede", zh: "网络设置"), RECT { left: lrp.left + sc(8), ..lrp }, ink_acc, DT_LEFT);
                SelectObject(dc, f_gs);
                text(dc, "\u{E76C}", RECT { left: lrp.right - sc(34), ..lrp }, ink_dim, DT_CENTER);
            }
            if let Some(&(vr, va)) = rs.iter().find(|(_, a)| matches!(a, Act::Settings("ms-settings:network-vpn"))) {
                let vrp = shift(vr, pad);
                g(va, vrp, pal().bg, rgb(255, 255, 255), sc(10));
                SelectObject(dc, f_txt);
                text(dc, "VPN", vrp, ink_acc, DT_CENTER);
            }
            if let Some((ssid, mx, my, t0)) = CTX.with_borrow(|c| c.clone()) {
                let items = ctx_items(&ssid);
                let t = ease((now_ms().saturating_sub(t0) as f32 / 150.0).min(1.0));
                if t < 1.0 {
                    BUSY.set(true);
                }
                let full = sc(12 + CTX_ROW * items.len() as i32);
                let mr = RECT { left: mx + pad, top: my + pad, right: mx + pad + sc(CTX_W), bottom: my + pad + (full as f32 * (0.4 + 0.6 * t)) as i32 };
                fill(dc, RECT { left: mr.left - 1, top: mr.top + sc(2), right: mr.right + 1, bottom: mr.bottom + sc(4) }, mix(pal().bg, 0, if style().light() { 0.12 } else { 0.5 }), sc(14));
                card_surface(dc, mr, card, sc(12), false);
                for ((ir, a), (label, what)) in ctx_rects().iter().zip(&items) {
                    let irp = shift(*ir, pad);
                    if irp.bottom > mr.bottom - sc(4) {
                        break;
                    }
                    g(*a, irp, card, if *what == 2 { mix(card, BAD, 0.12) } else { rgb(255, 255, 255) }, sc(8));
                    SelectObject(dc, f_txt);
                    text(dc, label, RECT { left: irp.left + sc(12), ..irp }, if *what == 2 { BAD } else { ink_text }, DT_LEFT);
                }
            }
        }
        Kind::Menu => {
            MHEAD.with_borrow(|hd| {
                if let Some((ic, glyph, title, sub)) = hd {
                    let tile = rp(14, 12, 48, 46);
                    if glass_mode {
                        fill_a(dc, tile, ink_acc, 42, sc(10));
                    } else {
                        fill(dc, tile, mix(pal().bg, pal().accent, 0.16), sc(10));
                    }
                    if !ic.is_null() {
                        draw_icon(dc, tile.left + sc(5), tile.top + sc(5), *ic, sc(24));
                    } else {
                        SelectObject(dc, f_glyph);
                        text(dc, glyph, tile, ink_acc, DT_CENTER);
                    }
                    SelectObject(dc, f_title);
                    text(dc, title, rp(60, 10, w - 14, 32), ink_text, DT_LEFT);
                    SelectObject(dc, f_small);
                    text(dc, sub, rp(60, 30, w - 14, 48), ink_dim, DT_LEFT);
                    let msep = rp(12, MHEAD_H + 4, w - 12, MHEAD_H + 5);
                    if glass_mode {
                        fill_a(dc, msep, ink_text, 24, 0);
                    } else {
                        fill(dc, msep, pal().line, 0);
                    }
                }
            });
            let rs = rects(k);
            MITEMS.with_borrow(|items| {
                for (rc, a) in rs.iter() {
                    let Act::Menu(i) = *a else { continue };
                    let rcp = shift(*rc, pad);
                    let it = &items[i as usize];
                    if it.sep {
                        let sline = RECT { left: rcp.left + sc(6), top: rcp.top - sc(5), right: rcp.right - sc(6), bottom: rcp.top - sc(5) + 1 };
                        if glass_mode {
                            fill_a(dc, sline, ink_text, 24, 0);
                        } else {
                            fill(dc, sline, pal().line, 0);
                        }
                    }
                    let col = if it.danger { BAD } else { ink_text };
                    g(*a, rcp, pal().bg, if it.danger { mix(pal().bg, BAD, 0.22) } else { rgb(255, 255, 255) }, sc(8));
                    let mut lx = rcp.left + sc(14);
                    if !it.icon.is_null() {
                        draw_icon(dc, lx, (rcp.top + rcp.bottom) / 2 - sc(8), it.icon, sc(16));
                        lx += sc(26);
                    }
                    let mut rx = rcp.right - sc(14);
                    if it.on {
                        let (cy, d) = ((rcp.top + rcp.bottom) / 2, sc(4));
                        fill(dc, RECT { left: rx - 2 * d, top: cy - d, right: rx, bottom: cy + d }, ink_acc, 2 * d);
                        rx -= sc(18);
                    }
                    SelectObject(dc, f_small);
                    if !it.hint.is_empty() {
                        text(dc, &it.hint, RECT { left: lx, right: rx, ..rcp }, ink_dim, DT_RIGHT);
                    }
                    SelectObject(dc, f_txt);
                    text(dc, &it.label, RECT { left: lx, right: rx - match it.hint.chars().count() { 0 => 0, 1..=2 => sc(20), _ => sc(96) }, ..rcp }, if it.on { ink_acc } else { col }, DT_LEFT);
                }
            });
        }
        Kind::Start => {
            // Top search capsule
            let search_end = if start_view_is_grid() { w - 158 } else { w - 24 };
            let search_rc = rp(24, 18, search_end, 60);
            card_surface(dc, search_rc, card, sc(26), false);
            SelectObject(dc, f_glyph);
            text(dc, "\u{E721}", rp(34, 18, 62, 60), ink_acc, DT_CENTER);
            SelectObject(dc, f_txt);
            let q = QUERY.with_borrow(|q| q.clone());
            if q.is_empty() {
                text(dc, t!("Введите для поиска", "Type to search apps", ja: "アプリを検索", pt: "Digite para pesquisar apps", zh: "搜索应用"), rp(71, 18, search_end - 46, 60), ink_dim, DT_LEFT);
            } else {
                text(dc, &q, rp(68, 18, search_end - 46, 60), if SELALL.get() { ink_acc } else { ink_text }, DT_LEFT);
            }
            let mut tr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            if !q.is_empty() {
                DrawTextW(dc, wide(&q).as_ptr(), -1, &mut tr, DT_SINGLELINE | DT_NOPREFIX | DT_CALCRECT);
            }
            let cx = if q.is_empty() { pad + sc(67) } else { (pad + sc(68) + tr.right).min(pad + sc(w - 68)) + sc(1) };
            fill(dc, RECT { left: cx, top: pad + sc(29), right: cx + sc(1).max(1), bottom: pad + sc(47) }, ink_acc, 0);

            let rs = rects(k);
            if let Some((kr, ka)) = rs.iter().find(|(_, a)| *a == Act::Keyboard) {
                let krp = shift(*kr, pad);
                g(*ka, krp, card, rgb(255, 255, 255), sc(14));
                SelectObject(dc, f_glyph);
                text(dc, "\u{E765}", krp, if hot(*ka) { ink_text } else { ink_dim }, DT_CENTER);
            }

            let is_grid = start_view_is_grid();
            let show_sel = SEL_ACTIVE.get() || !q.is_empty();
            let active_list = active_start_list();
            let rec_list = if is_grid { start_recommended_list() } else { Vec::new() };
            let apps = APPS.lock().unwrap();

            if is_grid {
                // Header: Pinned (+ page badge) + Add + All apps buttons
                SelectObject(dc, f_title);
                text(dc, t!("Закреплённые", "Pinned", ja: "ピン留め済み", pt: "Fixado", zh: "已固定"), rp(27, 72, 230, 98), ink_text, DT_LEFT);
                let total_pages = active_list.len().div_ceil(START_PAGE).max(1);
                if total_pages > 1 {
                    let cur_page = (SCROLL.get() / START_PAGE) + 1;
                    SelectObject(dc, f_small);
                    text(dc, &format!("{cur_page}/{total_pages}"), rp(235, 72, 309, 98), ink_dim, DT_LEFT);
                }
                if let Some((fr, fa)) = rs.iter().find(|(_, a)| *a == Act::StartAddFile) {
                    let frp = shift(*fr, pad);
                    card_surface(dc, frp, card, sc(14), false);
                    g(*fa, inset(frp, 1), card, rgb(255, 255, 255), sc(13));
                    SelectObject(dc, f_small);
                    text(dc, t!("+ Добавить", "+ Add", ja: "+ 追加", pt: "+ Adicionar", zh: "+ 添加"), frp, ink_acc, DT_CENTER);
                }
                if let Some((ar, aa)) = rs.iter().find(|(_, a)| *a == Act::StartAllToggle) {
                    let arp = shift(*ar, pad);
                    fill(dc, arp, rgb(38, 101, 209), sc(25));
                    g(*aa, inset(arp, 1), rgb(38, 101, 209), rgb(54, 126, 237), sc(24));
                    SelectObject(dc, f_small);
                    text(dc, t!("Все приложения ›", "All apps ›", ja: "すべてのアプリ ›", pt: "Todos os apps ›", zh: "所有应用  ›"), arp, rgb(255, 255, 255), DT_CENTER);
                }

                if active_list.is_empty() {
                    SelectObject(dc, f_txt);
                    text(dc, t!("Здесь пока пусто", "Nothing pinned yet", ja: "まだピン留めされていません", pt: "Nada fixado ainda", zh: "暂无已固定应用"), rp(27, 130, 401, 160), ink_text, DT_LEFT);
                    SelectObject(dc, f_small);
                    text(dc, t!("Нажмите «+ Добавить» или перейдите в «Все приложения»", "Click + Add or open All apps to pin", ja: "「+ 追加」または「すべてのアプリ」からピン留め", pt: "Clique em + Adicionar ou abra Todos os apps", zh: "点击「+ 添加」、拖放文件到此处，或在「所有应用」固定"), rp(27, 162, 401, 188), ink_dim, DT_LEFT);
                } else {
                    let drag_state = START_GRAB.get().filter(|&g| start_dragging(g));
                    let hover_dst = drag_state.and_then(|(src, _, cur)| start_slot_under(cur.0, cur.1, active_list.len(), SCROLL.get()).filter(|&d| d != src));
                    let mut dragged_tile: Option<(RECT, usize)> = None;

                    for (rc, a) in &rs {
                        let Act::App(i) = *a else { continue };
                        let Some(app) = active_list.get(i).and_then(|&ai| apps.get(ai)) else { continue };
                        let rcp = shift(*rc, pad);
                        if drag_state.is_some_and(|g| g.0 == i) {
                            // Leave a soft placeholder at source slot and draw dragged tile floating on top after loop.
                            fill_a(dc, rcp, ink_text, if dark { 16 } else { 12 }, sc(12));
                            dragged_tile = Some((rcp, i));
                            continue;
                        }
                        let is_drop = hover_dst == Some(i);
                        let pulse = JUST.with_borrow(|j| {
                            let age = now_ms().saturating_sub(j.1) as f32 / 1200.0;
                            if age < 1.0 && !j.0.is_empty() && app.1 == wide(&j.0) { (1.0 - age) * (1.0 - age) } else { 0.0 }
                        });
                        let sel = show_sel && i == SEL.get() && drag_state.is_none();
                        if is_drop {
                            if glass_mode {
                                fill_a(dc, rcp, ink_acc, if dark { 68 } else { 42 }, sc(12));
                            } else {
                                fill(dc, rcp, mix(pal().bg, pal().accent, 0.2), sc(12));
                            }
                            fill(dc, RECT { left: rcp.left + sc(16), top: rcp.bottom - sc(4), right: rcp.right - sc(16), bottom: rcp.bottom - sc(1) }, ink_acc, sc(3));
                        } else if pulse > 0.0 {
                            BUSY.set(true);
                            if glass_mode {
                                fill_a(dc, rcp, ink_acc, (110.0 * pulse) as u8, sc(12));
                            } else {
                                fill(dc, rcp, mix(pal().bg, pal().accent, 0.45 * pulse), sc(12));
                            }
                        } else if sel {
                            if glass_mode {
                                fill_a(dc, rcp, rgb(255, 255, 255), if dark { 42 } else { 135 }, sc(12));
                            } else {
                                fill(dc, rcp, mix(pal().bg, pal().accent, 0.14), sc(12));
                            }
                        }
                        if drag_state.is_none() {
                            let tile_hot = hot(*a) || hot(Act::StartUnpin(i));
                            let key = rcp.top * 4096 + rcp.left + 1_000_000;
                            if glass_mode {
                                glow_a(dc, key, tile_hot, rcp, rgb(255, 255, 255), rgb(255, 255, 255), 0, if dark { 42 } else { 96 }, sc(12));
                            } else {
                                glow(dc, key, tile_hot, rcp, if sel { mix(pal().bg, pal().accent, 0.14) } else { pal().bg }, pal().hover, sc(12));
                            }
                        }
                        if sel {
                            fill(dc, RECT { left: rcp.left + sc(26), top: rcp.bottom - sc(4), right: rcp.right - sc(26), bottom: rcp.bottom - sc(2) }, ink_acc, sc(2));
                        }
                        let hover = hv(4_000_000 + i as i32, hot(*a) && drag_state.is_none());
                        let ic_sz = sc(36) + (sc(4) as f32 * hover) as i32;
                        let ix = (rcp.left + rcp.right - ic_sz) / 2;
                        let iy = rcp.top + sc(10) - (sc(5) as f32 * hover) as i32;
                        let ic = start_tile_icon(&app.1);
                        if !ic.is_null() {
                            draw_icon(dc, ix, iy, ic, ic_sz);
                        } else {
                            let badge = RECT { left: ix, top: iy, right: ix + ic_sz, bottom: iy + ic_sz };
                            if glass_mode {
                                fill_a(dc, badge, ink_acc, 56, sc(10));
                            } else {
                                fill(dc, badge, mix(card, pal().accent, 0.18), sc(10));
                            }
                            SelectObject(dc, f_title);
                            let init: String = app.0.chars().take(1).collect();
                            text(dc, &init, badge, ink_acc, DT_CENTER);
                        }
                        SelectObject(dc, f_tile_app);
                        let label_rc = RECT { left: rcp.left + sc(4), top: rcp.top + sc(50), right: rcp.right - sc(4), bottom: rcp.bottom - sc(2) };
                        text_wrap(dc, &app.0, label_rc, ink_text, DT_CENTER | DT_TOP | DT_WORDBREAK | DT_WORD_ELLIPSIS | DT_END_ELLIPSIS);

                        // Hover-only quick remove badge (`×`) at top-right of tile
                        if drag_state.is_none() && (hot(*a) || hot(Act::StartUnpin(i))) {
                            let xr = RECT { left: rcp.right - sc(22), top: rcp.top + sc(4), right: rcp.right - sc(4), bottom: rcp.top + sc(22) };
                            let xhot = hot(Act::StartUnpin(i));
                            if xhot {
                                fill_a(dc, xr, BAD, 235, sc(18));
                            } else if glass_mode {
                                fill_a(dc, xr, ink_text, if dark { 42 } else { 24 }, sc(18));
                            } else {
                                fill(dc, xr, mix(card, pal().text, 0.14), sc(18));
                            }
                            SelectObject(dc, f_gs);
                            text(dc, "\u{E711}", xr, if xhot { rgb(255, 255, 255) } else { ink_text }, DT_CENTER);
                        }
                    }

                    if let (Some((orig_rc, i)), Some((_, down, cur))) = (dragged_tile, drag_state) {
                        if let Some(app) = active_list.get(i).and_then(|&ai| apps.get(ai)) {
                            let (dx, dy) = (cur.0 - down.0, cur.1 - down.1);
                            let frc = RECT { left: orig_rc.left + dx, top: orig_rc.top + dy, right: orig_rc.right + dx, bottom: orig_rc.bottom + dy };
                            fill_a(dc, RECT { left: frc.left - sc(2), top: frc.top + sc(4), right: frc.right + sc(2), bottom: frc.bottom + sc(7) }, rgb(0, 0, 0), 64, sc(14));
                            card_surface(dc, frc, card, sc(12), true);
                            let ic_sz = sc(36);
                            let ix = (frc.left + frc.right - ic_sz) / 2;
                            let iy = frc.top + sc(10);
                            let ic = start_tile_icon(&app.1);
                            if !ic.is_null() {
                                draw_icon(dc, ix, iy, ic, ic_sz);
                            }
                            SelectObject(dc, f_tile_app);
                            text_wrap(dc, &app.0, RECT { left: frc.left + sc(4), top: frc.top + sc(50), right: frc.right - sc(4), bottom: frc.bottom - sc(2) }, ink_text, DT_CENTER | DT_TOP | DT_WORDBREAK | DT_WORD_ELLIPSIS | DT_END_ELLIPSIS);
                        }
                    }
                }

                // Keep the frequent list beside the grid so the menu stays clear of the Dock.
                let mid_sep = rp(419, 80, 420, 391);
                if glass_mode {
                    fill_a(dc, mid_sep, ink_text, 28, 0);
                } else {
                    fill(dc, mid_sep, pal().line, 0);
                }
                SelectObject(dc, f_title);
                text(dc, t!("Рекомендуем", "Recommended", ja: "おすすめ", pt: "Recomendado", zh: "常用应用"), rp(440, 72, w - 24, 98), ink_text, DT_LEFT);

                for (rc, a) in &rs {
                    let Act::StartRec(idx) = *a else { continue };
                    let Some(app) = rec_list.get(idx).and_then(|&ai| apps.get(ai)) else { continue };
                    let rcp = shift(*rc, pad);
                    card_surface(dc, rcp, card, sc(24), false);
                    g(*a, inset(rcp, 1), card, rgb(255, 255, 255), sc(22));
                    let ic = start_tile_icon(&app.1);
                    let ic_sz = sc(32);
                    let ix = rcp.left + sc(12);
                    let iy = (rcp.top + rcp.bottom - ic_sz) / 2;
                    if !ic.is_null() {
                        draw_icon(dc, ix, iy, ic, ic_sz);
                    }
                    let tr = RECT { left: ix + ic_sz + sc(12), top: rcp.top + sc(10), right: rcp.right - sc(12), bottom: rcp.top + sc(31) };
                    SelectObject(dc, f_semi);
                    text(dc, &app.0, tr, ink_text, DT_LEFT | DT_END_ELLIPSIS);
                    SelectObject(dc, f_small);
                    let sub = if uses(&app.0.to_lowercase()) > 0 {
                        t!("Недавно открывали", "Frequently used", ja: "よく使うアプリ", pt: "Mais usado", zh: "最近常用")
                    } else {
                        t!("Быстрый запуск", "Quick launch", ja: "クイック起動", pt: "Acesso rápido", zh: "快速启动")
                    };
                    text(dc, sub, RECT { top: tr.bottom, bottom: rcp.bottom - sc(8), ..tr }, ink_dim, DT_LEFT | DT_END_ELLIPSIS);
                }
            } else {
                // All Apps or Search Results list view
                SelectObject(dc, f_title);
                if q.is_empty() {
                    text(dc, t!("Все приложения", "All apps", ja: "すべてのアプリ", pt: "Todos os apps", zh: "所有应用"), rp(27, 69, 320, 95), ink_text, DT_LEFT);
                    if let Some((ar, aa)) = rs.iter().find(|(_, a)| *a == Act::StartAllToggle) {
                        let arp = shift(*ar, pad);
                        card_surface(dc, arp, card, sc(14), false);
                        g(*aa, inset(arp, 1), card, rgb(255, 255, 255), sc(13));
                        SelectObject(dc, f_small);
                        text(dc, t!("‹ Назад", "‹ Back", ja: "‹ 戻る", pt: "‹ Voltar", zh: "‹ 返回"), arp, ink_text, DT_CENTER);
                    }
                } else {
                    text(dc, t!("Результаты поиска", "Search results", ja: "検索結果", pt: "Resultados", zh: "搜索结果"), rp(27, 69, 320, 95), ink_text, DT_LEFT);
                }

                if active_list.is_empty() {
                    SelectObject(dc, f_txt);
                    text(dc, t!("Приложения не найдены", "No apps found", ja: "アプリが見つかりません", pt: "Nenhum app encontrado", zh: "未找到应用"), rp(27, 114, w - 27, 154), ink_dim, DT_LEFT);
                }

                for (rc, a) in &rs {
                    let Act::App(i) = *a else { continue };
                    let Some(app) = active_list.get(i).and_then(|&ai| apps.get(ai)) else { continue };
                    let rcp = shift(*rc, pad);
                    let pulse = JUST.with_borrow(|j| {
                        let age = now_ms().saturating_sub(j.1) as f32 / 1200.0;
                        if age < 1.0 && !j.0.is_empty() && app.1 == wide(&j.0) { (1.0 - age) * (1.0 - age) } else { 0.0 }
                    });
                    let sel = show_sel && i == SEL.get();
                    if pulse > 0.0 || sel {
                        BUSY.set(BUSY.get() || pulse > 0.0);
                        if glass_mode {
                            fill_a(dc, rcp, if sel { ink_acc } else { rgb(255, 255, 255) }, (42.0 + 90.0 * pulse) as u8, sc(10));
                        } else {
                            fill(dc, rcp, mix(if sel { mix(pal().bg, pal().accent, 0.14) } else { pal().bg }, pal().accent, 0.45 * pulse), sc(10));
                        }
                    }
                    g(*a, rcp, if sel { mix(pal().bg, pal().accent, 0.14) } else { pal().bg }, pal().hover, sc(10));
                    if sel {
                        fill(dc, RECT { left: rcp.left, top: rcp.top + sc(10), right: rcp.left + sc(3), bottom: rcp.bottom - sc(10) }, ink_acc, sc(3));
                    }
                    let ic = ICONS.with_borrow_mut(|m| {
                        *m.entry(app.1.clone()).or_insert_with(|| {
                            let t = lnk_target(&app.1);
                            lnk_icon(&app.1, &t)
                        })
                    });
                    let id = wstr(&app.1);
                    let folder = id.strip_prefix(GROUP);
                    if folder.is_some() {
                        SelectObject(dc, f_glyph);
                        text(dc, if folder == Some(OPEN_GROUP.lock().unwrap().as_str()) { "\u{E70D}" } else { "\u{E8B7}" }, RECT { left: rcp.left + sc(8), right: rcp.left + sc(44), ..rcp }, ink_acc, DT_CENTER);
                        SelectObject(dc, f_txt);
                    } else if !ic.is_null() {
                        draw_icon(dc, rcp.left + sc(13), (rcp.top + rcp.bottom - icon_px()) / 2, ic, icon_px());
                    }
                    if !folder.is_some() {
                        let pin_rc = RECT { left: pad + sc(w - 102), top: rcp.top + sc(7), right: pad + sc(w - 28), bottom: rcp.top + sc(33) };
                        let is_p = start_pinned(&id);
                        SelectObject(dc, f_txt);
                        let name_r = if sel && !q.is_empty() { pin_rc.left - sc(60) } else { pin_rc.left - sc(10) };
                        text(dc, &app.0, RECT { left: rcp.left + sc(52), top: rcp.top, right: name_r, bottom: rcp.bottom }, ink_text, DT_LEFT | DT_END_ELLIPSIS);
                        if sel && !q.is_empty() {
                            SelectObject(dc, f_small);
                            text(dc, "Enter ↵", RECT { left: pin_rc.left - sc(56), top: rcp.top, right: pin_rc.left - sc(8), bottom: rcp.bottom }, ink_dim, DT_RIGHT);
                        }
                        if is_p {
                            if glass_mode {
                                fill_a(dc, pin_rc, ink_acc, if dark { 56 } else { 32 }, sc(26));
                            } else {
                                fill(dc, pin_rc, mix(card, pal().accent, 0.16), sc(26));
                            }
                        } else if glass_mode {
                            fill_a(dc, pin_rc, ink_text, if dark { 22 } else { 14 }, sc(26));
                        } else {
                            fill(dc, pin_rc, mix(card, pal().text, 0.08), sc(26));
                        }
                        g(Act::StartPinToggle(i), inset(pin_rc, 1), card, rgb(255, 255, 255), sc(24));
                        SelectObject(dc, f_small);
                        let lbl = if is_p { t!("✓ Закреплено", "✓ Pinned", ja: "✓ ピン済み", pt: "✓ Fixado", zh: "✓ 已固定") } else { t!("+ Закрепить", "+ Pin", ja: "+ ピン", pt: "+ Fixar", zh: "+ 固定") };
                        text(dc, lbl, pin_rc, if is_p { ink_acc } else { ink_text }, DT_CENTER);
                    } else {
                        SelectObject(dc, f_txt);
                        text(dc, &app.0, RECT { left: rcp.left + sc(52), top: rcp.top, right: rcp.right - sc(40), bottom: rcp.bottom }, ink_text, DT_LEFT | DT_END_ELLIPSIS);
                    }
                }
            }

            // Bottom user & power bar
            let bot_sep = rp(0, h - 56, w, h - 55);
            if glass_mode {
                fill_a(dc, bot_sep, ink_text, 28, 0);
            } else {
                fill(dc, bot_sep, pal().line, 0);
            }
            let uname = std::env::var("USERNAME").unwrap_or_else(|_| "User".into());
            let av = rp(24, h - 43, 52, h - 15);
            if glass_mode {
                fill_a(dc, av, ink_acc, if dark { 72 } else { 44 }, sc(28));
            } else {
                fill(dc, av, mix(card, pal().accent, 0.2), sc(28));
            }
            SelectObject(dc, f_semi);
            let init: String = uname.chars().take(1).flat_map(char::to_uppercase).collect();
            text(dc, &init, av, ink_acc, DT_CENTER);

            let note = NOTE.with_borrow(|n| n.clone());
            let (hint, hint_semi) = match CONFIRM.get() {
                2 => (t!("Нажмите ещё раз для перезагрузки", "Click again to restart", ja: "もう一度クリックで再起動", pt: "Clique de novo para reiniciar", zh: "再次点击以重启").to_string(), false),
                3 => (t!("Нажмите ещё раз для выключения", "Click again to shut down", ja: "もう一度クリックでシャットダウン", pt: "Clique de novo para desligar", zh: "再次点击以关机").to_string(), false),
                _ if !note.is_empty() => (note, false),
                _ => (uname, true),
            };
            SelectObject(dc, if hint_semi { f_semi } else { f_small });
            text(dc, &hint, rp(62, h - 47, w - 200, h - 11), if CONFIRM.get() >= 2 { BAD } else if hint_semi { ink_text } else { ink_dim }, DT_LEFT | DT_END_ELLIPSIS);

            for (rc, a) in &rs {
                let Act::Power(p) = *a else { continue };
                let rcp = shift(*rc, pad);
                let armed = CONFIRM.get() == p as i32;
                let key = rcp.top * 4096 + rcp.left + 1_000_000;
                if glass_mode {
                    glow_a(
                        dc,
                        key,
                        armed || hot(*a),
                        rcp,
                        rgb(255, 255, 255),
                        if armed { BAD } else { rgb(255, 255, 255) },
                        if armed { 220 } else if dark { 28 } else { 104 },
                        if armed { 245 } else if dark { 64 } else { 185 },
                        sc(36),
                    );
                } else {
                    glow(dc, key, armed || hot(*a), rcp, pal().bg, if armed { BAD } else { pal().hover }, sc(36));
                }
                SelectObject(dc, f_glyph);
                text(dc, ["\u{E72E}", "\u{E708}", "\u{E777}", "\u{E7E8}"][p as usize], rcp, if armed { on_accent() } else { ink_text }, DT_CENTER);
            }
        }
    }

    SelectObject(dc, of);
}

/// Renders a flyout (`quick` | `start` | `audio`) over a synthetic dark/light wallpaper and dumps a 24-bit BMP for visual inspection.
pub(crate) unsafe fn dump_fly_bmp(kind_name: &str, dark: bool, out_path: &str) -> bool {
    struct ForceGuard(bool);
    impl Drop for ForceGuard {
        fn drop(&mut self) {
            FORCE_GLASS.set(self.0);
        }
    }
    let _fg = ForceGuard(FORCE_GLASS.replace(true));
    let k = match kind_name {
        "start" | "start_all" => Kind::Start,
        "audio" => Kind::Audio,
        _ => Kind::Quick,
    };
    SEL_ACTIVE.set(false);
    START_ALL.set(kind_name == "start_all");
    QUERY.set(String::new());
    CONFIRM.set(-1);
    read_brightness();
    read_nets();
    crate::quick::refresh();
    AUDIO_OUTS.set(list_audio_outputs());
    if k == Kind::Start {
        load_apps();
        pinned_load();
        if !PINNED_INIT.load(Relaxed) {
            let apps = APPS.lock().unwrap();
            let pairs: Vec<(String, String)> = apps.iter().map(|(n, p)| (n.clone(), wstr(p))).collect();
            drop(apps);
            let dock_targets: Vec<String> = PINS.with_borrow(|p| p.iter().map(|x| x.target.clone()).collect());
            let seed_idx = start_seed_indices(&pairs, &[], &dock_targets, uses, 12);
            let seed_paths: Vec<String> = seed_idx.into_iter().filter_map(|i| pairs.get(i).map(|x| x.1.clone())).collect();
            *PINNED.lock().unwrap() = seed_paths;
            PINNED_INIT.store(true, Relaxed); // preview-only in memory without touching disk
        }
    }
    let (win_w, win_h) = win_dims(k);
    FIN.set((100, 100));
    FLY_ALPHA.set(255);
    FLY_DARK_BG.set(dark);

    let mut bg_full = vec![0u8; (win_w * win_h * 4) as usize];
    for y in 0..win_h {
        let vt = y as f32 / win_h.max(1) as f32;
        for x in 0..win_w {
            let ht = x as f32 / win_w.max(1) as f32;
            let (r, g, b) = if dark {
                let card_boost = if x > 30 && x < win_w - 40 && y > 60 && y < win_h - 60 { 10.0 } else { 0.0 };
                (18.0 + 18.0 * ht + card_boost, 22.0 + 16.0 * vt + card_boost, 32.0 + 28.0 * (1.0 - vt) + card_boost)
            } else {
                (92.0 + 110.0 * ht * (1.0 - 0.3 * vt), 160.0 + 62.0 * (1.0 - vt), 218.0 + 30.0 * vt)
            };
            let idx = ((y * win_w + x) * 4) as usize;
            bg_full[idx] = b.clamp(0.0, 255.0) as u8;
            bg_full[idx + 1] = g.clamp(0.0, 255.0) as u8;
            bg_full[idx + 2] = r.clamp(0.0, 255.0) as u8;
            bg_full[idx + 3] = 255;
        }
    }
    let bw = (win_w / 2).max(1) as usize;
    let bh = (win_h / 2).max(1) as usize;
    let mut down = vec![0u8; bw * bh * 4];
    for y in 0..bh {
        let sy = (y * 2).min(win_h as usize - 1);
        for x in 0..bw {
            let sx = (x * 2).min(win_w as usize - 1);
            let si = (sy * win_w as usize + sx) * 4;
            let di = (y * bw + x) * 4;
            down[di..di + 4].copy_from_slice(&bg_full[si..si + 4]);
        }
    }
    let mut blur = Vec::new();
    let mut tmp = Vec::new();
    box_blur_rgba_into(&down, bw, bh, 14, &mut blur, &mut tmp);
    FLY_BG_REV.set(FLY_BG_REV.get().wrapping_add(1).max(1));
    FLY_BG.with_borrow_mut(|slot| {
        *slot = Some(FlyBackdrop { cap_x: 100, cap_y: 100, cap_w: win_w, cap_h: win_h, bw: bw as i32, bh: bh as i32, blur });
    });

    if !paint_to_dib(null_mut(), k) {
        return false;
    }

    let stride = ((win_w * 3 + 3) & !3) as usize;
    let img_sz = stride * win_h as usize;
    let mut bmp = vec![0u8; 54 + img_sz];
    bmp[0..2].copy_from_slice(b"BM");
    bmp[2..6].copy_from_slice(&((54 + img_sz) as u32).to_le_bytes());
    bmp[10..14].copy_from_slice(&54u32.to_le_bytes());
    bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
    bmp[18..22].copy_from_slice(&win_w.to_le_bytes());
    bmp[22..26].copy_from_slice(&(-win_h).to_le_bytes());
    bmp[26..28].copy_from_slice(&1u16.to_le_bytes());
    bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
    bmp[34..38].copy_from_slice(&(img_sz as u32).to_le_bytes());

    FLY_DIB.with_borrow(|fd| {
        if fd.bits.is_null() || fd.w != win_w || fd.h != win_h {
            return false;
        }
        let pxs = std::slice::from_raw_parts(fd.bits, (win_w * win_h) as usize);
        for y in 0..win_h as usize {
            let row_off = 54 + y * stride;
            for x in 0..win_w as usize {
                let p = pxs[y * win_w as usize + x];
                let a = ((p >> 24) & 0xFF) as f32 / 255.0;
                let fr = ((p >> 16) & 0xFF) as f32;
                let fg = ((p >> 8) & 0xFF) as f32;
                let fb = (p & 0xFF) as f32;
                let bi = (y * win_w as usize + x) * 4;
                let br = bg_full[bi + 2] as f32;
                let bg = bg_full[bi + 1] as f32;
                let bb = bg_full[bi] as f32;
                let out_r = (fr + br * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
                let out_g = (fg + bg * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
                let out_b = (fb + bb * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
                bmp[row_off + x * 3] = out_b;
                bmp[row_off + x * 3 + 1] = out_g;
                bmp[row_off + x * 3 + 2] = out_r;
            }
        }
        std::fs::write(out_path, &bmp).is_ok()
    })
}

// ---------- window proc ----------

unsafe extern "system" fn proc(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_TIMER && wp == 3 {
        anim_step(hw); // also for the fading-out ghost window
        return 0;
    }
    if hw != FH.get() {
        return DefWindowProcW(hw, msg, wp, lp); // ghost or a window still being created
    }
    let Some(k) = FLY.get() else { return DefWindowProcW(hw, msg, wp, lp) };
    let (x, y) = ((lp & 0xffff) as i16 as i32, (lp >> 16 & 0xffff) as i16 as i32);
    let pad = fly_pad();
    let (mx, my) = (x - pad, y - pad);
    match msg {
        WM_CLOSE if k == Kind::Start => {
            close_now();
            return 0;
        }
        WM_PAINT => paint(hw, k),
        WM_ERASEBKGND => return 1,
        WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION => {
            place_ime(hw);
            return DefWindowProcW(hw, msg, wp, lp);
        }
        WM_IME_NOTIFY if matches!(wp, 0x0003 | 0x0005) => {
            place_ime(hw);
            return DefWindowProcW(hw, msg, wp, lp);
        }
        WM_ACTIVATE if wp & 0xffff == 0 && !PREVIEW.load(Relaxed) => {
            if IN_DIALOG.get() {
                return 0;
            }
            if k == Kind::Start && win_reveal::panel_foreground() {
                close_now();
                return 0;
            }
            // A file drag that began elsewhere (desktop icon, folder window) deactivates this panel with the button still
            // down: keep Start open so the drop can land on it, and close once the button is up (timer 6).
            if k == Kind::Start && GetAsyncKeyState(VK_LBUTTON as i32) < 0 {
                SetTimer(hw, 6, 150, None);
            } else {
                DEACT.set((Some(k), now_ms()));
                close();
            }
        }
        WM_TIMER if wp == 6 => {
            if GetAsyncKeyState(VK_LBUTTON as i32) >= 0 {
                KillTimer(hw, 6);
                if GetForegroundWindow() != hw {
                    close();
                }
            }
        }
        WM_DROPFILES => on_files(hw, wp as HDROP),
        WM_TIMER if wp == 2 => {
            InvalidateRect(hw, null(), 0);
        }
        WM_TIMER => {
            if k == Kind::Cal {
                crate::notif::refresh();
            }
            if k == Kind::Wifi && PASS.with_borrow(|p| p.is_none()) {
                read_nets();
                let (w, h) = (sc(size(k).0), sc(size(k).1));
                let (win_w, win_h) = (w + 2 * pad, h + 2 * pad);
                // the panel hangs above the bar: keep its bottom edge where it is and grow / shrink upward
                let (x, _) = FIN.get();
                let y = pop_y(h) - pad;
                FIN.set((x, y));
                if fly_glass() {
                    capture_fly_backdrop(x, y, win_w, win_h);
                    SetWindowPos(hw, null_mut(), x, y, win_w, win_h, SWP_NOZORDER | SWP_NOACTIVATE);
                } else {
                    SetWindowPos(hw, null_mut(), x, y, win_w, win_h, SWP_NOZORDER | SWP_NOACTIVATE);
                    SetWindowRgn(hw, CreateRoundRectRgn(0, 0, win_w + 1, win_h + 1, rr(16), rr(16)), 1);
                }
            }
            InvalidateRect(hw, null(), 0);
        }
        WM_MOUSEMOVE => {
            if let Some((t, down, _)) = TILE_GRAB.get() {
                TILE_GRAB.set(Some((t, down, (mx, my))));
                InvalidateRect(hw, null(), 0);
            }
            if let Some((idx, down, _)) = START_GRAB.get() {
                START_GRAB.set(Some((idx, down, (mx, my))));
                InvalidateRect(hw, null(), 0);
            }
            if DRAG.get() != 0 {
                let want = if DRAG.get() == 1 { Act::VolSlide } else { Act::BrightSlide };
                if let Some((rc, a)) = rects(k).into_iter().find(|(_, a)| *a == want) {
                    slide(a, mx, rc);
                }
            }
            let o = act_at(k, mx, my).map(|a| a.1);
            if OVER.replace(o) != o || DRAG.get() != 0 {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_LBUTTONDOWN => {
            let hit = act_at(k, mx, my);
            if CTX.with_borrow(|c| c.is_some()) && !matches!(hit, Some((_, Act::Ctx(_)))) {
                CTX.set(None); // a click beside the open menu only closes it
            } else if let Some((rc, a)) = hit {
                // a tile acts when the button comes up: until then it may be a drag
                if let Act::Tile(i) = a {
                    TILE_GRAB.set(Some((i, (mx, my), (mx, my))));
                    SetCapture(hw);
                } else if let (Kind::Start, Act::App(i)) = (k, a) {
                    if start_view_is_grid() {
                        START_GRAB.set(Some((i, (mx, my), (mx, my))));
                        SetCapture(hw);
                    } else {
                        run_act(a, rc, mx);
                    }
                } else {
                    run_act(a, rc, mx);
                }
            }
            if FLY.get().is_some() {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_RBUTTONUP => {
            match (k, act_at(k, mx, my)) {
                (Kind::Start, Some((_, Act::App(i)))) => app_menu(hw, i, x, y),
                (Kind::Start, Some((_, Act::StartRec(i)))) => {
                    if let Some(&ai) = start_recommended_list().get(i) {
                        app_menu_for_idx(hw, ai, x, y);
                    }
                }
                (Kind::Start, Some((_, Act::Power(2)))) => {
                    let mut at = POINT { x, y };
                    ClientToScreen(hw, &mut at);
                    crate::restart_menu(if vert() { at.y } else { at.x });
                    return 0;
                }
                (Kind::Wifi, Some((_, Act::Net(_) | Act::NetOff))) if PASS.with_borrow(|p| p.is_none()) => {
                    let i = if let Some((_, Act::Net(i))) = act_at(k, mx, my) { i } else { NETS.with_borrow(|n| n.iter().position(|n| n.connected)).unwrap_or(0) };
                    if let Some(ssid) = NETS.with_borrow(|n| n.get(i).map(|n| n.ssid.clone())) {
                        // keep the menu inside the panel
                        let (pw, ph) = (sc(size(k).0), sc(size(k).1));
                        let mh = sc(12 + CTX_ROW * ctx_items(&ssid).len() as i32);
                        CTX.set(Some((ssid, mx.min(pw - sc(CTX_W) - sc(8)).max(sc(8)), my.min(ph - mh - sc(8)).max(sc(8)), now_ms())));
                    }
                }
                _ => {}
            }
            InvalidateRect(hw, null(), 0);
        }
        WM_LBUTTONUP => {
            if let Some(g) = START_GRAB.take() {
                ReleaseCapture();
                let count = start_pinned_list().len();
                if start_dragging(g) {
                    if let Some(dst) = start_slot_under(mx, my, count, SCROLL.get()) {
                        if dst != g.0 {
                            start_pin_move(g.0, dst);
                        }
                    }
                } else if g.0 < count {
                    let slot_i = g.0.saturating_sub(SCROLL.get());
                    let (l, t, rr, b) = start_slot_rect(slot_i);
                    run_act(Act::App(g.0), r(l, t, rr, b), mx);
                }
                if FLY.get().is_some() {
                    InvalidateRect(hw, null(), 0);
                }
            }
            if let Some(g) = TILE_GRAB.take() {
                ReleaseCapture();
                match tile_under(mx, my) {
                    // not moved: a click (a drag that came back to its own place does nothing)
                    Some(i) if i == g.0 && !dragging((g.0, g.1, (mx, my))) => {
                        let (l, t, rr, b) = tile_rect(i);
                        run_act(Act::Tile(i), r(l, t, rr, b), mx);
                    }
                    Some(i) if i != g.0 => set_order(moved(order(), g.0, i)),
                    _ => {}
                }
                if FLY.get().is_some() {
                    InvalidateRect(hw, null(), 0);
                }
            }
            let d = DRAG.replace(0);
            if d != 0 {
                ReleaseCapture();
                if d == 2 {
                    set_brightness(BRIGHT.load(Relaxed));
                }
            }
        }
        WM_MOUSEWHEEL => {
            let up = (wp >> 16) as i16 > 0;
            match k {
                Kind::Quick | Kind::Audio => add_volume(if up { 2 } else { -2 }),
                Kind::Start => {
                    if start_view_is_grid() {
                        let max_s = start_pinned_list().len().saturating_sub(START_PAGE).div_ceil(START_COLS) * START_COLS;
                        SCROLL.set(if up { SCROLL.get().saturating_sub(START_COLS) } else { (SCROLL.get() + START_COLS).min(max_s) });
                    } else {
                        let max_s = filtered().len().saturating_sub(ROWS);
                        SCROLL.set(if up { SCROLL.get().saturating_sub(2) } else { (SCROLL.get() + 2).min(max_s) });
                    }
                }
                _ => {}
            }
            InvalidateRect(hw, null(), 0);
        }
        WM_KEYDOWN if k == Kind::Start && matches!(wp as u16, VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN) => {
            SEL_ACTIVE.set(true);
            if start_view_is_grid() {
                let n = start_pinned_list().len();
                if n > 0 {
                    let s = start_grid_move(SEL.get(), n, START_COLS, wp as u32);
                    SEL.set(s);
                    let cur_sc = SCROLL.get();
                    if s < cur_sc {
                        SCROLL.set((s / START_COLS) * START_COLS);
                    } else if s >= cur_sc + START_PAGE {
                        SCROLL.set(((s / START_COLS) + 1 - START_ROWS) * START_COLS);
                    }
                    InvalidateRect(hw, null(), 0);
                }
            } else if wp == VK_DOWN as usize || wp == VK_UP as usize {
                // arrows move the row Enter opens; the list scrolls to keep it in view
                let n = filtered().len();
                if n > 0 {
                    let s = if wp == VK_DOWN as usize { (SEL.get() + 1).min(n - 1) } else { SEL.get().saturating_sub(1) };
                    SEL.set(s);
                    SCROLL.set(SCROLL.get().min(s).max((s + 1).saturating_sub(ROWS)));
                    InvalidateRect(hw, null(), 0);
                }
            }
        }
        WM_CHAR => {
            let c = wp as u32;
            if c == 27 {
                if CTX.with_borrow(|c| c.is_some()) {
                    CTX.set(None);
                } else if PASS.with_borrow(|p| p.is_some()) {
                    PASS.set(None);
                } else if k == Kind::Start && QUERY.with_borrow(|q| !q.is_empty()) {
                    QUERY.set(String::new()); // Esc clears the search first, the next one closes
                    SCROLL.set(0);
                    SEL.set(0);
                    SEL_ACTIVE.set(false);
                } else if k == Kind::Start && START_ALL.get() {
                    START_ALL.set(false);
                    SCROLL.set(0);
                    SEL.set(0);
                    SEL_ACTIVE.set(false);
                } else {
                    close();
                    return 0;
                }
            } else if k == Kind::Wifi && PASS.with_borrow(|p| p.is_some()) {
                if c == 13 {
                    if let Some((i, p)) = PASS.take() {
                        NETS.with_borrow(|n| wifi_join(&n[i], &p));
                    }
                } else if let Some(p) = PASS.with_borrow_mut(|p| p.as_mut().map(|p| &mut p.1 as *mut String)) {
                    let p = &mut *p;
                    if c == 8 {
                        p.pop();
                    } else if let Some(ch) = char::from_u32(c).filter(|_| c >= 32) {
                        p.push(ch);
                    }
                }
            } else if k == Kind::Menu {
                let ch: String = char::from_u32(c).into_iter().flat_map(char::to_lowercase).collect();
                let hit = MKEYS.with_borrow_mut(|(typed, keys)| {
                    typed.push_str(&if ch.is_ascii() { ch } else { flip_layout(&ch) });
                    let hit = keys.iter().position(|k| *k == typed.as_str());
                    if !keys.iter().any(|k| k.starts_with(typed.as_str())) {
                        typed.clear();
                    }
                    hit
                });
                if let Some(i) = hit {
                    close();
                    if let Some(pick) = MPICK.take() {
                        pick(i);
                    }
                    return 0;
                }
            } else if k == Kind::Start {
                if c == 13 {
                    if launch(SEL.get()) {
                        close();
                        return 0;
                    }
                } else {
                    QUERY.with_borrow_mut(|q| {
                        let all = SELALL.replace(false);
                        if c == 1 {
                            SELALL.set(!q.is_empty()); // Ctrl+A
                        } else if c == 127 {
                            // Ctrl+Backspace: the last word
                            if all { q.clear() } else { let t = q.trim_end().len(); q.truncate(q[..t].rfind(' ').map_or(0, |i| i + 1)); }
                        } else if c == 8 {
                            if all { q.clear() } else { q.pop(); }
                        } else if let Some(ch) = char::from_u32(c).filter(|_| c >= 32) {
                            if all { q.clear() }
                            q.push(ch);
                        }
                    });
                    SCROLL.set(0);
                    SEL.set(0);
                    SEL_ACTIVE.set(QUERY.with_borrow(|q| !q.is_empty()));
                    find_loose_exes(hw);
                    place_ime(hw);
                }
            }
            InvalidateRect(hw, null(), 0);
            repaint_bar();
        }
        _ => return DefWindowProcW(hw, msg, wp, lp),
    }
    0
}

fn ime_anchor(text_w: i32, win_w: i32, left: i32, right_pad: i32, top: i32, bottom: i32) -> (POINT, POINT) {
    let x = (left + text_w.max(0)).min((win_w - right_pad).max(left)) + 1;
    (POINT { x, y: top }, POINT { x, y: bottom })
}

/// Anchors the IME composition & candidate window at the search caret so Chinese/Japanese IME popups open under the search box instead of screen (0, 0).
unsafe fn place_ime(hw: HWND) {
    use windows_sys::Win32::UI::Input::Ime::{CANDIDATEFORM, CFS_CANDIDATEPOS, CFS_POINT, COMPOSITIONFORM, ImmGetContext, ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionWindow};
    thread_local! {
        static IN_IME: Cell<bool> = const { Cell::new(false) };
    }
    if IN_IME.replace(true) {
        return;
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            IN_IME.set(false);
        }
    }
    let _guard = Guard;
    let Some(k) = FLY.get() else { return };
    let text = match k {
        Kind::Start => QUERY.with_borrow(|q| q.clone()),
        Kind::Wifi => match PASS.with_borrow(|p| p.as_ref().map(|x| x.1.clone())) {
            Some(p) => p,
            None => return,
        },
        _ => return,
    };
    let mut rc: RECT = zeroed();
    if GetClientRect(hw, &mut rc) == 0 {
        return;
    }
    let f = CreateFontW(-sc(14), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide(ui_face()).as_ptr());
    let dc = GetDC(hw);
    let old = SelectObject(dc, f);
    let mut tr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if !text.is_empty() {
        DrawTextW(dc, wide(&text).as_ptr(), -1, &mut tr, DT_SINGLELINE | DT_NOPREFIX | DT_CALCRECT);
    }
    SelectObject(dc, old);
    ReleaseDC(hw, dc);
    DeleteObject(f);
    let pad = fly_pad();
    let inner_w = (rc.right - 2 * pad).max(sc(100));
    let (mut comp_pos, mut cand_pos) = match k {
        Kind::Start => ime_anchor(tr.right, inner_w, sc(68), sc(68), sc(26), sc(58)),
        Kind::Wifi => ime_anchor(tr.right, inner_w, sc(24), sc(24), sc(94), sc(130)),
        _ => return,
    };
    comp_pos.x += pad;
    comp_pos.y += pad;
    cand_pos.x += pad;
    cand_pos.y += pad;
    let imc = ImmGetContext(hw);
    if imc.is_null() {
        return;
    }
    let mut cf: COMPOSITIONFORM = zeroed();
    cf.dwStyle = CFS_POINT;
    cf.ptCurrentPos = comp_pos;
    ImmSetCompositionWindow(imc, &cf);
    let mut cand: CANDIDATEFORM = zeroed();
    cand.dwStyle = CFS_CANDIDATEPOS;
    cand.ptCurrentPos = cand_pos;
    ImmSetCandidateWindow(imc, &cand);
    ImmReleaseContext(hw, imc);
}

#[cfg(test)]
mod tile_glide_tests {
    #[test]
    fn glides_reach_their_place() {
        let mut x = 0.0;
        for _ in 0..10 {
            x = super::glide(x, 100.0, 16.0);
        }
        assert!(x > 85.0 && x < 100.0, "{x}");
        assert_eq!(super::glide(0.0, 100.0, 500.0), 100.0); // the panel just opened: no glide
    }
}

#[cfg(test)]
mod group_tests {
    #[test]
    fn folders_keep_their_apps_until_opened() {
        let p = |s: &str| format!(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\{s}");
        assert_eq!(super::group_of(&p(r"Git\Git Bash.lnk")), Some("Git"));
        assert_eq!(super::group_of(&p("Paint.lnk")), None);
        let paths = vec!["group:Git".to_string(), p(r"Git\Git Bash.lnk"), p(r"Git\Git GUI.lnk"), p("Paint.lnk"), p(r"Solo\Solo.lnk")];
        assert_eq!(super::grouped(&paths, vec![], ""), [0, 3, 4]); // a folder with one app has no row: the app is listed
        assert_eq!(super::grouped(&paths, vec![], "Git"), [0, 1, 2, 3, 4]);
        assert_eq!(super::grouped(&paths, vec![3], ""), [3, 0, 4]);
    }
}

#[cfg(test)]
mod tests {
    use super::{flip_layout, score, init, is_open, toggle, close_now, Kind, FLY, FH, GetModuleHandleW, SetProcessDPIAware, null, null_mut, DestroyWindow, IsWindow};

    #[test]
    fn layout_flip_both_ways() {
        assert_eq!(flip_layout("сркщьу"), "chrome");
        assert_eq!(flip_layout("ntktuhfv"), "телеграм");
        assert_eq!(flip_layout("vs code"), "мы сщву");
    }

    /// The Win button always opens Start: a press right after a close is not dropped, and a state left saying "open" with no
    /// window behind it (CreateWindowExW failed) does not turn the button into a close-only no-op.
    #[test]
    fn win_button_always_opens_start() {
        unsafe {
            SetProcessDPIAware();
            init(GetModuleHandleW(null()));
            toggle(Kind::Start);
            assert!(is_open(Kind::Start), "the first press opens Start");
            toggle(Kind::Start);
            assert!(!is_open(Kind::Start), "the second press closes it");
            toggle(Kind::Start);
            assert!(is_open(Kind::Start), "a press right after the close opens it again");
            let live = FH.get();
            assert!(!live.is_null() && IsWindow(live) != 0);
            DestroyWindow(live);
            close_now();
            // the window is gone but the state still says "open" (what a failed creation or a kill behind our back leaves)
            FLY.set(Some(Kind::Start));
            FH.set(null_mut());
            toggle(Kind::Start);
            assert!(is_open(Kind::Start) && IsWindow(FH.get()) != 0, "the press opens a real panel");
            close_now();
        }
    }

    #[test]
    fn shell_transition_retires_start_before_and_after_deactivation() {
        use super::{any_open, close, yield_to_shell};
        unsafe {
            init(GetModuleHandleW(null()));
            toggle(Kind::Start);
            let live = FH.get();
            assert_ne!(IsWindow(live), 0);
            yield_to_shell();
            assert!(!any_open() && IsWindow(live) == 0);
            toggle(Kind::Start);
            let fading = FH.get();
            close();
            yield_to_shell();
            assert_eq!(IsWindow(fading), 0);
            toggle(Kind::Cal);
            yield_to_shell();
            assert!(is_open(Kind::Cal));
            close_now();
        }
    }

    #[test]
    fn apple_glass_keeps_light_surfaces_on_dark_and_light_desktops() {
        assert!(!super::dark_surface(true, true));
        assert!(!super::dark_surface(true, false));
        assert!(super::dark_surface(false, true));
        assert!(!super::dark_surface(false, false));
    }

    #[test]
    fn ranking() {
        assert_eq!(score("visual studio code", "vis"), Some(0));
        assert_eq!(score("visual studio code", "cod"), Some(1));
        assert_eq!(score("visual studio code", "vsc"), Some(2));
        assert_eq!(score("calculator", "cul"), Some(3));
        assert_eq!(score("calculator", "xyz"), None);
        assert_eq!(score("calculator", ""), None);
        assert_eq!(score("v", "v"), Some(0)); // one-letter initials do not count, the prefix does
    }

    #[test]
    fn ime_anchor_stays_inside_search_box() {
        let (c0, p0) = super::ime_anchor(0, 480, 64, 64, 26, 58);
        assert_eq!((c0.x, c0.y, p0.x, p0.y), (65, 26, 65, 58));
        let (c1, p1) = super::ime_anchor(80, 480, 64, 64, 26, 58);
        assert_eq!((c1.x, c1.y, p1.x, p1.y), (145, 26, 145, 58));
        let (c2, p2) = super::ime_anchor(900, 480, 64, 64, 26, 58);
        assert_eq!((c2.x, c2.y, p2.x, p2.y), (417, 26, 417, 58));
    }
}

#[cfg(test)]
mod tile_tests {
    use super::*;

    #[test]
    fn saved_order_survives_junk_and_moves() {
        assert_eq!(parse_order(""), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(parse_order("2 2 99 x 0"), [2, 0, 1, 3, 4, 5, 6, 7, 8]);
        let o = parse_order("");
        assert_eq!(moved(o, 0, 2), [1, 2, 0, 3, 4, 5, 6, 7, 8]);
        assert_eq!(moved(o, 8, 0), [8, 0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(moved(o, 4, 4), o);
    }

    #[test]
    fn quick_bento_slots_do_not_overlap_and_stay_in_bounds() {
        let slots: Vec<(i32, i32, i32, i32)> = (0..9).map(super::slot_rect).collect();
        for (i, &(l, t, rr, b)) in slots.iter().enumerate() {
            assert!(l >= 16 && rr <= super::QUICK_W - 16, "slot {i} x out of bounds: ({l}, {rr})");
            assert!(t >= 56 && b <= super::SL_TOP - 10, "slot {i} y out of bounds: ({t}, {b})");
            assert!(rr > l && b > t, "slot {i} degenerate");
            for (j, &(l2, t2, r2, b2)) in slots.iter().enumerate().skip(i + 1) {
                let overlap = l < r2 && rr > l2 && t < b2 && b > t2;
                assert!(!overlap, "slots {i} and {j} overlap: {:?} vs {:?}", (l, t, rr, b), (l2, t2, r2, b2));
            }
        }
    }
}

#[cfg(test)]
mod start_grid_tests {
    use super::{
        move_pinned_order, parse_pinned_text, resolve_pinned_indices, start_grid_move,
        start_recommended_indices, start_seed_indices, VK_DOWN, VK_LEFT, VK_RIGHT, VK_UP,
    };

    #[test]
    fn start_pinned_prefers_pinned_then_dock_and_skips_noise() {
        let apps = vec![
            ("Git".into(), "group:Git".into()),
            ("Uninstall App".into(), r"C:\Apps\Uninstall.lnk".into()),
            ("Notepad".into(), r"C:\Apps\Notepad.lnk".into()),
            ("Chrome".into(), r"C:\Program Files\Google\Chrome\chrome.lnk".into()),
            ("WeChat".into(), r"C:\Apps\WeChat.lnk".into()),
            ("Hyper-V 快速创建".into(), r"C:\Apps\hyperv.lnk".into()),
        ];
        let pinned = vec![r"C:\Apps\WeChat.lnk".into()];
        let dock = vec![r"C:\Program Files\Google\Chrome\chrome.exe".into()];
        let res = start_seed_indices(&apps, &pinned, &dock, |name| if name == "notepad" { 5 } else { 0 }, 12);
        // Group (0), Uninstall (1), and Hyper-V (5) are skipped; pinned WeChat (4) comes first, Notepad (2) & Chrome (3) included.
        assert_eq!(res[0], 4);
        assert!(res.contains(&2));
        assert!(res.contains(&3));
        assert!(!res.contains(&0));
        assert!(!res.contains(&1));
        assert!(!res.contains(&5));
    }

    #[test]
    fn start_pinned_respects_user_order_and_never_backfills_after_init() {
        let apps = vec![
            ("Alpha".into(), r"C:\a.lnk".into()),
            ("Beta".into(), r"C:\b.lnk".into()),
            ("Gamma".into(), r"C:\c.lnk".into()),
        ];
        let pinned = vec![r"C:\c.lnk".into(), r"C:\a.lnk".into()];
        assert_eq!(resolve_pinned_indices(&apps, &pinned), vec![2, 0]);
        assert_eq!(resolve_pinned_indices(&apps, &[]), Vec::<usize>::new());
    }

    #[test]
    fn move_pinned_order_reorders_and_bounds_checks() {
        let mut list: Vec<String> = vec!["a".into(), "b".into(), "c".into(), "d".into()];
        assert!(move_pinned_order(&mut list, 0, 2));
        assert_eq!(list, vec!["b", "c", "a", "d"]);
        assert!(move_pinned_order(&mut list, 3, 1));
        assert_eq!(list, vec!["b", "d", "c", "a"]);
        assert!(!move_pinned_order(&mut list, 1, 1));
        assert!(!move_pinned_order(&mut list, 10, 0));
    }

    #[test]
    fn parse_pinned_file_distinguishes_uninitialized_from_explicit_empty() {
        assert_eq!(parse_pinned_text(""), (false, Vec::<String>::new()));
        assert_eq!(parse_pinned_text("\n  \n"), (false, Vec::<String>::new()));
        assert_eq!(parse_pinned_text("# pinned\n"), (true, Vec::<String>::new()));
        assert_eq!(
            parse_pinned_text("# pinned\nC:\\a.lnk\nC:\\a.lnk\nC:\\b.exe\n"),
            (true, vec!["C:\\a.lnk".into(), "C:\\b.exe".into()])
        );
    }

    #[test]
    fn start_recommended_picks_most_used_not_in_pinned() {
        let apps = vec![
            ("Pinned".into(), r"C:\a.lnk".into()),
            ("Less".into(), r"C:\b.lnk".into()),
            ("Frequent".into(), r"C:\c.lnk".into()),
            ("Idle".into(), r"C:\d.lnk".into()),
            ("Mid".into(), r"C:\e.lnk".into()),
        ];
        let recs = start_recommended_indices(&apps, &[0], |name| match name {
            "frequent" => 20,
            "mid" => 10,
            "less" => 2,
            _ => 0,
        });
        assert_eq!(recs, vec![2, 4, 1, 3]);
    }

    #[test]
    fn start_grid_and_frequent_apps_leave_room_for_the_footer() {
        let (width, height) = super::size(super::Kind::Start);
        for slot in 0..super::START_PAGE {
            let (l, t, r, b) = super::start_slot_rect(slot);
            assert!(l > 0 && t >= 100 && r < 419 && b < height - 56);
            assert_eq!(super::start_slot_under(super::sc(l + 12), super::sc(t + 12), super::START_PAGE, 0), Some(slot));
        }
        assert!(width - 24 - 438 >= 220);
        assert!(109 + 3 * 72 + 62 < height - 56);
        assert_eq!(super::start_slot_under(super::sc(450), super::sc(118), 12, 0), None);
    }

    #[test]
    fn start_grid_navigation_moves_within_bounds() {
        assert_eq!(start_grid_move(0, 14, 6, VK_LEFT as u32), 0);
        assert_eq!(start_grid_move(0, 14, 6, VK_RIGHT as u32), 1);
        assert_eq!(start_grid_move(0, 14, 6, VK_DOWN as u32), 6);
        assert_eq!(start_grid_move(6, 14, 6, VK_UP as u32), 0);
        assert_eq!(start_grid_move(10, 14, 6, VK_DOWN as u32), 13);
        assert_eq!(start_grid_move(13, 14, 6, VK_RIGHT as u32), 13);
    }

    #[test]
    fn fly_shell_cache_key_changes_with_rev_and_dims() {
        let base = super::fly_shell_cache_key(400, 540, 12, 376, 516, 22.0f32.to_bits(), true, false, (100, 200), 1);
        assert_eq!(base, super::fly_shell_cache_key(400, 540, 12, 376, 516, 22.0f32.to_bits(), true, false, (100, 200), 1));
        assert_ne!(base, super::fly_shell_cache_key(400, 540, 12, 376, 516, 22.0f32.to_bits(), true, false, (100, 200), 2));
        assert_ne!(base, super::fly_shell_cache_key(400, 540, 12, 376, 516, 22.0f32.to_bits(), false, false, (100, 200), 1));
        assert_ne!(base, super::fly_shell_cache_key(624, 664, 12, 600, 640, 22.0f32.to_bits(), true, false, (100, 200), 1));
    }

    #[test]
    fn quick_then_start_never_clips_in_glass_mode() {
        use super::{close_now, init, toggle, win_dims, FLY_DIB, FH, FORCE_GLASS, Kind};
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, SetProcessDPIAware};
        struct ResetForce(bool);
        impl Drop for ResetForce {
            fn drop(&mut self) {
                FORCE_GLASS.set(self.0);
                close_now();
            }
        }
        unsafe {
            SetProcessDPIAware();
            init(GetModuleHandleW(std::ptr::null()));
            let _guard = ResetForce(FORCE_GLASS.replace(true));
            toggle(Kind::Quick);
            let (qw, qh) = win_dims(Kind::Quick);
            let mut qrc: RECT = std::mem::zeroed();
            assert_ne!(GetWindowRect(FH.get(), &mut qrc), 0);
            assert_eq!((qrc.right - qrc.left, qrc.bottom - qrc.top), (qw, qh));

            close_now();
            toggle(Kind::Start);
            let (sw, sh) = win_dims(Kind::Start);
            let mut src: RECT = std::mem::zeroed();
            assert_ne!(GetWindowRect(FH.get(), &mut src), 0);
            assert_eq!((src.right - src.left, src.bottom - src.top), (sw, sh), "Start window must not inherit Quick dimensions");
            FLY_DIB.with_borrow(|fd| {
                assert_eq!((fd.w, fd.h), (sw, sh), "FLY_DIB must match Start window size");
                let pxs = std::slice::from_raw_parts(fd.bits, (sw * sh) as usize);
                // Both the right column and bottom power bar must remain visible.
                let right_px = pxs[(200 * sw + (sw - 40)) as usize];
                let bot_px = pxs[((sh - 30) * sw + (sw / 2)) as usize];
                assert!((right_px >> 24) > 100, "right region alpha={}", right_px >> 24);
                assert!((bot_px >> 24) > 100, "bottom region alpha={}", bot_px >> 24);
            });
        }
    }
}

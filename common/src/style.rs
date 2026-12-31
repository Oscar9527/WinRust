//! Shared light glass appearance and Dock preferences.
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed},
};
use windows_sys::Win32::UI::WindowsAndMessaging::{HWND_BROADCAST, PostMessageW, RegisterWindowMessageW};

/// The Dock ships one appearance. Legacy settings are left untouched.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style { Glass }

pub const ALL: [Style; 1] = [Style::Glass];

impl Style {
    pub fn name(self) -> &'static str { "glass" }
    pub fn parse(_: &str) -> Self { Self::Glass }
    pub fn square(self) -> bool { false }
    pub fn beta(self) -> bool { false }
    pub fn mono(self) -> bool { false }
    pub fn light(self) -> bool { true }
}

// Setters and the broadcast invalidate immediately. Limit filesystem
// rechecks for manual edits instead of polling each setting every second.
const FILE_RECHECK_MS:u64=30_000;
fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn cfg_dirs(name: &str) -> (Option<PathBuf>, Option<PathBuf>) {
    let pd = std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust").join(name));
    let user = std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("WinRust").join(name));
    (pd, user)
}

// Shared settings are migration defaults only. One account must not overwrite
// another user's preferences, even if its shared file has a newer timestamp.
pub(crate) fn read_cfg(name: &str) -> Option<String> {
    let (pd, user) = cfg_dirs(name);
    [user, pd].into_iter().flatten().find_map(|path| std::fs::read_to_string(path).ok())
}

thread_local! {
    static SAVE_FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn record_save_result(ok: bool) -> bool {
    if !ok { SAVE_FAILED.set(true); }
    ok
}

pub fn take_save_error() -> bool {
    SAVE_FAILED.replace(false)
}

pub(crate) fn write_cfg(name: &str, val: &str) -> bool {
    record_save_result(cfg_dirs(name).1.is_some_and(|path| {
        path.parent().is_some_and(|dir| std::fs::create_dir_all(dir).is_ok())
            && std::fs::write(path, val).is_ok()
    }))
}

/// Reload preferences shared by the style-change notification.
pub fn reload() {
    crate::reload_lang();
    for cache in [&LEFT_AT,&START_LEFT_AT,&SIDE_AT,&OPACITY_AT,&SIZE_AT,&ICON_SIZE_AT,&MON_AT] {
        cache.store(0, Relaxed);
    }
    FONT_AT.store(0, Relaxed);
    HIDE_AT.store(0, Relaxed);
    DESK_DBLCLICK_HIDE_AT.store(0, Relaxed);
}

/// The appearance is fixed, so rendering never polls a style file or environment variable.
pub fn style() -> Style { Style::Glass }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AutoHide {
    Off,
    Always,
    Smart,
}

impl AutoHide {
    pub fn parse(s: &str) -> Self {
        let t = s.trim();
        if t == "1" || t.eq_ignore_ascii_case("always") {
            Self::Always
        } else if t == "2" || t.eq_ignore_ascii_case("smart") {
            Self::Smart
        } else {
            Self::Off
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "0",
            Self::Always => "1",
            Self::Smart => "2",
        }
    }
}

/// Current taskbar auto-hide mode, re-read at most once a second from ProgramData or APPDATA override.
pub fn autohide_mode() -> AutoHide {
    if HIDE.load(Relaxed) == u8::MAX || now_ms().saturating_sub(HIDE_AT.load(Relaxed)) > FILE_RECHECK_MS {
        let m = read_cfg("autohide.txt").map_or(AutoHide::Off, |s| AutoHide::parse(&s));
        HIDE.store(m as u8, Relaxed);
        HIDE_AT.store(now_ms(), Relaxed);
    }
    match HIDE.load(Relaxed) {
        1 => AutoHide::Always,
        2 => AutoHide::Smart,
        _ => AutoHide::Off,
    }
}

/// The bar hides when the pointer is away and comes back at the screen edge (off unless mode is Always or Smart).
pub fn autohide() -> bool {
    autohide_mode() != AutoHide::Off
}

static HIDE: AtomicU8 = AtomicU8::new(u8::MAX);
static HIDE_AT: AtomicU64 = AtomicU64::new(0);

pub fn set_autohide_mode(m: AutoHide) {
    if !write_cfg("autohide.txt", m.as_str()) { return; }
    HIDE.store(m as u8, Relaxed);
    HIDE_AT.store(now_ms(), Relaxed);
}

pub fn set_autohide(on: bool) {
    set_autohide_mode(if on { AutoHide::Always } else { AutoHide::Off });
}

static LEFT: AtomicU8 = AtomicU8::new(0);
static LEFT_AT: AtomicU64 = AtomicU64::new(0);

/// Start and the pinned apps sit at the bar's left end, like Windows 10 (off unless the file says 1).
pub fn align_left() -> bool {
    if now_ms().saturating_sub(LEFT_AT.load(Relaxed)) > FILE_RECHECK_MS {
        LEFT.store(read_cfg("align-left.txt").is_some_and(|s| s.trim() == "1") as u8, Relaxed);
        LEFT_AT.store(now_ms(), Relaxed);
    }
    LEFT.load(Relaxed) == 1
}

pub fn set_align_left(on: bool) {
    if !write_cfg("align-left.txt", if on { "1" } else { "0" }) { return; }
    LEFT.store(on as u8, Relaxed);
    LEFT_AT.store(now_ms(), Relaxed);
}

static START_LEFT: AtomicU8 = AtomicU8::new(0);
static START_LEFT_AT: AtomicU64 = AtomicU64::new(0);

/// Start (Windows) button sits at the bar's far left end next to the gear, even when app buttons stay centered.
pub fn start_left() -> bool {
    if now_ms().saturating_sub(START_LEFT_AT.load(Relaxed)) > FILE_RECHECK_MS {
        START_LEFT.store(read_cfg("start-left.txt").is_some_and(|s| s.trim() == "1") as u8, Relaxed);
        START_LEFT_AT.store(now_ms(), Relaxed);
    }
    START_LEFT.load(Relaxed) == 1
}

pub fn set_start_left(on: bool) {
    if !write_cfg("start-left.txt", if on { "1" } else { "0" }) { return; }
    START_LEFT.store(on as u8, Relaxed);
    START_LEFT_AT.store(now_ms(), Relaxed);
}

/// Which screen edge the topbar sits on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Bottom,
    Top,
    Left,
    Right,
}

impl Side {
    pub fn parse(s: &str) -> Side {
        match s.trim().to_ascii_lowercase().as_str() {
            "top" => Side::Top,
            "left" => Side::Left,
            "right" => Side::Right,
            _ => Side::Bottom,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Side::Bottom => "bottom",
            Side::Top => "top",
            Side::Left => "left",
            Side::Right => "right",
        }
    }
}

static SIDE: AtomicU8 = AtomicU8::new(0);
static SIDE_AT: AtomicU64 = AtomicU64::new(0);

fn side_code(s: Side) -> u8 {
    match s {
        Side::Bottom => 0,
        Side::Left => 1,
        Side::Right => 2,
        Side::Top => 3,
    }
}

/// The bar's edge (bottom unless %APPDATA%\WinRust\side.txt names another edge).
pub fn side() -> Side {
    if now_ms().saturating_sub(SIDE_AT.load(Relaxed)) > FILE_RECHECK_MS {
        let s = read_cfg("side.txt").map_or(Side::Bottom, |s| Side::parse(&s));
        SIDE.store(side_code(s), Relaxed);
        SIDE_AT.store(now_ms(), Relaxed);
    }
    match SIDE.load(Relaxed) {
        1 => Side::Left,
        2 => Side::Right,
        3 => Side::Top,
        _ => Side::Bottom,
    }
}

pub fn set_side(s: Side) {
    if !write_cfg("side.txt", s.name()) { return; }
    SIDE.store(side_code(s), Relaxed);
    SIDE_AT.store(now_ms(), Relaxed);
}

/// The broadcast message a window gets when the style changed: call `reload()` and repaint.
pub fn msg() -> u32 {
    static M: AtomicU32 = AtomicU32::new(0);
    match M.load(Relaxed) {
        0 => {
            let n: Vec<u16> = "WinRustStyleChanged\0".encode_utf16().collect();
            let m = unsafe { RegisterWindowMessageW(n.as_ptr()) };
            M.store(m, Relaxed);
            m
        }
        m => m,
    }
}

/// Colours of one style, as COLORREF (0x00BBGGRR) like GDI wants them.
#[derive(Clone, Copy)]
pub struct Pal {
    pub bg: u32,
    pub line: u32,
    pub hover: u32,
    pub active: u32,
    pub accent: u32,
    pub text: u32,
    pub dim: u32,
}

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

/// The single light glass palette.
pub const PALS: [Pal; 1] = [Pal {
    bg: rgb(242, 245, 250), line: rgb(212, 220, 232),
    hover: rgb(228, 234, 244), active: rgb(216, 225, 238),
    accent: rgb(0, 122, 255), text: rgb(24, 28, 36), dim: rgb(96, 106, 122),
}];

pub const GOOD: u32 = rgb(48, 209, 88);
pub const WARN: u32 = rgb(255, 214, 10);
pub const BAD: u32 = rgb(255, 69, 58);

pub fn pal() -> &'static Pal { &PALS[0] }

static OPACITY: AtomicU8 = AtomicU8::new(100);
static OPACITY_AT: AtomicU64 = AtomicU64::new(0);

/// How opaque the topbar is, percent (30..=100).
pub fn bar_opacity() -> u8 {
    if now_ms().saturating_sub(OPACITY_AT.load(Relaxed)) > FILE_RECHECK_MS {
        let v = read_cfg("bar-opacity.txt").and_then(|s| s.trim().parse::<u8>().ok()).map_or(100, |v| v.clamp(30, 100));
        OPACITY.store(v, Relaxed);
        OPACITY_AT.store(now_ms(), Relaxed);
    }
    OPACITY.load(Relaxed)
}

pub fn set_bar_opacity(v: u8) {
    let v = v.clamp(30, 100);
    if !write_cfg("bar-opacity.txt", &v.to_string()) { return; }
    OPACITY.store(v, Relaxed);
    OPACITY_AT.store(now_ms(), Relaxed);
}

pub fn reset_all() {
    set_side(Side::Bottom);
    set_bar_size(1);
    set_icon_size(60);
    set_autohide(false);
    set_align_left(false);
    set_start_left(false);
    set_alttab_per_monitor(false);
    set_bar_opacity(100);
}

/// Raised light surfaces and text on the blue accent.
pub fn card() -> u32 { rgb(255, 255, 255) }
pub fn on_accent() -> u32 { rgb(255, 255, 255) }

/// `a` moved toward `b` by `t` (0..1), per channel.
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        (x + (y - x) * t.clamp(0.0, 1.0)).round() as u32
    };
    ch(0) | ch(8) << 8 | ch(16) << 16
}

/// Settings windows use a quiet, solid light background.
pub unsafe fn backdrop(_: windows_sys::Win32::Graphics::Gdi::HDC, _: windows_sys::Win32::Foundation::RECT, _: f32) {}

fn font_file(name: &str) -> bool {
    std::env::var_os("WINDIR").is_some_and(|w| PathBuf::from(w).join("Fonts").join(name).is_file())
}

const SANS_CANDIDATES: [&str; 10] = [
    "Microsoft YaHei UI",
    "PingFang SC",
    "苹方-简",
    "SF Pro SC",
    "Hiragino Sans GB",
    "HarmonyOS Sans SC",
    "MiSans",
    "Noto Sans SC",
    "Segoe UI Variable Text",
    "Segoe UI",
];

const UI_FONT_CHOICES: [&str; 11] = [
    "PingFang SC",
    "苹方-简",
    "SF Pro SC",
    "Hiragino Sans GB",
    "HarmonyOS Sans SC",
    "MiSans",
    "Noto Sans SC",
    "Microsoft YaHei UI",
    "Segoe UI Variable Text",
    "Segoe UI",
    "DengXian",
];

fn pick_sans_face(installed: &[&str]) -> &'static str {
    for &cand in &SANS_CANDIDATES {
        if installed.iter().any(|name| name.eq_ignore_ascii_case(cand)) {
            return cand;
        }
    }
    "Segoe UI"
}

fn filter_installed_ui_fonts(installed: &[&str]) -> Vec<&'static str> {
    UI_FONT_CHOICES
        .iter()
        .copied()
        .filter(|&cand| installed.iter().any(|name| name.eq_ignore_ascii_case(cand)))
        .collect()
}

fn resolve_ui_font_choice(raw: &str, installed: &[&str]) -> &'static str {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return "";
    }
    for &cand in &UI_FONT_CHOICES {
        if cand.eq_ignore_ascii_case(trimmed) && installed.iter().any(|n| n.eq_ignore_ascii_case(cand)) {
            return cand;
        }
    }
    ""
}

fn installed_font_names() -> &'static [String] {
    use windows_sys::Win32::Graphics::Gdi::{
        EnumFontFamiliesExW, GetDC, LOGFONTW, ReleaseDC, TEXTMETRICW,
    };
    unsafe extern "system" fn collect_font(
        lpelfe: *const LOGFONTW,
        _lpntme: *const TEXTMETRICW,
        _font_type: u32,
        lparam: isize,
    ) -> i32 {
        if lpelfe.is_null() || lparam == 0 {
            return 1;
        }
        let face = unsafe { &(*lpelfe).lfFaceName };
        let len = face.iter().position(|&c| c == 0).unwrap_or(face.len());
        if len > 0 {
            let mut name = String::from_utf16_lossy(&face[..len]);
            // GDI can enumerate the localized family name on Chinese Windows.
            if name.eq_ignore_ascii_case("微软雅黑 UI") {
                name = "Microsoft YaHei UI".to_owned();
            }
            if !name.starts_with('@') {
                let list = unsafe { &mut *(lparam as *mut Vec<String>) };
                if !list.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
                    list.push(name);
                }
            }
        }
        1
    }
    static NAMES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let mut names: Vec<String> = Vec::new();
        unsafe {
            let dc = GetDC(std::ptr::null_mut());
            if !dc.is_null() {
                let mut lf: LOGFONTW = std::mem::zeroed();
                lf.lfCharSet = 1; // DEFAULT_CHARSET: enumerate every installed family (system + user fonts)
                EnumFontFamiliesExW(dc, &lf, Some(collect_font), &mut names as *mut Vec<String> as isize, 0);
                ReleaseDC(std::ptr::null_mut(), dc);
            }
        }
        names
    })
}

fn detect_installed_sans() -> &'static str {
    let names = installed_font_names();
    if names.is_empty() {
        if font_file("msyh.ttc") {
            return "Microsoft YaHei UI";
        }
        return if font_file("SegUIVar.ttf") { "Segoe UI Variable Text" } else { "Segoe UI" };
    }
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    pick_sans_face(&refs)
}

static FONT_IDX: AtomicU8 = AtomicU8::new(u8::MAX);
static FONT_AT: AtomicU64 = AtomicU64::new(0);

/// Lists installed clean UI fonts available on this machine, in menu order.
pub fn installed_ui_fonts() -> Vec<&'static str> {
    let names = installed_font_names();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    filter_installed_ui_fonts(&refs)
}

/// Returns the explicit user-selected UI font family, or `""` when automatic detection is active.
pub fn ui_font_choice() -> &'static str {
    if now_ms().saturating_sub(FONT_AT.load(Relaxed)) > FILE_RECHECK_MS {
        let raw = read_cfg("font.txt").unwrap_or_default();
        let names = installed_font_names();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let resolved = resolve_ui_font_choice(&raw, &refs);
        let idx = if resolved.is_empty() {
            u8::MAX
        } else {
            UI_FONT_CHOICES.iter().position(|&c| c == resolved).map_or(u8::MAX, |i| i as u8)
        };
        FONT_IDX.store(idx, Relaxed);
        FONT_AT.store(now_ms(), Relaxed);
    }
    let idx = FONT_IDX.load(Relaxed);
    UI_FONT_CHOICES.get(idx as usize).copied().unwrap_or("")
}

/// Persists the preferred UI font family (`""` or `"auto"` resets to automatic selection) and notifies all WinRust windows.
pub fn set_ui_font_choice(face: &str) {
    let names = installed_font_names();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let resolved = resolve_ui_font_choice(face, &refs);
    let idx = if resolved.is_empty() {
        u8::MAX
    } else {
        UI_FONT_CHOICES.iter().position(|&c| c == resolved).map_or(u8::MAX, |i| i as u8)
    };
    if !write_cfg("font.txt", if resolved.is_empty() { "auto" } else { resolved }) { return; }
    FONT_IDX.store(idx, Relaxed);
    FONT_AT.store(now_ms(), Relaxed);
    unsafe { PostMessageW(HWND_BROADCAST, msg(), 0, 0) };
}

/// The proportional UI font: uses user override if valid & installed, else prefer Microsoft YaHei UI, then other CJK families and Segoe UI.
pub fn sans_face() -> &'static str {
    static AUTO: std::sync::OnceLock<&str> = std::sync::OnceLock::new();
    let custom = ui_font_choice();
    if !custom.is_empty() {
        return custom;
    }
    *AUTO.get_or_init(detect_installed_sans)
}

/// The UI font shared by all windows.
pub fn ui_face() -> &'static str { sans_face() }

/// The icon font: Segoe Fluent Icons (Windows 11, same code points) or Segoe MDL2 Assets.
pub fn icon_face() -> &'static str {
    static F: std::sync::OnceLock<&str> = std::sync::OnceLock::new();
    F.get_or_init(|| if font_file("SegoeIcons.ttf") { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_legacy_styles_resolve_to_glass() {
        for name in ["normal", " Tiling\r\n", "clear", "ruby", "", "neon"] {
            assert_eq!(Style::parse(name), Style::Glass);
        }
        assert_eq!(style(), Style::Glass);
        assert_eq!(PALS.len(), ALL.len());
    }

    #[test]
    fn mix_is_in_range() {
        assert_eq!(mix(rgb(0, 0, 0), rgb(200, 100, 50), 0.5), rgb(100, 50, 25));
    }

    #[test]
    fn side_parses_and_defaults_to_bottom() {
        assert_eq!(Side::parse(" Left
"), Side::Left);
        assert_eq!(Side::parse("right"), Side::Right);
        assert_eq!(Side::parse("TOP"), Side::Top);
        assert_eq!(Side::Top.name(), "top");
        assert_eq!(Side::parse(""), Side::Bottom);
        assert_eq!(Side::parse("unknown"), Side::Bottom);
    }

    #[test]
    fn icon_size_accepts_menu_choices_only() {
        assert_eq!(valid_icon_size(50), Some(50));
        assert_eq!(valid_icon_size(60), Some(60));
        assert_eq!(valid_icon_size(100), Some(100));
        assert_eq!(valid_icon_size(55), None);
        assert_eq!(valid_icon_size(0), None);
    }

    #[test]
    fn automatic_ui_font_prefers_yahei_and_keeps_cjk_fallbacks() {
        let installed = ["Noto Sans SC", "PingFang SC", "Microsoft YaHei UI"];
        assert_eq!(pick_sans_face(&installed), "Microsoft YaHei UI");
        assert_eq!(resolve_ui_font_choice("Noto Sans SC", &installed), "Noto Sans SC");
        assert_eq!(pick_sans_face(&["Segoe UI", "苹方-简"]), "苹方-简");
        assert_eq!(pick_sans_face(&["Noto Sans SC", "PingFang SC"]), "PingFang SC");
        assert_eq!(pick_sans_face(&["Segoe UI", "Noto Sans SC"]), "Noto Sans SC");
        assert_eq!(pick_sans_face(&["Arial"]), "Segoe UI");
        assert!(!sans_face().is_empty());
    }

    #[test]
    fn font_choice_round_trip_and_filtering() {
        let installed = ["Segoe UI", "Microsoft YaHei UI", "DengXian", "Noto Sans SC"];
        assert_eq!(
            filter_installed_ui_fonts(&installed),
            vec!["Noto Sans SC", "Microsoft YaHei UI", "Segoe UI", "DengXian"]
        );
        assert_eq!(resolve_ui_font_choice("", &installed), "");
        assert_eq!(resolve_ui_font_choice("auto\n", &installed), "");
        assert_eq!(resolve_ui_font_choice("dengxian", &installed), "DengXian");
        assert_eq!(resolve_ui_font_choice("Microsoft YaHei UI", &installed), "Microsoft YaHei UI");
        assert_eq!(resolve_ui_font_choice("PingFang SC", &installed), "");
        assert_eq!(resolve_ui_font_choice("UnknownFont", &installed), "");
    }

    #[test]
    fn autohide_mode_parses_all_three_modes() {
        assert_eq!(AutoHide::parse("0"), AutoHide::Off);
        assert_eq!(AutoHide::parse("off"), AutoHide::Off);
        assert_eq!(AutoHide::parse(""), AutoHide::Off);
        assert_eq!(AutoHide::parse("1\n"), AutoHide::Always);
        assert_eq!(AutoHide::parse("always"), AutoHide::Always);
        assert_eq!(AutoHide::parse("2\r\n"), AutoHide::Smart);
        assert_eq!(AutoHide::parse("Smart"), AutoHide::Smart);
        assert_eq!(AutoHide::Off.as_str(), "0");
        assert_eq!(AutoHide::Always.as_str(), "1");
        assert_eq!(AutoHide::Smart.as_str(), "2");
    }

    #[test]
    fn user_settings_survive_reload_without_writing_shared_files() {
        // Isolate the setting caches and the environment from the test runner.
        const CHILD: &str = "WINRUST_PREFS_TEST_ROOT";
        if let Some(root) = std::env::var_os(CHILD) {
            let root = PathBuf::from(root);
            let shared = root.join("shared/WinRust");
            std::fs::create_dir_all(&shared).unwrap();
            let user = root.join("user/WinRust");
            std::fs::create_dir_all(&user).unwrap();
            std::fs::write(user.join("style.txt"), "ruby").unwrap();
            std::fs::write(user.join("colors.txt"), "bg=000000;accent=FF0000").unwrap();
            assert_eq!(style(), Style::Glass);
            assert_eq!(pal().bg, rgb(242, 245, 250));
            std::fs::write(shared.join("side.txt"), "top").unwrap();
            assert_eq!(read_cfg("side.txt").as_deref(), Some("top"));
            set_side(Side::Left);
            set_icon_size(70);
            set_bar_size(2);
            set_align_left(true);
            set_bar_opacity(63);
            std::fs::write(shared.join("side.txt"), "bottom").unwrap();
            assert_eq!(read_cfg("side.txt").as_deref(), Some(Side::Left.name()));
            assert_eq!(std::fs::read_dir(&shared).unwrap().count(), 1);
            assert!(!take_save_error());
            std::thread::sleep(std::time::Duration::from_millis(1050));
            assert!(side() == Side::Left && align_left());
            assert_eq!((bar_size(), icon_size(), bar_opacity()), (2, 70, 63));
            std::fs::create_dir_all(root.join("user/WinRust/blocked.txt")).unwrap();
            assert!(!write_cfg("blocked.txt", "1"));
            assert!(take_save_error());
            assert!(!take_save_error());
            let file = root.join("user/WinRust/side.txt");
            std::fs::remove_file(&file).unwrap();
            std::fs::create_dir(&file).unwrap();
            set_side(Side::Right);
            assert!(take_save_error());
            assert!(side() == Side::Left);
            return;
        }
        let root = std::env::temp_dir().join(format!("winrust-prefs-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir(&root).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("user_settings_survive_reload_without_writing_shared_files")
            .env(CHILD, &root).env("ProgramData", root.join("shared")).env("APPDATA", root.join("user"))
            .env("WINRUST_STYLE", "terminal")
            .status().unwrap();
        std::fs::remove_dir_all(root).unwrap();
        assert!(status.success());
    }

    #[test]
    fn parse_desk_dblclick_hide_defaults_to_off() {
        assert!(!parse_desk_dblclick_hide(""));
        assert!(!parse_desk_dblclick_hide("0"));
        assert!(!parse_desk_dblclick_hide("false"));
        assert!(!parse_desk_dblclick_hide("maybe"));
        assert!(parse_desk_dblclick_hide("1"));
        assert!(parse_desk_dblclick_hide(" 1 \n"));
        assert!(parse_desk_dblclick_hide("TRUE"));
    }
}

static SIZE: AtomicU8 = AtomicU8::new(1);
static SIZE_AT: AtomicU64 = AtomicU64::new(0);

/// Height class of the topbar: 0 small, 1 normal (default), 2 large.
pub fn bar_size() -> u8 {
    if now_ms().saturating_sub(SIZE_AT.load(Relaxed)) > FILE_RECHECK_MS {
        let v = read_cfg("bar-size.txt").and_then(|s| s.trim().parse::<u8>().ok()).filter(|v| *v <= 2).unwrap_or(1);
        SIZE.store(v, Relaxed);
        SIZE_AT.store(now_ms(), Relaxed);
    }
    SIZE.load(Relaxed)
}

pub fn set_bar_size(v: u8) {
    if !write_cfg("bar-size.txt", &v.min(2).to_string()) { return; }
    SIZE.store(v.min(2), Relaxed);
    SIZE_AT.store(now_ms(), Relaxed);
}

static ICON_SIZE: AtomicU8 = AtomicU8::new(60);
static ICON_SIZE_AT: AtomicU64 = AtomicU64::new(0);

fn valid_icon_size(v: u8) -> Option<u8> {
    (50..=100).contains(&v).then_some(v).filter(|v| v % 10 == 0)
}

/// Icon size as a percentage of the original, 60 by default.
pub fn icon_size() -> u8 {
    if now_ms().saturating_sub(ICON_SIZE_AT.load(Relaxed)) > FILE_RECHECK_MS {
        let v = read_cfg("icon-size.txt")
            .and_then(|s| s.trim().parse::<u8>().ok()).and_then(valid_icon_size).unwrap_or(60);
        ICON_SIZE.store(v, Relaxed);
        ICON_SIZE_AT.store(now_ms(), Relaxed);
    }
    ICON_SIZE.load(Relaxed)
}

pub fn set_icon_size(v: u8) {
    let v = valid_icon_size(v).unwrap_or(60);
    if !write_cfg("icon-size.txt", &v.to_string()) { return; }
    ICON_SIZE.store(v, Relaxed);
    ICON_SIZE_AT.store(now_ms(), Relaxed);
}

static MON: AtomicU8 = AtomicU8::new(0);
static MON_AT: AtomicU64 = AtomicU64::new(0);

/// Alt+Tab lists only the windows of the monitor the active window is on (off unless the file says 1).
pub fn alttab_per_monitor() -> bool {
    if now_ms().saturating_sub(MON_AT.load(Relaxed)) > FILE_RECHECK_MS {
        MON.store(read_cfg("alttab-monitor.txt").is_some_and(|s| s.trim() == "1") as u8, Relaxed);
        MON_AT.store(now_ms(), Relaxed);
    }
    MON.load(Relaxed) == 1
}

pub fn set_alttab_per_monitor(on: bool) {
    if !write_cfg("alttab-monitor.txt", if on { "1" } else { "0" }) { return; }
    MON.store(on as u8, Relaxed);
    MON_AT.store(now_ms(), Relaxed);
}

static DESK_DBLCLICK_HIDE: AtomicU8 = AtomicU8::new(0);
static DESK_DBLCLICK_HIDE_AT: AtomicU64 = AtomicU64::new(0);

pub fn parse_desk_dblclick_hide(s: &str) -> bool {
    let t = s.trim();
    t == "1" || t.eq_ignore_ascii_case("true")
}

/// Whether double-clicking empty desktop space hides/shows icons + boxes (off by default).
pub fn desk_dblclick_hide() -> bool {
    let at = DESK_DBLCLICK_HIDE_AT.load(Relaxed);
    if at == 0 || now_ms().saturating_sub(at) > FILE_RECHECK_MS {
        let on = read_cfg("desk-dblclick-hide.txt").is_some_and(|s| parse_desk_dblclick_hide(&s));
        DESK_DBLCLICK_HIDE.store(on as u8, Relaxed);
        DESK_DBLCLICK_HIDE_AT.store(now_ms(), Relaxed);
    }
    DESK_DBLCLICK_HIDE.load(Relaxed) == 1
}

pub fn set_desk_dblclick_hide(on: bool) {
    if !write_cfg("desk-dblclick-hide.txt", if on { "1" } else { "0" }) { return; }
    DESK_DBLCLICK_HIDE.store(on as u8, Relaxed);
    DESK_DBLCLICK_HIDE_AT.store(now_ms(), Relaxed);
    unsafe { PostMessageW(HWND_BROADCAST, msg(), 0, 0) };
}

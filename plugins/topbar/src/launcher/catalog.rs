use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    fs,
    io::Write,
    path::{Path, PathBuf},
    ptr::null_mut,
};

use windows::{
    Win32::{
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        UI::Shell::{
            BHID_EnumItems, FOLDERID_CommonPrograms, FOLDERID_Programs, IEnumShellItems, IShellItem,
            KF_FLAG_DONT_VERIFY, SHCreateItemFromParsingName, SHGetKnownFolderPath, SIGDN_DESKTOPABSOLUTEPARSING,
            SIGDN_NORMALDISPLAY,
        },
    },
    core::{GUID, PCWSTR, PWSTR},
};
use windows_sys::Win32::UI::{
    Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SMALLICON, SHGetFileInfoW},
    WindowsAndMessaging::HICON,
};

#[derive(Clone, Debug)]
pub(super) struct App {
    pub name: String,
    pub target: String,
    // Keep earlier shortcuts usable as pin keys after collapsing duplicate links.
    aliases: Vec<String>,
}

impl App {
    pub(super) fn new(name: String, target: String) -> Self {
        Self { name, target, aliases: Vec::new() }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

unsafe fn take_shell_string(s: PWSTR) -> String {
    if s.is_null() {
        return String::new();
    }
    let result = unsafe { s.to_string().unwrap_or_default() };
    unsafe { CoTaskMemFree(Some(s.0.cast())) };
    result
}

unsafe fn known_folder(id: &GUID) -> Option<PathBuf> {
    let p = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()? };
    let mut len = 0;
    if p.is_null() {
        return None;
    }
    while unsafe { *p.0.add(len) } != 0 {
        len += 1;
    }
    use std::os::windows::ffi::OsStringExt;
    let path = PathBuf::from(OsString::from_wide(unsafe { std::slice::from_raw_parts(p.0, len) }));
    unsafe { CoTaskMemFree(Some(p.0.cast())) };
    Some(path)
}

fn collect_links(dir: &Path, depth: usize, apps: &mut Vec<App>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        // Avoid following junctions and symlinks into unrelated trees.
        if kind.is_dir() && depth > 0 {
            collect_links(&path, depth - 1, apps);
        } else if kind.is_file()
            && path.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk") || x.eq_ignore_ascii_case("appref-ms"))
            && let Some(name) = path.file_stem().and_then(|s| s.to_str())
        {
            apps.push(App::new(name.to_owned(), path.to_string_lossy().into_owned()));
        }
    }
}

unsafe fn shell_apps(apps: &mut Vec<App>) {
    let root = wide(r"shell:AppsFolder");
    let Ok(item) = (unsafe { SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(root.as_ptr()), None) }) else {
        return;
    };
    let Ok(items) = (unsafe { item.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) }) else {
        return;
    };
    loop {
        let mut entry = [None];
        let mut fetched = 0;
        if unsafe { items.Next(&mut entry, Some(&mut fetched)) }.is_err() || fetched == 0 {
            break;
        }
        let Some(item) = entry[0].take() else {
            continue;
        };
        let Ok(name) = (unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) }) else {
            continue;
        };
        let name = unsafe { take_shell_string(name) };
        let Ok(parsing) = (unsafe { item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING) }) else {
            continue;
        };
        let parsing = unsafe { take_shell_string(parsing) };
        if name.trim().is_empty() || parsing.trim().is_empty() {
            continue;
        }
        // Shell may return a filesystem path or a desktop-absolute parsing name.
        let target = if Path::new(&parsing).is_absolute() || parsing.starts_with("::") || parsing.starts_with("shell:")
        {
            parsing
        } else {
            format!(r"shell:AppsFolder\{parsing}")
        };
        apps.push(App::new(name, target));
    }
}

#[derive(PartialEq, Eq, Hash)]
struct LaunchKey {
    exe: String,
    args: String,
    cwd: String,
    show: i32,
}

/// Only examine shortcuts sharing a name. Never resolve missing targets,
/// start programs, or merge packaged apps, advertised or elevated links.
fn shortcut(path: &str) -> Option<LaunchKey> {
    use windows::{
        Win32::{
            System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM},
            UI::Shell::{
                IShellLinkDataList, IShellLinkW, SLDF_HAS_DARWINID, SLDF_RUN_IN_SEPARATE, SLDF_RUN_WITH_SHIMLAYER,
                SLDF_RUNAS_USER, SLGP_RAWPATH, ShellLink,
            },
        },
        core::Interface,
    };
    fn value(buf: &[u16]) -> Option<String> {
        let n = buf.iter().position(|c| *c == 0)?;
        if n + 1 >= buf.len() {
            return None;
        }
        String::from_utf16(&buf[..n]).ok()
    }
    if !Path::new(path).extension()?.eq_ignore_ascii_case("lnk") {
        return None;
    }
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        link.cast::<IPersistFile>().ok()?.Load(PCWSTR(wide(path).as_ptr()), STGM(0)).ok()?;
        let flags = link.cast::<IShellLinkDataList>().ok()?.GetFlags().ok()?;
        if flags & (SLDF_HAS_DARWINID.0 | SLDF_RUNAS_USER.0 | SLDF_RUN_IN_SEPARATE.0 | SLDF_RUN_WITH_SHIMLAYER.0) as u32
            != 0
        {
            return None;
        }
        let mut buf = [0u16; 260];
        link.GetPath(&mut buf, null_mut(), SLGP_RAWPATH.0 as u32).ok()?;
        let exe = value(&buf)?;
        if !Path::new(&exe).is_absolute() || !Path::new(&exe).extension()?.eq_ignore_ascii_case("exe") {
            return None;
        }
        buf.fill(0);
        link.GetWorkingDirectory(&mut buf).ok()?;
        let cwd = value(&buf)?;
        let mut args = vec![0u16; 32768];
        link.GetArguments(&mut args).ok()?;
        Some(LaunchKey { exe, cwd, args: value(&args)?, show: link.GetShowCmd().ok()?.0 })
    }
}

// normalize() has already sorted the list by caption and shortcut path.
fn coalesce(apps: Vec<App>, identity: impl Fn(&str) -> Option<LaunchKey>) -> Vec<App> {
    let mut folded = Vec::<App>::with_capacity(apps.len());
    let mut links = HashMap::new();
    let mut apps = apps.into_iter().peekable();
    while let Some(app) = apps.next() {
        let same_name = folded.last().is_some_and(|a| a.name == app.name);
        if !same_name {
            links.clear();
        }
        let repeated = same_name || apps.peek().is_some_and(|a| a.name == app.name);
        if repeated && let Some(key) = identity(&app.target) {
            let index = *links.entry(key).or_insert(folded.len());
            if let Some(primary) = folded.get_mut(index) {
                primary.aliases.push(app.target);
                continue;
            }
        }
        folded.push(app);
    }
    folded
}

pub(super) fn canonical_pins(apps: &[App], pins: Vec<String>) -> Vec<String> {
    if pins.is_empty() || apps.is_empty() {
        return pins;
    }
    // Windows paths are case-insensitive. Shortcut names can change casing
    // between scans, including when the primary of a group changes.
    let mut targets = HashMap::new();
    for app in apps {
        targets.insert(app.target.to_lowercase(), &app.target);
        for alias in &app.aliases {
            targets.insert(alias.to_lowercase(), &app.target);
        }
    }
    let mut mapped = Vec::with_capacity(pins.len());
    let mut seen = HashSet::with_capacity(pins.len());
    for pin in pins {
        let key = pin.to_lowercase();
        let canonical = targets.get(&key).map_or(pin, |target| (*target).clone());
        if seen.insert(canonical.to_lowercase()) {
            mapped.push(canonical);
        }
    }
    mapped
}

fn normalize(mut apps: Vec<App>) -> Vec<App> {
    // Different shortcuts and packaged apps may share a display name.
    // Preserve distinct launch targets, including shortcut arguments.
    let mut targets = HashSet::new();
    apps.retain(|app| {
        let name = app.name.trim().to_lowercase();
        let target = app.target.to_lowercase();
        if name.is_empty() || target.is_empty() || targets.contains(&target) {
            return false;
        }
        targets.insert(target);
        true
    });
    apps.sort_by_cached_key(|app| (app.name.to_lowercase(), app.target.to_lowercase()));
    apps
}

// Preserve both local display names and the English executable aliases.
// The paths are used as stable pin identifiers across language changes.
pub(super) fn utilities() -> [(&'static str, &'static str, &'static str); 6] {
    [
        (
            t!("Проводник","File Explorer",ja:"エクスプローラー",pt:"Explorador de Arquivos",zh:"文件资源管理器"),
            "explorer.exe",
            "File Explorer 文件资源管理器 资源管理器",
        ),
        (t!("Калькулятор","Calculator",ja:"電卓",pt:"Calculadora",zh:"计算器"), "calc.exe", "Calculator 计算器"),
        (t!("Блокнот","Notepad",ja:"メモ帳",pt:"Bloco de Notas",zh:"记事本"), "notepad.exe", "Notepad 记事本"),
        (t!("Paint","Paint",ja:"ペイント",pt:"Paint",zh:"画图"), "mspaint.exe", "Paint 画图"),
        (
            t!("Диспетчер задач","Task Manager",ja:"タスク マネージャー",pt:"Gerenciador de Tarefas",zh:"任务管理器"),
            "taskmgr.exe",
            "Task Manager 任务管理器",
        ),
        (
            t!("Командная строка","Command Prompt",ja:"コマンド プロンプト",pt:"Prompt de Comando",zh:"命令提示符"),
            "cmd.exe",
            "Command Prompt 命令提示符",
        ),
    ]
}

// The Shell may expose a translated shortcut or its English filename.
// Prefer that launch target over a synthetic copy of the same system tool.
pub(super) fn utility_name(name: &str, title: &str, exe: &str) -> bool {
    let (english, chinese) = match exe {
        "explorer.exe" => ("File Explorer", "文件资源管理器"),
        "calc.exe" => ("Calculator", "计算器"),
        "notepad.exe" => ("Notepad", "记事本"),
        "mspaint.exe" => ("Paint", "画图"),
        "taskmgr.exe" => ("Task Manager", "任务管理器"),
        "cmd.exe" => ("Command Prompt", "命令提示符"),
        _ => return false,
    };
    name == title || name.eq_ignore_ascii_case(english) || name == chinese
}

// Keep Shell COM initialized on the same worker for enumeration and
// icon requests. Dropping the guard also handles cancellation during a scan.
pub(super) struct ShellSession(bool, std::marker::PhantomData<*mut ()>);
impl ShellSession {
    pub(super) fn open() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() }, std::marker::PhantomData)
    }
}
impl Drop for ShellSession {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

pub(super) fn scan(_shell: &ShellSession) -> Vec<App> {
    let mut apps = Vec::new();
    for folder in [&FOLDERID_Programs, &FOLDERID_CommonPrograms] {
        if let Some(path) = unsafe { known_folder(folder) } {
            collect_links(&path, 12, &mut apps);
        }
    }
    let mut registered = Vec::new();
    unsafe { shell_apps(&mut registered) };
    // Most desktop AppsFolder entries also have an equivalent Start shortcut.
    // Prefer the shortcut (which includes its original arguments). Preserve
    // packages and distinct user-created links with the same caption.
    let names: HashSet<_> = apps.iter().map(|a| a.name.to_lowercase()).collect();
    apps.extend(registered.into_iter().filter(|a| a.target.contains('!') || !names.contains(&a.name.to_lowercase())));
    if let Some(root) = std::env::var_os("SystemRoot") {
        let system = PathBuf::from(root).join("System32");
        for (name, exe, _) in utilities() {
            if apps.iter().any(|a| utility_name(&a.name, name, exe)) {
                continue;
            }
            let path =
                if exe == "explorer.exe" { system.parent().unwrap_or(&system).join(exe) } else { system.join(exe) };
            if path.is_file() {
                apps.push(App::new(name.into(), path.to_string_lossy().into_owned()));
            }
        }
    }
    coalesce(normalize(apps), shortcut)
}

pub(super) fn search(apps: &[App], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let terms: Vec<_> = query.split_whitespace().collect();
    if terms.is_empty() {
        return (0..apps.len()).collect();
    }
    let builtins = utilities();
    let mut matches: Vec<_> = apps
        .iter()
        .enumerate()
        .filter_map(|(i, app)| {
            let name = app.name.to_lowercase();
            let mut target = app.target.rsplit(['\\', '/']).next().unwrap_or_default().to_lowercase();
            if let Some((_, _, aliases)) =
                builtins.iter().find(|(title, exe, _)| target == *exe || utility_name(&app.name, title, exe))
            {
                target.push(' ');
                target.push_str(&aliases.to_lowercase());
            }
            if !terms.iter().all(|term| name.contains(term) || target.contains(term)) {
                return None;
            }
            let rank = if name == query {
                0
            } else if name.starts_with(&query) {
                1
            } else if terms.iter().all(|term| name.contains(term)) {
                2
            } else {
                3
            };
            Some((rank, name, i))
        })
        .collect();
    matches.sort();
    matches.into_iter().map(|(_, _, i)| i).collect()
}

fn pins_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").filter(|p| !p.is_empty())?;
    Some(PathBuf::from(base).join("topbar-launcher-pins.bin"))
}

// Length-prefixed UTF-8 keeps arbitrary Unicode targets intact.
fn encode_pins(targets: &[String]) -> Option<Vec<u8>> {
    let mut out = b"WRTL1".to_vec();
    for target in targets {
        let len = u32::try_from(target.len()).ok()?;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(target.as_bytes());
    }
    Some(out)
}

fn decode_pins(data: &[u8]) -> Option<Vec<String>> {
    let mut rest = data.strip_prefix(b"WRTL1")?;
    let mut pins = Vec::new();
    while !rest.is_empty() {
        let len = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        rest = rest.get(4..)?;
        pins.push(std::str::from_utf8(rest.get(..len)?).ok()?.to_owned());
        rest = rest.get(len..)?;
    }
    Some(pins)
}

pub(super) fn read_pins() -> Option<Vec<String>> {
    let path = pins_path()?;
    decode_pins(&fs::read(path).ok()?)
}

pub(super) fn save_pins(targets: &[String]) -> bool {
    let Some(path) = pins_path() else {
        return false;
    };
    let Some(data) = encode_pins(targets) else {
        return false;
    };
    let Some(parent) = path.parent() else {
        return false;
    };
    if fs::create_dir_all(parent).is_err() {
        return false;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let Ok(mut file) = fs::OpenOptions::new().write(true).create_new(true).open(&tmp) else {
        return false;
    };
    let written = file.write_all(&data).and_then(|_| file.sync_all()).is_ok();
    drop(file);
    let saved = written && fs::rename(&tmp, &path).is_ok();
    if !saved {
        let _ = fs::remove_file(tmp);
    }
    saved
}

/// Returns an owned HICON. The caller must destroy it with DestroyIcon.
pub(super) fn icon(target: &str, size: i32) -> HICON {
    if target.is_empty() || size <= 0 {
        return null_mut();
    }
    // Reuse the bar's shell image factory for exact-size icons and AppsFolder items.
    let icon = unsafe { super::super::item_icon(target, size) };
    if !icon.is_null() {
        return icon;
    }
    let path = wide(target);
    let mut info: SHFILEINFOW = unsafe { std::mem::zeroed() };
    let size_flag = if size <= 20 { SHGFI_SMALLICON } else { SHGFI_LARGEICON };
    unsafe {
        SHGetFileInfoW(path.as_ptr(), 0, &mut info, std::mem::size_of::<SHFILEINFOW>() as u32, SHGFI_ICON | size_flag);
    }
    info.hIcon
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, target: &str) -> App {
        App::new(name.into(), target.into())
    }

    #[test]
    fn search_ranks_and_matches_unicode() {
        let apps = vec![app("Visual Studio Code", "code.exe"), app("Code", "code.lnk"), app("记事本", "notepad.exe")];
        assert_eq!(search(&apps, "  "), vec![0, 1, 2]);
        assert_eq!(search(&apps, "CoDe"), vec![1, 0]);
        assert_eq!(search(&apps, "visual code"), vec![0]);
        assert_eq!(search(&apps, "记事"), vec![2]);
        assert_eq!(search(&[app("Notepad", r"C:\Windows\notepad.exe")], "记事本"), vec![0]);
        assert!(search(&[app("Other", r"C:\Programs\Other.lnk")], "Programs").is_empty());
    }

    #[test]
    fn shell_utility_aliases_are_searchable_without_synthetic_duplicates() {
        let apps = [app("File Explorer", "File Explorer.lnk"), app("Notepad++", "edit.lnk")];
        assert!(utility_name(&apps[0].name, "文件资源管理器", "explorer.exe"));
        assert!(!utility_name(&apps[1].name, "记事本", "notepad.exe"));
        assert_eq!(search(&apps, "资源管理器"), [0]);
        assert_eq!(search(&[app("记事本", "local.lnk")], "notepad"), [0]);
    }

    #[test]
    fn normalize_deduplicates_case_insensitively() {
        let apps = normalize(vec![app("Z", "z.lnk"), app("z", "other"), app("Other", "Z.LNK"), app("A", "a")]);
        assert_eq!(apps.len(), 3);
        assert_eq!(apps.iter().filter(|a| a.name.eq_ignore_ascii_case("z")).count(), 2);
    }

    #[test]
    fn duplicate_shortcuts_keep_distinct_arguments_and_preserve_old_pins() {
        let source = vec![
            app("Example", "a.lnk"),
            app("Example", "b.lnk"),
            app("Example", "c.lnk"),
            app("Example", "d.lnk"),
            app("Example", "e.lnk"),
            app("Example", "store"),
            app("Single", "unique.lnk"),
        ];
        let folded = coalesce(source, |target| {
            assert_ne!(target, "unique.lnk");
            if target == "store" {
                return None;
            }
            Some(LaunchKey {
                exe: "app.exe".into(),
                args: if target == "c.lnk" { "--profile 2" } else { "" }.into(),
                cwd: if target == "d.lnk" { "D:" } else { "C:" }.into(),
                show: if target == "e.lnk" { 7 } else { 1 },
            })
        });
        assert_eq!(folded.len(), 6);
        assert_eq!(folded[0].aliases, ["b.lnk"]);
        assert_eq!(
            canonical_pins(&folded, vec!["b.lnk".into(), "offline.lnk".into(), "a.lnk".into()]),
            ["a.lnk", "offline.lnk"]
        );
    }

    #[test]
    fn pins_follow_case_changes_and_shortcut_aliases() {
        let mut primary = app("Editor", r"C:\Start\Editor.lnk");
        primary.aliases.push(r"D:\Start\Editor.lnk".into());
        assert_eq!(
            canonical_pins(
                &[primary],
                vec![r"d:\start\EDITOR.LNK".into(), r"c:\start\editor.lnk".into(), "Missing".into(), "missing".into()]
            ),
            [r"C:\Start\Editor.lnk", "Missing"]
        );
    }

    #[test]
    fn pin_encoding_preserves_empty_and_unicode() {
        let pins = vec![r"shell:AppsFolder\包!App".into(), "C:\\程序\\a.lnk".into()];
        assert_eq!(decode_pins(&encode_pins(&pins).unwrap()), Some(pins));
        assert_eq!(decode_pins(&encode_pins(&[]).unwrap()), Some(vec![]));
        assert_eq!(decode_pins(b"WRTL1\x04\0\0\0abc"), None);
        assert_eq!(decode_pins(b"invalid"), None);
    }

    #[test]
    #[ignore = "Reads the installed Windows application catalog"]
    fn real_scan() {
        let mut shell = Vec::new();
        let session = ShellSession::open();
        unsafe { shell_apps(&mut shell) };
        let apps = scan(&session);
        eprintln!("AppsFolder: {}, combined catalog: {}", shell.len(), apps.len());
        assert!(!shell.is_empty(), "AppsFolder enumeration returned no apps");
        assert!(!apps.is_empty());
        assert!(apps.iter().all(|a| !a.name.is_empty() && !a.target.is_empty()));
        let targets: HashSet<_> = apps.iter().map(|a| a.target.to_lowercase()).collect();
        assert_eq!(targets.len(), apps.len());
    }
}

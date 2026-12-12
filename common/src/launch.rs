//! Starting things the way the shell does, without relying on Explorer being the shell.
//!
//! `explorer.exe <target>` is how WinRust hands most non-program targets over when Explorer is running; when Explorer is not
//! the shell (or when running elevated), shortcuts, App Execution Aliases (`IO_REPARSE_TAG_APPEXECLINK`), and desktop programs
//! must be resolved cleanly and launched with the desktop user's own non-elevated session token, user environment block, and
//! matching working directory — without ever using `runas /trustlevel:0x20000` (which breaks WebView2/Chromium sandboxes).

use std::{
    ffi::c_void,
    path::{Path, PathBuf},
    process::Command,
};

/// CreateProcessW flag: no console window for the helper.
const NO_WINDOW: u32 = 0x0800_0000;
const ERROR_ELEVATION_REQUIRED: u32 = 740;
const IO_REPARSE_TAG_APPEXECLINK: u32 = 0x8000_001B;
const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;

#[link(name = "userenv")]
unsafe extern "system" {
    fn CreateEnvironmentBlock(lpEnvironment: *mut *mut c_void, hToken: windows_sys::Win32::Foundation::HANDLE, bInherit: i32) -> i32;
    fn DestroyEnvironmentBlock(lpEnvironment: *mut c_void) -> i32;
}

/// The extensions Explorer, not being the shell, opens as a folder instead of starting the program.
const PROGRAM_EXTS: [&str; 7] = ["exe", "com", "scr", "bat", "cmd", "msc", "cpl"];

fn ext_of(target: &str) -> String {
    match target.trim().trim_matches('"').rsplit_once('.') {
        Some((_, ext)) => ext.trim().to_ascii_lowercase(),
        None => String::new(),
    }
}

/// True for the targets [`program`] has to start itself: `wt.exe`, `taskmgr.exe`, `devmgmt.msc`, `powercfg.cpl`, a `.bat`.
pub fn is_program(target: &str) -> bool {
    let t = target.trim().trim_matches('"');
    if t.is_empty() || is_uri(t) {
        return false;
    }
    PROGRAM_EXTS.contains(&ext_of(t).as_str())
}

/// A protocol URI or a shell address: the shell's, even when its host name ends in `.com` like an exe would.
fn is_uri(t: &str) -> bool {
    if t.contains("://") || t.starts_with("::") {
        return true;
    }
    match t.find(':') {
        Some(i) if (1..8).contains(&i) && !(i == 1 && (t[i + 1..].starts_with('\\') || t[i + 1..].starts_with('/'))) => {
            t[..i].chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
        }
        _ => false,
    }
}

/// Builds a quoted Win32 command line from `target` and optional raw `args`.
pub(crate) fn build_cmdline(target: &str, args: &str) -> String {
    let t = target.trim().trim_matches('"');
    let a = args.trim();
    if a.is_empty() {
        format!("\"{t}\"")
    } else {
        format!("\"{t}\" {a}")
    }
}

/// Resolves the initial working directory: explicit existing `workdir`, else `target`'s parent directory, else `%USERPROFILE%`.
pub(crate) fn resolve_workdir(target: &str, workdir: Option<&str>) -> Option<PathBuf> {
    if let Some(wd) = workdir.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(wd.trim_matches('"'));
        if p.is_dir() {
            return Some(p);
        }
    }
    let tp = Path::new(target.trim().trim_matches('"'));
    if let Some(parent) = tp.parent().filter(|p| !p.as_os_str().is_empty() && p.is_dir()) {
        return Some(parent.to_path_buf());
    }
    std::env::var_os("USERPROFILE").map(PathBuf::from).filter(|p| p.is_dir())
}

/// Parses the UTF-16LE payload after the 8-byte reparse header of `IO_REPARSE_TAG_APPEXECLINK` (`0x8000001B`),
/// returning `(package_family, aumid, target_exe)`.
pub fn parse_app_exec_link_payload(data: &[u8]) -> Option<(String, String, String)> {
    if data.len() < 10 {
        return None;
    }
    let mut off = 4usize; // 4-byte version header
    let mut next_str = || -> Option<String> {
        let mut units = Vec::new();
        loop {
            if off + 2 > data.len() {
                return None;
            }
            let u = u16::from_le_bytes([data[off], data[off + 1]]);
            off += 2;
            if u == 0 {
                return Some(String::from_utf16_lossy(&units));
            }
            units.push(u);
        }
    };
    let family = next_str()?;
    let aumid = next_str()?;
    let target = next_str()?;
    (!aumid.is_empty()).then_some((family, aumid, target))
}

/// Reads an `IO_REPARSE_TAG_APPEXECLINK` stub (such as `%LOCALAPPDATA%\Microsoft\WindowsApps\chatgpt-desktop.exe`)
/// and returns `(package_family, aumid, target_exe)`.
pub fn app_exec_link_aumid(path: &str) -> Option<(String, String, String)> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
        System::IO::DeviceIoControl,
    };
    let clean = path.trim().trim_matches('"');
    if clean.is_empty() {
        return None;
    }
    let wide: Vec<u16> = clean.encode_utf16().chain([0]).collect();
    unsafe {
        let h = CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return None;
        }
        let mut buf = [0u8; 4096];
        let mut ret = 0u32;
        let ok = DeviceIoControl(
            h,
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut ret,
            std::ptr::null_mut(),
        ) != 0;
        CloseHandle(h);
        if !ok || (ret as usize) < 8 {
            return None;
        }
        let tag = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        if tag != IO_REPARSE_TAG_APPEXECLINK {
            return None;
        }
        let data_len = u16::from_le_bytes([buf[4], buf[5]]) as usize;
        let end = (8 + data_len).min(ret as usize);
        parse_app_exec_link_payload(&buf[8..end])
    }
}

/// Scans `%LOCALAPPDATA%\Microsoft\WindowsApps\*.exe` for an App Execution Alias matching `aumid`.
pub fn find_app_exec_alias_for_aumid(aumid: &str) -> Option<PathBuf> {
    if aumid.trim().is_empty() {
        return None;
    }
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Microsoft\WindowsApps");
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
            let s = path.to_string_lossy();
            if let Some((_, id, _)) = app_exec_link_aumid(&s)
                && id.eq_ignore_ascii_case(aumid)
            {
                return Some(path);
            }
        }
    }
    None
}

/// Scans `%LOCALAPPDATA%\Microsoft\WindowsApps\*.exe` for an App Execution Alias matching `family`, returning `(aumid, alias_path)`.
pub fn find_app_exec_alias_for_family(family: &str) -> Option<(String, PathBuf)> {
    if family.trim().is_empty() {
        return None;
    }
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Microsoft\WindowsApps");
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
            let s = path.to_string_lossy();
            if let Some((fam, id, _)) = app_exec_link_aumid(&s)
                && fam.eq_ignore_ascii_case(family)
            {
                return Some((id, path));
            }
        }
    }
    None
}

/// True when the current process runs with an elevated administrator token.
pub fn is_elevated() -> bool {
    elevated()
}

/// Starts `target` using an existing non-elevated desktop session process token, returning `false` without falling back to an elevated spawn.
pub fn spawn_unelevated(target: &str, args: &str, workdir: Option<&str>) -> bool {
    let target = target.trim().trim_matches('"');
    if target.is_empty() {
        return false;
    }
    matches!(as_session_user(target, args, workdir), TokenLaunch::Started)
}

/// Invokes `ShellExecuteW("open", ...)` directly in the current process context.
pub fn shell_execute_direct(target: &str, args: &str, workdir: Option<&str>) -> bool {
    let target = target.trim().trim_matches('"');
    if target.is_empty() {
        return false;
    }
    shell_execute_with(target, args, workdir)
}

/// Starts a program with the desktop user's normal token, optional arguments and working directory.
pub fn program(target: &str) -> bool {
    program_with_args(target, "", None)
}

/// Starts a program with the desktop user's normal token, preserving `args` and `workdir`.
pub fn program_with_args(target: &str, args: &str, workdir: Option<&str>) -> bool {
    let target = target.trim().trim_matches('"');
    if target.is_empty() {
        return false;
    }
    if matches!(ext_of(target).as_str(), "exe" | "com" | "scr") {
        if elevated() {
            match as_session_user(target, args, workdir) {
                TokenLaunch::Started => return true,
                TokenLaunch::ElevationRequired => return shell_execute_with(target, args, workdir),
                TokenLaunch::NoDonorOrFailed => {
                    // Never fall back to an elevated spawn for packaged AppExecutionAlias stubs:
                    // let the caller activate the package cleanly as a medium-IL session user.
                    if app_exec_link_aumid(target).is_some() {
                        return false;
                    }
                }
            }
        }
        if create_process_direct(target, args, workdir).is_ok() {
            return true;
        }
    }
    shell_execute_with(target, args, workdir)
}

/// Opens a non-program shell target (`.lnk`, folder, URL, `shell:AppsFolder\...`) without inheriting admin elevation when possible.
pub fn open_shell_item(target: &str, args: &str, workdir: Option<&str>) -> bool {
    let target = target.trim().trim_matches('"');
    if target.is_empty() {
        return false;
    }
    if elevated() && args.trim().is_empty() {
        if let TokenLaunch::Started = as_session_user("explorer.exe", &format!("\"{target}\""), workdir) {
            return true;
        }
    }
    if shell_execute_with(target, args, workdir) {
        return true;
    }
    if args.trim().is_empty() {
        use std::os::windows::process::CommandExt;
        return Command::new("explorer.exe").arg(target).creation_flags(NO_WINDOW).spawn().is_ok();
    }
    false
}

/// This process really has admin rights: the Administrators group is on. The "basic user" token says it is elevated too
/// (High integrity), but there the group is deny-only.
fn elevated() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

enum TokenLaunch {
    Started,
    ElevationRequired,
    NoDonorOrFailed,
}

/// Starts `target` + `args` using the token and user environment block of a non-elevated session process.
fn as_session_user(target: &str, args: &str, workdir: Option<&str>) -> TokenLaunch {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError, HANDLE},
        Security::{DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation, TokenPrimary},
        System::{
            Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{CREATE_UNICODE_ENVIRONMENT, CreateProcessWithTokenW, OpenProcess, OpenProcessToken, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW},
        },
    };
    const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    unsafe {
        let mut mine = 0u32;
        ProcessIdToSessionId(std::process::id(), &mut mine);
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap as isize == -1 {
            return TokenLaunch::NoDonorOrFailed;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut donors: Vec<(u8, u32)> = vec![];
        let mut more = Process32FirstW(snap, &mut pe) != 0;
        while more {
            let name = String::from_utf16_lossy(&pe.szExeFile[..pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(0)]).to_lowercase();
            let rank = match name.as_str() {
                "explorer.exe" => Some(0),
                "sihost.exe" => Some(1),
                "rs-shell.exe" => Some(2),
                "shellappruntime.exe" => Some(3),
                "ctfmon.exe" => Some(4),
                "taskhostw.exe" => Some(5),
                "runtimebroker.exe" => Some(6),
                _ => None,
            };
            let mut s = u32::MAX;
            if let Some(r) = rank
                && ProcessIdToSessionId(pe.th32ProcessID, &mut s) != 0
                && s == mine
            {
                donors.push((r, pe.th32ProcessID));
            }
            more = Process32NextW(snap, &mut pe) != 0;
        }
        CloseHandle(snap);
        donors.sort();
        let dir_wide = resolve_workdir(target, workdir).map(|p| wide(&p.to_string_lossy()));
        let dir_ptr = dir_wide.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
        let cmdline = build_cmdline(target, args);
        for (_, pid) in donors {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p.is_null() {
                continue;
            }
            let (mut tok, mut prim): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
            let got = OpenProcessToken(p, TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY, &mut tok) != 0;
            CloseHandle(p);
            if !got {
                continue;
            }
            // Strictly skip elevated donors so spawned normal apps never inherit admin elevation.
            let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
            let mut ret_len = 0u32;
            let elev_ok = GetTokenInformation(tok, TokenElevation, (&mut elev as *mut TOKEN_ELEVATION).cast(), size_of::<TOKEN_ELEVATION>() as u32, &mut ret_len) != 0;
            if !elev_ok || elev.TokenIsElevated != 0 {
                CloseHandle(tok);
                continue;
            }
            let dup = DuplicateTokenEx(tok, MAXIMUM_ALLOWED, std::ptr::null(), SecurityImpersonation, TokenPrimary, &mut prim) != 0;
            CloseHandle(tok);
            if !dup {
                continue;
            }
            let mut env_block: *mut c_void = std::ptr::null_mut();
            let has_env = CreateEnvironmentBlock(&mut env_block, prim, 0) != 0 && !env_block.is_null();
            let flags = if has_env { CREATE_UNICODE_ENVIRONMENT } else { 0 };
            let mut si: STARTUPINFOW = std::mem::zeroed();
            si.cb = size_of::<STARTUPINFOW>() as u32;
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let mut cmd = wide(&cmdline);
            let ok = CreateProcessWithTokenW(prim, 0, std::ptr::null(), cmd.as_mut_ptr(), flags, if has_env { env_block } else { std::ptr::null() }, dir_ptr, &si, &mut pi) != 0;
            let err = if ok { 0 } else { GetLastError() };
            if has_env {
                DestroyEnvironmentBlock(env_block);
            }
            CloseHandle(prim);
            if ok {
                CloseHandle(pi.hProcess);
                CloseHandle(pi.hThread);
                return TokenLaunch::Started;
            }
            if err == ERROR_ELEVATION_REQUIRED {
                return TokenLaunch::ElevationRequired;
            }
        }
        TokenLaunch::NoDonorOrFailed
    }
}

fn create_process_direct(target: &str, args: &str, workdir: Option<&str>) -> Result<(), u32> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError},
        System::Threading::{CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW},
    };
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let dir_wide = resolve_workdir(target, workdir).map(|p| wide(&p.to_string_lossy()));
    let dir_ptr = dir_wide.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    let mut cmd = wide(&build_cmdline(target, args));
    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessW(std::ptr::null(), cmd.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, 0, std::ptr::null(), dir_ptr, &si, &mut pi) != 0 {
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
            Ok(())
        } else {
            Err(GetLastError())
        }
    }
}

/// The shell's own "open" association: handles UAC elevation prompts, `.msc` / `.cpl` / `.bat`, and fallback launches.
fn shell_execute_with(target: &str, args: &str, workdir: Option<&str>) -> bool {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{UI::Shell::ShellExecuteW, UI::WindowsAndMessaging::SW_SHOWNORMAL};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, file) = (wide("open"), wide(target));
    let args_w = (!args.trim().is_empty()).then(|| wide(args.trim()));
    let dir_w = resolve_workdir(target, workdir).map(|p| wide(&p.to_string_lossy()));
    unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            args_w.as_ref().map_or(null(), |v| v.as_ptr()),
            dir_w.as_ref().map_or(null(), |v| v.as_ptr()),
            SW_SHOWNORMAL,
        ) as isize
            > 32
    }
}

#[cfg(test)]
mod tests {
    use super::{app_exec_link_aumid, build_cmdline, find_app_exec_alias_for_family, is_program, parse_app_exec_link_payload, resolve_workdir};
    use std::path::Path;

    #[test]
    fn programs_are_told_from_shell_targets() {
        for p in ["wt.exe", "taskmgr.exe", r"C:\Windows\System32\taskmgr.exe", "devmgmt.msc", "powercfg.cpl"] {
            assert!(is_program(p), "{p} is a program");
        }
        // these go through explorer.exe like before: it hands them to the shell without needing to be the shell
        for p in ["shell:MyComputerFolder", "ms-settings:", "https://example.com", r"C:\Users", "app.lnk", "regedit"] {
            assert!(!is_program(p), "{p} is not a program");
        }
    }

    #[test]
    fn cmdline_and_workdir_preserve_args_and_app_dir() {
        assert_eq!(build_cmdline(r"C:\Program Files\maoxiong-vpn\flwebsite.exe", ""), r#""C:\Program Files\maoxiong-vpn\flwebsite.exe""#);
        assert_eq!(build_cmdline(r"C:\Program Files\Google\Chrome\Application\chrome.exe", "--profile-directory=Default"), r#""C:\Program Files\Google\Chrome\Application\chrome.exe" --profile-directory=Default"#);
        let wd = resolve_workdir(r"C:\Windows\System32\notepad.exe", Some(r"C:\Windows"));
        assert_eq!(wd.as_deref(), Some(Path::new(r"C:\Windows")));
        let fallback_wd = resolve_workdir(r"C:\Windows\System32\notepad.exe", Some(r"Z:\NonExistentDir"));
        assert_eq!(fallback_wd.as_deref(), Some(Path::new(r"C:\Windows\System32")));
    }

    #[test]
    fn app_exec_link_payload_and_real_alias_parse() {
        let mut payload = vec![3u8, 0, 0, 0];
        for s in ["OpenAI.Codex_2p2nqsd0c76g0", "OpenAI.Codex_2p2nqsd0c76g0!App", r"C:\Program Files\WindowsApps\OpenAI.Codex\app\ChatGPT.exe"] {
            payload.extend(s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        }
        let (fam, aumid, exe) = parse_app_exec_link_payload(&payload).expect("valid payload");
        assert_eq!(fam, "OpenAI.Codex_2p2nqsd0c76g0");
        assert_eq!(aumid, "OpenAI.Codex_2p2nqsd0c76g0!App");
        assert_eq!(exe, r"C:\Program Files\WindowsApps\OpenAI.Codex\app\ChatGPT.exe");

        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let alias = std::path::PathBuf::from(local).join(r"Microsoft\WindowsApps\chatgpt-desktop.exe");
            if alias.exists() {
                let (f, id, target) = app_exec_link_aumid(&alias.to_string_lossy()).expect("live chatgpt alias");
                assert!(id.eq_ignore_ascii_case("OpenAI.Codex_2p2nqsd0c76g0!App"), "unexpected aumid {f} / {id} / {target}");
                let (matched_id, matched_path) = find_app_exec_alias_for_family(&f).expect("family alias match");
                assert!(matched_id.eq_ignore_ascii_case(&id));
                assert!(matched_path.exists());
            }
        }
    }
}

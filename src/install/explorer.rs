//! Recovery only for legacy installations of the retired desktop replacement.
use crate::*;
use windows_sys::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD, RRF_RT_REG_DWORD,
    RegCloseKey, RegDeleteValueW, RegFlushKey, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};

mod dword_snapshot;
mod service_control;
mod service_state;
use dword_snapshot::{Dword, restore};
use service_control::{change_start, ensure_state, is_stopped};
use service_state::{ServiceState, restore_start_and_state};

pub(crate) fn rx_dir() -> PathBuf {
    program_files().join("rust-explorer")
}

// Registry snapshots created by previous installers.
pub(crate) const RX_STATE: &str = r"HKLM\SOFTWARE\plugin-launcher\rust-explorer";
pub(crate) const WINLOGON_KEY: &str = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon";
const RX_SETUP_PENDING: Dword<'static> = (RX_STATE, "SetupPending");
const AUTO_RESTART_SHELL: dword_snapshot::OptionalDwordBackup<'static> = dword_snapshot::OptionalDwordBackup {
    target: (WINLOGON_KEY, "AutoRestartShell"),
    saved: (RX_STATE, "AutoRestartShell"),
    absent: (RX_STATE, "AutoRestartShellAbsent"),
};
const MISSING_AUTO_RESTART_BACKUP: Tr = Tr(
    "нет копии AutoRestartShell: значение оставлено как есть",
    "no AutoRestartShell backup: the value was left in place",
    "AutoRestartShell のバックアップがないため、現在の値を維持しました",
    "não há backup de AutoRestartShell; o valor atual foi mantido",
    "未备份 AutoRestartShell；已保留当前值",
);
pub(crate) const RX_SWITCH: &str = r"HKCU\Software\rs-shell";
pub(crate) const RX_FOLDERS: [&str; 3] = [r"HKCU\Software\Classes\Directory\shell\open", r"HKCU\Software\Classes\Folder\shell\open", r"HKCU\Software\Classes\Drive\shell\open"];

// The original DWORDs are saved in the installer's HKLM state key before changing them.
const RX_SVCS: [&str; 5] = ["PcaSvc", "InventorySvc", "lfsvc", "cbdhsvc", "DoSvc"];
const SPLIT_KEY: &str = r"HKLM\SYSTEM\CurrentControlSet\Control";
const SPLIT_VALUE: &str = "SvcHostSplitThresholdInKB";

fn trim_subkey(key: &str) -> Vec<u16> {
    wide(key.strip_prefix(r"HKLM\").expect("service settings live under HKLM"))
}

fn trim_registry_error(key: &str, name: &str, code: u32) -> String {
    format!(r"{key}\{name}: {}", std::io::Error::from_raw_os_error(code as i32))
}

fn trim_read((key, name): Dword<'_>) -> Result<Option<u32>, String> {
    let subkey = trim_subkey(key);
    let value_name = wide(name);
    let mut value = 0u32;
    let mut len = size_of::<u32>() as u32;
    let code = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), value_name.as_ptr(), RRF_RT_REG_DWORD,
            null_mut(), (&mut value as *mut u32).cast(), &mut len)
    };
    match code {
        ERROR_SUCCESS if len == size_of::<u32>() as u32 => Ok(Some(value)),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        ERROR_SUCCESS => Err(trim_registry_error(key, name, ERROR_INVALID_DATA)),
        _ => Err(trim_registry_error(key, name, code)),
    }
}

fn trim_write((key, name): Dword<'_>, value: u32) -> Result<(), String> {
    let subkey = trim_subkey(key);
    let value_name = wide(name);
    let mut handle = null_mut();
    // Open an existing key so a removed service is not recreated during uninstall.
    let code = unsafe {
        RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_QUERY_VALUE | KEY_SET_VALUE, &mut handle)
    };
    if code != ERROR_SUCCESS {
        return Err(trim_registry_error(key, name, code));
    }
    let bytes = value.to_le_bytes();
    let mut code = unsafe { RegSetValueExW(handle, value_name.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), bytes.len() as u32) };
    if code == ERROR_SUCCESS && key == RX_STATE {
        // The backup and the service setting are in different hives. Persist the backup first.
        code = unsafe { RegFlushKey(handle) };
    }
    unsafe { RegCloseKey(handle) };
    if code != ERROR_SUCCESS {
        return Err(trim_registry_error(key, name, code));
    }
    if trim_read((key, name))? != Some(value) {
        return Err(tf!("{key}: не удалось подтвердить запись {name}", "{key}: could not verify the write to {name}", ja: "{key}: {name} への書き込みを確認できませんでした", pt: "{key}: não foi possível verificar a gravação em {name}", zh: "{key}：无法确认对 {name} 的写入"));
    }
    Ok(())
}

fn saved_service_state(name: &str) -> Result<Option<ServiceState>, String> {
    let Some(value) = trim_read((RX_STATE, &format!("{name}State")))? else { return Ok(None) };
    ServiceState::from_status(value).map(Some).ok_or_else(|| tf!("{name}: неверное сохранённое состояние {value}",
        "{name}: invalid saved service state {value}"))
}

fn write_service_start(name: &str, start: u32) -> Result<(), String> {
    change_start(name, start)?;
    if trim_read((&svc_key(name), "Start"))? != Some(start) {
        return Err(tf!("{name}: не удалось подтвердить тип запуска", "{name}: could not verify the startup mode"));
    }
    Ok(())
}

fn restore_service_setting(name: &str) -> Result<bool, String> {
    let Some(start) = trim_read((RX_STATE, name))? else { return Ok(false) };
    let key = svc_key(name);
    let Some(state) = saved_service_state(name)? else {
        return restore((&key, "Start"), (RX_STATE, name), trim_read, trim_write);
    };
    let needs_temporary_enable = || {
        if trim_read((&key, "Start"))? == Some(4) {
            return is_stopped(name);
        }
        Ok(false)
    };
    restore_start_and_state(start, state, needs_temporary_enable, |start| {
        if trim_read((&key, "Start"))? != Some(start) {
            write_service_start(name, start)?;
        }
        Ok(())
    }, |state| ensure_state(name, state))?;
    Ok(true)
}

fn restore_service_trim() -> Result<(), String> {
    let mut restored = false;
    let mut errors = Vec::new();
    for result in RX_SVCS.into_iter().map(restore_service_setting)
        .chain(std::iter::once_with(|| restore((SPLIT_KEY, SPLIT_VALUE), (RX_STATE, SPLIT_VALUE), trim_read, trim_write)))
    {
        match result {
            Ok(saved) => restored |= saved,
            Err(e) => errors.push(e),
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    if !restored && rx_dir().join("rust-explorer.exe").is_file() {
        WARN.lock().unwrap().push(t!(
            "исходные настройки служб не сохранены; текущие значения оставлены как есть",
            "no service settings were backed up; the current values were left in place", ja: "サービス設定のバックアップがありません。現在の値はそのままにしました", pt: "nenhuma configuração de serviço foi salva em backup; os valores atuais foram mantidos", zh: "未备份服务设置；已保留当前值"
        ).into());
    }
    Ok(())
}

mod folder_backup;

/// In our Program Files folder (admin-only): a .reg a user could plant would be imported by the elevated uninstall.
pub(crate) fn rx_folders_bak(i: usize) -> PathBuf {
    rx_dir().join(format!("folders-{i}.reg"))
}

fn folder_subkey(sid: &str, verb: &str) -> String {
    format!(r"{sid}\{}", verb.strip_prefix("HKCU\\").expect("per-user folder binding"))
}

fn folder_verb_exists(sid: &str, verb: &str) -> Result<bool, String> {
    use windows_sys::Win32::System::Registry::HKEY_USERS;
    let subkey = folder_subkey(sid, verb);
    let mut handle = null_mut();
    let code = unsafe { RegOpenKeyExW(HKEY_USERS, wide(&subkey).as_ptr(), 0, KEY_QUERY_VALUE, &mut handle) };
    match code {
        ERROR_SUCCESS => {
            unsafe { RegCloseKey(handle) };
            Ok(true)
        }
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(false),
        _ => Err(format!(r"HKU\{subkey}: {}", std::io::Error::from_raw_os_error(code as i32))),
    }
}

fn folder_string(subkey: &str, name: &str) -> Result<folder_backup::RegistryString, String> {
    use folder_backup::RegistryString;
    use windows_sys::Win32::System::Registry::{HKEY_USERS, RRF_RT_REG_SZ};

    let value_name = wide(name);
    // Read the whole value, up to the Windows process command-line limit (including NUL).
    let mut data = vec![0u16; 32_767];
    let mut bytes = (data.len() * size_of::<u16>()) as u32;
    let code = unsafe {
        RegGetValueW(HKEY_USERS, wide(subkey).as_ptr(), value_name.as_ptr(), RRF_RT_REG_SZ, null_mut(),
            data.as_mut_ptr().cast(), &mut bytes)
    };
    let key = format!(r"HKU\{subkey}");
    let label = if name.is_empty() { "(Default)" } else { name };
    match code {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => return Ok(RegistryString::Absent),
        ERROR_UNSUPPORTED_TYPE => return Ok(RegistryString::OtherType),
        ERROR_SUCCESS => {}
        _ => return Err(trim_registry_error(&key, label, code)),
    }
    let count = bytes as usize / size_of::<u16>();
    if !bytes.is_multiple_of(size_of::<u16>() as u32) || count == 0 || count > data.len() || data[count - 1] != 0 {
        return Err(trim_registry_error(&key, label, ERROR_INVALID_DATA));
    }
    String::from_utf16(&data[..count - 1]).map(RegistryString::Text).map_err(|e| format!(r"{key}\{label}: {e}"))
}

fn our_folder_binding(sid: &str, verb: &str) -> Result<bool, String> {
    use folder_backup::RegistryString;
    let subkey = format!(r"{}\command", folder_subkey(sid, verb));
    let RegistryString::Text(command) = folder_string(&subkey, "")? else { return Ok(false) };
    let executable = rx_dir().join("rust-explorer.exe");
    if !folder_backup::uses_executable(&command, &executable.to_string_lossy()) {
        return Ok(false);
    }
    Ok(folder_string(&subkey, "DelegateExecute")?.allows_direct_command())
}

fn clear_folder_binding(sid: &str, verb: &str) -> Result<(), String> {
    if !folder_verb_exists(sid, verb)? {
        return Ok(());
    }
    let key = i18n::reg::for_user(verb, sid);
    run("reg", &["delete", &key, "/f"])?;
    if folder_verb_exists(sid, verb)? {
        return Err(tf!("{key}: не удалось удалить текущую привязку", "{key}: could not remove the current binding", ja: "{key}: 現在の関連付けを削除できませんでした", pt: "{key}: não foi possível remover a associação atual", zh: "{key}：无法删除当前关联"));
    }
    Ok(())
}

fn staged_folder_backup(backup: &Path) -> Result<PathBuf, String> {
    let timestamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?.as_nanos();
    Ok(backup.with_extension(format!("stage-{}-{timestamp}.reg", std::process::id())))
}

fn restore_folder_binding(sid: &str, verb: &str, backup: &Path) -> Result<(), String> {
    let source = match fs::read(backup) {
        Ok(source) => source,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Older installs had no export when the verb originally did not exist.
            // With no snapshot, only remove a binding that still points to our executable.
            return if our_folder_binding(sid, verb)? { clear_folder_binding(sid, verb) } else { Ok(()) };
        }
        Err(e) => return Err(format!("{}: {e}", backup.display())),
    };
    let staging = staged_folder_backup(backup)?;
    let result = folder_backup::restore_export(
        &source,
        sid,
        verb.strip_prefix("HKCU\\").expect("per-user folder binding"),
        |data| {
            let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&staging).map_err(|e| e.to_string())?;
            f.write_all(&data).map_err(|e| e.to_string())
        },
        || clear_folder_binding(sid, verb),
        |()| {
            run("reg", &["import", &staging.display().to_string()])?;
            if !folder_verb_exists(sid, verb)? {
                return Err(tf!("{verb}: привязка не найдена после импорта", "{verb}: binding missing after import", ja: "{verb}: インポート後に関連付けが見つかりませんでした", pt: "{verb}: associação ausente após a importação", zh: "{verb}：导入后未找到关联"));
            }
            Ok(())
        },
    );
    let _ = fs::remove_file(&staging);
    result.map_err(|e| format!("{}: {e}", backup.display()))
}

fn restore_folder_bindings() -> Result<(), String> {
    let sid = &init()?.sid;
    let errors: Vec<_> = RX_FOLDERS.iter().enumerate()
        .filter_map(|(i, verb)| restore_folder_binding(sid, verb, &rx_folders_bak(i)).err()).collect();
    if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
}

pub(crate) fn rx_lnk() -> PathBuf {
    program_data().join(r"plugin-launcher\rs-overlay.lnk")
}

fn remove_dword((key, name): Dword<'_>) -> Result<(), String> {
    let subkey = trim_subkey(key);
    let value_name = wide(name);
    let mut handle = null_mut();
    let code = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_SET_VALUE, &mut handle) };
    match code {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => return Ok(()),
        ERROR_SUCCESS => {}
        _ => return Err(trim_registry_error(key, name, code)),
    }
    let code = unsafe { RegDeleteValueW(handle, value_name.as_ptr()) };
    unsafe { RegCloseKey(handle) };
    if !matches!(code, ERROR_SUCCESS | ERROR_FILE_NOT_FOUND) {
        return Err(trim_registry_error(key, name, code));
    }
    if trim_read((key, name))?.is_some() {
        return Err(tf!("{key}: не удалось подтвердить удаление {name}", "{key}: could not verify the deletion of {name}"));
    }
    Ok(())
}

pub(crate) fn rx_installed() -> bool {
    // An interrupted or damaged installation can still have registry changes to undo.
    rx_dir().join("rust-explorer.exe").is_file()
        || !matches!(AUTO_RESTART_SHELL.load(trim_read), Ok(None))
}

// Leave any unrelated files in the installation directory untouched.
fn remove_legacy_files() -> Result<(), String> {
    let dir = rx_dir();
    let programs = ["rs-shell.exe", "rust-explorer.exe"].map(|name| dir.join(name));
    for file in programs.into_iter().chain((0..RX_FOLDERS.len()).map(rx_folders_bak)) {
        match fs::remove_file(&file) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", file.display())),
        }
    }
    let _ = fs::remove_dir(dir);
    Ok(())
}

fn rx_uninstall() -> Result<(), String> {
    let has_snapshot = AUTO_RESTART_SHELL.load(trim_read)?.is_some();
    if !has_snapshot && trim_read(RX_SETUP_PENDING)? == Some(1) {
        // The installer writes the shell associations only after it captures the baseline.
        remove_legacy_files()?;
        return remove_dword(RX_SETUP_PENDING);
    }
    if !has_snapshot && !rx_dir().join("rust-explorer.exe").is_file() {
        return Ok(());
    }
    let service_restore = restore_service_trim();
    // Windows may restart its shell again; our hooks off; then the shell back, unelevated, only if none is running
    if !AUTO_RESTART_SHELL.restore(trim_read, trim_write, remove_dword)? && rx_dir().join("rust-explorer.exe").is_file() {
        WARN.lock().unwrap().push(MISSING_AUTO_RESTART_BACKUP.get().into());
    }
    let _ = run("reg", &["delete", RUN_KEY, "/v", "rs-overlay", "/f"]);
    let _ = run("schtasks", &["/delete", "/tn", "rs-overlay", "/f"]);
    let _ = run("reg", &["delete", RX_SWITCH, "/f"]);
    let folder_restore = restore_folder_bindings();
    for n in ["rs-shell.exe", "rust-explorer.exe"] {
        let _ = run("taskkill", &["/f", "/im", n]);
    }
    // The former overlay started ShellAppRuntime for Store apps. When it owns
    // Progman, starting explorer.exe just opens a folder. Only release that
    // specific shell owner in this session, never other runtime processes.
    let mut pid = 0;
    unsafe {
        let hwnd = GetShellWindow();
        if !hwnd.is_null() {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
    }
    if pid != 0 && i18n::proc::exe_name(pid).is_some_and(|n| n.eq_ignore_ascii_case("ShellAppRuntime.exe")) {
        let _ = run("taskkill", &["/pid", &pid.to_string(), "/fi", "IMAGENAME eq ShellAppRuntime.exe", "/f"]);
    }
    i18n::settings::ensure_explorer_shell();
    if !i18n::settings::explorer_shell() {
        return Err("Windows 桌面尚未恢复。请按 Ctrl+Shift+Esc，在任务管理器中运行 explorer.exe，再重试恢复。".into());
    }
    // Hand back the shell even on a failed import. Keep the executable and every export for retry.
    folder_restore?;
    let _ = fs::remove_file(rx_lnk());
    // Complete the shell hand-off even if a service failed to return to its saved state.
    service_restore?;
    let _ = fs::remove_file(start_lnk("Rust Explorer"));
    let remove_snapshot = run("reg", &["delete", RX_STATE, "/f"]);
    if has_snapshot {
        remove_snapshot?;
    }
    remove_legacy_files()
}

pub(crate) fn restore_legacy_desktop() -> Result<String, String> {
    if !rx_installed() {
        return Ok("未检测到旧版 WinRust 桌面，无需卸载。".into());
    }
    WARN.lock().unwrap().clear();
    init_soft();
    rx_uninstall().inspect_err(|err| log(&format!("Desktop recovery failed: {err}")))?;
    let warnings = WARN.lock().unwrap().join("\n");
    log(&format!("Legacy desktop removed. {warnings}"));
    Ok(format!("已移除旧版 WinRust 桌面，保留 Dock。\n{warnings}"))
}

pub(crate) fn recovery_dialog() -> i32 {
    let show = |message: &str, flags| unsafe {
        MessageBoxW(null_mut(), wide(message).as_ptr(), wide("WinRust · 恢复 Windows 桌面").as_ptr(), flags)
    };
    if rx_installed() && show(
        "将卸载旧版 rust-explorer，恢复 Windows 桌面和文件夹关联。Dock 和桌面分区配置会保留。\n\n这会关闭旧版文件窗口，请先等待复制、移动等任务完成。继续吗？",
        MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
    ) != IDYES {
        return 2;
    }
    match restore_legacy_desktop() {
        Ok(note) => { show(&note, MB_OK | MB_ICONINFORMATION); 0 }
        Err(error) => { show(&error, MB_OK | MB_ICONERROR); 1 }
    }
}

//! Folder Portal enumeration, sorting, and stoppable directory-change watcher.
use std::{
    fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    thread::{self, JoinHandle},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
    Storage::FileSystem::{
        FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
        FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    },
    System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
    UI::WindowsAndMessaging::PostMessageW,
};

use super::model::SortMode;

#[derive(Clone, Debug)]
pub struct PortalEntry {
    pub name: String,
    pub path: PathBuf,
    pub dir: bool,
    pub size: u64,
    pub time: u64,
}

pub fn read_portal_dir(dir: &Path, sort: SortMode) -> Vec<PortalEntry> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let m = e.metadata().ok();
        if m.as_ref().is_some_and(|m| m.file_attributes() & 2 != 0) {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        let dir_flag = m.as_ref().is_some_and(|m| m.is_dir());
        let size = m.as_ref().map_or(0, |m| m.len());
        let time = m.as_ref().map_or(0, |m| m.last_write_time());
        out.push(PortalEntry {
            name,
            path,
            dir: dir_flag,
            size,
            time,
        });
    }
    sort_entries(&mut out, sort);
    out
}

pub fn sort_entries(entries: &mut [PortalEntry], sort: SortMode) {
    entries.sort_by(|a, b| {
        let dirs = (!a.dir).cmp(&!b.dir);
        let ord = match sort {
            SortMode::Date => b.time.cmp(&a.time), // newest first
            SortMode::Size => b.size.cmp(&a.size), // largest first
            SortMode::Type => crate::type_text(&a.name, a.dir).cmp(&crate::type_text(&b.name, b.dir)),
            SortMode::Manual | SortMode::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        };
        dirs.then(ord).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

pub struct PortalWatcher {
    stop: isize,
    thread: Option<JoinHandle<()>>,
}

impl PortalWatcher {
    pub fn start(fence_id: u32, dir: PathBuf, desktop_hwnd: HWND) -> Option<Self> {
        let stop = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if stop.is_null() {
            return None;
        }
        let stop_val = stop as isize;
        let hw_val = desktop_hwnd as isize;
        let thread = thread::spawn(move || unsafe {
            let wide_dir = crate::w(&dir.to_string_lossy());
            let notify = FindFirstChangeNotificationW(
                wide_dir.as_ptr(),
                0,
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE,
            );
            if notify == INVALID_HANDLE_VALUE || notify.is_null() {
                return;
            }
            let handles = [stop_val as HANDLE, notify];
            loop {
                let r = WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE);
                if r == WAIT_OBJECT_0 {
                    break;
                }
                if r == WAIT_OBJECT_0 + 1 {
                    PostMessageW(hw_val as HWND, super::WM_FENCE_PORTAL_CHANGED, fence_id as usize, 0);
                    if FindNextChangeNotification(notify) == 0 {
                        break;
                    }
                } else {
                    break;
                }
            }
            FindCloseChangeNotification(notify);
        });
        Some(Self {
            stop: stop_val,
            thread: Some(thread),
        })
    }
}

impl Drop for PortalWatcher {
    fn drop(&mut self) {
        unsafe {
            if self.stop != 0 {
                SetEvent(self.stop as HANDLE);
            }
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        unsafe {
            if self.stop != 0 {
                CloseHandle(self.stop as HANDLE);
            }
        }
    }
}

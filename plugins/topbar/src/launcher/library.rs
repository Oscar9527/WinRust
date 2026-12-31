use super::*;
use std::collections::HashSet;
use std::sync::{
    Arc,
    mpsc::{self, Receiver, Sender},
};

pub(super) struct Icon(pub isize);
impl Drop for Icon {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                DestroyIcon(self.0 as HICON);
            }
        }
    }
}

enum ResultItem {
    List(Arc<Vec<App>>),
    Image(usize, Icon),
}
// One in-flight scan across rapid open/close cycles. Only a worker waits
// for the mutex. Names expire after a minute and no icons live here.
static RECENT: Mutex<Option<(u64, Arc<Vec<App>>)>> = Mutex::new(None);
fn recent(slot: &Option<(u64, Arc<Vec<App>>)>, now: u64) -> Option<Arc<Vec<App>>> {
    slot.as_ref()
        .filter(|(time, _)| now.saturating_sub(*time) <= 60_000)
        .map(|(_, a)| a.clone())
}
pub(super) struct Library {
    pub apps: Arc<Vec<App>>,
    pub pins: Vec<String>,
    pub icons: HashMap<usize, Icon>,
    pub loading: bool,
    request: Sender<Vec<usize>>,
    receive: Receiver<ResultItem>,
    pending: HashSet<usize>,
}

fn initial_pins(apps: &[App], names: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let dock = names.iter().filter_map(|name| {
        let name = name.to_lowercase();
        apps.iter().find(|a| a.name.to_lowercase() == name)
    });
    let tools = catalog::utilities()
        .into_iter()
        .filter_map(|(title, exe, _)| {
            apps.iter()
                .find(|a| catalog::utility_name(&a.name, title, exe))
        });
    for a in dock.chain(tools) {
        if !out.contains(&a.target) {
            out.push(a.target.clone());
        }
        if out.len() == 6 {
            break;
        }
    }
    out
}

fn default_pins(apps: &[App]) -> Vec<String> {
    let names = PINS.with_borrow(|pins| {
        pins.iter()
            .take(20)
            .filter_map(|pin| {
                let path = wstr_of(&pin.lnk);
                std::path::Path::new(&path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
            })
            .collect::<Vec<_>>()
    });
    initial_pins(apps, &names)
}

impl Library {
    pub fn refresh(hwnd: HWND) -> Self {
        // If a scan is already running, let the worker reuse that result.
        if let Ok(mut slot) = RECENT.try_lock() {
            *slot = None;
        }
        Self::new(hwnd)
    }
    pub fn new(hwnd: HWND) -> Self {
        let now = unsafe { now_ms() };
        let cached = RECENT.try_lock().ok().and_then(|slot| recent(&slot, now));
        let apps = cached.clone().unwrap_or_default();
        let pins = catalog::read_pins().unwrap_or_else(|| default_pins(&apps));
        let (req, rx) = mpsc::channel::<Vec<usize>>();
        let (tx, replies) = mpsc::channel();
        let size = sc(48);
        let window = hwnd as isize;
        let loading = cached.is_none();
        // This worker owns Shell COM and only decodes icons on the current page.
        // No scanning at Dock startup, polling, or persistent icon cache on disk.
        let started = thread::Builder::new()
            .name("Start catalog".into())
            .spawn(move || unsafe {
                let apps = if let Some(a) = cached {
                    a
                } else {
                    let mut slot = RECENT.lock().unwrap_or_else(|e| e.into_inner());
                    let a = recent(&slot, now_ms()).unwrap_or_else(|| {
                        let a = Arc::new(catalog::scan());
                        *slot = Some((now_ms(), a.clone()));
                        a
                    });
                    drop(slot);
                    if tx.send(ResultItem::List(a.clone())).is_err() {
                        return;
                    }
                    PostMessageW(window as HWND, READY, 0, 0);
                    a
                };
                let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
                'worker: while let Ok(page) = rx.recv() {
                    for index in page {
                        let Some(app) = apps.get(index) else { continue };
                        let icon = Icon(catalog::icon(&app.target, size) as isize);
                        if tx.send(ResultItem::Image(index, icon)).is_err() {
                            break 'worker;
                        }
                        PostMessageW(window as HWND, READY, 0, 0);
                    }
                }
                if initialized {
                    windows::Win32::System::Com::CoUninitialize();
                }
            })
            .is_ok();
        Self {
            apps,
            pins,
            loading: loading && started,
            request: req,
            receive: replies,
            pending: HashSet::new(),
            icons: HashMap::new(),
        }
    }
    pub fn receive(&mut self) -> bool {
        let mut changed = false;
        for result in self.receive.try_iter() {
            match result {
                ResultItem::List(list) => {
                    self.apps = list;
                    self.loading = false;
                    if self.pins.is_empty() && catalog::read_pins().is_none() {
                        self.pins = default_pins(&self.apps);
                    }
                    changed = true;
                }
                ResultItem::Image(i, icon) => {
                    self.pending.remove(&i);
                    self.icons.insert(i, icon);
                }
            }
        }
        changed
    }
    pub fn show(&mut self, visible: &[usize]) {
        if self.icons.len() > 48 {
            self.icons.retain(|i, icon| {
                if visible.contains(i) {
                    true
                } else {
                    evict_icon_cache(icon.0 as HICON);
                    false
                }
            });
        }
        let mut wanted = Vec::new();
        for &i in visible {
            if self.pending.len() >= 48 {
                break;
            }
            if !self.icons.contains_key(&i) && self.pending.insert(i) {
                wanted.push(i);
            }
        }
        if !wanted.is_empty() {
            let _ = self.request.send(wanted);
        }
    }
    pub fn toggle(&mut self, i: usize) -> bool {
        let Some(app) = self.apps.get(i) else {
            return false;
        };
        let mut next = self.pins.clone();
        if let Some(n) = next.iter().position(|t| t == &app.target) {
            next.remove(n);
        } else {
            next.push(app.target.clone());
        }
        if !catalog::save_pins(&next) {
            return false;
        }
        self.pins = next;
        true
    }
    pub fn pinned(&self) -> Vec<usize> {
        self.pins
            .iter()
            .filter_map(|t| self.apps.iter().position(|a| &a.target == t))
            .collect()
    }
}
impl Drop for Library {
    fn drop(&mut self) {
        for ic in self.icons.values() {
            evict_icon_cache(ic.0 as HICON);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initial_pins_prefer_dock_order_and_skip_missing_entries() {
        let util = catalog::utilities();
        let apps = [util[1].0, util[3].0, "Editor"].map(|s| App {
            name: s.into(),
            target: format!("{s}.lnk"),
        });
        assert_eq!(
            initial_pins(&apps, &["Missing".into(), "Editor".into(), "editor".into()]),
            [
                "Editor.lnk".to_owned(),
                format!("{}.lnk", util[1].0),
                format!("{}.lnk", util[3].0)
            ]
        );
    }
}

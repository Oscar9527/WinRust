use super::*;
use std::collections::HashSet;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
    mpsc::{self, Receiver, Sender},
};

// Keep pixels, not HICONs, HWNDs or memory DCs, between menu invocations.
// One page at most: 24 * 80 * 80 * 4 bytes even on high-DPI monitors.
const PAGE: usize = COLS * 4;
const MAX_SIDE: i32 = 80;
pub(super) struct Icon {
    pixels: Box<[u32]>,
    size: i32,
}
impl Icon {
    unsafe fn load(name: &str, size: i32, scratch: &mut fly::FlyDib) -> Self {
        let mut image = Self { pixels: Box::default(), size };
        let Some((dc, bits)) = scratch.ensure(null_mut(), size, size) else {
            return image;
        };
        let ic = catalog::icon(name, size);
        if ic.is_null() {
            return image;
        }
        let count = (size * size) as usize;
        std::ptr::write_bytes(bits, 0, count);
        let ok = raster_icon(dc, bits, ic, size, size);
        DestroyIcon(ic);
        let pixels = std::slice::from_raw_parts(bits, count);
        if ok {
            image.pixels = pixels.into();
        }
        image
    }
    pub unsafe fn draw(&self, dc: HDC, x: i32, y: i32, n: i32) -> bool {
        let (target, gp) = FRAME_GP.get();
        if self.pixels.is_empty() || dc != target || gp.is_null() {
            return false;
        }
        let mut bitmap = null_mut();
        let s = self.size;
        if GdipCreateBitmapFromScan0(s, s, s * 4, PIXEL_FORMAT_32BPP_PARGB, self.pixels.as_ptr().cast(), &mut bitmap)
            != 0
            || bitmap.is_null()
        {
            return false;
        }
        let ok =
            GdipDrawImageRectRectI(gp, bitmap.cast(), x, y, n, n, 0, 0, s, s, UnitPixel, null(), 0, null_mut()) == 0;
        GdipDisposeImage(bitmap.cast());
        ok
    }
}

struct WarmPage {
    catalog: std::sync::Weak<Vec<App>>,
    size: i32,
    icons: HashMap<usize, Icon>,
}
thread_local! {static WARM:RefCell<Option<WarmPage>>=const{RefCell::new(None)};}
pub(super) fn expire() {
    WARM.set(None);
    GENERATION.fetch_add(1, Ordering::AcqRel);
    // Never wait for an in-progress Shell scan on the window thread.
    if let Ok(mut list) = RECENT.try_lock() {
        *list = None;
    }
}

enum ResultItem {
    List(Arc<Vec<App>>),
    Image(usize, Icon),
    Skipped(usize),
}
// One in-flight scan across rapid open/close cycles. Only a worker waits
// for the mutex. Names expire after a minute and no icons live here.
static GENERATION: AtomicU64 = AtomicU64::new(0);
struct CachedCatalog {
    time: u64,
    generation: u64,
    apps: Arc<Vec<App>>,
}
static RECENT: Mutex<Option<CachedCatalog>> = Mutex::new(None);
fn recent(slot: &Option<CachedCatalog>, now: u64, generation: u64) -> Option<Arc<Vec<App>>> {
    slot.as_ref().filter(|c| c.generation == generation && now.saturating_sub(c.time) <= 60_000).map(|c| c.apps.clone())
}
pub(super) struct Library {
    pub apps: Arc<Vec<App>>,
    pub pins: Vec<String>,
    pub icons: HashMap<usize, Icon>,
    size: i32,
    pub loading: bool,
    request: Sender<Vec<usize>>,
    receive: Receiver<ResultItem>,
    pending: HashSet<usize>,
    visible: Arc<Mutex<HashSet<usize>>>,
}

fn initial_pins(apps: &[App], names: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let dock = names.iter().filter_map(|name| {
        let name = name.to_lowercase();
        apps.iter().find(|a| a.name.to_lowercase() == name)
    });
    let tools = catalog::utilities()
        .into_iter()
        .filter_map(|(title, exe, _)| apps.iter().find(|a| catalog::utility_name(&a.name, title, exe)));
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
                std::path::Path::new(&path).file_stem().map(|s| s.to_string_lossy().to_string())
            })
            .collect::<Vec<_>>()
    });
    initial_pins(apps, &names)
}

impl Library {
    pub fn refresh(hwnd: HWND) -> Self {
        // Invalidate even a scan that currently owns the mutex.
        GENERATION.fetch_add(1, Ordering::AcqRel);
        Self::new(hwnd)
    }
    pub fn new(hwnd: HWND) -> Self {
        let generation = GENERATION.load(Ordering::Acquire);
        let now = unsafe { now_ms() };
        let cached = RECENT.try_lock().ok().and_then(|slot| recent(&slot, now, generation));
        let apps = cached.clone().unwrap_or_default();
        let pins = catalog::canonical_pins(&apps, catalog::read_pins().unwrap_or_else(|| default_pins(&apps)));
        let (req, rx) = mpsc::channel::<Vec<usize>>();
        let (tx, replies) = mpsc::channel();
        let visible = Arc::new(Mutex::new(HashSet::new()));
        let worker_visible = visible.clone();
        let size = sc(42).clamp(24, MAX_SIDE);
        let icons = WARM
            .take()
            .filter(|page| page.size == size && page.catalog.ptr_eq(&Arc::downgrade(&apps)))
            .map(|page| page.icons)
            .unwrap_or_default();
        let window = hwnd as isize;
        let loading = cached.is_none();
        // This worker owns Shell COM and only decodes icons on the current page.
        // No scanning at Dock startup, polling, or persistent icon cache on disk.
        let started = thread::Builder::new()
            .name("Start catalog".into())
            .spawn(move || unsafe {
                let shell = std::cell::OnceCell::new();
                let session = || shell.get_or_init(catalog::ShellSession::open);
                let apps = if let Some(a) = cached {
                    a
                } else {
                    let mut slot = RECENT.lock().unwrap_or_else(|e| e.into_inner());
                    if GENERATION.load(Ordering::Acquire) != generation {
                        return;
                    }
                    let a = if let Some(a) = recent(&slot, now_ms(), generation) {
                        a
                    } else {
                        let a = Arc::new(catalog::scan(session()));
                        if GENERATION.load(Ordering::Acquire) != generation {
                            return;
                        }
                        *slot = Some(CachedCatalog { time: now_ms(), generation, apps: a.clone() });
                        a
                    };
                    drop(slot);
                    if tx.send(ResultItem::List(a.clone())).is_err() {
                        return;
                    }
                    PostMessageW(window as HWND, READY, 0, 0);
                    a
                };
                let mut scratch = fly::FlyDib::empty();
                'worker: while let Ok(page) = rx.recv() {
                    session();
                    for index in page {
                        let Some(app) = apps.get(index) else { continue };
                        // A query or page change can make queued work obsolete.
                        // Check just before invoking the potentially slow Shell.
                        let wanted = worker_visible.lock().unwrap_or_else(|e| e.into_inner()).contains(&index);
                        let result = if wanted {
                            ResultItem::Image(index, Icon::load(&app.target, size, &mut scratch))
                        } else {
                            ResultItem::Skipped(index)
                        };
                        if tx.send(result).is_err() {
                            break 'worker;
                        }
                        PostMessageW(window as HWND, READY, 0, 0);
                    }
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
            visible,
            icons,
            size,
        }
    }
    pub fn receive(&mut self, images: &mut Vec<usize>) -> bool {
        let mut changed = false;
        for result in self.receive.try_iter() {
            match result {
                ResultItem::List(list) => {
                    self.apps = list;
                    self.pins = catalog::canonical_pins(&self.apps, std::mem::take(&mut self.pins));
                    self.loading = false;
                    if self.pins.is_empty() && catalog::read_pins().is_none() {
                        self.pins = default_pins(&self.apps);
                    }
                    changed = true;
                }
                ResultItem::Image(i, icon) => {
                    self.pending.remove(&i);
                    if !icon.pixels.is_empty() {
                        images.push(i);
                    }
                    self.icons.insert(i, icon);
                }
                ResultItem::Skipped(i) => {
                    self.pending.remove(&i);
                }
            }
        }
        changed
    }
    pub fn show(&mut self, visible: &[usize]) {
        {
            let mut wanted = self.visible.lock().unwrap_or_else(|e| e.into_inner());
            wanted.clear();
            wanted.extend(visible.iter().copied());
        }
        if self.icons.len() > PAGE * 2 {
            self.icons.retain(|i, _| visible.contains(i));
        }
        let mut wanted = Vec::new();
        for &i in visible {
            if self.pending.len() >= PAGE * 2 {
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
}
impl Drop for Library {
    fn drop(&mut self) {
        if self.icons.is_empty() {
            return;
        }
        let home = Grid::new(&self.apps, &self.pins, "");
        let mut icons = HashMap::with_capacity(PAGE);
        for &i in home.visible(true).iter().chain(home.visible(false)) {
            if let Some(icon) = self.icons.remove(&i)
                && !icon.pixels.is_empty()
            {
                icons.insert(i, icon);
            }
        }
        WARM.set(Some(WarmPage { catalog: Arc::downgrade(&self.apps), size: self.size, icons }));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_requires_matching_generation_and_fresh_timestamp() {
        let apps = Arc::new(vec![App::new("Editor".into(), "editor.lnk".into())]);
        let slot = Some(CachedCatalog { time: 100, generation: 7, apps: apps.clone() });
        assert!(Arc::ptr_eq(&recent(&slot, 60_100, 7).unwrap(), &apps));
        assert!(recent(&slot, 60_101, 7).is_none());
        assert!(recent(&slot, 100, 8).is_none());
    }
    #[test]
    fn initial_pins_prefer_dock_order_and_skip_missing_entries() {
        let util = catalog::utilities();
        let apps = [util[1].0, util[3].0, "Editor"].map(|s| App::new(s.into(), format!("{s}.lnk")));
        assert_eq!(
            initial_pins(&apps, &["Missing".into(), "Editor".into(), "editor".into()]),
            ["Editor.lnk".to_owned(), format!("{}.lnk", util[1].0), format!("{}.lnk", util[3].0)]
        );
    }
}

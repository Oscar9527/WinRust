//! The Dock readout and its detail flyout share one sampler on the UI thread.
pub(crate) mod cpu_sensor;
mod gpu;
mod temperature;

use std::{
    collections::VecDeque,
    ptr,
    sync::mpsc::{self, Receiver, SyncSender},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{FILETIME, HWND},
    System::{
        Performance::*,
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::{GetActiveProcessorGroupCount, GetSystemTimes},
    },
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

pub const UPDATED: u32 = WM_APP + 48;
pub const INTERVAL_MS: u32 = 2000;
const STALE: Duration = Duration::from_millis(3 * INTERVAL_MS as u64);
const TEMPERATURE_PROBE_TIMEOUT: Duration = Duration::from_secs(8);
pub const HISTORY: usize = 30;

pub fn title() -> &'static str {
    t!("Производительность", "Performance", ja: "パフォーマンス", pt: "Desempenho", zh: "性能监视器")
}

#[derive(Clone, Debug, Default)]
pub struct GpuReading {
    pub id: u64,
    pub name: String,
    pub usage: Option<f32>,
    pub temperature: Option<f32>,
}

#[derive(Clone, Copy, Debug)]
pub struct Memory {
    pub used: u64,
    pub total: u64,
}

impl Memory {
    fn new(total: u64, available: u64) -> Option<Self> {
        if total == 0 {
            return None;
        }
        Some(Self {
            used: total.checked_sub(available)?,
            total,
        })
    }

    fn read() -> Option<Self> {
        let mut info = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if unsafe { GlobalMemoryStatusEx(&mut info) } == 0 {
            return None;
        }
        Self::new(info.ullTotalPhys, info.ullAvailPhys)
    }

    pub fn percent(self) -> f32 {
        self.used as f32 / self.total as f32 * 100.0
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemReading {
    pub cpu: Option<f32>,
    pub memory: Option<Memory>,
}

#[derive(Clone, Copy)]
struct Times {
    idle: u64,
    total: u64,
}

impl Times {
    fn read() -> Option<Self> {
        let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return None;
        }
        let ticks = |v: FILETIME| (v.dwHighDateTime as u64) << 32 | v.dwLowDateTime as u64;
        // Kernel time already includes idle time.
        Some(Self {
            idle: ticks(idle),
            total: ticks(kernel).checked_add(ticks(user))?,
        })
    }

    fn load_since(self, last: Self) -> Option<f32> {
        let total = self.total.checked_sub(last.total)?;
        let busy = total.checked_sub(self.idle.checked_sub(last.idle)?)?;
        (total > 0).then(|| 100.0 * (busy as f64 / total as f64) as f32)
    }
}

/// A single PDH query reused until the flyout closes. Handles stay on the
/// sampling thread. English counter paths work with localized Windows.
struct Counter {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}
impl Counter {
    fn open(path: &str) -> Option<Self> {
        let mut data = Self {
            query: ptr::null_mut(),
            counter: ptr::null_mut(),
        };
        unsafe {
            if PdhOpenQueryW(ptr::null(), 0, &mut data.query) != 0 {
                return None;
            }
            if PdhAddEnglishCounterW(data.query, super::wide(path).as_ptr(), 0, &mut data.counter) != 0 {
                return None;
            }
        }
        Some(data)
    }
    fn percent(&self) -> Option<f32> {
        let mut result = PDH_FMT_COUNTERVALUE::default();
        unsafe {
            if PdhCollectQueryData(self.query) != 0
                || PdhGetFormattedCounterValue(self.counter, PDH_FMT_DOUBLE, ptr::null_mut(), &mut result) != 0
                || !matches!(result.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA)
            {
                return None;
            }
            let n = result.Anonymous.doubleValue;
            (n.is_finite() && (0.0..=100.0).contains(&n)).then_some(n as f32)
        }
    }
}
impl Drop for Counter {
    fn drop(&mut self) {
        if !self.query.is_null() {
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }
}

struct System {
    last: Option<Times>,
    multi_group: bool,
    fallback: Option<Counter>,
    retry_at: Option<Instant>,
}
impl System {
    fn new() -> Self {
        Self {
            last: None,
            multi_group: unsafe { GetActiveProcessorGroupCount() } > 1,
            fallback: None,
            retry_at: None,
        }
    }

    fn sample(&mut self) -> SystemReading {
        // GetSystemTimes only covers the calling processor group. On large
        // hosts ask for _Total across groups. Also try this on API failure.
        let now = if self.multi_group { None } else { Times::read() };
        let last = std::mem::replace(&mut self.last, now);
        let direct = now.zip(last).and_then(|(n, l)| n.load_since(l));
        if (now.is_none() || (last.is_some() && direct.is_none()))
            && self.fallback.is_none()
            && self.retry_at.is_none_or(|deadline| Instant::now() >= deadline)
        {
            self.fallback = Counter::open(r"\Processor Information(_Total)\% Processor Time");
            self.retry_at = Some(Instant::now() + Duration::from_secs(30));
        }
        if direct.is_some() {
            self.fallback = None;
            self.retry_at = None;
        }
        let cpu = direct.or_else(|| self.fallback.as_ref()?.percent());
        SystemReading {
            cpu,
            memory: Memory::read(),
        }
    }
}

enum Update {
    System(SystemReading),
    Temperature(Option<f32>),
    Graphics(Vec<GpuReading>),
}

/// No queued polls: a busy driver skips a tick instead of building up work.
/// An unresponsive WMI provider cannot stall the Dock or either load counter.
fn source<S: 'static>(
    hwnd: HWND,
    tx: mpsc::Sender<Update>,
    init: fn() -> S,
    read: impl Fn(&mut S) -> Update + Send + 'static,
) -> SyncSender<()> {
    let (request, wake) = mpsc::sync_channel(0);
    let target = hwnd as isize;
    let _ = std::thread::Builder::new().name("Dock sensor".into()).spawn(move || {
        let mut state = init();
        loop {
            if tx.send(read(&mut state)).is_err() {
                break;
            }
            // Post a wakeup only. No pointers cross the window boundary,
            // and any late results belong to the old session's receiver.
            if target != 0 {
                unsafe {
                    PostMessageW(target as HWND, UPDATED, 0, 0);
                }
            }
            if wake.recv().is_err() {
                break;
            }
        }
    });
    request
}

pub struct Monitor {
    requests: [SyncSender<()>; 3],
    updates: Receiver<Update>,
    opened: Instant,
    pub view: View,
}

#[derive(Default)]
pub struct View {
    pub cpu_name: String,
    pub cpu_temp: Option<f32>,
    pub system: VecDeque<SystemReading>,
    pub graphics: VecDeque<Vec<GpuReading>>,
    selected: Option<u64>,
    last: [Option<Instant>; 3],
}

fn push<T>(history: &mut VecDeque<T>, value: T) {
    if history.len() == HISTORY {
        history.pop_front();
    }
    history.push_back(value);
}

impl View {
    pub fn temperature(&self) -> Option<f32> {
        cpu_sensor::reading().or(self.cpu_temp)
    }

    fn temperature_probe_complete(&self, elapsed: Duration) -> bool {
        // A completed probe may legitimately have no reading. Until then,
        // allow the external provider time to respond before requesting UAC.
        self.last[2].is_some() || elapsed >= TEMPERATURE_PROBE_TIMEOUT
    }

    pub fn select_on_start(&mut self, id: Option<u64>) {
        self.selected = id;
    }

    fn apply(&mut self, event: Update, time: Instant) {
        let kind = match event {
            Update::System(data) => {
                push(&mut self.system, data);
                0
            }
            Update::Graphics(cards) => {
                if !cards.iter().any(|card| Some(card.id) == self.selected) {
                    // Prefer a card that exposes temperature. Do not change
                    // the selection as applications move between GPUs.
                    self.selected = cards.iter().find(|c| c.temperature.is_some()).or(cards.first()).map(|c| c.id);
                }
                push(&mut self.graphics, cards);
                1
            }
            Update::Temperature(value) => {
                self.cpu_temp = value;
                2
            }
        };
        self.last[kind] = Some(time);
    }

    fn expire(&mut self, time: Instant) -> bool {
        let mut changed = false;
        for (i, t) in self.last.iter_mut().enumerate() {
            if t.is_some_and(|then| time.saturating_duration_since(then) >= STALE) {
                *t = None;
                match i {
                    0 => self.system.clear(),
                    1 => self.graphics.clear(),
                    _ => self.cpu_temp = None,
                }
                changed = true;
            }
        }
        changed
    }

    pub fn gpu(&self) -> Option<(usize, &GpuReading)> {
        let id = self.selected?;
        self.graphics.back()?.iter().enumerate().find(|(_, g)| g.id == id)
    }

    pub fn count(&self) -> usize {
        self.graphics.back().map_or(0, Vec::len)
    }

    pub fn next_gpu(&mut self) {
        if let Some((index, _)) = self.gpu() {
            let cards = self.graphics.back().unwrap();
            self.selected = Some(cards[(index + 1) % cards.len()].id);
        }
    }
}

impl Monitor {
    pub fn open(hwnd: HWND) -> Self {
        let opened = Instant::now();
        cpu_sensor::poll();
        let (tx, updates) = mpsc::channel();
        let requests = [
            source(hwnd, tx.clone(), System::new, |s| Update::System(s.sample())),
            source(hwnd, tx.clone(), gpu::Gpus::new, |g| Update::Graphics(g.sample())),
            source(hwnd, tx, temperature::CpuTemperature::new, |s| {
                Update::Temperature(s.sample())
            }),
        ];
        let cpu_name =
            winrust_common::reg::get_text(r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString")
                .unwrap_or_default();
        let cpu_name = cpu_name
            .replace("(R)", "")
            .replace("(TM)", "")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        Self {
            requests,
            updates,
            opened,
            view: View {
                cpu_name,
                ..Default::default()
            },
        }
    }

    pub fn temperature_probe_complete(&self) -> bool {
        self.view.temperature_probe_complete(self.opened.elapsed())
    }

    pub fn receive(&mut self) -> bool {
        let mut changed = false;
        for event in self.updates.try_iter() {
            self.view.apply(event, Instant::now());
            changed = true;
        }
        self.view.expire(Instant::now()) || changed
    }

    pub fn poll(&self, warmup: bool) {
        if !warmup {
            cpu_sensor::poll();
        }
        // Skip the external provider queries while the built-in sensor is
        // returning fresh data. Only rate counters need the warm-up tick.
        let count = if warmup || cpu_sensor::reading().is_some() { 2 } else { 3 };
        for request in self.requests.iter().take(count) {
            let _ = request.try_send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperature_probe_waits_for_response_or_timeout() {
        let mut view = View::default();
        let now = Instant::now();
        assert!(!view.temperature_probe_complete(Duration::ZERO));
        assert!(!view.temperature_probe_complete(TEMPERATURE_PROBE_TIMEOUT - Duration::from_millis(1)));
        assert!(view.temperature_probe_complete(TEMPERATURE_PROBE_TIMEOUT));

        // A completed probe with no sensor permits the fallback immediately.
        view.apply(Update::Temperature(None), now);
        assert!(view.temperature_probe_complete(Duration::ZERO));
        assert_eq!(view.temperature(), None);

        // A fresh provider reading remains available to suppress startup.
        view.apply(Update::Temperature(Some(42.0)), now);
        assert!(view.temperature_probe_complete(Duration::ZERO));
        assert_eq!(view.temperature(), Some(42.0));
    }

    #[test]
    fn deltas_do_not_invent_idle_samples() {
        let last = Times { idle: 40, total: 100 };
        let load = |idle, total| Times { idle, total }.load_since(last);
        assert_eq!(load(50, 140), Some(75.0));
        assert_eq!(load(80, 140), Some(0.0));
        assert_eq!(load(40, 140), Some(100.0));
        assert_eq!(load(40, 100), None);
        assert_eq!(load(39, 125), None);
        assert_eq!(load(41, 95), None);
        assert_eq!(load(120, 140), None);
    }

    #[test]
    fn invalid_memory_is_distinct_from_zero_used() {
        assert!(Memory::new(0, 0).is_none());
        assert!(Memory::new(16, 17).is_none());
        assert_eq!(Memory::new(16, 16).unwrap().percent(), 0.0);
        assert_eq!(Memory::new(16, 4).unwrap().percent(), 75.0);
    }

    #[test]
    fn gpu_selection_tracks_identity_across_reorder_and_unplug() {
        let t = Instant::now();
        let mut v = View::default();
        let card = |id, temperature| GpuReading {
            id,
            temperature,
            ..Default::default()
        };
        v.apply(Update::Graphics(vec![card(7, None), card(8, Some(44.0))]), t);
        assert_eq!(v.gpu().unwrap().1.id, 8);
        v.next_gpu();
        assert_eq!(v.gpu().unwrap().1.id, 7);
        v.apply(Update::Graphics(vec![card(8, Some(43.0)), card(7, None)]), t);
        assert_eq!(v.gpu().unwrap().1.id, 7);
        assert_eq!(v.gpu().unwrap().1.temperature, None);
        v.apply(Update::Graphics(vec![card(8, Some(43.0))]), t);
        assert_eq!(v.gpu().unwrap().1.id, 8);
        v.apply(Update::Graphics(vec![]), t);
        v.next_gpu();
        assert!(v.gpu().is_none());
    }

    #[test]
    fn rolling_history_is_bounded_and_stale_sources_expire_independently() {
        let mut view = View::default();
        let t = Instant::now();
        view.apply(Update::Temperature(Some(50.0)), t);
        for n in 0..90 {
            view.apply(
                Update::System(SystemReading {
                    cpu: Some(n as f32),
                    memory: None,
                }),
                t + Duration::from_secs(4),
            );
        }
        assert!(view.expire(t + STALE));
        assert!(view.cpu_temp.is_none());
        assert_eq!(view.system.len(), HISTORY);
        assert_eq!(view.system.front().unwrap().cpu, Some((90 - HISTORY) as f32));
        assert!(view.expire(t + STALE + Duration::from_secs(4)));
        assert!(view.system.is_empty());
    }

    #[test]
    fn disconnect_stops_source_and_never_queues_a_busy_poll() {
        use std::sync::mpsc::TrySendError;
        let (release, gate) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let request = source(
            ptr::null_mut(),
            tx,
            || (),
            move |_| {
                gate.recv().unwrap();
                Update::Temperature(None)
            },
        );
        assert!(matches!(request.try_send(()), Err(TrySendError::Full(()))));
        drop(request);
        release.send(()).unwrap();
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(3)),
            Ok(Update::Temperature(None))
        ));
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(3)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    #[ignore = "uses the host's actual performance providers"]
    fn live_system_and_cpu_fallback() {
        let mut primary = System::new();
        let mut fallback = System::new();
        fallback.multi_group = true;
        let first = primary.sample();
        assert!(first.cpu.is_none());
        fallback.sample();
        std::thread::sleep(Duration::from_secs(1));
        let measured = primary.sample();
        let alternate = fallback.sample();
        eprintln!("system {measured:?}, PDH {alternate:?}");
        assert!(measured.cpu.is_some_and(|p| (0.0..=100.0).contains(&p)));
        assert!(measured.memory.is_some());
        assert!(alternate.cpu.is_some_and(|p| (0.0..=100.0).contains(&p)));
    }
}

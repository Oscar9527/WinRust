//! The Dock readout and its detail flyout share one sampler on the UI thread.
pub(crate) mod cpu_sensor;
mod gpu;
pub(crate) mod options;
use options::{Metric, Metrics};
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
        Power::{CallNtPowerInformation, SYSTEM_BATTERY_STATE, SystemBatteryState},
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::{GetActiveProcessorGroupCount, GetSystemTimes},
    },
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

pub const UPDATED: u32 = WM_APP + 48;
pub const INTERVAL_MS: u32 = 2000;
fn max_age() -> Duration {
    Duration::from_millis(3 * u64::from(options::interval_ms()))
}
const TEMPERATURE_PROBE_TIMEOUT: Duration = Duration::from_secs(8);

pub fn title() -> &'static str {
    t!("Производительность", "Performance", ja: "パフォーマンス", pt: "Desempenho", zh: "性能监视器")
}

#[derive(Clone, Debug, Default)]
pub struct GpuReading {
    pub id: u64,
    pub name: String,
    pub usage: Option<f32>,
    pub temperature: Option<f32>,
    pub power: Option<f32>,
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
        Some(Self { used: total.checked_sub(available)?, total })
    }

    fn read() -> Option<Self> {
        let mut info = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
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
    pub battery: Battery,
}

/// The pack rate is not a CPU/GPU estimate or wall-socket power.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Battery {
    #[default]
    Unknown,
    Connected,
    Discharge(f32),
}

impl Battery {
    fn from_state(s: &SYSTEM_BATTERY_STATE) -> Self {
        if !s.BatteryPresent {
            return Self::Unknown;
        }
        if !s.Discharging {
            return if s.AcOnLine || s.Charging { Self::Connected } else { Self::Unknown };
        }
        // The SDK declares ULONG but documents a signed milliwatt rate.
        // Reject contradictory flags, unknown/sentinel and impossible values.
        let rate = s.Rate as i32;
        if s.Charging || !(-2_000_000..=-10).contains(&rate) {
            return Self::Unknown;
        }
        Self::Discharge((-rate) as f32 / 1000.0)
    }
    fn read() -> Self {
        let mut state = SYSTEM_BATTERY_STATE::default();
        let result = unsafe {
            CallNtPowerInformation(
                SystemBatteryState,
                ptr::null(),
                0,
                (&mut state as *mut SYSTEM_BATTERY_STATE).cast(),
                size_of::<SYSTEM_BATTERY_STATE>() as u32,
            )
        };
        if result == 0 { Self::from_state(&state) } else { Self::Unknown }
    }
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
        Some(Self { idle: ticks(idle), total: ticks(kernel).checked_add(ticks(user))? })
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
        let mut data = Self { query: ptr::null_mut(), counter: ptr::null_mut() };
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
        Self { last: None, multi_group: unsafe { GetActiveProcessorGroupCount() } > 1, fallback: None, retry_at: None }
    }

    fn sample(&mut self, metrics: Metrics) -> SystemReading {
        SystemReading {
            cpu: if metrics.has(Metric::Cpu) { self.load() } else { None },
            memory: if metrics.any(&options::RAM) { Memory::read() } else { None },
            battery: if metrics.has(Metric::Discharge) { Battery::read() } else { Battery::Unknown },
        }
    }
    fn load(&mut self) -> Option<f32> {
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
        direct.or_else(|| self.fallback.as_ref()?.percent())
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
    tx: mpsc::Sender<(Instant, Update)>,
    init: fn() -> S,
    read: impl Fn(&mut S) -> Update + Send + 'static,
) -> SyncSender<()> {
    let (request, wake) = mpsc::sync_channel(0);
    let target = hwnd as isize;
    let _ = std::thread::Builder::new().name("Dock sensor".into()).spawn(move || {
        let mut state = init();
        loop {
            // Stamp before entering a potentially slow driver or WMI call.
            let sampled_at = Instant::now();
            if tx.send((sampled_at, read(&mut state))).is_err() {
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

// Each provider owns its reply channel so a late result from a replaced
// worker can never overwrite another session. Changing the CPU readout
// leaves an unchanged GPU driver and its utilization counter running.
struct Provider {
    request: SyncSender<()>,
    replies: Receiver<(Instant, Update)>,
}
impl Provider {
    fn start<S: 'static>(hwnd: HWND, init: fn() -> S, read: impl Fn(&mut S) -> Update + Send + 'static) -> Self {
        let (tx, replies) = mpsc::channel();
        Self { request: source(hwnd, tx, init, read), replies }
    }
}

pub struct Monitor {
    sources: [Option<Provider>; 3],
    pub metrics: Metrics,
    pub interval: u32,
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
    let limit = options::history_len();
    while history.len() >= limit {
        history.pop_front();
    }
    history.push_back(value);
}

impl View {
    // Keep unaffected history when a provider is replaced, but never display
    // values from a previous selection after a metric is enabled again.
    fn forget_changed_metrics(&mut self, old: Metrics, next: Metrics) {
        if old == next {
            return;
        }
        let changed = |metric| old.has(metric) != next.has(metric);
        let memory_changed = old.any(&options::RAM) != next.any(&options::RAM);
        for reading in &mut self.system {
            if changed(Metric::Cpu) {
                reading.cpu = None;
            }
            if memory_changed {
                reading.memory = None;
            }
            if changed(Metric::Discharge) {
                reading.battery = Battery::Unknown;
            }
        }
        for cards in &mut self.graphics {
            for card in cards {
                if changed(Metric::Gpu) {
                    card.usage = None;
                }
                if changed(Metric::GpuTemp) {
                    card.temperature = None;
                }
                if changed(Metric::GpuPower) {
                    card.power = None;
                }
            }
        }
    }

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
        let max_age = max_age();
        for (i, t) in self.last.iter_mut().enumerate() {
            if t.is_some_and(|then| time.saturating_duration_since(then) >= max_age) {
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
    pub fn open(hwnd: HWND, metrics: Metrics) -> Self {
        let cpu_name = winrust_common::reg::get_text(
            r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0",
            "ProcessorNameString",
        )
        .unwrap_or_default();
        let cpu_name = cpu_name.replace("(R)", "").replace("(TM)", "").split_whitespace().collect::<Vec<_>>().join(" ");
        let mut monitor = Self {
            sources: [None, None, None],
            metrics: Metrics::empty(),
            interval: options::interval_ms(),
            opened: Instant::now(),
            view: View { cpu_name, ..Default::default() },
        };
        monitor.configure(hwnd, metrics);
        monitor
    }

    pub fn configure(&mut self, hwnd: HWND, next: Metrics) {
        let old = self.metrics;
        self.metrics = next;
        self.view.forget_changed_metrics(old, next);
        let interval = options::interval_ms();
        if self.interval != interval {
            self.view.system.clear();
            self.view.graphics.clear();
            self.interval = interval;
        }
        // Selecting used memory and percentage uses one OS call. Neither
        // the timer nor the providers need to restart to change the format.
        let sys = |m: Metrics| (m.has(Metric::Cpu), m.any(&options::RAM), m.has(Metric::Discharge));
        if sys(old) != sys(next) {
            self.sources[0] =
                next.system().then(|| Provider::start(hwnd, System::new, move |s| Update::System(s.sample(next))));
            if !next.system() {
                self.view.system.clear();
                self.view.last[0] = None;
            }
        }
        let graphics = |m: Metrics| options::GPU.map(|item| m.has(item));
        if graphics(old) != graphics(next) {
            let [load, temp, power] = graphics(next);
            self.sources[1] = next
                .any(&options::GPU)
                .then(|| Provider::start(hwnd, gpu::Gpus::new, move |g| Update::Graphics(g.sample(load, temp, power))));
            if !next.any(&options::GPU) {
                self.view.graphics.clear();
                self.view.last[1] = None;
            }
        }
        if old.has(Metric::CpuTemp) != next.has(Metric::CpuTemp) {
            self.opened = Instant::now();
            self.view.cpu_temp = None;
            self.view.last[2] = None;
            self.sources[2] = next
                .has(Metric::CpuTemp)
                .then(|| Provider::start(hwnd, temperature::CpuTemperature::new, |s| Update::Temperature(s.sample())));
        }
        if next.cpu_reader() && !old.cpu_reader() {
            cpu_sensor::poll();
        }
    }

    pub fn temperature_probe_complete(&self) -> bool {
        !self.metrics.has(Metric::CpuTemp) || self.view.temperature_probe_complete(self.opened.elapsed())
    }

    pub fn receive(&mut self) -> bool {
        let mut changed = false;
        let now = Instant::now();
        for (sampled_at, event) in self.sources.iter().flatten().flat_map(|p| p.replies.try_iter()) {
            if now.saturating_duration_since(sampled_at) >= max_age() {
                continue;
            }
            self.view.apply(event, sampled_at);
            changed = true;
        }
        self.view.expire(now) || changed
    }

    pub fn poll(&self, warmup: bool) {
        if !warmup && self.metrics.cpu_reader() {
            cpu_sensor::poll();
        }
        // Skip the external provider queries while the built-in sensor is
        // returning fresh data. Only rate counters need the warm-up tick.
        let count = if warmup || cpu_sensor::reading().is_some() { 2 } else { 3 };
        for provider in self.sources.iter().take(count).flatten() {
            let _ = provider.request.try_send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_metrics_preserves_only_unchanged_history() {
        let all = Metrics::from_bits(0b1_1111_1111);
        let reduced = Metrics::from_bits(0b1_1111_0110);
        let mut view = View::default();
        let now = Instant::now();
        view.apply(
            Update::System(SystemReading {
                cpu: Some(30.0),
                memory: Memory::new(100, 25),
                battery: Battery::Discharge(12.0),
            }),
            now,
        );
        view.apply(
            Update::Graphics(vec![GpuReading {
                id: 1,
                usage: Some(20.0),
                temperature: Some(50.0),
                power: Some(90.0),
                ..Default::default()
            }]),
            now,
        );
        view.forget_changed_metrics(all, reduced);
        view.forget_changed_metrics(reduced, all);
        let system = view.system.back().unwrap();
        assert_eq!(system.cpu, None);
        assert_eq!(system.memory.unwrap().used, 75);
        assert_eq!(system.battery, Battery::Discharge(12.0));
        let gpu = view.gpu().unwrap().1;
        assert_eq!(gpu.usage, None);
        assert_eq!(gpu.temperature, Some(50.0));
        assert_eq!(gpu.power, Some(90.0));
    }

    #[test]
    fn delayed_worker_results_do_not_refresh_stale_readings() {
        let (request, _wake) = mpsc::sync_channel(0);
        let (tx, replies) = mpsc::channel();
        let mut monitor = Monitor {
            sources: [Some(Provider { request, replies }), None, None],
            metrics: Metrics::empty(),
            interval: options::interval_ms(),
            opened: Instant::now(),
            view: View::default(),
        };
        tx.send((Instant::now() - max_age(), Update::System(SystemReading::default()))).unwrap();
        assert!(!monitor.receive());
        assert!(monitor.view.system.is_empty());
        let sampled_at = Instant::now();
        tx.send((sampled_at, Update::System(SystemReading::default()))).unwrap();
        assert!(monitor.receive());
        assert_eq!(monitor.view.last[0], Some(sampled_at));
    }

    #[test]
    fn gpu_option_changes_do_not_reuse_old_temperature_or_power() {
        let mut view = View::default();
        view.apply(
            Update::Graphics(vec![GpuReading {
                id: 7,
                usage: Some(12.0),
                temperature: Some(55.0),
                power: Some(80.0),
                ..Default::default()
            }]),
            Instant::now(),
        );
        let all = Metrics::from_bits((1 << 3) | (1 << 4) | (1 << 5));
        let load = Metrics::from_bits(1 << 3);
        view.forget_changed_metrics(all, load);
        view.forget_changed_metrics(load, all);
        let gpu = view.gpu().unwrap().1;
        assert_eq!(gpu.usage, Some(12.0));
        assert_eq!(gpu.temperature, None);
        assert_eq!(gpu.power, None);
    }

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
    fn battery_discharge_uses_signed_mw_and_rejects_unknowns() {
        let mut s = SYSTEM_BATTERY_STATE {
            BatteryPresent: true,
            Discharging: true,
            Rate: (-14_375i32) as u32,
            ..Default::default()
        };
        assert_eq!(Battery::from_state(&s), Battery::Discharge(14.375));
        for rate in [0, 10_000, u32::MAX, i32::MIN as u32] {
            s.Rate = rate;
            assert_eq!(Battery::from_state(&s), Battery::Unknown);
        }
        s.Discharging = false;
        s.AcOnLine = true;
        assert_eq!(Battery::from_state(&s), Battery::Connected);
        s.BatteryPresent = false;
        assert_eq!(Battery::from_state(&s), Battery::Unknown);
    }

    #[test]
    fn empty_inline_selection_has_no_background_workers() {
        let m = Monitor::open(ptr::null_mut(), Metrics::from_bits(0));
        assert!(m.sources.iter().all(Option::is_none));
        m.poll(false);
    }

    #[test]
    fn memory_formats_share_a_worker_and_disabling_everything_disconnects_it() {
        let hwnd = ptr::null_mut();
        let mut monitor = Monitor::open(hwnd, Metrics::from_bits(64));
        assert!(monitor.sources[0].is_some());
        let start = Instant::now();
        monitor.view.apply(Update::System(SystemReading::default()), start);
        monitor.configure(hwnd, Metrics::from_bits(128));
        assert_eq!(monitor.view.system.len(), 1);
        assert_eq!(monitor.view.last[0], Some(start));
        assert!(monitor.sources[1..].iter().all(Option::is_none));
        monitor.configure(hwnd, Metrics::empty());
        assert!(monitor.sources.iter().all(Option::is_none));
        assert!(monitor.view.system.is_empty());
        assert!(!monitor.receive());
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
        let card = |id, temperature| GpuReading { id, temperature, ..Default::default() };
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
                Update::System(SystemReading { cpu: Some(n as f32), ..Default::default() }),
                t + Duration::from_secs(1),
            );
        }
        assert!(view.expire(t + max_age()));
        assert!(view.cpu_temp.is_none());
        assert_eq!(view.system.len(), options::history_len());
        assert_eq!(view.system.front().unwrap().cpu, Some((90 - options::history_len()) as f32));
        assert!(view.expire(t + max_age() + Duration::from_secs(4)));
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
        assert!(matches!(rx.recv_timeout(Duration::from_secs(3)), Ok((_, Update::Temperature(None)))));
        assert!(matches!(rx.recv_timeout(Duration::from_secs(3)), Err(mpsc::RecvTimeoutError::Disconnected)));
    }

    #[test]
    #[ignore = "uses the host's actual performance providers"]
    fn live_system_and_cpu_fallback() {
        let mut primary = System::new();
        let mut fallback = System::new();
        fallback.multi_group = true;
        let first = primary.sample(Metrics::default());
        assert!(first.cpu.is_none());
        fallback.sample(Metrics::default());
        std::thread::sleep(Duration::from_secs(1));
        let measured = primary.sample(Metrics::default());
        let alternate = fallback.sample(Metrics::default());
        eprintln!("system {measured:?}, PDH {alternate:?}");
        assert!(measured.cpu.is_some_and(|p| (0.0..=100.0).contains(&p)));
        assert!(measured.memory.is_some());
        assert!(alternate.cpu.is_some_and(|p| (0.0..=100.0).contains(&p)));
    }
}

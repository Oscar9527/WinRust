//! Persisted Dock metrics. Each bit keeps its meaning across upgrades.
//! A zero preference file means factory defaults, not an empty readout.
use crate::{Opt, opt, set_opt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Metric {
    Cpu = 0,
    CpuTemp = 1,
    CpuPower = 2,
    Gpu = 3,
    GpuTemp = 4,
    GpuPower = 5,
    Memory = 6,
    Used = 7,
    Discharge = 8,
}
use Metric::*;

pub(crate) const CPU: [Metric; 3] = [Cpu, CpuTemp, CpuPower];
pub(crate) const GPU: [Metric; 3] = [Gpu, GpuTemp, GpuPower];
pub(crate) const RAM: [Metric; 2] = [Memory, Used];

impl Metric {
    const fn bit(self) -> u32 {
        1 << self as u8
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Cpu | Gpu | Memory => t!("Загрузка", "Load", ja:"使用率", pt:"Uso", zh:"使用率"),
            CpuTemp | GpuTemp => t!("Температура", "Temp", ja:"温度", pt:"Temp.", zh:"温度"),
            CpuPower | GpuPower => t!("Мощность", "Power", ja:"消費電力", pt:"Potência", zh:"功耗"),
            Used => t!("Занято", "Used", ja:"使用量", pt:"Em uso", zh:"已用容量"),
            Discharge => {
                t!("Мощность разряда", "Battery discharge", ja:"バッテリー放電", pt:"Descarga da bateria", zh:"电池放电功率")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Metrics(u32);

impl Default for Metrics {
    fn default() -> Self {
        Self(Cpu.bit() | CpuTemp.bit() | CpuPower.bit() | Gpu.bit() | GpuTemp.bit() | Memory.bit())
    }
}

impl Metrics {
    const MASK: u32 = (1 << 9) - 1;
    const SAVED: u32 = 1 << 16;
    pub fn empty() -> Self {
        Self(0)
    }
    pub fn current() -> Self {
        Self::decode(opt(Opt::Metrics))
    }
    fn decode(raw: u32) -> Self {
        if raw & Self::SAVED == 0 { Self::default() } else { Self(raw & Self::MASK) }
    }
    fn encode(self) -> u32 {
        if self == Self::default() { 0 } else { Self::SAVED | self.0 }
    }
    pub fn has(self, metric: Metric) -> bool {
        self.0 & metric.bit() != 0
    }
    pub fn any(self, group: &[Metric]) -> bool {
        group.iter().any(|&m| self.has(m))
    }
    pub fn toggle(self, metric: Metric) {
        set_opt(Opt::Metrics, self.toggled(metric).encode());
    }
    fn toggled(self, metric: Metric) -> Self {
        Self(self.0 ^ metric.bit())
    }
    pub fn system(self) -> bool {
        self.has(Cpu) || self.any(&RAM) || self.has(Discharge)
    }
    pub fn cpu_reader(self) -> bool {
        self.has(CpuTemp) || self.has(CpuPower)
    }
    // The detail graphs need utilization counters, but opening the panel
    // must not turn on a disabled GPU power provider or request elevation.
    pub fn with_details(self, open: bool) -> Self {
        if open { Self(self.0 | Cpu.bit() | Gpu.bit() | GpuTemp.bit() | Memory.bit()) } else { self }
    }
    #[cfg(test)]
    pub(crate) fn from_bits(bits: u32) -> Self {
        Self(bits & Self::MASK)
    }
}

pub(crate) fn interval_ms() -> u32 {
    match opt(Opt::SampleInterval) {
        1 => 1000,
        5 => 5000,
        _ => super::INTERVAL_MS,
    }
}

pub(crate) fn history_len() -> usize {
    (60_000 / interval_ms()) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn valid_masks_round_trip_and_default_does_not_wake_a_discrete_gpu_for_power() {
        for bits in 0..=Metrics::MASK {
            let set = Metrics(bits);
            assert_eq!(Metrics::decode(set.encode()), set);
            for metric in CPU.into_iter().chain(GPU).chain(RAM).chain([Discharge]) {
                assert_eq!(set.toggled(metric).toggled(metric), set);
                assert_ne!(set.toggled(metric).has(metric), set.has(metric));
            }
        }
        let defaults = Metrics::default();
        assert_eq!(Metrics::decode(0), defaults);
        assert_eq!(Metrics::decode(1024), defaults);
        assert!(!defaults.has(GpuPower));
        assert!(defaults.has(CpuPower));
    }
    #[test]
    fn no_metrics_and_detail_graphs_do_not_request_extra_privileges() {
        let none = Metrics(0);
        assert!(!none.system() && !none.cpu_reader() && !none.any(&GPU));
        let expanded = none.with_details(true);
        assert!(expanded.system() && expanded.has(Gpu));
        assert!(!expanded.cpu_reader() && !expanded.has(GpuPower));
        assert!(Metrics(Discharge.bit()).system());
        assert!(!Metrics(CpuPower.bit()).system());
    }
}

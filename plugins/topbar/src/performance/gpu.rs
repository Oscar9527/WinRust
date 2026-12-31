//! GPU Engine counters provide per-process utilization. Sum processes on each
//! engine, then report the busiest engine for each physical adapter.
mod power;

use super::{Counter, GpuReading};
const ENGINE_PATH: &str = r"\GPU Engine(*)\Utilization Percentage";
use std::{collections::HashMap, mem, ptr};
use windows::{
    Wdk::Graphics::Direct3D::*,
    Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_REMOTE, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1},
};
use windows_sys::Win32::System::Performance::*;

// pdh.h flag omitted from the windows-sys bindings.
const PDH_FMT_NOCAP100: u32 = 0x0000_8000;

struct Adapter {
    id: u64,
    name: String,
    handle: Option<u32>,
    vendor: u32,
    device: u32,
    address: Option<power::Address>,
}

impl Drop for Adapter {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            unsafe {
                let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: handle });
            }
        }
    }
}

impl Counter {
    fn sample(&self, buffer: &mut Vec<usize>) -> Option<HashMap<u64, f32>> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let mut size = 0;
            let mut count = 0;
            let status = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE | PDH_FMT_NOCAP100,
                &mut size,
                &mut count,
                ptr::null_mut(),
            );
            if status != PDH_MORE_DATA || size == 0 || size > 16 * 1024 * 1024 {
                return None;
            }
            // The returned buffer contains both the aligned items and their
            // UTF-16 names. A usize allocation provides the required alignment.
            for _ in 0..2 {
                buffer.resize((size as usize).div_ceil(mem::size_of::<usize>()), 0);
                let status = PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE | PDH_FMT_NOCAP100,
                    &mut size,
                    &mut count,
                    buffer.as_mut_ptr().cast(),
                );
                if status == PDH_MORE_DATA && size <= 16 * 1024 * 1024 {
                    continue;
                }
                if status != 0
                    || count as usize
                        > buffer.len() * mem::size_of::<usize>() / mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>()
                {
                    return None;
                }
                let items =
                    std::slice::from_raw_parts(buffer.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(), count as usize);
                let mut engines = HashMap::<(u64, u32, u32), f64>::new();
                for item in items {
                    if item.szName.is_null()
                        || !matches!(item.FmtValue.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA)
                    {
                        continue;
                    }
                    let value = item.FmtValue.Anonymous.doubleValue;
                    if !value.is_finite() || value < 0.0 {
                        continue;
                    }
                    // Keep the name inside PDH's output allocation, even if the
                    // provider returns malformed data. Parse ASCII keys on the stack.
                    let remaining = buffer.as_ptr_range().end as usize;
                    let addr = item.szName as usize;
                    if addr < buffer.as_ptr() as usize || addr >= remaining || !addr.is_multiple_of(2) {
                        continue;
                    }
                    let name = std::slice::from_raw_parts(item.szName, ((remaining - addr) / 2).min(256));
                    let mut ascii = [0u8; 256];
                    let Some(len) = name.iter().position(|&w| w == 0) else {
                        continue;
                    };
                    for (dest, &w) in ascii.iter_mut().zip(&name[..len]) {
                        *dest = u8::try_from(w).unwrap_or(b'?');
                    }
                    if let Some(key) = std::str::from_utf8(&ascii[..len]).ok().and_then(engine_key) {
                        *engines.entry(key).or_default() += value;
                    }
                }
                return Some(busiest_engines(engines));
            }
            None
        }
    }
}

// Names supplied by the GPU Engine provider contain the LUID's high and
// low DWORDs, physical adapter index and engine ordinal. Ignore PID and type.
fn engine_key(name: &str) -> Option<(u64, u32, u32)> {
    let mut parts = name.split_once("_luid_")?.1.split('_');
    let hex = |s: &str| u32::from_str_radix(s.strip_prefix("0x")?, 16).ok();
    let high = hex(parts.next()?)?;
    let low = hex(parts.next()?)?;
    if parts.next()? != "phys" {
        return None;
    }
    let phys = parts.next()?.parse().ok()?;
    if parts.next()? != "eng" {
        return None;
    }
    let engine = parts.next()?.parse().ok()?;
    Some(((u64::from(high) << 32) | u64::from(low), phys, engine))
}

fn busiest_engines(engines: HashMap<(u64, u32, u32), f64>) -> HashMap<u64, f32> {
    let mut result = HashMap::<u64, f32>::new();
    for ((luid, _, _), value) in engines {
        let value = value.clamp(0.0, 100.0) as f32;
        result.entry(luid).and_modify(|v| *v = v.max(value)).or_insert(value);
    }
    result
}

fn adapters() -> Vec<Adapter> {
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for index in 0..64 {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
            break;
        };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if desc.Flags & ((DXGI_ADAPTER_FLAG_REMOTE.0 | DXGI_ADAPTER_FLAG_SOFTWARE.0) as u32) != 0 {
            continue;
        }
        let luid = desc.AdapterLuid;
        let id = (u64::from(luid.HighPart as u32) << 32) | u64::from(luid.LowPart);
        if result.iter().any(|a: &Adapter| a.id == id) {
            continue;
        }
        let mut open = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, ..Default::default() };
        let handle = if unsafe { D3DKMTOpenAdapterFromLuid(&mut open) }.is_ok() {
            // Filter software and indirect display-only adapters when the
            // driver exposes the type. Preserve the adapter if the query fails.
            let mut kind = D3DKMT_ADAPTERTYPE::default();
            let mut query = D3DKMT_QUERYADAPTERINFO {
                hAdapter: open.hAdapter,
                Type: KMTQAITYPE_ADAPTERTYPE,
                pPrivateDriverData: (&mut kind as *mut D3DKMT_ADAPTERTYPE).cast(),
                PrivateDriverDataSize: mem::size_of_val(&kind) as u32,
            };
            let status = unsafe { D3DKMTQueryAdapterInfo(&mut query) };
            let bits = unsafe { kind.Anonymous.Value };
            if status.is_ok() && (bits & 1 == 0 || bits & (1 << 2 | 1 << 6) != 0) {
                unsafe {
                    let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: open.hAdapter });
                }
                continue;
            }
            Some(open.hAdapter)
        } else {
            None
        };
        let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]).trim().to_owned();
        let address = handle.and_then(adapter_address);
        result.push(Adapter {
            id,
            vendor: desc.VendorId,
            device: desc.DeviceId,
            address,
            name: if name.is_empty() { "GPU".into() } else { name },
            handle,
        });
    }
    result.sort_by_key(|a| a.id);
    result
}

fn adapter_address(handle: u32) -> Option<power::Address> {
    let mut data = D3DKMT_ADAPTERADDRESS::default();
    let mut query = D3DKMT_QUERYADAPTERINFO {
        hAdapter: handle,
        Type: KMTQAITYPE_ADAPTERADDRESS,
        pPrivateDriverData: (&mut data as *mut D3DKMT_ADAPTERADDRESS).cast(),
        PrivateDriverDataSize: mem::size_of_val(&data) as u32,
    };
    if unsafe { D3DKMTQueryAdapterInfo(&mut query) }.is_err() {
        return None;
    }
    power::Address::new(data.BusNumber, data.DeviceNumber, data.FunctionNumber)
}

fn performance_data(handle: u32) -> Option<D3DKMT_ADAPTER_PERFDATA> {
    let mut data = D3DKMT_ADAPTER_PERFDATA::default();
    let mut query = D3DKMT_QUERYADAPTERINFO {
        hAdapter: handle,
        Type: KMTQAITYPE_ADAPTERPERFDATA,
        pPrivateDriverData: (&mut data as *mut D3DKMT_ADAPTER_PERFDATA).cast(),
        PrivateDriverDataSize: mem::size_of_val(&data) as u32,
    };
    if unsafe { D3DKMTQueryAdapterInfo(&mut query) }.is_err() {
        return None;
    }
    Some(data)
}

fn temperature(data: &D3DKMT_ADAPTER_PERFDATA) -> Option<f32> {
    (1..=1500).contains(&data.Temperature).then_some(data.Temperature as f32 / 10.0)
}

pub(super) struct Gpus {
    adapters: Vec<Adapter>,
    counter: Option<Counter>,
    counter_buffer: Vec<usize>,
    power: Option<power::Nvml>,
    power_attempted: bool,
    amd: Option<power::amd::Amd>,
    amd_attempted: bool,
    ticks: u32,
}

impl Gpus {
    pub(super) fn new() -> Self {
        Self {
            adapters: adapters(),
            counter: None,
            counter_buffer: Vec::new(),
            power: None,
            power_attempted: false,
            amd: None,
            amd_attempted: false,
            ticks: 0,
        }
    }

    pub(super) fn sample(
        &mut self,
        usage: bool,
        temperature_requested: bool,
        power_requested: bool,
    ) -> Vec<GpuReading> {
        if !power_requested {
            self.power = None;
            self.power_attempted = false;
            self.amd = None;
            self.amd_attempted = false;
        }
        if !(usage || temperature_requested || power_requested) {
            return Vec::new();
        }
        // Periodically recover from topology changes and driver restarts.
        if self.ticks != 0 && self.ticks.is_multiple_of(15) {
            let refreshed = adapters();
            let same_topology = self.adapters.len() == refreshed.len()
                && self.adapters.iter().zip(&refreshed).all(|(a, b)| {
                    a.id == b.id && a.vendor == b.vendor && a.device == b.device && a.address == b.address
                });
            self.adapters = refreshed;
            // Keep a working NVML session across unchanged topology refreshes.
            if !same_topology || self.power.is_none() {
                self.power = None;
                self.power_attempted = false;
            }
            if !same_topology || self.amd.is_none() {
                self.amd = None;
                self.amd_attempted = false;
            }
            if usage && self.counter.is_none() {
                self.counter = Counter::open(ENGINE_PATH);
            }
        }
        self.ticks = self.ticks.wrapping_add(1);
        // Recent engine activity is also evidence of an active adapter.
        // Some drivers leave PowerStateOverride at zero even while rendering.
        let need_usage =
            usage || (power_requested && self.adapters.iter().any(|a| matches!(a.vendor, 0x10de | 0x1002)));
        let usage_values = if need_usage {
            if self.counter.is_none() {
                self.counter = Counter::open(ENGINE_PATH);
            }
            self.counter.as_ref().and_then(|c| c.sample(&mut self.counter_buffer))
        } else {
            None
        };
        // Query WDDM only for requested temperature. Power-only sampling uses
        // PDH activity, avoiding extra driver queries on idle adapters.
        let data: Vec<_> = self
            .adapters
            .iter()
            .map(|a| if temperature_requested { a.handle.and_then(performance_data) } else { None })
            .collect();
        let active = |i: usize, a: &Adapter| {
            data[i].as_ref().is_some_and(|d| d.PowerStateOverride == 1)
                || usage_values.as_ref().and_then(|u| u.get(&a.id)).is_some_and(|v| *v > 0.0)
        };
        // Release the vendor session when no NVIDIA adapter has recent
        // activity so that monitoring does not keep a discrete GPU awake.
        if self.power.is_some() && !self.adapters.iter().enumerate().any(|(i, a)| a.vendor == 0x10de && active(i, a)) {
            self.power = None;
            self.power_attempted = false;
        }
        if power_requested && !self.power_attempted {
            let nvidia: Vec<_> = self
                .adapters
                .iter()
                .enumerate()
                .filter(|(_, a)| a.vendor == 0x10de)
                .map(|(i, a)| (a.id, a.device, a.address, active(i, a)))
                .collect();
            // NVML handle acquisition can initialize a device. Defer it until
            // all NVIDIA display adapters are already powered on.
            if !nvidia.is_empty() && nvidia.iter().all(|a| a.2.is_some() && a.3) {
                self.power_attempted = true;
                self.power = power::Nvml::open(&nvidia);
            }
        }
        let amd_active = self.adapters.iter().enumerate().any(|(i, a)| a.vendor == 0x1002 && active(i, a));
        if self.amd.is_some() && !amd_active {
            self.amd = None;
            self.amd_attempted = false;
        }
        if power_requested && amd_active && !self.amd_attempted {
            let amd_adapters: Vec<_> =
                self.adapters.iter().filter(|a| a.vendor == 0x1002).map(|a| (a.id, a.device, a.address)).collect();
            self.amd_attempted = true;
            self.amd = power::amd::Amd::open(&amd_adapters);
        }
        self.adapters
            .iter()
            .enumerate()
            .map(|(i, adapter)| GpuReading {
                id: adapter.id,
                name: adapter.name.clone(),
                usage: if usage { usage_values.as_ref().and_then(|u| u.get(&adapter.id).copied()) } else { None },
                temperature: if temperature_requested { data[i].as_ref().and_then(temperature) } else { None },
                power: if power_requested && active(i, adapter) {
                    if adapter.vendor == 0x1002 {
                        self.amd.as_ref().and_then(|p| p.watts(adapter.id))
                    } else {
                        self.power.as_ref().and_then(|p| p.watts(adapter.id))
                    }
                } else {
                    None
                },
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_luid_and_engine() {
        assert_eq!(
            engine_key("pid_42_luid_0x00000002_0x000000ab_phys_1_eng_3_engtype_Copy"),
            Some((0x2_000000ab, 1, 3))
        );
        assert_eq!(engine_key("pid_42_luid_bad_phys_0_eng_0"), None);
    }

    #[test]
    fn sums_processes_then_selects_busiest_engine() {
        let mut engines = HashMap::new();
        for (name, value) in [
            ("pid_1_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 35.0),
            ("pid_2_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 40.0),
            ("pid_1_luid_0x0_0x1_phys_0_eng_1_engtype_Copy", 60.0),
            ("pid_3_luid_0x0_0x2_phys_0_eng_0_engtype_3D", 120.0),
        ] {
            *engines.entry(engine_key(name).unwrap()).or_insert(0.0) += value;
        }
        let result = busiest_engines(engines);
        assert_eq!(result.get(&1), Some(&75.0));
        assert_eq!(result.get(&2), Some(&100.0));
        assert_eq!(result.get(&3), None);
    }

    #[test]
    fn no_metrics_does_not_open_providers_or_advance_sampler() {
        let mut gpus = Gpus {
            adapters: Vec::new(),
            counter: None,
            counter_buffer: Vec::new(),
            power: None,
            power_attempted: false,
            amd: None,
            amd_attempted: false,
            ticks: 0,
        };
        assert!(gpus.sample(false, false, false).is_empty());
        assert_eq!(gpus.ticks, 0);
        assert!(gpus.counter.is_none() && gpus.power.is_none());
    }

    #[test]
    #[ignore = "requires a Windows machine with GPU drivers"]
    fn live_diagnostic() {
        let mut gpus = Gpus::new();
        for adapter in &gpus.adapters {
            eprintln!(
                "adapter {} vendor={:04x} device={:04x} address={:?} powered={:?}",
                adapter.name,
                adapter.vendor,
                adapter.device,
                adapter.address,
                adapter.handle.and_then(performance_data).map(|d| d.PowerStateOverride)
            );
        }
        eprintln!("first: {:?}", gpus.sample(true, true, true));
        eprintln!("NVML attempted={} available={}", gpus.power_attempted, gpus.power.is_some());
        std::thread::sleep(std::time::Duration::from_secs(2));
        eprintln!("second: {:?}", gpus.sample(true, true, true));
    }
}

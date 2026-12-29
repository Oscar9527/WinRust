//! GPU Engine counters provide per-process utilization. Sum processes on each
//! engine, then report the busiest engine for each physical adapter.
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
    fn sample(&self) -> Option<HashMap<u64, f32>> {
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
                let mut buffer = vec![0usize; (size as usize).div_ceil(mem::size_of::<usize>())];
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
                    || count as usize > buffer.len() * mem::size_of::<usize>() / mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>()
                {
                    return None;
                }
                let items = std::slice::from_raw_parts(buffer.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(), count as usize);
                let mut engines = HashMap::<(u64, u32, u32), f64>::new();
                for item in items {
                    if item.szName.is_null() || !matches!(item.FmtValue.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA) {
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
                    if addr < buffer.as_ptr() as usize || addr >= remaining || addr % 2 != 0 {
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
        let mut open = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: luid,
            ..Default::default()
        };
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
        let end = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]).trim().to_owned();
        result.push(Adapter {
            id,
            name: if name.is_empty() { "GPU".into() } else { name },
            handle,
        });
    }
    result.sort_by_key(|a| a.id);
    result
}

fn temperature(handle: u32) -> Option<f32> {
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
    // Windows reports tenths of a degree Celsius. Zero and values outside
    // the plausible sensor range are treated as unavailable.
    (1..=1500)
        .contains(&data.Temperature)
        .then_some(data.Temperature as f32 / 10.0)
}

pub(super) struct Gpus {
    adapters: Vec<Adapter>,
    counter: Option<Counter>,
    ticks: u32,
}

impl Gpus {
    pub(super) fn new() -> Self {
        Self {
            adapters: adapters(),
            counter: Counter::open(ENGINE_PATH),
            ticks: 0,
        }
    }

    pub(super) fn sample(&mut self) -> Vec<GpuReading> {
        // Refresh after topology changes or driver recovery without rebuilding
        // the counter query on every sample.
        if self.ticks != 0 && self.ticks % 15 == 0 {
            self.adapters = adapters();
            if self.counter.is_none() {
                self.counter = Counter::open(ENGINE_PATH);
            }
        }
        self.ticks = self.ticks.wrapping_add(1);
        let usage = self.counter.as_ref().and_then(Counter::sample);
        self.adapters
            .iter()
            .map(|adapter| GpuReading {
                id: adapter.id,
                name: adapter.name.clone(),
                usage: usage.as_ref().and_then(|u| u.get(&adapter.id).copied()),
                temperature: adapter.handle.and_then(temperature),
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
    #[ignore = "requires a Windows machine with GPU drivers"]
    fn live_diagnostic() {
        let mut gpus = Gpus::new();
        eprintln!("first: {:?}", gpus.sample());
        std::thread::sleep(std::time::Duration::from_secs(2));
        eprintln!("second: {:?}", gpus.sample());
    }
}

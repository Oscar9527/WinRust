//! Optional fallback for temperatures from already-running sensor providers.
//! See cpu_sensor.rs for the independent, bundled reader.
//!
//! Core Temp documents its read-only shared mapping at
//! https://www.alcpu.com/CoreTemp/developers.html . Libre/Open Hardware Monitor
//! expose Sensor instances through WMI when their WMI publishing is available.
//! Windows thermal zones are deliberately excluded because they need not be CPU sensors.

use std::{
    marker::PhantomData,
    rc::Rc,
    time::{Duration, Instant},
};
use windows::{
    Win32::System::{
        Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoSetProxyBlanket,
            CoTaskMemFree, CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
        },
        Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE},
        Variant::{VARIANT, VariantClear, VariantToDouble, VariantToStringAlloc},
        Wmi::{
            IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_CONNECT_USE_MAX_WAIT, WBEM_FLAG_FORWARD_ONLY,
            WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_S_FALSE, WBEM_S_TIMEDOUT, WbemLocator,
        },
    },
    core::{BSTR, HSTRING},
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::Memory::{FILE_MAP_READ, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile},
};

// Prefix of CoreTempSharedDataEx, with the SDK's four-byte alignment.
#[repr(C)]
struct CoreTempPrefix {
    _load: [u32; 256],
    tj_max: [u32; 128],
    cores: u32,
    cpus: u32,
    temperatures: [f32; 256],
    _speeds: [f32; 4],
    _name: [u8; 100],
    fahrenheit: u8,
    delta: u8,
    _tdp_supported: u8,
    _power_supported: u8,
}

fn valid_temperature(value: f32) -> Option<f32> {
    // Reject zero, missing values and implausible sensor data.
    (value.is_finite() && (1.0..=125.0).contains(&value)).then_some(value)
}

fn core_temp_value(data: &CoreTempPrefix) -> Option<f32> {
    if data.fahrenheit > 1 || data.delta > 1 || data.cores == 0 || data.cpus == 0 || data.cpus > 128 || data.cores > 256
    {
        return None;
    }
    let count = data.cores.checked_mul(data.cpus)? as usize;
    if count > data.temperatures.len() {
        return None;
    }
    (0..count)
        .filter_map(|i| {
            let raw = data.temperatures[i];
            let celsius = if data.delta != 0 {
                let tj = data.tj_max[i / data.cores as usize];
                if !(50..=125).contains(&tj) || !raw.is_finite() || raw < 0.0 {
                    return None;
                }
                // Delta to TjMax is a temperature difference, so Fahrenheit
                // differences require scaling without subtracting 32.
                tj as f32 - if data.fahrenheit != 0 { raw * 5.0 / 9.0 } else { raw }
            } else if data.fahrenheit != 0 {
                (raw - 32.0) * 5.0 / 9.0
            } else {
                raw
            };
            valid_temperature(celsius)
        })
        .reduce(f32::max)
}

fn read_core_temp() -> Option<f32> {
    let name: Vec<u16> = "CoreTempMappingObjectEx\0".encode_utf16().collect();
    unsafe {
        let handle = OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr());
        if handle.is_null() {
            return None;
        }
        let view = MapViewOfFile(handle, FILE_MAP_READ, 0, 0, size_of::<CoreTempPrefix>());
        let result = if view.Value.is_null() {
            None
        } else {
            // Copy while mapped. The producer may update concurrently.
            let data = std::ptr::read_unaligned(view.Value.cast::<CoreTempPrefix>());
            let _ = UnmapViewOfFile(view);
            core_temp_value(&data)
        };
        let _ = CloseHandle(handle);
        result
    }
}

// Rank only recognized CPU temperature names. The identifier also has to
// identify a CPU temperature sensor, excluding GPU and motherboard readings.
fn sensor_rank(identifier: &str, name: &str) -> Option<u8> {
    let parts: Vec<_> = identifier.split('/').collect();
    if parts.len() != 5
        || !parts[0].is_empty()
        || !matches!(parts[1].to_ascii_lowercase().as_str(), "intelcpu" | "amdcpu")
        || parts[2].parse::<u32>().is_err()
        || !parts[3].eq_ignore_ascii_case("temperature")
        || parts[4].parse::<u32>().is_err()
    {
        return None;
    }
    let name = name.trim().to_ascii_lowercase();
    match name.as_str() {
        "cpu package" | "core (tdie)" | "cpu (tdie)" | "core (tctl/tdie)" | "cpu (tctl/tdie)" => Some(3),
        "core (tctl)" | "cpu (tctl)" => Some(2),
        "cpu cores" | "cpu core" | "core max" | "core average" | "ccds max (tdie)" => Some(1),
        _ if name.starts_with("ccd") => {
            let index = name.strip_prefix("ccd")?.strip_suffix(" (tdie)")?;
            index.parse::<u32>().ok().filter(|i| *i > 0).map(|_| 1)
        }
        _ => {
            let number = name
                .strip_prefix("cpu core #")
                .or_else(|| name.strip_prefix("core #"))
                .or_else(|| name.strip_prefix("p-core #"))
                .or_else(|| name.strip_prefix("e-core #"))
                .or_else(|| name.strip_prefix("cpu core "))
                .or_else(|| name.strip_prefix("core "))?;
            number.parse::<u32>().ok().map(|_| 0)
        }
    }
}

struct ComApartment;
impl ComApartment {
    fn new() -> Option<Self> {
        // S_FALSE is successful too and must be balanced with CoUninitialize.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        }
        Some(Self)
    }
}
impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

unsafe fn property(object: &IWbemClassObject, name: &str) -> Option<VARIANT> {
    let mut value = VARIANT::default();
    unsafe {
        object.Get(&HSTRING::from(name), 0, &mut value, None, None).ok()?;
    }
    Some(value)
}

unsafe fn string_property(object: &IWbemClassObject, name: &str) -> Option<String> {
    let mut value = unsafe { property(object, name)? };
    let result = unsafe {
        VariantToStringAlloc(&value).ok().map(|p| {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0.cast()));
            s
        })
    };
    unsafe {
        let _ = VariantClear(&mut value);
    }
    result
}

unsafe fn number_property(object: &IWbemClassObject, name: &str) -> Option<f32> {
    let mut value = unsafe { property(object, name)? };
    let result = unsafe { VariantToDouble(&value).ok().map(|n| n as f32) };
    unsafe {
        let _ = VariantClear(&mut value);
    }
    result.and_then(valid_temperature)
}

fn connect(namespace: &str) -> Option<IWbemServices> {
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).ok()?;
        let service = locator
            .ConnectServer(
                &BSTR::from(namespace),
                &BSTR::new(),
                &BSTR::new(),
                &BSTR::new(),
                WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
                &BSTR::new(),
                None,
            )
            .ok()?;
        CoSetProxyBlanket(
            &service,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
        .ok()?;
        Some(service)
    }
}

#[derive(Debug, PartialEq)]
enum NextResult {
    Item,
    Retry,
    Done,
}

fn next_result(status: i32, returned: u32) -> NextResult {
    if status < 0 {
        NextResult::Done
    } else if returned != 0 {
        NextResult::Item
    } else if status == WBEM_S_TIMEDOUT.0 {
        NextResult::Retry
    } else {
        NextResult::Done
    }
}

fn query(service: &IWbemServices) -> Option<f32> {
    unsafe {
        let enumerator = service
            .ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT Identifier, Name, Value FROM Sensor WHERE SensorType = 'Temperature'"),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )
            .ok()?;
        let deadline = Instant::now() + Duration::from_millis(750);
        let mut best: Option<(u8, f32)> = None;
        // Bound both time spent waiting for results and total sensor count.
        for _ in 0..128 {
            if Instant::now() >= deadline {
                break;
            }
            let mut objects = [None];
            let mut returned = 0;
            let status = enumerator.Next(150, &mut objects, &mut returned);
            // Next can return a successful timeout with no object while the
            // provider is still producing results. Keep waiting within the
            // deadline instead of treating that as an empty enumeration.
            match next_result(status.0, returned) {
                NextResult::Item => (),
                NextResult::Retry => continue,
                NextResult::Done => break,
            }
            let Some(object) = objects[0].take() else {
                if status.0 == WBEM_S_FALSE.0 {
                    break;
                }
                continue;
            };
            let Some(id) = string_property(&object, "Identifier") else {
                continue;
            };
            let Some(name) = string_property(&object, "Name") else {
                continue;
            };
            let Some(rank) = sensor_rank(&id, &name) else {
                continue;
            };
            let Some(value) = number_property(&object, "Value") else {
                continue;
            };
            if best.is_none_or(|(r, v)| rank > r || (rank == r && value > v)) {
                best = Some((rank, value));
            }
        }
        best.map(|(_, value)| value)
    }
}

struct Provider {
    namespace: &'static str,
    service: Option<IWbemServices>,
    retry_at: Option<Instant>,
}
impl Provider {
    fn sample(&mut self) -> Option<f32> {
        if self.retry_at.is_some_and(|time| Instant::now() < time) {
            return None;
        }
        if self.service.is_none() {
            self.service = connect(self.namespace);
        }
        let value = self.service.as_ref().and_then(query);
        if value.is_none() {
            self.service = None;
            self.retry_at = Some(Instant::now() + Duration::from_secs(30));
        } else {
            self.retry_at = None;
        }
        value
    }
}

/// Construct, sample and drop on the same dedicated worker thread.
pub(super) struct CpuTemperature {
    providers: [Provider; 2],
    // Fields drop in declaration order, releasing COM proxies before the apartment.
    apartment: Option<ComApartment>,
    _thread_bound: PhantomData<Rc<()>>,
}
impl CpuTemperature {
    pub(super) fn new() -> Self {
        Self {
            providers: [r"root\LibreHardwareMonitor", r"root\OpenHardwareMonitor"].map(|namespace| Provider {
                namespace,
                service: None,
                retry_at: None,
            }),
            apartment: None,
            _thread_bound: PhantomData,
        }
    }
    pub(super) fn sample(&mut self) -> Option<f32> {
        if let Some(value) = read_core_temp() {
            return Some(value);
        }
        if self.apartment.is_none() {
            self.apartment = ComApartment::new();
        }
        self.apartment.as_ref()?;
        self.providers.iter_mut().find_map(Provider::sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumeration_retries_timeouts_and_accepts_final_objects() {
        assert_eq!(next_result(WBEM_S_TIMEDOUT.0, 0), NextResult::Retry);
        assert_eq!(next_result(WBEM_S_FALSE.0, 0), NextResult::Done);
        assert_eq!(next_result(WBEM_S_FALSE.0, 1), NextResult::Item);
        assert_eq!(next_result(0, 1), NextResult::Item);
        assert_eq!(next_result(-1, 0), NextResult::Done);
    }

    fn core_temp() -> CoreTempPrefix {
        CoreTempPrefix {
            _load: [0; 256],
            tj_max: [100; 128],
            cores: 2,
            cpus: 2,
            temperatures: [0.0; 256],
            _speeds: [0.0; 4],
            _name: [0; 100],
            fahrenheit: 0,
            delta: 0,
            _tdp_supported: 0,
            _power_supported: 0,
        }
    }

    #[test]
    fn core_temp_handles_units_and_sockets() {
        let mut data = core_temp();
        data.temperatures[..4].copy_from_slice(&[42.0, 55.0, 63.0, 50.0]);
        assert_eq!(core_temp_value(&data), Some(63.0));
        data.fahrenheit = 1;
        data.temperatures[..4].copy_from_slice(&[86.0, 104.0, 122.0, 95.0]);
        assert_eq!(core_temp_value(&data), Some(50.0));
        data.fahrenheit = 0;
        data.delta = 1;
        data.tj_max[1] = 95;
        data.temperatures[..4].copy_from_slice(&[50.0, 40.0, 20.0, 30.0]);
        assert_eq!(core_temp_value(&data), Some(75.0));
    }

    #[test]
    fn rejects_invalid_data() {
        let mut data = core_temp();
        data.temperatures[..4].copy_from_slice(&[f32::NAN, f32::INFINITY, -5.0, 200.0]);
        assert_eq!(core_temp_value(&data), None);
        data.cores = u32::MAX;
        assert_eq!(core_temp_value(&data), None);
        data.cores = 2;
        data.fahrenheit = 2;
        assert_eq!(core_temp_value(&data), None);
    }

    #[test]
    fn cpu_sensor_names_cover_older_amd_chiplets_and_hybrid_intel() {
        let amd = "/amdcpu/0/temperature/0";
        for name in ["CPU Cores", "CCD1 (Tdie)", "CCD16 (Tdie)", "CCDs Max (Tdie)"] {
            assert!(sensor_rank(amd, name).is_some_and(|rank| rank < 3));
        }
        for name in ["CCD0 (Tdie)", "CCD1 (Tdie) Offset", "CCDs Average (Tdie)", "CPU Socket"] {
            assert_eq!(sensor_rank(amd, name), None);
        }
        for name in ["CPU Core", "P-Core #1", "E-Core #3"] {
            assert!(sensor_rank("/intelcpu/0/temperature/1", name).is_some());
        }
    }

    #[test]
    fn only_recognizes_cpu_temperature_sensors() {
        assert_eq!(sensor_rank("/intelcpu/0/temperature/2", "CPU Package"), Some(3));
        assert_eq!(sensor_rank("/amdcpu/0/temperature/0", "Core (Tctl/Tdie)"), Some(3));
        assert_eq!(sensor_rank("/intelcpu/0/temperature/1", "CPU Core #1"), Some(0));
        assert_eq!(sensor_rank("/gpu-nvidia/0/temperature/0", "CPU Package"), None);
        assert_eq!(sensor_rank("/lpc/0/temperature/0", "CPU"), None);
        assert_eq!(sensor_rank("/intelcpu/0/temperature/1", "CPU Core #1 Distance to TjMax"), None);
        assert_eq!(sensor_rank("/intelcpu/0/load/1", "CPU Package"), None);
    }

    #[test]
    #[ignore = "requires an active local sensor provider"]
    fn probe_local_sensor() {
        println!("CPU temperature: {:?}", CpuTemperature::new().sample());
    }
}

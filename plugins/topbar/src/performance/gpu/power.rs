//! Optional NVIDIA telemetry. NVML reports milliwatts, unlike WDDM's
//! percentage-of-limit field. Load only the driver-installed System32 DLL.
pub(super) mod amd;

use std::{collections::HashMap, ffi::c_void, mem, ptr};
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HMODULE},
    System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Address {
    bus: u32,
    device: u32,
    function: u32,
}

impl Address {
    pub(super) fn new(bus: u32, device: u32, function: u32) -> Option<Self> {
        (bus <= 255 && device <= 31 && function <= 7).then_some(Self { bus, device, function })
    }
}

// The current nvmlPciInfo_t layout, used by nvmlDeviceGetPciInfo_v3.
#[repr(C)]
struct PciInfo {
    legacy: [u8; 16],
    domain: u32,
    bus: u32,
    device: u32,
    pci_device_id: u32,
    subsystem_id: u32,
    bus_id: [u8; 32],
}

impl Default for PciInfo {
    fn default() -> Self {
        // All members are integers or byte arrays.
        unsafe { mem::zeroed() }
    }
}

fn pci_address(info: &PciInfo) -> Option<Address> {
    let end = info.bus_id.iter().position(|&b| b == 0)?;
    let id = std::str::from_utf8(&info.bus_id[..end]).ok()?;
    let mut fields = id.split(':');
    let domain = u32::from_str_radix(fields.next()?, 16).ok()?;
    let bus = u32::from_str_radix(fields.next()?, 16).ok()?;
    let (device, function) = fields.next()?.split_once('.')?;
    if fields.next().is_some() || domain != info.domain || bus != info.bus {
        return None;
    }
    let device = u32::from_str_radix(device, 16).ok()?;
    let function = u32::from_str_radix(function, 16).ok()?;
    if device != info.device || info.pci_device_id & 0xffff != 0x10de {
        return None;
    }
    Address::new(bus, device, function)
}

fn watts(status: i32, milliwatts: u32) -> Option<f32> {
    // Reject failed queries and implausible/sentinel values.
    (status == 0 && (1..=5_000_000).contains(&milliwatts)).then_some(milliwatts as f32 / 1000.0)
}

type Device = *mut c_void;
type Init = unsafe extern "C" fn() -> i32;
type Count = unsafe extern "C" fn(*mut u32) -> i32;
type Handle = unsafe extern "C" fn(u32, *mut Device) -> i32;
type Pci = unsafe extern "C" fn(Device, *mut PciInfo) -> i32;
type Power = unsafe extern "C" fn(Device, *mut u32) -> i32;

struct Library(HMODULE);

impl Library {
    fn open(name: &str) -> Option<Self> {
        // Callers use fixed driver DLL names. Restrict resolution to System32.
        if name.contains('\0') {
            return None;
        }
        let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let module = unsafe { LoadLibraryExW(name.as_ptr(), ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if module.is_null() { None } else { Some(Self(module)) }
    }

    // T must be the function pointer type declared by the NVML C API.
    unsafe fn symbol<T: Copy>(&self, name: &'static [u8]) -> Option<T> {
        if mem::size_of::<T>() != mem::size_of::<usize>() {
            return None;
        }
        let address = unsafe { GetProcAddress(self.0, name.as_ptr()) }?;
        Some(unsafe { mem::transmute_copy(&address) })
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            FreeLibrary(self.0);
        }
    }
}

pub(super) struct Nvml {
    _library: Library,
    shutdown: Init,
    power: Power,
    // Opaque handles are used only while the library is initialized.
    devices: HashMap<u64, usize>,
}

impl Nvml {
    pub(super) fn open(adapters: &[(u64, u32, Option<Address>, bool)]) -> Option<Self> {
        let library = Library::open("nvml.dll")?;
        unsafe {
            let init: Init = library.symbol(b"nvmlInit_v2\0")?;
            let shutdown: Init = library.symbol(b"nvmlShutdown\0")?;
            let count: Count = library.symbol(b"nvmlDeviceGetCount_v2\0")?;
            let handle: Handle = library.symbol(b"nvmlDeviceGetHandleByIndex_v2\0")?;
            let pci: Pci = library.symbol(b"nvmlDeviceGetPciInfo_v3\0")?;
            let power: Power = library.symbol(b"nvmlDeviceGetPowerUsage\0")?;
            if init() != 0 {
                return None;
            }
            let mut provider = Self { _library: library, shutdown, power, devices: HashMap::new() };
            let mut n = 0;
            // Enumerate only when every displayed NVIDIA adapter is already on.
            // Require a bijection with the DXGI adapters; indices are never used
            // as identities. NVML and WDDM may have different enumeration order.
            if adapters.is_empty()
                || adapters.iter().any(|a| !a.3)
                || count(&mut n) != 0
                || n as usize != adapters.len()
                || n > 64
            {
                return None;
            }
            let mut matches = HashMap::new();
            for index in 0..n {
                let mut device = ptr::null_mut();
                let mut info = PciInfo::default();
                if handle(index, &mut device) != 0 || device.is_null() || pci(device, &mut info) != 0 {
                    return None;
                }
                let address = pci_address(&info)?;
                let id = match_adapter(adapters, address, info.pci_device_id >> 16)?;
                if matches.insert(id, device as usize).is_some() {
                    return None;
                }
            }
            provider.devices = matches;
            Some(provider)
        }
    }

    pub(super) fn watts(&self, id: u64) -> Option<f32> {
        let device = *self.devices.get(&id)? as Device;
        let mut value = 0;
        let status = unsafe { (self.power)(device, &mut value) };
        watts(status, value)
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            (self.shutdown)();
        }
    }
}

fn match_adapter(adapters: &[(u64, u32, Option<Address>, bool)], address: Address, device: u32) -> Option<u64> {
    let mut matching = adapters.iter().filter(|a| a.2 == Some(address));
    let adapter = matching.next()?;
    // PCI domains are absent from the WDDM address. Refuse ambiguous BDFs.
    (matching.next().is_none() && adapter.1 == device && adapter.3).then_some(adapter.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_by_address_and_device_not_ordinal() {
        let a = Address::new(3, 1, 0).unwrap();
        let b = Address::new(7, 0, 1).unwrap();
        let adapters = [(10, 42, Some(a), true), (20, 43, Some(b), true)];
        assert_eq!(match_adapter(&adapters, b, 43), Some(20));
        assert_eq!(match_adapter(&adapters, b, 42), None);
        assert_eq!(match_adapter(&[(10, 42, Some(a), true), (20, 42, Some(a), true)], a, 42), None);
        assert_eq!(match_adapter(&[(10, 42, Some(a), false)], a, 42), None);
    }

    #[test]
    fn validate_sensor_data() {
        assert_eq!(Address::new(256, 0, 0), None);
        assert_eq!(Address::new(0, 32, 0), None);
        assert_eq!(Address::new(0, 0, 8), None);
        assert_eq!(watts(0, 123_450), Some(123.45));
        assert_eq!(watts(1, 123_450), None);
        assert_eq!(watts(0, 0), None);
        assert_eq!(watts(0, u32::MAX), None);
    }

    #[test]
    fn validate_nvml_pci_identity() {
        let mut info = PciInfo { domain: 0, bus: 3, device: 1, pci_device_id: 0x1234_10de, ..Default::default() };
        let id = b"00000000:03:01.0";
        info.bus_id[..id.len()].copy_from_slice(id);
        assert_eq!(pci_address(&info), Address::new(3, 1, 0));
        info.bus = 4;
        assert_eq!(pci_address(&info), None);
        info.bus = 3;
        info.pci_device_id = 0x1234_8086;
        assert_eq!(pci_address(&info), None);
    }
}

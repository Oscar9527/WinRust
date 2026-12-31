//! Optional AMD ADL2 telemetry. The public SDK documents the Windows
//! AdapterInfo layout, accessibility check and 8-fractional-bit watt value.
//! https://github.com/GPUOpen-LibrariesAndSDKs/display-library/blob/master/include/adl_structures.h
//! https://gpuopen-librariesandsdks.github.io/adl/group__OVERDRIVE6API.html
//! https://gpuopen-librariesandsdks.github.io/adl/group__ADAPTERMAINAPI.html
use super::{Address, Library};
use std::{collections::HashMap, ffi::c_void, mem, ptr};
use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapAlloc};

type Context = *mut c_void;
type Alloc = unsafe extern "system" fn(i32) -> *mut c_void;
type Create = unsafe extern "C" fn(Alloc, i32, *mut Context) -> i32;
type Destroy = unsafe extern "C" fn(Context) -> i32;
type Count = unsafe extern "C" fn(Context, *mut i32) -> i32;
type Info = unsafe extern "C" fn(Context, *mut AdapterInfo, i32) -> i32;
type Accessible = unsafe extern "C" fn(Context, i32, *mut i32) -> i32;
type Power = unsafe extern "C" fn(Context, i32, i32, *mut i32) -> i32;

// ADL SDK's Windows AdapterInfo, including the Windows-only tail.
#[repr(C)]
struct AdapterInfo {
    size: i32,
    index: i32,
    udid: [u8; 256],
    bus: i32,
    device: i32,
    function: i32,
    vendor: i32,
    name: [u8; 256],
    display: [u8; 256],
    present: i32,
    exist: i32,
    driver_path: [u8; 256],
    driver_path_ext: [u8; 256],
    pnp: [u8; 256],
    os_display_index: i32,
}

impl Default for AdapterInfo {
    fn default() -> Self {
        // The SDK structure consists entirely of integers and character arrays.
        unsafe { mem::zeroed() }
    }
}

unsafe extern "system" fn allocate(size: i32) -> *mut c_void {
    if size <= 0 {
        return ptr::null_mut();
    }
    unsafe { HeapAlloc(GetProcessHeap(), 0, size as usize) }
}

fn pnp_device(bytes: &[u8; 256]) -> Option<u32> {
    let end = bytes.iter().position(|&c| c == 0)?;
    let text = std::str::from_utf8(&bytes[..end]).ok()?.to_ascii_uppercase();
    let rest = text.strip_prefix("PCI\\VEN_1002&DEV_")?;
    let (id, _) = rest.split_once('&')?;
    if id.len() != 4 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(id, 16).ok()
}

fn match_adapter(info: &AdapterInfo, adapters: &[(u64, u32, Option<Address>)]) -> Option<u64> {
    if info.present != 1 || info.exist != 1 || info.vendor != 0x1002 || info.index < 0 {
        return None;
    }
    let address = Address::new(
        u32::try_from(info.bus).ok()?,
        u32::try_from(info.device).ok()?,
        u32::try_from(info.function).ok()?,
    )?;
    let device = pnp_device(&info.pnp)?;
    let mut matching = adapters.iter().filter(|a| a.2 == Some(address));
    let adapter = matching.next()?;
    (matching.next().is_none() && adapter.1 == device).then_some(adapter.0)
}

// Reject duplicate physical identities and reused ADL indexes.
fn unique_indexes(candidates: &[(u64, i32)]) -> HashMap<u64, i32> {
    candidates
        .iter()
        .copied()
        .filter(|&(id, index)| {
            candidates.iter().filter(|&&(other_id, _)| other_id == id).count() == 1
                && candidates.iter().filter(|&&(_, other_index)| other_index == index).count() == 1
        })
        .collect()
}

fn watts(status: i32, value: i32) -> Option<f32> {
    // ADL2_Overdrive6_CurrentPower_Get returns watts with 8 fractional bits.
    (status == 0 && (1..=1_280_000).contains(&value)).then_some(value as f32 / 256.0)
}

pub(in crate::performance::gpu) struct Amd {
    _library: Library,
    context: Context,
    destroy: Destroy,
    accessible: Accessible,
    power: Power,
    indexes: HashMap<u64, i32>,
}

impl Amd {
    pub(in crate::performance::gpu) fn open(adapters: &[(u64, u32, Option<Address>)]) -> Option<Self> {
        if adapters.is_empty() {
            return None;
        }
        let library = Library::open("atiadlxx.dll")?;
        unsafe {
            let create: Create = library.symbol(b"ADL2_Main_Control_Create\0")?;
            let destroy: Destroy = library.symbol(b"ADL2_Main_Control_Destroy\0")?;
            let count: Count = library.symbol(b"ADL2_Adapter_NumberOfAdapters_Get\0")?;
            let info: Info = library.symbol(b"ADL2_Adapter_AdapterInfo_Get\0")?;
            let accessible: Accessible = library.symbol(b"ADL2_Adapter_Accessibility_Get\0")?;
            let power: Power = library.symbol(b"ADL2_Overdrive6_CurrentPower_Get\0")?;
            let mut context = ptr::null_mut();
            if create(allocate, 1, &mut context) != 0 || context.is_null() {
                return None;
            }
            let mut provider = Self { _library: library, context, destroy, accessible, power, indexes: HashMap::new() };
            let mut n = 0;
            if count(context, &mut n) != 0 || !(1..=250).contains(&n) {
                return None;
            }
            let mut infos: Vec<_> = (0..n)
                .map(|_| AdapterInfo { size: mem::size_of::<AdapterInfo>() as i32, ..Default::default() })
                .collect();
            let bytes = (infos.len() * mem::size_of::<AdapterInfo>()) as i32;
            if info(context, infos.as_mut_ptr(), bytes) != 0 {
                return None;
            }
            let candidates: Vec<_> =
                infos.iter().filter_map(|entry| match_adapter(entry, adapters).map(|id| (id, entry.index))).collect();
            provider.indexes = unique_indexes(&candidates);
            Some(provider)
        }
    }

    pub(in crate::performance::gpu) fn watts(&self, id: u64) -> Option<f32> {
        let index = *self.indexes.get(&id)?;
        let mut accessible = 0;
        let mut value = 0;
        unsafe {
            if (self.accessible)(self.context, index, &mut accessible) != 0 || accessible != 1 {
                return None;
            }
            // ODN_GPU_TOTAL_POWER = 0. Other types are partial power.
            let status = (self.power)(self.context, index, 0, &mut value);
            watts(status, value)
        }
    }
}

impl Drop for Amd {
    fn drop(&mut self) {
        unsafe {
            (self.destroy)(self.context);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> AdapterInfo {
        let mut info = AdapterInfo {
            index: 4,
            bus: 3,
            device: 0,
            function: 1,
            vendor: 0x1002,
            present: 1,
            exist: 1,
            ..Default::default()
        };
        let pnp = b"PCI\\VEN_1002&DEV_73DF&SUBSYS_00000000";
        info.pnp[..pnp.len()].copy_from_slice(pnp);
        info
    }

    #[test]
    fn matches_only_present_unambiguous_pci_identity() {
        let address = Address::new(3, 0, 1);
        let adapters = [(42, 0x73df, address)];
        let mut entry = info();
        assert_eq!(match_adapter(&entry, &adapters), Some(42));
        assert_eq!(match_adapter(&entry, &[(42, 0x1234, address)]), None);
        assert_eq!(match_adapter(&entry, &[(42, 0x73df, address), (43, 0x73df, address)]), None);
        entry.present = 0;
        assert_eq!(match_adapter(&entry, &adapters), None);
        entry.present = 1;
        entry.function = -1;
        assert_eq!(match_adapter(&entry, &adapters), None);
    }

    #[test]
    fn rejects_invalid_pnp_and_power() {
        assert_eq!(pnp_device(&[b'X'; 256]), None);
        let mut entry = info();
        entry.pnp[18] = b'Z';
        assert_eq!(pnp_device(&entry.pnp), None);
        assert_eq!(watts(0, 125 * 256 + 128), Some(125.5));
        assert_eq!(watts(-8, 125 * 256), None);
        assert_eq!(watts(0, -1), None);
        assert_eq!(watts(0, 0), None);
        assert_eq!(watts(0, i32::MAX), None);
    }

    #[test]
    fn rejects_duplicate_adl_indexes_and_identities() {
        let indexes = unique_indexes(&[(1, 4), (1, 5), (2, 6), (3, 6), (4, 7)]);
        assert_eq!(indexes.len(), 1);
        assert_eq!(indexes.get(&4), Some(&7));
    }

    #[test]
    fn windows_adapter_info_layout() {
        assert_eq!(mem::size_of::<AdapterInfo>(), 1572);
        assert_eq!(mem::offset_of!(AdapterInfo, pnp), 1312);
    }
}

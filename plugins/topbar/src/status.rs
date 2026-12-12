//! topbar: status (split out of main.rs; shares its items through `super::*`).
use super::*;
use std::collections::HashMap;
use windows::Win32::System::Com::CoTaskMemFree;

thread_local! {
    static AUDIO_ENUM: RefCell<Option<IMMDeviceEnumerator>> = const { RefCell::new(None) };
    static EP_CACHE: RefCell<HashMap<String, IAudioEndpointVolume>> = RefCell::new(HashMap::new());
}

unsafe fn clear_audio_cache() {
    AUDIO_ENUM.set(None);
    EP_CACHE.with_borrow_mut(|m| m.clear());
}

unsafe fn get_enumerator(reset: bool) -> Option<IMMDeviceEnumerator> {
    AUDIO_ENUM.with_borrow_mut(|slot| {
        if reset {
            *slot = None;
        }
        if slot.is_none() {
            *slot = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok();
        }
        slot.clone()
    })
}

unsafe fn device_id(dev: &IMMDevice) -> String {
    let Ok(id) = dev.GetId() else {
        return String::new();
    };
    let s = id.to_string().unwrap_or_default();
    CoTaskMemFree(Some(id.0 as *const _));
    s
}

unsafe fn endpoint_for_role(role: ERole) -> Option<(String, IAudioEndpointVolume)> {
    for reset in [false, true] {
        let Some(en) = get_enumerator(reset) else { continue };
        let Ok(dev) = en.GetDefaultAudioEndpoint(eRender, role) else {
            clear_audio_cache();
            continue;
        };
        let id = device_id(&dev);
        if !id.is_empty()
            && let Some(cached) = EP_CACHE.with_borrow(|m| m.get(&id).cloned())
        {
            return Some((id, cached));
        }
        if let Ok(ep) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
            if !id.is_empty() {
                EP_CACHE.with_borrow_mut(|m| {
                    if m.len() >= 16 {
                        m.clear();
                    }
                    m.insert(id.clone(), ep.clone());
                });
            }
            return Some((id, ep));
        }
        clear_audio_cache();
    }
    None
}

unsafe fn primary_endpoint() -> Option<(String, IAudioEndpointVolume)> {
    endpoint_for_role(eMultimedia).or_else(|| endpoint_for_role(eConsole))
}

unsafe fn control_endpoints() -> Vec<IAudioEndpointVolume> {
    let mut eps = Vec::with_capacity(2);
    let mut first_id = String::new();
    if let Some((id, ep)) = endpoint_for_role(eMultimedia) {
        first_id = id;
        eps.push(ep);
    }
    if let Some((id, ep)) = endpoint_for_role(eConsole)
        && (eps.is_empty() || id.is_empty() || !id.eq_ignore_ascii_case(&first_id))
    {
        eps.push(ep);
    }
    eps
}

unsafe fn read_live_endpoint() -> Option<(i32, bool)> {
    for reset in [false, true] {
        if reset {
            clear_audio_cache();
        }
        let Some((_, ep)) = primary_endpoint() else { continue };
        if let (Ok(scalar), Ok(muted)) = (ep.GetMasterVolumeLevelScalar(), ep.GetMute()) {
            return Some(((scalar * 100.0).round() as i32, muted.as_bool()));
        }
    }
    None
}

unsafe fn invalidate_volume_ui() {
    let bar = BAR.load(Relaxed) as HWND;
    if !bar.is_null() {
        InvalidateRect(bar, null(), 0);
        second::invalidate();
    }
    fly::invalidate_quick();
}

unsafe fn apply_volume_all(scalar: Option<f32>, mute: bool) -> bool {
    for attempt in 0..2 {
        if attempt > 0 {
            clear_audio_cache();
        }
        let eps = control_endpoints();
        if eps.is_empty() {
            continue;
        }
        let mut any_ok = false;
        let mut any_err = false;
        for ep in eps {
            let mut ok = true;
            if let Some(s) = scalar {
                if ep.SetMasterVolumeLevelScalar(s.clamp(0.0, 1.0), null()).is_err() {
                    ok = false;
                }
            }
            if ep.SetMute(mute, null()).is_err() {
                ok = false;
            }
            if ok {
                any_ok = true;
            } else {
                any_err = true;
            }
        }
        if any_ok && !any_err {
            return true;
        }
    }
    false
}

pub(crate) unsafe fn read_volume() {
    VOL.set(read_live_endpoint().unwrap_or((-1, false)));
}

pub(crate) unsafe fn set_volume(v: i32) {
    let clamped = v.clamp(0, 100);
    let _ = apply_volume_all(Some(clamped as f32 / 100.0), clamped <= 0);
    read_volume();
    invalidate_volume_ui();
}

pub(crate) unsafe fn add_volume(delta: i32) {
    let cur = read_live_endpoint().map_or_else(|| VOL.get().0.max(0), |(v, _)| v);
    let next = (cur + delta).clamp(0, 100);
    let _ = apply_volume_all(Some(next as f32 / 100.0), next == 0);
    read_volume();
    invalidate_volume_ui();
}

pub(crate) unsafe fn toggle_mute() {
    let cur_mute = read_live_endpoint().map_or_else(|| VOL.get().1, |(_, m)| m);
    let _ = apply_volume_all(None, !cur_mute);
    read_volume();
    invalidate_volume_ui();
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AudioOut {
    pub id: String,
    pub name: String,
    pub default: bool,
}

/// Simplifies Windows device friendly names such as `"扬声器 (Realtek(R) Audio)"` -> `"扬声器"`.
pub(crate) fn short_audio_name(full: &str) -> String {
    let s = full.trim();
    if let Some(pos) = s.rfind(" (")
        && s.ends_with(')')
    {
        let head = s[..pos].trim();
        if !head.is_empty() {
            return head.to_string();
        }
    }
    s.to_string()
}

unsafe fn device_friendly_name(dev: &IMMDevice) -> String {
    use windows::{
        Win32::{
            Foundation::PROPERTYKEY,
            System::Com::{STGM_READ, StructuredStorage::PropVariantToStringAlloc},
        },
        core::GUID,
    };
    (|| -> Option<String> {
        let ps = dev.OpenPropertyStore(STGM_READ).ok()?;
        let key = PROPERTYKEY { fmtid: GUID::from_u128(0xA45C254E_DF1C_4EFD_8020_67D146A850E0), pid: 14 }; // PKEY_Device_FriendlyName
        let v = ps.GetValue(&key).ok()?;
        let p = PropVariantToStringAlloc(&v).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    })()
    .unwrap_or_default()
}

/// Lists active audio render (output) endpoints; the current default endpoint is first.
pub(crate) unsafe fn list_audio_outputs() -> Vec<AudioOut> {
    use windows::Win32::Media::Audio::DEVICE_STATE_ACTIVE;
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let Some(en) = get_enumerator(false).or_else(|| get_enumerator(true)) else {
        return Vec::new();
    };
    let def_id = en
        .GetDefaultAudioEndpoint(eRender, eMultimedia)
        .or_else(|_| en.GetDefaultAudioEndpoint(eRender, eConsole))
        .map(|d| device_id(&d))
        .unwrap_or_default();
    let Ok(col) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
        return Vec::new();
    };
    let count = col.GetCount().unwrap_or(0);
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let Ok(dev) = col.Item(i) else { continue };
        let id = device_id(&dev);
        if id.is_empty() {
            continue;
        }
        let name = device_friendly_name(&dev);
        let default = !def_id.is_empty() && id.eq_ignore_ascii_case(&def_id);
        out.push(AudioOut {
            id,
            name: if name.is_empty() { t!("音频输出", "Audio output", ja: "オーディオ出力", pt: "Saída de áudio", zh: "音频输出").into() } else { name },
            default,
        });
    }
    out.sort_by(|a, b| b.default.cmp(&a.default).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

/// Switches the system default audio output device for Console, Multimedia, and Communications roles.
pub(crate) unsafe fn set_default_audio_output(id: &str) -> bool {
    use std::ffi::c_void;
    use windows::Win32::Media::Audio::eCommunications;
    use windows::core::{GUID, HRESULT, IUnknown};
    if id.trim().is_empty() {
        return false;
    }
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870AF99C_171D_4F9E_AF0D_E63DF40C2BC9);
    const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xF8679F50_850A_41CF_9C72_430F290290C8);
    const IID_POLICY_CONFIG_VISTA: GUID = GUID::from_u128(0x568B9108_44BF_40B4_9006_86AFE5B5A620);

    let Ok(unk) = CoCreateInstance::<_, IUnknown>(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL) else {
        return false;
    };
    let mut raw: *mut c_void = null_mut();
    for iid in [&IID_POLICY_CONFIG, &IID_POLICY_CONFIG_VISTA] {
        if unk.query(iid, &mut raw).is_ok() && !raw.is_null() {
            break;
        }
        raw = null_mut();
    }
    if raw.is_null() {
        return false;
    }
    type SetDefFn = unsafe extern "system" fn(*mut c_void, *const u16, ERole) -> HRESULT;
    type RelFn = unsafe extern "system" fn(*mut c_void) -> u32;
    let vtbl = *(raw as *const *const usize);
    let set_def: SetDefFn = std::mem::transmute(*vtbl.add(13));
    let release: RelFn = std::mem::transmute(*vtbl.add(2));
    let wid = wide(id);
    let mut ok = true;
    for role in [eConsole, eMultimedia, eCommunications] {
        if set_def(raw, wid.as_ptr(), role).is_err() {
            ok = false;
        }
    }
    let _ = release(raw);
    if ok {
        clear_audio_cache();
        read_volume();
        invalidate_volume_ui();
    }
    ok
}

thread_local! {
    static WLAN: Cell<usize> = const { Cell::new(0) }; // WLAN client handle, opened once (opening it talks to wlansvc every time)
}

pub(crate) unsafe fn read_wifi() {
    let mut h: HANDLE = WLAN.get() as HANDLE;
    let mut q = -1;
    if h.is_null() {
        let mut ver = 0u32;
        if WlanOpenHandle(2, null(), &mut ver, &mut h) != 0 {
            h = null_mut();
        }
        WLAN.set(h as usize);
    }
    if !h.is_null() {
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
        if WlanEnumInterfaces(h, null(), &mut list) != 0 {
            WlanCloseHandle(h, null()); // stale handle (service restarted): reopen next time
            WLAN.set(0);
        } else {
            let l = &*list;
            for i in 0..l.dwNumberOfItems as usize {
                let ifc = &*l.InterfaceInfo.as_ptr().add(i);
                let (mut size, mut data) = (0u32, null_mut());
                if ifc.isState != wlan_interface_state_connected {
                    continue;
                }
                if WlanQueryInterface(h, &ifc.InterfaceGuid, wlan_intf_opcode_current_connection, null(), &mut size, &mut data, null_mut()) == 0 {
                    q = (*(data as *const WLAN_CONNECTION_ATTRIBUTES)).wlanAssociationAttributes.wlanSignalQuality as i32;
                    WlanFreeMemory(data);
                } else {
                    // the details need the location permission (Windows 11 24H2): still Wi-Fi, never "cable" (#174)
                    q = q.max(100);
                }
            }
            WlanFreeMemory(list as *const _);
        }
    }
    WIFI.set(q);
    // Windows' own verdict (the same one its tray icon shows): a connection without internet is not "online"
    use windows_sys::Win32::{Foundation::FARPROC, Networking::WinSock::{NL_NETWORK_CONNECTIVITY_HINT, NetworkConnectivityLevelHintConstrainedInternetAccess, NetworkConnectivityLevelHintInternetAccess}};
    type Hint = unsafe extern "system" fn(*mut NL_NETWORK_CONNECTIVITY_HINT) -> u32;
    // looked up at run time: before Windows 10 2004 a static import stops the whole bar from loading (#318)
    static HINT: std::sync::OnceLock<FARPROC> = std::sync::OnceLock::new();
    let get = *HINT.get_or_init(|| GetProcAddress(LoadLibraryW(wide("iphlpapi.dll").as_ptr()), c"GetNetworkConnectivityHint".as_ptr().cast()));
    let mut hint: NL_NETWORK_CONNECTIVITY_HINT = zeroed();
    // a failed call (old Windows) counts as online: never show "no internet" on a guess
    INET.set(get.is_none_or(|f| std::mem::transmute::<_, Hint>(f)(&mut hint) != 0) || {
        let lvl = hint.ConnectivityLevel;
        lvl == NetworkConnectivityLevelHintInternetAccess || lvl == NetworkConnectivityLevelHintConstrainedInternetAccess
    });
}

/// What the network icon shows.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Link {
    Wifi(i32),      // on wifi with internet, signal 0..100
    NoInternet(i32), // on wifi, but no way out
    Cable,          // internet over ethernet
    Offline,        // no connection at all
}

pub(crate) fn net() -> Link {
    match (WIFI.get(), INET.get()) {
        (q, true) if q >= 0 => Link::Wifi(q),
        (q, false) if q >= 0 => Link::NoInternet(q),
        (_, true) => Link::Cable,
        _ => Link::Offline,
    }
}

/// Wi-Fi arcs lit for a signal of `q` percent: 1..3.
pub(crate) fn arcs_lit(q: i32) -> i32 {
    if q >= 67 { 3 } else if q >= 34 { 2 } else { 1 }
}

/// The Wi-Fi symbol drawn with anti-aliased arcs: `lit` of the 3 arcs in `on`, the rest in `off`, centered on (cx, cy),
/// `s` px tall. `mark`: 0 none, 1 a cross (not connected), 2 an exclamation mark (connected, no internet).
pub(crate) unsafe fn wifi_glyph(dc: HDC, cx: i32, cy: i32, s: i32, lit: i32, on: u32, off: u32, mark: u8) {
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let argb = |c: u32| 0xFF00_0000 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255);
    let pen = |c: u32, w: f32| {
        let mut p: *mut GpPen = null_mut();
        GdipCreatePen1(argb(c), w, UnitPixel, &mut p);
        GdipSetPenStartCap(p, LineCapRound);
        GdipSetPenEndCap(p, LineCapRound);
        p
    };
    let (sf, w) = (s as f32, (s as f32 * 0.12).max(1.6));
    let (bx, by) = (cx as f32, cy as f32 + sf * 0.36); // the point the arcs radiate from
    for i in 0..3 {
        let r = sf * (0.30 + 0.25 * i as f32);
        let p = pen(if i < lit { on } else { off }, w);
        GdipDrawArc(g, p, bx - r, by - r, 2.0 * r, 2.0 * r, 225.0, 90.0);
        GdipDeletePen(p);
    }
    let mut br: *mut GpSolidFill = null_mut();
    GdipCreateSolidFill(argb(if lit > 0 { on } else { off }), &mut br);
    GdipFillEllipse(g, br as *mut GpBrush, bx - w * 0.9, by - w * 0.9, w * 1.8, w * 1.8);
    GdipDeleteBrush(br as *mut GpBrush);
    // the mark sits at the lower right, on a cut-out of the background so it stays readable over the arcs
    let (mx, my, mr) = (bx + sf * 0.42, by - sf * 0.08, sf * 0.26);
    if mark > 0 {
        let mut bg: *mut GpSolidFill = null_mut();
        GdipCreateSolidFill(argb(pal().bg), &mut bg);
        GdipFillEllipse(g, bg as *mut GpBrush, mx - mr, my - mr, 2.0 * mr, 2.0 * mr);
        GdipDeleteBrush(bg as *mut GpBrush);
        let c = if mark == 1 { on } else { WARN };
        let p = pen(c, (w * 0.8).max(1.4));
        let d = mr * 0.5;
        if mark == 1 {
            GdipDrawLine(g, p, mx - d, my - d, mx + d, my + d);
            GdipDrawLine(g, p, mx + d, my - d, mx - d, my + d);
        } else {
            GdipDrawLine(g, p, mx, my - d * 1.2, mx, my + d * 0.2);
            GdipDrawLine(g, p, mx, my + d * 0.95, mx, my + d * 1.0);
        }
        GdipDeletePen(p);
    }
    GdipDeleteGraphics(g);
}

/// Hover key of the tray chevron's turn.
pub(crate) const TF_KEY: i32 = -13;

/// A chevron of half-width `s` around (cx, cy), drawn with round line ends; `deg` 0 points up, 180 down.
pub(crate) unsafe fn chevron(dc: HDC, cx: i32, cy: i32, s: i32, deg: f32, c: u32) {
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let mut p: *mut GpPen = null_mut();
    GdipCreatePen1(0xFF00_0000 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255), (s as f32 * 0.32).max(1.4), UnitPixel, &mut p);
    GdipSetPenStartCap(p, LineCapRound);
    GdipSetPenEndCap(p, LineCapRound);
    let (sn, cs) = deg.to_radians().sin_cos();
    let pt = |x: f32, y: f32| (cx as f32 + x * cs - y * sn, cy as f32 + x * sn + y * cs);
    let (sf, h) = (s as f32, s as f32 * 0.5);
    let (a, b, d) = (pt(-sf, h), pt(0.0, -h), pt(sf, h));
    GdipDrawLine(g, p, a.0, a.1, b.0, b.1);
    GdipDrawLine(g, p, b.0, b.1, d.0, d.1);
    GdipDeletePen(p);
    GdipDeleteGraphics(g);
}

/// The network icon of the bar and the panels, for the current state.
pub(crate) unsafe fn net_icon(dc: HDC, cx: i32, cy: i32, s: i32, f_glyph: HFONT) {
    let on = crate::bar_ink();
    let off = if (crate::clear() || (crate::glass() && crate::glass_dark_bg())) && crate::pargb_dc() {
        crate::rgb(180, 190, 204)
    } else {
        mix(pal().dim, pal().bg, 0.45)
    };
    match net() {
        Link::Wifi(q) => wifi_glyph(dc, cx, cy, s, arcs_lit(q), on, off, 0),
        Link::NoInternet(q) => wifi_glyph(dc, cx, cy, s, arcs_lit(q), mix(on, pal().bg, 0.3), off, 2),
        Link::Offline => wifi_glyph(dc, cx, cy, s, 0, on, mix(pal().dim, pal().bg, 0.2), 1),
        Link::Cable => {
            let prev_f = SelectObject(dc, f_glyph);
            text(dc, "\u{E839}", RECT { left: cx - s, top: cy - s, right: cx + s, bottom: cy + s }, on, DT_CENTER);
            SelectObject(dc, prev_f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{list_audio_outputs, short_audio_name};

    #[test]
    fn short_audio_name_strips_adapter_suffix() {
        assert_eq!(short_audio_name("扬声器 (Realtek(R) Audio)"), "扬声器");
        assert_eq!(short_audio_name("WH-1000XM5 Stereo"), "WH-1000XM5 Stereo");
        assert_eq!(short_audio_name("ROG PG27AQDM (NVIDIA High Definition Audio)"), "ROG PG27AQDM");
    }

    #[test]
    fn lists_live_audio_outputs_safely() {
        let list = unsafe { list_audio_outputs() };
        for d in &list {
            assert!(!d.id.is_empty());
            assert!(!d.name.is_empty());
        }
    }
}

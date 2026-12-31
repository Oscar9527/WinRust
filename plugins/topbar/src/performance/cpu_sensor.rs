//! The CPU reader starts on the visible primary Dock after the first
//! fallback probe. Only the reader requests elevation. A failed or declined
//! request requires an explicit retry, including after hide/show cycles.
use std::{
    cell::RefCell,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr,
    sync::{
        atomic::{AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoCreateGuid, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, ERROR_CANCELLED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
    Storage::FileSystem::FILE_SHARE_READ,
    System::{
        Memory::{
            CreateFileMappingW, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE,
            UnmapViewOfFile,
        },
        SystemInformation::GetTickCount,
        Threading::{CreateEventW, GetExitCodeProcess, INFINITE, SetEvent, WaitForSingleObject},
    },
    UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
};

use crate::wide;

const HELPER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/cpu-sensor.bin"));

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(crate) enum Status {
    #[default]
    Off,
    Starting,
    Active,
    Cancelled,
    NoSensor,
    DriverFailed(u16),
    Failed,
}

pub(crate) fn bundled() -> bool {
    !HELPER.is_empty()
}

// Local to one logon session. The helper accepts only sample/stop. See
// tools/cpu-sensor/CpuSensor.cs for the other end of this 24-byte layout.
struct Channel {
    _mapping: OwnedHandle,
    event: OwnedHandle,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

fn unique_handle(raw: HANDLE) -> io::Result<OwnedHandle> {
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let error = unsafe { GetLastError() };
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    if error == ERROR_ALREADY_EXISTS {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(handle)
}

impl Channel {
    fn new(id: &str) -> io::Result<Self> {
        let name = format!(r"Local\WinRust.Cpu.v1.{}.{id}", std::process::id());
        unsafe {
            let mapping = unique_handle(CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                ptr::null(),
                PAGE_READWRITE,
                0,
                24,
                wide(&name).as_ptr(),
            ))?;
            let event = unique_handle(CreateEventW(ptr::null(), 0, 0, wide(&format!("{name}.tick")).as_ptr()))?;
            let view = MapViewOfFile(mapping.as_raw_handle(), FILE_MAP_WRITE, 0, 0, 24);
            if view.Value.is_null() {
                return Err(io::Error::last_os_error());
            }
            let channel = Self { _mapping: mapping, event, view };
            channel.enabled().store(1, Ordering::Release);
            channel.request();
            Ok(channel)
        }
    }

    fn enabled(&self) -> &AtomicU32 {
        // The mapped page is zero-filled, page-aligned and kept mapped for
        // the lifetime of this UI-thread-only channel.
        unsafe { &*self.view.Value.cast::<AtomicU32>() }
    }
    fn request(&self) {
        unsafe {
            SetEvent(self.event.as_raw_handle());
        }
    }
    fn sample(&self) -> u64 {
        unsafe { (*self.view.Value.byte_add(8).cast::<AtomicU64>()).load(Ordering::Acquire) }
    }
    fn power_sample(&self) -> u64 {
        unsafe { (*self.view.Value.byte_add(16).cast::<AtomicU64>()).load(Ordering::Acquire) }
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.enabled().store(0, Ordering::Release);
        self.request();
        unsafe {
            UnmapViewOfFile(self.view);
        }
    }
}

fn decode(sample: u64, now: u32) -> Option<f32> {
    decode_range(sample, now, 100..=12500)
}

fn decode_range(sample: u64, now: u32, range: std::ops::RangeInclusive<u32>) -> Option<f32> {
    let timestamp = (sample >> 32) as u32;
    let value = sample as u32;
    (now.wrapping_sub(timestamp) < super::max_age().as_millis() as u32 && range.contains(&value))
        .then_some(value as f32 / 100.0)
}

fn decode_power(sample: u64, now: u32) -> Option<f32> {
    decode_range(sample, now, 1..=200000)
}

struct Reader {
    channel: Channel,
    finished: Receiver<Status>,
    started: Instant,
}

#[derive(Default)]
struct State {
    reader: Option<Reader>,
    status: Status,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

impl State {
    fn begin(&mut self, automatic: bool, launch: impl FnOnce() -> io::Result<Reader>) {
        if self.reader.is_some() || (automatic && self.status != Status::Off) {
            return;
        }
        match launch() {
            Ok(reader) => {
                self.reader = Some(reader);
                self.status = Status::Starting;
            }
            Err(_) => self.status = Status::Failed,
        }
    }

    fn update(&mut self) -> (Option<f32>, Option<f32>) {
        let Some(reader) = self.reader.as_ref() else { return (None, None) };
        match reader.finished.try_recv() {
            Err(mpsc::TryRecvError::Empty) => (),
            result => {
                self.status = result.unwrap_or(Status::Failed);
                self.reader = None;
                return (None, None);
            }
        }
        let sample = reader.channel.sample();
        let power_sample = reader.channel.power_sample();
        let now = unsafe { GetTickCount() };
        let value = decode(sample, now);
        let power = decode_power(power_sample, now);
        self.status = if value.is_some() || power.is_some() {
            Status::Active
        } else if sample == 0 && power_sample == 0 && reader.started.elapsed() < Duration::from_secs(30) {
            Status::Starting
        } else {
            Status::NoSensor
        };
        (value, power)
    }
}

pub(crate) fn reading() -> Option<f32> {
    STATE.with_borrow_mut(|state| state.update().0)
}

pub(crate) fn power_watts() -> Option<f32> {
    STATE.with_borrow_mut(|state| state.update().1)
}

pub(crate) fn status() -> Status {
    STATE.with_borrow_mut(|state| {
        state.update();
        state.status
    })
}

pub(crate) fn running() -> bool {
    STATE.with_borrow(|state| state.reader.is_some())
}

pub(crate) fn poll() {
    STATE.with_borrow_mut(|state| {
        state.update();
        if let Some(reader) = &state.reader {
            reader.channel.request();
        }
    });
}

pub(crate) fn stop() {
    STATE.set(State::default());
}

// Give the worker a short opportunity to remove the temporary executable
// after the window and native taskbar have already been restored.
pub(crate) fn on_exit() {
    if let Some(Reader { channel, finished, .. }) = STATE.take().reader {
        drop(channel);
        let _ = finished.recv_timeout(Duration::from_millis(1200));
    }
}

pub(crate) fn request_start(automatic: bool) {
    // Never display a UAC prompt from a test binary, including UI tests.
    if bundled() && !cfg!(test) {
        STATE.with_borrow_mut(|state| state.begin(automatic, start));
    }
}

fn exit_status(code: u32) -> Status {
    match code {
        2 => Status::Cancelled,
        3 => Status::NoSensor,
        value if value >> 16 == 0x4350 => Status::DriverFailed(value as u16),
        _ => Status::Failed,
    }
}

fn start() -> io::Result<Reader> {
    let id = session_id()?;
    let channel = Channel::new(&id)?;
    let (tx, finished) = mpsc::channel();
    std::thread::Builder::new().name("CPU sensor launcher".into()).spawn(move || {
        let status = launch(&id).unwrap_or(Status::Failed);
        let _ = tx.send(status);
    })?;
    Ok(Reader { channel, finished, started: Instant::now() })
}

fn session_id() -> io::Result<String> {
    let guid = unsafe { CoCreateGuid() }.map_err(io::Error::other)?;
    Ok(format!("{:032x}", guid.to_u128()))
}

// Only the embedded, byte-verified helper may be presented to UAC. A fresh
// directory per invocation prevents reusing a stale executable or adjacent
// configuration. Keep the file locked against writing/replacement at launch.
fn launch(id: &str) -> io::Result<Status> {
    let dir = std::env::temp_dir().join(format!("WinRust-Cpu-{}", session_id()?));
    fs::create_dir(&dir)?;
    let path = dir.join("WinRust.CpuSensor.exe");
    let result = (|| {
        {
            let mut file = OpenOptions::new().write(true).create_new(true).share_mode(0).open(&path)?;
            file.write_all(HELPER)?;
        }
        let mut locked = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(&path)?;
        let mut verified = Vec::with_capacity(HELPER.len());
        (&mut locked).take(HELPER.len() as u64 + 1).read_to_end(&mut verified)?;
        if verified != HELPER {
            return Err(io::ErrorKind::InvalidData.into());
        }
        drop(verified);
        let process = match elevate(&path, id) {
            Ok(process) => process,
            Err(e) if e.raw_os_error() == Some(ERROR_CANCELLED as i32) => return Ok(Status::Cancelled),
            Err(e) => return Err(e),
        };
        drop(locked);
        let mut code = 0;
        unsafe {
            if WaitForSingleObject(process.as_raw_handle(), INFINITE) != WAIT_OBJECT_0
                || GetExitCodeProcess(process.as_raw_handle(), &mut code) == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(exit_status(code))
    })();
    let _ = fs::remove_file(&path);
    let _ = fs::remove_dir(&dir);
    result
}

fn elevate(path: &Path, id: &str) -> io::Result<OwnedHandle> {
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let args = wide(&format!("{} {id}", std::process::id()));
    let verb = wide("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpFile: path.as_ptr(),
        lpParameters: args.as_ptr(),
        lpVerb: verb.as_ptr(),
        ..Default::default()
    };
    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            return Err(io::Error::other("CPU sensor launcher COM initialization failed"));
        }
        let result = if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(OwnedHandle::from_raw_handle(info.hProcess))
        };
        CoUninitialize();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(stamp: u32, centi: u32) -> u64 {
        (u64::from(stamp) << 32) | u64::from(centi)
    }

    #[test]
    fn validates_units_bounds_expiry_and_tick_wrap() {
        assert_eq!(decode(packet(1, 5175), 3), Some(51.75));
        assert_eq!(decode(packet(1, 12500), 3), Some(125.0));
        for value in [0, 1, 99, 12501, u32::MAX] {
            assert_eq!(decode(packet(5, value), 5), None);
        }
        assert_eq!(decode(packet(u32::MAX - 500, 4310), 200), Some(43.1));
        let ttl = super::super::max_age().as_millis() as u32;
        assert_eq!(decode(packet(u32::MAX - 500, 4310), ttl), None);
        assert_eq!(decode(packet(500, 4321), 500 + ttl), None);
        assert_eq!(decode(packet(500, 4321), 499 + ttl), Some(43.21));
    }

    #[test]
    fn power_is_independently_bounded_and_expires() {
        assert_eq!(decode_power(packet(1, 6525), 3), Some(65.25));
        assert_eq!(decode_power(packet(1, 200000), 3), Some(2000.0));
        for value in [0, 200001, u32::MAX] {
            assert_eq!(decode_power(packet(5, value), 5), None);
        }
        assert_eq!(decode_power(packet(u32::MAX - 500, 1), 200), Some(0.01));
        assert_eq!(decode_power(packet(500, 6525), 500 + super::super::max_age().as_millis() as u32), None);
    }

    #[test]
    fn power_and_temperature_have_independent_freshness() {
        let (_tx, finished) = mpsc::channel();
        let channel = Channel::new(&session_id().unwrap()).unwrap();
        let power = unsafe { &*channel.view.Value.byte_add(16).cast::<AtomicU64>() };
        let now = unsafe { GetTickCount() };
        power.store(packet(now, 6525), Ordering::Release);
        STATE.set(State {
            reader: Some(Reader { channel, finished, started: Instant::now() }),
            status: Status::Starting,
        });
        assert_eq!(reading(), None);
        assert_eq!(power_watts(), Some(65.25));
        assert_eq!(status(), Status::Active);
        let stale = now.wrapping_sub(super::super::max_age().as_millis() as u32 + 100);
        power.store(packet(stale, 6525), Ordering::Release);
        assert_eq!(power_watts(), None);
        assert_eq!(status(), Status::NoSensor);
        stop();
    }

    #[test]
    fn prefer_fresh_reader_then_return_to_fallback() {
        let (_tx, finished) = mpsc::channel();
        let channel = Channel::new(&session_id().unwrap()).unwrap();
        let data = unsafe { &*channel.view.Value.byte_add(8).cast::<AtomicU64>() };
        data.store(packet(unsafe { GetTickCount() }, 5525), Ordering::Release);
        STATE.set(State {
            reader: Some(Reader { channel, finished, started: Instant::now() }),
            status: Status::Starting,
        });
        let view = super::super::View { cpu_temp: Some(38.0), ..Default::default() };
        assert_eq!(view.temperature(), Some(55.25));
        assert_eq!(status(), Status::Active);
        let stale = unsafe { GetTickCount() }.wrapping_sub(6100);
        data.store(packet(stale, 5525), Ordering::Release);
        assert_eq!(view.temperature(), Some(38.0));
        assert_eq!(status(), Status::NoSensor);
        stop();
        assert_eq!(view.temperature(), Some(38.0));
        assert_eq!(status(), Status::Off);
    }

    #[test]
    fn one_start_until_manual_retry_even_across_hiding() {
        let mut state = State::default();
        let (tx, finished) = mpsc::channel();
        let channel = Channel::new(&session_id().unwrap()).unwrap();
        state.begin(true, || Ok(Reader { channel, finished, started: Instant::now() }));
        assert_eq!(state.status, Status::Starting);
        state.begin(true, || panic!("duplicate startup"));
        tx.send(Status::Cancelled).unwrap();
        state.update();
        assert_eq!(state.status, Status::Cancelled);
        for _ in 0..4 {
            state.begin(true, || panic!("UAC repeated"));
            state.update();
        }
        state.begin(false, || Err(io::ErrorKind::NotFound.into()));
        assert_eq!(state.status, Status::Failed);
        state.begin(true, || panic!("failed startup repeated"));
    }

    #[test]
    fn separates_no_sensor_from_driver_open_and_launch_failures() {
        assert_eq!(exit_status(3), Status::NoSensor);
        assert_eq!(exit_status(4), Status::Failed);
        assert_eq!(exit_status(0x43500000 | 577), Status::DriverFailed(577));
        assert_eq!(exit_status(0x43500000), Status::DriverFailed(0));
        assert_eq!(exit_status(0xC0000005), Status::Failed);
    }

    #[test]
    fn failure_and_cancel_do_not_restart_the_reader() {
        for reason in [Status::Cancelled, Status::Failed, Status::NoSensor, Status::DriverFailed(577)] {
            let (tx, finished) = mpsc::channel();
            let channel = Channel::new(&session_id().unwrap()).unwrap();
            STATE.set(State {
                reader: Some(Reader { channel, finished, started: Instant::now() }),
                status: Status::Starting,
            });
            assert_eq!(status(), Status::Starting);
            tx.send(reason).unwrap();
            for _ in 0..4 {
                poll();
                assert_eq!(status(), reason);
                assert_eq!(reading(), None);
                assert!(!running());
            }
            stop();
        }
    }

    #[test]
    fn unique_session_and_auto_reset_signal() {
        let id = session_id().unwrap();
        let channel = Channel::new(&id).unwrap();
        assert!(Channel::new(&id).is_err());
        assert_eq!(channel.sample(), 0);
        channel.request();
        unsafe {
            assert_eq!(WaitForSingleObject(channel.event.as_raw_handle(), 0), WAIT_OBJECT_0);
            assert_ne!(WaitForSingleObject(channel.event.as_raw_handle(), 0), WAIT_OBJECT_0);
        }
        drop(channel);
        assert!(Channel::new(&id).is_ok());
    }

    #[test]
    #[ignore = "compiles a separate non-elevated IPC fixture without a driver or CPU library"]
    fn managed_transport_stops_and_sleeps_between_requests() {
        use std::process::Command;
        let id = session_id().unwrap();
        let channel = Channel::new(&id).unwrap();
        let exe = std::env::temp_dir().join(format!("WinRust-test-{id}.exe"));
        let compiler = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"Microsoft.NET\Framework64\v4.0.30319\csc.exe");
        let result = Command::new(compiler)
            .args(["/nologo", "/target:winexe", "/platform:x64", "/define:TEST_TRANSPORT"])
            .arg(format!("/out:{}", exe.display()))
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(r"..\..\tools\cpu-sensor"))
            .arg("CpuSensor.cs")
            .status()
            .unwrap();
        assert!(result.success());
        let mut child = Command::new(&exe).arg(std::process::id().to_string()).arg(&id).spawn().unwrap();
        let wait_for_sample = |previous| {
            let end = Instant::now() + Duration::from_secs(5);
            while channel.sample() == previous && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(20));
            }
            channel.sample()
        };
        let first = wait_for_sample(0);
        let first_power = channel.power_sample();
        std::thread::sleep(Duration::from_millis(2200));
        let paused = channel.sample();
        channel.request();
        let next = wait_for_sample(first);
        let next_power = channel.power_sample();
        drop(channel);
        let end = Instant::now() + Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(15));
        }
        let exited = child.try_wait().unwrap();
        if exited.is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_file(exe);
        assert!(exited.is_some_and(|e| e.success()), "helper exit {exited:?}");
        assert_ne!(first, 0);
        assert_eq!(first, paused, "unrequested poll while hidden");
        assert_ne!(next, first);
        assert_eq!(decode(next, unsafe { GetTickCount() }), Some(51.75));
        assert_ne!(first_power, next_power);
        assert_eq!(decode_power(next_power, unsafe { GetTickCount() }), Some(65.25));
    }
}

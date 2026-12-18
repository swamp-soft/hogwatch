//! Optional read-only NVIDIA driver API. No CUDA SDK or runtime dependency.
//! ABI reference: NVIDIA/go-nvml, pkg/nvml/nvml.h. Only RPM is a tachometer.
//! A duty percentage is never converted to speed.
use super::{Batch, Group, Reading};
use std::ffi::{CStr, c_char, c_void};

type Device = *mut c_void;
type Init = unsafe extern "C" fn() -> i32;
type Count = unsafe extern "C" fn(*mut u32) -> i32;
type Handle = unsafe extern "C" fn(u32, *mut Device) -> i32;
type Name = unsafe extern "C" fn(Device, *mut c_char, u32) -> i32;
type Query = unsafe extern "C" fn(Device, *mut u32) -> i32;
type ReadFan = unsafe extern "C" fn(Device, *mut Fan) -> i32;
type ReadTemp = unsafe extern "C" fn(Device, *mut Temperature) -> i32;
type LegacyTemp = unsafe extern "C" fn(Device, u32, *mut u32) -> i32;

#[repr(C)]
struct Fan {
    version: u32,
    index: u32,
    rpm: u32,
}

#[repr(C)]
struct Temperature {
    version: u32,
    sensor: u32,
    celsius: i32,
}

const _: () = assert!(size_of::<Fan>() == 12 && size_of::<Temperature>() == 12);
const V1: u32 = (1 << 24) | 12;

#[cfg(windows)]
mod library {
    use super::CStr;
    use windows::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    use windows::core::{PCSTR, w};

    pub(super) struct Library(HMODULE);
    impl Library {
        pub fn open() -> Option<Self> {
            // SAFETY: fixed filename, restrict the search to the OS DLL directory.
            unsafe { LoadLibraryExW(w!("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
                .ok()
                .map(Self)
        }
        pub fn symbol(&self, name: &CStr) -> Option<*const ()> {
            // SAFETY: live module and NUL-terminated ASCII export name.
            unsafe { GetProcAddress(self.0, PCSTR(name.as_ptr().cast())) }.map(|f| f as *const ())
        }
    }
    impl Drop for Library {
        fn drop(&mut self) {
            // SAFETY: release our one owned reference after the NVML session ends.
            unsafe {
                let _ = FreeLibrary(self.0);
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod library {
    use super::{CStr, c_void};
    pub(super) struct Library(*mut c_void);
    impl Library {
        pub fn open() -> Option<Self> {
            for path in [
                c"/usr/lib/x86_64-linux-gnu/libnvidia-ml.so.1",
                c"/usr/lib64/libnvidia-ml.so.1",
                c"/usr/lib/libnvidia-ml.so.1",
                c"/usr/lib/wsl/lib/libnvidia-ml.so.1",
            ] {
                // SAFETY: fixed, absolute, NUL-terminated system driver paths.
                let ptr = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
                if !ptr.is_null() {
                    return Some(Self(ptr));
                }
            }
            None
        }
        pub fn symbol(&self, name: &CStr) -> Option<*const ()> {
            // SAFETY: live handle and NUL-terminated ASCII export name.
            let ptr = unsafe { libc::dlsym(self.0, name.as_ptr()) };
            (!ptr.is_null()).then_some(ptr.cast())
        }
    }
    impl Drop for Library {
        fn drop(&mut self) {
            // SAFETY: balance this instance's successful dlopen after shutdown.
            unsafe {
                libc::dlclose(self.0);
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: u32,
    memory: u32,
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Default)]
struct Memory {
    total: u64,
    free: u64,
    used: u64,
}

#[cfg(target_os = "linux")]
type UtilQuery = unsafe extern "C" fn(Device, *mut Utilization) -> i32;
#[cfg(target_os = "linux")]
type MemQuery = unsafe extern "C" fn(Device, *mut Memory) -> i32;

struct Queries {
    #[cfg(target_os = "linux")]
    utilization: Option<UtilQuery>,
    #[cfg(target_os = "linux")]
    memory: Option<MemQuery>,
    count: Count,
    device: Handle,
    name: Name,
    power: Option<Query>,
    fans: Option<Query>,
    fan: Option<ReadFan>,
    temperature: Option<ReadTemp>,
    legacy: Option<LegacyTemp>,
}

pub(crate) struct Nvml {
    queries: Queries,
    shutdown: Init,
    _library: library::Library,
}

impl std::fmt::Debug for Nvml {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Nvml")
    }
}

impl Nvml {
    #[cfg(target_os = "linux")]
    pub(crate) fn adapter(&self) -> Option<crate::model::GpuTotals> {
        self.queries.adapter()
    }

    /// Name, memory in use and memory size of every NVIDIA device, in NVML order.
    #[cfg(target_os = "linux")]
    pub(crate) fn memories(&self) -> Vec<(String, u64, u64)> {
        self.queries.memories()
    }

    pub fn open() -> Option<Self> {
        let lib = library::Library::open()?;
        macro_rules! get {
            ($name:literal,$ty:ty) => {
                lib.symbol($name).map(|ptr| {
                    // SAFETY: each literal below is paired with its nvml.h C
                    // signature. The session holds the library until shutdown.
                    unsafe { std::mem::transmute::<*const (), $ty>(ptr) }
                })
            };
        }
        let init = get!(c"nvmlInit_v2", Init)?;
        let shutdown = get!(c"nvmlShutdown", Init)?;
        let queries = Queries {
            #[cfg(target_os = "linux")]
            utilization: get!(c"nvmlDeviceGetUtilizationRates", UtilQuery),
            #[cfg(target_os = "linux")]
            memory: get!(c"nvmlDeviceGetMemoryInfo", MemQuery),
            count: get!(c"nvmlDeviceGetCount_v2", Count)?,
            device: get!(c"nvmlDeviceGetHandleByIndex_v2", Handle)?,
            name: get!(c"nvmlDeviceGetName", Name)?,
            power: get!(c"nvmlDeviceGetPowerUsage", Query),
            fans: get!(c"nvmlDeviceGetNumFans", Query),
            fan: get!(c"nvmlDeviceGetFanSpeedRPM", ReadFan),
            temperature: get!(c"nvmlDeviceGetTemperatureV", ReadTemp),
            legacy: get!(c"nvmlDeviceGetTemperature", LegacyTemp),
        };
        // SAFETY: all required functions were resolved from this live library.
        if unsafe { init() } != 0 {
            return None;
        }
        Some(Self {
            queries,
            shutdown,
            _library: lib,
        })
    }

    pub(super) fn collect(&self, batch: &mut Batch) {
        self.queries.collect(batch);
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        // SAFETY: one successful initialization, no device handles escape collect.
        unsafe {
            (self.shutdown)();
        }
    }
}

impl Queries {
    #[cfg(target_os = "linux")]
    fn adapter(&self) -> Option<crate::model::GpuTotals> {
        let mut dev = std::ptr::null_mut();
        let mut label = [0u8; 96];
        let mut util = Utilization::default();
        let mut mem = Memory::default();
        // SAFETY: resolved nvml.h entrypoints on this worker's live session.
        // The unversioned memory call writes the v1 repr(C) triple of u64.
        // All outputs remain in scope, and the handle never leaves this call.
        unsafe {
            if (self.device)(0, &mut dev) != 0
                || dev.is_null()
                || (self.name)(dev, label.as_mut_ptr().cast(), label.len() as u32) != 0
                || (self.utilization?)(dev, &mut util) != 0
                || util.gpu > 100
            {
                return None;
            }
            if let Some(query) = self.memory
                && (query(dev, &mut mem) != 0 || mem.used.checked_add(mem.free) != Some(mem.total))
            {
                mem = Memory::default();
            }
        }
        let label = CStr::from_bytes_until_nul(&label).ok()?.to_string_lossy();
        Some(crate::model::GpuTotals {
            available: true,
            adapter_name: crate::fmt::sanitize_meta(&label, 96),
            util: util.gpu as f32,
            vram_used: mem.used,
            vram_total: mem.total,
        })
    }

    #[cfg(target_os = "linux")]
    fn memories(&self) -> Vec<(String, u64, u64)> {
        let Some(query) = self.memory else {
            return Vec::new();
        };
        let mut count = 0;
        let mut out = Vec::new();
        // SAFETY: resolved nvml.h entrypoints on this live session. Every output is a correctly
        // sized live C value; device handles are checked and never leave this call.
        unsafe {
            if (self.count)(&mut count) != 0 {
                return out;
            }
            for index in 0..count.min(32) {
                let mut dev = std::ptr::null_mut();
                let mut label = [0u8; 96];
                let mut mem = Memory::default();
                if (self.device)(index, &mut dev) != 0
                    || dev.is_null()
                    || (self.name)(dev, label.as_mut_ptr().cast(), label.len() as u32) != 0
                    || query(dev, &mut mem) != 0
                    || mem.used.checked_add(mem.free) != Some(mem.total)
                {
                    continue;
                }
                let Ok(name) = CStr::from_bytes_until_nul(&label) else {
                    continue;
                };
                let name = crate::fmt::sanitize_meta(&name.to_string_lossy(), 96);
                let name = if name.is_empty() {
                    format!("NVIDIA GPU {index}")
                } else {
                    name
                };
                out.push((name, mem.used, mem.total));
            }
        }
        out
    }

    fn collect(&self, batch: &mut Batch) {
        let mut count = 0;
        // SAFETY: all queries run on the worker that initialized the library.
        // Every output is a correctly sized live C value. Handles are checked
        // and used within this pass only. No pointer is retained by these calls.
        unsafe {
            if (self.count)(&mut count) != 0 {
                return;
            }
            for index in 0..count.min(32) {
                let mut device = std::ptr::null_mut();
                if (self.device)(index, &mut device) != 0 || device.is_null() {
                    continue;
                }
                let mut name = [0u8; 96];
                if (self.name)(device, name.as_mut_ptr().cast(), name.len() as u32) != 0 {
                    continue;
                }
                let Some(label) = name.split(|&c| c == 0).next().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let label = String::from_utf8_lossy(label);
                let mut add = |id: &str, desc: &str, group: Group, value: f32| {
                    batch.add(Reading::new(
                        "NVIDIA NVML",
                        format!("{index}/{id}"),
                        format!("{label} #{index} · {desc}"),
                        group,
                        value,
                    ));
                };
                let mut mw = 0;
                if let Some(power) = self.power
                    && power(device, &mut mw) == 0
                {
                    add("power", "Board power", Group::GpuPower, mw as f32 / 1000.);
                }
                let mut temp = Temperature {
                    version: V1,
                    sensor: 0,
                    celsius: 0,
                };
                let mut old = 0;
                if let Some(read) = self.temperature
                    && read(device, &mut temp) == 0
                {
                    add("temp", "GPU", Group::Gpu, temp.celsius as f32);
                } else if let Some(read) = self.legacy
                    && read(device, 0, &mut old) == 0
                {
                    add("temp", "GPU", Group::Gpu, old as f32);
                }
                let mut n = 0;
                if let (Some(num), Some(speed)) = (self.fans, self.fan)
                    && num(device, &mut n) == 0
                {
                    for i in 0..n.min(16) {
                        let mut fan = Fan {
                            version: V1,
                            index: i,
                            rpm: 0,
                        };
                        if speed(device, &mut fan) == 0 {
                            add(
                                &format!("fan{i}"),
                                &format!("Fan {}", i + 1),
                                Group::Fan,
                                fan.rpm as f32,
                            );
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // All fixtures write only to the stack outputs supplied by Queries::collect.
    unsafe extern "C" fn count(n: *mut u32) -> i32 {
        // SAFETY: caller supplied a valid count output.
        unsafe {
            *n = 2;
        }
        0
    }
    unsafe extern "C" fn device(index: u32, p: *mut Device) -> i32 {
        if index != 0 {
            return 1;
        }
        // SAFETY: device output holds an opaque token, never dereferenced.
        unsafe {
            *p = std::ptr::dangling_mut::<u8>().cast();
        }
        0
    }
    unsafe extern "C" fn name(_: Device, p: *mut c_char, n: u32) -> i32 {
        let bytes = b"Fixture\0";
        if n < bytes.len() as u32 {
            return 1;
        }
        // SAFETY: output buffer length just checked, no overlap with static bytes.
        unsafe {
            p.cast::<u8>()
                .copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
        }
        0
    }
    unsafe extern "C" fn query(_: Device, p: *mut u32) -> i32 {
        // SAFETY: caller supplied a valid u32 output.
        unsafe {
            *p = 151_375;
        }
        0
    }
    #[cfg(target_os = "linux")]
    unsafe extern "C" fn util(_: Device, p: *mut Utilization) -> i32 {
        // SAFETY: the caller provides a complete Utilization output.
        unsafe { (*p).gpu = 56 };
        0
    }

    #[cfg(target_os = "linux")]
    unsafe extern "C" fn memory(_: Device, p: *mut Memory) -> i32 {
        // SAFETY: the caller provides a complete Memory output.
        unsafe {
            *p = Memory {
                total: 8 << 30,
                free: 6 << 30,
                used: 2 << 30,
            }
        };
        0
    }

    unsafe extern "C" fn speed(_: Device, p: *mut Fan) -> i32 {
        // SAFETY: caller supplies the complete versioned structure.
        let f = unsafe { &mut *p };
        if f.version != 0x0100000c || f.index > 1 {
            return 1;
        }
        f.rpm = f.index * 1200;
        0
    }
    unsafe extern "C" fn temperature(_: Device, p: *mut Temperature) -> i32 {
        // SAFETY: caller supplies the complete versioned structure.
        let t = unsafe { &mut *p };
        if t.version != 0x0100000c || t.sensor != 0 {
            return 1;
        }
        t.celsius = 66;
        0
    }

    #[test]
    fn reads_milliwatts_temperature_and_stopped_fans_without_inventing_data() {
        let mut q = Queries {
            #[cfg(target_os = "linux")]
            utilization: Some(util),
            #[cfg(target_os = "linux")]
            memory: Some(memory),
            count,
            device,
            name,
            power: Some(query),
            fans: Some(query),
            fan: Some(speed),
            temperature: Some(temperature),
            legacy: None,
        };
        #[cfg(target_os = "linux")]
        {
            let totals = q.adapter().unwrap();
            assert_eq!(totals.util, 56.);
            assert_eq!(totals.vram_used, 2 << 30);
            assert_eq!(totals.vram_total, 8 << 30);
            q.memory = None;
            assert_eq!(q.adapter().unwrap().vram_total, 0);
            q.utilization = None;
            assert!(q.adapter().is_none());
        }
        let mut data = Batch::default();
        q.collect(&mut data);
        let channels: Vec<_> = data.readings.iter().map(|r| (r.group, r.value)).collect();
        assert_eq!(
            channels,
            [
                (Group::GpuPower, 151.375),
                (Group::Gpu, 66.),
                (Group::Fan, 0.),
                (Group::Fan, 1200.)
            ]
        );
        q.fan = None;
        q.power = None;
        q.temperature = None;
        let mut empty = Batch::default();
        q.collect(&mut empty);
        assert!(empty.readings.is_empty());
    }
}

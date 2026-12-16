//! Optional Radeon junction and memory sensors via the Windows display driver.
//! ABI reference: GPUOpen display-library/include/{adl_defines,adl_structures}.h.
use super::{Batch, Group, Reading};
use std::ffi::c_void;
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::Com::CoTaskMemAlloc;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{s, w};

type Context = *mut c_void;
type Allocate = extern "system" fn(i32) -> *mut c_void;
type Create = unsafe extern "system" fn(Allocate, i32, *mut Context) -> i32;
type Destroy = unsafe extern "system" fn(Context) -> i32;
type Count = unsafe extern "system" fn(Context, *mut i32) -> i32;
type AdapterProperty = unsafe extern "system" fn(Context, i32, *mut i32) -> i32;
type Query = unsafe extern "system" fn(Context, i32, *mut Output) -> i32;

#[repr(C)]
struct Output {
    size: i32,
    // ADLSingleSensorData pairs an integer supported flag with a signed value.
    sensors: [[i32; 2]; 256],
}
const _: () = assert!(size_of::<Output>() == 2052);

struct Module(HMODULE);

impl Drop for Module {
    fn drop(&mut self) {
        // SAFETY: one owned LoadLibrary reference, released after the ADL context.
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}

pub(super) struct Adl {
    _module: Module,
    context: Context,
    destroy: Destroy,
    count: Count,
    active: AdapterProperty,
    adapter_id: AdapterProperty,
    query: Query,
}

extern "system" fn allocate(bytes: i32) -> *mut c_void {
    if bytes <= 0 {
        return std::ptr::null_mut();
    }
    // SAFETY: valid requested size. The ADL calls below only use caller-owned output buffers.
    unsafe { CoTaskMemAlloc(bytes as usize) }
}

impl Adl {
    pub(super) fn open() -> Option<Self> {
        // SAFETY: restrict DLL search to the OS directory. All symbols are resolved
        // against the vendor's ADL2 ABI before creating a context, and the library
        // is kept alive until after the context has been destroyed.
        unsafe {
            let module = Module(
                LoadLibraryExW(w!("atiadlxx.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?,
            );
            macro_rules! symbol {
                ($name:literal, $ty:ty) => {
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(
                        GetProcAddress(module.0, s!($name))?,
                    )
                };
            }
            let create = symbol!("ADL2_Main_Control_Create", Create);
            let destroy = symbol!("ADL2_Main_Control_Destroy", Destroy);
            let count = symbol!("ADL2_Adapter_NumberOfAdapters_Get", Count);
            let active = symbol!("ADL2_Adapter_Active_Get", AdapterProperty);
            let adapter_id = symbol!("ADL2_Adapter_ID_Get", AdapterProperty);
            let query = symbol!("ADL2_New_QueryPMLogData_Get", Query);
            let mut context = std::ptr::null_mut();
            if create(allocate, 1, &mut context) != 0 || context.is_null() {
                return None;
            }
            Some(Self {
                _module: module,
                context,
                destroy,
                count,
                active,
                adapter_id,
                query,
            })
        }
    }

    pub(super) fn collect(&self, batch: &mut Batch) {
        self.visit(|out, id, i| out.decode(batch, id, i));
    }

    fn visit(&self, mut visit: impl FnMut(&Output, i32, i32)) {
        let mut n = 0;
        // SAFETY: context is live and used only by its creating worker.
        if unsafe { (self.count)(self.context, &mut n) } != 0 {
            return;
        }
        let mut seen = Vec::new();
        for i in 0..n.min(64) {
            let (mut active, mut id) = (0, 0);
            let mut out = Output {
                size: size_of::<Output>() as i32,
                sensors: [[0; 2]; 256],
            };
            // SAFETY: valid enumerated index and correctly typed outputs. An adapter
            // can have multiple attached displays, each with its own ADL index.
            let ok = unsafe {
                (self.active)(self.context, i, &mut active) == 0
                    && active == 1
                    && (self.adapter_id)(self.context, i, &mut id) == 0
                    && !seen.contains(&id)
                    && (self.query)(self.context, i, &mut out) == 0
            };
            if !ok {
                continue;
            }
            seen.push(id);
            visit(&out, id, i);
        }
    }
}

// ADLMemoryInfo2 and ADLBiosInfo in the public GPUOpen ADL SDK.
#[repr(C)]
struct MemoryInfo {
    size: i64,
    kind: [u8; 256],
    bandwidth: i64,
    hyper: i64,
    invisible: i64,
    visible: i64,
}
#[repr(C)]
struct BiosInfo {
    part: [u8; 256],
    version: [u8; 256],
    date: [u8; 256],
}
const _: () = assert!(size_of::<MemoryInfo>() == 296 && size_of::<BiosInfo>() == 768);

/// Only used when both DXGI and ADL find a single Radeon. No index guessing.
pub(crate) fn inventory(card: &mut crate::hardware::Graphics) {
    type Memory = unsafe extern "system" fn(Context, i32, *mut MemoryInfo) -> i32;
    type Bios = unsafe extern "system" fn(Context, i32, *mut BiosInfo) -> i32;
    let Some(adl) = Adl::open() else { return };
    let mut active = Vec::new();
    adl.visit(|out, _, i| {
        let clock = |slot: usize| match out.sensors[slot] {
            [1, n @ 1..=40000] => Some(n as u32),
            _ => None,
        };
        active.push((i, clock(1), clock(2), clock(41)));
    });
    let [(index, core, memory, width)] = active.as_slice() else {
        return;
    };
    card.core_clock_mhz = *core;
    card.memory_clock_mhz = memory.or(card.memory_clock_mhz);
    card.link = width
        .filter(|n| matches!(n, 1 | 2 | 4 | 8 | 16 | 32))
        .map(|n| format!("PCIe x{n}"));
    let string = |b: &[u8]| crate::hardware::clean(&String::from_utf8_lossy(b));
    // SAFETY: optional symbols from the live, system-only ADL2 module. Each
    // fixed-layout, integer-only output is initialized before the driver call.
    unsafe {
        if let Some(f) = GetProcAddress(adl._module.0, s!("ADL2_Adapter_MemoryInfo2_Get")) {
            let mut info: MemoryInfo = std::mem::zeroed();
            let get = std::mem::transmute::<unsafe extern "system" fn() -> isize, Memory>(f);
            if get(adl.context, *index, &mut info) == 0 {
                card.memory_type = string(&info.kind);
                card.memory_bandwidth_mb_s = u64::try_from(info.bandwidth).ok().filter(|v| *v > 0);
            }
        }
        if let Some(f) = GetProcAddress(adl._module.0, s!("ADL2_Adapter_VideoBiosInfo_Get")) {
            let mut info: BiosInfo = std::mem::zeroed();
            let get = std::mem::transmute::<unsafe extern "system" fn() -> isize, Bios>(f);
            if get(adl.context, *index, &mut info) == 0 {
                card.bios = string(&info.version);
            }
        }
    }
}

impl Drop for Adl {
    fn drop(&mut self) {
        // SAFETY: unique context returned by ADL2_Main_Control_Create, module still live.
        unsafe {
            (self.destroy)(self.context);
        }
    }
}

impl Output {
    fn decode(&self, batch: &mut Batch, id: i32, index: i32) {
        // ADL_PMLOG_*_POWER are separate watt readings, never additive.
        // Keep a separate board channel on newer cards. Limit / throttle /
        // PowerShift fields can resemble power values but have different units.
        for (slot, label) in [
            (73, "Board power"),
            (23, "ASIC power"),
            (30, "Graphics power"),
            (17, "SoC power"),
        ] {
            let [supported, watts] = self.sensors[slot];
            if supported == 1 && (1..=5_000).contains(&watts) {
                batch.add(Reading::new(
                    "AMD ADL",
                    format!("{id}/{slot}"),
                    format!("Radeon {index} · {label}"),
                    Group::GpuPower,
                    watts as f32,
                ));
            }
        }
        // Edge and fan already come from WDDM. Keep the additional channels
        // independent, including the extra dies on supported multi-chip cards.
        for (slot, label) in [
            (9, "Memory"),
            (10, "Core VRM"),
            (11, "Memory VRM"),
            (12, "Coolant"),
            (24, "SoC VRM"),
            (25, "Memory VRM 0"),
            (26, "Memory VRM 1"),
            (27, "Hotspot"),
            (28, "Graphics die"),
            (29, "SoC"),
            (32, "CPU"),
            (42, "Coolant 0"),
            (43, "Coolant 1"),
            (50, "GCD hotspot"),
            (51, "MCD hotspot"),
        ] {
            let [supported, value] = self.sensors[slot];
            if supported == 1 && value > 0 {
                let group = if slot == 32 { Group::Cpu } else { Group::Gpu };
                batch.add(Reading::new(
                    "AMD ADL",
                    format!("{id}/{slot}"),
                    format!("Radeon {index} · {label}"),
                    group,
                    value as f32,
                ));
            }
        }
    }
}

#[test]
fn ignores_unsupported_channels_and_keeps_memory_and_hotspot_separate() {
    let mut data = Output {
        size: size_of::<Output>() as i32,
        sensors: [[0; 2]; 256],
    };
    data.sensors[9] = [1, 76];
    data.sensors[27] = [1, 83];
    data.sensors[32] = [0, 52];
    data.sensors[73] = [1, 360];
    data.sensors[23] = [1, -1];
    data.sensors[47] = [1, 900];
    let mut b = Batch::default();
    data.decode(&mut b, 1, 0);
    assert_eq!(b.readings.len(), 3);
    assert_eq!(b.readings[0].group, Group::GpuPower);
    assert_eq!(b.readings[0].value, 360.);
    assert_ne!(b.readings[1].id, b.readings[2].id);
    assert_eq!(b.readings[2].value, 83.);
}

//! macOS sources: Mach VM statistics, `sysctl vm.swapusage`, and each GPU's `IOAccelerator`
//! performance statistics, found through its Metal device's registry ID. A normal user can read
//! all of them. The arithmetic lives in `mach.rs`.

use std::ffi::{c_char, c_void};

use core_foundation::base::{CFAllocatorRef, CFType, CFTypeRef, TCFType, kCFAllocatorDefault};
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use mach2::kern_return::kern_return_t;
use mach2::port::mach_port_t;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, Sel};
use objc2::{msg_send, sel};
use objc2_foundation::{NSArray, NSString};

use super::mach::{self, VmCounts};
use super::{Detail, Previous};
use crate::model::MemStats;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IORegistryEntryIDMatching(entry_id: u64) -> *mut c_void;
    fn IOServiceGetMatchingService(main_port: mach_port_t, matching: *mut c_void) -> mach_port_t;
    fn IORegistryEntrySearchCFProperty(
        entry: mach_port_t,
        plane: *const c_char,
        key: CFStringRef,
        allocator: CFAllocatorRef,
        options: u32,
    ) -> CFTypeRef;
    fn IOObjectRelease(object: mach_port_t) -> kern_return_t;
}

#[link(name = "Metal", kind = "framework")]
unsafe extern "C" {
    fn MTLCopyAllDevices() -> *mut NSArray<AnyObject>;
}

/// `kIORegistryIterateRecursively`: search the entry and its children.
const RECURSIVELY: u32 = 1;
/// At most this many GPUs are read.
const MAX_ADAPTERS: usize = 8;

/// A Metal device and what stays fixed about it while the system runs.
#[derive(Debug, Clone)]
struct Adapter {
    name: String,
    registry: u64,
    /// Metal's working-set limit, kept only for unified-memory devices, where it bounds the
    /// system memory the GPU may use.
    unified_limit: Option<u64>,
}

#[derive(Debug, Default)]
pub(super) struct Collector {
    previous: Option<Previous<VmCounts>>,
    /// Enumerated on the first collection, so creating a collector stays cheap.
    adapters: Option<Vec<Adapter>>,
}

impl Collector {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn collect(&mut self, _mem: &MemStats) -> Detail {
        let mut d = Detail::default();
        if let Some((counts, page)) = crate::sys::vm_counts() {
            mach::apply(&counts, page, &mut d);
            if let Some((old, secs)) = Previous::swap(&mut self.previous, counts) {
                d.rates = mach::rates(&old, &counts, secs, page);
            }
        }
        let mut raw = [0u8; 32];
        if let Some(n) = crate::sys::sysctl(c"vm.swapusage", &mut raw) {
            d.swap.extend(mach::parse_swapusage(&raw[..n]));
        }
        let key = CFString::from_static_string("PerformanceStatistics");
        d.gpus = self
            .adapters
            .get_or_insert_with(adapters)
            .iter()
            .filter_map(|a| {
                let stats = statistics(a.registry, &key)?;
                mach::accelerator(a.name.clone(), a.unified_limit, |k| number(&stats, k))
            })
            .collect();
        d
    }
}

/// Whether `object` implements `selector`, so a method newer than the running macOS is never
/// sent (an unknown selector raises an Objective-C exception).
fn responds(object: &AnyObject, selector: Sel) -> bool {
    // SAFETY: every Metal device is an NSObject, and respondsToSelector: takes a selector and
    // returns BOOL.
    unsafe { msg_send![object, respondsToSelector: selector] }
}

/// Every Metal device with a name and a registry ID.
fn adapters() -> Vec<Adapter> {
    autoreleasepool(|_| {
        // SAFETY: MTLCopyAllDevices returns a +1 immutable NSArray of MTLDevice objects, or null.
        // Retained takes that one owned reference. Unlike creating the default device, it does
        // not switch a dual-GPU Mac to its discrete GPU.
        let Some(devices) = (unsafe { Retained::from_raw(MTLCopyAllDevices()) }) else {
            return Vec::new();
        };
        (0..devices.count().min(MAX_ADAPTERS))
            .filter_map(|i| {
                let device = devices.objectAtIndex(i);
                if !responds(&device, sel!(registryID)) {
                    return None;
                }
                // SAFETY: every element implements MTLDevice. `name` returns an NSString at +0,
                // declared nonnull; a nil from a misbehaving driver becomes None rather than a
                // panic. `registryID` returns uint64_t (checked above, macOS 10.13 and later).
                let name: Option<Retained<NSString>> = unsafe { msg_send![&*device, name] };
                // SAFETY: as above.
                let registry: u64 = unsafe { msg_send![&*device, registryID] };
                let unified = responds(&device, sel!(hasUnifiedMemory))
                    // SAFETY: checked above; returns BOOL.
                    && unsafe { msg_send![&*device, hasUnifiedMemory] };
                let limit = (unified && responds(&device, sel!(recommendedMaxWorkingSetSize)))
                    .then(|| {
                        // SAFETY: checked above; returns uint64_t.
                        let bytes: u64 =
                            unsafe { msg_send![&*device, recommendedMaxWorkingSetSize] };
                        bytes
                    })
                    .filter(|&b| b > 0);
                Some(Adapter {
                    name: crate::hardware::clean(&name?.to_string())?,
                    registry,
                    unified_limit: limit,
                })
            })
            .collect()
    })
}

/// An IOKit object reference, released on drop.
struct Object(mach_port_t);

impl Drop for Object {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: `self.0` is a reference this value owns, released exactly once.
            unsafe { IOObjectRelease(self.0) };
        }
    }
}

/// The `PerformanceStatistics` dictionary of the accelerator with registry ID `registry`, or of
/// the first accelerator below it.
fn statistics(registry: u64, key: &CFString) -> Option<CFDictionary> {
    // SAFETY: returns a new matching dictionary or null.
    let matching = unsafe { IORegistryEntryIDMatching(registry) };
    if matching.is_null() {
        return None;
    }
    // SAFETY: port 0 selects the default main port. The call consumes the matching dictionary's
    // reference whatever it returns, and returns a service the caller owns, or 0.
    let service = Object(unsafe { IOServiceGetMatchingService(0, matching) });
    if service.0 == 0 {
        return None;
    }
    // SAFETY: `service` is live, the plane name is a NUL-terminated static string and `key` a
    // live CFString. The result follows the create rule: a +1 object or null.
    let value = unsafe {
        IORegistryEntrySearchCFProperty(
            service.0,
            c"IOService".as_ptr(),
            key.as_concrete_TypeRef(),
            kCFAllocatorDefault,
            RECURSIVELY,
        )
    };
    if value.is_null() {
        return None;
    }
    // SAFETY: a +1 object from the call above. CFType releases it.
    unsafe { CFType::wrap_under_create_rule(value) }.downcast_into::<CFDictionary>()
}

/// A non-negative integer value of `dict`.
fn number(dict: &CFDictionary, key: &str) -> Option<u64> {
    let key = CFString::new(key);
    let value = *dict.find(key.as_CFTypeRef())?;
    if value.is_null() {
        return None;
    }
    // SAFETY: the dictionary holds a live object for the key while `dict` lives. The get rule
    // adds a reference that CFType releases.
    let value = unsafe { CFType::wrap_under_get_rule(value) };
    u64::try_from(value.downcast::<CFNumber>()?.to_i64()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_collection_reads_vm_swap_and_gpus() {
        let mut c = Collector::new();
        let first = c.collect(&MemStats::default());
        assert!(first.kernel.get("wired").is_some_and(|&w| w > 0));
        assert_eq!(
            first.rates.faults, None,
            "no rates before the second sample"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
        let second = c.collect(&MemStats::default());
        assert!(second.rates.faults.is_some());
        for g in &second.gpus {
            assert!(!g.name.is_empty());
        }
    }
}

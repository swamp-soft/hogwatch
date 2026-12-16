//! Public sysctl and Metal inventory. No subprocesses, device serials,
//! privileged operations, driver-private metrics or cross-process task ports.
use super::{Graphics, Inventory, clean};
use crate::sys::{number, text};
use objc2::{
    rc::{Retained, autoreleasepool},
    runtime::AnyObject,
};
use objc2_foundation::{NSArray, NSString};

#[link(name = "Metal", kind = "framework")]
unsafe extern "C" {
    fn MTLCopyAllDevices() -> *mut NSArray<AnyObject>;
}

pub(super) fn collect(out: &mut Inventory) {
    let count = |key| {
        number(key)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0)
    };
    out.cpu.cores = count(c"hw.physicalcpu");
    out.cpu.packages = count(c"hw.packages");
    if cfg!(target_arch = "aarch64") {
        out.cpu.vendor_id = Some("Apple".into());
        for (key, name) in [
            (c"hw.optional.neon", "NEON"),
            (c"hw.optional.arm.FEAT_AES", "AES"),
            (c"hw.optional.arm.FEAT_SHA256", "SHA256"),
        ] {
            if number(key) == Some(1) {
                out.cpu.features.push(name);
            }
        }
    }
    out.board.manufacturer = Some("Apple".into());
    out.board.product = text(c"hw.model");
    out.memory.installed_bytes = number(c"hw.memsize");
    out.memory.usable_bytes = out.memory.installed_bytes;
    out.memory.timing_status = "The macOS provider has no DIMM timing information.";
    autoreleasepool(|_| {
        // SAFETY: MTLCopyAllDevices returns a +1 immutable NSArray of MTLDevice
        // objects from the system Metal framework. Transfer that single owned
        // reference to Retained, which also handles a null response.
        let Some(devices) = (unsafe { Retained::from_raw(MTLCopyAllDevices()) }) else {
            return;
        };
        for i in 0..devices.count().min(32) {
            let device = devices.objectAtIndex(i);
            // SAFETY: every element implements the MTLDevice protocol. The
            // name property is a nonnull NSString with normal +0 semantics.
            let name: Retained<NSString> = unsafe { objc2::msg_send![&*device, name] };
            if let Some(name) = clean(&name.to_string()) {
                out.graphics.push(Graphics {
                    name,
                    driver: Some("Metal".into()),
                    ..Default::default()
                });
            }
        }
    });
}

#[test]
fn captures_machine_without_claiming_vram() {
    let i = Inventory::capture();
    assert!(i.cpu.threads > 0);
    assert!(i.memory.installed_bytes.is_some_and(|n| n > 0));
    assert!(
        i.graphics
            .iter()
            .all(|g| g.dedicated_bytes.is_none() && !g.name.is_empty())
    );
}

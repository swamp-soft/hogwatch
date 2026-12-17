//! Whether this system is a virtual machine, from deterministic signals only. A guest sees just
//! the sensors its hypervisor passes through, which on cloud instances is usually none.
//!
//! - Linux: the kernel's `hypervisor` CPU flag. Firmware strings name the machine but never decide
//!   the answer, because bare-metal cloud instances report the same vendor as their guests.
//! - macOS: `kern.hv_vmm_present`.
//! - Windows: the CPUID hypervisor bit, excluding the Hyper-V root partition. Virtualization-based
//!   security and WSL run the physical machine's own Windows under Hyper-V.
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VirtualMachine {
    /// The firmware vendor or hypervisor, such as `Amazon EC2` or `Hyper-V`.
    pub vendor: Option<String>,
    /// The machine model the firmware reports, such as an instance type.
    pub product: Option<String>,
}

impl VirtualMachine {
    /// `Virtual machine`, followed by the vendor and model when the firmware names them.
    pub fn title(&self) -> String {
        let name = [&self.vendor, &self.product]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        if name.is_empty() {
            "Virtual machine".into()
        } else {
            format!("Virtual machine · {name}")
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn detect() -> Option<VirtualMachine> {
    linux(std::path::Path::new("/"))
}

#[cfg(target_os = "macos")]
pub(super) fn detect() -> Option<VirtualMachine> {
    (crate::sys::number(c"kern.hv_vmm_present") == Some(1)).then(|| VirtualMachine {
        vendor: None,
        product: crate::sys::text(c"hw.model"),
    })
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn detect() -> Option<VirtualMachine> {
    use crate::hardware::cpuid;
    let ecx = cpuid(1, 0)[2];
    // The hypervisor leaves are defined only when leaf 1 reports a hypervisor.
    let vendor = if ecx & HYPERVISOR_PRESENT != 0 {
        cpuid(0x4000_0000, 0)
    } else {
        [0; 4]
    };
    from_cpuid(ecx, vendor, || cpuid(0x4000_0003, 0)[1])
}

/// CPUID leaf 1 ECX bit 31: a hypervisor is present.
#[cfg(any(all(windows, target_arch = "x86_64"), test))]
const HYPERVISOR_PRESENT: u32 = 1 << 31;

#[cfg(not(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_arch = "x86_64")
)))]
pub(super) fn detect() -> Option<VirtualMachine> {
    None
}

/// A Linux guest under `root`, named by its DMI system vendor and product.
#[cfg(any(target_os = "linux", test))]
fn linux(root: &std::path::Path) -> Option<VirtualMachine> {
    if !cpu_flag(&root.join("proc/cpuinfo"), "hypervisor") {
        return None;
    }
    let dmi = root.join("sys/class/dmi/id");
    let attr = |name: &str| {
        let mut text = String::new();
        let file = std::fs::File::open(dmi.join(name)).ok()?;
        std::io::Read::read_to_string(&mut std::io::Read::take(file, 256), &mut text).ok()?;
        crate::hardware::clean(&text)
    };
    Some(VirtualMachine {
        vendor: attr("sys_vendor"),
        product: attr("product_name"),
    })
}

/// Whether the first `flags` line of a cpuinfo file lists `flag`.
#[cfg(any(target_os = "linux", test))]
fn cpu_flag(cpuinfo: &std::path::Path, flag: &str) -> bool {
    use std::io::{BufRead, Read};
    let Ok(file) = std::fs::File::open(cpuinfo) else {
        return false;
    };
    std::io::BufReader::new(file.take(1 << 20))
        .lines()
        .take(4096)
        .map_while(Result::ok)
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key.trim() == "flags").then(|| value.split_whitespace().any(|f| f == flag))
        })
        .unwrap_or(false)
}

/// A Windows guest from CPUID: leaf 1 ECX and the hypervisor vendor leaf 0x40000000.
/// `hyperv_privileges` reads EBX of the Hyper-V privilege leaf 0x40000003. It is called only for
/// Hyper-V, and only when the vendor leaf's maximum says that leaf exists.
#[cfg(any(all(windows, target_arch = "x86_64"), test))]
fn from_cpuid(
    ecx: u32,
    vendor: [u32; 4],
    hyperv_privileges: impl FnOnce() -> u32,
) -> Option<VirtualMachine> {
    // Only the Hyper-V root partition may create partitions.
    const CREATE_PARTITIONS: u32 = 1;
    if ecx & HYPERVISOR_PRESENT == 0 {
        return None;
    }
    let signature = [vendor[1], vendor[2], vendor[3]]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    let root =
        |max_leaf: u32| max_leaf >= 0x4000_0003 && hyperv_privileges() & CREATE_PARTITIONS != 0;
    let hypervisor = match signature.as_slice() {
        b"Microsoft Hv" if root(vendor[0]) => return None,
        b"Microsoft Hv" => Some("Hyper-V"),
        b"KVMKVMKVM\0\0\0" | b"Linux KVM Hv" => Some("KVM"),
        b"VMwareVMware" => Some("VMware"),
        b"XenVMMXenVMM" => Some("Xen"),
        b"VBoxVBoxVBox" => Some("VirtualBox"),
        b"TCGTCGTCGTCG" => Some("QEMU"),
        b" prl hyperv " | b" lrpepyh  vr" => Some("Parallels"),
        b"bhyve bhyve " => Some("bhyve"),
        b"ACRNACRNACRN" => Some("ACRN"),
        _ => None,
    };
    Some(VirtualMachine {
        vendor: hypervisor.map(Into::into),
        product: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A disposable directory, removed when the test ends.
    struct Fixture(std::path::PathBuf);

    impl Fixture {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU32, Ordering};
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "hogwatch-machine-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn machine(root: &Path, flags: &str, dmi: &[(&str, &str)]) {
        std::fs::create_dir_all(root.join("proc")).unwrap();
        std::fs::write(
            root.join("proc/cpuinfo"),
            format!("processor\t: 0\nvendor_id\t: AuthenticAMD\nflags\t\t: {flags}\n\nprocessor\t: 1\nflags\t\t: fpu\n"),
        )
        .unwrap();
        let id = root.join("sys/class/dmi/id");
        std::fs::create_dir_all(&id).unwrap();
        for (name, value) in dmi {
            std::fs::write(id.join(name), format!("{value}\n")).unwrap();
        }
    }

    #[test]
    fn a_linux_guest_is_named_by_its_firmware() {
        let tmp = Fixture::new();
        machine(
            tmp.path(),
            "fpu vme de pse hypervisor lahf_lm",
            &[
                ("sys_vendor", "Amazon EC2"),
                ("product_name", "m8a.4xlarge"),
            ],
        );
        let vm = linux(tmp.path()).unwrap();
        assert_eq!(vm.vendor.as_deref(), Some("Amazon EC2"));
        assert_eq!(vm.title(), "Virtual machine · Amazon EC2 m8a.4xlarge");
    }

    #[test]
    fn firmware_alone_never_makes_a_virtual_machine() {
        // A bare-metal cloud instance reports the same vendor as its guests.
        let tmp = Fixture::new();
        machine(
            tmp.path(),
            "fpu vme de pse lahf_lm",
            &[("sys_vendor", "Amazon EC2"), ("product_name", "m5.metal")],
        );
        assert_eq!(linux(tmp.path()), None);
        let empty = Fixture::new();
        assert_eq!(linux(empty.path()), None);
    }

    #[test]
    fn only_the_whole_flag_counts() {
        let tmp = Fixture::new();
        machine(tmp.path(), "fpu hypervisor_x not-hypervisor", &[]);
        assert_eq!(linux(tmp.path()), None);
    }

    #[test]
    fn a_guest_without_usable_firmware_strings_is_still_reported() {
        let tmp = Fixture::new();
        machine(
            tmp.path(),
            "hypervisor",
            &[
                ("sys_vendor", "To Be Filled By O.E.M."),
                ("product_name", "Std\u{202e}PC\u{7}"),
            ],
        );
        let vm = linux(tmp.path()).unwrap();
        assert_eq!(vm.vendor, None);
        assert_eq!(vm.product.as_deref(), Some("StdPC"));
        assert_eq!(
            VirtualMachine {
                vendor: None,
                product: None
            }
            .title(),
            "Virtual machine"
        );
    }

    fn leaf(signature: &[u8; 12]) -> [u32; 4] {
        let word = |i: usize| u32::from_le_bytes(signature[i..i + 4].try_into().unwrap());
        [0x4000_000b, word(0), word(4), word(8)]
    }

    #[test]
    fn windows_guests_come_from_cpuid_and_exclude_the_hyper_v_root() {
        const PRESENT: u32 = 1 << 31;
        let named = |vm: Option<VirtualMachine>| vm.map(|v| v.title());
        let unread = || -> u32 { panic!("the privilege leaf must not be read") };
        assert_eq!(from_cpuid(0, leaf(b"Microsoft Hv"), unread), None);
        // Virtualization-based security: the physical machine's Windows is the root partition.
        assert_eq!(
            from_cpuid(PRESENT, leaf(b"Microsoft Hv"), || 0x2b_b9ff),
            None
        );
        assert_eq!(
            named(from_cpuid(PRESENT, leaf(b"Microsoft Hv"), || 0x3b_8030)).as_deref(),
            Some("Virtual machine · Hyper-V")
        );
        // A vendor leaf whose maximum is below 0x40000003 leaves the privilege leaf undefined.
        let mut short = leaf(b"Microsoft Hv");
        short[0] = 0x4000_0001;
        assert_eq!(
            named(from_cpuid(PRESENT, short, unread)).as_deref(),
            Some("Virtual machine · Hyper-V")
        );
        assert_eq!(
            named(from_cpuid(PRESENT, leaf(b"KVMKVMKVM\0\0\0"), unread)).as_deref(),
            Some("Virtual machine · KVM")
        );
        assert_eq!(
            named(from_cpuid(PRESENT, leaf(b"VMwareVMware"), unread)).as_deref(),
            Some("Virtual machine · VMware")
        );
        assert_eq!(
            named(from_cpuid(PRESENT, leaf(b"\x01unknown\x1b[0m"), unread)).as_deref(),
            Some("Virtual machine")
        );
    }

    #[test]
    fn github_hosted_runners_are_virtual_machines() {
        // A live positive control: every GitHub-hosted runner is a virtual machine.
        if std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted") {
            return;
        }
        let vm = detect();
        assert!(vm.is_some(), "a GitHub-hosted runner was not detected");
    }
}

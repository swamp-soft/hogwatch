//! macOS counters, all readable without elevation: the routing socket's 64-bit interface
//! statistics, the kernel's TCP statistics, IOKit block storage driver statistics and CoreWLAN
//! link quality. Link-layer addresses, network names, access point addresses and serial numbers
//! are available through some of these interfaces and are never asked for.
use std::ffi::{CStr, c_char, c_void};
use std::ptr;

use core_foundation::base::{CFAllocatorRef, CFType, CFTypeRef, TCFType, kCFAllocatorDefault};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use mach2::kern_return::{KERN_SUCCESS, kern_return_t};
use mach2::port::mach_port_t;
use objc2::rc::autoreleasepool;
use objc2_core_wlan::{CWChannelBand, CWPHYMode, CWWiFiClient};

use super::Raw;
use super::bsd;
use super::disk::RawDisk;
use super::net::{self, RawInterface, Wifi};
use super::probe::{self, Host, Role, Spec};
use crate::hardware::clean;

/// Larger than any interface or routing table; a sysctl that wants more is refused.
const MAX_TABLE: usize = 4 << 20;
/// Room for `struct tcpstat` (896 bytes in current xnu) to keep growing.
const TCPSTAT_BUFFER: usize = 4_096;
const MAX_DISKS: usize = 64;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingServices(
        main_port: mach_port_t,
        matching: *mut c_void,
        existing: *mut mach_port_t,
    ) -> kern_return_t;
    fn IOIteratorNext(iterator: mach_port_t) -> mach_port_t;
    fn IOObjectRelease(object: mach_port_t) -> kern_return_t;
    fn IORegistryEntryCreateCFProperty(
        entry: mach_port_t,
        key: CFStringRef,
        allocator: CFAllocatorRef,
        options: u32,
    ) -> CFTypeRef;
    fn IORegistryEntryGetChildEntry(
        entry: mach_port_t,
        plane: *const c_char,
        child: *mut mach_port_t,
    ) -> kern_return_t;
    fn IORegistryEntryGetParentEntry(
        entry: mach_port_t,
        plane: *const c_char,
        parent: *mut mach_port_t,
    ) -> kern_return_t;
}

const SERVICE_PLANE: &CStr = c"IOService";

#[derive(Default)]
pub(super) struct Collector;

impl Collector {
    pub(super) fn collect(&mut self) -> Raw {
        let radio = wifi();
        Raw {
            interfaces: interfaces(radio.as_ref().map(|w| w.interface.as_str())),
            tcp: tcp().into_iter().collect(),
            wifi: radio.into_iter().collect(),
            disks: disks(),
        }
    }

    /// The primary default gateway and the first resolver in /etc/resolv.conf, which macOS
    /// keeps in step with its DNS configuration.
    pub(super) fn targets(&mut self) -> Vec<Spec> {
        let mut mib = [
            libc::CTL_NET,
            libc::PF_ROUTE,
            0,
            libc::AF_INET,
            libc::NET_RT_FLAGS,
            libc::RTF_GATEWAY,
        ];
        let mut out = Vec::new();
        let tunnel =
            |index: u16| index_name(index).is_some_and(|name| bsd::classify(&name, 0, false).1);
        if let Some(gateway) = table(&mut mib).and_then(|t| bsd::gateway(&t, tunnel)) {
            out.push(Spec {
                role: Role::Gateway,
                host: Host::Addr(gateway),
            });
        }
        if let Some(resolver) = read("/etc/resolv.conf").and_then(|t| probe::resolver(&t)) {
            out.push(Spec {
                role: Role::DnsResolver,
                host: Host::Addr(resolver),
            });
        }
        out
    }
}

fn read(path: &str) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(1 << 16)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// A whole sysctl table. The size is asked first; a table that grows in between is asked
/// again, at most three times.
fn table(mib: &mut [libc::c_int]) -> Option<Vec<u8>> {
    let count = libc::c_uint::try_from(mib.len()).ok()?;
    for _ in 0..3 {
        let mut size = 0usize;
        // SAFETY: a size query: the MIB is live for `count` entries, the output is null and
        // `size` is a valid out-pointer.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                count,
                ptr::null_mut(),
                &mut size,
                ptr::null_mut(),
                0,
            )
        };
        if rc != 0 || size > MAX_TABLE {
            return None;
        }
        let mut buffer = vec![
            0u8;
            size.saturating_add(size / 8)
                .saturating_add(512)
                .min(MAX_TABLE)
        ];
        let mut len = buffer.len();
        // SAFETY: the output buffer is writable for `len` bytes; the kernel writes at most that
        // and reports how many it wrote.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                count,
                buffer.as_mut_ptr().cast(),
                &mut len,
                ptr::null_mut(),
                0,
            )
        };
        if rc == 0 {
            buffer.truncate(len);
            return Some(buffer);
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::ENOMEM) {
            return None;
        }
    }
    None
}

/// The interface's name from its index. Names are driver names such as "en0".
fn index_name(index: u16) -> Option<String> {
    let mut name = [0 as c_char; libc::IF_NAMESIZE];
    // SAFETY: the buffer holds IF_NAMESIZE bytes, the most the call writes, NUL included.
    let found = unsafe { libc::if_indextoname(index.into(), name.as_mut_ptr()) };
    if found.is_null() {
        return None;
    }
    // SAFETY: on success the buffer holds a NUL-terminated name.
    let name = unsafe { CStr::from_ptr(name.as_ptr()) };
    clean(&name.to_string_lossy())
}

fn interfaces(wifi: Option<&str>) -> Vec<RawInterface> {
    let mut mib = [libc::CTL_NET, libc::PF_ROUTE, 0, 0, libc::NET_RT_IFLIST2, 0];
    let Some(bytes) = table(&mut mib) else {
        return Vec::new();
    };
    let running = libc::IFF_UP | libc::IFF_RUNNING;
    bsd::links(&bytes)
        .into_iter()
        .filter(|l| l.flags & running == running && l.flags & libc::IFF_LOOPBACK == 0)
        .filter_map(|link| {
            let name = index_name(link.index)?;
            let (media, virtual_) = bsd::classify(&name, link.if_type, wifi == Some(name.as_str()));
            // A virtual link that never carried a byte holds none of this machine's traffic.
            if virtual_ && link.counters.rx_bytes == 0 && link.counters.tx_bytes == 0 {
                return None;
            }
            Some(RawInterface {
                key: link.index.to_string(),
                name,
                media,
                virtual_,
                mtu: net::mtu(link.mtu.into()),
                link_bps: (link.baudrate > 0).then_some(link.baudrate),
                counters: link.counters,
                modulus: 0,
            })
        })
        .collect()
}

fn tcp() -> Option<super::net::RawTcp> {
    let mut buffer = vec![0u8; TCPSTAT_BUFFER];
    let mut len = buffer.len();
    // SAFETY: the name is NUL-terminated and the buffer writable for `len` bytes; the kernel
    // reports how many it wrote.
    let rc = unsafe {
        libc::sysctlbyname(
            c"net.inet.tcp.stats".as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut len,
            ptr::null_mut(),
            0,
        )
    };
    (rc == 0).then_some(())?;
    bsd::tcp(buffer.get(..len)?)
}

// ----- Wi-Fi -----

/// Signal and rate of the Wi-Fi interface, while associated. CoreWLAN reports only the
/// transmit rate.
fn wifi() -> Option<Wifi> {
    autoreleasepool(|_| {
        // SAFETY: the shared client is a process-wide object CoreWLAN creates on first use, and
        // every call below is a property read on a live object. None of them returns the
        // network name or the access point's address, which are never asked for.
        unsafe {
            let client = CWWiFiClient::sharedWiFiClient();
            let radio = client.interface()?;
            let interface = clean(&radio.interfaceName()?.to_string())?;
            let rssi = radio.rssiValue();
            let rate = radio.transmitRate();
            // Powered on but not associated.
            if rssi == 0 && rate <= 0. {
                return None;
            }
            let channel = radio.wlanChannel();
            Some(Wifi {
                interface,
                signal_dbm: i32::try_from(rssi)
                    .ok()
                    .filter(|dbm| (-120..0).contains(dbm)),
                quality_pct: None,
                rx_mbps: None,
                tx_mbps: (rate > 0.).then_some(rate as f32),
                channel: channel
                    .as_ref()
                    .and_then(|c| u32::try_from(c.channelNumber()).ok())
                    .filter(|c| (1..=233).contains(c)),
                band: channel.as_ref().and_then(|c| band(c.channelBand())),
                phy: phy(radio.activePHYMode()),
            })
        }
    })
}

fn band(band: CWChannelBand) -> Option<&'static str> {
    match band {
        CWChannelBand::Band2GHz => Some("2.4 GHz"),
        CWChannelBand::Band5GHz => Some("5 GHz"),
        CWChannelBand::Band6GHz => Some("6 GHz"),
        _ => None,
    }
}

fn phy(mode: CWPHYMode) -> Option<&'static str> {
    match mode {
        CWPHYMode::Mode11a => Some("802.11a"),
        CWPHYMode::Mode11b => Some("802.11b"),
        CWPHYMode::Mode11g => Some("802.11g"),
        CWPHYMode::Mode11n => Some("802.11n"),
        CWPHYMode::Mode11ac => Some("802.11ac"),
        CWPHYMode::Mode11ax => Some("802.11ax"),
        _ => None,
    }
}

// ----- Disks -----

/// An IOKit registry object, released on drop.
struct Object(mach_port_t);

impl Object {
    fn new(raw: mach_port_t) -> Option<Self> {
        (raw != 0).then_some(Self(raw))
    }

    fn property(&self, key: &'static str) -> Option<CFType> {
        let key = CFString::from_static_string(key);
        // SAFETY: a live registry entry and key. The result is a +1 CF object or null.
        let value = unsafe {
            IORegistryEntryCreateCFProperty(
                self.0,
                key.as_concrete_TypeRef(),
                kCFAllocatorDefault,
                0,
            )
        };
        // SAFETY: a non-null +1 object; CFType releases that reference.
        (!value.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(value) })
    }

    fn child(&self) -> Option<Self> {
        let mut child = 0;
        // SAFETY: a live entry, a static plane name and an out-pointer to a local. On success
        // the child carries a reference this value releases.
        let rc =
            unsafe { IORegistryEntryGetChildEntry(self.0, SERVICE_PLANE.as_ptr(), &mut child) };
        (rc == KERN_SUCCESS).then_some(())?;
        Self::new(child)
    }

    fn parent(&self) -> Option<Self> {
        let mut parent = 0;
        // SAFETY: as for `child`.
        let rc =
            unsafe { IORegistryEntryGetParentEntry(self.0, SERVICE_PLANE.as_ptr(), &mut parent) };
        (rc == KERN_SUCCESS).then_some(())?;
        Self::new(parent)
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: releases the one reference this value owns.
        unsafe {
            IOObjectRelease(self.0);
        }
    }
}

/// A value from a CF dictionary of string keys.
fn value(dict: &CFDictionary, key: &'static str) -> Option<CFType> {
    let key = CFString::from_static_string(key);
    let found = *dict.find(key.as_concrete_TypeRef().cast::<c_void>())?;
    // SAFETY: a non-null value owned by the live dictionary; the get rule adds the reference
    // that CFType releases.
    (!found.is_null()).then(|| unsafe { CFType::wrap_under_get_rule(found) })
}

fn number(dict: &CFDictionary, key: &'static str) -> Option<u64> {
    let n = value(dict, key)?.downcast::<CFNumber>()?.to_i64()?;
    u64::try_from(n).ok()
}

fn text(dict: &CFDictionary, key: &'static str) -> Option<String> {
    clean(&value(dict, key)?.downcast::<CFString>()?.to_string())
}

/// The bus a disk hangs off, from its protocol characteristics.
fn interconnect(name: &str) -> Option<&'static str> {
    Some(match name {
        "PCI-Express" | "PCI" => "PCIe",
        "Apple Fabric" => "Internal",
        "SATA" => "SATA",
        "USB" => "USB",
        "Thunderbolt" => "Thunderbolt",
        "SAS" => "SAS",
        "Virtual Interface" => "Virtual",
        "Secure Digital" => "SD",
        _ => return None,
    })
}

fn disks() -> Vec<RawDisk> {
    // SAFETY: a static NUL-terminated class name. The result is a +1 dictionary or null.
    let matching = unsafe { IOServiceMatching(c"IOBlockStorageDriver".as_ptr()) };
    if matching.is_null() {
        return Vec::new();
    }
    let mut iterator = 0;
    // SAFETY: port 0 selects the default main port. The call consumes the dictionary's
    // reference whatever it returns; the iterator is released by Object.
    let rc = unsafe { IOServiceGetMatchingServices(0, matching, &mut iterator) };
    let Some(iterator) = (rc == KERN_SUCCESS)
        .then(|| Object::new(iterator))
        .flatten()
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for _ in 0..MAX_DISKS {
        // SAFETY: a live iterator. Each object returned carries a reference Object releases.
        let Some(driver) = Object::new(unsafe { IOIteratorNext(iterator.0) }) else {
            break;
        };
        out.extend(disk(&driver));
    }
    out
}

/// One whole disk: the driver's statistics, its media's BSD name and its device's product
/// name. The device's serial number sits beside the product name and is never read.
fn disk(driver: &Object) -> Option<RawDisk> {
    let stats = driver.property("Statistics")?.downcast::<CFDictionary>()?;
    let media = driver.child()?;
    let whole = media
        .property("Whole")
        .and_then(|w| w.downcast::<CFBoolean>())
        .is_none_or(bool::from);
    if !whole {
        return None;
    }
    let name = clean(
        &media
            .property("BSD Name")?
            .downcast::<CFString>()?
            .to_string(),
    )?;
    let device = driver.parent();
    let characteristics = |key| device.as_ref()?.property(key)?.downcast::<CFDictionary>();
    let model = characteristics("Device Characteristics").and_then(|c| {
        let product = text(&c, "Product Name")?;
        Some(match text(&c, "Vendor Name") {
            Some(v)
                if !product
                    .to_ascii_lowercase()
                    .starts_with(&v.to_ascii_lowercase()) =>
            {
                format!("{v} {product}")
            }
            _ => product,
        })
    });
    let kind = characteristics("Protocol Characteristics")
        .and_then(|p| text(&p, "Physical Interconnect"))
        .and_then(|i| interconnect(&i));
    let micros = |key| number(&stats, key).map(|ns| ns / 1_000);
    Some(RawDisk {
        key: name.clone(),
        device: name,
        model,
        kind,
        read_bytes: number(&stats, "Bytes (Read)")?,
        write_bytes: number(&stats, "Bytes (Write)")?,
        reads: number(&stats, "Operations (Read)")?,
        writes: number(&stats, "Operations (Write)")?,
        read_us: micros("Total Time (Read)"),
        write_us: micros("Total Time (Write)"),
        // IOKit keeps no idle time or queue depth for block storage.
        busy_us: None,
        queue: None,
        ops_modulus: 0,
        // An APFS container is not an IOBlockStorageDriver, so no disk here sits on another.
        stacked: false,
    })
}

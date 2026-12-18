//! Windows counters, all readable without elevation: IP Helper for interfaces, TCP and probe
//! targets, the partition manager's disk performance counters, and the WLAN service for Wi-Fi
//! link quality. Some of these structures also hold physical addresses, network names, access
//! point addresses and serial numbers. Those fields are never read.
use std::ffi::c_void;
use std::fs::File;
use std::mem::{offset_of, size_of};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::windows::io::AsRawHandle;
use std::ptr::{self, NonNull};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_FRIENDLY_NAME,
    GAA_FLAG_SKIP_MULTICAST, GAA_FLAG_SKIP_UNICAST, GetAdaptersAddresses, GetIfTable2,
    GetTcpStatisticsEx, ICMP_ECHO_REPLY, ICMPV6_ECHO_REPLY_LH, IF_TYPE_ETHERNET_CSMACD,
    IF_TYPE_IEEE80211, IF_TYPE_PROP_VIRTUAL, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL,
    IF_TYPE_WWANPP, IF_TYPE_WWANPP2, IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_DNS_SERVER_ADDRESS_XP,
    IP_ADAPTER_GATEWAY_ADDRESS_LH, Icmp6CreateFile, Icmp6SendEcho2, IcmpCloseHandle,
    IcmpCreateFile, IcmpSendEcho2, MIB_IF_ROW2, MIB_IF_TABLE2, MIB_TCPSTATS_LH,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::NetworkManagement::WiFi::{
    WLAN_ASSOCIATION_ATTRIBUTES, WLAN_CONNECTION_ATTRIBUTES, WLAN_INTF_OPCODE,
    WLAN_OPCODE_VALUE_TYPE, wlan_intf_opcode_channel_number, wlan_intf_opcode_current_connection,
    wlan_intf_opcode_rssi,
};
#[cfg(test)]
use windows::Win32::Networking::WinSock::SOCKET_ADDRESS;
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN6};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE, STORAGE_DEVICE_DESCRIPTOR, StorageDeviceProperty,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{GUID, s, w};

use super::disk::RawDisk;
use super::net::{Counters, Media, RawInterface, RawTcp, Wifi};
use super::probe::{self, Host, Method, Outcome, Prober, Role, Spec};
use super::{REDISCOVER, Raw};
use crate::sensors::windows::nvme::{open_disk, query};

/// More rows than any real interface table holds. Bounds the slice over the OS table.
const MAX_ROWS: usize = 4_096;
/// `\\.\PhysicalDrive0` to `31`. Disk numbers can have gaps after a removal.
const MAX_DISKS: u32 = 32;
/// The adapter list normally fits in 15 KB; it is never allowed past 1 MB.
const ADAPTERS_START: usize = 16 * 1024;
const ADAPTERS_MAX: usize = 1024 * 1024;
/// More adapters than any machine has, Hyper-V, WSL, Docker and WAN miniports included.
const MAX_ADAPTERS: usize = 1_024;
/// More gateways or DNS servers than one adapter has.
const MAX_LIST: usize = 64;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
/// `InterfaceAndOperStatusFlags` bits.
const HARDWARE: u8 = 1;
const FILTER: u8 = 2;

/// Reads every counter the I/O view shows. Disk discovery and the WLAN session are kept between
/// samples; device handles are opened per sample so a removable disk can always be ejected.
#[derive(Default)]
pub(super) struct Collector {
    disks: Vec<DiskInfo>,
    found: Option<Instant>,
    wlan: Option<Wlan>,
    wlan_tried: Option<Instant>,
}

impl Collector {
    pub(super) fn collect(&mut self) -> Raw {
        let mut raw = Raw::default();
        let mut radios = Vec::new();
        if let Some(table) = IfTable::read() {
            for row in table.rows() {
                if let Some(iface) = interface(row) {
                    if iface.media == Media::Wifi && !iface.virtual_ {
                        radios.push(Radio {
                            guid: row.InterfaceGuid,
                            name: iface.name.clone(),
                            rx: speed(row.ReceiveLinkSpeed),
                            tx: speed(row.TransmitLinkSpeed),
                        });
                    }
                    raw.interfaces.push(iface);
                }
            }
        }
        raw.tcp = [AF_INET, AF_INET6]
            .into_iter()
            .filter_map(|family| tcp(u32::from(family.0)))
            .collect();
        raw.wifi = self.wifi(&radios);
        raw.disks = self.disks();
        raw
    }

    /// The default gateway and first DNS resolver of the preferred route's adapter.
    pub(super) fn targets(&mut self) -> Vec<Spec> {
        let Some(buffer) = adapters() else {
            return Vec::new();
        };
        let found = routes(&buffer);
        let mut specs = Vec::new();
        if let Some(gateway) = found.gateway {
            specs.push(Spec {
                role: Role::Gateway,
                host: Host::Addr(gateway),
            });
        }
        if let Some(resolver) = found.resolver {
            specs.push(Spec {
                role: Role::DnsResolver,
                host: Host::Addr(resolver),
            });
        }
        specs
    }

    fn wifi(&mut self, radios: &[Radio]) -> Vec<Wifi> {
        if radios.is_empty() {
            // No radio is up: release the WLAN session and its library.
            self.wlan = None;
            return Vec::new();
        }
        if self.wlan.is_none() && self.wlan_tried.is_none_or(|t| t.elapsed() >= REDISCOVER) {
            self.wlan_tried = Some(Instant::now());
            self.wlan = Wlan::open();
        }
        radios
            .iter()
            .map(|radio| {
                let mut wifi = self
                    .wlan
                    .as_ref()
                    .map(|wlan| wlan.link(&radio.guid))
                    .unwrap_or_default();
                wifi.interface = radio.name.clone();
                // Windows 11 24H2 and later refuse the connection attributes to apps without
                // location access. The interface's link speeds are the same PHY rates.
                wifi.rx_mbps = wifi.rx_mbps.or(radio.rx.map(mbps));
                wifi.tx_mbps = wifi.tx_mbps.or(radio.tx.map(mbps));
                wifi
            })
            .collect()
    }

    fn disks(&mut self) -> Vec<RawDisk> {
        if self.found.is_none_or(|t| t.elapsed() >= REDISCOVER) {
            self.found = Some(Instant::now());
            self.disks = (0..MAX_DISKS)
                .filter_map(|index| {
                    let file = open_disk(index)?;
                    performance(&file)?;
                    let mut bytes = [0u8; 1024];
                    let (model, kind) = query(&file, StorageDeviceProperty, &mut bytes)
                        .map(descriptor)
                        .unwrap_or_default();
                    Some(DiskInfo { index, model, kind })
                })
                .collect();
        }
        self.disks
            .iter()
            .filter_map(|info| {
                let perf = performance(&open_disk(info.index)?)?;
                Some(raw_disk(info, &perf))
            })
            .collect()
    }
}

fn mbps(bps: u64) -> f32 {
    (bps as f64 / 1e6) as f32
}

/// A link speed, or `None` when the driver reports none.
fn speed(bps: u64) -> Option<u64> {
    (bps != 0 && bps != u64::MAX).then_some(bps)
}

/// An interface table from `GetIfTable2`, freed on drop.
struct IfTable(NonNull<MIB_IF_TABLE2>);

impl IfTable {
    fn read() -> Option<Self> {
        let mut table = ptr::null_mut();
        // SAFETY: out-pointer to a local. On success the OS allocates the table; Drop frees it.
        let status = unsafe { GetIfTable2(&mut table) };
        if status.0 != 0 {
            return None;
        }
        NonNull::new(table).map(Self)
    }

    fn rows(&self) -> &[MIB_IF_ROW2] {
        let table = self.0.as_ptr();
        // SAFETY: the table is live until Drop. `NumEntries` rows follow contiguously from
        // `Table`, inside the one allocation the pointer came from; the count is also bounded.
        unsafe {
            let count = (*table).NumEntries as usize;
            std::slice::from_raw_parts(
                ptr::addr_of!((*table).Table).cast::<MIB_IF_ROW2>(),
                count.min(MAX_ROWS),
            )
        }
    }
}

impl Drop for IfTable {
    fn drop(&mut self) {
        // SAFETY: the table came from GetIfTable2 and is freed exactly once.
        unsafe { FreeMibTable(self.0.as_ptr().cast()) }
    }
}

/// How an interface is labelled, and whether it repeats traffic that a physical one carries.
fn media(if_type: u32, hardware: bool) -> (Media, bool) {
    match if_type {
        IF_TYPE_TUNNEL => (Media::Tunnel, true),
        IF_TYPE_PROP_VIRTUAL => (Media::Virtual, true),
        _ if !hardware => (Media::Virtual, true),
        IF_TYPE_ETHERNET_CSMACD => (Media::Ethernet, false),
        IF_TYPE_IEEE80211 => (Media::Wifi, false),
        IF_TYPE_WWANPP | IF_TYPE_WWANPP2 => (Media::Cellular, false),
        _ => (Media::Other, false),
    }
}

fn interface(row: &MIB_IF_ROW2) -> Option<RawInterface> {
    let flags = row.InterfaceAndOperStatusFlags._bitfield;
    if row.OperStatus != IfOperStatusUp
        || row.Type == IF_TYPE_SOFTWARE_LOOPBACK
        || flags & FILTER != 0
    {
        return None;
    }
    let hardware = flags & HARDWARE != 0;
    let link_bps = speed(row.ReceiveLinkSpeed).max(speed(row.TransmitLinkSpeed));
    // WAN miniports report no link, and a virtual switch's own port never carries a byte.
    // Neither holds traffic of this machine. A virtual adapter that starts carrying some appears.
    if !hardware && (link_bps.is_none() || row.InOctets == 0 && row.OutOctets == 0) {
        return None;
    }
    let (media, virtual_) = media(row.Type, hardware);
    Some(RawInterface {
        key: row.InterfaceIndex.to_string(),
        name: wide(&row.Alias)?,
        media,
        virtual_,
        mtu: super::net::mtu(row.Mtu.into()),
        link_bps,
        counters: Counters {
            rx_bytes: row.InOctets,
            tx_bytes: row.OutOctets,
            rx_packets: row.InUcastPkts.saturating_add(row.InNUcastPkts),
            tx_packets: row.OutUcastPkts.saturating_add(row.OutNUcastPkts),
            rx_errors: row.InErrors,
            tx_errors: row.OutErrors,
            rx_drops: row.InDiscards,
            tx_drops: row.OutDiscards,
        },
        modulus: 0,
    })
}

/// A NUL-terminated UTF-16 name, cleaned of control and direction characters.
fn wide(chars: &[u16]) -> Option<String> {
    let end = chars.iter().position(|&c| c == 0).unwrap_or(chars.len());
    crate::hardware::clean(&String::from_utf16_lossy(chars.get(..end)?))
}

fn tcp(family: u32) -> Option<RawTcp> {
    // SAFETY: MIB_TCPSTATS_LH is plain integers and an integer union; all-zero is valid.
    let mut stats: MIB_TCPSTATS_LH = unsafe { std::mem::zeroed() };
    // SAFETY: out-pointer to a local of the documented type.
    if unsafe { GetTcpStatisticsEx(&mut stats, family) } != 0 {
        return None;
    }
    Some(RawTcp {
        out_segs: stats.dwOutSegs.into(),
        retrans_segs: stats.dwRetransSegs.into(),
        out_rsts: Some(stats.dwOutRsts.into()),
        estab_resets: stats.dwEstabResets.into(),
        attempt_fails: stats.dwAttemptFails.into(),
        modulus: 1 << 32,
    })
}

// ----- Disks -----

struct DiskInfo {
    index: u32,
    model: Option<String>,
    kind: Option<&'static str>,
}

fn performance(file: &File) -> Option<DISK_PERFORMANCE> {
    let mut perf = DISK_PERFORMANCE::default();
    let mut returned = 0u32;
    // SAFETY: synchronous query with no input. The output is a local of the documented type
    // and size; the handle lives through the call.
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            IOCTL_DISK_PERFORMANCE,
            None,
            0,
            Some(ptr::from_mut(&mut perf).cast()),
            size_of::<DISK_PERFORMANCE>() as u32,
            Some(&mut returned),
            None,
        )
    }
    .ok()?;
    (returned as usize >= size_of::<DISK_PERFORMANCE>()).then_some(perf)
}

/// Cumulative counters. Times are in 100 ns units; `QueryTime - IdleTime` grows by the time
/// the disk was busy.
fn raw_disk(info: &DiskInfo, perf: &DISK_PERFORMANCE) -> RawDisk {
    let unsigned = |v: i64| u64::try_from(v).ok();
    let micros = |v: i64| unsigned(v).map(|v| v / 10);
    RawDisk {
        key: format!("PhysicalDrive{}", info.index),
        device: format!("Disk {}", info.index),
        model: info.model.clone(),
        kind: info.kind,
        read_bytes: unsigned(perf.BytesRead).unwrap_or(0),
        write_bytes: unsigned(perf.BytesWritten).unwrap_or(0),
        reads: perf.ReadCount.into(),
        writes: perf.WriteCount.into(),
        read_us: micros(perf.ReadTime),
        write_us: micros(perf.WriteTime),
        busy_us: perf.QueryTime.checked_sub(perf.IdleTime).and_then(micros),
        queue: Some(perf.QueueDepth),
        ops_modulus: 1 << 32,
        // Storage Spaces pools hide their member disks, so no disk here sits on another.
        stacked: false,
    }
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    Some(u32::from_le_bytes(bytes.get(offset..end)?.try_into().ok()?))
}

/// An ASCII string at `offset` in a descriptor, ending at NUL or the end of the data.
fn ascii_at(bytes: &[u8], offset: u32) -> Option<String> {
    if offset == 0 {
        return None;
    }
    let tail = bytes.get(offset as usize..)?;
    let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
    crate::hardware::clean(&String::from_utf8_lossy(tail.get(..end)?))
}

/// The model and bus from a `STORAGE_DEVICE_DESCRIPTOR`. The serial number offset is never read.
fn descriptor(bytes: &[u8]) -> (Option<String>, Option<&'static str>) {
    let vendor = u32_at(bytes, offset_of!(STORAGE_DEVICE_DESCRIPTOR, VendorIdOffset))
        .and_then(|o| ascii_at(bytes, o));
    let product = u32_at(
        bytes,
        offset_of!(STORAGE_DEVICE_DESCRIPTOR, ProductIdOffset),
    )
    .and_then(|o| ascii_at(bytes, o));
    let model = match (vendor, product) {
        (Some(v), Some(p)) if !p.to_ascii_lowercase().starts_with(&v.to_ascii_lowercase()) => {
            Some(format!("{v} {p}"))
        }
        (_, Some(p)) => Some(p),
        (v, None) => v,
    };
    let kind = u32_at(bytes, offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType)).and_then(bus);
    (model, kind)
}

/// `STORAGE_BUS_TYPE` values.
fn bus(value: u32) -> Option<&'static str> {
    Some(match value {
        1 => "SCSI",
        3 | 11 => "SATA",
        7 => "USB",
        8 => "RAID",
        9 => "iSCSI",
        10 => "SAS",
        12 => "SD",
        13 => "MMC",
        14 | 15 => "Virtual",
        16 => "Storage Spaces",
        17 => "NVMe",
        19 => "UFS",
        _ => return None,
    })
}

// ----- Probe targets -----

/// What the adapter list says about the preferred route. Never shown or exported.
#[derive(Debug, Default, PartialEq)]
struct Routes {
    gateway: Option<IpAddr>,
    resolver: Option<IpAddr>,
}

/// `GetAdaptersAddresses` without unicast, anycast or multicast addresses: only gateways and
/// DNS servers are wanted. The buffer is 8-byte aligned for the structures inside it.
fn adapters() -> Option<Vec<u64>> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS
        | GAA_FLAG_SKIP_UNICAST
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_FRIENDLY_NAME;
    let mut bytes = ADAPTERS_START;
    for _ in 0..3 {
        let mut buffer = vec![0u64; bytes.div_ceil(8)];
        let mut size = u32::try_from(buffer.len().checked_mul(8)?).ok()?;
        // SAFETY: the buffer is writable for `size` bytes and 8-byte aligned; the OS fills it
        // or reports the size it needs.
        let status = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC.0),
                flags,
                None,
                Some(buffer.as_mut_ptr().cast()),
                &mut size,
            )
        };
        match status {
            0 => return Some(buffer),
            ERROR_BUFFER_OVERFLOW if (size as usize) <= ADAPTERS_MAX => {
                bytes = (size as usize).max(bytes.saturating_add(1024));
            }
            _ => return None,
        }
    }
    None
}

/// True when a `T` at `p` lies wholly inside `buffer` and is aligned for `T`.
fn within<T>(buffer: &[u64], p: *const T) -> bool {
    let start = buffer.as_ptr() as usize;
    let end = start.saturating_add(buffer.len().saturating_mul(8));
    let at = p as usize;
    !p.is_null()
        && at >= start
        && at.checked_add(size_of::<T>()).is_some_and(|e| e <= end)
        && at.is_multiple_of(align_of::<T>())
}

/// A socket address the OS wrote into `buffer`, if it lies inside it.
fn socket_address(buffer: &[u64], p: *const u8, len: i32) -> Option<IpAddr> {
    let len = usize::try_from(len).ok()?;
    let start = buffer.as_ptr() as usize;
    let end = start.checked_add(buffer.len().checked_mul(8)?)?;
    let at = p as usize;
    if p.is_null() || at < start || at.checked_add(len)? > end {
        return None;
    }
    // SAFETY: the `len` bytes at `p` were just shown to lie inside `buffer`, which is live.
    sockaddr(unsafe { std::slice::from_raw_parts(p, len) })
}

/// An IPv4 or IPv6 socket address. IPv6 link-local addresses need a scope and are skipped.
fn sockaddr(bytes: &[u8]) -> Option<IpAddr> {
    let family = u16::from_le_bytes(bytes.get(0..2)?.try_into().ok()?);
    if family == AF_INET.0 {
        let octets: [u8; 4] = bytes.get(4..8)?.try_into().ok()?;
        Some(IpAddr::V4(Ipv4Addr::from(octets)))
    } else if family == AF_INET6.0 {
        let octets: [u8; 16] = bytes.get(8..24)?.try_into().ok()?;
        Some(IpAddr::V6(Ipv6Addr::from(octets)))
    } else {
        None
    }
}

/// An address worth probing: unicast and reachable without a scope. Windows also lists the
/// obsolete `fec0:0:0:ffff::` resolvers on adapters with no IPv6 DNS.
fn usable(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(a) => !(a.is_unspecified() || a.is_loopback() || a.is_multicast()),
        IpAddr::V6(a) => {
            let first = a.segments()[0];
            !(a.is_unspecified()
                || a.is_loopback()
                || a.is_multicast()
                || first & 0xffc0 == 0xfe80
                || first & 0xffc0 == 0xfec0)
        }
    }
}

/// IPv4 first: every probe method supports it, and it is what most networks route.
fn prefer(found: &[IpAddr]) -> Option<IpAddr> {
    found
        .iter()
        .find(|a| a.is_ipv4())
        .or(found.first())
        .copied()
}

/// Walks the adapter list. The resolver comes from the up adapter with a gateway and the lowest
/// IPv4 metric: the one the machine's lookups use. The gateway skips VPN and tunnel adapters when
/// another has one, because a tunnel's next hop is often virtual and never answers; the local
/// router's round trip is the one worth watching.
fn routes(buffer: &[u64]) -> Routes {
    let mut best: Option<(u32, Routes)> = None;
    let mut local: Option<(u32, IpAddr)> = None;
    let mut fallback_resolver = None;
    let mut adapter = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    for _ in 0..MAX_ADAPTERS {
        if !within(buffer, adapter) {
            break;
        }
        // SAFETY: the whole structure lies inside the live buffer (checked above). Fields are
        // copied out one at a time; no reference into the buffer outlives this block.
        let (next, up, if_type, metric, mut gateway, mut dns) = unsafe {
            (
                ptr::read(ptr::addr_of!((*adapter).Next)),
                ptr::read(ptr::addr_of!((*adapter).OperStatus)) == IfOperStatusUp,
                ptr::read(ptr::addr_of!((*adapter).IfType)),
                ptr::read(ptr::addr_of!((*adapter).Ipv4Metric)),
                ptr::read(ptr::addr_of!((*adapter).FirstGatewayAddress)).cast_const(),
                ptr::read(ptr::addr_of!((*adapter).FirstDnsServerAddress)).cast_const(),
            )
        };
        if up && if_type != IF_TYPE_SOFTWARE_LOOPBACK {
            let mut gateways = Vec::new();
            for _ in 0..MAX_LIST {
                if !within::<IP_ADAPTER_GATEWAY_ADDRESS_LH>(buffer, gateway) {
                    break;
                }
                // SAFETY: the node lies inside the live buffer (checked above).
                let (next, address) = unsafe {
                    (
                        ptr::read(ptr::addr_of!((*gateway).Next)).cast_const(),
                        ptr::read(ptr::addr_of!((*gateway).Address)),
                    )
                };
                gateways.extend(
                    socket_address(
                        buffer,
                        address.lpSockaddr.cast_const().cast(),
                        address.iSockaddrLength,
                    )
                    .filter(|a| usable(*a)),
                );
                gateway = next;
            }
            let mut resolvers = Vec::new();
            for _ in 0..MAX_LIST {
                if !within::<IP_ADAPTER_DNS_SERVER_ADDRESS_XP>(buffer, dns) {
                    break;
                }
                // SAFETY: the node lies inside the live buffer (checked above).
                let (next, address) = unsafe {
                    (
                        ptr::read(ptr::addr_of!((*dns).Next)).cast_const(),
                        ptr::read(ptr::addr_of!((*dns).Address)),
                    )
                };
                resolvers.extend(
                    socket_address(
                        buffer,
                        address.lpSockaddr.cast_const().cast(),
                        address.iSockaddrLength,
                    )
                    .filter(|a| usable(*a)),
                );
                dns = next;
            }
            let routes = Routes {
                gateway: prefer(&gateways),
                resolver: resolvers.first().copied(),
            };
            fallback_resolver = fallback_resolver.or(routes.resolver);
            let tunnel = matches!(if_type, IF_TYPE_PROP_VIRTUAL | IF_TYPE_TUNNEL);
            if let Some(gateway) = routes.gateway
                && !tunnel
                && local.is_none_or(|(m, _)| metric < m)
            {
                local = Some((metric, gateway));
            }
            if routes.gateway.is_some() && best.as_ref().is_none_or(|(m, _)| metric < *m) {
                best = Some((metric, routes));
            }
        }
        adapter = next.cast_const();
    }
    let mut routes = best.map(|(_, r)| r).unwrap_or_default();
    routes.gateway = local.map(|(_, g)| g).or(routes.gateway);
    routes.resolver = routes.resolver.or(fallback_resolver);
    routes
}

// ----- Wi-Fi -----

struct Radio {
    guid: GUID,
    name: String,
    rx: Option<u64>,
    tx: Option<u64>,
}

type OpenHandle = unsafe extern "system" fn(u32, *const c_void, *mut u32, *mut HANDLE) -> u32;
type CloseHandle = unsafe extern "system" fn(HANDLE, *const c_void) -> u32;
type QueryInterface = unsafe extern "system" fn(
    HANDLE,
    *const GUID,
    WLAN_INTF_OPCODE,
    *const c_void,
    *mut u32,
    *mut *mut c_void,
    *mut WLAN_OPCODE_VALUE_TYPE,
) -> u32;
type FreeMemory = unsafe extern "system" fn(*const c_void);

/// `wlanapi.dll`, loaded only on machines with a Wi-Fi interface up. Linking it statically
/// would stop Hogwatch from starting where the WLAN feature is not installed.
struct Module(HMODULE);

impl Drop for Module {
    fn drop(&mut self) {
        // SAFETY: release the one reference this value owns; nothing from it is used after.
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}

/// A WLAN client session. Field order matters: the handle is closed in Drop, then the module
/// is released.
struct Wlan {
    handle: HANDLE,
    close: CloseHandle,
    query: QueryInterface,
    free: FreeMemory,
    _module: Module,
}

impl Wlan {
    fn open() -> Option<Self> {
        // SAFETY: a fixed system DLL name, searched only in the system directory.
        let module = Module(unsafe {
            LoadLibraryExW(w!("wlanapi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?
        });
        // SAFETY: each export is looked up by its documented name and given its documented
        // signature; the module stays loaded for as long as the pointers are kept.
        let (open, close, query, free) = unsafe {
            (
                std::mem::transmute::<unsafe extern "system" fn() -> isize, OpenHandle>(
                    GetProcAddress(module.0, s!("WlanOpenHandle"))?,
                ),
                std::mem::transmute::<unsafe extern "system" fn() -> isize, CloseHandle>(
                    GetProcAddress(module.0, s!("WlanCloseHandle"))?,
                ),
                std::mem::transmute::<unsafe extern "system" fn() -> isize, QueryInterface>(
                    GetProcAddress(module.0, s!("WlanQueryInterface"))?,
                ),
                std::mem::transmute::<unsafe extern "system" fn() -> isize, FreeMemory>(
                    GetProcAddress(module.0, s!("WlanFreeMemory"))?,
                ),
            )
        };
        let mut version = 0u32;
        let mut handle = HANDLE::default();
        // SAFETY: client version 2 (Vista and later); out-pointers to locals.
        if unsafe { open(2, ptr::null(), &mut version, &mut handle) } != 0 {
            return None;
        }
        Some(Self {
            handle,
            close,
            query,
            free,
            _module: module,
        })
    }

    fn query(&self, guid: &GUID, opcode: WLAN_INTF_OPCODE) -> Option<WlanMemory<'_>> {
        let mut size = 0u32;
        let mut data = ptr::null_mut();
        let mut kind = WLAN_OPCODE_VALUE_TYPE::default();
        // SAFETY: live session handle, a GUID that outlives the call and out-pointers to
        // locals. On success the service allocates `data`, which WlanMemory frees.
        let status = unsafe {
            (self.query)(
                self.handle,
                guid,
                opcode,
                ptr::null(),
                &mut size,
                &mut data,
                &mut kind,
            )
        };
        let data = NonNull::new(data)?;
        let memory = WlanMemory {
            data,
            size: size as usize,
            wlan: self,
        };
        (status == 0).then_some(memory)
    }

    /// Signal, rates, channel and PHY of one radio. Network names and access point addresses
    /// sit in the same structure and are never read.
    fn link(&self, guid: &GUID) -> Wifi {
        let mut wifi = Wifi::default();
        if let Some(memory) = self.query(guid, wlan_intf_opcode_current_connection) {
            let base = offset_of!(WLAN_CONNECTION_ATTRIBUTES, wlanAssociationAttributes);
            let field = |offset| memory.u32_at(base + offset);
            wifi.quality_pct = field(offset_of!(WLAN_ASSOCIATION_ATTRIBUTES, wlanSignalQuality))
                .filter(|q| *q <= 100);
            wifi.rx_mbps = field(offset_of!(WLAN_ASSOCIATION_ATTRIBUTES, ulRxRate))
                .filter(|r| *r > 0)
                .map(|kbps| kbps as f32 / 1000.);
            wifi.tx_mbps = field(offset_of!(WLAN_ASSOCIATION_ATTRIBUTES, ulTxRate))
                .filter(|r| *r > 0)
                .map(|kbps| kbps as f32 / 1000.);
            wifi.phy = field(offset_of!(WLAN_ASSOCIATION_ATTRIBUTES, dot11PhyType)).and_then(phy);
        }
        wifi.signal_dbm = self
            .query(guid, wlan_intf_opcode_rssi)
            .and_then(|m| m.u32_at(0))
            .map(|v| v as i32)
            .filter(|dbm| (-120..0).contains(dbm));
        wifi.channel = self
            .query(guid, wlan_intf_opcode_channel_number)
            .and_then(|m| m.u32_at(0))
            .filter(|c| (1..=233).contains(c));
        wifi.band = band(wifi.channel, wifi.phy);
        wifi
    }
}

impl Drop for Wlan {
    fn drop(&mut self) {
        // SAFETY: the handle came from WlanOpenHandle and is closed exactly once, while the
        // module is still loaded.
        unsafe {
            let _ = (self.close)(self.handle, ptr::null());
        }
    }
}

/// Memory the WLAN service allocated, freed on drop.
struct WlanMemory<'a> {
    data: NonNull<c_void>,
    size: usize,
    wlan: &'a Wlan,
}

impl WlanMemory<'_> {
    fn u32_at(&self, offset: usize) -> Option<u32> {
        if offset.checked_add(4)? > self.size {
            return None;
        }
        // SAFETY: the service returned `size` readable bytes at `data`, and `offset + 4` is
        // within them. Read unaligned so no layout is assumed.
        Some(unsafe {
            ptr::read_unaligned(self.data.as_ptr().cast::<u8>().add(offset).cast::<u32>())
        })
    }
}

impl Drop for WlanMemory<'_> {
    fn drop(&mut self) {
        // SAFETY: the memory came from WlanQueryInterface and is freed once, while the
        // session that allocated it is alive (it is borrowed).
        unsafe { (self.wlan.free)(self.data.as_ptr()) }
    }
}

/// `DOT11_PHY_TYPE` values.
fn phy(value: u32) -> Option<&'static str> {
    Some(match value {
        4 => "802.11a",
        5 => "802.11b",
        6 => "802.11g",
        7 => "802.11n",
        8 => "802.11ac",
        9 => "802.11ad",
        10 => "802.11ax",
        11 => "802.11be",
        _ => return None,
    })
}

/// The band, when the channel and PHY settle it. Channels 1 to 233 also exist at 6 GHz, which
/// only 802.11ax and 802.11be use, so those are left unknown.
fn band(channel: Option<u32>, phy: Option<&str>) -> Option<&'static str> {
    let six_ghz_possible = !matches!(
        phy?,
        "802.11a" | "802.11b" | "802.11g" | "802.11n" | "802.11ac"
    );
    match channel? {
        _ if six_ghz_possible => None,
        1..=14 => Some("2.4 GHz"),
        32..=177 => Some("5 GHz"),
        _ => None,
    }
}

// ----- Probes -----

/// An ICMP echo handle, closed on drop.
struct IcmpHandle(HANDLE);

// SAFETY: an ICMP helper handle is a process-wide kernel handle with no thread affinity. Each
// probe thread owns its own, so it is never used from two threads at once.
unsafe impl Send for IcmpHandle {}

impl Drop for IcmpHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from IcmpCreateFile or Icmp6CreateFile and is closed once.
        unsafe {
            let _ = IcmpCloseHandle(self.0);
        }
    }
}

/// Echo requests through the ICMP helper API, which needs no elevation. Falls back to a TCP
/// handshake if the helper can't be opened.
#[derive(Default)]
pub(super) struct Icmp {
    v4: Option<IcmpHandle>,
    v6: Option<IcmpHandle>,
    tcp: bool,
}

/// Room for one reply, the echoed payload, an ICMP error and the I/O status block.
type ReplyBuffer = [u64; 64];
const PAYLOAD: [u8; probe::PAYLOAD] = *b"hogwatch latency probe 32 bytes.";

impl Prober for Icmp {
    fn probe(&mut self, addr: IpAddr, port: u16, timeout: Duration) -> Outcome {
        let ms = timeout.as_millis().clamp(1, 1_000) as u32;
        let outcome = match addr {
            IpAddr::V4(a) => {
                if self.v4.is_none() {
                    // SAFETY: no arguments; the handle is owned by IcmpHandle.
                    self.v4 = unsafe { IcmpCreateFile() }.ok().map(IcmpHandle);
                }
                self.v4.as_ref().map(|h| echo4(h, a, ms))
            }
            IpAddr::V6(a) => {
                if self.v6.is_none() {
                    // SAFETY: no arguments; the handle is owned by IcmpHandle.
                    self.v6 = unsafe { Icmp6CreateFile() }.ok().map(IcmpHandle);
                }
                self.v6.as_ref().map(|h| echo6(h, a, ms))
            }
        };
        self.tcp = outcome.is_none();
        outcome.unwrap_or_else(|| probe::tcp(addr, port, timeout))
    }

    fn method(&self) -> Method {
        if self.tcp { Method::Tcp } else { Method::Icmp }
    }
}

// `reply_u32` reads fields that sit inside one 8-byte word.
const _: () = assert!(offset_of!(ICMP_ECHO_REPLY, Status) % 8 <= 4);
const _: () = assert!(offset_of!(ICMP_ECHO_REPLY, Address) % 8 <= 4);
const _: () = assert!(offset_of!(ICMPV6_ECHO_REPLY_LH, Status) % 8 <= 4);

/// A 4-byte-aligned field of the reply buffer.
fn reply_u32(reply: &ReplyBuffer, offset: usize) -> Option<u32> {
    let word = reply.get(offset / 8)?.to_ne_bytes();
    let at = offset % 8;
    Some(u32::from_ne_bytes(
        word.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn echo4(handle: &IcmpHandle, addr: Ipv4Addr, ms: u32) -> Outcome {
    let mut reply: ReplyBuffer = [0; 64];
    let start = Instant::now();
    // SAFETY: synchronous echo (no event or APC). Payload and reply buffers are locals that
    // outlive the call, with their true sizes.
    let replies = unsafe {
        IcmpSendEcho2(
            handle.0,
            None,
            None,
            None,
            u32::from_ne_bytes(addr.octets()),
            PAYLOAD.as_ptr().cast(),
            PAYLOAD.len() as u16,
            None,
            reply.as_mut_ptr().cast(),
            size_of::<ReplyBuffer>() as u32,
            ms,
        )
    };
    let elapsed = start.elapsed();
    let status = reply_u32(&reply, offset_of!(ICMP_ECHO_REPLY, Status));
    let from = reply_u32(&reply, offset_of!(ICMP_ECHO_REPLY, Address));
    // Status 0 is an echo reply; anything else (unreachable, TTL expired) is a loss.
    if replies > 0 && status == Some(0) && from == Some(u32::from_ne_bytes(addr.octets())) {
        Outcome::Reply(elapsed)
    } else {
        Outcome::Lost
    }
}

fn echo6(handle: &IcmpHandle, addr: Ipv6Addr, ms: u32) -> Outcome {
    let mut reply: ReplyBuffer = [0; 64];
    // The unspecified source address lets the stack choose a route.
    let source = SOCKADDR_IN6 {
        sin6_family: AF_INET6,
        ..Default::default()
    };
    let mut dest = source;
    dest.sin6_addr.u.Byte = addr.octets();
    let start = Instant::now();
    // SAFETY: synchronous echo (no event or APC). Addresses, payload and reply buffer are
    // locals that outlive the call, with their true sizes.
    let replies = unsafe {
        Icmp6SendEcho2(
            handle.0,
            None,
            None,
            None,
            &source,
            &dest,
            PAYLOAD.as_ptr().cast(),
            PAYLOAD.len() as u16,
            None,
            reply.as_mut_ptr().cast(),
            size_of::<ReplyBuffer>() as u32,
            ms,
        )
    };
    let elapsed = start.elapsed();
    let status = reply_u32(&reply, offset_of!(ICMPV6_ECHO_REPLY_LH, Status));
    if replies > 0 && status == Some(0) {
        Outcome::Reply(elapsed)
    } else {
        Outcome::Lost
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_marks_tunnels_and_software_adapters_virtual() {
        assert_eq!(
            media(IF_TYPE_ETHERNET_CSMACD, true),
            (Media::Ethernet, false)
        );
        assert_eq!(media(IF_TYPE_IEEE80211, true), (Media::Wifi, false));
        assert_eq!(media(IF_TYPE_WWANPP2, true), (Media::Cellular, false));
        // A Hyper-V or VMware adapter is Ethernet in type but carries no wire of its own.
        assert_eq!(
            media(IF_TYPE_ETHERNET_CSMACD, false),
            (Media::Virtual, true)
        );
        assert_eq!(media(IF_TYPE_TUNNEL, false), (Media::Tunnel, true));
        assert_eq!(media(IF_TYPE_PROP_VIRTUAL, false), (Media::Virtual, true));
        assert_eq!(speed(u64::MAX), None);
        assert_eq!(speed(0), None);
    }

    fn descriptor_bytes(serial: &str) -> Vec<u8> {
        let mut bytes = vec![0u8; 200];
        let put = |bytes: &mut Vec<u8>, field: usize, value: u32| {
            bytes[field..field + 4].copy_from_slice(&value.to_le_bytes());
        };
        put(
            &mut bytes,
            offset_of!(STORAGE_DEVICE_DESCRIPTOR, VendorIdOffset),
            64,
        );
        put(
            &mut bytes,
            offset_of!(STORAGE_DEVICE_DESCRIPTOR, ProductIdOffset),
            80,
        );
        put(
            &mut bytes,
            offset_of!(STORAGE_DEVICE_DESCRIPTOR, SerialNumberOffset),
            120,
        );
        put(
            &mut bytes,
            offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType),
            17,
        );
        bytes[64..68].copy_from_slice(b"ACME");
        bytes[80..96].copy_from_slice(b"Fast SSD 2TB    ");
        bytes[120..120 + serial.len()].copy_from_slice(serial.as_bytes());
        bytes
    }

    #[test]
    fn the_disk_model_comes_from_vendor_and_product_never_the_serial() {
        let bytes = descriptor_bytes("S3RIAL-0001");
        assert_eq!(
            descriptor(&bytes),
            (Some("ACME Fast SSD 2TB".into()), Some("NVMe"))
        );
        // A product that already names its vendor is not repeated.
        let mut bytes = bytes;
        bytes[80..96].copy_from_slice(b"ACME Fast SSD\0\0\0");
        assert_eq!(descriptor(&bytes).0.as_deref(), Some("ACME Fast SSD"));
        // Offsets past the data, a truncated descriptor and empty data give nothing.
        let mut bad = descriptor_bytes("X");
        let field = offset_of!(STORAGE_DEVICE_DESCRIPTOR, ProductIdOffset);
        bad[field..field + 4].copy_from_slice(&5000u32.to_le_bytes());
        assert_eq!(descriptor(&bad).0.as_deref(), Some("ACME"));
        assert_eq!(descriptor(&bad[..20]), (None, None));
        assert_eq!(descriptor(&[]), (None, None));
    }

    #[test]
    fn disk_times_become_microseconds_and_busy_time() {
        let perf = DISK_PERFORMANCE {
            BytesRead: 4096,
            BytesWritten: -1,
            ReadTime: 50,
            WriteTime: 0,
            IdleTime: 900,
            ReadCount: 1,
            QueryTime: 1_000,
            QueueDepth: 2,
            ..Default::default()
        };
        let info = DiskInfo {
            index: 3,
            model: None,
            kind: Some("SATA"),
        };
        let raw = raw_disk(&info, &perf);
        assert_eq!(raw.device, "Disk 3");
        assert_eq!((raw.read_bytes, raw.write_bytes), (4096, 0));
        assert_eq!(raw.read_us, Some(5));
        assert_eq!(raw.busy_us, Some(10));
        assert_eq!(raw.queue, Some(2));
        assert_eq!(raw.ops_modulus, 1 << 32);
    }

    #[test]
    fn socket_addresses_and_usable_targets() {
        let mut v4 = [0u8; 16];
        v4[0..2].copy_from_slice(&AF_INET.0.to_le_bytes());
        v4[4..8].copy_from_slice(&[192, 0, 2, 1]);
        assert_eq!(sockaddr(&v4), Some(IpAddr::from([192, 0, 2, 1])));
        let mut v6 = [0u8; 28];
        v6[0..2].copy_from_slice(&AF_INET6.0.to_le_bytes());
        v6[8..24].copy_from_slice(&"2001:db8::1".parse::<Ipv6Addr>().unwrap().octets());
        assert_eq!(sockaddr(&v6), "2001:db8::1".parse().ok());
        assert_eq!(sockaddr(&v6[..20]), None, "truncated");
        assert_eq!(sockaddr(&[]), None);
        assert_eq!(sockaddr(&[9, 0, 0, 0, 0, 0, 0, 0]), None, "unknown family");
        for bad in [
            "0.0.0.0",
            "127.0.0.1",
            "fe80::1",
            "fec0:0:0:ffff::1",
            "ff02::1",
        ] {
            assert!(!usable(bad.parse().unwrap()), "{bad}");
        }
        assert!(usable("192.0.2.1".parse().unwrap()));
        assert!(usable("2001:db8::53".parse().unwrap()));
        let found = ["2001:db8::1".parse().unwrap(), "192.0.2.1".parse().unwrap()];
        assert_eq!(prefer(&found), Some(found[1]));
    }

    #[test]
    fn pointers_outside_the_adapter_buffer_are_refused() {
        let buffer = vec![0u64; 4];
        let base = buffer.as_ptr().cast::<u8>();
        assert!(within(&buffer, base.cast::<u64>()));
        assert!(!within(&buffer, ptr::null::<u64>()));
        // SAFETY: test-only pointer arithmetic; the pointers are compared, never read.
        let (last, past) = unsafe { (base.add(24).cast::<u64>(), base.add(28).cast::<u64>()) };
        assert!(within(&buffer, last));
        assert!(!within(&buffer, past), "runs past the end");
        assert_eq!(socket_address(&buffer, base, 64), None);
        assert_eq!(socket_address(&buffer, base, -1), None);
        // An adapter list with no adapters gives no targets.
        assert_eq!(routes(&[]), Routes::default());
    }

    /// Builds an adapter list the way GetAdaptersAddresses lays one out: structures and
    /// socket addresses in one buffer, linked by pointers into it.
    fn adapter_list(adapters: &[(u32, u32, [u8; 4], [u8; 4])], next_outside: bool) -> Vec<u64> {
        use std::mem::zeroed;
        use windows::Win32::Networking::WinSock::SOCKADDR;
        let a = size_of::<IP_ADAPTER_ADDRESSES_LH>().next_multiple_of(8);
        let g = size_of::<IP_ADAPTER_GATEWAY_ADDRESS_LH>().next_multiple_of(8);
        let d = size_of::<IP_ADAPTER_DNS_SERVER_ADDRESS_XP>().next_multiple_of(8);
        let per = a + g + d + 32;
        let mut buffer = vec![0u64; (per * adapters.len()).div_ceil(8)];
        let base = buffer.as_mut_ptr().cast::<u8>();
        for (i, (if_type, metric, gateway, dns)) in adapters.iter().enumerate() {
            let at = per * i;
            // SAFETY: test-only writes, each wholly inside the buffer and 8-byte aligned.
            unsafe {
                let sockaddr = |offset: usize, addr: [u8; 4]| {
                    let p = base.add(offset);
                    p.cast::<u16>().write(AF_INET.0);
                    p.add(4).copy_from(addr.as_ptr(), 4);
                    SOCKET_ADDRESS {
                        lpSockaddr: p.cast::<SOCKADDR>(),
                        iSockaddrLength: 16,
                    }
                };
                let mut gw: IP_ADAPTER_GATEWAY_ADDRESS_LH = zeroed();
                gw.Address = sockaddr(at + a + g + d, *gateway);
                base.add(at + a)
                    .cast::<IP_ADAPTER_GATEWAY_ADDRESS_LH>()
                    .write(gw);
                let mut server: IP_ADAPTER_DNS_SERVER_ADDRESS_XP = zeroed();
                server.Address = sockaddr(at + a + g + d + 16, *dns);
                base.add(at + a + g)
                    .cast::<IP_ADAPTER_DNS_SERVER_ADDRESS_XP>()
                    .write(server);
                let mut adapter: IP_ADAPTER_ADDRESSES_LH = zeroed();
                adapter.OperStatus = IfOperStatusUp;
                adapter.IfType = *if_type;
                adapter.Ipv4Metric = *metric;
                adapter.FirstGatewayAddress = base.add(at + a).cast();
                adapter.FirstDnsServerAddress = base.add(at + a + g).cast();
                adapter.Next = if i + 1 < adapters.len() {
                    base.add(per * (i + 1)).cast()
                } else if next_outside {
                    std::ptr::dangling_mut()
                } else {
                    std::ptr::null_mut()
                };
                base.add(at)
                    .cast::<IP_ADAPTER_ADDRESSES_LH>()
                    .write(adapter);
            }
        }
        buffer
    }

    #[test]
    fn the_local_gateway_wins_over_a_vpn_and_the_vpn_resolver_is_kept() {
        let vpn = (
            IF_TYPE_PROP_VIRTUAL,
            5,
            [198, 51, 100, 1],
            [198, 51, 100, 53],
        );
        let lan = (IF_TYPE_ETHERNET_CSMACD, 25, [192, 0, 2, 1], [192, 0, 2, 53]);
        let found = routes(&adapter_list(&[vpn, lan], false));
        assert_eq!(found.gateway, Some(IpAddr::from([192, 0, 2, 1])));
        assert_eq!(found.resolver, Some(IpAddr::from([198, 51, 100, 53])));
        // Without a VPN the lowest metric decides both.
        let wifi = (IF_TYPE_IEEE80211, 40, [192, 0, 2, 9], [192, 0, 2, 99]);
        let found = routes(&adapter_list(&[wifi, lan], false));
        assert_eq!(found.gateway, Some(IpAddr::from([192, 0, 2, 1])));
        assert_eq!(found.resolver, Some(IpAddr::from([192, 0, 2, 53])));
        // Only a tunnel: use its gateway rather than none.
        let found = routes(&adapter_list(&[vpn], false));
        assert_eq!(found.gateway, Some(IpAddr::from([198, 51, 100, 1])));
        // A link that points outside the buffer ends the walk.
        let found = routes(&adapter_list(&[lan], true));
        assert_eq!(found.gateway, Some(IpAddr::from([192, 0, 2, 1])));
    }

    #[test]
    fn phy_and_band() {
        assert_eq!(phy(10), Some("802.11ax"));
        assert_eq!(phy(0), None);
        assert_eq!(band(Some(6), Some("802.11n")), Some("2.4 GHz"));
        assert_eq!(band(Some(149), Some("802.11ac")), Some("5 GHz"));
        // Channel 37 is a 6 GHz channel for 802.11ax.
        assert_eq!(band(Some(37), Some("802.11ax")), None);
        assert_eq!(band(Some(6), None), None);
    }

    /// Reads this machine's counters. No traffic is sent.
    #[test]
    fn live_counters_read_without_elevation() {
        let mut collector = Collector::default();
        let raw = collector.collect();
        assert!(!raw.tcp.is_empty(), "TCP statistics");
        for i in &raw.interfaces {
            assert!(!i.name.is_empty());
        }
        let _ = collector.targets();
    }

    /// An echo to this machine's own loopback address: nothing leaves the host.
    #[test]
    fn loopback_echo_replies() {
        let mut icmp = Icmp::default();
        let outcome = icmp.probe(Ipv4Addr::LOCALHOST.into(), 80, probe::TIMEOUT);
        assert!(matches!(outcome, Outcome::Reply(_)), "{outcome:?}");
        assert_eq!(icmp.method(), Method::Icmp);
    }
}

//! Pure parsers for the records macOS returns from sysctl: routing-socket interface messages
//! with 64-bit counters, routing table entries and the kernel's TCP statistics. The collector
//! passes the bytes in, so every layout is tested on any host. On macOS the offsets are also
//! checked at compile time against the C structures.
use std::mem::{offset_of, size_of};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::net::{Counters, Media, RawTcp};

/// More interfaces or routes than any machine has. Bounds the walk over a sysctl table.
const MAX_RECORDS: usize = 1_024;

/// `struct if_msghdr2` (net/if.h), packed to 4 bytes.
mod ifm {
    pub const TYPE: usize = 3;
    pub const FLAGS: usize = 8;
    pub const INDEX: usize = 12;
    pub const SND_DROPS: usize = 24;
    pub const DATA: usize = 32;
    pub const LEN: usize = 160;
}

/// `struct if_data64` (net/if_var.h), packed to 4 bytes, inside `if_msghdr2`.
mod ifd {
    pub const TYPE: usize = 0;
    pub const MTU: usize = 8;
    pub const BAUDRATE: usize = 16;
    pub const IPACKETS: usize = 24;
    pub const IERRORS: usize = 32;
    pub const OPACKETS: usize = 40;
    pub const OERRORS: usize = 48;
    pub const IBYTES: usize = 64;
    pub const OBYTES: usize = 72;
    pub const IQDROPS: usize = 96;
}

/// `RTM_IFINFO2`: an interface message with 64-bit counters.
const RTM_IFINFO2: u8 = 0x12;

#[cfg(target_os = "macos")]
const _: () = {
    use libc::{if_data64 as D, if_msghdr2 as M};
    assert!(size_of::<M>() == ifm::LEN);
    assert!(offset_of!(M, ifm_type) == ifm::TYPE);
    assert!(offset_of!(M, ifm_flags) == ifm::FLAGS);
    assert!(offset_of!(M, ifm_index) == ifm::INDEX);
    assert!(offset_of!(M, ifm_snd_drops) == ifm::SND_DROPS);
    assert!(offset_of!(M, ifm_data) == ifm::DATA);
    assert!(offset_of!(D, ifi_type) == ifd::TYPE);
    assert!(offset_of!(D, ifi_mtu) == ifd::MTU);
    assert!(offset_of!(D, ifi_baudrate) == ifd::BAUDRATE);
    assert!(offset_of!(D, ifi_ipackets) == ifd::IPACKETS);
    assert!(offset_of!(D, ifi_ierrors) == ifd::IERRORS);
    assert!(offset_of!(D, ifi_opackets) == ifd::OPACKETS);
    assert!(offset_of!(D, ifi_oerrors) == ifd::OERRORS);
    assert!(offset_of!(D, ifi_ibytes) == ifd::IBYTES);
    assert!(offset_of!(D, ifi_obytes) == ifd::OBYTES);
    assert!(offset_of!(D, ifi_iqdrops) == ifd::IQDROPS);
    assert!(size_of::<libc::rt_msghdr>() == RT_MSGHDR);
    assert!(offset_of!(libc::rt_msghdr, rtm_index) == RTM_INDEX);
    assert!(offset_of!(libc::rt_msghdr, rtm_flags) == RTM_FLAGS);
    assert!(offset_of!(libc::rt_msghdr, rtm_addrs) == RTM_ADDRS);
};

fn bytes_at<const N: usize>(bytes: &[u8], offset: usize) -> Option<[u8; N]> {
    bytes.get(offset..offset.checked_add(N)?)?.try_into().ok()
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    bytes_at(bytes, offset).map(u16::from_ne_bytes)
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes_at(bytes, offset).map(u32::from_ne_bytes)
}

fn i32_at(bytes: &[u8], offset: usize) -> Option<i32> {
    bytes_at(bytes, offset).map(i32::from_ne_bytes)
}

fn u64_at(bytes: &[u8], offset: usize) -> Option<u64> {
    bytes_at(bytes, offset).map(u64::from_ne_bytes)
}

/// The records of a sysctl routing table. Each starts with its own 16-bit length; a length too
/// short to advance, or one that runs past the data, ends the walk.
fn records(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut offset = 0usize;
    std::iter::from_fn(move || {
        let len = usize::from(u16_at(bytes, offset)?);
        if len < 4 {
            return None;
        }
        let record = bytes.get(offset..offset.checked_add(len)?)?;
        offset += len;
        Some(record)
    })
    .take(MAX_RECORDS)
}

/// One interface from `NET_RT_IFLIST2`. The link-layer address that follows each message is
/// never read; names come from the interface index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Link {
    pub index: u16,
    pub flags: i32,
    pub if_type: u8,
    pub mtu: u32,
    pub baudrate: u64,
    pub counters: Counters,
}

pub(super) fn links(bytes: &[u8]) -> Vec<Link> {
    records(bytes)
        .filter(|r| r.get(ifm::TYPE) == Some(&RTM_IFINFO2) && r.len() >= ifm::LEN)
        .filter_map(|r| {
            let data = |offset| u64_at(r, ifm::DATA + offset);
            Some(Link {
                index: u16_at(r, ifm::INDEX)?,
                flags: i32_at(r, ifm::FLAGS)?,
                if_type: *r.get(ifm::DATA + ifd::TYPE)?,
                mtu: u32_at(r, ifm::DATA + ifd::MTU)?,
                baudrate: data(ifd::BAUDRATE)?,
                counters: Counters {
                    rx_bytes: data(ifd::IBYTES)?,
                    tx_bytes: data(ifd::OBYTES)?,
                    rx_packets: data(ifd::IPACKETS)?,
                    tx_packets: data(ifd::OPACKETS)?,
                    rx_errors: data(ifd::IERRORS)?,
                    tx_errors: data(ifd::OERRORS)?,
                    rx_drops: data(ifd::IQDROPS)?,
                    // The send queue's drops are a 32-bit int; read as unsigned.
                    tx_drops: u32_at(r, ifm::SND_DROPS)?.into(),
                },
            })
        })
        .collect()
}

/// `IFT_ETHER` and `IFT_CELLULAR` from net/if_types.h. Wi-Fi is also `IFT_ETHER` on macOS, so
/// the Wi-Fi interface is named by CoreWLAN.
const IFT_ETHER: u8 = 0x06;
const IFT_CELLULAR: u8 = 0xff;

/// How an interface is labelled, and whether it repeats traffic a physical one carries. macOS
/// names interfaces by driver, so the stem identifies tunnels and virtual links.
pub(super) fn classify(name: &str, if_type: u8, wifi: bool) -> (Media, bool) {
    const TUNNELS: &[&str] = &["utun", "ipsec", "ppp", "gif", "stf", "tun", "tap"];
    // Bridges, Apple Wireless Direct Link, low-latency WLAN, the Personal Hotspot access point,
    // Apple's internal network adapters and virtual machine links.
    const VIRTUAL: &[&str] = &[
        "bridge", "awdl", "llw", "ap", "anpi", "vmenet", "vmnet", "feth",
    ];
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
    if TUNNELS.contains(&stem) {
        (Media::Tunnel, true)
    } else if VIRTUAL.contains(&stem) {
        (Media::Virtual, true)
    } else if wifi {
        (Media::Wifi, false)
    } else if if_type == IFT_ETHER {
        (Media::Ethernet, false)
    } else if if_type == IFT_CELLULAR {
        (Media::Cellular, false)
    } else {
        (Media::Other, false)
    }
}

/// The leading fields of `struct tcpstat` in xnu's bsd/netinet/tcp_var.h, unchanged since
/// 4.4BSD. The kernel's structure goes on to 212 32-bit and 6 64-bit counters (896 bytes in
/// current xnu) and grows between releases, so only this prefix is relied on.
#[repr(C)]
#[allow(
    dead_code,
    reason = "the layout gives the offsets; fields are read from bytes"
)]
struct TcpStatHead {
    connattempt: u32,
    accepts: u32,
    connects: u32,
    /// Connections dropped after being established.
    drops: u32,
    /// Embryonic connections dropped.
    conndrops: u32,
    closed: u32,
    segstimed: u32,
    rttupdated: u32,
    delack: u32,
    timeoutdrop: u32,
    rexmttimeo: u32,
    persisttimeo: u32,
    keeptimeo: u32,
    keepprobe: u32,
    keepdrops: u32,
    /// Total packets sent.
    sndtotal: u32,
    sndpack: u32,
    sndbyte: u32,
    /// Data packets retransmitted.
    sndrexmitpack: u32,
}

const _: () = assert!(size_of::<TcpStatHead>() == 19 * 4);
const _: () = assert!(offset_of!(TcpStatHead, sndtotal) == 15 * 4);

/// TCP counters from `net.inet.tcp.stats`. macOS counts resets sent only together with SYN
/// and FIN, so that figure is left out rather than overstated.
pub(super) fn tcp(bytes: &[u8]) -> Option<RawTcp> {
    if bytes.len() < size_of::<TcpStatHead>() {
        return None;
    }
    let field = |offset| u32_at(bytes, offset).map(u64::from);
    Some(RawTcp {
        out_segs: field(offset_of!(TcpStatHead, sndtotal))?,
        retrans_segs: field(offset_of!(TcpStatHead, sndrexmitpack))?,
        out_rsts: None,
        estab_resets: field(offset_of!(TcpStatHead, drops))?,
        attempt_fails: field(offset_of!(TcpStatHead, conndrops))?,
        modulus: 1 << 32,
    })
}

/// `struct rt_msghdr` on macOS, and the fields read from it.
const RT_MSGHDR: usize = 92;
const RTM_INDEX: usize = 4;
const RTM_FLAGS: usize = 8;
const RTM_ADDRS: usize = 12;
const RTF_UP: i32 = 0x1;
const RTF_GATEWAY: i32 = 0x2;
/// A default route bound to one interface. The unscoped one is the system's primary route.
const RTF_IFSCOPE: i32 = 0x100_0000;
const RTA_DST: i32 = 0x1;
const RTA_GATEWAY: i32 = 0x2;
const AF_INET: u8 = 2;
const AF_INET6: u8 = 30;

/// A socket address in a routing message: its length byte, family byte and address.
fn route_address(bytes: &[u8]) -> Option<IpAddr> {
    let len = usize::from(*bytes.first()?);
    let bytes = bytes.get(..len)?;
    match *bytes.get(1)? {
        AF_INET => Some(IpAddr::V4(Ipv4Addr::from(bytes_at::<4>(bytes, 4)?))),
        AF_INET6 => Some(IpAddr::V6(Ipv6Addr::from(bytes_at::<16>(bytes, 8)?))),
        _ => None,
    }
}

/// Addresses in a routing message are padded to 4 bytes; an empty one still takes 4.
fn padded(len: u8) -> usize {
    if len == 0 {
        4
    } else {
        (usize::from(len) + 3) & !3
    }
}

/// The default gateway from a `NET_RT_FLAGS` dump of gateway routes. Unscoped routes come before
/// interface-scoped ones, and a route out of a tunnel only when nothing else has one: a VPN's
/// next hop is often virtual and never answers, and the local router is the one worth watching.
/// `tunnel` says whether an interface index is a tunnel.
pub(super) fn gateway(bytes: &[u8], tunnel: impl Fn(u16) -> bool) -> Option<IpAddr> {
    // Best first: (through a tunnel, scoped).
    let mut best: Option<((bool, bool), IpAddr)> = None;
    for record in records(bytes) {
        let (Some(flags), Some(addrs)) = (i32_at(record, RTM_FLAGS), i32_at(record, RTM_ADDRS))
        else {
            continue;
        };
        let wanted = RTF_UP | RTF_GATEWAY;
        if flags & wanted != wanted || addrs & (RTA_DST | RTA_GATEWAY) != RTA_DST | RTA_GATEWAY {
            continue;
        }
        let Some(dst) = record.get(RT_MSGHDR..) else {
            continue;
        };
        let Some(gw) = dst.first().and_then(|&len| dst.get(padded(len)..)) else {
            continue;
        };
        if !route_address(dst).is_some_and(|d| d.is_unspecified()) {
            continue;
        }
        let Some(found) = route_address(gw).filter(|g| !g.is_unspecified() && !g.is_loopback())
        else {
            continue;
        };
        let Some(index) = u16_at(record, RTM_INDEX) else {
            continue;
        };
        let rank = (tunnel(index), flags & RTF_IFSCOPE != 0);
        if best.is_none_or(|(r, _)| rank < r) {
            best = Some((rank, found));
        }
    }
    best.map(|(_, g)| g)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link_record(index: u16, flags: i32, ibytes: u64, snd_drops: u32) -> Vec<u8> {
        let mut r = vec![0u8; ifm::LEN + 20];
        let len = r.len() as u16;
        r[0..2].copy_from_slice(&len.to_ne_bytes());
        r[ifm::TYPE] = RTM_IFINFO2;
        r[ifm::FLAGS..ifm::FLAGS + 4].copy_from_slice(&flags.to_ne_bytes());
        r[ifm::INDEX..ifm::INDEX + 2].copy_from_slice(&index.to_ne_bytes());
        r[ifm::SND_DROPS..ifm::SND_DROPS + 4].copy_from_slice(&snd_drops.to_ne_bytes());
        let d = ifm::DATA;
        r[d + ifd::TYPE] = IFT_ETHER;
        r[d + ifd::MTU..d + ifd::MTU + 4].copy_from_slice(&1500u32.to_ne_bytes());
        r[d + ifd::BAUDRATE..d + ifd::BAUDRATE + 8]
            .copy_from_slice(&1_000_000_000u64.to_ne_bytes());
        r[d + ifd::IBYTES..d + ifd::IBYTES + 8].copy_from_slice(&ibytes.to_ne_bytes());
        r[d + ifd::OBYTES..d + ifd::OBYTES + 8].copy_from_slice(&7u64.to_ne_bytes());
        // The link-layer address after the message: never read.
        r[ifm::LEN..].copy_from_slice(&[0xaa; 20]);
        r
    }

    #[test]
    fn interface_messages_carry_64_bit_counters() {
        let mut table = link_record(4, 0x8843, u64::MAX - 1, 3);
        // An address message between interfaces is skipped.
        table.extend([8u8, 0, 5, 0xc, 0, 0, 0, 0]);
        table.extend(link_record(5, 0x1, 10, 0));
        let links = links(&table);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].index, 4);
        assert_eq!(links[0].flags, 0x8843);
        assert_eq!(links[0].mtu, 1500);
        assert_eq!(links[0].baudrate, 1_000_000_000);
        assert_eq!(links[0].if_type, IFT_ETHER);
        assert_eq!(links[0].counters.rx_bytes, u64::MAX - 1);
        assert_eq!(links[0].counters.tx_bytes, 7);
        assert_eq!(links[0].counters.tx_drops, 3);
        assert_eq!(links[1].counters.rx_bytes, 10);
    }

    #[test]
    fn truncated_and_malformed_tables_stop_cleanly() {
        let record = link_record(4, 1, 1, 0);
        assert!(links(&[]).is_empty());
        assert!(links(&record[..100]).is_empty(), "runs past the data");
        // A zero length can't advance and ends the walk.
        let mut zero = vec![0u8; 8];
        zero.extend(&record);
        assert!(links(&zero).is_empty());
        // A record too short for the interface message is skipped, the next one still read.
        let mut short = vec![12u8, 0, 5, RTM_IFINFO2, 0, 0, 0, 0, 0, 0, 0, 0];
        short.extend(&record);
        assert_eq!(links(&short).len(), 1);
    }

    #[test]
    fn interfaces_are_classified_by_driver_name() {
        assert_eq!(classify("en0", IFT_ETHER, true), (Media::Wifi, false));
        assert_eq!(classify("en5", IFT_ETHER, false), (Media::Ethernet, false));
        assert_eq!(classify("utun3", 0xff, false), (Media::Tunnel, true));
        assert_eq!(classify("awdl0", IFT_ETHER, false), (Media::Virtual, true));
        assert_eq!(classify("bridge100", 0xd1, false), (Media::Virtual, true));
        assert_eq!(
            classify("pdp_ip0", IFT_CELLULAR, false),
            (Media::Cellular, false)
        );
    }

    #[test]
    fn tcp_statistics_come_from_the_stable_prefix() {
        let mut bytes = vec![0u8; 896];
        for (field, value) in [(3usize, 11u32), (4, 22), (15, 1000), (18, 25)] {
            bytes[field * 4..field * 4 + 4].copy_from_slice(&value.to_ne_bytes());
        }
        let t = tcp(&bytes).unwrap();
        assert_eq!((t.out_segs, t.retrans_segs), (1000, 25));
        assert_eq!((t.estab_resets, t.attempt_fails), (11, 22));
        assert_eq!(t.out_rsts, None);
        assert_eq!(t.modulus, 1 << 32);
        assert_eq!(tcp(&bytes[..75]), None, "shorter than the prefix");
    }

    fn route(flags: i32, dst: [u8; 4], gw: [u8; 4]) -> Vec<u8> {
        routed(flags, 4, dst, gw)
    }

    fn routed(flags: i32, index: u16, dst: [u8; 4], gw: [u8; 4]) -> Vec<u8> {
        let mut r = vec![0u8; RT_MSGHDR];
        r[RTM_INDEX..RTM_INDEX + 2].copy_from_slice(&index.to_ne_bytes());
        r[RTM_FLAGS..RTM_FLAGS + 4].copy_from_slice(&flags.to_ne_bytes());
        r[RTM_ADDRS..RTM_ADDRS + 4].copy_from_slice(&(RTA_DST | RTA_GATEWAY | 0x4).to_ne_bytes());
        for addr in [dst, gw] {
            let mut sin = [0u8; 16];
            sin[0] = 16;
            sin[1] = AF_INET;
            sin[4..8].copy_from_slice(&addr);
            r.extend(sin);
        }
        // A /0 netmask is an empty address that still takes 4 bytes.
        r.extend([0u8; 4]);
        let len = r.len() as u16;
        r[0..2].copy_from_slice(&len.to_ne_bytes());
        r
    }

    #[test]
    fn the_unscoped_default_route_names_the_gateway() {
        let up = RTF_UP | RTF_GATEWAY;
        let mut table = route(up, [10, 1, 0, 0], [192, 0, 2, 9]);
        table.extend(route(up | RTF_IFSCOPE, [0; 4], [192, 0, 2, 7]));
        table.extend(route(up, [0; 4], [192, 0, 2, 1]));
        let none = |_| false;
        assert_eq!(gateway(&table, none), Some(IpAddr::from([192, 0, 2, 1])));
        // Only a scoped default route: use it.
        let scoped = route(up | RTF_IFSCOPE, [0; 4], [192, 0, 2, 7]);
        assert_eq!(gateway(&scoped, none), Some(IpAddr::from([192, 0, 2, 7])));
        // A VPN's unscoped default route loses to the scoped route of the local network.
        let mut vpn = routed(up, 9, [0; 4], [198, 51, 100, 1]);
        vpn.extend(routed(up | RTF_IFSCOPE, 4, [0; 4], [192, 0, 2, 1]));
        assert_eq!(
            gateway(&vpn, |i| i == 9),
            Some(IpAddr::from([192, 0, 2, 1]))
        );
        assert_eq!(
            gateway(&vpn[..vpn.len() / 2], |i| i == 9),
            Some(IpAddr::from([198, 51, 100, 1]))
        );
        // A route that is down, or truncated, gives nothing.
        assert_eq!(
            gateway(&route(RTF_GATEWAY, [0; 4], [192, 0, 2, 1]), none),
            None
        );
        let whole = route(up, [0; 4], [192, 0, 2, 1]);
        assert_eq!(gateway(&whole[..RT_MSGHDR + 8], none), None);
        assert_eq!(gateway(&[], none), None);
        // An IPv6 default route, and a destination with no address bytes.
        let mut v6 = vec![0u8; RT_MSGHDR];
        v6[RTM_FLAGS..RTM_FLAGS + 4].copy_from_slice(&up.to_ne_bytes());
        v6[RTM_ADDRS..RTM_ADDRS + 4].copy_from_slice(&(RTA_DST | RTA_GATEWAY).to_ne_bytes());
        for addr in [
            [0u8; 16],
            "2001:db8::1".parse::<Ipv6Addr>().unwrap().octets(),
        ] {
            let mut sin6 = [0u8; 28];
            sin6[0] = 28;
            sin6[1] = AF_INET6;
            sin6[8..24].copy_from_slice(&addr);
            v6.extend(sin6);
        }
        let len = v6.len() as u16;
        v6[0..2].copy_from_slice(&len.to_ne_bytes());
        assert_eq!(gateway(&v6, none), "2001:db8::1".parse().ok());
        let mut empty = vec![0u8; RT_MSGHDR];
        empty[RTM_FLAGS..RTM_FLAGS + 4].copy_from_slice(&up.to_ne_bytes());
        empty[RTM_ADDRS..RTM_ADDRS + 4].copy_from_slice(&(RTA_DST | RTA_GATEWAY).to_ne_bytes());
        empty.extend([0u8; 8]);
        let len = empty.len() as u16;
        empty[0..2].copy_from_slice(&len.to_ne_bytes());
        assert_eq!(
            gateway(&empty, none),
            None,
            "an empty destination is not a default route"
        );
    }
}

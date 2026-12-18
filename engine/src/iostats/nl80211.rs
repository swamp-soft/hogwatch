//! A small generic-netlink client for nl80211, the kernel's Wi-Fi configuration interface. It
//! asks two read-only questions per Wi-Fi interface, as `iw dev <if> link` does without root: the
//! operating frequency, and the associated access point's signal and bit rates. Replies also
//! carry the network name and the access point's address; only the attributes named here are
//! ever decoded.
//!
//! The message and attribute walkers are pure, so every layout is tested on any host.
#![cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "off Linux only the parsers are built, for their tests"
    )
)]

/// `struct nlmsghdr`, `struct genlmsghdr` and `struct nlattr` sizes.
const NLMSG_HDR: usize = 16;
const GENL_HDR: usize = 4;
const NLA_HDR: usize = 4;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
/// The attribute type without the nested and byte-order flags.
const NLA_TYPE_MASK: u16 = 0x3fff;
/// More records than any reply holds. Bounds every walk.
const MAX_RECORDS: usize = 256;

/// The generic netlink controller, which maps family names to ids.
const GENL_ID_CTRL: u16 = 0x10;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;

/// From include/uapi/linux/nl80211.h.
const NL80211_CMD_GET_INTERFACE: u8 = 5;
const NL80211_CMD_GET_STATION: u8 = 17;
const NL80211_ATTR_IFINDEX: u16 = 3;
const NL80211_ATTR_IFTYPE: u16 = 5;
const NL80211_ATTR_STA_INFO: u16 = 21;
const NL80211_ATTR_WIPHY_FREQ: u16 = 38;
const NL80211_IFTYPE_STATION: u32 = 2;
const NL80211_STA_INFO_SIGNAL: u16 = 7;
const NL80211_STA_INFO_TX_BITRATE: u16 = 8;
const NL80211_STA_INFO_RX_BITRATE: u16 = 14;
const NL80211_RATE_INFO_BITRATE: u16 = 1;
const NL80211_RATE_INFO_MCS: u16 = 2;
const NL80211_RATE_INFO_BITRATE32: u16 = 5;
const NL80211_RATE_INFO_VHT_MCS: u16 = 6;
const NL80211_RATE_INFO_HE_MCS: u16 = 13;
const NL80211_RATE_INFO_EHT_MCS: u16 = 19;

fn bytes_at<const N: usize>(bytes: &[u8], offset: usize) -> Option<[u8; N]> {
    bytes.get(offset..offset.checked_add(N)?)?.try_into().ok()
}

fn align4(n: usize) -> Option<usize> {
    Some(n.checked_add(3)? & !3)
}

/// One netlink message: its type, sequence number and the bytes after its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Message<'a> {
    kind: u16,
    seq: u32,
    payload: &'a [u8],
}

/// The messages in one datagram. A length shorter than the header, or one past the data,
/// ends the walk.
fn messages(bytes: &[u8]) -> impl Iterator<Item = Message<'_>> {
    let mut offset = 0usize;
    std::iter::from_fn(move || {
        let len = usize::try_from(u32::from_ne_bytes(bytes_at(bytes, offset)?)).ok()?;
        if len < NLMSG_HDR {
            return None;
        }
        let message = bytes.get(offset..offset.checked_add(len)?)?;
        offset = offset.checked_add(align4(len)?)?;
        Some(Message {
            kind: u16::from_ne_bytes(bytes_at(message, 4)?),
            seq: u32::from_ne_bytes(bytes_at(message, 8)?),
            payload: message.get(NLMSG_HDR..)?,
        })
    })
    .take(MAX_RECORDS)
}

/// The attributes in a run of bytes, as (type, value).
fn attrs(bytes: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let mut offset = 0usize;
    std::iter::from_fn(move || {
        let len = usize::from(u16::from_ne_bytes(bytes_at(bytes, offset)?));
        if len < NLA_HDR {
            return None;
        }
        let attr = bytes.get(offset..offset.checked_add(len)?)?;
        offset = offset.checked_add(align4(len)?)?;
        let kind = u16::from_ne_bytes(bytes_at(attr, 2)?) & NLA_TYPE_MASK;
        Some((kind, attr.get(NLA_HDR..)?))
    })
    .take(MAX_RECORDS)
}

fn attr(bytes: &[u8], kind: u16) -> Option<&[u8]> {
    attrs(bytes).find(|(k, _)| *k == kind).map(|(_, v)| v)
}

fn u16_attr(bytes: &[u8], kind: u16) -> Option<u16> {
    attr(bytes, kind)
        .and_then(|v| bytes_at(v, 0))
        .map(u16::from_ne_bytes)
}

fn u32_attr(bytes: &[u8], kind: u16) -> Option<u32> {
    attr(bytes, kind)
        .and_then(|v| bytes_at(v, 0))
        .map(u32::from_ne_bytes)
}

/// A request: netlink header, generic netlink header, then attributes.
fn request(family: u16, flags: u16, seq: u32, cmd: u8, attributes: &[(u16, &[u8])]) -> Vec<u8> {
    let mut out = vec![0u8; NLMSG_HDR];
    out.extend([cmd, 1, 0, 0]);
    for (kind, value) in attributes {
        let len = NLA_HDR + value.len();
        out.extend((len as u16).to_ne_bytes());
        out.extend(kind.to_ne_bytes());
        out.extend(*value);
        out.resize(align4(out.len()).unwrap_or(out.len()), 0);
    }
    let len = out.len() as u32;
    out[0..4].copy_from_slice(&len.to_ne_bytes());
    out[4..6].copy_from_slice(&family.to_ne_bytes());
    // NLM_F_REQUEST, plus whatever the caller adds.
    out[6..8].copy_from_slice(&(flags | 1).to_ne_bytes());
    out[8..12].copy_from_slice(&seq.to_ne_bytes());
    out
}

/// The nl80211 family id from a `CTRL_CMD_GETFAMILY` reply.
fn family(reply: &[u8]) -> Option<u16> {
    u16_attr(reply, CTRL_ATTR_FAMILY_ID)
}

/// What the associated access point's station entry says about the link.
#[derive(Debug, Default, Clone, PartialEq)]
pub(super) struct Link {
    pub signal_dbm: Option<i32>,
    pub tx_mbps: Option<f32>,
    pub rx_mbps: Option<f32>,
    pub phy: Option<&'static str>,
    pub channel: Option<u32>,
    pub band: Option<&'static str>,
}

/// A bit rate in Mb/s and the PHY its modulation implies.
fn rate(info: &[u8]) -> (Option<f32>, Option<&'static str>) {
    // Units of 100 kb/s. The 32-bit attribute exists because fast links overflow 16 bits.
    let rate = u32_attr(info, NL80211_RATE_INFO_BITRATE32)
        .or_else(|| u16_attr(info, NL80211_RATE_INFO_BITRATE).map(u32::from))
        .filter(|r| *r > 0)
        .map(|r| r as f32 / 10.);
    let has = |kind| attr(info, kind).is_some();
    let phy = if has(NL80211_RATE_INFO_EHT_MCS) {
        Some("802.11be")
    } else if has(NL80211_RATE_INFO_HE_MCS) {
        Some("802.11ax")
    } else if has(NL80211_RATE_INFO_VHT_MCS) {
        Some("802.11ac")
    } else if has(NL80211_RATE_INFO_MCS) {
        Some("802.11n")
    } else {
        None
    };
    (rate, phy)
}

/// Signal and rates from a `NL80211_CMD_GET_STATION` reply.
fn station(reply: &[u8]) -> Option<Link> {
    let info = attr(reply, NL80211_ATTR_STA_INFO)?;
    let (tx_mbps, tx_phy) = attr(info, NL80211_STA_INFO_TX_BITRATE).map_or((None, None), rate);
    let (rx_mbps, rx_phy) = attr(info, NL80211_STA_INFO_RX_BITRATE).map_or((None, None), rate);
    Some(Link {
        // A signed byte in dBm.
        signal_dbm: attr(info, NL80211_STA_INFO_SIGNAL)
            .and_then(|v| v.first())
            .map(|&b| i32::from(b as i8))
            .filter(|dbm| (-120..0).contains(dbm)),
        tx_mbps,
        rx_mbps,
        phy: tx_phy.or(rx_phy),
        ..Link::default()
    })
}

/// The channel number and band of a frequency in MHz.
pub(super) fn channel(mhz: u32) -> Option<(u32, &'static str)> {
    match mhz {
        2484 => Some((14, "2.4 GHz")),
        2412..=2472 => Some(((mhz - 2407) / 5, "2.4 GHz")),
        5955..=7115 => Some(((mhz - 5950) / 5, "6 GHz")),
        5160..=5885 => Some(((mhz - 5000) / 5, "5 GHz")),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
pub(super) use client::Client;

#[cfg(target_os = "linux")]
mod client {
    use std::mem::{size_of, zeroed};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::ptr;

    use super::*;

    /// The most a reply datagram is allowed to fill. Station entries are a few hundred bytes.
    const RECEIVE: usize = 32 * 1024;
    /// Datagrams read per request before giving up.
    const MAX_DATAGRAMS: usize = 16;
    const NLM_F_DUMP: u16 = 0x300;

    /// A generic netlink socket resolved to the nl80211 family, closed on drop.
    pub(in super::super) struct Client {
        fd: OwnedFd,
        family: u16,
        seq: u32,
    }

    impl Client {
        pub(in super::super) fn open() -> Option<Self> {
            // SAFETY: plain socket creation with constant arguments; the result is checked.
            let raw = unsafe {
                libc::socket(
                    libc::AF_NETLINK,
                    libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                    libc::NETLINK_GENERIC,
                )
            };
            if raw < 0 {
                return None;
            }
            // SAFETY: `raw` is a fresh descriptor that nothing else owns.
            let fd = unsafe { OwnedFd::from_raw_fd(raw) };
            // A stuck reply must not hold the worker: wait at most half a second.
            let timeout = libc::timeval {
                tv_sec: 0,
                tv_usec: 500_000,
            };
            // SAFETY: a live socket and a timeval passed with its size.
            let rc = unsafe {
                libc::setsockopt(
                    fd.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_RCVTIMEO,
                    ptr::from_ref(&timeout).cast(),
                    size_of::<libc::timeval>() as libc::socklen_t,
                )
            };
            if rc != 0 {
                return None;
            }
            let mut client = Self {
                fd,
                family: GENL_ID_CTRL,
                seq: 0,
            };
            let reply = client.ask(
                GENL_ID_CTRL,
                0,
                CTRL_CMD_GETFAMILY,
                &[(CTRL_ATTR_FAMILY_NAME, b"nl80211\0")],
            )?;
            client.family = reply.first().and_then(|r| family(r))?;
            Some(client)
        }

        /// Signal, rates, channel and PHY of one interface while it is associated as a client.
        pub(in super::super) fn link(&mut self, ifindex: u32) -> Option<Link> {
            let index = ifindex.to_ne_bytes();
            let interface = self.ask(
                self.family,
                0,
                NL80211_CMD_GET_INTERFACE,
                &[(NL80211_ATTR_IFINDEX, &index)],
            )?;
            let interface = interface.first()?;
            if u32_attr(interface, NL80211_ATTR_IFTYPE) != Some(NL80211_IFTYPE_STATION) {
                return None;
            }
            let found = u32_attr(interface, NL80211_ATTR_WIPHY_FREQ).and_then(channel);
            let stations = self.ask(
                self.family,
                NLM_F_DUMP,
                NL80211_CMD_GET_STATION,
                &[(NL80211_ATTR_IFINDEX, &index)],
            )?;
            // A client interface has one station: its access point.
            let mut link = stations.first().and_then(|s| station(s))?;
            link.channel = found.map(|(c, _)| c);
            link.band = found.map(|(_, b)| b);
            Some(link)
        }

        /// Sends one request and returns the generic netlink payloads of its replies.
        fn ask(
            &mut self,
            family: u16,
            flags: u16,
            cmd: u8,
            attributes: &[(u16, &[u8])],
        ) -> Option<Vec<Vec<u8>>> {
            self.seq = self.seq.wrapping_add(1);
            let seq = self.seq;
            let message = request(family, flags, seq, cmd, attributes);
            // SAFETY: all-zero bytes are a valid sockaddr_nl; port 0 is the kernel.
            let mut kernel: libc::sockaddr_nl = unsafe { zeroed() };
            kernel.nl_family = libc::AF_NETLINK as libc::sa_family_t;
            // SAFETY: the message and address are live and passed with their true lengths.
            let sent = unsafe {
                libc::sendto(
                    self.fd.as_raw_fd(),
                    message.as_ptr().cast(),
                    message.len(),
                    0,
                    ptr::from_ref(&kernel).cast(),
                    size_of::<libc::sockaddr_nl>() as libc::socklen_t,
                )
            };
            if usize::try_from(sent).ok() != Some(message.len()) {
                return None;
            }
            let dump = flags & NLM_F_DUMP != 0;
            let mut replies = Vec::new();
            let mut buffer = vec![0u8; RECEIVE];
            for _ in 0..MAX_DATAGRAMS {
                // SAFETY: the buffer is writable for its whole length.
                let received = unsafe {
                    libc::recv(
                        self.fd.as_raw_fd(),
                        buffer.as_mut_ptr().cast(),
                        buffer.len(),
                        0,
                    )
                };
                let received = usize::try_from(received).ok()?;
                for m in messages(buffer.get(..received)?) {
                    if m.seq != seq {
                        continue;
                    }
                    match m.kind {
                        NLMSG_DONE => return Some(replies),
                        // An error code of 0 is an acknowledgement; anything else a refusal.
                        NLMSG_ERROR => {
                            let code = bytes_at(m.payload, 0).map(i32::from_ne_bytes)?;
                            return (code == 0).then_some(replies);
                        }
                        kind if kind == family => {
                            replies.push(m.payload.get(GENL_HDR..)?.to_vec());
                            if !dump {
                                return Some(replies);
                            }
                        }
                        _ => {}
                    }
                }
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nla(kind: u16, value: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(((NLA_HDR + value.len()) as u16).to_ne_bytes());
        out.extend(kind.to_ne_bytes());
        out.extend(value);
        out.resize(align4(out.len()).unwrap(), 0);
        out
    }

    fn nested(kind: u16, children: &[Vec<u8>]) -> Vec<u8> {
        // The nested flag must be masked off when matching.
        nla(kind | 0x8000, &children.concat())
    }

    fn message(kind: u16, seq: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(((NLMSG_HDR + payload.len()) as u32).to_ne_bytes());
        out.extend(kind.to_ne_bytes());
        out.extend(0u16.to_ne_bytes());
        out.extend(seq.to_ne_bytes());
        out.extend(0u32.to_ne_bytes());
        out.extend(payload);
        out.resize(align4(out.len()).unwrap(), 0);
        out
    }

    #[test]
    fn requests_are_well_formed_netlink() {
        let r = request(GENL_ID_CTRL, 0, 7, CTRL_CMD_GETFAMILY, &[(2, b"nl80211\0")]);
        assert_eq!(r.len(), NLMSG_HDR + GENL_HDR + 12);
        let m = messages(&r).next().unwrap();
        assert_eq!((m.kind, m.seq), (GENL_ID_CTRL, 7));
        assert_eq!(m.payload[0], CTRL_CMD_GETFAMILY);
        let (kind, value) = attrs(&m.payload[GENL_HDR..]).next().unwrap();
        assert_eq!((kind, value), (2, &b"nl80211\0"[..]));
    }

    #[test]
    fn station_replies_give_signal_rates_and_phy() {
        let tx = nested(
            NL80211_STA_INFO_TX_BITRATE,
            &[
                nla(NL80211_RATE_INFO_BITRATE32, &12_010u32.to_ne_bytes()),
                nla(NL80211_RATE_INFO_HE_MCS, &[11]),
            ],
        );
        let rx = nested(
            NL80211_STA_INFO_RX_BITRATE,
            &[
                nla(NL80211_RATE_INFO_BITRATE, &8_667u16.to_ne_bytes()),
                nla(NL80211_RATE_INFO_VHT_MCS, &[9]),
            ],
        );
        let signal = nla(NL80211_STA_INFO_SIGNAL, &[(-52i8) as u8]);
        // The access point's address comes first in the reply and is skipped.
        let reply = [
            nla(6, &[0xaa; 6]),
            nested(NL80211_ATTR_STA_INFO, &[signal, tx, rx]),
        ]
        .concat();
        let link = station(&reply).unwrap();
        assert_eq!(link.signal_dbm, Some(-52));
        assert_eq!(link.tx_mbps, Some(1201.));
        assert_eq!(link.rx_mbps, Some(866.7));
        assert_eq!(link.phy, Some("802.11ax"));
        assert_eq!(station(&nla(6, &[0; 6])), None, "no station info");
    }

    #[test]
    fn frequencies_map_to_channels_and_bands() {
        assert_eq!(channel(2412), Some((1, "2.4 GHz")));
        assert_eq!(channel(2484), Some((14, "2.4 GHz")));
        assert_eq!(channel(5180), Some((36, "5 GHz")));
        assert_eq!(channel(5955), Some((1, "6 GHz")));
        assert_eq!(channel(60_480), None);
    }

    #[test]
    fn malformed_datagrams_stop_cleanly() {
        let family_reply = [
            vec![CTRL_CMD_GETFAMILY, 2, 0, 0],
            nla(CTRL_ATTR_FAMILY_ID, &28u16.to_ne_bytes()),
        ]
        .concat();
        let datagram = [
            message(GENL_ID_CTRL, 1, &family_reply),
            message(NLMSG_DONE, 1, &[0; 4]),
        ]
        .concat();
        let all: Vec<_> = messages(&datagram).collect();
        assert_eq!(all.len(), 2);
        assert_eq!(family(&all[0].payload[GENL_HDR..]), Some(28));
        // Truncated: the second message's length runs past the data.
        assert_eq!(messages(&datagram[..datagram.len() - 2]).count(), 1);
        // A length shorter than the header can't advance.
        assert_eq!(messages(&[0u8; 32]).count(), 0);
        assert_eq!(messages(&[]).count(), 0);
        // Attributes: a short length, and one past the end.
        assert_eq!(attrs(&[2, 0, 1, 0]).count(), 0);
        assert_eq!(attrs(&[9, 0, 1, 0, 0]).count(), 0);
        assert_eq!(u32_attr(&nla(5, &[1, 2]), 5), None, "too short for a u32");
    }
}

//! Echo requests through unprivileged ICMP datagram sockets: on Linux when the user's group is in
//! `net.ipv4.ping_group_range`, and for every user on macOS. Where the OS refuses them, a TCP
//! handshake measures the round trip instead.
use std::mem::{size_of, zeroed};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use super::probe::{self, Method, Outcome, Prober};

const ECHO_REQUEST: u8 = 8;
const ECHO_REPLY: u8 = 0;
const ECHO_REQUEST_V6: u8 = 128;
const ECHO_REPLY_V6: u8 = 129;
const HEADER: usize = 8;
const PACKET: usize = HEADER + probe::PAYLOAD;
/// An IPv4 header with the most options (macOS delivers it), the echo, and slack.
const RECEIVE: usize = 60 + PACKET + 64;
const PAYLOAD: [u8; probe::PAYLOAD] = *b"hogwatch latency probe 32 bytes.";

/// Gives each prober in the process its own echo identifier, so concurrent probe threads never
/// take each other's replies where the kernel doesn't separate them (macOS).
static NEXT_ID: AtomicU16 = AtomicU16::new(0);

enum Socket {
    Untried,
    Open(OwnedFd),
    Refused,
}

/// One prober per probe thread: an ICMP socket per address family, opened on first use.
pub(super) struct Icmp {
    v4: Socket,
    v6: Socket,
    id: u16,
    seq: u16,
    tcp: bool,
}

impl Default for Icmp {
    fn default() -> Self {
        Self {
            v4: Socket::Untried,
            v6: Socket::Untried,
            id: (std::process::id() as u16) ^ NEXT_ID.fetch_add(0x9e37, Ordering::Relaxed),
            seq: 0,
            tcp: false,
        }
    }
}

impl Prober for Icmp {
    fn probe(&mut self, addr: IpAddr, port: u16, timeout: Duration) -> Outcome {
        let v6 = addr.is_ipv6();
        let socket = if v6 { &mut self.v6 } else { &mut self.v4 };
        if matches!(socket, Socket::Untried) {
            *socket = open(v6).map_or(Socket::Refused, Socket::Open);
        }
        let Socket::Open(fd) = socket else {
            self.tcp = true;
            return probe::tcp(addr, port, timeout);
        };
        self.tcp = false;
        self.seq = self.seq.wrapping_add(1);
        // Linux rewrites the identifier to the socket's own and delivers only its replies.
        let id = cfg!(target_os = "macos").then_some(self.id);
        echo(fd, addr, self.id, id, self.seq, timeout)
    }

    fn method(&self) -> Method {
        if self.tcp { Method::Tcp } else { Method::Icmp }
    }
}

fn open(v6: bool) -> Option<OwnedFd> {
    let (domain, protocol) = if v6 {
        (libc::AF_INET6, libc::IPPROTO_ICMPV6)
    } else {
        (libc::AF_INET, libc::IPPROTO_ICMP)
    };
    #[cfg(target_os = "linux")]
    let kind = libc::SOCK_DGRAM | libc::SOCK_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let kind = libc::SOCK_DGRAM;
    // SAFETY: plain socket creation with constant arguments; the result is checked.
    let raw = unsafe { libc::socket(domain, kind, protocol) };
    if raw < 0 {
        return None;
    }
    // SAFETY: `raw` is a fresh descriptor that nothing else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: sets the close-on-exec flag of a descriptor this function owns.
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return None;
        }
    }
    Some(fd)
}

/// An echo request with this prober's identifier and sequence number. The ICMPv6 checksum
/// covers a pseudo-header only the kernel knows, so the kernel fills that one in.
fn request(v6: bool, id: u16, seq: u16) -> [u8; PACKET] {
    let mut packet = [0u8; PACKET];
    packet[0] = if v6 { ECHO_REQUEST_V6 } else { ECHO_REQUEST };
    packet[4..6].copy_from_slice(&id.to_be_bytes());
    packet[6..8].copy_from_slice(&seq.to_be_bytes());
    packet[HEADER..].copy_from_slice(&PAYLOAD);
    if !v6 {
        let sum = checksum(&packet);
        packet[2..4].copy_from_slice(&sum.to_be_bytes());
    }
    packet
}

/// The RFC 1071 Internet checksum.
fn checksum(bytes: &[u8]) -> u16 {
    let mut sum = bytes.chunks(2).fold(0u32, |sum, pair| {
        let high = pair.first().copied().unwrap_or(0);
        let low = pair.get(1).copied().unwrap_or(0);
        sum.wrapping_add(u32::from(u16::from_be_bytes([high, low])))
    });
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// Whether a received datagram is the reply to this request. macOS includes the IPv4 header,
/// which starts with version 4; an ICMP echo reply starts with type 0.
fn is_reply(bytes: &[u8], v6: bool, id: Option<u16>, seq: u16) -> bool {
    let icmp = match bytes.first() {
        Some(first) if !v6 && first >> 4 == 4 => {
            let header = usize::from(first & 0x0f) * 4;
            // An IPv4 header is at least 20 bytes.
            if header < 20 {
                return false;
            }
            bytes.get(header..).unwrap_or_default()
        }
        _ => bytes,
    };
    let kind = if v6 { ECHO_REPLY_V6 } else { ECHO_REPLY };
    icmp.len() >= HEADER
        && icmp.first() == Some(&kind)
        && id.is_none_or(|id| icmp.get(4..6) == Some(&id.to_be_bytes()[..]))
        && icmp.get(6..8) == Some(&seq.to_be_bytes()[..])
}

fn sockaddr(addr: IpAddr) -> (libc::sockaddr_storage, libc::socklen_t) {
    // SAFETY: all-zero bytes are a valid value of every socket address type.
    let mut storage: libc::sockaddr_storage = unsafe { zeroed() };
    let len = match addr {
        IpAddr::V4(a) => {
            // SAFETY: as above.
            let mut sin: libc::sockaddr_in = unsafe { zeroed() };
            sin.sin_family = libc::AF_INET as libc::sa_family_t;
            sin.sin_addr = libc::in_addr {
                s_addr: u32::from_ne_bytes(a.octets()),
            };
            #[cfg(target_os = "macos")]
            {
                sin.sin_len = size_of::<libc::sockaddr_in>() as u8;
            }
            // SAFETY: sockaddr_storage is large enough and aligned for any socket address.
            unsafe { ptr::write(ptr::from_mut(&mut storage).cast(), sin) };
            size_of::<libc::sockaddr_in>()
        }
        IpAddr::V6(a) => {
            // SAFETY: as above.
            let mut sin6: libc::sockaddr_in6 = unsafe { zeroed() };
            sin6.sin6_family = libc::AF_INET6 as libc::sa_family_t;
            sin6.sin6_addr = libc::in6_addr {
                s6_addr: a.octets(),
            };
            #[cfg(target_os = "macos")]
            {
                sin6.sin6_len = size_of::<libc::sockaddr_in6>() as u8;
            }
            // SAFETY: sockaddr_storage is large enough and aligned for any socket address.
            unsafe { ptr::write(ptr::from_mut(&mut storage).cast(), sin6) };
            size_of::<libc::sockaddr_in6>()
        }
    };
    (storage, len as libc::socklen_t)
}

/// The sender of a received datagram.
fn peer(from: &libc::sockaddr_storage) -> Option<IpAddr> {
    match i32::from(from.ss_family) {
        libc::AF_INET => {
            // SAFETY: the family says the storage holds a sockaddr_in, which it is large
            // enough and aligned for.
            let sin: libc::sockaddr_in = unsafe { ptr::read(ptr::from_ref(from).cast()) };
            Some(IpAddr::V4(Ipv4Addr::from(
                sin.sin_addr.s_addr.to_ne_bytes(),
            )))
        }
        libc::AF_INET6 => {
            // SAFETY: as above, for sockaddr_in6.
            let sin6: libc::sockaddr_in6 = unsafe { ptr::read(ptr::from_ref(from).cast()) };
            Some(IpAddr::V6(Ipv6Addr::from(sin6.sin6_addr.s6_addr)))
        }
        _ => None,
    }
}

fn echo(
    fd: &OwnedFd,
    addr: IpAddr,
    send_id: u16,
    want_id: Option<u16>,
    seq: u16,
    timeout: Duration,
) -> Outcome {
    let v6 = addr.is_ipv6();
    let packet = request(v6, send_id, seq);
    let (to, to_len) = sockaddr(addr);
    let start = Instant::now();
    // SAFETY: the packet and address are locals passed with their true lengths.
    let sent = unsafe {
        libc::sendto(
            fd.as_raw_fd(),
            packet.as_ptr().cast(),
            packet.len(),
            0,
            ptr::from_ref(&to).cast(),
            to_len,
        )
    };
    if usize::try_from(sent).ok() != Some(packet.len()) {
        return Outcome::Lost;
    }
    let deadline = start + timeout;
    let mut buffer = [0u8; RECEIVE];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Outcome::Lost;
        }
        let mut poll = libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = left.as_millis().clamp(1, 1_000) as libc::c_int;
        // SAFETY: one live pollfd, count 1.
        let ready = unsafe { libc::poll(&mut poll, 1, ms) };
        if ready < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return Outcome::Lost;
        }
        if ready <= 0 {
            continue;
        }
        // SAFETY: all-zero bytes are a valid sockaddr_storage.
        let mut from: libc::sockaddr_storage = unsafe { zeroed() };
        let mut from_len = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        // SAFETY: the buffer and address storage are locals passed with their true sizes.
        let received = unsafe {
            libc::recvfrom(
                fd.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                libc::MSG_DONTWAIT,
                ptr::from_mut(&mut from).cast(),
                &mut from_len,
            )
        };
        let Ok(received) = usize::try_from(received) else {
            // An ICMP error for this socket (unreachable, refused) ends the probe as a loss.
            match std::io::Error::last_os_error().kind() {
                std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock => continue,
                _ => return Outcome::Lost,
            }
        };
        let elapsed = start.elapsed();
        let data = buffer.get(..received).unwrap_or_default();
        if peer(&from) == Some(addr) && is_reply(data, v6, want_id, seq) {
            return Outcome::Reply(elapsed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_carry_a_valid_checksum() {
        let packet = request(false, 0x1234, 7);
        assert_eq!(packet[0], ECHO_REQUEST);
        assert_eq!(&packet[4..8], &[0x12, 0x34, 0, 7]);
        // A packet that includes its own checksum sums to zero.
        assert_eq!(checksum(&packet), 0);
        assert_eq!(checksum(&[8, 0, 0, 0]), 0xf7ff);
        assert_eq!(checksum(&[]), 0xffff);
        // An odd length pads with a zero byte.
        assert_eq!(checksum(&[1]), !0x0100);
        // The kernel fills in the ICMPv6 checksum.
        assert_eq!(&request(true, 1, 2)[..4], &[ECHO_REQUEST_V6, 0, 0, 0]);
    }

    #[test]
    fn replies_match_type_identifier_and_sequence() {
        let mut reply = request(false, 0x1234, 7);
        reply[0] = ECHO_REPLY;
        assert!(is_reply(&reply, false, None, 7));
        assert!(is_reply(&reply, false, Some(0x1234), 7));
        assert!(
            !is_reply(&reply, false, Some(0x4321), 7),
            "another prober's reply"
        );
        assert!(
            !is_reply(&reply, false, None, 8),
            "an older sequence number"
        );
        assert!(
            !is_reply(&request(false, 0x1234, 7), false, None, 7),
            "our own request"
        );
        // macOS puts the IPv4 header first.
        let mut with_header = vec![0x45u8];
        with_header.extend([0u8; 19]);
        with_header.extend(reply);
        assert!(is_reply(&with_header, false, Some(0x1234), 7));
        // Truncated and empty datagrams, and a header length past the end.
        assert!(!is_reply(&reply[..6], false, None, 7));
        assert!(!is_reply(&[], false, None, 7));
        assert!(!is_reply(&[0x4f, 0, 0], false, None, 7));
        let mut short_header = vec![0x44u8; 16];
        short_header.extend(reply);
        assert!(!is_reply(&short_header, false, None, 7), "IHL below 5");
        let mut v6 = request(true, 1, 2);
        v6[0] = ECHO_REPLY_V6;
        assert!(is_reply(&v6, true, None, 2));
        assert!(!is_reply(&reply, true, None, 7));
    }

    #[test]
    fn socket_addresses_round_trip() {
        for addr in ["192.0.2.1", "2001:db8::53"] {
            let addr: IpAddr = addr.parse().unwrap();
            let (storage, len) = sockaddr(addr);
            assert!(len as usize <= size_of::<libc::sockaddr_storage>());
            assert_eq!(peer(&storage), Some(addr));
        }
    }

    /// An echo to the loopback address: nothing leaves the host. Ignored because the sandbox
    /// may forbid ICMP sockets, in which case the TCP fallback is what's tested.
    #[test]
    #[ignore]
    fn loopback_echo_replies() {
        let mut icmp = Icmp::default();
        let outcome = icmp.probe(Ipv4Addr::LOCALHOST.into(), 9, probe::TIMEOUT);
        assert!(matches!(outcome, Outcome::Reply(_)), "{outcome:?}");
    }
}

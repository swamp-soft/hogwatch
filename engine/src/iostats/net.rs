//! Interface throughput and error counters, TCP health and Wi-Fi link quality.
use serde::Serialize;

use super::{HISTORY, delta, push};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
/// What kind of link an interface is.
pub enum Media {
    /// Wired Ethernet.
    Ethernet,
    /// 802.11 Wi-Fi.
    Wifi,
    /// Mobile broadband.
    Cellular,
    /// A VPN or other tunnel. Its traffic also crosses a physical interface.
    Tunnel,
    /// A virtual adapter or switch port. Its traffic also crosses a physical interface.
    Virtual,
    /// Anything else.
    Other,
}

impl Media {
    /// The name shown in the UI.
    pub fn label(self) -> &'static str {
        match self {
            Self::Ethernet => "Ethernet",
            Self::Wifi => "Wi-Fi",
            Self::Cellular => "Cellular",
            Self::Tunnel => "Tunnel",
            Self::Virtual => "Virtual",
            Self::Other => "Other",
        }
    }
}

/// Cumulative interface counters as the OS reports them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counters {
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_packets: u64,
    pub tx_packets: u64,
    pub rx_errors: u64,
    pub tx_errors: u64,
    pub rx_drops: u64,
    pub tx_drops: u64,
}

/// One interface as a platform collector reads it. No addresses of any kind.
#[derive(Debug, Clone)]
pub(crate) struct RawInterface {
    /// Stable OS identity while the interface exists. Never shown or exported.
    pub key: String,
    pub name: String,
    pub media: Media,
    pub virtual_: bool,
    pub mtu: Option<u32>,
    pub link_bps: Option<u64>,
    pub counters: Counters,
    /// 2^32 for 32-bit counters, else 0.
    pub modulus: u64,
}

#[derive(Debug, Clone, Serialize)]
/// One network interface and its rates over the last interval.
pub struct Interface {
    #[serde(skip)]
    /// Stable OS identity while the interface exists. Never shown or exported.
    pub key: String,
    /// The interface name the OS shows.
    pub name: String,
    /// What kind of link it is.
    pub media: Media,
    #[serde(rename = "virtual")]
    /// True for tunnels and virtual adapters, which totals leave out.
    pub virtual_: bool,
    /// Largest packet the link carries, in bytes; `None` when the driver reports no sane value.
    pub mtu: Option<u32>,
    /// Link speed in bits per second, when the driver reports one.
    pub link_bps: Option<u64>,
    /// Received bits per second over the last interval.
    pub rx_bps: Option<f64>,
    /// Sent bits per second over the last interval.
    pub tx_bps: Option<f64>,
    /// Received packets per second.
    pub rx_pps: Option<f64>,
    /// Sent packets per second.
    pub tx_pps: Option<f64>,
    /// Errors and drops during the last interval.
    pub rx_errors: Option<u64>,
    /// Send errors during the last interval.
    pub tx_errors: Option<u64>,
    /// Received packets dropped during the last interval.
    pub rx_drops: Option<u64>,
    /// Packets dropped before sending during the last interval.
    pub tx_drops: Option<u64>,
    /// The busier direction as a share of the reported link speed.
    pub utilization_pct: Option<f32>,
    /// Errors and drops since this view started.
    #[serde(skip)]
    pub session_errors: u64,
    #[serde(skip)]
    /// Drops since the view started or was reset.
    pub session_drops: u64,
    #[serde(skip)]
    /// Received bits per second over time.
    pub rx_history: Vec<f32>,
    #[serde(skip)]
    /// Sent bits per second over time.
    pub tx_history: Vec<f32>,
    #[serde(skip)]
    prev: Counters,
}

impl Interface {
    pub(crate) fn new(raw: RawInterface) -> Self {
        Self {
            key: raw.key,
            name: raw.name,
            media: raw.media,
            virtual_: raw.virtual_,
            mtu: raw.mtu,
            link_bps: raw.link_bps,
            rx_bps: None,
            tx_bps: None,
            rx_pps: None,
            tx_pps: None,
            rx_errors: None,
            tx_errors: None,
            rx_drops: None,
            tx_drops: None,
            utilization_pct: None,
            session_errors: 0,
            session_drops: 0,
            rx_history: Vec::with_capacity(HISTORY),
            tx_history: Vec::with_capacity(HISTORY),
            prev: raw.counters,
        }
    }

    /// Advance to `raw`, `secs` after the previous sample. A reset counter skips one interval.
    pub(crate) fn update(&mut self, raw: RawInterface, secs: f64) {
        let (p, c, m) = (self.prev, raw.counters, raw.modulus);
        let rate = |a, b| delta(a, b, m).map(|d| d as f64 / secs);
        self.rx_bps = rate(p.rx_bytes, c.rx_bytes).map(|b| b * 8.);
        self.tx_bps = rate(p.tx_bytes, c.tx_bytes).map(|b| b * 8.);
        self.rx_pps = rate(p.rx_packets, c.rx_packets);
        self.tx_pps = rate(p.tx_packets, c.tx_packets);
        self.rx_errors = delta(p.rx_errors, c.rx_errors, m);
        self.tx_errors = delta(p.tx_errors, c.tx_errors, m);
        self.rx_drops = delta(p.rx_drops, c.rx_drops, m);
        self.tx_drops = delta(p.tx_drops, c.tx_drops, m);
        let sum = |a: Option<u64>, b: Option<u64>| a.unwrap_or(0).saturating_add(b.unwrap_or(0));
        self.session_errors = self
            .session_errors
            .saturating_add(sum(self.rx_errors, self.tx_errors));
        self.session_drops = self
            .session_drops
            .saturating_add(sum(self.rx_drops, self.tx_drops));
        self.link_bps = raw.link_bps;
        self.mtu = raw.mtu;
        let busy = match (self.rx_bps, self.tx_bps) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        self.utilization_pct = match (self.link_bps, busy) {
            (Some(link), Some(busy)) if link > 0 => Some((busy / link as f64 * 100.) as f32),
            _ => None,
        };
        push(&mut self.rx_history, self.rx_bps.unwrap_or(0.) as f32);
        push(&mut self.tx_history, self.tx_bps.unwrap_or(0.) as f32);
        self.prev = c;
    }

    /// Errors since the view started or was reset.
    pub fn errors(&self) -> u64 {
        self.session_errors
    }

    /// Drops since the view started or was reset.
    pub fn drops(&self) -> u64 {
        self.session_drops
    }
}

/// System-wide TCP counters for one address family.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RawTcp {
    pub out_segs: u64,
    pub retrans_segs: u64,
    /// Resets sent. BSD kernels (macOS) count them only with SYN and FIN, so they have none.
    pub out_rsts: Option<u64>,
    pub estab_resets: u64,
    pub attempt_fails: u64,
    pub modulus: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
/// Machine-wide TCP rates over the last interval, summed over IPv4 and IPv6.
pub struct Tcp {
    /// Segments sent per second.
    pub out_segs_per_s: f64,
    /// Segments retransmitted per second.
    pub retrans_per_s: f64,
    /// Retransmitted segments as a share of segments sent in the interval.
    pub retrans_pct: Option<f32>,
    /// `None` where the OS doesn't count resets on their own (macOS).
    pub resets_sent_per_s: Option<f64>,
    /// Established connections reset per second.
    pub estab_resets_per_s: f64,
    /// Connection attempts that failed per second.
    pub attempt_fails_per_s: f64,
    #[serde(skip)]
    /// Retransmission share over time.
    pub history: Vec<f32>,
}

impl Tcp {
    /// Sum per-family deltas. `None` when a family changed shape or reset.
    pub(crate) fn update(&mut self, prev: &[RawTcp], cur: &[RawTcp], secs: f64) -> Option<()> {
        if prev.len() != cur.len() {
            return None;
        }
        let mut sums = [0u64; 4];
        let mut rsts = Some(0u64);
        for (p, c) in prev.iter().zip(cur) {
            let m = c.modulus;
            let parts = [
                delta(p.out_segs, c.out_segs, m)?,
                delta(p.retrans_segs, c.retrans_segs, m)?,
                delta(p.estab_resets, c.estab_resets, m)?,
                delta(p.attempt_fails, c.attempt_fails, m)?,
            ];
            for (s, d) in sums.iter_mut().zip(parts) {
                *s = s.saturating_add(d);
            }
            rsts = match (rsts, p.out_rsts, c.out_rsts) {
                (Some(sum), Some(p), Some(c)) => Some(sum.saturating_add(delta(p, c, m)?)),
                _ => None,
            };
        }
        let [out, retrans, estab, fails] = sums;
        self.out_segs_per_s = out as f64 / secs;
        self.retrans_per_s = retrans as f64 / secs;
        self.resets_sent_per_s = rsts.map(|r| r as f64 / secs);
        self.estab_resets_per_s = estab as f64 / secs;
        self.attempt_fails_per_s = fails as f64 / secs;
        self.retrans_pct = (out > 0).then(|| (retrans as f64 * 100. / out as f64).min(100.) as f32);
        push(&mut self.history, self.retrans_pct.unwrap_or(0.));
        Some(())
    }
}

/// An MTU, or `None` for a value no link uses (tunnels report 2^31 and up).
pub(crate) fn mtu(bytes: u64) -> Option<u32> {
    u32::try_from(bytes)
        .ok()
        .filter(|b| (68..=65_535).contains(b))
}

/// Wi-Fi link quality. Network names and access point addresses are never read.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Wifi {
    /// The radio's interface name.
    pub interface: String,
    /// Signal strength in dBm.
    pub signal_dbm: Option<i32>,
    /// Signal quality, 0 to 100, as the OS rates it.
    pub quality_pct: Option<u32>,
    /// Receive rate in Mb/s.
    pub rx_mbps: Option<f32>,
    /// Transmit rate in Mb/s.
    pub tx_mbps: Option<f32>,
    /// Channel number.
    pub channel: Option<u32>,
    /// "2.4 GHz", "5 GHz" or "6 GHz", when the OS reports or implies it.
    pub band: Option<&'static str>,
    /// The 802.11 standard in use, such as "802.11ax".
    pub phy: Option<&'static str>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(rx: u64, tx: u64, modulus: u64) -> RawInterface {
        RawInterface {
            key: "1".into(),
            name: "Ethernet".into(),
            media: Media::Ethernet,
            virtual_: false,
            mtu: Some(1500),
            link_bps: Some(1_000_000_000),
            counters: Counters {
                rx_bytes: rx,
                tx_bytes: tx,
                rx_packets: rx / 1000,
                tx_packets: tx / 1000,
                ..Counters::default()
            },
            modulus,
        }
    }

    #[test]
    fn rates_are_bits_per_second_and_survive_a_32_bit_wrap() {
        let mut i = Interface::new(raw(1_000, 0, 0));
        i.update(raw(1_000 + 12_500_000, 2_500, 0), 1.0);
        assert_eq!(i.rx_bps, Some(100_000_000.));
        assert_eq!(i.tx_bps, Some(20_000.));
        assert_eq!(i.utilization_pct, Some(10.));
        let near = u64::from(u32::MAX) - 499;
        let mut w = Interface::new(raw(near, 0, 1 << 32));
        w.update(raw(500, 0, 1 << 32), 2.0);
        assert_eq!(w.rx_bps, Some(500. * 8.));
        // A 64-bit counter that goes backwards was reset: no rate for that interval.
        let mut r = Interface::new(raw(5_000, 5_000, 0));
        r.update(raw(10, 10, 0), 1.0);
        assert_eq!(r.rx_bps, None);
        assert_eq!(r.rx_history, [0.]);
        r.update(raw(1_010, 10, 0), 1.0);
        assert_eq!(r.rx_bps, Some(8_000.));
    }

    #[test]
    fn tcp_sums_families_and_reports_retransmission_share() {
        let fam = |out, retrans| RawTcp {
            out_segs: out,
            retrans_segs: retrans,
            modulus: 1 << 32,
            ..RawTcp::default()
        };
        let mut t = Tcp::default();
        let prev = [fam(1_000, 10), fam(0, 0)];
        let cur = [fam(1_900, 19), fam(100, 1)];
        assert!(t.update(&prev, &cur, 2.0).is_some());
        assert_eq!(t.out_segs_per_s, 500.);
        assert_eq!(t.retrans_pct, Some(1.0));
        assert!(t.update(&prev, &cur[..1], 1.0).is_none());
        let idle = [fam(1_900, 19), fam(100, 1)];
        t.update(&cur, &idle, 1.0);
        assert_eq!(t.retrans_pct, None);
    }
}

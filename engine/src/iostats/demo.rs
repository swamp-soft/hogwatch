//! Invented counters for documentation captures and the web demo. See [`crate::demo`].

use crate::clock::Instant;
use std::time::Duration;

use super::{Dashboard, HISTORY, Media, Method, Probe, Raw, Role, Wifi, disk, net, probe};
use crate::demo::wave;

/// A rate around `mid` that never goes negative.
fn rate(mid: f32, i: usize, seed: usize) -> u64 {
    (mid * (1. + 0.55 * wave(i, seed))).max(0.) as u64
}

/// The counters behind the invented traffic. They only ever grow, as real ones do.
#[derive(Debug)]
pub struct Demo {
    start: Instant,
    step: usize,
    wired: net::Counters,
    vpn: net::Counters,
    tcp: net::RawTcp,
    disks: [(disk::RawDisk, f32, f32); 2],
}

impl Demo {
    fn new() -> Self {
        let disks = [
            ("Disk 0", "Example NVMe 2TB", "NVMe", 310e6, 148e6),
            ("Disk 1", "Example SSD 1TB", "SATA", 22e6, 4e6),
        ]
        .map(|(device, model, kind, read, write)| {
            let raw = disk::RawDisk {
                key: device.into(),
                device: device.into(),
                model: Some(model.into()),
                kind: Some(kind),
                read_us: Some(0),
                write_us: Some(0),
                busy_us: Some(0),
                queue: Some(1),
                ..Default::default()
            };
            (raw, read, write)
        });
        Self {
            start: Instant::now(),
            step: 0,
            wired: Default::default(),
            vpn: Default::default(),
            tcp: Default::default(),
            disks,
        }
    }

    /// Add one more second to `d`.
    pub fn advance(&mut self, d: &mut Dashboard) {
        let i = self.step;
        for (c, down, up, seed) in [
            (&mut self.wired, 41e6, 6.2e6, 1),
            (&mut self.vpn, 1.4e6, 0.3e6, 3),
        ] {
            let (rx, tx) = (rate(down, i, seed), rate(up, i, seed + 1));
            c.rx_bytes += rx;
            c.tx_bytes += tx;
            c.rx_packets += rx / 1180;
            c.tx_packets += tx / 640;
        }
        self.tcp.out_segs += 9_400;
        self.tcp.retrans_segs += rate(11., i, 5);
        for (n, (raw, read, write)) in self.disks.iter_mut().enumerate() {
            let (r, w) = (rate(*read, i, 6 + n), rate(*write, i, 8 + n));
            let (reads, writes) = (r / 98_000, w / 61_000);
            raw.read_bytes += r;
            raw.write_bytes += w;
            raw.reads += reads;
            raw.writes += writes;
            raw.read_us = raw.read_us.map(|t| t + reads * 140);
            raw.write_us = raw.write_us.map(|t| t + writes * 60);
            raw.busy_us = raw
                .busy_us
                .map(|t| t + (reads * 70 + writes * 30).min(900_000));
        }
        let link = |key: &str, media, virtual_, link_bps, counters| net::RawInterface {
            key: key.into(),
            name: key.into(),
            media,
            virtual_,
            mtu: Some(1500),
            link_bps,
            counters,
            modulus: 0,
        };
        let raw = Raw {
            interfaces: vec![
                link(
                    "Ethernet",
                    Media::Ethernet,
                    false,
                    Some(2_500_000_000),
                    self.wired,
                ),
                link("Example VPN", Media::Tunnel, true, None, self.vpn),
            ],
            tcp: vec![self.tcp],
            wifi: vec![Wifi {
                interface: "Wi-Fi".into(),
                signal_dbm: Some(-52),
                quality_pct: Some(88),
                rx_mbps: Some(1201.),
                tx_mbps: Some(1081.),
                channel: Some(44),
                band: Some("5 GHz"),
                phy: Some("802.11ax"),
            }],
            disks: self.disks.iter().map(|(raw, ..)| raw.clone()).collect(),
        };
        d.update(self.start + Duration::from_secs(i as u64), raw, vec![]);
        d.probes = probes(i.saturating_sub(HISTORY));
        self.step += 1;
    }
}

fn probes(step: usize) -> Vec<Probe> {
    [
        ("Gateway", Role::Gateway, 0.7, 0.2),
        ("DNS resolver", Role::DnsResolver, 9.4, 1.6),
    ]
    .into_iter()
    .enumerate()
    .map(|(n, (label, role, mid, swing))| {
        let history: Vec<_> = (0..60)
            .map(|i| Some(mid + swing * wave(i + step, 10 + n)))
            .collect();
        Probe {
            label: label.into(),
            role,
            method: Some(Method::Icmp),
            stats: probe::stats(&history.iter().copied().collect()),
            history,
        }
    })
    .collect()
}

impl Dashboard {
    /// A full history of invented traffic, run through the same counters as live samples.
    pub fn demo() -> (Self, Demo) {
        let mut source = Demo::new();
        let mut d = Self::default();
        for _ in 0..=HISTORY {
            source.advance(&mut d);
        }
        (d, source)
    }
}

//! Linux counters from sysfs and procfs. Every reader takes a root so fixtures can stand in.
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;

#[cfg(target_os = "linux")]
use super::Raw;
use super::Wifi;
use super::disk::RawDisk;
use super::net::{Counters, Media, RawInterface, RawTcp};

fn read(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(1 << 20)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

fn number(path: &Path) -> Option<u64> {
    read(path)?.trim().parse().ok()
}

/// Up, non-loopback interfaces under `<root>/sys/class/net`.
pub(super) fn interfaces(root: &Path) -> Vec<RawInterface> {
    let class = root.join("sys/class/net");
    let Ok(entries) = std::fs::read_dir(&class) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten().take(256) {
        let name = entry.file_name().to_string_lossy().into_owned();
        let dir = class.join(&name);
        let kind = number(&dir.join("type")).unwrap_or(0);
        // ARPHRD_LOOPBACK
        if kind == 772 {
            continue;
        }
        let state = read(&dir.join("operstate")).unwrap_or_default();
        let flags = read(&dir.join("flags"))
            .and_then(|f| u64::from_str_radix(f.trim().trim_start_matches("0x"), 16).ok())
            .unwrap_or(0);
        let up = match state.trim() {
            "up" => true,
            // Tunnels and some virtual devices report no carrier state.
            "unknown" => flags & 1 != 0 && number(&dir.join("carrier")) == Some(1),
            _ => false,
        };
        if !up {
            continue;
        }
        let stat = |f: &str| number(&dir.join("statistics").join(f)).unwrap_or(0);
        // A symlink into /sys/devices/virtual marks software devices such as bridges and veths.
        let virtual_ = std::fs::read_link(&dir)
            .map(|t| t.to_string_lossy().contains("/virtual/"))
            .unwrap_or(false);
        let media = if dir.join("wireless").exists() || dir.join("phy80211").exists() {
            Media::Wifi
        } else if matches!(kind, 65534 | 776 | 778 | 768) {
            // ARPHRD_NONE (tun, wireguard), SIT, IPGRE, TUNNEL
            Media::Tunnel
        } else if virtual_ {
            Media::Virtual
        } else if kind == 1 {
            Media::Ethernet
        } else {
            Media::Other
        };
        // A tunnel's traffic also crosses a physical interface; one that never carried a byte
        // holds none of this machine's traffic.
        let virtual_ = virtual_ || media == Media::Tunnel;
        if virtual_ && stat("rx_bytes") == 0 && stat("tx_bytes") == 0 {
            continue;
        }
        out.push(RawInterface {
            key: name.clone(),
            name,
            media,
            virtual_,
            mtu: number(&dir.join("mtu")).and_then(super::net::mtu),
            // Mb/s, or -1 when unknown, which fails to parse as u64.
            link_bps: number(&dir.join("speed"))
                .filter(|s| *s > 0)
                .and_then(|s| s.checked_mul(1_000_000)),
            counters: Counters {
                rx_bytes: stat("rx_bytes"),
                tx_bytes: stat("tx_bytes"),
                rx_packets: stat("rx_packets"),
                tx_packets: stat("tx_packets"),
                rx_errors: stat("rx_errors"),
                tx_errors: stat("tx_errors"),
                rx_drops: stat("rx_dropped"),
                tx_drops: stat("tx_dropped"),
            },
            modulus: 0,
        });
    }
    out
}

/// System-wide TCP counters from `<root>/proc/net/snmp`.
pub(super) fn tcp(root: &Path) -> Option<RawTcp> {
    let text = read(&root.join("proc/net/snmp"))?;
    let mut lines = text.lines().filter(|l| l.starts_with("Tcp:"));
    let names: Vec<&str> = lines.next()?.split_whitespace().collect();
    let values: Vec<&str> = lines.next()?.split_whitespace().collect();
    let field = |name: &str| -> Option<u64> {
        let i = names.iter().position(|n| *n == name)?;
        values.get(i)?.parse().ok()
    };
    Some(RawTcp {
        out_segs: field("OutSegs")?,
        retrans_segs: field("RetransSegs")?,
        out_rsts: field("OutRsts"),
        estab_resets: field("EstabResets").unwrap_or(0),
        attempt_fails: field("AttemptFails").unwrap_or(0),
        modulus: 0,
    })
}

/// Signal levels from `<root>/proc/net/wireless`. The collector adds rates and channels from
/// nl80211.
pub(super) fn wifi(root: &Path) -> Vec<Wifi> {
    let Some(text) = read(&root.join("proc/net/wireless")) else {
        return Vec::new();
    };
    text.lines()
        .skip(2)
        .filter_map(|line| {
            let (name, rest) = line.split_once(':')?;
            let fields: Vec<&str> = rest.split_whitespace().collect();
            let level: f32 = fields.get(2)?.trim_end_matches('.').parse().ok()?;
            Some(Wifi {
                interface: name.trim().to_string(),
                // Drivers that report a relative level use positive numbers. Keep dBm only.
                signal_dbm: (-120. ..0.).contains(&level).then_some(level as i32),
                ..Wifi::default()
            })
        })
        .take(16)
        .collect()
}

/// Whole disks from `<root>/proc/diskstats`. Partitions, loop, RAM and zram devices are skipped.
pub(super) fn disks(root: &Path) -> Vec<RawDisk> {
    let Some(text) = read(&root.join("proc/diskstats")) else {
        return Vec::new();
    };
    let block = root.join("sys/block");
    let mut out = Vec::new();
    for line in text.lines().take(4096) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 14 {
            continue;
        }
        let name = f[2];
        let whole = block.join(name).exists();
        if !whole
            || ["loop", "ram", "zram", "fd", "sr"]
                .iter()
                .any(|p| name.starts_with(p))
        {
            continue;
        }
        let n = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok());
        let (Some(reads), Some(read_sectors), Some(read_ms)) = (n(3), n(5), n(6)) else {
            continue;
        };
        let (Some(writes), Some(write_sectors), Some(write_ms)) = (n(7), n(9), n(10)) else {
            continue;
        };
        let model =
            read(&block.join(name).join("device/model")).and_then(|m| crate::hardware::clean(&m));
        // Device mapper (LVM, LUKS) and software RAID sit on other disks in this list.
        let stacked = name.starts_with("dm-") || name.starts_with("md");
        let kind = if name.starts_with("dm-") {
            Some("device mapper")
        } else if name.starts_with("md") {
            Some("RAID")
        } else {
            None
        };
        out.push(RawDisk {
            key: name.to_string(),
            device: name.to_string(),
            model,
            kind,
            // The kernel always counts 512-byte sectors here.
            read_bytes: read_sectors.saturating_mul(512),
            write_bytes: write_sectors.saturating_mul(512),
            reads,
            writes,
            read_us: Some(read_ms.saturating_mul(1000)),
            write_us: Some(write_ms.saturating_mul(1000)),
            busy_us: n(12).map(|ms| ms.saturating_mul(1000)),
            queue: n(11).map(|q| q.min(u64::from(u32::MAX)) as u32),
            ops_modulus: 0,
            stacked,
        });
    }
    out
}

/// The default gateway from `<root>/proc/net/route`, lowest metric first.
pub(super) fn gateway(root: &Path) -> Option<IpAddr> {
    let text = read(&root.join("proc/net/route"))?;
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            let (dest, gw, flags, metric) = (f.get(1)?, f.get(2)?, f.get(3)?, f.get(6)?);
            let flags = u32::from_str_radix(flags, 16).ok()?;
            // RTF_UP and RTF_GATEWAY on the default route.
            if *dest != "00000000" || flags & 0x3 != 0x3 {
                return None;
            }
            let raw = u32::from_str_radix(gw, 16).ok()?;
            // The kernel prints the in-memory (network-order) address as a host-order number.
            let ip = Ipv4Addr::from(raw.to_ne_bytes());
            if ip.is_unspecified() || ip.is_loopback() {
                return None;
            }
            Some((metric.parse::<u32>().unwrap_or(u32::MAX), ip))
        })
        .min_by_key(|(metric, _)| *metric)
        .map(|(_, ip)| IpAddr::V4(ip))
}

/// Reads every counter the I/O view shows. The nl80211 socket is kept between samples while a
/// Wi-Fi interface is up.
#[cfg(target_os = "linux")]
#[derive(Default)]
pub(super) struct Collector {
    nl80211: Option<super::nl80211::Client>,
    tried: Option<std::time::Instant>,
}

#[cfg(target_os = "linux")]
impl Collector {
    pub fn collect(&mut self) -> Raw {
        let root = Path::new("/");
        let interfaces = interfaces(root);
        let mut wifi = wifi(root);
        self.links(root, &interfaces, &mut wifi);
        Raw {
            interfaces,
            tcp: tcp(root).into_iter().collect(),
            wifi,
            disks: disks(root),
        }
    }

    /// Rates, channel, band and PHY from nl80211 for each Wi-Fi interface that is up.
    fn links(&mut self, root: &Path, interfaces: &[RawInterface], wifi: &mut Vec<Wifi>) {
        let radios: Vec<&RawInterface> = interfaces
            .iter()
            .filter(|i| i.media == Media::Wifi)
            .collect();
        if radios.is_empty() {
            self.nl80211 = None;
            return;
        }
        if self.nl80211.is_none() && self.tried.is_none_or(|t| t.elapsed() >= super::REDISCOVER) {
            self.tried = Some(std::time::Instant::now());
            self.nl80211 = super::nl80211::Client::open();
        }
        let Some(client) = &mut self.nl80211 else {
            return;
        };
        for radio in radios {
            let index = number(&root.join("sys/class/net").join(&radio.name).join("ifindex"))
                .and_then(|i| u32::try_from(i).ok());
            let Some(link) = index.and_then(|i| client.link(i)) else {
                continue;
            };
            let at = match wifi.iter().position(|w| w.interface == radio.name) {
                Some(at) => at,
                None => {
                    wifi.push(Wifi {
                        interface: radio.name.clone(),
                        ..Wifi::default()
                    });
                    wifi.len() - 1
                }
            };
            if let Some(w) = wifi.get_mut(at) {
                w.signal_dbm = link.signal_dbm.or(w.signal_dbm);
                w.tx_mbps = link.tx_mbps;
                w.rx_mbps = link.rx_mbps;
                w.channel = link.channel;
                w.band = link.band;
                w.phy = link.phy;
            }
        }
    }

    pub fn targets(&mut self) -> Vec<super::probe::Spec> {
        use super::probe::{Host, Role, Spec};
        let root = Path::new("/");
        let mut out = Vec::new();
        if let Some(gw) = gateway(root) {
            out.push(Spec {
                role: Role::Gateway,
                host: Host::Addr(gw),
            });
        }
        // systemd-resolved lists its upstream servers separately from the stub.
        let dns = ["etc/resolv.conf", "run/systemd/resolve/resolv.conf"]
            .iter()
            .find_map(|p| super::probe::resolver(&read(&root.join(p))?));
        if let Some(dns) = dns {
            out.push(Spec {
                role: Role::DnsResolver,
                host: Host::Addr(dns),
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::probe::resolver;
    use super::*;
    use std::path::PathBuf;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU32, Ordering};
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "hogwatch-iostats-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, rel: &str, text: &str) {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn netdev(f: &Fixture, name: &str, kind: u32, state: &str, rx: u64) {
        let base = format!("sys/class/net/{name}");
        f.write(&format!("{base}/type"), &format!("{kind}\n"));
        f.write(&format!("{base}/operstate"), &format!("{state}\n"));
        f.write(&format!("{base}/flags"), "0x1003\n");
        f.write(&format!("{base}/carrier"), "1\n");
        f.write(&format!("{base}/mtu"), "1500\n");
        f.write(&format!("{base}/speed"), "1000\n");
        f.write(&format!("{base}/statistics/rx_bytes"), &format!("{rx}\n"));
        for s in [
            "tx_bytes",
            "rx_packets",
            "tx_packets",
            "rx_errors",
            "tx_errors",
            "rx_dropped",
        ] {
            f.write(&format!("{base}/statistics/{s}"), "7\n");
        }
    }

    #[test]
    fn interfaces_skip_loopback_and_down_links() {
        let f = Fixture::new();
        netdev(&f, "eth0", 1, "up", 1234);
        netdev(&f, "lo", 772, "unknown", 1);
        netdev(&f, "eth1", 1, "down", 1);
        netdev(&f, "wlan0", 1, "up", 5);
        f.write("sys/class/net/wlan0/wireless/x", "");
        netdev(&f, "wg0", 65534, "unknown", 5);
        let mut list = interfaces(&f.0);
        list.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<_> = list.iter().map(|i| (i.name.as_str(), i.media)).collect();
        assert_eq!(
            names,
            [
                ("eth0", Media::Ethernet),
                ("wg0", Media::Tunnel),
                ("wlan0", Media::Wifi)
            ]
        );
        let eth = &list[0];
        assert_eq!(eth.counters.rx_bytes, 1234);
        assert_eq!(eth.counters.tx_drops, 0, "a missing counter reads as zero");
        assert_eq!(eth.link_bps, Some(1_000_000_000));
    }

    #[test]
    fn diskstats_keep_whole_disks_in_bytes_and_microseconds() {
        let f = Fixture::new();
        f.write(
            "proc/diskstats",
            "\
 259       0 nvme0n1 1000 5 20000 400 500 3 8000 900 2 1200 1300 0 0 0 0
 259       1 nvme0n1p1 900 5 18000 380 400 3 7000 800 0 1000 1100 0 0 0 0
   7       0 loop0 10 0 80 1 0 0 0 0 0 1 1 0 0 0 0
 253       0 dm-0 5 0 40 1 6 0 48 2 0 3 3
   9       0 md127 1 0 8 0 1 0 8 0 0 0 0
",
        );
        for d in ["nvme0n1", "loop0", "dm-0", "md127"] {
            f.write(&format!("sys/block/{d}/dev"), "0:0\n");
        }
        f.write("sys/block/nvme0n1/device/model", "Fixture SSD 1TB   \n");
        let list = disks(&f.0);
        let names: Vec<_> = list.iter().map(|d| (d.device.as_str(), d.kind)).collect();
        assert_eq!(
            names,
            [
                ("nvme0n1", None),
                ("dm-0", Some("device mapper")),
                ("md127", Some("RAID"))
            ]
        );
        let nvme = &list[0];
        assert_eq!(nvme.model.as_deref(), Some("Fixture SSD 1TB"));
        assert_eq!(
            (nvme.read_bytes, nvme.write_bytes),
            (20000 * 512, 8000 * 512)
        );
        assert_eq!((nvme.reads, nvme.writes), (1000, 500));
        assert_eq!(nvme.read_us, Some(400_000));
        assert_eq!(nvme.busy_us, Some(1_200_000));
        assert_eq!(nvme.queue, Some(2));
        // Older kernels print 11 counters; dm-0 above has exactly that many.
        assert_eq!(list[1].busy_us, Some(3_000));
    }

    #[test]
    fn missing_and_malformed_proc_files_read_as_nothing() {
        let f = Fixture::new();
        assert!(interfaces(&f.0).is_empty());
        assert!(disks(&f.0).is_empty());
        assert_eq!(tcp(&f.0), None);
        assert!(wifi(&f.0).is_empty());
        assert_eq!(gateway(&f.0), None);
        f.write("proc/net/snmp", "Tcp: OutSegs RetransSegs\nTcp: 12\n");
        assert_eq!(tcp(&f.0), None, "a value missing from the row");
        f.write("proc/diskstats", "   8 0 sda 1 2\n\n garbage\n");
        f.write("sys/block/sda/stat", "");
        assert!(disks(&f.0).is_empty(), "too few fields");
        f.write(
            "proc/net/route",
            "Iface Destination Gateway Flags\neth0 00000000 zz 0003 0 0 0\n",
        );
        assert_eq!(gateway(&f.0), None);
        f.write("proc/net/wireless", "h1\nh2\nwlan0: 0000 50. -256. -95.\n");
        assert_eq!(wifi(&f.0)[0].signal_dbm, None, "an out-of-range level");
    }

    /// Reads this machine's counters. No traffic is sent.
    #[cfg(target_os = "linux")]
    #[test]
    fn live_counters_read_without_root() {
        let mut collector = Collector::default();
        let raw = collector.collect();
        assert!(!raw.tcp.is_empty(), "/proc/net/snmp");
        for i in &raw.interfaces {
            assert!(!i.name.is_empty() && i.key == i.name);
        }
        let _ = collector.targets();
    }

    #[test]
    fn tcp_wifi_gateway_and_resolver_parse_from_proc() {
        let f = Fixture::new();
        f.write(
            "proc/net/snmp",
            "Ip: Forwarding DefaultTTL\nIp: 1 64\n\
Tcp: RtoAlgorithm RtoMin RtoMax MaxConn ActiveOpens PassiveOpens AttemptFails EstabResets CurrEstab InSegs OutSegs RetransSegs InErrs OutRsts InCsumErrors\n\
Tcp: 1 200 120000 -1 100 5 3 4 10 5000 6000 60 0 9 0\n",
        );
        let t = tcp(&f.0).unwrap();
        assert_eq!(
            (t.out_segs, t.retrans_segs, t.out_rsts),
            (6000, 60, Some(9))
        );
        assert_eq!((t.estab_resets, t.attempt_fails), (4, 3));
        f.write(
            "proc/net/wireless",
            "Inter-| sta-|   Quality        |   Discarded packets\n face | tus | link level noise |  nwid  crypt\n wlan0: 0000   54.  -56.  -256        0      0\n",
        );
        assert_eq!(wifi(&f.0)[0].signal_dbm, Some(-56));
        f.write(
            "proc/net/route",
            "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n\
wlan0\t00000000\t0102A8C0\t0003\t0\t0\t600\t00000000\n\
eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\n\
eth0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\n",
        );
        assert_eq!(gateway(&f.0), Some("192.168.1.1".parse().unwrap()));
        assert_eq!(
            resolver(
                "# stub\nnameserver 127.0.0.53\nnameserver fe80::1%eth0\nnameserver 9.9.9.9\n"
            ),
            Some("9.9.9.9".parse().unwrap())
        );
        assert_eq!(resolver("nameserver 127.0.0.53\n"), None);
    }
}

//! Latency and loss probes: the only traffic Hogwatch sends.
//!
//! One small echo per second per target, from one thread per target, and only while something
//! keeps asking for samples. A target is the default gateway, the first DNS resolver (both are
//! already contacted by this machine) or an address the user typed. Results stay in a rolling
//! 60-probe window.
use crate::clock::Instant;
use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::Serialize;

/// Probes kept per target.
pub const WINDOW: usize = 60;
/// Targets the user can add on top of the gateway and the resolver.
pub const MAX_CUSTOM: usize = 6;
/// How long probing continues after the next sample is due, in case it comes late.
pub(crate) const LINGER: Duration = Duration::from_secs(3);
/// A pause longer than this starts a fresh window, so stats never span a gap.
const STALE: Duration = Duration::from_secs(5);
pub(crate) const TIMEOUT: Duration = Duration::from_secs(1);
/// Bytes of echo payload.
pub(crate) const PAYLOAD: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
/// Why a target is probed. Gateway and resolver addresses are never shown.
pub enum Role {
    /// The default gateway: the local router.
    Gateway,
    /// The first DNS resolver the OS uses.
    DnsResolver,
    /// A target the user added.
    Custom,
}

impl Role {
    /// The label shown for a gateway or resolver target.
    pub fn label(self) -> &'static str {
        match self {
            Self::Gateway => "gateway",
            Self::DnsResolver => "DNS resolver",
            Self::Custom => "custom",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
/// How round trips are measured.
pub enum Method {
    /// ICMP echo.
    Icmp,
    /// TCP connection setup time, when this system refuses unprivileged ICMP.
    Tcp,
}

impl Method {
    /// "ICMP" or "TCP".
    pub fn label(self) -> &'static str {
        match self {
            Self::Icmp => "ICMP",
            Self::Tcp => "TCP",
        }
    }
}

/// Where a probe goes. Gateway and resolver addresses are never shown or exported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Spec {
    pub role: Role,
    pub host: Host,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Host {
    Addr(IpAddr),
    /// A name the user typed. Resolved on the probe thread, again after repeated losses.
    Name(String),
}

impl Spec {
    fn key(&self) -> String {
        match &self.host {
            Host::Addr(a) => format!("{:?}/{a}", self.role),
            Host::Name(n) => format!("{:?}/{n}", self.role),
        }
    }

    /// The label shown for this target: its role, or what the user typed.
    fn label(&self) -> String {
        match (&self.role, &self.host) {
            (Role::Custom, Host::Addr(a)) => a.to_string(),
            (Role::Custom, Host::Name(n)) => n.clone(),
            (role, _) => role.label().into(),
        }
    }

    /// The TCP port for the fallback method: DNS for the resolver, HTTP for others.
    fn port(&self) -> u16 {
        if self.role == Role::DnsResolver {
            53
        } else {
            80
        }
    }
}

/// Parse a target the user typed: an IP address or a host name. Anything else is refused.
pub fn parse_custom(text: &str) -> Result<String, &'static str> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Type an IP address or a host name.");
    }
    if let Ok(addr) = text.trim_matches(['[', ']']).parse::<IpAddr>() {
        if addr.is_unspecified() || addr.is_multicast() || addr == IpAddr::from([255; 4]) {
            return Err("Use a unicast address.");
        }
        if matches!(addr, IpAddr::V6(v6) if v6.segments()[0] & 0xffc0 == 0xfe80) {
            return Err("Link-local IPv6 addresses need an interface. Use another address.");
        }
        return Ok(addr.to_string());
    }
    let valid = text.len() <= 253
        && text.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        });
    if valid {
        Ok(text.to_ascii_lowercase())
    } else {
        Err("Use an IP address or a host name such as example.com.")
    }
}

pub(crate) fn custom_spec(text: &str) -> Option<Spec> {
    let text = parse_custom(text).ok()?;
    Some(Spec {
        role: Role::Custom,
        host: match text.parse() {
            Ok(addr) => Host::Addr(addr),
            Err(_) => Host::Name(text),
        },
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
/// The result of one probe.
pub enum Outcome {
    /// An answer, after this long.
    Reply(Duration),
    /// No answer within the timeout.
    Lost,
}

/// Sends one probe and waits for its answer. Each probe thread owns one.
pub trait Prober: Send {
    /// Sends one probe to `addr` and waits up to `timeout`. `port` is for the TCP fallback.
    fn probe(&mut self, addr: IpAddr, port: u16, timeout: Duration) -> Outcome;
    /// The method the last probe used.
    fn method(&self) -> Method;
}

/// Statistics over the probes in the window.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Stats {
    /// Probes in the window.
    pub sent: u32,
    /// Probes that got an answer.
    pub received: u32,
    /// Share of probes without an answer, in percent.
    pub loss_pct: Option<f32>,
    #[serde(rename = "rtt_ms")]
    /// Round-trip statistics over the answered probes.
    pub rtt: Rtt,
    /// RFC 3550 interarrival-style mean deviation of consecutive round trips, in milliseconds.
    pub jitter_ms: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
/// Round-trip statistics in milliseconds.
pub struct Rtt {
    /// The latest answered probe, or `None` after a loss.
    pub last: Option<f32>,
    /// Fastest round trip.
    pub min: Option<f32>,
    /// Mean round trip.
    pub avg: Option<f32>,
    /// Slowest round trip.
    pub max: Option<f32>,
    /// 95th percentile, nearest rank.
    pub p95: Option<f32>,
}

/// Probe results, newest last: a round trip in milliseconds, or `None` for a loss.
pub fn stats(results: &VecDeque<Option<f32>>) -> Stats {
    let sent = results.len() as u32;
    let rtts: Vec<f32> = results.iter().flatten().copied().collect();
    let received = rtts.len() as u32;
    let mut sorted = rtts.clone();
    sorted.sort_by(f32::total_cmp);
    let p95 = (!sorted.is_empty()).then(|| {
        // Nearest rank.
        let rank = (0.95 * sorted.len() as f32).ceil() as usize;
        sorted[rank.clamp(1, sorted.len()) - 1]
    });
    let mut jitter = None::<f32>;
    let mut previous = None;
    for r in results {
        match (*r, previous) {
            (Some(now), Some(before)) => {
                let d: f32 = now - before;
                let j = jitter.unwrap_or(0.);
                jitter = Some(j + (d.abs() - j) / 16.);
                previous = Some(now);
            }
            (Some(now), None) => previous = Some(now),
            (None, _) => {}
        }
    }
    Stats {
        sent,
        received,
        loss_pct: (sent > 0).then(|| (sent - received) as f32 * 100. / sent as f32),
        rtt: Rtt {
            last: results.back().copied().flatten(),
            min: sorted.first().copied(),
            max: sorted.last().copied(),
            avg: (!rtts.is_empty()).then(|| rtts.iter().sum::<f32>() / rtts.len() as f32),
            p95,
        },
        jitter_ms: jitter,
    }
}

/// How a target is doing, for colouring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    /// No probe has run yet.
    Unknown,
    /// Low latency and no loss.
    Good,
    /// Some loss or raised latency.
    Fair,
    /// Heavy loss or high latency.
    Poor,
}

/// One target's current window, as shown and exported.
#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    /// "gateway", "DNS resolver", or the target as the user typed it.
    pub label: String,
    /// Why the target is probed.
    pub role: Role,
    /// How the latest probe measured, once one has run.
    pub method: Option<Method>,
    #[serde(flatten)]
    /// Loss, round trips and jitter over the window.
    pub stats: Stats,
    /// Round trips in the window, oldest first. A loss is `None`.
    #[serde(skip)]
    pub history: Vec<Option<f32>>,
}

impl Snapshot {
    /// How the target is doing, for colouring.
    pub fn health(&self) -> Health {
        let s = &self.stats;
        let (Some(loss), Some(p95)) = (s.loss_pct, s.rtt.p95) else {
            return if s.sent > 0 {
                Health::Poor
            } else {
                Health::Unknown
            };
        };
        // A local gateway should answer within a few milliseconds.
        let (fair, poor) = if self.role == Role::Gateway {
            (10., 50.)
        } else {
            (80., 200.)
        };
        if loss >= 5. || p95 >= poor {
            Health::Poor
        } else if loss > 0. || p95 >= fair {
            Health::Fair
        } else {
            Health::Good
        }
    }
}

struct Window {
    results: VecDeque<Option<f32>>,
    method: Option<Method>,
}

struct Thread {
    spec: Spec,
    stop: Arc<AtomicBool>,
    window: Arc<Mutex<Window>>,
}

/// One probe thread per target. Dropping the set stops every thread within about a second.
pub(crate) struct ProbeSet {
    base: Instant,
    /// Milliseconds after `base` of the latest request for samples, plus one. Zero means never.
    demand: Arc<AtomicU64>,
    threads: BTreeMap<String, Thread>,
    order: Vec<String>,
    every: Duration,
    factory: Arc<dyn Fn() -> Box<dyn Prober> + Send + Sync>,
}

impl ProbeSet {
    pub fn new(factory: Arc<dyn Fn() -> Box<dyn Prober> + Send + Sync>) -> Self {
        Self::with_interval(factory, Duration::from_secs(1))
    }

    pub fn with_interval(
        factory: Arc<dyn Fn() -> Box<dyn Prober> + Send + Sync>,
        every: Duration,
    ) -> Self {
        Self {
            base: Instant::now(),
            demand: Arc::new(AtomicU64::new(0)),
            threads: BTreeMap::new(),
            order: Vec::new(),
            every,
            factory,
        }
    }

    /// Keep probing for `hold` from now: the sampling interval plus [`LINGER`], so probes
    /// run without gaps between samples. Without calls, every thread goes idle.
    pub fn demand(&self, hold: Duration) {
        let now = u64::try_from(self.base.elapsed().as_millis()).unwrap_or(u64::MAX);
        let hold = u64::try_from(hold.as_millis()).unwrap_or(u64::MAX);
        self.demand
            .store(now.saturating_add(hold).max(1), Ordering::Relaxed);
    }

    /// Start threads for new targets and stop those no longer wanted.
    pub fn set_targets(&mut self, specs: &[Spec]) {
        let wanted: Vec<String> = specs.iter().map(Spec::key).collect();
        self.threads.retain(|key, t| {
            let keep = wanted.contains(key);
            if !keep {
                t.stop.store(true, Ordering::Relaxed);
            }
            keep
        });
        for spec in specs {
            let key = spec.key();
            if self.threads.contains_key(&key) {
                continue;
            }
            let thread = Thread {
                spec: spec.clone(),
                stop: Arc::new(AtomicBool::new(false)),
                window: Arc::new(Mutex::new(Window {
                    results: VecDeque::with_capacity(WINDOW),
                    method: None,
                })),
            };
            let run = Run {
                spec: spec.clone(),
                stop: thread.stop.clone(),
                window: thread.window.clone(),
                demand: self.demand.clone(),
                base: self.base,
                every: self.every,
                factory: self.factory.clone(),
            };
            if std::thread::Builder::new()
                .name("io-probe".into())
                .spawn(move || run.run())
                .is_ok()
            {
                self.threads.insert(key, thread);
            }
        }
        self.order = wanted;
    }

    /// True when no probe thread runs.
    pub fn is_empty(&self) -> bool {
        self.threads.is_empty()
    }

    pub fn snapshots(&self) -> Vec<Snapshot> {
        self.order
            .iter()
            .filter_map(|key| {
                let t = self.threads.get(key)?;
                let w = t.window.lock().unwrap_or_else(PoisonError::into_inner);
                Some(Snapshot {
                    label: t.spec.label(),
                    role: t.spec.role,
                    method: w.method,
                    stats: stats(&w.results),
                    history: w.results.iter().copied().collect(),
                })
            })
            .collect()
    }
}

impl Drop for ProbeSet {
    fn drop(&mut self) {
        for t in self.threads.values() {
            t.stop.store(true, Ordering::Relaxed);
        }
    }
}

struct Run {
    spec: Spec,
    stop: Arc<AtomicBool>,
    window: Arc<Mutex<Window>>,
    demand: Arc<AtomicU64>,
    base: Instant,
    every: Duration,
    factory: Arc<dyn Fn() -> Box<dyn Prober> + Send + Sync>,
}

impl Run {
    fn wanted(&self) -> bool {
        let until = self.demand.load(Ordering::Relaxed);
        let now = u64::try_from(self.base.elapsed().as_millis()).unwrap_or(u64::MAX);
        now < until
    }

    fn sleep(&self, until: Instant) {
        // Short naps keep a stop or a new demand responsive.
        while !self.stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            if now >= until {
                return;
            }
            std::thread::sleep((until - now).min(Duration::from_millis(100)));
        }
    }

    fn run(self) {
        let mut prober: Option<Box<dyn Prober>> = None;
        let mut addr = None;
        let mut losses = 0u32;
        let mut next_lookup = None::<Instant>;
        let mut last = None::<Instant>;
        while !self.stop.load(Ordering::Relaxed) {
            if !self.wanted() {
                // Idle: wake promptly for a stop or a new request.
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            if last.is_some_and(|t| t.elapsed() > STALE) {
                let mut w = self.window.lock().unwrap_or_else(PoisonError::into_inner);
                w.results.clear();
            }
            let start = Instant::now();
            // Re-resolve a name after repeated losses, and retry a failed lookup only every
            // 30 seconds, so a bad name never turns into a DNS query a second.
            if (addr.is_none() || losses >= 5) && next_lookup.is_none_or(|t| Instant::now() >= t) {
                let found = resolve(&self.spec.host);
                next_lookup = found
                    .is_none()
                    .then(|| Instant::now() + Duration::from_secs(30));
                addr = found.or(addr);
                losses = 0;
            }
            let result = match addr {
                Some(a) => {
                    let p = prober.get_or_insert_with(|| (self.factory)());
                    let outcome = p.probe(a, self.spec.port(), TIMEOUT);
                    let method = p.method();
                    self.window
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .method = Some(method);
                    match outcome {
                        Outcome::Reply(d) => {
                            losses = 0;
                            Some(d.as_secs_f32() * 1000.)
                        }
                        Outcome::Lost => {
                            losses += 1;
                            None
                        }
                    }
                }
                None => None,
            };
            {
                let mut w = self.window.lock().unwrap_or_else(PoisonError::into_inner);
                if w.results.len() == WINDOW {
                    w.results.pop_front();
                }
                w.results.push_back(result);
            }
            last = Some(Instant::now());
            self.sleep(start + self.every);
        }
    }
}

fn resolve(host: &Host) -> Option<IpAddr> {
    match host {
        Host::Addr(a) => Some(*a),
        Host::Name(name) => {
            let addrs: Vec<IpAddr> = (name.as_str(), 0)
                .to_socket_addrs()
                .ok()?
                .map(|a| a.ip())
                .filter(|ip| !ip.is_unspecified() && !ip.is_multicast())
                .take(16)
                .collect();
            // Prefer IPv4, which every probe method supports.
            addrs
                .iter()
                .find(|a| a.is_ipv4())
                .or(addrs.first())
                .copied()
        }
    }
}

/// A reply time measured on this side, for probers whose OS reports whole milliseconds.
pub(crate) fn measured(start: Instant) -> Outcome {
    Outcome::Reply(start.elapsed())
}

/// The first usable resolver in a resolv.conf. Loopback stubs (systemd-resolved, macOS
/// mDNSResponder) and link-local addresses, which need a scope, don't count.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn resolver(text: &str) -> Option<IpAddr> {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("nameserver"))
        .filter_map(|v| v.trim().split('%').next()?.parse::<IpAddr>().ok())
        .find(|ip| {
            !ip.is_loopback()
                && !ip.is_unspecified()
                && !matches!(ip, IpAddr::V6(v6) if v6.segments()[0] & 0xffc0 == 0xfe80)
        })
}

/// One TCP handshake, for when echo requests can't be sent. A refused connection also proves
/// the host answered, so it counts as a reply. The connection is closed at once; no data is sent.
pub(crate) fn tcp(addr: IpAddr, port: u16, timeout: Duration) -> Outcome {
    let start = Instant::now();
    match std::net::TcpStream::connect_timeout(&SocketAddr::new(addr, port), timeout) {
        Ok(_) => measured(start),
        Err(e)
            if e.kind() == std::io::ErrorKind::ConnectionRefused && start.elapsed() < timeout =>
        {
            measured(start)
        }
        Err(_) => Outcome::Lost,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn window(values: &[Option<f32>]) -> VecDeque<Option<f32>> {
        values.iter().copied().collect()
    }

    #[test]
    fn stats_count_loss_rank_p95_and_smooth_jitter() {
        assert_eq!(stats(&window(&[])), Stats::default());
        let s = stats(&window(&[Some(10.), None, Some(14.), Some(10.)]));
        assert_eq!((s.sent, s.received), (4, 3));
        assert_eq!(s.loss_pct, Some(25.));
        assert_eq!(s.rtt.last, Some(10.));
        assert_eq!((s.rtt.min, s.rtt.max), (Some(10.), Some(14.)));
        assert!((s.rtt.avg.unwrap() - 34. / 3.).abs() < 1e-4);
        // Jitter steps |14-10| then |10-14| through the 1/16 filter; the loss is skipped.
        let j1 = 4. / 16.;
        let j2 = j1 + (4. - j1) / 16.;
        assert!((s.jitter_ms.unwrap() - j2).abs() < 1e-5);
        // Nearest-rank p95 of 1..=100 is 95.
        let ramp: Vec<_> = (1..=100).map(|v| Some(v as f32)).collect();
        assert_eq!(stats(&window(&ramp)).rtt.p95, Some(95.));
        let lost = stats(&window(&[None, None]));
        assert_eq!(lost.loss_pct, Some(100.));
        assert_eq!(lost.rtt.avg, None);
    }

    #[test]
    fn health_thresholds_differ_for_the_gateway() {
        let snap = |role, results: &[Option<f32>]| Snapshot {
            label: String::new(),
            role,
            method: None,
            stats: stats(&window(results)),
            history: Vec::new(),
        };
        assert_eq!(snap(Role::Gateway, &[]).health(), Health::Unknown);
        assert_eq!(snap(Role::Gateway, &[Some(1.)]).health(), Health::Good);
        assert_eq!(snap(Role::Gateway, &[Some(20.)]).health(), Health::Fair);
        assert_eq!(snap(Role::DnsResolver, &[Some(20.)]).health(), Health::Good);
        assert_eq!(snap(Role::DnsResolver, &[None]).health(), Health::Poor);
        let some_loss: Vec<_> = (0..40).map(|i| (i != 0).then_some(5.)).collect();
        assert_eq!(snap(Role::DnsResolver, &some_loss).health(), Health::Fair);
    }

    #[test]
    fn custom_targets_accept_addresses_and_host_names_only() {
        assert_eq!(parse_custom(" 1.1.1.1 "), Ok("1.1.1.1".into()));
        assert_eq!(
            parse_custom("[2606:4700::1111]"),
            Ok("2606:4700::1111".into())
        );
        assert_eq!(parse_custom("Example.COM"), Ok("example.com".into()));
        for bad in [
            "",
            "0.0.0.0",
            "224.0.0.1",
            "a b",
            "http://x",
            "x..y",
            "-a.b",
            "a;rm",
        ] {
            assert!(parse_custom(bad).is_err(), "{bad}");
        }
        let spec = custom_spec("10.0.0.1").unwrap();
        assert_eq!(spec.label(), "10.0.0.1");
        let gw = Spec {
            role: Role::Gateway,
            host: Host::Addr("192.168.1.1".parse().unwrap()),
        };
        // The gateway's address never becomes its label.
        assert_eq!(gw.label(), "gateway");
        assert_eq!(gw.port(), 80);
    }

    struct Script {
        calls: Arc<AtomicUsize>,
        replies: Vec<Outcome>,
    }

    impl Prober for Script {
        fn probe(&mut self, _: IpAddr, _: u16, _: Duration) -> Outcome {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            self.replies[n % self.replies.len()]
        }
        fn method(&self) -> Method {
            Method::Icmp
        }
    }

    fn set(calls: &Arc<AtomicUsize>, replies: Vec<Outcome>) -> ProbeSet {
        let calls = calls.clone();
        ProbeSet::with_interval(
            Arc::new(move || {
                Box::new(Script {
                    calls: calls.clone(),
                    replies: replies.clone(),
                }) as Box<dyn Prober>
            }),
            Duration::from_millis(5),
        )
    }

    fn wait_for(cond: impl Fn() -> bool) {
        let start = Instant::now();
        while !cond() {
            assert!(start.elapsed() < Duration::from_secs(5), "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn probes_run_only_while_samples_are_requested() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut probes = set(
            &calls,
            vec![Outcome::Reply(Duration::from_millis(2)), Outcome::Lost],
        );
        probes.set_targets(&[Spec {
            role: Role::Gateway,
            host: Host::Addr("192.0.2.1".parse().unwrap()),
        }]);
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(calls.load(Ordering::SeqCst), 0, "probed without demand");
        probes.demand(LINGER);
        wait_for(|| calls.load(Ordering::SeqCst) >= 6);
        let snap = &probes.snapshots()[0];
        assert_eq!(snap.label, "gateway");
        assert_eq!(snap.method, Some(Method::Icmp));
        assert!(snap.stats.loss_pct.unwrap() > 0.);
        assert!(snap.stats.sent as usize <= WINDOW);
        // Removing the target stops its thread.
        probes.set_targets(&[]);
        assert!(probes.snapshots().is_empty());
        let before = calls.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(150));
        assert!(calls.load(Ordering::SeqCst) <= before + 1);
    }

    #[test]
    fn probing_stops_when_the_hold_runs_out() {
        let calls = Arc::new(AtomicUsize::new(0));
        let probes = {
            let mut p = set(&calls, vec![Outcome::Reply(Duration::from_millis(1))]);
            p.set_targets(&[custom_spec("192.0.2.7").unwrap()]);
            p
        };
        probes.demand(Duration::from_millis(200));
        wait_for(|| calls.load(Ordering::SeqCst) >= 2);
        std::thread::sleep(Duration::from_millis(300));
        let before = calls.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(150));
        assert!(
            calls.load(Ordering::SeqCst) <= before + 1,
            "still probing after the hold"
        );
    }

    #[test]
    fn the_window_keeps_sixty_probes() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut probes = set(&calls, vec![Outcome::Reply(Duration::from_millis(1))]);
        probes.set_targets(&[custom_spec("192.0.2.9").unwrap()]);
        probes.demand(LINGER);
        wait_for(|| {
            probes.demand(LINGER);
            calls.load(Ordering::SeqCst) > WINDOW + 5
        });
        let snap = &probes.snapshots()[0];
        assert_eq!(snap.stats.sent as usize, WINDOW);
        assert_eq!(snap.history.len(), WINDOW);
        assert_eq!(snap.label, "192.0.2.9");
    }
}

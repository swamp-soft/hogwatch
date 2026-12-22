//! Shared interactive sensor setup. A sample, config file, report or CLI
//! argument cannot start the helper. Only an explicit UI confirmation can.
use super::{Dashboard, Group, HelperStatus};
use crate::clock::Instant;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

#[cfg(windows)]
mod windows;

type LaunchResult = Result<(), &'static str>;

#[derive(Default, Debug)]
enum Phase {
    #[default]
    Idle,
    Starting(Receiver<LaunchResult>),
    Waiting(Instant),
    Failed(&'static str),
}

#[derive(Default, Debug)]
pub struct Setup {
    open: bool,
    phase: Phase,
    program: Option<PathBuf>,
}

impl Setup {
    pub fn open(&mut self) {
        #[cfg(windows)]
        self.open_with(windows::program());
        #[cfg(not(windows))]
        self.open_with(None);
    }

    /// Open with this helper on offer. A file that doesn't match the build never starts, whoever
    /// names it.
    #[doc(hidden)]
    pub fn open_with(&mut self, program: Option<PathBuf>) {
        self.open = true;
        self.program = program;
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn program(&self) -> Option<&Path> {
        self.program.as_deref()
    }

    pub fn pending(&self) -> bool {
        matches!(self.phase, Phase::Starting(_) | Phase::Waiting(_))
    }

    pub fn can_start(&self, d: &Dashboard, paused: bool) -> bool {
        self.open
            && !paused
            && d.samples > 0
            && d.helper == HelperStatus::Offline
            && self.program.is_some()
            && !self.pending()
    }

    /// Call only in response to the confirmation control in a live UI.
    pub fn confirm(&mut self, d: &Dashboard, paused: bool) {
        #[cfg(windows)]
        self.request(d, paused, windows::launch);
        #[cfg(not(windows))]
        self.request(d, paused, |_| {
            Err("The helper is only supported on Windows.")
        });
    }

    fn request(
        &mut self,
        d: &Dashboard,
        paused: bool,
        start: impl FnOnce(&Path) -> LaunchResult + Send + 'static,
    ) {
        if !self.can_start(d, paused) {
            return;
        }
        let Some(file) = self.program.clone() else {
            return;
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let job = std::thread::Builder::new()
            .name("sensor-start".into())
            .spawn(move || {
                let _ = tx.send(start(&file));
            });
        self.phase = if job.is_ok() {
            Phase::Starting(rx)
        } else {
            Phase::Failed("Could not start a worker. Try again.")
        };
    }

    /// Requesting launch is not proof of a connection. Wait for the normal
    /// reader to authenticate the server and decode a valid reply.
    pub fn poll(&mut self, d: &Dashboard) -> bool {
        let connected = matches!(d.helper, HelperStatus::Connected | HelperStatus::Empty);
        self.phase = match &self.phase {
            Phase::Starting(rx) => match rx.try_recv() {
                Ok(Ok(())) if connected => Phase::Idle,
                Ok(Ok(())) => Phase::Waiting(Instant::now()),
                Ok(Err(msg)) => Phase::Failed(msg),
                Err(mpsc::TryRecvError::Empty) => return false,
                Err(_) => Phase::Failed("The helper launch worker stopped."),
            },
            Phase::Waiting(_) | Phase::Failed(_) if connected => Phase::Idle,
            Phase::Waiting(at) if at.elapsed() >= Duration::from_secs(25) => Phase::Failed(
                "No verified reply. If another process owns the sensor pipe, close it and retry; check .NET 10, PawnIO and the Windows account.",
            ),
            _ => return false,
        };
        true
    }

    pub fn message(&self, d: &Dashboard, paused: bool) -> &'static str {
        if paused {
            return "Sampling paused. Resume to check current readings.";
        }
        if d.samples == 0 {
            return "Waiting for a sensor sample.";
        }
        match self.phase {
            Phase::Starting(_) => return "Requesting Windows approval for the verified helper…",
            Phase::Waiting(_) => return "Waiting for the first authenticated helper reading…",
            Phase::Failed(msg)
                if !matches!(d.helper, HelperStatus::Connected | HelperStatus::Empty) =>
            {
                return msg;
            }
            _ => {}
        }
        if let Some(msg) = d.guest_hint() {
            return msg;
        }
        if let Some(msg) = d.board_probe.message() {
            return msg;
        }
        match d.helper {
            #[cfg(target_os = "macos")]
            HelperStatus::NotApplicable => {
                d.hint().unwrap_or("Waiting for the macOS thermal state.")
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            HelperStatus::NotApplicable => {
                "Linux reads hwmon, thermal zones, powercap and supported NVIDIA drivers. A VM may hide host sensors."
            }
            HelperStatus::Offline if self.program.is_some() => {
                "Only the read-only helper requests administrator access. Requires PawnIO and .NET 10."
            }
            HelperStatus::Offline => {
                "Run a trusted hogwatch-sensors.exe as administrator or pair the apps with providers/windows/Build-Sensors.ps1."
            }
            HelperStatus::Connected => {
                "The helper is read-only and exits after 90 seconds without a reader."
            }
            _ => d.hint().unwrap_or("Waiting for the next hardware sample."),
        }
    }
}

pub const GROUPS: [Group; 8] = [
    Group::Cpu,
    Group::Board,
    Group::Fan,
    Group::CpuPower,
    Group::Gpu,
    Group::GpuPower,
    Group::Psu,
    Group::Drive,
];

pub fn notes(d: &Dashboard) -> impl Iterator<Item = &'static str> {
    [
        (d.count(Some(Group::Psu)) == 0)
            .then_some("PSU power needs a metered supply. Device watts can overlap."),
        (d.count(Some(Group::Fan)) > 0)
            .then_some("Numbered fans follow the controller. Verify their physical headers."),
        (cfg!(windows) && d.helper == HelperStatus::Offline && d.virtual_machine.is_none())
            .then_some(
                "LibreHardwareMonitor and Open Hardware Monitor can also share readings via WMI.",
            ),
    ]
    .into_iter()
    .flatten()
}

pub fn sources(d: &Dashboard) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    for channel in d.rows() {
        *counts.entry(channel.reading.source).or_default() += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_virtual_machine_points_at_the_hypervisor_rather_than_drivers_or_the_helper() {
        // Offline is the Windows default and would otherwise ask for the helper.
        let mut d = Dashboard {
            samples: 1,
            helper: HelperStatus::Offline,
            virtual_machine: Some(crate::sensors::VirtualMachine {
                vendor: Some("Amazon EC2".into()),
                product: None,
            }),
            ..Default::default()
        };
        let s = Setup::default();
        assert_eq!(s.message(&d, false), crate::sensors::GUEST_WITHOUT_SENSORS);
        d.virtual_machine = None;
        assert_ne!(s.message(&d, false), crate::sensors::GUEST_WITHOUT_SENSORS);
    }

    #[test]
    fn launch_failure_is_visible_until_a_helper_connects() {
        let mut d = Dashboard {
            samples: 1,
            ..Default::default()
        };
        let s = Setup {
            phase: Phase::Failed("launch failed"),
            ..Setup::default()
        };
        for state in [
            HelperStatus::Offline,
            HelperStatus::Busy,
            HelperStatus::Unavailable,
            HelperStatus::Invalid,
        ] {
            d.helper = state;
            assert_eq!(s.message(&d, false), "launch failed");
        }
        for state in [HelperStatus::Connected, HelperStatus::Empty] {
            d.helper = state;
            assert_ne!(s.message(&d, false), "launch failed");
        }
    }

    #[test]
    fn launch_requires_review_and_a_current_offline_sample() {
        let mut d = Dashboard {
            helper: HelperStatus::Offline,
            ..Default::default()
        };
        let mut s = Setup {
            program: Some("fixture".into()),
            ..Setup::default()
        };
        assert!(!s.can_start(&d, false));
        s.open = true;
        assert!(!s.can_start(&d, false));
        d.samples = 1;
        assert!(!s.can_start(&d, true));
        for state in [
            HelperStatus::Connected,
            HelperStatus::Empty,
            HelperStatus::Invalid,
            HelperStatus::Unavailable,
            HelperStatus::Busy,
        ] {
            d.helper = state;
            assert!(!s.can_start(&d, false));
        }
        d.helper = HelperStatus::Offline;
        assert!(s.can_start(&d, false));
        s.request(&d, false, |_| Ok(()));
        assert!(!s.can_start(&d, false));
        let start = Instant::now();
        while !s.poll(&d) {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        assert!(s.pending());
        assert!(s.message(&d, false).contains("authenticated helper"));
        d.helper = HelperStatus::Connected;
        assert!(s.poll(&d));
        assert!(!s.pending());
        s.close();
        d.helper = HelperStatus::Offline;
        assert!(!s.can_start(&d, false));
        s.open = true;
        s.phase = Phase::Waiting(Instant::now() - Duration::from_secs(30));
        assert!(s.poll(&d));
        assert!(s.message(&d, false).contains("No verified reply"));
        assert!(s.can_start(&d, false));
        s.program = None;
        assert!(!s.can_start(&d, false));
    }
}

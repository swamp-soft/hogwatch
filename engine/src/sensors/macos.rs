//! Mac sensors, read as a normal user without a prompt or elevated rights:
//!
//! - Apple's public thermal pressure signal. The OS owns its thresholds.
//! - Apple silicon die, board, storage and battery temperatures from the HID event system.
//! - Fan speeds and total system power from the System Management Controller, plus the
//!   documented CPU, GPU and enclosure temperature keys on Intel Macs.
//!
//! The HID and SMC interfaces are undocumented. Each is opened lazily and retried at most every
//! 30 seconds, and a missing interface, key or value leaves its channels absent.
mod hid;
mod smc;

use super::{Batch, Group, Reading, ThermalState};
use objc2_foundation::{NSProcessInfo, NSProcessInfoThermalState as State};
use std::time::{Duration, Instant};

/// The most fans read from one controller.
const FANS: u8 = 8;
const RETRY: Duration = Duration::from_secs(30);

/// Intel Mac temperature keys with a documented meaning. Apple silicon reports its temperatures
/// through the HID event system instead.
#[cfg(target_arch = "x86_64")]
const INTEL_TEMPERATURES: [(&[u8; 4], &str, Group); 12] = [
    (b"TC0P", "CPU proximity", Group::Cpu),
    (b"TC0D", "CPU die", Group::Cpu),
    (b"TC0E", "CPU die (virtual)", Group::Cpu),
    (b"TC0F", "CPU die (filtered)", Group::Cpu),
    (b"TCXC", "CPU PECI", Group::Cpu),
    (b"TG0P", "GPU proximity", Group::Gpu),
    (b"TG0D", "GPU die", Group::Gpu),
    (b"TA0P", "Ambient", Group::Board),
    (b"Tm0P", "Mainboard proximity", Group::Board),
    (b"TM0P", "Memory proximity", Group::Board),
    (b"TB0T", "Battery", Group::Other),
    (b"Ts0P", "Palm rest", Group::Other),
];

/// An interface opened on first use, retried after a failure.
struct Lazy<T> {
    value: Option<T>,
    tried: Option<Instant>,
}

impl<T> Default for Lazy<T> {
    fn default() -> Self {
        Self {
            value: None,
            tried: None,
        }
    }
}

impl<T> Lazy<T> {
    fn get(&mut self, open: impl FnOnce() -> Option<T>) -> Option<&mut T> {
        if self.value.is_none() && self.tried.is_none_or(|at| at.elapsed() >= RETRY) {
            self.tried = Some(Instant::now());
            self.value = open();
        }
        self.value.as_mut()
    }
}

pub(super) struct Provider {
    process: objc2::rc::Retained<NSProcessInfo>,
    hid: Lazy<hid::Hid>,
    smc: Lazy<smc::Smc>,
}

impl Default for Provider {
    fn default() -> Self {
        Self {
            process: objc2::rc::autoreleasepool(|_| NSProcessInfo::processInfo()),
            hid: Lazy::default(),
            smc: Lazy::default(),
        }
    }
}

impl Provider {
    pub(super) fn collect(&mut self, batch: &mut Batch) {
        batch.thermal_state = objc2::rc::autoreleasepool(|_| match self.process.thermalState() {
            State::Nominal => Some(ThermalState::Nominal),
            State::Fair => Some(ThermalState::Fair),
            State::Serious => Some(ThermalState::Serious),
            State::Critical => Some(ThermalState::Critical),
            _ => None,
        });
        if cfg!(target_arch = "aarch64")
            && let Some(hid) = self.hid.get(hid::Hid::open)
        {
            hid::add(hid.samples(), batch);
        }
        if let Some(smc) = self.smc.get(smc::Smc::open) {
            controller(smc, batch);
        }
    }
}

/// Fans, total system power and, on Intel, temperatures from the SMC.
fn controller(smc: &mut smc::Smc, batch: &mut Batch) {
    let fans = smc
        .read(b"FNum")
        .map_or(0, |n| n.clamp(0., f32::from(FANS)) as u8);
    for i in 0..fans {
        let key = format!("F{i}Ac");
        let Ok(code) = <[u8; 4]>::try_from(key.as_bytes()) else {
            continue;
        };
        if let Some(rpm) = smc.read(&code) {
            batch.add(Reading::new(
                "smc",
                key,
                format!("Fan {}", i + 1),
                Group::Fan,
                rpm,
            ));
        }
    }
    if let Some(watts) = smc.read(b"PSTR") {
        batch.add(Reading::new(
            "smc",
            "PSTR".into(),
            "System total".into(),
            Group::Power,
            watts,
        ));
    }
    #[cfg(target_arch = "x86_64")]
    for (key, name, group) in INTEL_TEMPERATURES {
        if let Some(celsius) = smc.read(key) {
            batch.add(Reading::new(
                "smc",
                String::from_utf8_lossy(key).into_owned(),
                name.into(),
                group,
                celsius,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thermal_state_is_separate_from_degree_readings() {
        let mut b = Batch::default();
        Provider::default().collect(&mut b);
        assert!(b.thermal_state.is_some());
        // Whatever this Mac exposes, every channel is valid, named and unique.
        let mut ids = std::collections::BTreeSet::new();
        for r in &b.readings {
            assert!(!r.name.is_empty() && ids.insert(r.id.clone()), "{}", r.id);
            assert!(matches!(r.source, "hid" | "smc"));
        }
    }

    #[test]
    fn a_failed_interface_is_retried_only_after_the_interval() {
        let mut lazy = Lazy::<u8>::default();
        let mut opens = 0;
        for _ in 0..3 {
            assert!(
                lazy.get(|| {
                    opens += 1;
                    None
                })
                .is_none()
            );
        }
        assert_eq!(opens, 1);
        lazy.tried = Some(Instant::now() - RETRY);
        assert_eq!(lazy.get(|| Some(7)).copied(), Some(7));
        assert_eq!(lazy.get(|| unreachable!()).copied(), Some(7));
    }

    #[test]
    #[ignore = "needs an Apple silicon Mac with an SMC; run with --ignored"]
    fn reads_this_macs_sensors() {
        let mut b = Batch::default();
        Provider::default().collect(&mut b);
        let count = |g| b.readings.iter().filter(|r| r.group == g).count();
        assert!(count(Group::Cpu) > 0, "die temperatures");
        assert!(count(Group::Power) == 1, "system power");
    }
}

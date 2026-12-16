//! Apple's public thermal pressure signal. The OS owns the thresholds.
use super::{Batch, ThermalState};
use objc2_foundation::{NSProcessInfo, NSProcessInfoThermalState as State};

pub(super) struct Provider(objc2::rc::Retained<NSProcessInfo>);

impl Default for Provider {
    fn default() -> Self {
        Self(objc2::rc::autoreleasepool(|_| NSProcessInfo::processInfo()))
    }
}

impl Provider {
    pub(super) fn collect(&mut self, batch: &mut Batch) {
        batch.thermal_state = objc2::rc::autoreleasepool(|_| match self.0.thermalState() {
            State::Nominal => Some(ThermalState::Nominal),
            State::Fair => Some(ThermalState::Fair),
            State::Serious => Some(ThermalState::Serious),
            State::Critical => Some(ThermalState::Critical),
            _ => None,
        });
    }
}

#[test]
fn thermal_state_is_separate_from_degree_readings() {
    let mut b = Batch::default();
    Provider::default().collect(&mut b);
    assert!(b.thermal_state.is_some());
    assert!(b.readings.is_empty());
}

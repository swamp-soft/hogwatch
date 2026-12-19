//! Invented readings for documentation captures and the web demo. See [`crate::demo`].

use super::{Batch, BoardProbe, Dashboard, Group, HelperStatus, Reading};
use crate::demo::wave;

/// Name, group, middle value and swing.
const CHANNELS: [(&str, Group, f32, f32); 10] = [
    ("CPU package", Group::Cpu, 68., 6.),
    ("GPU core", Group::Gpu, 61., 4.),
    ("GPU memory", Group::Gpu, 74., 3.),
    ("Motherboard", Group::Board, 39., 1.),
    ("CPU fan", Group::Fan, 1240., 90.),
    ("Front intake", Group::Fan, 870., 40.),
    ("GPU fan", Group::Fan, 1080., 120.),
    ("NVMe drive", Group::Drive, 47., 2.),
    ("CPU package power", Group::CpuPower, 92., 14.),
    ("GPU board power", Group::GpuPower, 214., 28.),
];

impl Dashboard {
    /// Two minutes of invented readings, recorded the way live samples are.
    pub fn demo() -> Self {
        let mut d = Self::default();
        for i in 0..super::HISTORY {
            d.demo_sample(i);
        }
        d
    }

    /// The reading `step` seconds after [`Self::demo`].
    pub fn demo_step(&mut self, step: usize) {
        self.demo_sample(super::HISTORY + step);
    }

    fn demo_sample(&mut self, i: usize) {
        let readings = CHANNELS
            .iter()
            .enumerate()
            .map(|(n, (name, group, mid, swing))| {
                let value = (mid + swing * wave(i, n)).round();
                Reading::new(
                    "Example source",
                    name.to_lowercase(),
                    (*name).into(),
                    *group,
                    value,
                )
            });
        self.update(Batch {
            readings: readings.collect(),
            helper: HelperStatus::Connected,
            board_probe: BoardProbe::Active,
            ..Batch::default()
        });
    }
}

//! Invented readings for documentation captures. See [`crate::demo`].

use super::{Batch, BoardProbe, Dashboard, Group, HelperStatus, Reading};
use crate::demo::wave;

impl Dashboard {
    /// Two minutes of invented readings, recorded the way live samples are.
    pub fn demo() -> Self {
        // Name, group, middle value and swing.
        let channels = [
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
        let mut d = Self::default();
        for i in 0..super::HISTORY {
            let readings = channels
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
            d.update(Batch {
                readings: readings.collect(),
                helper: HelperStatus::Connected,
                board_probe: BoardProbe::Active,
                ..Batch::default()
            });
        }
        d
    }
}

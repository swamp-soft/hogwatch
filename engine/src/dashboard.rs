//! Shared dashboard preferences and capability descriptions for both front ends.
//! Layout changes are committed explicitly, separately from per-window settings.
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::model::Frame;
use crate::sensors::{Channel, Dashboard, Group, HelperStatus, Monitor, Reading};
use crate::settings::config_dir;

#[derive(Debug, Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tile {
    Cpu,
    Memory,
    Gpu,
    Vram,
    /// Pagefile or swap traffic and hard faults, from the sampler's memory detail.
    Paging,
    Sensor(Group),
    /// Network throughput down and up.
    Network,
    /// Disk read and write throughput and operations.
    Disk,
    /// Gateway and resolver round trips. Off until turned on: it sends probes.
    Latency,
}

impl Tile {
    pub const RESOURCES: [Self; 4] = [Self::Cpu, Self::Memory, Self::Gpu, Self::Vram];
    /// The I/O tiles, shown in their own row.
    pub const IO: [Self; 3] = [Self::Network, Self::Disk, Self::Latency];

    /// Dashboard tiles drawn after the resources. The Situation Room has no panel for them.
    pub const EXTRAS: [Self; 1] = [Self::Paging];

    pub fn all() -> impl Iterator<Item = Self> {
        Self::RESOURCES
            .into_iter()
            .chain(Self::EXTRAS)
            .chain(Self::IO)
            .chain(Group::ALL.into_iter().map(Self::Sensor))
    }

    /// Tiles that stay off until chosen, because showing them has a cost beyond reading
    /// counters. The latency tile sends a probe per second to the gateway and resolver.
    pub fn opt_in(self) -> bool {
        self == Self::Latency
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Cpu => "CPU usage",
            Self::Memory => "Memory",
            Self::Gpu => "GPU usage",
            Self::Vram => "Video memory",
            Self::Network => "Network",
            Self::Disk => "Disk",
            Self::Latency => "Latency",
            Self::Paging => "Paging",
            Self::Sensor(group) => match group {
                Group::Cpu => "CPU temperature",
                Group::Gpu => "GPU temperature",
                Group::Board => "Motherboard",
                Group::Fan => "Fan speed",
                Group::Drive => "Drive temperature",
                Group::Other => "Other temperatures",
                Group::CpuPower => "CPU power",
                Group::GpuPower => "GPU power",
                Group::Psu => "PSU power",
                Group::Power => "Other power",
            },
        }
    }

    pub fn resource_available(self, f: &Frame) -> bool {
        match self {
            Self::Cpu => f.logical_cpus > 0,
            Self::Memory => f.mem.phys_total > 0,
            Self::Gpu => f.gpu.available,
            Self::Vram => f.gpu.available && f.gpu.vram_total > 0,
            Self::Paging => f.memory.is_some(),
            Self::Sensor(_) | Self::Network | Self::Disk | Self::Latency => false,
        }
    }

    /// None means the source is available. An unchecked item can still have a
    /// live source and a checked item can be unavailable on this host.
    pub fn reason(self, f: &Frame, monitor: &Monitor) -> Option<&'static str> {
        // The I/O tiles say in place when their counters are missing.
        if self.resource_available(f) || Self::IO.contains(&self) {
            return None;
        }
        Some(match self {
            Self::Cpu => "The OS has not reported a processor count.",
            Self::Memory => "The OS did not return physical memory totals.",
            Self::Gpu if cfg!(target_os = "macos") => {
                "Live GPU utilization is unavailable in the macOS collector."
            }
            Self::Vram if cfg!(target_os = "macos") => {
                "Dedicated VRAM counters are unavailable on macOS. Unified memory is part of system RAM."
            }
            Self::Gpu if cfg!(target_os = "linux") => {
                "No usable AMDGPU sysfs or NVIDIA NVML utilization reading. Check device access."
            }
            Self::Vram if cfg!(target_os = "linux") => {
                "No valid dedicated VRAM usage and capacity pair from AMDGPU or NVIDIA NVML."
            }
            Self::Gpu => "No Windows GPU performance counters. Check the display driver.",
            Self::Vram => "The display driver did not report dedicated video memory.",
            Self::Network | Self::Disk | Self::Latency => return None,
            Self::Paging => "The sampler is not collecting memory detail.",
            Self::Sensor(_) if monitor.unavailable => {
                "Sensor provider timed out or stopped. Hogwatch will retry."
            }
            Self::Sensor(_) if monitor.dashboard.samples == 0 => {
                "Waiting for the first sensor sample."
            }
            Self::Sensor(g) if monitor.dashboard.count(Some(g)) > 0 => return None,
            Self::Sensor(g) => monitor
                .dashboard
                .guest_hint()
                .unwrap_or_else(|| missing_reason(g, &monitor.dashboard)),
        })
    }
}

#[cfg(windows)]
fn missing_reason(g: Group, d: &Dashboard) -> &'static str {
    if matches!(g, Group::Cpu | Group::Board | Group::Fan | Group::CpuPower) {
        if matches!(g, Group::Board | Group::Fan)
            && let Some(diagnostic) = d.board_probe.message()
        {
            return diagnostic;
        }
        match d.helper {
            HelperStatus::Offline => {
                return "Helper offline. Open Sensor setup or run the separate Windows helper.";
            }
            HelperStatus::Connected => {}
            _ => {
                if let Some(msg) = d.hint() {
                    return msg;
                }
            }
        }
    }
    match g {
        Group::Cpu | Group::CpuPower => {
            "The helper is connected. This CPU has no reading for this metric."
        }
        Group::Gpu => "No temperature from the graphics driver or hardware provider.",
        Group::Board => "No temperature channels from the board controller or firmware.",
        Group::Fan => "No fan tachometer values from the GPU or motherboard.",
        Group::Drive => "No compatible NVMe or WMI temperature data from storage.",
        Group::Other => "No additional ACPI or firmware temperature zones.",
        Group::GpuPower => "The display driver and WMI providers report no GPU watts.",
        Group::Psu => "No PSU telemetry. Requires a metered supply exposed via WMI or IPMI.",
        Group::Power => "No other watt readings from firmware or monitoring providers.",
    }
}

#[cfg(target_os = "macos")]
fn missing_reason(g: Group, _: &Dashboard) -> &'static str {
    match g {
        Group::Fan => "No fan speed from the SMC. Fanless Macs have none.",
        Group::Power => "No total system power from the SMC.",
        Group::CpuPower | Group::GpuPower | Group::Psu => {
            "The Mac provider reads total system power only."
        }
        Group::Gpu if cfg!(target_arch = "aarch64") => {
            "Apple silicon die sensors appear under CPU. No separate GPU sensor is exposed."
        }
        _ => "No matching temperature sensor on this Mac.",
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn missing_reason(g: Group, _: &Dashboard) -> &'static str {
    match g {
        Group::CpuPower => "No CPU power yet. Check hwmon or access to two powercap samples.",
        Group::Psu => "No metered power supply exposed by a supported hwmon driver.",
        Group::Fan => "No fan RPM in hwmon. A VM may hide host devices.",
        Group::GpuPower | Group::Power => "No readable hwmon power input or average.",
        Group::Cpu => "No CPU thermal zone or hwmon reading. Check coretemp or k10temp.",
        Group::Gpu => "No GPU thermal zone or hwmon reading from the graphics driver.",
        Group::Board => "No supported board controller in hwmon. Check the host drivers.",
        Group::Drive => "No readable NVMe or drivetemp channel in hwmon.",
        Group::Other => "No additional hwmon sensors or thermal zones.",
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Start {
    #[default]
    Dashboard,
    Agents,
    Sensors,
    Room,
}

impl Start {
    pub const ALL: [Self; 4] = [Self::Dashboard, Self::Agents, Self::Sensors, Self::Room];

    pub fn label(self) -> &'static str {
        match self {
            Self::Dashboard => "Dashboard",
            Self::Agents => "Agents",
            Self::Sensors => "Sensors",
            Self::Room => "Situation Room",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Panel {
    Agents,
    Workloads,
    Hardware,
    Cores,
    Alerts,
}

impl Panel {
    pub const ALL: [Self; 5] = [
        Self::Agents,
        Self::Workloads,
        Self::Hardware,
        Self::Cores,
        Self::Alerts,
    ];
    pub fn title(self) -> &'static str {
        match self {
            Self::Agents => "Agent activity",
            Self::Workloads => "Other workloads",
            Self::Hardware => "Hardware",
            Self::Cores => "Logical processors",
            Self::Alerts => "Needs attention",
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    hidden_panels: BTreeSet<Panel>,
    hidden: BTreeSet<Tile>,
    pins: BTreeMap<Group, String>,
    aliases: BTreeMap<String, String>,
    fan_minima: BTreeMap<String, u32>,
    /// Opt-in tiles that are on. See [`Tile::opt_in`].
    shown: BTreeSet<Tile>,
    /// Latency targets the user added, as typed: IP addresses or host names.
    probe_targets: Vec<String>,
    pub start: Start,
    pub displays: crate::displays::Preferences,
}

fn identity(r: &Reading) -> String {
    // Include the provider and device name so a different device reusing an
    // OS slot cannot inherit another sensor's pin or label.
    format!("{}:{}{}", r.id.len(), r.id, r.name)
}

impl Layout {
    /// The GPU and storage drivers can work even when CPU and board access
    /// is missing. Check actual channels, independently of tile pins. The
    /// detail view includes all groups, even those hidden on the dashboard.
    pub fn sensor_gap(&self, d: &Dashboard, detail: bool) -> Option<&'static str> {
        #[cfg(not(windows))]
        if d.helper == HelperStatus::NotApplicable {
            return None;
        }
        // A helper cannot read sensors that the hypervisor hides from a guest.
        if d.samples == 0 || d.virtual_machine.is_some() {
            return None;
        }
        let missing = |g| (detail || self.enabled(Tile::Sensor(g))) && d.count(Some(g)) == 0;
        match (missing(Group::Cpu), missing(Group::Board)) {
            (true, true) => Some("CPU and board temperatures"),
            (true, false) => Some("CPU temperature"),
            (false, true) => Some("Board temperature"),
            _ if missing(Group::CpuPower) => Some("CPU power"),
            _ if missing(Group::Fan) => Some("Fan speed"),
            _ => None,
        }
    }

    pub fn load() -> Self {
        config_dir()
            .and_then(|p| std::fs::File::open(p.join("dashboard.json")).ok())
            .and_then(crate::read_small_text)
            .and_then(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    fn parse(text: &str) -> Option<Self> {
        let mut value: Self = serde_json::from_str(text).ok()?;
        value
            .aliases
            .retain(|_, s| clean_label(s) == *s && !s.is_empty());
        value
            .fan_minima
            .retain(|_, rpm| (1..=Self::MAX_RPM).contains(rpm));
        value.shown.retain(|t| t.opt_in());
        let targets = std::mem::take(&mut value.probe_targets);
        for t in targets {
            let _ = value.add_probe_target(&t);
        }
        Some(value)
    }

    /// Apply only fields edited since this window took its snapshot. A room,
    /// dashboard and terminal can all be open with different snapshots.
    pub fn save_edits(&mut self, original: &Self) -> io::Result<()> {
        #[cfg(target_arch = "wasm32")]
        return Ok(()); // The demo keeps changes until the page closes.
        let dir = config_dir().ok_or_else(|| io::Error::other("No settings folder"))?;
        let mut latest = match std::fs::File::open(dir.join("dashboard.json")) {
            Ok(file) => crate::read_small_text(file)
                .and_then(|s| Self::parse(&s))
                .unwrap_or_else(|| original.clone()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => original.clone(),
            Err(e) => return Err(e),
        };
        latest.merge_edits(original, self);
        latest.write_to(&dir)?;
        *self = latest;
        Ok(())
    }

    fn merge_edits(&mut self, original: &Self, draft: &Self) {
        fn patch<T: Clone + Eq>(latest: &mut T, old: &T, new: &T) {
            if old != new {
                latest.clone_from(new);
            }
        }
        fn patch_map<K: Clone + Ord, V: Clone + Eq>(
            latest: &mut BTreeMap<K, V>,
            old: &BTreeMap<K, V>,
            new: &BTreeMap<K, V>,
        ) {
            for key in old.keys().filter(|k| !new.contains_key(*k)) {
                latest.remove(key);
            }
            for (key, value) in new {
                if old.get(key) != Some(value) {
                    latest.insert(key.clone(), value.clone());
                }
            }
        }
        for tile in draft
            .hidden
            .symmetric_difference(&original.hidden)
            .chain(draft.shown.symmetric_difference(&original.shown))
        {
            self.set(*tile, draft.enabled(*tile));
        }
        patch(
            &mut self.probe_targets,
            &original.probe_targets,
            &draft.probe_targets,
        );
        for panel in draft
            .hidden_panels
            .symmetric_difference(&original.hidden_panels)
        {
            self.set_panel(*panel, draft.panel(*panel));
        }
        patch(&mut self.start, &original.start, &draft.start);
        patch_map(&mut self.pins, &original.pins, &draft.pins);
        patch_map(&mut self.aliases, &original.aliases, &draft.aliases);
        patch_map(
            &mut self.fan_minima,
            &original.fan_minima,
            &draft.fan_minima,
        );
        let (latest, base, edits) = (&mut self.displays, &original.displays, &draft.displays);
        patch_map(&mut latest.panels, &base.panels, &edits.panels);
        for (rule, before, after) in [
            (&mut latest.dashboard, &base.dashboard, &edits.dashboard),
            (&mut latest.room, &base.room, &edits.room),
        ] {
            patch(&mut rule.monitor, &before.monitor, &after.monitor);
            patch(&mut rule.position, &before.position, &after.position);
        }
    }

    fn write_to(&self, dir: &Path) -> io::Result<()> {
        let json = serde_json::to_vec_pretty(self)?;
        if json.len() > 64 * 1024 {
            return Err(io::Error::other(
                "Too many saved sensor names. Reset unused names first.",
            ));
        }
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(format!("dashboard.tmp.{}", std::process::id()));
        let result = std::fs::write(&tmp, json)
            .and_then(|()| std::fs::rename(&tmp, dir.join("dashboard.json")));
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    pub fn enabled(&self, item: Tile) -> bool {
        if item.opt_in() {
            self.shown.contains(&item)
        } else {
            !self.hidden.contains(&item)
        }
    }

    pub fn set(&mut self, item: Tile, on: bool) {
        match (item.opt_in(), on) {
            (true, true) => {
                self.shown.insert(item);
            }
            (true, false) => {
                self.shown.remove(&item);
            }
            (false, true) => {
                self.hidden.remove(&item);
            }
            (false, false) => {
                self.hidden.insert(item);
            }
        }
    }

    /// Whether any I/O tile needs network or disk counters.
    pub fn needs_io(&self) -> bool {
        Tile::IO.into_iter().any(|t| self.enabled(t))
    }

    /// Whether the latency tile is on, so probes should run while the dashboard shows.
    pub fn needs_probes(&self) -> bool {
        self.enabled(Tile::Latency)
    }

    /// Latency targets the user added, at most [`MAX_CUSTOM`](crate::iostats::probe::MAX_CUSTOM).
    pub fn probe_targets(&self) -> &[String] {
        &self.probe_targets
    }

    /// Adds a latency target after checking it is an IP address or a host name.
    pub fn add_probe_target(&mut self, text: &str) -> Result<(), &'static str> {
        let target = crate::iostats::probe::parse_custom(text)?;
        if self.probe_targets.contains(&target) {
            return Err("That target is already in the list.");
        }
        if self.probe_targets.len() >= crate::iostats::probe::MAX_CUSTOM {
            return Err("Six targets at most. Remove one first.");
        }
        self.probe_targets.push(target);
        Ok(())
    }

    /// Removes the added latency target at `index`, if there is one.
    pub fn remove_probe_target(&mut self, index: usize) {
        if index < self.probe_targets.len() {
            self.probe_targets.remove(index);
        }
    }

    pub fn panel(&self, panel: Panel) -> bool {
        !self.hidden_panels.contains(&panel)
    }

    pub fn set_panel(&mut self, panel: Panel, on: bool) {
        if on {
            self.hidden_panels.remove(&panel);
        } else {
            self.hidden_panels.insert(panel);
        }
    }

    pub fn needs_sensors(&self) -> bool {
        Group::ALL
            .into_iter()
            .any(|g| self.enabled(Tile::Sensor(g)))
    }

    pub fn resources<'a>(&'a self, f: &'a Frame) -> impl Iterator<Item = Tile> + 'a {
        Tile::RESOURCES
            .into_iter()
            .filter(|t| self.enabled(*t) && t.resource_available(f))
    }

    /// The resources, then the [`Tile::EXTRAS`], that are enabled and have a source: the cards
    /// the main dashboard draws.
    pub fn cards<'a>(&'a self, f: &'a Frame) -> impl Iterator<Item = Tile> + 'a {
        Tile::RESOURCES
            .into_iter()
            .chain(Tile::EXTRAS)
            .filter(|t| self.enabled(*t) && t.resource_available(f))
    }

    /// Turns resource and sensor tiles on or off together. Paging and the I/O tiles count as
    /// resources; the latency tile keeps its own choice, because it sends traffic.
    pub fn preset(&mut self, resources: bool, sensors: bool) {
        for item in Tile::all().filter(|t| !t.opt_in()) {
            self.set(
                item,
                if matches!(item, Tile::Sensor(_)) {
                    sensors
                } else {
                    resources
                },
            );
        }
    }

    pub fn pin(&mut self, group: Group, reading: Option<&Reading>) {
        if let Some(r) = reading.filter(|r| r.group == group) {
            self.pins.insert(group, identity(r));
        } else {
            self.pins.remove(&group);
        }
    }

    pub fn is_pin(&self, r: &Reading) -> bool {
        self.pins
            .get(&r.group)
            .is_some_and(|key| identity(r) == *key)
    }

    pub fn pinned(&self, group: Group) -> bool {
        self.pins.contains_key(&group)
    }

    pub fn alias(&self, r: &Reading) -> Option<&str> {
        if self.aliases.is_empty() {
            return None;
        }
        self.aliases.get(&identity(r)).map(String::as_str)
    }

    pub fn name<'a>(&'a self, r: &'a Reading) -> &'a str {
        self.alias(r).unwrap_or(&r.name)
    }

    pub fn rename(&mut self, r: &Reading, value: &str) {
        let label = clean_label(value);
        if label.is_empty() || label == r.name {
            self.aliases.remove(&identity(r));
        } else {
            self.aliases.insert(identity(r), label);
        }
    }

    pub fn reset_names(&mut self) {
        self.aliases.clear();
        self.pins.clear();
    }

    pub const MAX_RPM: u32 = 200_000;

    /// Local warning thresholds are separate from firmware alarms. A reported
    /// zero counts, a missing fan does not. Gaps and renames reset the history.
    pub fn fan_minimum(&self, r: &Reading) -> Option<u32> {
        if r.group != Group::Fan || self.fan_minima.is_empty() {
            return None;
        }
        self.fan_minima.get(&identity(r)).copied()
    }

    pub fn set_fan_minimum(&mut self, r: &Reading, rpm: u32) {
        if r.group != Group::Fan {
            return;
        }
        if (1..=Self::MAX_RPM).contains(&rpm) {
            self.fan_minima.insert(identity(r), rpm);
        } else {
            self.fan_minima.remove(&identity(r));
        }
    }

    pub fn fan_count(&self) -> usize {
        self.fan_minima.len()
    }

    pub fn clear_fan_minima(&mut self) {
        self.fan_minima.clear();
    }

    /// Returns the violated threshold after three consecutive low readings.
    pub fn low_fan(&self, c: &Channel) -> Option<u32> {
        self.fan_minimum(&c.reading).filter(|&limit| {
            c.history.len() >= 3
                && c.history
                    .iter()
                    .rev()
                    .take(3)
                    .all(|&rpm| rpm < limit as f32)
        })
    }

    pub fn warning(&self, c: &Channel) -> bool {
        c.reading.warning() || self.low_fan(c).is_some()
    }

    pub fn selected<'a>(&self, d: &'a Dashboard, g: Group) -> Option<&'a Channel> {
        if let Some(pin) = self.pins.get(&g) {
            return d
                .rows()
                .find(|c| c.reading.group == g && identity(&c.reading) == *pin);
        }
        if g == Group::Fan
            && let Some(c) = d.rows().find(|c| c.reading.group == g && self.warning(c))
        {
            return Some(c);
        }
        d.representative(g)
    }

    pub fn sensors<'a>(&self, d: &'a Dashboard) -> Vec<&'a Channel> {
        Group::ALL
            .into_iter()
            .filter(|&g| self.enabled(Tile::Sensor(g)))
            .filter_map(|g| self.selected(d, g))
            .collect()
    }
}

fn clean_label(value: &str) -> String {
    value
        .trim()
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(36)
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_layouts_keep_tiles_and_can_add_display_preferences() {
        use crate::displays::{Destination, Display, Panel, Position, Preferences};
        let mut layout = Layout::parse(r#"{"start":"sensors","hidden":["cpu"]}"#).unwrap();
        assert_eq!(layout.start, Start::Sensors);
        assert!(!layout.enabled(Tile::Cpu));
        assert_eq!(layout.displays, Preferences::default());
        let monitor = Display {
            name: "Test display".into(),
            number: 2,
            manufacturer_id: Some("XYZ".into()),
            product_code: Some("1000".into()),
            ..Default::default()
        };
        layout.displays.room.monitor = Destination::for_display(&monitor);
        layout.displays.room.position = Position::Left;
        layout.displays.set_panel(&monitor, Some(Panel::IPS));
        let loaded = Layout::parse(&serde_json::to_string(&layout).unwrap()).unwrap();
        assert_eq!(loaded, layout);
        assert_eq!(loaded.displays.panel(&monitor), Some(Panel::IPS));
    }

    #[test]
    fn saving_a_stale_view_preserves_placements_and_alerts_from_other_windows() {
        use crate::displays::{Destination, Position};
        let mut base = Layout::default();
        base.aliases.insert("old".into(), "Old name".into());
        let mut dashboard = base.clone();
        dashboard.displays.dashboard.monitor = Destination::Largest;
        dashboard.set(Tile::Gpu, false);
        dashboard.aliases.remove("old");
        let mut room = base.clone();
        room.displays.room.position = Position::Right;
        room.fan_minima.insert("fan".into(), 700);
        let mut terminal = base.clone();
        terminal.set(Tile::Cpu, false);
        terminal.aliases.insert("new".into(), "New name".into());

        let mut disk = base.clone();
        for draft in [&dashboard, &room, &terminal] {
            disk.merge_edits(&base, draft);
        }
        assert_eq!(disk.displays.dashboard.monitor, Destination::Largest);
        assert_eq!(disk.displays.room.position, Position::Right);
        assert_eq!(disk.fan_minima, room.fan_minima);
        assert!(!disk.enabled(Tile::Cpu) && !disk.enabled(Tile::Gpu));
        assert!(!disk.aliases.contains_key("old"));
        assert_eq!(disk.aliases["new"], "New name");
    }

    #[test]
    fn the_latency_tile_is_opt_in_and_targets_are_validated() {
        let mut layout = Layout::default();
        assert!(layout.enabled(Tile::Network) && layout.enabled(Tile::Disk));
        assert!(
            !layout.enabled(Tile::Latency),
            "probes send traffic: off by default"
        );
        assert!(layout.needs_io() && !layout.needs_probes());
        layout.preset(true, true);
        assert!(!layout.needs_probes(), "a preset never starts probes");
        layout.set(Tile::Latency, true);
        assert!(layout.needs_probes());
        layout.preset(false, false);
        assert!(layout.enabled(Tile::Latency) && !layout.enabled(Tile::Network));

        assert!(layout.add_probe_target(" Example.COM ").is_ok());
        assert!(layout.add_probe_target("[2001:db8::1]").is_ok());
        assert!(layout.add_probe_target("example.com").is_err(), "duplicate");
        assert!(layout.add_probe_target("not a host!").is_err());
        assert!(layout.add_probe_target("224.0.0.1").is_err(), "multicast");
        assert_eq!(layout.probe_targets(), ["example.com", "2001:db8::1"]);
        for i in 0..10 {
            let _ = layout.add_probe_target(&format!("192.0.2.{i}"));
        }
        assert_eq!(layout.probe_targets().len(), 6);
        layout.remove_probe_target(0);
        layout.remove_probe_target(99);
        assert_eq!(layout.probe_targets().len(), 5);

        // A hand-edited file can't smuggle in bad targets or opt sensor tiles in.
        let parsed = Layout::parse(
            r#"{"shown":["latency","cpu"],"probe_targets":["ok.example","bad host","ok.example"]}"#,
        )
        .unwrap();
        assert_eq!(parsed.probe_targets(), ["ok.example"]);
        assert_eq!(parsed.shown.iter().collect::<Vec<_>>(), [&Tile::Latency]);

        // Two windows editing different things both keep their edits.
        let base = Layout::default();
        let mut a = base.clone();
        a.set(Tile::Latency, true);
        let mut b = base.clone();
        b.add_probe_target("192.0.2.1").unwrap();
        let mut disk = base.clone();
        disk.merge_edits(&base, &a);
        disk.merge_edits(&base, &b);
        assert!(disk.needs_probes());
        assert_eq!(disk.probe_targets(), ["192.0.2.1"]);
    }

    #[test]
    fn every_tile_is_listed_once_and_all_on_gives_five_cards_and_three_io_tiles() {
        let all: Vec<Tile> = Tile::all().collect();
        let unique: BTreeSet<Tile> = all.iter().copied().collect();
        assert_eq!(all.len(), unique.len(), "no tile twice");
        for t in [Tile::Paging, Tile::Network, Tile::Disk, Tile::Latency] {
            assert!(all.contains(&t), "{t:?} is configurable");
        }
        let mut layout = Layout::default();
        assert!(!layout.enabled(Tile::Latency), "latency stays opt-in");
        layout.preset(false, false);
        for t in [Tile::Paging, Tile::Network, Tile::Disk] {
            assert!(!layout.enabled(t), "{t:?} follows the resources preset");
        }
        layout.preset(true, true);
        for t in [Tile::Paging, Tile::Network, Tile::Disk] {
            assert!(layout.enabled(t), "{t:?} follows the resources preset");
        }
        assert!(
            !layout.enabled(Tile::Latency),
            "a preset never turns probes on"
        );
        for t in Tile::all() {
            layout.set(t, true);
        }
        let mut f = Frame {
            logical_cpus: 8,
            ..Default::default()
        };
        f.mem.phys_total = 32 << 30;
        f.gpu.available = true;
        f.gpu.vram_total = 8 << 30;
        f.memory = Some(Default::default());
        assert_eq!(
            layout.cards(&f).collect::<Vec<_>>(),
            [Tile::Cpu, Tile::Memory, Tile::Gpu, Tile::Vram, Tile::Paging]
        );
        assert_eq!(
            Tile::IO
                .into_iter()
                .filter(|t| layout.enabled(*t))
                .collect::<Vec<_>>(),
            [Tile::Network, Tile::Disk, Tile::Latency]
        );
        assert!(layout.needs_io() && layout.needs_probes());
        assert_eq!(
            Layout::parse(&serde_json::to_string(&layout).unwrap()),
            Some(layout)
        );
    }

    #[test]
    fn presets_do_not_erase_sensor_preferences() {
        let mut layout = Layout::default();
        assert!(layout.needs_sensors());
        layout.preset(true, false);
        layout.start = Start::Agents;
        assert!(!layout.needs_sensors());
        let mut f = Frame {
            logical_cpus: 8,
            ..Default::default()
        };
        f.mem.phys_total = 32768;
        assert_eq!(
            layout.resources(&f).collect::<Vec<_>>(),
            [Tile::Cpu, Tile::Memory]
        );
        let m = Monitor::default();
        assert!(Tile::Gpu.reason(&f, &m).is_some());
        assert_eq!(Tile::Memory.reason(&f, &m), None);
        assert!(
            Tile::Paging.reason(&f, &m).is_some(),
            "no memory detail yet"
        );
        f.memory = Some(Default::default());
        assert_eq!(
            layout.cards(&f).collect::<Vec<_>>(),
            [Tile::Cpu, Tile::Memory, Tile::Paging]
        );
        assert_eq!(
            layout.resources(&f).count(),
            2,
            "the Room never gets Paging"
        );
        assert_eq!(serde_json::to_string(&Tile::Paging).unwrap(), "\"paging\"");
        assert_eq!(
            Layout::parse(&serde_json::to_string(&layout).unwrap()),
            Some(layout.clone())
        );
        layout.preset(false, true);
        assert_eq!(layout.start, Start::Agents);
        assert!(layout.enabled(Tile::Sensor(Group::CpuPower)));
        assert_eq!(layout.resources(&f).count(), 0);
        assert!(Layout::parse("{").is_none());
    }

    #[test]
    fn a_virtual_machine_explains_every_missing_sensor_tile_without_a_setup_prompt() {
        use crate::sensors::{GUEST_WITHOUT_SENSORS, HelperStatus, VirtualMachine};
        let f = Frame::default();
        let mut m = Monitor::default();
        m.dashboard.samples = 1;
        m.dashboard.helper = HelperStatus::default();
        m.dashboard.virtual_machine = Some(VirtualMachine {
            vendor: Some("Amazon EC2".into()),
            product: Some("m8a.4xlarge".into()),
        });
        for g in Group::ALL {
            assert_eq!(Tile::Sensor(g).reason(&f, &m), Some(GUEST_WITHOUT_SENSORS));
        }
        let layout = Layout::default();
        assert_eq!(layout.sensor_gap(&m.dashboard, true), None);
        m.dashboard.virtual_machine = None;
        assert_ne!(
            Tile::Sensor(Group::Fan).reason(&f, &m),
            Some(GUEST_WITHOUT_SENSORS)
        );
    }
}

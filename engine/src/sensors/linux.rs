//! Read documented sysfs attributes. No lm-sensors daemon or subprocess needed.
use super::{Batch, Group, LIMIT, Reading};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Provider {
    packages: BTreeMap<String, (Instant, u64)>,
    nvidia: Option<super::nvml::Nvml>,
    last_scan: Option<Instant>,
}

impl Provider {
    pub(super) fn collect(&mut self, batch: &mut Batch) {
        if self.nvidia.is_none()
            && self
                .last_scan
                .is_none_or(|previous| previous.elapsed() >= Duration::from_secs(30))
        {
            if Path::new("/dev/nvidiactl").exists() || Path::new("/dev/dxg").exists() {
                self.nvidia = super::nvml::Nvml::open();
            }
            self.last_scan = Some(Instant::now());
        }
        if let Some(nvidia) = &self.nvidia {
            nvidia.collect(batch);
        }
        let root = Path::new("/sys/class");
        collect(root, batch);
        self.packages(&root.join("powercap"), batch, Instant::now());
    }

    // RAPL package counters are energy (microjoules). Derive a time-weighted
    // power reading over exactly two consecutive samples of the same domain.
    // A reset, wrap, permission loss or long pause starts a fresh baseline.
    fn packages(&mut self, dir: &Path, batch: &mut Batch, now: Instant) {
        let old = std::mem::take(&mut self.packages);
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten().take(LIMIT) {
            let path = e.path();
            let id = e.file_name();
            let id = id.to_string_lossy();
            let Some((driver, index)) = id.split_once(':') else {
                continue;
            };
            if !matches!(driver, "intel-rapl" | "amd-rapl") || index.parse::<u32>().is_err() {
                continue;
            }
            let Some(name) = attr(&path, "name").filter(|s| s.starts_with("package-")) else {
                continue;
            };
            let Some(energy) = attr(&path, "energy_uj").and_then(|s| s.parse::<u64>().ok()) else {
                continue;
            };
            let key = format!("{id}/{name}");
            self.packages.insert(key.clone(), (now, energy));
            let Some(&(then, previous)) = old.get(&key) else {
                continue;
            };
            let dt = now.saturating_duration_since(then);
            let Some(delta) = energy.checked_sub(previous) else {
                continue;
            };
            if (Duration::from_millis(100)..=Duration::from_secs(12)).contains(&dt) {
                let watts = delta as f64 / 1_000_000. / dt.as_secs_f64();
                batch.add(Reading::new(
                    "powercap",
                    key,
                    format!("CPU {name} · interval"),
                    Group::CpuPower,
                    watts as f32,
                ));
            }
        }
    }
}

fn attr(dir: &Path, key: &str) -> Option<String> {
    let mut text = String::new();
    fs::File::open(dir.join(key))
        .ok()?
        .take(512)
        .read_to_string(&mut text)
        .ok()?;
    let value = text.trim();
    (!value.is_empty() && text.len() < 512).then(|| value.to_string())
}

fn number(dir: &Path, key: &str) -> Option<i32> {
    attr(dir, key)?.parse().ok()
}

fn classify(chip: &str) -> Group {
    let chip = chip.to_ascii_lowercase();
    if [
        "coretemp",
        "k10temp",
        "zenpower",
        "cpu_thermal",
        "cpu-thermal",
        "x86_pkg_temp",
        "k8temp",
        "cpu_temp",
    ]
    .contains(&chip.as_str())
    {
        Group::Cpu
    } else if [
        "amdgpu",
        "radeon",
        "nouveau",
        "nvidia",
        "i915",
        "xe",
        "gpu-thermal",
    ]
    .contains(&chip.as_str())
    {
        Group::Gpu
    } else if matches!(chip.as_str(), "nvme" | "drivetemp") {
        Group::Drive
    } else if [
        "nct", "it87", "it86", "asus", "w836", "gigabyte", "asrock", "f718", "pch_",
    ]
    .iter()
    .any(|s| chip.starts_with(s))
    {
        Group::Board
    } else {
        Group::Other
    }
}

fn collect(root: &Path, batch: &mut Batch) {
    for (class, prefix) in [("hwmon", "hwmon"), ("thermal", "thermal_zone")] {
        let Ok(dirs) = fs::read_dir(root.join(class)) else {
            continue;
        };
        for dir in dirs.flatten().take(LIMIT) {
            let path = dir.path();
            let id = dir.file_name();
            let id = id.to_string_lossy();
            if id
                .strip_prefix(prefix)
                .is_none_or(|s| s.parse::<u32>().is_err())
            {
                continue;
            }
            if class == "thermal" {
                let Some(value) = number(&path, "temp") else {
                    continue;
                };
                let chip = attr(&path, "type").unwrap_or_else(|| id.to_string());
                batch.add(Reading::new(
                    "thermal",
                    id.to_string(),
                    format!("{chip} · {id}"),
                    classify(&chip),
                    value as f32 / 1000.,
                ));
            } else {
                let chip = attr(&path, "name").unwrap_or_else(|| id.to_string());
                let Ok(entries) = fs::read_dir(&path) else {
                    continue;
                };
                let mut power_keys = BTreeSet::new();
                for entry in entries.flatten().take(4096) {
                    if batch.readings.len() >= LIMIT {
                        return;
                    }
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    let Some((key, suffix)) = name.rsplit_once('_') else {
                        continue;
                    };
                    if matches!(suffix, "input" | "average")
                        && key
                            .strip_prefix("power")
                            .is_some_and(|i| i.parse::<u16>().is_ok())
                    {
                        power_keys.insert(key.to_owned());
                    } else if suffix == "input"
                        && let Some(r) = channel(&path, &chip, &id, key)
                    {
                        batch.add(r);
                    }
                }
                for key in power_keys {
                    if batch.readings.len() >= LIMIT {
                        return;
                    }
                    if let Some(r) = power(&path, &chip, &id, &key) {
                        batch.add(r);
                    }
                }
            }
        }
    }
}

// hwmon reports power in microwatts. Prefer instantaneous input. Some
// drivers only expose an average. Limits and caps are never consumption.
fn power(path: &Path, chip: &str, id: &str, key: &str) -> Option<Reading> {
    let get = |suffix: &str| attr(path, &format!("{key}_{suffix}"))?.parse::<i64>().ok();
    if get("fault") == Some(1) || get("enable") == Some(0) {
        return None;
    }
    let (raw, mode) = match get("input").filter(|v| *v >= 0) {
        Some(v) => (v, "input"),
        None => (get("average")?, "average"),
    };
    let label = attr(path, &format!("{key}_label")).unwrap_or_else(|| key.to_owned());
    let group = match classify(chip) {
        Group::Cpu => Group::CpuPower,
        Group::Gpu => Group::GpuPower,
        _ if matches!(
            chip,
            "corsairpsu" | "corsair_psu" | "corsair-psu" | "nzxt_psu"
        ) =>
        {
            Group::Psu
        }
        _ => Group::Power,
    };
    let mut r = Reading::new(
        "hwmon",
        format!("{id}/{chip}/{key}/{mode}"),
        format!("{chip} · {label} · {mode} ({id})"),
        group,
        raw as f32 / 1_000_000.,
    );
    r.high = get("max").map(|v| v as f32 / 1_000_000.);
    r.critical = get("crit").map(|v| v as f32 / 1_000_000.);
    r.alarm = ["alarm", "max_alarm", "crit_alarm"]
        .iter()
        .any(|s| get(s) == Some(1));
    Some(r)
}

fn channel(path: &Path, chip: &str, id: &str, key: &str) -> Option<Reading> {
    let fan = key.starts_with("fan");
    key.strip_prefix(if fan { "fan" } else { "temp" })?
        .parse::<u16>()
        .ok()?;
    let get = |suffix: &str| number(path, &format!("{key}_{suffix}"));
    if get("fault") == Some(1) || get("enable") == Some(0) {
        return None;
    }
    let raw = get("input")?;
    let label = attr(path, &format!("{key}_label")).unwrap_or_else(|| key.to_string());
    let mut r = Reading::new(
        "hwmon",
        format!("{id}/{chip}/{key}"),
        format!("{chip} · {label} ({id})"),
        if fan { Group::Fan } else { classify(chip) },
        if fan { raw as f32 } else { raw as f32 / 1000. },
    );
    if !fan {
        r.high = get("max").map(|v| v as f32 / 1000.);
        r.critical = get("crit").map(|v| v as f32 / 1000.);
    }
    r.alarm = ["alarm", "max_alarm", "min_alarm", "crit_alarm"]
        .iter()
        .any(|s| get(s) == Some(1));
    Some(r)
}

#[test]
fn reads_units_limits_fan_stop_and_faults() {
    let root = std::env::temp_dir().join(format!(
        "hogwatch-hwmon-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let chip = root.join("hwmon/hwmon3");
    let zone = root.join("thermal/thermal_zone7");
    fs::create_dir_all(&chip).unwrap();
    fs::create_dir_all(&zone).unwrap();
    for (name, value) in [
        ("name", "amdgpu"),
        ("temp1_label", "junction"),
        ("temp1_input", "81450\n"),
        ("temp1_max", "80000"),
        ("temp1_crit", "100000"),
        ("temp2_fault", "1"),
        ("temp2_input", "33000"),
        ("fan1_input", "0"),
        ("fan2_input", "bad"),
        ("temp3_enable", "0"),
        ("temp3_input", "41000"),
        ("in1_input", "1200"),
        ("power1_input", "315500000"),
        ("power1_average", "310000000"),
        ("power1_max", "300000000"),
        ("power2_average", "48250000"),
        ("power2_cap", "90000000"),
        ("power3_cap", "69000000"),
        ("power4_fault", "1"),
        ("power4_input", "50000"),
        ("power5_input", "-10"),
    ] {
        fs::write(chip.join(name), value).unwrap();
    }
    fs::write(zone.join("temp"), "38000").unwrap();
    fs::write(zone.join("type"), "x86_pkg_temp").unwrap();
    let mut b = Batch::default();
    collect(&root, &mut b);
    assert_eq!(b.readings.len(), 5);
    let watts = b
        .readings
        .iter()
        .filter(|r| r.group == Group::GpuPower)
        .collect::<Vec<_>>();
    assert_eq!(watts.len(), 2);
    assert_eq!(watts[0].value, 315.5);
    assert!(watts[0].warning());
    assert_eq!(watts[1].value, 48.25);
    assert!(watts[1].name.contains("average"));
    assert_eq!(
        power(&chip, "corsairpsu", "hwmon3", "power1")
            .unwrap()
            .group,
        Group::Psu
    );
    let cap = root.join("powercap");
    let pkg = cap.join("intel-rapl:0");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(pkg.join("name"), "package-0").unwrap();
    let mut p = Provider::default();
    let now = Instant::now();
    for (time, energy, expected) in [
        (0, 1000, None),
        (2, 121001000, Some(60.5)),
        (4, 123, None),
        (24, 456, None),
    ] {
        let mut snapshot = Batch::default();
        fs::write(pkg.join("energy_uj"), energy.to_string()).unwrap();
        p.packages(&cap, &mut snapshot, now + Duration::from_secs(time));
        assert_eq!(snapshot.readings.first().map(|r| r.value), expected);
    }
    fs::remove_dir_all(root).unwrap();
    let gpu = b.readings.iter().find(|r| r.group == Group::Gpu).unwrap();
    assert_eq!(gpu.value, 81.45);
    assert!(gpu.name.contains("junction") && gpu.warning());
    assert_eq!(gpu.critical, Some(100.));
    assert!(
        b.readings
            .iter()
            .any(|r| r.group == Group::Fan && r.value == 0.)
    );
    assert!(
        b.readings
            .iter()
            .any(|r| r.group == Group::Cpu && r.value == 38.)
    );
    assert_eq!(classify("nct6798"), Group::Board);
    assert_eq!(classify("acpitz"), Group::Other);
}

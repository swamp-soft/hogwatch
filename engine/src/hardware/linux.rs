//! Native Linux discovery. No lspci, dmidecode, shell or privilege prompts.
mod drives;
mod memory;

use super::{Board, Cpu, Graphics, Inventory, clean, vendor};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

fn attr(dir: &Path, name: &str) -> Option<String> {
    let file = fs::File::open(dir.join(name)).ok()?;
    let mut data = String::new();
    file.take(4096).read_to_string(&mut data).ok()?;
    clean(&data)
}

fn entries(dir: &Path, max: usize) -> Vec<PathBuf> {
    let mut rows: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .take(max)
        .map(|e| e.path())
        .collect();
    rows.sort_unstable();
    rows
}

pub(super) fn collect(out: &mut Inventory) {
    let dmi = Path::new("/sys/class/dmi/id");
    out.board = Board {
        manufacturer: attr(dmi, "board_vendor"),
        product: attr(dmi, "board_name"),
        revision: attr(dmi, "board_version"),
        bios_vendor: attr(dmi, "bios_vendor"),
        bios_version: attr(dmi, "bios_version"),
        bios_date: attr(dmi, "bios_date"),
    };
    topology(&mut out.cpu);
    graphics(&mut out.graphics);
    memory::collect(&mut out.memory);
    drives::collect(&mut out.storage);
}

fn topology(cpu: &mut Cpu) {
    let mut packages = BTreeSet::new();
    let mut cores = BTreeSet::new();
    let mut samples = Vec::new();
    let mut online = 0u32;
    let mut complete = true;
    for p in entries(Path::new("/sys/devices/system/cpu"), 8192) {
        let Some(id) = p
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("cpu"))
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if attr(&p, "online").as_deref() == Some("0") {
            continue;
        }
        online += 1;
        let n = |key| attr(&p, key)?.parse::<u32>().ok();
        if let (Some(pkg), Some(core)) = (n("topology/physical_package_id"), n("topology/core_id"))
        {
            packages.insert(pkg);
            cores.insert((pkg, core));
        } else {
            complete = false;
        }
        if let Some(v) = n("cpufreq/scaling_cur_freq").and_then(|f| super::cpu::mhz(f / 1000)) {
            samples.push((id, v));
        }
        if cpu.base_mhz.is_none() {
            cpu.base_mhz = n("cpufreq/base_frequency").and_then(|f| super::cpu::mhz(f / 1000));
        }
        if cpu.max_mhz.is_none() {
            cpu.max_mhz = n("cpufreq/cpuinfo_max_freq").and_then(|f| super::cpu::mhz(f / 1000));
        }
    }
    if complete && online == cpu.threads {
        cpu.cores = Some(cores.len() as u32);
        cpu.packages = Some(packages.len() as u32);
    }
    if !samples.is_empty() {
        samples.sort_unstable();
        cpu.clocks_mhz = samples.into_iter().map(|(_, mhz)| mhz).collect();
        cpu.clock_source = Some("cpufreq scaling sample");
    }
}

/// Resolve only the selected devices. Many distros omit the optional PCI database.
fn pci_names(keys: &BTreeSet<(u32, u32)>) -> HashMap<(u32, u32), String> {
    let mut names = HashMap::new();
    let db = [
        "/usr/share/hwdata/pci.ids",
        "/usr/share/misc/pci.ids",
        "/usr/share/pci.ids",
    ]
    .into_iter()
    .find_map(|p| fs::File::open(p).ok());
    if let Some(file) = db {
        let mut vendor = None;
        for line in BufReader::new(file.take(8 << 20))
            .lines()
            .map_while(Result::ok)
        {
            if line.starts_with('#') || line.is_empty() {
                continue;
            }
            if !line.starts_with('\t') {
                vendor = line
                    .get(..4)
                    .and_then(|id| u32::from_str_radix(id, 16).ok());
            } else if let Some(v) = vendor
                && let Some(id) = line.get(1..5).and_then(|s| u32::from_str_radix(s, 16).ok())
                && keys.contains(&(v, id))
                && let Some(name) = line.get(5..).and_then(clean)
            {
                names.insert((v, id), name);
                if names.len() == keys.len() {
                    break;
                }
            }
        }
    }
    names
}

fn graphics(out: &mut Vec<Graphics>) {
    let mut adapters = Vec::new();
    for p in entries(Path::new("/sys/bus/pci/devices"), 4096) {
        let hex = |k| u32::from_str_radix(attr(&p, k)?.trim_start_matches("0x"), 16).ok();
        if hex("class").map(|c| c >> 16) != Some(3) {
            continue;
        }
        if let (Some(v), Some(d)) = (hex("vendor"), hex("device")) {
            let subsystem = hex("subsystem_device")
                .zip(hex("subsystem_vendor"))
                .map(|(d, v)| format!("{d:04X}{v:04X}"));
            let revision = hex("revision");
            adapters.push((p, v, d, subsystem, revision));
        }
        if adapters.len() == 32 {
            break;
        }
    }
    if adapters.is_empty() {
        return;
    }
    let names = pci_names(&adapters.iter().map(|a| (a.1, a.2)).collect());
    for (p, v, d, subsystem_id, revision) in adapters {
        let pci_id = format!("{v:04X}:{d:04X}");
        let driver = fs::read_link(p.join("driver"))
            .ok()
            .and_then(|p| clean(p.file_name()?.to_str()?));
        let link = |prefix: &str| {
            let speed = attr(&p, &format!("{prefix}_link_speed"))?;
            let width = attr(&p, &format!("{prefix}_link_width"))?
                .parse::<u32>()
                .ok()?;
            (width > 0 && width <= 32 && speed.contains("GT/s"))
                .then(|| format!("{speed} x{width}"))
        };
        let clock = |key| {
            let data = crate::read_small_text(fs::File::open(p.join(key)).ok()?)?;
            let n = data
                .lines()
                .find(|s| s.ends_with('*'))?
                .split_whitespace()
                .nth(1)?
                .to_ascii_lowercase();
            super::cpu::mhz(n.strip_suffix("mhz")?.parse().ok()?)
        };
        out.push(Graphics {
            name: names
                .get(&(v, d))
                .cloned()
                .unwrap_or_else(|| format!("{} {pci_id}", vendor(v).unwrap_or("PCI display"))),
            vendor: vendor(v),
            pci_id: Some(pci_id),
            subsystem_id,
            revision,
            pci_address: p.file_name().and_then(|s| clean(s.to_str()?)),
            driver,
            dedicated_bytes: attr(&p, "mem_info_vram_total").and_then(|s| s.parse().ok()),
            memory_clock_mhz: clock("pp_dpm_mclk"),
            core_clock_mhz: clock("pp_dpm_sclk"),
            link: link("current"),
            max_link: link("max"),
            bios: attr(&p, "vbios_version"),
            ..Default::default()
        });
    }
}

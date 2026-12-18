//! COM stays on this one-shot worker. Query only properties we display and
//! retain no device instance identifiers from the driver matching step.
mod drives;
mod graphics;

use super::{Dimm, Inventory, clean};
use crate::sys::wmi::{Local, property, visit};
use ::windows::Win32::System::Wmi::{IWbemClassObject, IWbemServices};
use ::windows::core::{BSTR, PCWSTR, w};

fn text(obj: &IWbemClassObject, key: PCWSTR) -> Option<String> {
    let value = BSTR::try_from(&property(obj, key)?).ok()?;
    clean(&value.display().to_string())
}
fn number(obj: &IWbemClassObject, key: PCWSTR) -> Option<u32> {
    text(obj, key)?.parse().ok()
}
fn positive(obj: &IWbemClassObject, key: PCWSTR) -> Option<u32> {
    number(obj, key).filter(|n| (1..65535).contains(n))
}
fn date(d: Option<String>) -> Option<String> {
    let d = d?;
    let part = d.get(..8)?;
    if !part.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(format!("{}-{}-{}", &part[..4], &part[4..6], &part[6..]))
}

pub(super) fn collect(out: &mut Inventory) {
    let local = Local::connect();
    let cim = local.as_ref().and_then(|l| l.service(r"ROOT\CIMV2"));
    let total = crate::sys::mem_stats().phys_total;
    out.memory.usable_bytes = (total > 0).then_some(total);
    if let Some(service) = &cim {
        platform(out, service);
    }
    crate::sensors::windows::host::hardware(&mut out.cpu, &mut out.memory);
    graphics::collect(&mut out.graphics, cim.as_ref());
    let storage = local
        .as_ref()
        .and_then(|l| l.service(r"ROOT\Microsoft\Windows\Storage"));
    drives::collect(&mut out.storage, storage.as_ref(), cim.as_ref());
}

fn platform(out: &mut Inventory, service: &IWbemServices) {
    let mut packages = 0;
    let mut cores = Some(0u32);
    visit(
        service,
        "SELECT SocketDesignation, NumberOfCores, MaxClockSpeed FROM Win32_Processor",
        256,
        |obj| {
            packages += 1;
            cores = cores
                .zip(positive(obj, w!("NumberOfCores")))
                .and_then(|(a, b)| a.checked_add(b));
            if packages == 1 {
                out.cpu.socket = text(obj, w!("SocketDesignation"));
                out.cpu.firmware_mhz = positive(obj, w!("MaxClockSpeed")).and_then(super::cpu::mhz);
            }
        },
    );
    out.cpu.packages = (packages > 0).then_some(packages);
    out.cpu.cores = cores.filter(|n| *n > 0);
    let b = &mut out.board;
    visit(
        service,
        "SELECT Manufacturer, Product, Version FROM Win32_BaseBoard",
        1,
        |obj| {
            b.manufacturer = text(obj, w!("Manufacturer"));
            b.product = text(obj, w!("Product"));
            b.revision = text(obj, w!("Version"));
        },
    );
    visit(
        service,
        "SELECT Manufacturer, SMBIOSBIOSVersion, ReleaseDate FROM Win32_BIOS",
        1,
        |obj| {
            b.bios_vendor = text(obj, w!("Manufacturer"));
            b.bios_version = text(obj, w!("SMBIOSBIOSVersion"));
            b.bios_date = date(text(obj, w!("ReleaseDate")));
        },
    );
    let m = &mut out.memory;
    visit(
        service,
        "SELECT MemoryDevices FROM Win32_PhysicalMemoryArray WHERE Use = 3",
        64,
        |obj| {
            if let Some(count) = positive(obj, w!("MemoryDevices")) {
                m.slots = Some(m.slots.unwrap_or_default() + count);
            }
        },
    );
    visit(
        service,
        "SELECT DeviceLocator, BankLabel, Manufacturer, PartNumber, Capacity, SMBIOSMemoryType, Speed, ConfiguredClockSpeed, ConfiguredVoltage, Attributes, DataWidth, TotalWidth FROM Win32_PhysicalMemory",
        256,
        |obj| {
            m.dimms.push(Dimm {
                locator: text(obj, w!("DeviceLocator"))
                    .unwrap_or_else(|| format!("Module {}", m.dimms.len() + 1)),
                bank: text(obj, w!("BankLabel")),
                manufacturer: text(obj, w!("Manufacturer")),
                part_number: text(obj, w!("PartNumber")),
                size_bytes: text(obj, w!("Capacity"))
                    .and_then(|n| n.parse().ok())
                    .filter(|n| *n > 0),
                kind: number(obj, w!("SMBIOSMemoryType"))
                    .and_then(super::memory_type)
                    .map(str::to_owned),
                // SMBIOS Type 17 speed fields encode transfers per second. They
                // are not MCLK, SPD profiles or measurements of the live voltage.
                configured_mt_s: positive(obj, w!("ConfiguredClockSpeed")),
                reported_mt_s: positive(obj, w!("Speed")),
                configured_mv: positive(obj, w!("ConfiguredVoltage")),
                ranks: number(obj, w!("Attributes"))
                    .map(|n| n & 15)
                    .filter(|v| *v > 0),
                data_bits: positive(obj, w!("DataWidth")),
                total_bits: positive(obj, w!("TotalWidth")),
            });
        },
    );
    m.installed_bytes = m
        .dimms
        .iter()
        .try_fold(0u64, |a, d| a.checked_add(d.size_bytes?))
        .filter(|n| *n > 0);
}

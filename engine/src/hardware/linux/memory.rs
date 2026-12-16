use super::{attr, clean, entries};
use crate::hardware::{Dimm, Memory, memory_type};
use std::{fs, io::Read, path::Path};

pub(super) fn collect(m: &mut Memory) {
    let total = crate::sys::mem_stats().phys_total;
    m.usable_bytes = (total > 0).then_some(total);
    m.timing_status = "SMBIOS and EDAC expose module details, not active controller timings.";
    let mut slots = 0;
    let mut complete = true;
    for path in entries(Path::new("/sys/firmware/dmi/entries"), 4096) {
        if !path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with("17-"))
        {
            continue;
        }
        slots += 1;
        let mut data = vec![];
        let parsed = fs::File::open(path.join("raw"))
            .ok()
            .and_then(|f| f.take(4096).read_to_end(&mut data).ok())
            .and_then(|_| device(&data, slots));
        match parsed {
            Some(Some(d)) => m.dimms.push(d),
            Some(None) => {}
            None => complete = false,
        }
    }
    if slots > 0 {
        m.slots = Some(slots);
    }
    if m.dimms.is_empty() {
        for mc in entries(Path::new("/sys/devices/system/edac/mc"), 128) {
            for path in entries(&mc, 256) {
                if m.dimms.len() >= 256 {
                    break;
                }
                if !path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.starts_with("dimm"))
                {
                    continue;
                }
                let Some(bytes) = attr(&path, "size")
                    .and_then(|v| v.parse::<u64>().ok())
                    .and_then(|v| v.checked_mul(1 << 20))
                    .filter(|v| *v != 0)
                else {
                    continue;
                };
                m.dimms.push(Dimm {
                    locator: attr(&path, "dimm_label")
                        .unwrap_or_else(|| format!("Module {}", m.dimms.len() + 1)),
                    size_bytes: Some(bytes),
                    kind: attr(&path, "dimm_mem_type"),
                    ..Default::default()
                });
            }
        }
        // EDAC is not guaranteed to enumerate every memory controller.
        complete = false;
    }
    if complete {
        m.installed_bytes = m
            .dimms
            .iter()
            .try_fold(0u64, |a, d| a.checked_add(d.size_bytes?))
            .filter(|n| *n > 0);
    }
}

/// SMBIOS DSP0134 Type 17. Each string index is 1-based into the local tail.
/// Some(None) means the structure explicitly says the slot is empty.
fn device(raw: &[u8], index: u32) -> Option<Option<Dimm>> {
    let len = usize::from(*raw.get(1)?);
    if raw[0] != 17 || len < 0x15 {
        return None;
    }
    let d = raw.get(..len)?;
    let tail = raw.get(len..)?;
    let end = tail.windows(2).position(|w| w == [0, 0])?;
    let string = |at: usize| {
        let idx = usize::from(d.get(at)?.checked_sub(1)?);
        clean(&String::from_utf8_lossy(
            tail[..end].split(|b| *b == 0).nth(idx)?,
        ))
    };
    let field = |at: usize| {
        Some(u32::from(u16::from_le_bytes(
            d.get(at..at + 2)?.try_into().ok()?,
        )))
    };
    let word = |at: usize| field(at).filter(|v| *v > 0 && *v < 65535);
    let large =
        |at: usize| Some(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?) & 0x7fff_ffff);
    let rate = |at, ext| {
        if field(at) == Some(65535) {
            large(ext).filter(|v| *v > 0)
        } else {
            word(at)
        }
    };
    let size = match field(0xc)? {
        0 => return Some(None),
        0xffff => None,
        0x7fff => large(0x1c).filter(|v| *v > 0).map(|n| u64::from(n) << 20),
        n if n & 0x8000 != 0 => Some(u64::from(n & 0x7fff) << 10),
        n => Some(u64::from(n) << 20),
    };
    Some(Some(Dimm {
        locator: string(0x10).unwrap_or_else(|| format!("Module {index}")),
        bank: string(0x11),
        manufacturer: string(0x17),
        part_number: string(0x1a),
        size_bytes: size,
        kind: memory_type(d[0x12].into()).map(str::to_owned),
        configured_mt_s: rate(0x20, 0x58),
        reported_mt_s: rate(0x15, 0x54),
        configured_mv: word(0x26),
        ranks: d.get(0x1b).map(|n| u32::from(*n & 15)).filter(|n| *n > 0),
        data_bits: word(0x0a),
        total_bits: word(8),
    }))
}

#[test]
fn checks_slot_size_strings_and_omits_serials() {
    let mut data = vec![0; 0x28];
    data[0] = 17;
    data[1] = 0x28;
    data[0x10] = 1;
    data[0x17] = 2;
    data[0x18] = 3;
    data[0x1a] = 4;
    data[0x12] = 26;
    data.extend_from_slice(b"Slot 1\0Vendor\0SECRET\0Test part\0\0");
    assert!(device(&data, 1).unwrap().is_none());
    data[13] = 32;
    let row = device(&data, 1).unwrap().unwrap();
    assert_eq!(row.size_bytes, Some(8192 << 20));
    assert_eq!(row.part_number.as_deref(), Some("Test part"));
    assert!(!serde_json::to_string(&row).unwrap().contains("SECRET"));
    for n in 0..data.len() {
        assert!(device(&data[..n], 1).is_none());
    }
}

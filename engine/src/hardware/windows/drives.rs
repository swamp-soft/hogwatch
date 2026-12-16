//! Metadata-only disk handles. No sector reads, ATA pass-through, TRIM,
//! power changes or self-tests. Avoid waking rotating and external disks.
use super::{IWbemServices, number, text, visit};
use crate::hardware::{Drive, Storage, storage::Smart};
use crate::sensors::windows::nvme::{open_disk, query};
use ::windows::Win32::Foundation::HANDLE;
use ::windows::Win32::System::IO::DeviceIoControl;
use ::windows::Win32::System::Ioctl::*;
use ::windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use ::windows::core::w;
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::os::windows::{io::AsRawHandle, process::CommandExt};
use std::process::Command;

pub(super) fn collect(
    out: &mut Storage,
    storage: Option<&IWbemServices>,
    cim: Option<&IWbemServices>,
) {
    if let Some(raw) = notification_policy() {
        out.ntfs_delete_notify = notify(&raw, "NTFS");
        out.refs_delete_notify = notify(&raw, "ReFS");
    }
    let mut drives = BTreeMap::new();
    if let Some(s) = storage {
        visit(
            s,
            "SELECT DeviceId,Model,Size,BusType,MediaType,FirmwareVersion,HealthStatus FROM MSFT_PhysicalDisk",
            128,
            |row| {
                let Some(index) = number(row, w!("DeviceId")) else {
                    return;
                };
                let media = match number(row, w!("MediaType")) {
                    Some(3) => Some("HDD"),
                    Some(4) => Some("SSD"),
                    Some(5) => Some("SCM"),
                    _ => None,
                };
                let bus = number(row, w!("BusType")).and_then(bus_name);
                let health = match number(row, w!("HealthStatus")) {
                    Some(0) => Some("Healthy"),
                    Some(1) => Some("Warning"),
                    Some(2) => Some("Unhealthy"),
                    _ => None,
                };
                drives.insert(
                    index,
                    Drive {
                        device: format!("Disk {index}"),
                        model: text(row, w!("Model")),
                        media,
                        bus: bus.map(str::to_owned),
                        firmware: text(row, w!("FirmwareVersion")),
                        size_bytes: text(row, w!("Size")).and_then(|s| s.parse().ok()),
                        os_health: health,
                        ..Default::default()
                    },
                );
            },
        );
    }
    if drives.is_empty()
        && let Some(s) = cim
    {
        visit(
            s,
            "SELECT Index, Model, Size, FirmwareRevision FROM Win32_DiskDrive",
            128,
            |row| {
                let Some(index) = number(row, w!("Index")) else {
                    return;
                };
                drives.insert(
                    index,
                    Drive {
                        device: format!("Disk {index}"),
                        model: text(row, w!("Model")),
                        size_bytes: text(row, w!("Size")).and_then(|s| s.parse().ok()),
                        firmware: text(row, w!("FirmwareRevision")),
                        ..Default::default()
                    },
                );
            },
        );
    }
    for (index, mut d) in drives {
        d.smart_status = "The storage stack did not expose this device.";
        if let Some(file) = open_disk(index) {
            probe(&file, &mut d);
        }
        out.drives.push(d);
    }
}

fn bus_name(bus: u32) -> Option<&'static str> {
    Some(match bus {
        1 => "SCSI",
        2 => "ATAPI",
        3 => "ATA",
        7 => "USB",
        8 => "RAID",
        9 => "iSCSI",
        10 => "SAS",
        11 => "SATA",
        12 => "SD",
        13 => "MMC",
        14 => "Virtual",
        15 => "File-backed",
        16 => "Spaces",
        17 => "NVMe",
        18 => "SCM",
        19 => "UFS",
        _ => return None,
    })
}

fn word(d: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        d.get(i..i.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn descriptor_flag(d: &[u8]) -> Option<bool> {
    let size = word(d, 4)? as usize;
    if word(d, 0)? < 9 || !(9..=d.len()).contains(&size) {
        return None;
    }
    match d[8] {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

fn probe(file: &File, d: &mut Drive) {
    let mut buf = [0u8; 1024];
    let Some(desc) = query(file, StorageDeviceProperty, &mut buf) else {
        return;
    };
    let Some(bus) = word(desc, 28).and_then(bus_name) else {
        return;
    };
    // Storage Spaces and controllers can use identifiers other than disk
    // numbers. Refuse to join contradictory models or bus types.
    if let Some(model) = &d.model
        && let Some(at) = word(desc, 16).filter(|i| *i >= 36)
        && let Some(raw) = desc.get(at as usize..)
        && let Some(other) = crate::hardware::clean(&String::from_utf8_lossy(raw))
        && !model
            .to_ascii_lowercase()
            .contains(&other.to_ascii_lowercase())
    {
        d.smart_status = "The disk number mapped to a different model.";
        return;
    }
    if d.bus.as_deref().is_some_and(|expected| expected != bus) {
        d.smart_status = "The controller reports a different bus.";
        return;
    }
    d.bus = Some(bus.into());
    d.trim_supported = query(file, StorageDeviceTrimProperty, &mut buf).and_then(descriptor_flag);
    if d.media.is_none() {
        d.media = query(file, StorageDeviceSeekPenaltyProperty, &mut buf)
            .and_then(descriptor_flag)
            .map(|seek| if seek { "Rotating" } else { "Non-rotating" });
    }
    let result = match bus {
        "NVMe" => nvme_health(file),
        "SATA" | "ATA" if matches!(d.media, Some("SSD" | "Non-rotating")) => ata_health(file),
        _ => {
            d.smart_status = "Only NVMe and direct SATA SSDs are queried for health.";
            return;
        }
    };
    match result {
        Ok(s) => {
            d.smart = Some(s);
            d.smart_status = "Available";
        }
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            d.smart_status = "Windows denied access to the health log."
        }
        Err(_) => d.smart_status = "The driver did not return a supported health log.",
    }
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

fn nvme_health(file: &File) -> io::Result<Smart> {
    // STORAGE_PROPERTY_QUERY.AdditionalParameters begins at byte 8.
    // The returned ProtocolDataOffset is relative to ProtocolSpecificData.
    const _: () = assert!(
        size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>() == 40
            && size_of::<STORAGE_PROTOCOL_DATA_DESCRIPTOR>() == 48
    );
    let mut input = [0u32; 140];
    input[..8].copy_from_slice(&[
        StorageDeviceProtocolSpecificProperty.0 as u32,
        PropertyStandardQuery.0 as u32,
        ProtocolTypeNvme.0 as u32,
        NVMeDataTypeLogPage.0 as u32,
        2,
        0,
        40,
        512,
    ]);
    let mut bytes = [0u8; 560];
    let mut n = 0;
    // SAFETY: synchronous, fixed NVMe log 02h query. The metadata handle,
    // 560-byte input/output buffers and byte count stay live throughout.
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(input.as_ptr().cast()),
            size_of_val(&input) as u32,
            Some(bytes.as_mut_ptr().cast()),
            bytes.len() as u32,
            Some(&mut n),
            None,
        )
    }
    .map_err(io::Error::from)?;
    decode_log(bytes.get(..n as usize).ok_or_else(invalid)?).ok_or_else(invalid)
}

fn decode_log(bytes: &[u8]) -> Option<Smart> {
    if word(bytes, 0)? != 48
        || word(bytes, 4)? != 48
        || word(bytes, 8)? != ProtocolTypeNvme.0 as u32
        || word(bytes, 12)? != NVMeDataTypeLogPage.0 as u32
    {
        return None;
    }
    let offset = word(bytes, 24)? as usize;
    let len = word(bytes, 28)? as usize;
    if offset < 40 || len < 512 {
        return None;
    }
    let start = 8usize.checked_add(offset)?;
    Smart::nvme(bytes.get(start..start.checked_add(len)?)?)
}

fn ata_health(file: &File) -> io::Result<Smart> {
    let mut bytes = [0u8; 516];
    let mut n = 0;
    // SAFETY: no input payload. The returned STORAGE_PREDICT_FAILURE (DWORD
    // and 512 vendor bytes) is parsed as bytes only after checking the size.
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            IOCTL_STORAGE_PREDICT_FAILURE,
            None,
            0,
            Some(bytes.as_mut_ptr().cast()),
            bytes.len() as u32,
            Some(&mut n),
            None,
        )
    }
    .map_err(io::Error::from)?;
    if n as usize != bytes.len() {
        return Err(invalid());
    }
    Ok(Smart::ata(bytes[..4] != [0; 4], &bytes[4..]))
}

fn notification_policy() -> Option<String> {
    let mut path = [0u16; 512];
    // SAFETY: the OS bounds the write by the supplied slice length.
    let n = unsafe { GetSystemDirectoryW(Some(&mut path)) } as usize;
    if n == 0 || n >= path.len() {
        return None;
    }
    let exe = std::path::PathBuf::from(String::from_utf16(&path[..n]).ok()?).join("fsutil.exe");
    // The system utility distinguishes the NTFS and ReFS policies even when
    // their registry values are absent. Never search PATH or invoke a shell.
    let out = Command::new(exe)
        .args(["behavior", "query", "DisableDeleteNotify"])
        .creation_flags(0x08000000)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn notify(raw: &str, fs: &str) -> Option<bool> {
    raw.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        if !key.split_whitespace().next()?.eq_ignore_ascii_case(fs)
            || !key.contains("DisableDeleteNotify")
        {
            return None;
        }
        match value.split_whitespace().next()? {
            "0" => Some(true),
            "1" => Some(false),
            _ => None,
        }
    })
}

#[test]
fn separates_policy_from_device_support_and_treats_unknown_as_unknown() {
    let raw = "NTFS DisableDeleteNotify = 0 (enabled)\nReFS DisableDeleteNotify = 1";
    assert_eq!(notify(raw, "NTFS"), Some(true));
    assert_eq!(notify(raw, "ReFS"), Some(false));
    assert_eq!(notify("System default", "NTFS"), None);
    let mut b = [12, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(descriptor_flag(&b), Some(false));
    b[8] = 3;
    assert!(descriptor_flag(&b).is_none());
    assert!(descriptor_flag(&b[..8]).is_none());
}

#[test]
fn validates_log_type_offsets_and_length() {
    let mut b = [0u8; 560];
    b[0] = 48;
    b[4] = 48;
    b[8] = 3;
    b[12] = 2;
    b[24] = 40;
    b[29] = 2;
    b[51] = 97;
    assert_eq!(decode_log(&b).unwrap().spare_pct, Some(97));
    assert!(decode_log(&b[..559]).is_none());
    b[24] = 20;
    assert!(decode_log(&b).is_none());
    b[24] = 40;
    b[8] = 0;
    assert!(decode_log(&b).is_none());
}

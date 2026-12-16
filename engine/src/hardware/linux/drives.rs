//! Enumerate physical block devices from sysfs. Linux discard support and
//! the configured queue limit are different properties. Neither implies
//! that fstrim has run or that a particular mount uses online discard.
use super::{attr, entries};
use crate::hardware::{
    Drive, Storage,
    storage::{Attribute, Smart},
};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub(super) fn collect(out: &mut Storage) {
    let start = Instant::now();
    for p in entries(Path::new("/sys/block"), 512) {
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !p.join("device").exists() || !name.bytes().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        let number = |k| attr(&p, k)?.parse::<u64>().ok();
        let Some(size) = number("size")
            .and_then(|n| n.checked_mul(512))
            .filter(|n| *n > 0)
        else {
            continue;
        };
        let rotational = number("queue/rotational");
        let bus = if name.starts_with("nvme") {
            "NVMe"
        } else if name.starts_with("vd") || name.starts_with("xvd") {
            "Virtual"
        } else if name.starts_with("mmcblk") {
            "MMC"
        } else if name.starts_with("sd") {
            if attr(&p, "device/vendor").as_deref() == Some("ATA") {
                "ATA"
            } else {
                "SCSI"
            }
        } else {
            continue;
        };
        let mut d = Drive {
            device: name.into(),
            model: attr(&p, "device/model").or_else(|| attr(&p, "device/name")),
            firmware: attr(&p, "device/firmware_rev").or_else(|| attr(&p, "device/rev")),
            bus: Some(bus.into()),
            size_bytes: Some(size),
            media: match rotational {
                Some(1) => Some("Rotating"),
                Some(0) => Some("Non-rotating"),
                _ => None,
            },
            trim_supported: number("queue/discard_max_hw_bytes").map(|n| n > 0),
            discard_limit_bytes: number("queue/discard_max_bytes"),
            smart_status: "No supported health log for this device type.",
            ..Default::default()
        };
        if start.elapsed() >= Duration::from_secs(6) {
            d.smart_status = "Inventory time limit reached.";
        } else if bus == "NVMe" || (bus == "ATA" && rotational == Some(0)) {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(Path::new("/dev").join(name));
            let result = file.and_then(|file| {
                let meta = file.metadata()?;
                let id = format!("{}:{}", libc::major(meta.rdev()), libc::minor(meta.rdev()));
                if !meta.file_type().is_block_device() || attr(&p, "dev").as_ref() != Some(&id) {
                    return Err(io::Error::from(io::ErrorKind::InvalidData));
                }
                if bus == "NVMe" {
                    read_nvme(&file)
                } else {
                    ata(name)
                }
            });
            match result {
                Ok(h) => {
                    d.smart = Some(h);
                    d.smart_status = "Available";
                }
                Err(e) => {
                    d.smart_status = match e.kind() {
                        io::ErrorKind::PermissionDenied => {
                            "This session cannot read device health."
                        }
                        io::ErrorKind::NotFound => "Device or system smartctl unavailable.",
                        io::ErrorKind::TimedOut => "The health query timed out.",
                        _ => "No readable device health log.",
                    }
                }
            }
        }
        out.drives.push(d);
        if out.drives.len() == 128 {
            break;
        }
    }
}

// linux/nvme_ioctl.h, nvme_passthru_cmd. Only Get Log Page 02h is constructed.
// RAE is set so reading the log cannot acknowledge a pending async event.
#[repr(C)]
#[derive(Default)]
struct NvmeLog {
    opcode: u8,
    flags: u8,
    reserved: u16,
    nsid: u32,
    cdw2: u32,
    cdw3: u32,
    metadata: u64,
    addr: u64,
    metadata_len: u32,
    data_len: u32,
    cdw10: u32,
    rest: [u32; 5],
    timeout_ms: u32,
    result: u32,
}
const _: () = assert!(size_of::<NvmeLog>() == 72);

fn read_nvme(file: &File) -> io::Result<Smart> {
    let mut bytes = [0u8; 512];
    let mut command = NvmeLog {
        opcode: 2,
        nsid: u32::MAX,
        addr: bytes.as_mut_ptr() as u64,
        data_len: 512,
        cdw10: (127 << 16) | (1 << 15) | 2,
        timeout_ms: 1000,
        ..Default::default()
    };
    let get_log = libc::_IOWR::<NvmeLog>(u32::from(b'N'), 0x41);
    // SAFETY: file is an identity-checked, read-only NVMe block device. The
    // command has the UAPI layout, no metadata and a single live output of
    // precisely 128 DWORDs. The kernel returns synchronously.
    let status = unsafe { libc::ioctl(file.as_raw_fd(), get_log, &mut command) };
    if status < 0 {
        return Err(io::Error::last_os_error());
    }
    if status != 0 {
        return Err(io::Error::from(io::ErrorKind::Unsupported));
    }
    Smart::nvme(&bytes).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
}

/// Optional ATA decoding through an installed system smartctl, never PATH.
/// The request excludes self-tests, setting changes and sleeping devices.
fn ata(name: &str) -> io::Result<Smart> {
    let exe = ["/usr/sbin/smartctl", "/usr/bin/smartctl"]
        .into_iter()
        .find(|p| {
            std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0)
        })
        .ok_or(io::ErrorKind::NotFound)?;
    let mut child = Command::new(exe)
        .args(["-j", "-n", "standby", "-H", "-A", "-d", "ata"])
        .arg(Path::new("/dev").join(name))
        .env_clear()
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut buf = Vec::new();
    let read = || io::Error::from(io::ErrorKind::InvalidData);
    let result = (|| {
        let mut pipe = child.stdout.take().ok_or_else(read)?.take(256 * 1024);
        let fd = pipe.get_ref().as_raw_fd();
        // SAFETY: private, live pipe descriptor. Only the read end is made
        // nonblocking so the worker can enforce its own output/deadline caps.
        if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let start = Instant::now();
        loop {
            match pipe.read_to_end(&mut buf) {
                Ok(_) if pipe.limit() == 0 => return Err(read()),
                Ok(_) => break,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
            if start.elapsed() >= Duration::from_secs(1) {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        decode_ata(&buf).ok_or_else(read)
    })();
    if !matches!(child.try_wait(), Ok(Some(_))) {
        let _ = child.kill();
    }
    let _ = child.wait();
    result
}

fn decode_ata(data: &[u8]) -> Option<Smart> {
    let json = serde_json::from_slice::<serde_json::Value>(data).ok()?;
    let mut h = Smart {
        source: "ATA SMART / smartctl",
        failure_predicted: json["smart_status"]["passed"].as_bool().map(|v| !v),
        power_on_hours: json["power_on_time"]["hours"].as_u64(),
        power_cycles: json["power_cycle_count"].as_u64(),
        temperature_c: json["temperature"]["current"]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok()),
        ..Smart::default()
    };
    if let Some(rows) = json["ata_smart_attributes"]["table"].as_array() {
        for row in rows.iter().take(30) {
            let number = |key: &str| u8::try_from(row[key].as_u64()?).ok();
            if let (Some(id), Some(current), Some(worst), Some(raw)) = (
                number("id"),
                number("value"),
                number("worst"),
                row["raw"]["value"].as_u64(),
            ) {
                h.attributes.push(Attribute {
                    id,
                    current,
                    worst,
                    raw,
                });
            }
        }
    }
    (h.failure_predicted.is_some() || !h.attributes.is_empty()).then_some(h)
}

#[test]
fn health_json_discards_private_fields_and_distinguishes_missing_values() {
    let test =
        br#"{"serial_number":"hidden","smart_status":{"passed":true},"power_cycle_count":21}"#;
    let h = decode_ata(test).unwrap();
    assert_eq!(h.failure_predicted, Some(false));
    assert_eq!(h.power_cycles, Some(21));
    assert_eq!(h.power_on_hours, None);
    assert!(!serde_json::to_string(&h).unwrap().contains("hidden"));
    assert!(decode_ata(b"{}").is_none());
}

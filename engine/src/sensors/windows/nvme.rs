//! Storage stack temperature queries. Open only for metadata and sample only
//! NVMe disks. Never send vendor commands or read disk contents.
use super::{Batch, Group, Reading};
use std::fs::{File, OpenOptions};
use std::mem::offset_of;
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::BusTypeNvme;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_DESCRIPTOR,
    STORAGE_PROPERTY_ID, STORAGE_PROPERTY_QUERY, STORAGE_TEMPERATURE_DATA_DESCRIPTOR as Descriptor,
    STORAGE_TEMPERATURE_INFO as Info, StorageDeviceProperty, StorageDeviceTemperatureProperty,
};

pub(crate) fn query<'a>(
    file: &File,
    id: STORAGE_PROPERTY_ID,
    bytes: &'a mut [u8; 1024],
) -> Option<&'a [u8]> {
    let request = STORAGE_PROPERTY_QUERY {
        PropertyId: id,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut returned = 0;
    // SAFETY: synchronous property query. File, input, output and byte count live
    // through the call. No typed references to fields of the driver response.
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(std::ptr::from_ref(&request).cast()),
            size_of_val(&request) as u32,
            Some(bytes.as_mut_ptr().cast()),
            bytes.len() as u32,
            Some(&mut returned),
            None,
        )
    }
    .ok()?;
    bytes.get(..returned as usize)
}

pub(crate) fn open_disk(index: u32) -> Option<File> {
    OpenOptions::new()
        .access_mode(0)
        .open(format!(r"\\.\PhysicalDrive{index}"))
        .ok()
}

fn open_nvme(index: u8) -> Option<File> {
    let file = open_disk(index.into())?;
    let mut bytes = [0u8; 1024];
    let data = query(&file, StorageDeviceProperty, &mut bytes)?;
    let offset = offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType);
    (data.get(offset..offset + 4)? == BusTypeNvme.0.to_le_bytes()).then_some(file)
}

pub(super) fn discover() -> Vec<u8> {
    (0..32).filter(|i| open_nvme(*i).is_some()).collect()
}

pub(super) fn collect(drives: &[u8], batch: &mut Batch) {
    for &index in drives {
        // Recheck the bus after hotplug. Never hold disks open across polls.
        let Some(file) = open_nvme(index) else {
            continue;
        };
        let mut bytes = [0u8; 1024];
        if let Some(data) = query(&file, StorageDeviceTemperatureProperty, &mut bytes) {
            decode(data, index, batch);
        }
    }
}

fn decode(data: &[u8], drive: u8, batch: &mut Batch) {
    // Parse bytes directly. Windows uses a variable tail and BOOLEAN fields
    // whose raw bytes need not represent valid Rust bools.
    const HEADER: usize = offset_of!(Descriptor, TemperatureInfo);
    const STRIDE: usize = size_of::<Info>();
    const _: () = assert!(HEADER == 24 && STRIDE == 16 && size_of::<Descriptor>() == 40);
    if data.len() < HEADER {
        return;
    }
    let version = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
    let size = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
    let critical = i16::from_le_bytes([data[8], data[9]]);
    let warning = i16::from_le_bytes([data[10], data[11]]);
    let count = u16::from_le_bytes([data[12], data[13]]) as usize;
    if version != size_of::<Descriptor>() || size > data.len() || size < HEADER + count * STRIDE {
        return;
    }
    let mut seen = Vec::new();
    for info in data[HEADER..HEADER + count * STRIDE]
        .as_chunks::<STRIDE>()
        .0
    {
        let index = u16::from_le_bytes([info[0], info[1]]);
        let temp = i16::from_le_bytes([info[2], info[3]]);
        let high = i16::from_le_bytes([info[4], info[5]]);
        if temp == i16::MIN || seen.contains(&index) {
            continue;
        }
        seen.push(index);
        let name = if index == 0 {
            format!("NVMe disk {drive} · Composite")
        } else {
            format!("NVMe disk {drive} · Sensor {index}")
        };
        let mut reading = Reading::new(
            "Windows storage",
            format!("{drive}/{index}"),
            name,
            Group::Drive,
            temp.into(),
        );
        // Controller-wide limits apply only to the composite reading.
        if index == 0 {
            reading.high = Some(warning.into());
            reading.critical = Some(critical.into());
        } else {
            reading.high = Some(high.into());
        }
        batch.add(reading);
    }
}

#[test]
fn variable_tail_rejects_truncation_and_keeps_individual_limits() {
    let mut bytes = [0u8; 72];
    bytes[..14].copy_from_slice(&[40, 0, 0, 0, 72, 0, 0, 0, 90, 0, 80, 0, 3, 0]);
    bytes[24..30].copy_from_slice(&[0, 0, 50, 0, 80, 0]);
    bytes[40..46].copy_from_slice(&[1, 0, 62, 0, 60, 0]);
    bytes[56..60].copy_from_slice(&[2, 0, 0, 128]);
    let mut batch = Batch::default();
    for len in 0..bytes.len() {
        decode(&bytes[..len], 0, &mut batch);
    }
    assert!(batch.readings.is_empty());
    decode(&bytes, 0, &mut batch);
    assert_eq!(batch.readings.len(), 2);
    assert_eq!(batch.readings[0].value, 50.);
    assert_eq!(batch.readings[0].critical, Some(90.));
    assert_eq!(batch.readings[1].critical, None);
    assert!(batch.readings[1].warning());
    bytes[12] = 255;
    decode(&bytes, 1, &mut batch);
    assert_eq!(batch.readings.len(), 2);
}

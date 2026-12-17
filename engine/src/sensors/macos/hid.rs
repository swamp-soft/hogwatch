//! Apple silicon temperature sensors from the IOKit HID event system. A normal user can read them
//! without a prompt or elevated rights. IOKit exports these client functions without a public
//! header, so a missing service, property or event is an empty reading, never a guess.
use std::collections::BTreeMap;
use std::ffi::c_void;

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFAllocatorRef, CFType, CFTypeRef, TCFType, kCFAllocatorDefault};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};

use super::super::{Batch, Group, Reading};

type Client = *mut c_void;
type Service = *const c_void;
type Event = *mut c_void;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDEventSystemClientCreate(allocator: CFAllocatorRef) -> Client;
    fn IOHIDEventSystemClientSetMatching(client: Client, matching: CFDictionaryRef) -> i32;
    fn IOHIDEventSystemClientCopyServices(client: Client) -> CFArrayRef;
    fn IOHIDServiceClientCopyEvent(service: Service, kind: i64, options: i32, time: i64) -> Event;
    fn IOHIDServiceClientCopyProperty(service: Service, key: CFStringRef) -> CFTypeRef;
    fn IOHIDServiceClientGetRegistryID(service: Service) -> CFTypeRef;
    fn IOHIDEventGetFloatValue(event: Event, field: i32) -> f64;
}

/// kIOHIDEventTypeTemperature, and the field holding its level.
const TEMPERATURE: i64 = 15;
const LEVEL: i32 = (TEMPERATURE as i32) << 16;
/// The vendor usage Apple silicon gives its temperature sensor services.
const USAGE_PAGE: i32 = 0xff00;
const USAGE: i32 = 5;
/// At most this many services are read per sample.
const SERVICES: usize = 128;

/// One temperature service as the event system reports it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Sample {
    pub product: String,
    /// The service's location. Apple silicon reuses a four-character sensor code here.
    pub location: u32,
    /// Orders services that share a location. Stable while the system runs.
    pub registry: u64,
    pub celsius: f64,
}

/// An event system client matched to temperature services, released on drop.
pub(super) struct Hid(CFType);

impl Hid {
    pub(super) fn open() -> Option<Self> {
        // SAFETY: creates a client with the default allocator. The result is a CF object owned
        // by the caller, or null.
        let client = unsafe { IOHIDEventSystemClientCreate(kCFAllocatorDefault) };
        if client.is_null() {
            return None;
        }
        // SAFETY: `client` is a +1 CF object from the create call above. CFType releases it.
        let owned = unsafe { CFType::wrap_under_create_rule(client.cast_const()) };
        let matching = CFDictionary::from_CFType_pairs(&[
            (
                CFString::from_static_string("PrimaryUsagePage").as_CFType(),
                CFNumber::from(USAGE_PAGE).as_CFType(),
            ),
            (
                CFString::from_static_string("PrimaryUsage").as_CFType(),
                CFNumber::from(USAGE).as_CFType(),
            ),
        ]);
        // SAFETY: both arguments are live CF objects. The client copies the matching criteria.
        unsafe { IOHIDEventSystemClientSetMatching(client, matching.as_concrete_TypeRef()) };
        Some(Self(owned))
    }

    /// Every matched service with a product name and a current temperature.
    pub(super) fn samples(&self) -> Vec<Sample> {
        let client = self.0.as_CFTypeRef().cast_mut();
        // SAFETY: `client` is the live client this value owns. The copy is a +1 CFArray or null.
        let services = unsafe { IOHIDEventSystemClientCopyServices(client) };
        if services.is_null() {
            return Vec::new();
        }
        // SAFETY: a +1 CFArray from the copy above. CFArray releases it and keeps every element
        // alive while it exists.
        let services: CFArray<CFType> = unsafe { TCFType::wrap_under_create_rule(services) };
        let product = CFString::from_static_string("Product");
        let location = CFString::from_static_string("LocationID");
        services
            .get_all_values()
            .into_iter()
            .take(SERVICES)
            .filter_map(|service| {
                let product = property(service, &product)?
                    .downcast::<CFString>()?
                    .to_string();
                let location = property(service, &location)
                    .and_then(|n| n.downcast::<CFNumber>()?.to_i64())
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0);
                // SAFETY: `service` is an element of the live array. The registry ID follows the
                // get rule, so it is retained here and released by CFType.
                let registry = unsafe { borrowed(IOHIDServiceClientGetRegistryID(service)) }
                    .and_then(|n| n.downcast::<CFNumber>()?.to_i64())
                    .and_then(|n| u64::try_from(n).ok())
                    .unwrap_or(0);
                Some(Sample {
                    product,
                    location,
                    registry,
                    celsius: temperature(service)?,
                })
            })
            .collect()
    }
}

/// A service property, owned by the caller.
fn property(service: Service, key: &CFString) -> Option<CFType> {
    // SAFETY: `service` is a live service client and `key` a live CFString. The copy follows the
    // create rule: a +1 object or null.
    let value = unsafe { IOHIDServiceClientCopyProperty(service, key.as_concrete_TypeRef()) };
    // SAFETY: a +1 object from the copy above, or null.
    (!value.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(value) })
}

/// Retains a +0 object returned under the get rule.
///
/// # Safety
/// `value` must be null or a live CF object.
unsafe fn borrowed(value: CFTypeRef) -> Option<CFType> {
    // SAFETY: the caller guarantees a live object. wrap_under_get_rule adds the reference that
    // CFType later releases.
    (!value.is_null()).then(|| unsafe { CFType::wrap_under_get_rule(value) })
}

fn temperature(service: Service) -> Option<f64> {
    // SAFETY: `service` is a live service client. The copy returns a +1 event or null.
    let event = unsafe { IOHIDServiceClientCopyEvent(service, TEMPERATURE, 0, 0) };
    if event.is_null() {
        return None;
    }
    // SAFETY: `event` is the live temperature event from the call above.
    let level = unsafe { IOHIDEventGetFloatValue(event, LEVEL) };
    // SAFETY: releases the +1 event exactly once. It is not used afterwards.
    drop(unsafe { CFType::wrap_under_create_rule(event.cast_const()) });
    level.is_finite().then_some(level)
}

/// The sensor group for a service the event system names. None for sensors that describe no
/// component, such as the PMU calibration reference.
pub(super) fn classify(product: &str) -> Option<Group> {
    let name = product.to_ascii_lowercase();
    let has = |part: &str| name.contains(part);
    if has("tcal") {
        None
    } else if has("gpu") {
        Some(Group::Gpu)
    } else if has("nand") || has("ssd") {
        Some(Group::Drive)
    } else if has("battery") || has("gas gauge") {
        Some(Group::Other)
    } else if has("tdie") || has("acc mtr") || has("soc") || has("cpu") {
        Some(Group::Cpu)
    } else if has("tdev") {
        Some(Group::Board)
    } else {
        Some(Group::Other)
    }
}

/// A four-character location code when the location is printable, else hexadecimal.
fn location_id(location: u32) -> String {
    let bytes = location.to_be_bytes();
    if bytes.iter().all(|b| b.is_ascii_alphanumeric()) {
        bytes.iter().map(|&b| char::from(b)).collect()
    } else {
        format!("{location:08x}")
    }
}

/// Readings for the samples. A channel's ID is its location and its registry order among the
/// services at that location, so it keeps its identity, alias and history across samples. A name
/// that several services share is numbered in location and registry order.
pub(super) fn add(samples: Vec<Sample>, batch: &mut Batch) {
    let mut places: BTreeMap<u32, Vec<Sample>> = BTreeMap::new();
    for sample in samples {
        places.entry(sample.location).or_default().push(sample);
    }
    // (location, slot within the location, sample), in location and registry order.
    let mut slotted = Vec::new();
    for (location, mut group) in places {
        group.sort_by_key(|s| s.registry);
        slotted.extend(
            group
                .into_iter()
                .enumerate()
                .map(|(i, sample)| (location, i + 1, sample)),
        );
    }
    let mut repeats: BTreeMap<String, usize> = BTreeMap::new();
    for (_, _, sample) in &slotted {
        *repeats.entry(sample.product.clone()).or_default() += 1;
    }
    let mut numbered: BTreeMap<String, usize> = BTreeMap::new();
    for (location, slot, sample) in slotted {
        let Some(kind) = classify(&sample.product) else {
            continue;
        };
        let name = if repeats[&sample.product] > 1 {
            let n = numbered.entry(sample.product.clone()).or_default();
            *n += 1;
            format!("{} · {n}", sample.product)
        } else {
            sample.product
        };
        batch.add(Reading::new(
            "hid",
            format!("{}/{slot}", location_id(location)),
            name,
            kind,
            sample.celsius as f32,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(text: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*text)
    }

    fn sample(product: &str, location: &[u8; 4], registry: u64, celsius: f64) -> Sample {
        Sample {
            product: product.into(),
            location: code(location),
            registry,
            celsius,
        }
    }

    #[test]
    fn groups_the_names_apple_silicon_reports() {
        // M3 Pro (this repository's development Mac) and the M1 family names.
        for (name, group) in [
            ("PMU tdie5", Some(Group::Cpu)),
            ("PMU tdev4", Some(Group::Board)),
            ("PMU tcal", None),
            ("gas gauge battery", Some(Group::Other)),
            ("NAND CH0 temp", Some(Group::Drive)),
            ("pACC MTR Temp Sensor2", Some(Group::Cpu)),
            ("eACC MTR Temp Sensor0", Some(Group::Cpu)),
            ("SOC MTR Temp Sensor0", Some(Group::Cpu)),
            ("PMGR SOC Die Temp Sensor0", Some(Group::Cpu)),
            ("GPU MTR Temp Sensor1", Some(Group::Gpu)),
            ("ANE MTR Temp Sensor1", Some(Group::Other)),
        ] {
            assert_eq!(classify(name), group, "{name}");
        }
    }

    #[test]
    fn shared_locations_are_numbered_by_registry_order_and_stay_stable() {
        // Two PMUs report the same die sensor at one location, and battery cells share a name at
        // different locations, in any service order. Values and IDs are from an M3 Pro.
        let first = vec![
            sample("PMU tdie3", b"TP3b", 0x1_0000_08a0, 45.1),
            sample("PMU tdie3", b"TP3b", 0x1_0000_05da, 43.4),
            sample("gas gauge battery", b"TG0C", 0x1_0000_0965, 32.1),
            sample("PMU tcal", b"TP0Z", 0x1_0000_083c, 51.9),
            sample("gas gauge battery", b"TG0B", 0x1_0000_0964, 32.0),
            sample("NAND CH0 temp", b"TN0n", 0x1_0000_0acd, 32.0),
        ];
        let mut swapped = first.clone();
        swapped.swap(0, 1);
        let mut reversed = first.clone();
        reversed.reverse();
        let ids = |samples: Vec<Sample>| {
            let mut batch = Batch::default();
            add(samples, &mut batch);
            batch
                .readings
                .iter()
                .map(|r| (r.id.clone(), r.name.clone(), r.group, r.value))
                .collect::<Vec<_>>()
        };
        let expected = vec![
            (
                "hid/TG0B/1".to_string(),
                "gas gauge battery · 1".to_string(),
                Group::Other,
                32.0,
            ),
            (
                "hid/TG0C/1".to_string(),
                "gas gauge battery · 2".to_string(),
                Group::Other,
                32.1,
            ),
            (
                "hid/TN0n/1".to_string(),
                "NAND CH0 temp".to_string(),
                Group::Drive,
                32.0,
            ),
            (
                "hid/TP3b/1".to_string(),
                "PMU tdie3 · 1".to_string(),
                Group::Cpu,
                43.4,
            ),
            (
                "hid/TP3b/2".to_string(),
                "PMU tdie3 · 2".to_string(),
                Group::Cpu,
                45.1,
            ),
        ];
        assert_eq!(ids(first), expected);
        assert_eq!(ids(swapped), expected);
        assert_eq!(ids(reversed), expected);
    }

    #[test]
    fn unprintable_locations_use_hex_and_invalid_values_are_dropped() {
        let mut batch = Batch::default();
        add(
            vec![
                sample("Sensor\u{202e}x", &[0, 0, 0, 7], 1, 30.0),
                sample("Hot", b"TX0a", 2, 999.0),
            ],
            &mut batch,
        );
        assert_eq!(batch.readings.len(), 1);
        assert_eq!(batch.readings[0].id, "hid/00000007/1");
        assert_eq!(batch.readings[0].name, "Sensorx");
    }

    #[test]
    #[ignore = "needs an Apple silicon Mac; run with --ignored"]
    fn reads_this_macs_temperature_sensors() {
        let hid = Hid::open().expect("the event system client opens as a normal user");
        let samples = hid.samples();
        assert!(
            samples
                .iter()
                .any(|s| classify(&s.product) == Some(Group::Cpu))
        );
        assert!(samples.iter().all(|s| (-50. ..150.).contains(&s.celsius)));
    }
}

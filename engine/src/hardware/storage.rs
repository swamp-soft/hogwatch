//! Health counters only. No serials, self-test commands, namespace data or
//! vendor-specific guesses about wear. Units follow NVMe SMART log 02h.
use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Smart {
    pub source: &'static str,
    pub failure_predicted: Option<bool>,
    pub critical_warning: Option<u8>,
    pub temperature_c: Option<i32>,
    pub spare_pct: Option<u8>,
    pub spare_threshold_pct: Option<u8>,
    pub used_pct: Option<u8>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    pub unsafe_shutdowns: Option<u64>,
    pub media_errors: Option<u64>,
    pub error_log_entries: Option<u64>,
    pub data_read_bytes: Option<u64>,
    pub data_written_bytes: Option<u64>,
    pub attributes: Vec<Attribute>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Attribute {
    pub id: u8,
    pub current: u8,
    pub worst: u8,
    pub raw: u64,
}

impl Smart {
    /// A 128-bit counter that does not fit is unknown, never truncated.
    #[cfg(any(windows, target_os = "linux", test))]
    pub(super) fn nvme(log: &[u8]) -> Option<Self> {
        let log = log.get(..512)?;
        if log.iter().all(|b| *b == 0) || log[..32].iter().all(|b| *b == 255) {
            return None;
        }
        let counter = |offset: usize| {
            let bytes = log.get(offset..offset + 16)?.try_into().ok()?;
            u64::try_from(u128::from_le_bytes(bytes)).ok()
        };
        let data_bytes = |offset| counter(offset)?.checked_mul(512_000);
        let temp = i32::from(u16::from_le_bytes([log[1], log[2]])) - 273;
        Some(Self {
            source: "NVMe SMART / Health",
            critical_warning: Some(log[0]),
            temperature_c: (-80..=200).contains(&temp).then_some(temp),
            spare_pct: (log[3] <= 100).then_some(log[3]),
            spare_threshold_pct: (log[4] <= 100).then_some(log[4]),
            // NVMe explicitly permits estimates beyond 100 percent.
            used_pct: Some(log[5]),
            power_cycles: counter(112),
            power_on_hours: counter(128),
            unsafe_shutdowns: counter(144),
            media_errors: counter(160),
            error_log_entries: counter(176),
            data_read_bytes: data_bytes(32),
            data_written_bytes: data_bytes(48),
            ..Self::default()
        })
    }

    #[cfg(any(windows, test))]
    pub(super) fn ata(predicted: bool, data: &[u8]) -> Self {
        let mut result = Self {
            source: "ATA failure prediction",
            failure_predicted: Some(predicted),
            ..Self::default()
        };
        // Only accept a checksummed ATA SMART READ DATA sector. SCSI can
        // return an unrelated vendor-defined buffer through the same API.
        let Some(d) = data.get(..512) else {
            return result;
        };
        // Some ATA SSDs report revision zero with a complete checksummed
        // table. Do not discard their attributes solely because of that field.
        if u16::from_le_bytes([d[0], d[1]]) == 0xffff
            || d.iter().fold(0u8, |a, b| a.wrapping_add(*b)) != 0
        {
            return result;
        }
        for row in d[2..362].as_chunks::<12>().0 {
            let id = row[0];
            if matches!(id, 0 | 255) {
                continue;
            }
            if result.attributes.iter().any(|a| a.id == id) {
                result.attributes.clear();
                return result;
            }
            let mut bytes = [0u8; 8];
            bytes[..6].copy_from_slice(&row[5..11]);
            result.attributes.push(Attribute {
                id,
                current: row[3],
                worst: row[4],
                raw: u64::from_le_bytes(bytes),
            });
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decodes_nvme_units_without_truncating_counters_or_capping_wear() {
        let mut data = [0u8; 512];
        assert!(Smart::nvme(&data).is_none());
        data[1..3].copy_from_slice(&315u16.to_le_bytes());
        data[3..6].copy_from_slice(&[98, 12, 123]);
        data[32] = 2;
        data[48 + 9] = 1;
        data[128] = 37;
        data[160] = 2;
        assert!(Smart::nvme(&data[..511]).is_none());
        let h = Smart::nvme(&data).unwrap();
        assert_eq!(h.temperature_c, Some(42));
        assert_eq!(h.used_pct, Some(123));
        assert_eq!(h.data_read_bytes, Some(1_024_000));
        assert_eq!(h.data_written_bytes, None);
        assert_eq!(h.power_on_hours, Some(37));
        assert_eq!(h.media_errors, Some(2));
    }
    #[test]
    fn prediction_and_raw_ata_data_have_independent_validity() {
        let mut data = [0u8; 512];
        data[0] = 0;
        data[2] = 9;
        data[5] = 97;
        data[6] = 92;
        data[7] = 12;
        let h = Smart::ata(true, &data);
        assert!(h.attributes.is_empty());
        assert_eq!(h.failure_predicted, Some(true));
        data[511] = data.iter().fold(0u8, |a, b| a.wrapping_sub(*b));
        let h = Smart::ata(false, &data);
        assert_eq!(h.attributes[0].raw, 12);
        assert_eq!(h.power_on_hours, None);
    }
}

//! The first EDID block carries a vendor code, a product code, optional
//! physical dimensions and a display name. Never export a serial descriptor.
#[cfg(any(windows, target_os = "linux", test))]
#[derive(Debug, Default, PartialEq)]
pub(super) struct Identity {
    pub manufacturer: String,
    pub product: String,
    pub name: Option<String>,
    pub physical_mm: Option<[u32; 2]>,
    pub preferred: Option<[u32; 2]>,
}

pub(super) fn manufacturer(code: u16) -> Option<String> {
    let ids = [(code >> 10) & 31, (code >> 5) & 31, code & 31];
    if code & 0x8000 != 0 || !ids.iter().all(|v| (1..=26).contains(v)) {
        return None;
    }
    Some(
        ids.into_iter()
            .map(|v| (b'A' + v as u8 - 1) as char)
            .collect(),
    )
}

#[cfg(any(windows, target_os = "linux", test))]
pub(super) fn parse(bytes: &[u8]) -> Option<Identity> {
    let b = bytes.get(..128)?;
    if b[..8] != [0, 255, 255, 255, 255, 255, 255, 0]
        || b[18] != 1
        || b.iter().fold(0u8, |a, v| a.wrapping_add(*v)) != 0
    {
        return None;
    }
    let mut id = Identity {
        manufacturer: manufacturer(u16::from_be_bytes([b[8], b[9]]))?,
        product: format!("{:04X}", u16::from_le_bytes([b[10], b[11]])),
        physical_mm: (b[21] > 0 && b[22] > 0)
            .then_some([u32::from(b[21]) * 10, u32::from(b[22]) * 10]),
        ..Default::default()
    };
    for (i, d) in b[54..126].as_chunks::<18>().0.iter().enumerate() {
        if d[..5] == [0, 0, 0, 0xfc, 0] {
            let name: String = d[5..]
                .iter()
                .take_while(|&&v| v != b'\n' && v != 0)
                .filter(|v| v.is_ascii_graphic() || **v == b' ')
                .map(|&v| char::from(v))
                .collect();
            let name = name.trim();
            if !name.is_empty() {
                id.name = Some(name.to_owned());
            }
        } else if i == 0 && (d[0] != 0 || d[1] != 0) {
            let wide = |lo: u8, hi: u8| u32::from(lo) + (u32::from(hi >> 4) << 8);
            let [w, h] = [wide(d[2], d[4]), wide(d[5], d[7])];
            if b[24] & 2 != 0 && w > 0 && h > 0 && d[17] & 0x80 == 0 {
                id.preferred = Some([w, h]);
            }
            let [x, y] = [wide(d[12], d[14]), wide(d[13], d[14] << 4)];
            if x > 0 && y > 0 {
                id.physical_mm = Some([x, y]);
            }
        }
    }
    Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn checksum(b: &mut [u8; 128]) {
        b[127] = b[..127].iter().fold(0u8, |a, &v| a.wrapping_sub(v));
    }
    #[test]
    fn only_trust_a_valid_base_block_and_never_a_serial_label() {
        let mut b = [0; 128];
        b[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        b[8..12].copy_from_slice(&[0x04, 0x43, 0x34, 0x12]);
        b[18] = 1;
        b[24] = 2;
        b[54..62].copy_from_slice(&[1, 1, 128, 0, 0x70, 56, 0, 0x40]);
        b[66..69].copy_from_slice(&[0x20, 0x20, 0x21]);
        b[75] = 0xff;
        b[77..82].copy_from_slice(b"12345");
        checksum(&mut b);
        let id = parse(&b).unwrap();
        assert_eq!(id.name, None);
        assert_eq!(id.manufacturer, "ABC");
        assert_eq!(id.product, "1234");
        assert_eq!(id.physical_mm, Some([544, 288]));
        assert_eq!(id.preferred, Some([1920, 1080]));
        b[93] = 0xfc;
        b[95..103].copy_from_slice(b"Panel \n!");
        checksum(&mut b);
        assert_eq!(parse(&b).unwrap().name.as_deref(), Some("Panel"));
        assert!(parse(&b[..127]).is_none());
        b[33] ^= 1;
        assert!(parse(&b).is_none());
        assert!(manufacturer(0).is_none());
        assert!(manufacturer(u16::MAX).is_none());
    }
}

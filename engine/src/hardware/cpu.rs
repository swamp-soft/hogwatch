//! CPUID describes the executing logical CPU. Never multiply a per-instance
//! cache by core count. Hybrid parts and shared caches make that misleading.
#[cfg(any(target_arch = "x86_64", test))]
use super::Cache;
#[cfg(target_arch = "x86_64")]
use super::{Cpu, clean};
use std::sync::OnceLock;

static NAME: OnceLock<String> = OnceLock::new();

/// Show `name` instead of this machine's processor. Only works before the first use.
pub fn preset_brand(name: &str) {
    let _ = NAME.set(name.into());
}

pub fn brand() -> &'static str {
    NAME.get_or_init(|| {
        #[cfg(target_arch = "x86_64")]
        if leaf(0x8000_0000, 0)[0] >= 0x8000_0004 {
            let mut bytes = [0; 48];
            for (i, chunk) in bytes.as_chunks_mut::<16>().0.iter_mut().enumerate() {
                for (reg, dst) in leaf(0x8000_0002 + i as u32, 0)
                    .iter()
                    .zip(chunk.as_chunks_mut::<4>().0.iter_mut())
                {
                    dst.copy_from_slice(&reg.to_le_bytes());
                }
            }
            if let Some(name) = clean(&String::from_utf8_lossy(&bytes)) {
                return name;
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(name) = crate::sys::text(c"machdep.cpu.brand_string") {
            return name;
        }
        std::env::consts::ARCH.to_string()
    })
}

pub fn short_brand() -> &'static str {
    let name = brand().strip_suffix(" Processor").unwrap_or(brand());
    if let Some((name, count)) = name.rsplit_once(' ')
        && count
            .strip_suffix("-Core")
            .is_some_and(|n| n.parse::<u32>().is_ok())
    {
        return name;
    }
    name.split_once(" @ ").map_or(name, |(a, _)| a)
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn leaf(function: u32, sub: u32) -> [u32; 4] {
    // SAFETY: CPUID is mandatory on x86-64. The intrinsic was unsafe on the MSRV.
    #[allow(unused_unsafe)]
    let r = unsafe { std::arch::x86_64::__cpuid_count(function, sub) };
    [r.eax, r.ebx, r.ecx, r.edx]
}

#[cfg(any(target_arch = "x86_64", test))]
fn family_model(sig: u32) -> (u32, u32) {
    let base = (sig >> 8) & 15;
    let mut model = (sig >> 4) & 15;
    if matches!(base, 6 | 15) {
        model |= (sig >> 12) & 0xf0;
    }
    (
        if base == 15 {
            base + ((sig >> 20) & 255)
        } else {
            base
        },
        model,
    )
}

#[cfg(any(target_arch = "x86_64", test))]
fn cache([a, b, c, _]: [u32; 4]) -> Option<Cache> {
    let kind = match a & 31 {
        1 => "Data",
        2 => "Instruction",
        3 => "Unified",
        _ => return None,
    };
    let level = (a >> 5) & 7;
    let line_bytes = (b & 4095) + 1;
    let partitions = ((b >> 12) & 1023) + 1;
    let ways = (b >> 22) + 1;
    let size_bytes = [ways, partitions, line_bytes]
        .into_iter()
        .try_fold(u64::from(c) + 1, |v, n| v.checked_mul(n.into()))?;
    (level > 0 && size_bytes <= 1 << 40).then_some(Cache {
        level,
        kind,
        size_bytes,
        ways,
        line_bytes,
    })
}

#[cfg(target_arch = "x86_64")]
pub(super) fn identify(out: &mut Cpu) {
    let [max, ebx, ecx, edx] = leaf(0, 0);
    let bytes = [ebx, edx, ecx].map(u32::to_le_bytes);
    out.vendor_id = clean(&String::from_utf8_lossy(bytes.as_flattened()));
    if max < 1 {
        return;
    }
    let sig = leaf(1, 0)[0];
    let (family, model) = family_model(sig);
    out.family = Some(family);
    out.model = Some(model);
    out.stepping = Some(sig & 15);
    out.signature = Some(format!("{sig:08X}"));
    let amd = matches!(
        out.vendor_id.as_deref(),
        Some("AuthenticAMD" | "HygonGenuine")
    );
    let ext = leaf(0x8000_0000, 0)[0];
    let func = if amd && ext >= 0x8000_001d && leaf(0x8000_0001, 0)[2] & (1 << 22) != 0 {
        Some(0x8000_001d)
    } else if !amd && max >= 4 {
        Some(4)
    } else {
        None
    };
    if let Some(func) = func {
        for sub in 0..32 {
            let data = leaf(func, sub);
            if data[0] & 31 == 0 {
                break;
            }
            out.caches.extend(cache(data));
        }
    }
    if max >= 0x16 {
        let [base, max, ..] = leaf(0x16, 0);
        out.base_mhz = mhz(base & 0xffff);
        out.max_mhz = mhz(max & 0xffff);
    }
    // Report OS-usable vector instructions (including XSAVE state checks).
    macro_rules! feature {
        ($($name:tt),+) => { $(if std::is_x86_feature_detected!($name) { out.features.push($name); })+ };
    }
    feature!(
        "sse",
        "sse2",
        "sse3",
        "ssse3",
        "sse4.1",
        "sse4.2",
        "aes",
        "avx",
        "avx2",
        "avx512f",
        "f16c",
        "fma",
        "bmi1",
        "bmi2",
        "sha",
        "popcnt",
        "lzcnt",
        "rdrand",
        "rdseed",
        "pclmulqdq"
    );
}

#[cfg(any(target_arch = "x86_64", target_os = "linux", windows))]
pub(super) fn mhz(n: u32) -> Option<u32> {
    (1..=20_000).contains(&n).then_some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_model_bits_are_used_only_for_the_correct_families() {
        assert_eq!(family_model(0x00a2_0f12), (25, 33));
        assert_eq!(family_model(0x0009_06ea), (6, 158));
        assert_eq!(family_model(0x00fb_0530), (5, 3));
    }

    #[test]
    fn cache_geometry_is_per_instance_and_rejects_invalid_leaves() {
        let data = cache([33, (7 << 22) | 63, 63, 0]).unwrap();
        assert_eq!(
            (data.kind, data.level, data.size_bytes),
            ("Data", 1, 32 * 1024)
        );
        assert!(cache([0; 4]).is_none());
        assert!(cache([33, u32::MAX, u32::MAX, 0]).is_none());
    }
}

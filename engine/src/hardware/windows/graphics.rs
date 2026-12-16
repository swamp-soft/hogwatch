use super::{IWbemServices, date, text, visit};
use crate::hardware::{Graphics, clean, vendor};
use crate::sys::gpu;
use ::windows::Wdk::Graphics::Direct3D::*;
use ::windows::Win32::Foundation::LUID;
use ::windows::core::w;

pub(super) fn collect(out: &mut Vec<Graphics>, cim: Option<&IWbemServices>) {
    for d in gpu::adapters() {
        let mut card = Graphics {
            name: clean(&gpu::description(&d)).unwrap_or_else(|| "Display adapter".into()),
            vendor: vendor(d.VendorId),
            pci_id: Some(format!("{:04X}:{:04X}", d.VendorId, d.DeviceId)),
            subsystem_id: Some(format!("{:08X}", d.SubSysId)),
            revision: Some(d.Revision),
            dedicated_bytes: Some(d.DedicatedVideoMemory as u64),
            shared_limit_bytes: Some(d.SharedSystemMemory as u64),
            ..Default::default()
        };
        location(&mut card, d.AdapterLuid);
        out.push(card);
    }
    let mut amd = out.iter_mut().filter(|c| c.vendor == Some("AMD"));
    if let Some(card) = amd.next()
        && amd.next().is_none()
    {
        crate::sensors::windows::adl::inventory(card);
    }
    let Some(cim) = cim else { return };
    visit(
        cim,
        "SELECT PNPDeviceID,DriverVersion,DriverDate FROM Win32_VideoController",
        32,
        |row| {
            let Some((id, sub)) = text(row, w!("PNPDeviceID")).and_then(|s| pci_key(&s)) else {
                return;
            };
            let mut matches = out.iter_mut().filter(|card| {
                card.pci_id.as_ref() == Some(&id) && card.subsystem_id.as_ref() == Some(&sub)
            });
            if let Some(card) = matches.next()
                && matches.next().is_none()
            {
                card.driver = text(row, w!("DriverVersion"));
                card.driver_date = date(text(row, w!("DriverDate")));
            }
        },
    );
}

fn pci_key(instance: &str) -> Option<(String, String)> {
    let upper = instance.to_ascii_uppercase();
    let parts = upper.strip_prefix("PCI\\")?.split('\\').next()?;
    let value = |s: &str, n: usize| {
        parts
            .split('&')
            .find_map(|part| part.strip_prefix(s))
            .filter(|p| p.len() == n && p.bytes().all(|c| c.is_ascii_hexdigit()))
    };
    Some((
        format!("{}:{}", value("VEN_", 4)?, value("DEV_", 4)?),
        value("SUBSYS_", 8)?.into(),
    ))
}

fn location(card: &mut Graphics, luid: LUID) {
    let mut adapter = D3DKMT_OPENADAPTERFROMLUID {
        AdapterLuid: luid,
        hAdapter: 0,
    };
    // SAFETY: the LUID is from the enumerated hardware adapter. Both query
    // buffers have their exact SDK type and live until the synchronous call
    // completes. No early return between a successful open and close.
    let mut address = D3DKMT_ADAPTERADDRESS::default();
    let mut data = D3DKMT_ADAPTER_PERFDATA::default();
    // SAFETY: no handle escapes this block. See buffer invariants above.
    let (got_addr, got_perf) = unsafe {
        if D3DKMTOpenAdapterFromLuid(&mut adapter).is_err() {
            return;
        }
        let addr = D3DKMTQueryAdapterInfo(&mut D3DKMT_QUERYADAPTERINFO {
            hAdapter: adapter.hAdapter,
            Type: KMTQAITYPE_ADAPTERADDRESS,
            pPrivateDriverData: std::ptr::from_mut(&mut address).cast(),
            PrivateDriverDataSize: size_of_val(&address) as u32,
        });
        let perf = D3DKMTQueryAdapterInfo(&mut D3DKMT_QUERYADAPTERINFO {
            hAdapter: adapter.hAdapter,
            Type: KMTQAITYPE_ADAPTERPERFDATA,
            pPrivateDriverData: std::ptr::from_mut(&mut data).cast(),
            PrivateDriverDataSize: size_of_val(&data) as u32,
        });
        let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
            hAdapter: adapter.hAdapter,
        });
        (addr.is_ok(), perf.is_ok())
    };
    if got_addr
        && address.BusNumber < 256
        && address.DeviceNumber < 32
        && address.FunctionNumber < 8
    {
        card.pci_address = Some(format!(
            "{:02x}:{:02x}.{}",
            address.BusNumber, address.DeviceNumber, address.FunctionNumber
        ));
    }
    if got_perf && (1_000_000..=40_000_000_000).contains(&data.MemoryFrequency) {
        card.memory_clock_mhz = Some((data.MemoryFrequency / 1_000_000) as u32);
    }
}

#[test]
fn match_uses_only_numeric_pci_fields() {
    let key = pci_key(r"PCI\VEN_1002&DEV_ABCD&SUBSYS_12345678&REV_01\private");
    assert_eq!(key, Some(("1002:ABCD".into(), "12345678".into())));
    assert!(pci_key(r"PCI\VEN_1002&DEV_ABCD\private").is_none());
}

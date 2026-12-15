//! Standard-user Windows sensors. The DXGI adapter LUID selects the display driver.
//! Query only typed sensor properties on local WMI services.
use super::{Batch, Group, Reading};
mod adl;
mod host;
mod nvme;
use std::time::{Duration, Instant};
use windows::Wdk::Graphics::Direct3D::*;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
};
use windows::Win32::System::{
    Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    },
    Variant::{VARIANT, VT_NULL},
    Wmi::{
        IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY,
        WBEM_FLAG_RETURN_IMMEDIATELY, WbemLocator,
    },
};
use windows::core::{BSTR, PCWSTR, w};

#[derive(Default)]
pub(super) struct Provider {
    amd: Option<adl::Adl>,
    nvidia: Option<super::nvml::Nvml>,
    wmi: Option<Wmi>,
    drives: Vec<u8>,
    last_scan: Option<Instant>,
}

impl Provider {
    pub(super) fn collect(&mut self, batch: &mut Batch) {
        let (has_amd, has_nvidia) = gpu(batch);
        if self
            .last_scan
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(30))
        {
            if has_amd && self.amd.is_none() {
                self.amd = adl::Adl::open();
            }
            if has_nvidia && self.nvidia.is_none() {
                self.nvidia = super::nvml::Nvml::open();
            }
            self.wmi = Wmi::connect();
            self.drives = nvme::discover();
            self.last_scan = Some(Instant::now());
        }
        if let Some(amd) = &self.amd {
            amd.collect(batch);
        }
        if let Some(nvidia) = &self.nvidia {
            nvidia.collect(batch);
        }
        nvme::collect(&self.drives, batch);
        batch.helper = host::collect(batch);
        if let Some(wmi) = &self.wmi {
            wmi.collect(batch);
        }
    }
}

fn gpu(batch: &mut Batch) -> (bool, bool) {
    let (mut has_amd, mut has_nvidia) = (false, false);
    // SAFETY: DXGI returns owned interfaces. No application pointer is retained.
    let Ok(factory): windows::core::Result<IDXGIFactory1> = (unsafe { CreateDXGIFactory1() })
    else {
        return (false, false);
    };
    for index in 0..32 {
        // SAFETY: factory remains live and enumeration stops on failure.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
            break;
        };
        // SAFETY: valid DXGI adapter.
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        has_amd |= desc.VendorId == 0x1002;
        has_nvidia |= desc.VendorId == 0x10de;
        let luid = desc.AdapterLuid;
        let mut handle = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: luid,
            hAdapter: 0,
        };
        // SAFETY: the LUID came from this live adapter. Close once after both queries.
        if unsafe { D3DKMTOpenAdapterFromLuid(&mut handle) }.is_err() {
            continue;
        }
        let mut data = D3DKMT_ADAPTER_PERFDATA::default();
        let mut caps = D3DKMT_ADAPTER_PERFDATACAPS::default();
        // SAFETY: the driver receives the corresponding SDK type and its exact size.
        // Both buffers stay live for the synchronous calls, even on failure.
        let (read, limits) = unsafe {
            let a = D3DKMTQueryAdapterInfo(&mut D3DKMT_QUERYADAPTERINFO {
                hAdapter: handle.hAdapter,
                Type: KMTQAITYPE_ADAPTERPERFDATA,
                pPrivateDriverData: std::ptr::from_mut(&mut data).cast(),
                PrivateDriverDataSize: size_of_val(&data) as u32,
            });
            let b = D3DKMTQueryAdapterInfo(&mut D3DKMT_QUERYADAPTERINFO {
                hAdapter: handle.hAdapter,
                Type: KMTQAITYPE_ADAPTERPERFDATA_CAPS,
                pPrivateDriverData: std::ptr::from_mut(&mut caps).cast(),
                PrivateDriverDataSize: size_of_val(&caps) as u32,
            });
            let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
                hAdapter: handle.hAdapter,
            });
            (a.is_ok(), b.is_ok())
        };
        if !read {
            continue;
        }
        let id = format!("{:08x}{:08x}", luid.HighPart, luid.LowPart);
        let end = desc
            .Description
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]);
        if data.Temperature > 0 {
            let mut r = Reading::new(
                "WDDM",
                format!("{id}/temp"),
                name.clone(),
                Group::Gpu,
                data.Temperature as f32 / 10.,
            );
            if limits {
                r.high = gpu_limit(caps.TemperatureWarning);
                r.critical = gpu_limit(caps.TemperatureMax);
            }
            batch.add(r);
        }
        // Some drivers zero-fill unsupported fields. A reported capability makes
        // zero a valid fan-stop observation. Never turn a missing field into zero.
        if data.FanRPM > 0
            || (limits && (1..=200_000).contains(&caps.MaxFanRPM) && data.Temperature > 0)
        {
            batch.add(Reading::new(
                "WDDM",
                format!("{id}/fan"),
                format!("{name} fan"),
                Group::Fan,
                data.FanRPM as f32,
            ));
        }
    }
    (has_amd, has_nvidia)
}

// The ABI specifies tenths of a degree. Some drivers return e.g. 110
// for TemperatureMax. Omit implausible limits instead of guessing units.
fn gpu_limit(raw: u32) -> Option<f32> {
    (300..=2000).contains(&raw).then_some(raw as f32 / 10.)
}

#[test]
fn rejects_ambiguous_driver_limits() {
    assert_eq!(gpu_limit(110), None);
    assert_eq!(gpu_limit(1100), Some(110.));
    assert_eq!(gpu_limit(u32::MAX), None);
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: after the interfaces drop, balance the successful init on the same worker.
        unsafe { CoUninitialize() };
    }
}

struct Wmi {
    services: Vec<(&'static str, IWbemServices)>,
    _apartment: Apartment,
}

impl Wmi {
    fn connect() -> Option<Self> {
        // SAFETY: only called on the dedicated worker. Apartment balances S_OK and S_FALSE.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .ok()?;
        let apartment = Apartment;
        // SAFETY: registered WMI locator, no aggregation, correct requested interface.
        let locator: IWbemLocator =
            unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER) }.ok()?;
        let mut services = Vec::new();
        let empty = BSTR::new();
        for (source, namespace) in [
            ("LibreHardwareMonitor", r"ROOT\LibreHardwareMonitor"),
            ("OpenHardwareMonitor", r"ROOT\OpenHardwareMonitor"),
            ("IPMI", r"ROOT\Hardware"),
            ("ACPI", r"ROOT\WMI"),
        ] {
            // SAFETY: fixed local namespaces, current identity, no remote connection.
            if let Ok(service) = unsafe {
                locator.ConnectServer(&namespace.into(), &empty, &empty, &empty, 0, &empty, None)
            } {
                services.push((source, service));
            }
        }
        Some(Self {
            services,
            _apartment: apartment,
        })
    }

    fn collect(&self, batch: &mut Batch) {
        for &(source, ref service) in &self.services {
            let sql = if source == "ACPI" {
                "SELECT InstanceName, CurrentTemperature, CriticalTripPoint FROM MSAcpi_ThermalZoneTemperature WHERE Active = TRUE"
            } else if source == "IPMI" {
                "SELECT DeviceID, Name, BaseUnits, UnitModifier, CurrentReading FROM NumericSensor WHERE RateUnits = 0 AND (BaseUnits = 2 OR BaseUnits = 3 OR BaseUnits = 4 OR BaseUnits = 7 OR BaseUnits = 19)"
            } else {
                "SELECT Name, Identifier, SensorType, Value FROM Sensor WHERE SensorType = 'Temperature' OR SensorType = 'Fan' OR SensorType = 'Power'"
            };
            // SAFETY: live apartment and service with fixed WQL and valid BSTRs.
            let Ok(rows) = (unsafe {
                service.ExecQuery(
                    &"WQL".into(),
                    &sql.into(),
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    None,
                )
            }) else {
                continue;
            };
            let start = Instant::now();
            for _ in 0..super::LIMIT {
                if start.elapsed() > Duration::from_secs(2) {
                    break;
                }
                let mut row = [None];
                let mut count = 0;
                // SAFETY: Next derives its capacity from the single-element output slice.
                let result = unsafe { rows.Next(200, &mut row, &mut count) };
                if result.is_err() || count != 1 {
                    break;
                }
                if let Some(obj) = row[0].as_ref()
                    && let Some(r) = decode(source, obj)
                {
                    // The host and LibreHardwareMonitor WMI report the same identifiers.
                    if source == "LibreHardwareMonitor" && host::already_read(batch, &r) {
                        continue;
                    }
                    batch.add(r);
                }
            }
        }
    }
}

fn property(obj: &IWbemClassObject, key: PCWSTR) -> Option<VARIANT> {
    let mut v = VARIANT::default();
    // SAFETY: all callers pass static NUL-terminated property names, VARIANT owns its result.
    unsafe { obj.Get(key, 0, &mut v, None, None) }.ok()?;
    (!v.is_empty() && v.vt() != VT_NULL).then_some(v)
}

fn decode(source: &'static str, obj: &IWbemClassObject) -> Option<Reading> {
    let text = |key| Some(BSTR::try_from(&property(obj, key)?).ok()?.to_string());
    let number = |key| Some(f64::try_from(&property(obj, key)?).ok()? as f32);
    if source == "ACPI" {
        let name = text(w!("InstanceName"))?;
        let mut r = Reading::new(
            source,
            name.clone(),
            name,
            Group::Other,
            number(w!("CurrentTemperature"))? / 10. - 273.15,
        );
        r.critical = number(w!("CriticalTripPoint")).map(|v| v / 10. - 273.15);
        return Some(r);
    }
    if source == "IPMI" {
        let name = text(w!("Name"))?;
        let (group, value) = numeric_sensor(
            &name,
            number(w!("BaseUnits"))? as u32,
            number(w!("UnitModifier"))? as i32,
            number(w!("CurrentReading"))?,
        )?;
        return Some(Reading::new(
            source,
            text(w!("DeviceID"))?,
            name,
            group,
            value,
        ));
    }
    let id = text(w!("Identifier"))?;
    let group = classify(&id, &text(w!("SensorType"))?)?;
    Some(Reading::new(
        source,
        id,
        text(w!("Name"))?,
        group,
        number(w!("Value"))?,
    ))
}

// Microsoft NumericSensor (IPMI) uses a decimal exponent and explicit units.
// Only classify CPU and board probes when their firmware names identify them.
fn numeric_sensor(name: &str, units: u32, exponent: i32, raw: f32) -> Option<(Group, f32)> {
    if !(-9..=9).contains(&exponent) {
        return None;
    }
    let v = raw * 10f32.powi(exponent);
    let name = name.to_ascii_lowercase();
    let celsius = match units {
        2 => v,
        3 => (v - 32.) / 1.8,
        4 => v - 273.15,
        7 => {
            let group = if name.starts_with("cpu") || name.starts_with("processor") {
                Group::CpuPower
            } else if name.starts_with("gpu") {
                Group::GpuPower
            } else if name.starts_with("psu") || name.starts_with("power supply") {
                Group::Psu
            } else {
                Group::Power
            };
            return Some((group, v));
        }
        19 => return Some((Group::Fan, v)),
        _ => return None,
    };
    let group = if name.starts_with("cpu") || name.starts_with("processor") {
        Group::Cpu
    } else if name.starts_with("gpu") {
        Group::Gpu
    } else if [
        "system board",
        "baseboard",
        "motherboard",
        "mainboard",
        "mb temp",
        "chipset",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
    {
        Group::Board
    } else {
        Group::Other
    };
    Some((group, celsius))
}

#[test]
fn ipmi_handles_scale_and_rpm_without_guessing_at_generic_ambient_probes() {
    assert_eq!(
        numeric_sensor("CPU 0", 2, -1, 525.),
        Some((Group::Cpu, 52.5))
    );
    assert_eq!(
        numeric_sensor("System Board", 3, 0, 86.),
        Some((Group::Board, 30.))
    );
    assert_eq!(
        numeric_sensor("Ambient", 2, 0, 26.),
        Some((Group::Other, 26.))
    );
    assert_eq!(
        numeric_sensor("Pump", 19, 1, 130.),
        Some((Group::Fan, 1300.))
    );
    assert_eq!(numeric_sensor("Voltage", 5, 0, 12.), None);
    assert_eq!(
        numeric_sensor("PSU1", 7, -1, 3105.),
        Some((Group::Psu, 310.5))
    );
    assert_eq!(
        numeric_sensor("System", 7, 0, 177.),
        Some((Group::Power, 177.))
    );
}

fn classify(id: &str, kind: &str) -> Option<Group> {
    if kind == "Fan" {
        return Some(Group::Fan);
    }
    let id = id.to_ascii_lowercase();
    let device = id.trim_start_matches('/').split('/').next()?;
    if kind == "Power" {
        return Some(if device.contains("cpu") {
            Group::CpuPower
        } else if device.contains("gpu") {
            Group::GpuPower
        } else if device.contains("psu") {
            Group::Psu
        } else {
            Group::Power
        });
    }
    if kind != "Temperature" {
        return None;
    }
    Some(if device.contains("cpu") {
        Group::Cpu
    } else if device.contains("gpu") {
        Group::Gpu
    } else if matches!(device, "hdd" | "ssd" | "nvme" | "storage") {
        Group::Drive
    } else if matches!(
        device,
        "lpc" | "motherboard" | "mainboard" | "superio" | "embeddedcontroller" | "ec"
    ) {
        Group::Board
    } else {
        Group::Other
    })
}

#[test]
fn sensor_type_and_device_determine_group() {
    assert_eq!(
        classify("/amdcpu/0/temperature/2", "Temperature"),
        Some(Group::Cpu)
    );
    assert_eq!(
        classify("/lpc/nct/0/temperature/0", "Temperature"),
        Some(Group::Board)
    );
    assert_eq!(classify("/gpu-amd/1/fan/0", "Fan"), Some(Group::Fan));
    assert_eq!(classify("/gpu-amd/1/control/0", "Control"), None);
    assert_eq!(
        classify("/gpu-nvidia/0/power/0", "Power"),
        Some(Group::GpuPower)
    );
    assert_eq!(
        classify("/amdcpu/0/power/0", "Power"),
        Some(Group::CpuPower)
    );
    assert_eq!(classify("/psu/0/power/0", "Power"), Some(Group::Psu));
}

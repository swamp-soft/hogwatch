//! Read active Windows display paths. A desktop source (GDI name) can feed
//! multiple physical targets in mirror mode. Keep the target records separate.
use super::{Area, Display, Inventory, edid};
use ::windows::Win32::Devices::Display::*;
use ::windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LPARAM, LUID, RECT};
use ::windows::Win32::Graphics::Gdi::*;
use ::windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY, RegGetValueW};
use ::windows::Win32::UI::HiDpi::*;
use ::windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use ::windows::core::{BOOL, PCWSTR, w};

fn from_wide(wide: &[u16]) -> String {
    let end = wide.iter().position(|v| *v == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

fn area(r: RECT) -> Option<Area> {
    let a = Area {
        x: r.left,
        y: r.top,
        width: r.right.checked_sub(r.left)?.try_into().ok()?,
        height: r.bottom.checked_sub(r.top)?.try_into().ok()?,
    };
    a.valid().then_some(a)
}

struct DpiScope(DPI_AWARENESS_CONTEXT);

impl Drop for DpiScope {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: this is the previous context on this same thread.
            unsafe {
                SetThreadDpiAwarenessContext(self.0);
            }
        }
    }
}

struct Source {
    name: String,
    display: Display,
}

fn sources() -> Vec<Source> {
    unsafe extern "system" fn visit(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: EnumDisplayMonitors invokes this callback synchronously with
        // the exclusive vector pointer provided below, without retaining it.
        let results = unsafe { &mut *(data.0 as *mut Vec<Source>) };
        if results.len() >= 128 {
            return BOOL(0);
        }
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: h is the enumerated monitor and the leading MONITORINFO
        // includes the exact size of the writable MONITORINFOEXW buffer.
        if !unsafe { GetMonitorInfoW(h, (&raw mut info).cast()) }.as_bool() {
            return BOOL(1);
        }
        let Some(bounds) = area(info.monitorInfo.rcMonitor) else {
            return BOOL(1);
        };
        let name = from_wide(&info.szDevice);
        let number = name
            .strip_prefix(r"\\.\DISPLAY")
            .and_then(|s| s.parse().ok())
            .unwrap_or_default();
        let (mut x, mut y) = (0, 0);
        // SAFETY: the monitor is valid for this callback. Both outputs are writable.
        let dpi = unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
        let scale_percent = (dpi.is_ok() && (48..=768).contains(&x)).then(|| (x * 100 + 48) / 96);
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        info.szDevice[31] = 0;
        // SAFETY: GDI device name is terminated and mode has the requested size.
        let mode_ok = unsafe {
            EnumDisplaySettingsW(
                PCWSTR(info.szDevice.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut mode,
            )
        }
        .as_bool();
        let refresh_hz =
            (mode_ok && mode.dmDisplayFrequency > 1).then(|| f64::from(mode.dmDisplayFrequency));
        let mut available_hz = Vec::new();
        if mode_ok {
            let desktop = (mode.dmPelsWidth, mode.dmPelsHeight);
            for idx in 0..2048 {
                let mut candidate = DEVMODEW {
                    dmSize: size_of::<DEVMODEW>() as u16,
                    ..Default::default()
                };
                // SAFETY: GDI receives a terminated source name, an enumerated
                // index and a correctly sized DEVMODEW with no private tail.
                if !unsafe {
                    EnumDisplaySettingsW(
                        PCWSTR(info.szDevice.as_ptr()),
                        ENUM_DISPLAY_SETTINGS_MODE(idx),
                        &mut candidate,
                    )
                }
                .as_bool()
                {
                    break;
                }
                if (candidate.dmPelsWidth, candidate.dmPelsHeight) == desktop
                    && candidate.dmDisplayFrequency > 1
                {
                    available_hz.push(f64::from(candidate.dmDisplayFrequency));
                }
            }
        }
        results.push(Source {
            name,
            display: Display {
                active: true,
                number,
                primary: Some(info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0),
                bounds: Some(bounds),
                work_area: area(info.monitorInfo.rcWork).filter(|r| bounds.contains(*r)),
                scale_percent,
                refresh_hz,
                available_hz,
                ..Default::default()
            },
        });
        BOOL(1)
    }
    let mut results = Vec::new();
    let data = LPARAM((&raw mut results) as isize);
    // SAFETY: the callback signature matches MONITORENUMPROC. The local vector
    // remains live and exclusively available throughout synchronous enumeration.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(visit), data) };
    results
}

fn paths() -> Option<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
    // A hotplug between the count and the query can invalidate the sizes.
    for _ in 0..3 {
        let (mut n, mut m) = (0, 0);
        let flags = QDC_ONLY_ACTIVE_PATHS;
        // SAFETY: both count pointers reference separate writable u32 values.
        if unsafe { GetDisplayConfigBufferSizes(flags, &mut n, &mut m) } != ERROR_SUCCESS
            || !(1..=128).contains(&n)
            || !(1..=1024).contains(&m)
        {
            return None;
        }
        let mut p = vec![DISPLAYCONFIG_PATH_INFO::default(); n as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); m as usize];
        // SAFETY: initialized arrays match the two in/out counts. A topology
        // pointer must be null for QDC_ONLY_ACTIVE_PATHS.
        match unsafe {
            QueryDisplayConfig(
                flags,
                &mut n,
                p.as_mut_ptr(),
                &mut m,
                modes.as_mut_ptr(),
                None,
            )
        } {
            ERROR_INSUFFICIENT_BUFFER => continue,
            ERROR_SUCCESS if n as usize <= p.len() && m as usize <= modes.len() => {
                p.truncate(n as usize);
                modes.truncate(m as usize);
                return Some((p, modes));
            }
            _ => return None,
        }
    }
    None
}

// Each packet is repr(C) with DISPLAYCONFIG_DEVICE_INFO_HEADER at offset 0.
// Keep the sizes and request codes together, including the SDK extension below.
macro_rules! query {
    ($packet:ty,$kind:expr,$endpoint:expr) => {{
        const _: () = assert!(std::mem::offset_of!($packet, header) == 0);
        let mut packet = <$packet>::default();
        packet.header = header(
            $kind,
            size_of::<$packet>(),
            $endpoint.adapterId,
            $endpoint.id,
        );
        // SAFETY: this request code selects the corresponding typed packet,
        // initialized above. The pointer spans the entire synchronous output.
        (unsafe { DisplayConfigGetDeviceInfo((&raw mut packet).cast()) } == 0).then_some(packet)
    }};
}

fn header(
    kind: DISPLAYCONFIG_DEVICE_INFO_TYPE,
    size: usize,
    adapter: LUID,
    id: u32,
) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: kind,
        size: size as u32,
        adapterId: adapter,
        id,
    }
}

// Windows SDK wingdi.h, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2. The bindings
// currently expose only v1, which cannot distinguish HDR from wide-gamut SDR.
#[repr(C)]
#[derive(Default)]
struct ColorInfo2 {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    flags: u32,
    encoding: DISPLAYCONFIG_COLOR_ENCODING,
    bits: u32,
    active_mode: u32,
}
const _: () = assert!(size_of::<ColorInfo2>() == 36);

fn color(d: &mut Display, t: &DISPLAYCONFIG_PATH_TARGET_INFO) {
    let (encoding, bits) =
        if let Some(c) = query!(ColorInfo2, DISPLAYCONFIG_DEVICE_INFO_TYPE(15), t) {
            d.hdr_supported = Some(c.flags & (1 << 4) != 0);
            d.color_mode = match c.active_mode {
                0 => Some("SDR"),
                1 => Some("Wide color"),
                2 => Some("HDR"),
                _ => None,
            }
            .map(str::to_owned);
            (c.encoding, c.bits)
        } else if let Some(c) = query!(
            DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO,
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            t
        ) {
            // SAFETY: value is the 32-bit view of the returned feature flags.
            let active = unsafe { c.Anonymous.value } & 2 != 0;
            d.color_mode = Some(if active { "Advanced color" } else { "SDR" }.into());
            (c.colorEncoding, c.bitsPerColorChannel)
        } else {
            return;
        };
    d.bits_per_channel = (1..=32).contains(&bits).then_some(bits);
    d.color_encoding = match encoding {
        DISPLAYCONFIG_COLOR_ENCODING_RGB => Some("RGB"),
        DISPLAYCONFIG_COLOR_ENCODING_YCBCR444 => Some("YCbCr 4:4:4"),
        DISPLAYCONFIG_COLOR_ENCODING_YCBCR422 => Some("YCbCr 4:2:2"),
        DISPLAYCONFIG_COLOR_ENCODING_YCBCR420 => Some("YCbCr 4:2:0"),
        DISPLAYCONFIG_COLOR_ENCODING_INTENSITY => Some("Intensity"),
        _ => None,
    }
    .map(str::to_owned);
}

fn connector(t: DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY) -> Option<String> {
    Some(
        match t {
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI => "HDMI",
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL => "DisplayPort",
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED => "eDP",
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_USB_TUNNEL => "DisplayPort over USB",
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HD15 => "VGA",
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DVI => "DVI",
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS => "LVDS",
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST => "Miracast",
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL => "Internal",
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL => "Virtual",
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED => "Indirect wired",
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_SDI => "SDI",
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_COMPONENT_VIDEO => "Component",
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_COMPOSITE_VIDEO => "Composite",
            _ => return None,
        }
        .into(),
    )
}

fn identity(path: &[u16]) -> Option<edid::Identity> {
    let path = from_wide(path);
    let mut parts = path.split('#');
    if !parts.next()?.eq_ignore_ascii_case(r"\\?\DISPLAY") {
        return None;
    }
    let (model, instance) = (parts.next()?, parts.next()?);
    if model.len() != 7
        || instance.is_empty()
        || ![model, instance].iter().all(|s| {
            s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'&' | b'_' | b'-'))
        })
    {
        return None;
    }
    let key =
        format!(r"SYSTEM\CurrentControlSet\Enum\DISPLAY\{model}\{instance}\Device Parameters");
    let key: Vec<u16> = key.encode_utf16().chain([0]).collect();
    let mut data = [0u8; 4096];
    let mut size = data.len() as u32;
    // SAFETY: the key and constant value name are NUL-terminated. The byte
    // count matches the writable buffer. Only the display's binary EDID is read.
    if unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            w!("EDID"),
            RRF_RT_REG_BINARY,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut size),
        )
    } != ERROR_SUCCESS
    {
        return None;
    }
    edid::parse(data.get(..size as usize)?)
}

fn target(d: &mut Display, t: &DISPLAYCONFIG_PATH_TARGET_INFO, modes: &[DISPLAYCONFIG_MODE_INFO]) {
    d.connection = connector(t.outputTechnology);
    d.rotation_degrees = match t.rotation {
        DISPLAYCONFIG_ROTATION_IDENTITY => Some(0),
        DISPLAYCONFIG_ROTATION_ROTATE90 => Some(90),
        DISPLAYCONFIG_ROTATION_ROTATE180 => Some(180),
        DISPLAYCONFIG_ROTATION_ROTATE270 => Some(270),
        _ => None,
    };
    if let Some(name) = query!(
        DISPLAYCONFIG_TARGET_DEVICE_NAME,
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        t
    ) {
        d.name = from_wide(&name.monitorFriendlyDeviceName);
        if let Some(id) = identity(&name.monitorDevicePath) {
            d.identify(id);
        // SAFETY: the flags union also exposes all bits as a single u32.
        } else if unsafe { name.flags.Anonymous.value } & 4 != 0 {
            d.manufacturer_id = edid::manufacturer(name.edidManufactureId.swap_bytes());
            d.product_code = Some(format!("{:04X}", name.edidProductCodeId));
        }
    }
    if let Some(p) = query!(
        DISPLAYCONFIG_TARGET_PREFERRED_MODE,
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE,
        t
    ) && p.width > 0
        && p.height > 0
    {
        d.preferred = Some([p.width, p.height]);
    }
    // SAFETY: QDC_ONLY_ACTIVE_PATHS without virtual mode awareness returns a
    // single modeInfoIdx. Invalid indexes are handled by the slice lookup.
    let idx = unsafe { t.Anonymous.modeInfoIdx };
    if let Some(mode) = modes.get(idx as usize)
        && mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET
        && mode.id == t.id
        && mode.adapterId == t.adapterId
    {
        // SAFETY: the discriminant and target identity match the requested mode.
        let signal = unsafe { mode.Anonymous.targetMode.targetVideoSignalInfo };
        let size = signal.activeSize;
        if size.cx > 0 && size.cy > 0 {
            d.signal = Some([size.cx, size.cy]);
        }
    }
    if t.refreshRate.Numerator > 0 && t.refreshRate.Denominator > 0 {
        d.refresh_hz =
            Some(f64::from(t.refreshRate.Numerator) / f64::from(t.refreshRate.Denominator));
    }
    color(d, t);
}

pub(super) fn probe() -> Inventory {
    // SAFETY: use a thread-local context for physical GDI coordinates. Restore
    // it on this thread before returning to eframe or the invoking CLI.
    let _dpi = DpiScope(unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
    });
    let sources = sources();
    let current = paths();
    let mut result = Inventory {
        backend: "Windows DisplayConfig".into(),
        ..Default::default()
    };
    let mut next = sources.iter().map(|s| s.display.number).max().unwrap_or(0);
    for s in sources {
        let mut matches = 0;
        if let Some((paths, modes)) = &current {
            for path in paths {
                let src = &path.sourceInfo;
                if let Some(name) = query!(
                    DISPLAYCONFIG_SOURCE_DEVICE_NAME,
                    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    src
                ) && from_wide(&name.viewGdiDeviceName).eq_ignore_ascii_case(&s.name)
                {
                    let mut d = s.display.clone();
                    if matches > 0 {
                        d.number = 0;
                    }
                    target(&mut d, &path.targetInfo, modes);
                    result.displays.push(d);
                    matches += 1;
                }
            }
        }
        if matches == 0 {
            result.note = Some(
                "Display path details unavailable. Windows supplied desktop geometry only.".into(),
            );
            result.displays.push(s.display);
        }
    }
    for d in &mut result.displays {
        if d.number == 0 {
            next = next.saturating_add(1);
            d.number = next;
        }
    }
    if result.displays.is_empty() {
        result.note = Some("Windows exposes no active monitors in this session.".into());
    }
    result
}

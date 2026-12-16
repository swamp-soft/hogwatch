//! XRandR describes the active X11 desktop. On Wayland and headless hosts
//! read only public DRM connector data. A list of modes is not a current mode.
use super::{Area, Display, Inventory, edid};
use std::io::Read;
use std::path::Path;
use x11rb::connection::Connection;
use x11rb::protocol::{
    randr::{self, ConnectionExt as _},
    xproto::{AtomEnum, ConnectionExt as _},
};

fn connector(name: &str) -> Option<String> {
    Some(
        match name.split('-').next()? {
            "HDMI" | "HDMI1" | "HDMI2" => "HDMI",
            "DP" | "DP1" | "DP2" => "DisplayPort",
            "eDP" | "eDP1" => "eDP",
            "DVI" | "DVII" | "DVID" => "DVI",
            "VGA" => "VGA",
            "Virtual" | "Virtual1" => "Virtual",
            "LVDS" => "LVDS",
            "DSI" => "DSI",
            _ => return None,
        }
        .into(),
    )
}

fn rate(m: &randr::ModeInfo) -> Option<f64> {
    if m.dot_clock == 0 || m.htotal == 0 || m.vtotal == 0 {
        return None;
    }
    let mut hz = f64::from(m.dot_clock) / f64::from(m.htotal) / f64::from(m.vtotal);
    let flags = u32::from(m.mode_flags);
    if flags & u32::from(randr::ModeFlag::INTERLACE) != 0 {
        hz *= 2.;
    }
    if flags & u32::from(randr::ModeFlag::DOUBLE_SCAN) != 0 {
        hz /= 2.;
    }
    Some((hz * 1000.).round() / 1000.)
}

fn work_area(c: &impl Connection, root: u32) -> Option<Area> {
    let read = |name: &[u8], start: u32, len: u32| {
        let atom = c.intern_atom(true, name).ok()?.reply().ok()?.atom;
        if atom == 0 {
            return None;
        }
        let data = c
            .get_property(false, root, atom, AtomEnum::CARDINAL, start, len)
            .ok()?
            .reply()
            .ok()?;
        let values = data.value32()?.collect::<Vec<_>>();
        (values.len() == len as usize).then_some(values)
    };
    let desktop = read(b"_NET_CURRENT_DESKTOP", 0, 1)?[0];
    let v = read(b"_NET_WORKAREA", desktop.checked_mul(4)?, 4)?;
    let r = Area {
        x: v[0] as i32,
        y: v[1] as i32,
        width: v[2],
        height: v[3],
    };
    r.valid().then_some(r)
}

fn intersection(r: Area, work: Area) -> Option<Area> {
    if !r.valid() || !work.valid() {
        return None;
    }
    let x = r.x.max(work.x);
    let y = r.y.max(work.y);
    let right = (r.x + r.width as i32).min(work.x + work.width as i32);
    let bottom = (r.y + r.height as i32).min(work.y + work.height as i32);
    (x < right && y < bottom).then(|| Area {
        x,
        y,
        width: (right - x) as u32,
        height: (bottom - y) as u32,
    })
}

fn x11() -> Option<Inventory> {
    let (c, screen) = x11rb::connect(None).ok()?;
    let root = c.setup().roots.get(screen)?.root;
    let v = c.randr_query_version(1, 3).ok()?.reply().ok()?;
    if (v.major_version, v.minor_version) < (1, 3) {
        return None;
    }
    let resources = c
        .randr_get_screen_resources_current(root)
        .ok()?
        .reply()
        .ok()?;
    let primary = c.randr_get_output_primary(root).ok()?.reply().ok()?.output;
    let prop = c.intern_atom(true, b"EDID").ok()?.reply().ok()?.atom;
    let work = work_area(&c, root);
    let mut displays = Vec::new();
    for output in resources.outputs.into_iter().take(128) {
        let Some(info) = c
            .randr_get_output_info(output, resources.config_timestamp)
            .ok()
            .and_then(|r| r.reply().ok())
        else {
            continue;
        };
        if info.status != randr::SetConfig::SUCCESS
            || info.connection != randr::Connection::CONNECTED
        {
            continue;
        }
        let label = crate::fmt::sanitize_meta(&String::from_utf8_lossy(&info.name), 48);
        let mut d = Display {
            number: displays.len() as u32 + 1,
            connection: connector(&label),
            primary: (primary != 0).then_some(primary == output),
            ..Default::default()
        };
        if prop != 0
            && let Some(data) = c
                .randr_get_output_property(output, prop, AtomEnum::ANY, 0, 32, false, false)
                .ok()
                .and_then(|r| r.reply().ok())
            && data.format == 8
            && let Some(id) = edid::parse(&data.data)
        {
            d.identify(id);
        }
        if d.name.is_empty() {
            d.name = label;
        }
        if info.mm_width > 0 && info.mm_height > 0 && d.physical_mm.is_none() {
            d.physical_mm = Some([info.mm_width, info.mm_height]);
        }
        let lookup = |id: u32| resources.modes.iter().find(|m| m.id == id);
        let size = |m: &randr::ModeInfo| [u32::from(m.width), u32::from(m.height)];
        if info.num_preferred != 0
            && let Some(m) = info.modes.first().and_then(|id| lookup(*id))
        {
            d.preferred = Some(size(m));
        }
        if info.crtc != 0
            && let Some(crtc) = c
                .randr_get_crtc_info(info.crtc, resources.config_timestamp)
                .ok()
                .and_then(|r| r.reply().ok())
            && crtc.status == randr::SetConfig::SUCCESS
            && crtc.mode != 0
        {
            let bounds = Area {
                x: i32::from(crtc.x),
                y: i32::from(crtc.y),
                width: u32::from(crtc.width),
                height: u32::from(crtc.height),
            };
            d.active = true;
            d.bounds = bounds.valid().then_some(bounds);
            d.work_area = work.and_then(|w| intersection(bounds, w));
            d.rotation_degrees = match u16::from(crtc.rotation) & 15 {
                1 => Some(0),
                2 => Some(90),
                4 => Some(180),
                8 => Some(270),
                _ => None,
            };
            if let Some(m) = lookup(crtc.mode) {
                d.signal = Some(size(m));
                d.refresh_hz = rate(m);
                d.available_hz = info
                    .modes
                    .iter()
                    .filter_map(|id| lookup(*id))
                    .filter(|mode| size(mode) == size(m))
                    .filter_map(rate)
                    .collect();
            }
        }
        displays.push(d);
    }
    if displays.is_empty() {
        return None;
    }
    let note =
        "Window managers may adjust placement. X11 does not report the active color format here.";
    Some(Inventory {
        backend: "X11 RandR".into(),
        displays,
        note: Some(note.into()),
    })
}

fn drm(base: &Path, wayland: bool) -> Inventory {
    let mut displays = Vec::new();
    let mut paths: Vec<_> = std::fs::read_dir(base)
        .into_iter()
        .flatten()
        .flatten()
        .take(512)
        .map(|e| e.path())
        .collect();
    paths.sort();
    let read = |p: &Path| std::fs::File::open(p).ok().and_then(crate::read_small_text);
    for path in paths {
        let Some((card, port)) = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.split_once('-'))
        else {
            continue;
        };
        if !card
            .strip_prefix("card")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            || read(&path.join("status")).is_none_or(|s| s.trim() != "connected")
        {
            continue;
        }
        let mut d = Display {
            number: displays.len() as u32 + 1,
            connection: connector(port),
            active: read(&path.join("enabled")).is_some_and(|s| s.trim() == "enabled"),
            ..Default::default()
        };
        let mut b = [0; 128];
        if let Ok(mut f) = std::fs::File::open(path.join("edid"))
            && f.read_exact(&mut b).is_ok()
            && let Some(identity) = edid::parse(&b)
        {
            d.identify(identity);
        }
        if d.name.is_empty() {
            d.name = port.to_owned();
        }
        displays.push(d);
        if displays.len() >= 128 {
            break;
        }
    }
    let note = if displays.is_empty() {
        "No active X11 display or connected DRM output is visible. Remote sessions and VMs may hide displays."
    } else if wayland {
        "Wayland controls window placement. DRM reports connectors, not the desktop layout, current refresh or color mode."
    } else {
        "DRM connector information only. Open an X11 desktop session for live modes and placement."
    };
    Inventory {
        backend: "Linux DRM".into(),
        displays,
        note: Some(note.into()),
    }
}

pub(super) fn probe() -> Inventory {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|s| !s.is_empty())
        || std::env::var_os("WAYLAND_SOCKET").is_some();
    if !wayland
        && std::env::var_os("DISPLAY").is_some_and(|s| !s.is_empty())
        && let Some(d) = x11()
    {
        return d;
    }
    drm(Path::new("/sys/class/drm"), wayland)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotatable_mode_timing_and_work_area() {
        let mut m = randr::ModeInfo {
            dot_clock: 148500000,
            htotal: 2200,
            vtotal: 1125,
            ..Default::default()
        };
        assert_eq!(rate(&m), Some(60.));
        m.mode_flags = randr::ModeFlag::INTERLACE;
        assert_eq!(rate(&m), Some(120.));
        m.htotal = 0;
        assert_eq!(rate(&m), None);
        let a = Area {
            x: 200,
            y: 10,
            width: 500,
            height: 400,
        };
        let work = Area {
            x: 0,
            y: 0,
            width: 800,
            height: 360,
        };
        assert_eq!(intersection(a, work), Some(Area { height: 350, ..a }));
    }
    #[test]
    fn connector_modes_do_not_imply_a_live_monitor() {
        let dir = std::env::temp_dir().join(format!(
            "hogwatch-drm-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        for (name, status) in [
            ("card0-DP-1", "connected"),
            ("card0-HDMI-A-1", "disconnected"),
        ] {
            let p = dir.join(name);
            std::fs::create_dir(&p).unwrap();
            std::fs::write(p.join("status"), status).unwrap();
            std::fs::write(p.join("enabled"), "disabled\n").unwrap();
            std::fs::write(p.join("modes"), "1920x1080\n").unwrap();
            std::fs::write(p.join("edid"), [0; 128]).unwrap();
        }
        let data = drm(&dir, true);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(data.displays.len(), 1);
        assert_eq!(data.displays[0].connection.as_deref(), Some("DisplayPort"));
        assert!(!data.displays[0].active);
        assert_eq!(data.displays[0].signal, None);
        assert_eq!(data.displays[0].bounds, None);
    }
}

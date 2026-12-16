//! Quartz active display inventory. Bounds use desktop points, while signal
//! reports the current backing pixel dimensions. These can differ on Retina.
use super::{Area, Display, Inventory, edid};
use core_graphics::display::CGDisplay;

pub(super) fn probe() -> Inventory {
    let mut inv=Inventory{
        backend:"CoreGraphics".into(),
        note:Some("Desktop bounds use points. Signal uses backing pixels. A variable refresh rate may be unknown.".into()),
        ..Inventory::default()
    };
    let Ok(ids) = CGDisplay::active_displays() else {
        inv.note = Some("Quartz could not enumerate displays in this session.".into());
        return inv;
    };
    for (index, id) in ids.into_iter().take(64).enumerate() {
        let display = CGDisplay::new(id);
        let b = display.bounds();
        let bounds = Area {
            x: b.origin.x.round() as i32,
            y: b.origin.y.round() as i32,
            width: b.size.width.round() as u32,
            height: b.size.height.round() as u32,
        };
        if !bounds.valid() || !display.is_active() {
            continue;
        }
        let size = display.screen_size();
        let mm = [size.width.round() as u32, size.height.round() as u32];
        let mode = display.display_mode();
        let signal = mode
            .as_ref()
            .map(|m| [m.pixel_width() as u32, m.pixel_height() as u32])
            .filter(|p| p.iter().all(|n| (1..=65535).contains(n)));
        let scale_percent = signal.and_then(|s| {
            let logical = mode.as_ref()?.width();
            if logical == 0 {
                return None;
            }
            let percent = (s[0] as f64 * 100. / logical as f64).round() as u32;
            (50..=800).contains(&percent).then_some(percent)
        });
        let num = index as u32 + 1;
        let builtin = display.is_builtin();
        let vendor = u16::try_from(display.vendor_number())
            .ok()
            .and_then(edid::manufacturer);
        let model = display.model_number();
        let rotation = display.rotation();
        inv.displays.push(Display {
            number: num,
            name: if builtin {
                "Built-in display".into()
            } else {
                format!("Display {num}")
            },
            manufacturer_id: vendor,
            product_code: (model > 0).then(|| format!("{model:04X}")),
            physical_mm: mm.iter().all(|&n| n > 0).then_some(mm),
            connection: builtin.then(|| "Built-in".into()),
            active: true,
            primary: Some(display.is_main()),
            bounds: Some(bounds),
            signal,
            scale_percent,
            rotation_degrees: rotation
                .is_finite()
                .then(|| rotation.round().rem_euclid(360.) as u32),
            refresh_hz: mode.map(|m| m.refresh_rate()),
            ..Default::default()
        });
    }
    inv
}

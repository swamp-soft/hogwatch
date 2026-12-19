//! A snapshot of attached displays. This is an on-demand capability, separate
//! from process and temperature sampling. It never changes a display mode.
mod edid;
#[cfg(target_os = "macos")]
mod macos;
mod placement;
mod report;
pub use report::run;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use placement::{Area, Destination, Plan, Position, Rule};
pub const SCHEMA: &str = "hogwatch.displays.v1";

/// Layout uses signed desktop pixels on Windows and Linux, Quartz points on macOS. Left and upper screens
/// can have negative origins. Absent properties are different from zero.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Display {
    pub number: u32,
    pub name: String,
    pub manufacturer: Option<String>,
    pub manufacturer_id: Option<String>,
    pub product_code: Option<String>,
    pub panel: Option<Panel>,
    pub panel_source: Option<String>,
    pub physical_mm: Option<[u32; 2]>,
    pub connection: Option<String>,
    pub active: bool,
    pub primary: Option<bool>,
    pub bounds: Option<Area>,
    pub work_area: Option<Area>,
    pub scale_percent: Option<u32>,
    pub rotation_degrees: Option<u32>,
    pub signal: Option<[u32; 2]>,
    pub preferred: Option<[u32; 2]>,
    pub refresh_hz: Option<f64>,
    /// Refresh rates reported by the driver for the active resolution.
    /// Windows uses whole-Hz mode labels. The active rate above is rational.
    pub available_hz: Vec<f64>,
    pub color_encoding: Option<String>,
    pub bits_per_channel: Option<u32>,
    pub color_mode: Option<String>,
    pub hdr_supported: Option<bool>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub enum Panel {
    LCD,
    IPS,
    VA,
    TN,
    OLED,
    #[serde(rename = "QD-OLED")]
    QdOled,
    #[serde(rename = "WOLED")]
    Woled,
    #[serde(rename = "Mini LED LCD")]
    MiniLed,
}

impl Panel {
    pub const ALL: [Self; 8] = [
        Self::LCD,
        Self::IPS,
        Self::VA,
        Self::TN,
        Self::OLED,
        Self::QdOled,
        Self::Woled,
        Self::MiniLed,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::LCD => "LCD",
            Self::IPS => "IPS",
            Self::VA => "VA",
            Self::TN => "TN",
            Self::OLED => "OLED",
            Self::QdOled => "QD-OLED",
            Self::Woled => "WOLED",
            Self::MiniLed => "Mini LED LCD",
        }
    }
}

impl Display {
    #[cfg(any(windows, target_os = "linux"))]
    fn identify(&mut self, id: edid::Identity) {
        self.manufacturer_id = Some(id.manufacturer);
        self.product_code = Some(id.product);
        self.physical_mm = id.physical_mm;
        self.preferred = self.preferred.or(id.preferred);
        if self.name.is_empty() {
            self.name = id.name.unwrap_or_default();
        }
    }

    /// Settings use only the model. No EDID serial, OS instance ID or path.
    pub fn model_key(&self) -> Option<String> {
        Some(format!(
            "{}{}:{}",
            self.manufacturer_id.as_ref()?,
            self.product_code.as_ref()?,
            self.name
        ))
    }

    fn normalize(&mut self) {
        self.name = crate::fmt::sanitize_meta(&self.name, 64);
        self.manufacturer = self.manufacturer_id.as_deref().map(|id| {
            match id {
                "ACR" => "Acer",
                "APP" => "Apple",
                "AOC" => "AOC",
                "AUS" => "ASUS",
                "BNQ" => "BenQ",
                "BOE" => "BOE",
                "DEL" => "Dell",
                "EIZ" => "EIZO",
                "GSM" => "LG Electronics",
                "LGD" => "LG Display",
                "HWP" | "HPN" => "HP",
                "LEN" => "Lenovo",
                "MSI" => "MSI",
                "PHL" => "Philips",
                "SAM" => "Samsung",
                "SNY" => "Sony",
                "VSC" => "ViewSonic",
                other => other,
            }
            .to_owned()
        });
        if self.name.is_empty() {
            self.name = format!("Display {}", self.number);
        }
        self.refresh_hz = self
            .refresh_hz
            .filter(|hz| hz.is_finite() && *hz > 0.)
            .map(|hz| (hz * 1000.).round() / 1000.);
        self.available_hz.retain(|v| v.is_finite() && *v > 1.);
        self.available_hz.sort_by(f64::total_cmp);
        self.available_hz.dedup();
        // Panel technology is not a standard EDID field. Keep the provenance
        // visible. Never infer it from HDR support, color depth or refresh rate.
        if self.manufacturer_id.as_deref() == Some("SAM")
            && self.name.eq_ignore_ascii_case("Odyssey G60SF")
        {
            self.panel = Some(Panel::OLED);
            self.panel_source = Some("Samsung model specification".into());
        } else if self
            .name
            .split_whitespace()
            .any(|s| s.eq_ignore_ascii_case("OLED"))
        {
            self.panel = Some(Panel::OLED);
            self.panel_source = Some("Display name".into());
        }
    }

    pub fn can_place(&self) -> bool {
        self.active && self.bounds.is_some_and(Area::valid)
    }

    pub fn label(&self) -> String {
        format!("#{}  {}", self.number, self.name)
    }

    /// Driver mode lists may round fractional rates to the closest integer.
    pub fn has_faster_mode(&self) -> bool {
        matches!((self.refresh_hz, self.available_hz.last()),
            (Some(active), Some(&max)) if active + 1.0 < max)
    }

    pub fn color_description(&self) -> String {
        let mut color = Vec::new();
        if let Some(v) = &self.color_encoding {
            color.push(v.clone());
        }
        if let Some(v) = self.bits_per_channel {
            color.push(format!("{v} bpc"));
        }
        if let Some(v) = &self.color_mode {
            color.push(v.clone());
        }
        if color.is_empty() {
            "Unavailable from this driver".into()
        } else {
            color.join(" · ")
        }
    }

    pub fn hdr_label(&self) -> Option<&'static str> {
        match (self.hdr_supported, self.color_mode.as_deref()) {
            (_, Some("HDR")) => Some("Active"),
            (Some(true), _) => Some("Available"),
            (Some(false), _) => Some("Unavailable"),
            _ => None,
        }
    }

    pub fn diagonal_inches(&self) -> Option<f32> {
        self.physical_mm
            .map(|[x, y]| (x as f32).hypot(y as f32) / 25.4)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Inventory {
    pub backend: String,
    pub displays: Vec<Display>,
    pub note: Option<String>,
}

impl Inventory {
    pub fn probe() -> Self {
        #[cfg(windows)]
        let mut inventory = windows::probe();
        #[cfg(target_os = "linux")]
        let mut inventory = linux::probe();
        #[cfg(target_os = "macos")]
        let mut inventory = macos::probe();
        #[cfg(target_arch = "wasm32")]
        let mut inventory = crate::demo::displays();
        inventory.displays.sort_by_key(|d| d.number);
        for d in &mut inventory.displays {
            d.normalize();
        }
        inventory
    }

    /// Replay a bounded, single-frame --displays report in the screenshot
    /// harness. Never use file coordinates to position a real window.
    pub fn read_capture(path: &std::path::Path) -> Option<Self> {
        #[derive(Deserialize)]
        struct Capture {
            schema: String,
            #[serde(flatten)]
            snapshot: Inventory,
        }
        let text = crate::read_small_text(std::fs::File::open(path).ok()?)?;
        let c: Capture = serde_json::from_str(&text).ok()?;
        if c.schema != SCHEMA
            || c.snapshot.displays.len() > 128
            || c.snapshot.displays.iter().any(|d| {
                d.number == 0
                    || d.bounds.is_some_and(|r| !r.valid())
                    || d.work_area.is_some_and(|r| !r.valid())
                    || d.available_hz.len() > 2048
            })
        {
            return None;
        }
        Some(c.snapshot)
    }

    pub fn get(&self, number: u32) -> Option<&Display> {
        self.displays.iter().find(|d| d.number == number)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub dashboard: Rule,
    pub room: Rule,
    pub(crate) panels: BTreeMap<String, Panel>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            dashboard: Rule::default(),
            room: Rule {
                position: Position::Fill,
                ..Default::default()
            },
            panels: BTreeMap::new(),
        }
    }
}

impl Preferences {
    pub fn rule(&self, room: bool) -> &Rule {
        if room { &self.room } else { &self.dashboard }
    }

    pub fn panel(&self, display: &Display) -> Option<Panel> {
        self.panels.get(&display.model_key()?).copied()
    }

    pub fn set_panel(&mut self, display: &Display, panel: Option<Panel>) {
        let Some(key) = display.model_key() else {
            return;
        };
        if let Some(p) = panel {
            self.panels.insert(key, p);
        } else {
            self.panels.remove(&key);
        }
    }

    pub fn effective(&self, mut inventory: Inventory) -> Inventory {
        for d in &mut inventory.displays {
            if let Some(panel) = self.panel(d) {
                d.panel = Some(panel);
                d.panel_source = Some("Local setting".into());
            }
        }
        inventory
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_panel_is_scoped_to_model_and_reversible() {
        let mut d = Display {
            manufacturer_id: Some("ABC".into()),
            product_code: Some("1234".into()),
            name: "Example".into(),
            hdr_supported: Some(true),
            ..Default::default()
        };
        d.normalize();
        assert_eq!(d.panel, None);
        let mut config = Preferences::default();
        config.set_panel(&d, Some(Panel::VA));
        let snapshot = Inventory {
            displays: vec![d.clone()],
            ..Default::default()
        };
        assert_eq!(
            config.effective(snapshot.clone()).displays[0]
                .panel_source
                .as_deref(),
            Some("Local setting")
        );
        d.number += 1;
        assert_eq!(config.panel(&d), Some(Panel::VA));
        d.name.push('2');
        assert_eq!(config.panel(&d), None);
        config.set_panel(&snapshot.displays[0], None);
        assert_eq!(config.effective(snapshot.clone()), snapshot);
    }
}

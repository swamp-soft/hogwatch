//! Zero-dependency user preference persistence (`%LOCALAPPDATA%\hogwatch\settings.ini`).

use std::path::PathBuf;

use crate::theme::{DEFAULT_THEME, sanitize_theme_id};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Cpu,
    Mem,
    Gpu,
    Vram,
}

impl SortKey {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Cpu => "cpu",
            Self::Mem => "mem",
            Self::Gpu => "gpu",
            Self::Vram => "vram",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "name" => Some(Self::Name),
            "cpu" => Some(Self::Cpu),
            "mem" => Some(Self::Mem),
            "gpu" => Some(Self::Gpu),
            "vram" => Some(Self::Vram),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub interval: f32,
    pub avg_mode: bool,
    pub sort: SortKey,
    pub desc: bool,
    pub on_top: bool,
    pub compact_cards: bool,
    pub width: f32,
    pub height: f32,
    pub theme: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            interval: 1.0,
            avg_mode: false,
            sort: SortKey::Cpu,
            desc: true,
            on_top: false,
            compact_cards: false,
            width: 1240.0,
            height: 820.0,
            theme: DEFAULT_THEME.into(),
        }
    }
}

pub const VALID_INTERVALS: [f32; 4] = [0.5, 1.0, 2.0, 5.0];

pub fn is_valid_interval(v: f32) -> bool {
    VALID_INTERVALS.iter().any(|&x| (x - v).abs() < 1e-3)
}

pub fn config_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(unix)]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")));
    #[cfg(target_arch = "wasm32")]
    let base: Option<PathBuf> = None;
    base.map(|p| p.join("hogwatch"))
}

impl Settings {
    fn path() -> Option<PathBuf> {
        config_dir().map(|d| d.join("settings.ini"))
    }

    pub fn load() -> Self {
        let Some(p) = Self::path() else {
            return Self::default();
        };
        let Some(text) = std::fs::File::open(p).ok().and_then(crate::read_small_text) else {
            return Self::default();
        };
        Self::parse(&text)
    }

    pub fn save(&self) {
        let Some(p) = Self::path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Atomic same-directory temp write + replace so concurrent GUI/TUI exits never corrupt settings.ini.
        let tmp = p.with_extension(format!("ini.tmp.{}", std::process::id()));
        if std::fs::write(&tmp, self.serialize()).is_ok() && std::fs::rename(&tmp, &p).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "interval" => {
                    if let Ok(iv) = v.parse::<f32>()
                        && is_valid_interval(iv)
                    {
                        s.interval = iv;
                    }
                }
                "avg_mode" => {
                    if let Ok(b) = v.parse() {
                        s.avg_mode = b;
                    }
                }
                "sort" => {
                    if let Some(sk) = SortKey::parse(v) {
                        s.sort = sk;
                    }
                }
                "desc" => {
                    if let Ok(b) = v.parse() {
                        s.desc = b;
                    }
                }
                "on_top" => {
                    if let Ok(b) = v.parse() {
                        s.on_top = b;
                    }
                }
                "compact_cards" => {
                    if let Ok(b) = v.parse() {
                        s.compact_cards = b;
                    }
                }
                "width" => {
                    if let Ok(w) = v.parse::<f32>()
                        && (720.0..=7680.0).contains(&w)
                    {
                        s.width = w;
                    }
                }
                "height" => {
                    if let Ok(h) = v.parse::<f32>()
                        && (520.0..=4320.0).contains(&h)
                    {
                        s.height = h;
                    }
                }
                "theme" => {
                    if let Some(id) = sanitize_theme_id(v) {
                        s.theme = id;
                    }
                }
                _ => {}
            }
        }
        s
    }

    pub fn serialize(&self) -> String {
        format!(
            "interval={}\navg_mode={}\nsort={}\ndesc={}\non_top={}\ncompact_cards={}\nwidth={:.0}\nheight={:.0}\ntheme={}\n",
            self.interval,
            self.avg_mode,
            self.sort.as_str(),
            self.desc,
            self.on_top,
            self.compact_cards,
            self.width,
            self.height,
            self.theme
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_and_clamp_invalid_values() {
        let orig = Settings {
            interval: 2.0,
            avg_mode: true,
            sort: SortKey::Mem,
            desc: false,
            on_top: true,
            compact_cards: true,
            width: 1440.0,
            height: 900.0,
            theme: "oled".into(),
        };
        assert_eq!(Settings::parse(&orig.serialize()), orig);

        let bad = "interval=3.7\nwidth=100\nsort=unknown\navg_mode=true\ntheme=../etc\n";
        let parsed = Settings::parse(bad);
        assert_eq!(parsed.interval, 1.0);
        assert_eq!(parsed.width, 1240.0);
        assert_eq!(parsed.sort, SortKey::Cpu);
        assert!(parsed.avg_mode);
        assert_eq!(parsed.theme, "hog");
        assert_eq!(Settings::parse("theme=midnight\n").theme, "midnight");
    }
}

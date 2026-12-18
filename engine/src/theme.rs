//! Hogwatch-specific defaults, process colors and registry policy.
//! The portable module is also used by Pirogue. Keep application policy here.
mod suite;
pub use suite::{Rgb, Theme, ThemeRegistry, sanitize_theme_id, shared_dir};

use crate::fmt::sanitize_meta;
use hogwatch_core::{AgentKind, OwnerKind, Role, Severity, ToolKind};
use std::path::PathBuf;

const HOG_ID: &str = "hog";
/// Graphite with neon blue and violet accents. Never the default.
pub const AIRCEO_ID: &str = "airceo";
pub const DEFAULT_THEME: &str = HOG_ID;

impl Theme {
    pub fn owner_color(&self, k: OwnerKind) -> Rgb {
        match k {
            OwnerKind::Agent => self.owner_agent,
            OwnerKind::Game => self.owner_game,
            OwnerKind::App => self.owner_app,
            OwnerKind::Background => self.owner_bg,
            OwnerKind::System => self.owner_sys,
        }
    }

    pub fn agent_color(&self, k: AgentKind) -> Rgb {
        match k {
            AgentKind::ClaudeCode => self.claude,
            AgentKind::Antigravity => self.agy,
            AgentKind::Codex => self.codex,
            AgentKind::MistralVibe => self.vibe,
            AgentKind::GeminiCli => self.gemini,
            AgentKind::Cursor => self.cursor,
            AgentKind::LocalModel => self.local_ai,
            AgentKind::OtherAi => self.other_ai,
        }
    }

    pub fn severity_color(&self, s: Severity) -> Rgb {
        match s {
            Severity::Critical => self.crit,
            Severity::Warn => self.warn,
            Severity::Info => self.info,
        }
    }

    pub fn tool_color(&self, t: ToolKind, role: Role) -> Rgb {
        if let Role::Agent(k) = role {
            return self.agent_color(k);
        }
        tool_color_for(t, self.light, self.oled_shift, self.text3)
    }

    /// Louisiana wild hog. Copper, water, cypress and iris identify CPU,
    /// memory, GPU and VRAM respectively, on bristle brown and tusk ivory.
    pub fn hog() -> Self {
        Self {
            id: HOG_ID.into(),
            name: "hog".into(),
            description: "Louisiana wild hog with tusk ivory, copper, bayou blue and cypress green"
                .into(),
            light: false,
            oled_shift: false,
            shift_interval_secs: 45,
            shift_radius_px: 2,
            bg: Rgb(0x14, 0x12, 0x10),
            panel: Rgb(0x1C, 0x19, 0x16),
            card: Rgb(0x25, 0x21, 0x1D),
            card_hi: Rgb(0x30, 0x2A, 0x24),
            track: Rgb(0x3C, 0x34, 0x2C),
            row_alt: Rgb(0x1E, 0x1B, 0x18),
            row_hover: Rgb(0x35, 0x2C, 0x23),
            row_sel: Rgb(0x44, 0x32, 0x25),
            border: Rgb(0x50, 0x43, 0x38),
            text: Rgb(0xFA, 0xEF, 0xDA),
            text2: Rgb(0xDC, 0xCA, 0xB4),
            text3: Rgb(0xB5, 0xA4, 0x8F),
            cpu: Rgb(0xF2, 0xA5, 0x66),
            ram: Rgb(0x74, 0xCF, 0xD7),
            gpu: Rgb(0xB3, 0xD6, 0x81),
            vram: Rgb(0xCF, 0xB4, 0xEF),
            crit: Rgb(0xFF, 0x81, 0x7B),
            warn: Rgb(0xFF, 0xD0, 0x69),
            info: Rgb(0x8F, 0xC6, 0xF1),
            owner_agent: Rgb(0xF5, 0xBB, 0x77),
            owner_game: Rgb(0xBC, 0xD9, 0x80),
            owner_app: Rgb(0x8E, 0xC6, 0xE6),
            owner_bg: Rgb(0xDF, 0xAE, 0x96),
            owner_sys: Rgb(0xB9, 0xB8, 0xAC),
            claude: Rgb(0xF0, 0xA0, 0x82),
            agy: Rgb(0x9F, 0xBF, 0xE9),
            codex: Rgb(0xF3, 0xE9, 0xD3),
            vibe: Rgb(0xFF, 0xB6, 0x54),
            gemini: Rgb(0xC3, 0xB2, 0xE9),
            cursor: Rgb(0xD3, 0xC7, 0xB6),
            local_ai: Rgb(0x76, 0xD5, 0xB1),
            other_ai: Rgb(0xEC, 0xAA, 0xBD),
        }
    }
}

impl Theme {
    /// Graphite surfaces with the neon blue and violet of a backlit keyboard.
    /// Blue leads, violet, teal and orchid follow, and orange stays for
    /// warnings and agents.
    pub fn airceo() -> Self {
        Self {
            id: AIRCEO_ID.into(),
            name: "airceo".into(),
            description: "Graphite with neon blue and violet keys and a little orange".into(),
            light: false,
            oled_shift: false,
            shift_interval_secs: 45,
            shift_radius_px: 2,
            bg: Rgb(0x13, 0x13, 0x16),
            panel: Rgb(0x1A, 0x1A, 0x1F),
            card: Rgb(0x22, 0x22, 0x28),
            card_hi: Rgb(0x2C, 0x2C, 0x35),
            track: Rgb(0x38, 0x38, 0x45),
            row_alt: Rgb(0x1C, 0x1C, 0x22),
            row_hover: Rgb(0x2B, 0x2D, 0x3E),
            row_sel: Rgb(0x2D, 0x31, 0x58),
            border: Rgb(0x45, 0x48, 0x5F),
            text: Rgb(0xF1, 0xF3, 0xFB),
            text2: Rgb(0xCC, 0xD1, 0xE4),
            text3: Rgb(0xA3, 0xAA, 0xC4),
            cpu: Rgb(0x3D, 0xB9, 0xFF),
            ram: Rgb(0xAE, 0x9D, 0xFF),
            gpu: Rgb(0x54, 0xE1, 0xD6),
            vram: Rgb(0xDA, 0x96, 0xFF),
            crit: Rgb(0xFF, 0x7A, 0x93),
            warn: Rgb(0xFF, 0xB2, 0x5E),
            info: Rgb(0x86, 0xBC, 0xFF),
            owner_agent: Rgb(0xFF, 0xAE, 0x63),
            owner_game: Rgb(0x72, 0xE5, 0xC8),
            owner_app: Rgb(0x7D, 0xB8, 0xFF),
            owner_bg: Rgb(0xB9, 0xA9, 0xF2),
            owner_sys: Rgb(0xA9, 0xB0, 0xC8),
            claude: Rgb(0xFF, 0xA0, 0x7A),
            agy: Rgb(0x93, 0xB5, 0xFF),
            codex: Rgb(0xE9, 0xEC, 0xF8),
            vibe: Rgb(0xFF, 0xB8, 0x66),
            gemini: Rgb(0xBB, 0xA0, 0xFF),
            cursor: Rgb(0xC6, 0xCA, 0xDB),
            local_ai: Rgb(0x66, 0xE6, 0xD2),
            other_ai: Rgb(0xF4, 0xA0, 0xDC),
        }
    }
}

/// Hogwatch's own theme first, then airceo, then the seven shared with Pirogue in their
/// shared order. Pirogue lists bayou, airceo and the same seven.
pub fn builtin_themes() -> Vec<Theme> {
    [Theme::hog(), Theme::airceo()]
        .into_iter()
        .chain(suite::shared_themes())
        .collect()
}

/// Theme-aware accent for non-agent process tool dots (shared between GUI and TUI).
pub fn tool_color_for(t: ToolKind, light: bool, oled_shift: bool, fallback: Rgb) -> Rgb {
    if light {
        match t {
            ToolKind::Shell => Rgb(0x02, 0x84, 0xC7),
            ToolKind::Runtime => Rgb(0xA1, 0x62, 0x07),
            ToolKind::Build => Rgb(0xC2, 0x41, 0x0C),
            ToolKind::Search => Rgb(0x15, 0x80, 0x3D),
            ToolKind::Vcs => Rgb(0xBE, 0x18, 0x5D),
            ToolKind::Watcher => Rgb(0x7E, 0x22, 0xCE),
            ToolKind::Network => Rgb(0x0F, 0x76, 0x6E),
            ToolKind::Content => Rgb(0xB9, 0x1C, 0x1C),
            ToolKind::Backup => Rgb(0x43, 0x38, 0xCA),
            ToolKind::Browser => Rgb(0x1D, 0x4E, 0xD8),
            ToolKind::Editor => Rgb(0x0E, 0x74, 0x90),
            ToolKind::Other => fallback,
        }
    } else {
        let base = match t {
            ToolKind::Shell => Rgb(0x7D, 0xD3, 0xFC),
            ToolKind::Runtime => Rgb(0xFD, 0xE0, 0x47),
            ToolKind::Build => Rgb(0xFB, 0x92, 0x3C),
            ToolKind::Search => Rgb(0x86, 0xEF, 0xAC),
            ToolKind::Vcs => Rgb(0xF4, 0x72, 0xB6),
            ToolKind::Watcher => Rgb(0xC4, 0xB5, 0xFD),
            ToolKind::Network => Rgb(0x5E, 0xEA, 0xD4),
            ToolKind::Content => Rgb(0xFC, 0xA5, 0xA5),
            ToolKind::Backup => Rgb(0xA5, 0xB4, 0xFC),
            ToolKind::Browser => Rgb(0x93, 0xC5, 0xFD),
            ToolKind::Editor => Rgb(0x67, 0xE8, 0xF9),
            ToolKind::Other => return fallback,
        };
        if oled_shift { base.scale(0.65) } else { base }
    }
}

/// Directory for user-installed custom `.ini` themes (`%LOCALAPPDATA%\hogwatch\themes`).
pub fn themes_dir() -> Option<PathBuf> {
    crate::settings::config_dir().map(|d| d.join("themes"))
}

fn open_theme(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    options.open(path)
}

impl ThemeRegistry {
    pub fn load() -> Self {
        Self::load_from(builtin_themes(), [shared_dir(), themes_dir()])
    }
    pub fn from_custom_sources(custom: &[(String, String)]) -> Self {
        Self::from_sources(builtin_themes(), custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_are_lowercase_in_one_order_and_hog_stays_the_default() {
        let ids: Vec<_> = builtin_themes().into_iter().map(|t| t.id).collect();
        assert_eq!(
            ids,
            [
                "hog",
                "airceo",
                "midnight",
                "oled",
                "nord",
                "gruvbox",
                "tokyo-night",
                "catppuccin",
                "daylight"
            ]
        );
        for t in builtin_themes() {
            assert_eq!(t.name, t.name.to_lowercase(), "{}", t.id);
        }
        let registry = ThemeRegistry::from_custom_sources(&[]);
        assert_eq!(registry.resolve("").id, "hog");
        assert_eq!(registry.resolve("unknown-theme").id, "hog");
        assert_eq!(registry.resolve("AIRCEO").name, "airceo");
        // Saved settings hold ids, so a capitalized id from an older settings.ini still resolves.
        assert_eq!(registry.resolve("Tokyo-Night").name, "tokyo night");
    }

    #[test]
    fn hog_exports_inherits_and_keeps_its_labels_readable() {
        let hog = Theme::hog();
        let ini = hog.export_template();
        assert!(ini.contains("extends = hog"));
        let registry = ThemeRegistry::from_custom_sources(&[("my-hog".into(), ini)]);
        assert_eq!(registry.resolve("Hog").name, "hog");
        assert_eq!(registry.resolve("").id, DEFAULT_THEME);
        let custom = registry.find("my-hog").unwrap();
        assert_eq!(custom.gpu, hog.gpu);
        assert_eq!(custom.bg, hog.bg);
        let airceo = Theme::airceo();
        let ini = airceo.export_template();
        let registry = ThemeRegistry::from_custom_sources(&[("mine".into(), ini)]);
        assert_eq!(registry.find("mine").unwrap().cpu, airceo.cpu);

        // Check the tokens on both neutral and highlighted surfaces. Blended
        // sparklines and chart fills are reviewed in native captures.
        fn luminance(Rgb(r, g, b): Rgb) -> f64 {
            let linear = |c: u8| {
                let n = f64::from(c) / 255.0;
                if n <= 0.04045 {
                    n / 12.92
                } else {
                    ((n + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
        }
        for t in [&hog, &airceo] {
            for bg in [
                t.bg,
                t.panel,
                t.card,
                t.card_hi,
                t.row_alt,
                t.row_hover,
                t.row_sel,
            ] {
                for fg in [
                    t.text,
                    t.text2,
                    t.text3,
                    t.cpu,
                    t.ram,
                    t.gpu,
                    t.vram,
                    t.crit,
                    t.warn,
                    t.info,
                    t.owner_agent,
                    t.owner_game,
                    t.owner_app,
                    t.owner_bg,
                    t.owner_sys,
                    t.claude,
                    t.agy,
                    t.codex,
                    t.vibe,
                    t.gemini,
                    t.cursor,
                    t.local_ai,
                    t.other_ai,
                ] {
                    let contrast = (luminance(fg) + 0.05) / (luminance(bg) + 0.05);
                    assert!(
                        contrast >= 4.5,
                        "{}: {fg:?} on {bg:?} has contrast {contrast}",
                        t.id
                    );
                }
            }
        }
    }

    #[test]
    fn hex_parsing_and_formatting_roundtrip() {
        assert_eq!(Rgb::from_hex("#38bdf8"), Some(Rgb(0x38, 0xBD, 0xF8)));
        assert_eq!(Rgb::from_hex("000000"), Some(Rgb(0, 0, 0)));
        assert_eq!(Rgb::from_hex("#0F8"), Some(Rgb(0x00, 0xFF, 0x88)));
        assert_eq!(Rgb::from_hex("#+F+F+F"), None);
        assert_eq!(Rgb::from_hex("#12345"), None);
        assert_eq!(Rgb::from_hex("#ZZZZZZ"), None);
        assert_eq!(Rgb(0x0D, 0x0F, 0x13).to_hex(), "#0D0F13");
    }

    #[test]
    fn bom_utf16_sanitization_and_clamping_work() {
        // UTF-8 BOM + ANSI ESC / bidi in name/description + quoted hex + out-of-range shift values
        let ini = "\u{FEFF}name = \x1b]0;pwn\x07C#\u{202E} Dark\ndescription = Pure #000000 ; trailing comment\nextends = oled\ncpu = \"#0F8\"\nshift_interval_secs = 70000\nshift_radius_px = -5\n";
        let reg = ThemeRegistry::from_custom_sources(&[("win-bom".into(), ini.into())]);
        let t = reg.find("win-bom").expect("bom theme");
        assert_eq!(t.name, "]0;pwnC# Dark");
        assert!(!t.name.contains('\x1b') && !t.name.contains('\u{202E}'));
        assert_eq!(t.description, "Pure #000000");
        assert_eq!(t.cpu, Rgb(0x00, 0xFF, 0x88));
        assert_eq!(t.shift_interval_secs, 600);
        assert_eq!(t.shift_radius_px, 1);

        // UTF-16 LE with BOM (PowerShell 5 Out-File default)
        let mut utf16_bytes = vec![0xFFu8, 0xFEu8];
        for cu in "name = UTF16\nextends = nord\n".encode_utf16() {
            utf16_bytes.extend_from_slice(&cu.to_le_bytes());
        }
        let decoded = suite::decode_theme_bytes(&utf16_bytes).expect("utf16 le");
        assert!(decoded.starts_with("name = UTF16"));
    }

    #[test]
    fn oled_pixel_shift_moves_by_at_most_one_pixel_and_visits_entire_grid() {
        let oled = Theme::oled();
        assert!(oled.oled_shift);
        assert_eq!(oled.bg, Rgb(0, 0, 0));
        let step_s = oled.shift_interval_secs as u64;
        let mut prev = oled.pixel_shift_px(0);
        let mut visited = std::collections::HashSet::new();
        visited.insert(prev);
        for k in 1..60u64 {
            let cur = oled.pixel_shift_px(k * step_s);
            let manhattan = cur.0.abs_diff(prev.0) + cur.1.abs_diff(prev.1);
            assert_eq!(manhattan, 1, "step {k}: {prev:?} -> {cur:?}");
            visited.insert(cur);
            prev = cur;
        }
        // Radius 2 -> 5×5 = 25 distinct pixel positions visited smoothly.
        assert_eq!(visited.len(), 25);
        assert_eq!(Theme::midnight().pixel_shift_px(999), (0, 0));
    }

    #[test]
    fn custom_theme_inherits_via_extends_and_guards_cycles() {
        let custom = vec![
            (
                "amber-oled".to_string(),
                "\
name = Amber OLED
extends = oled
cpu = #FFB000 # warm phosphor
shift_interval_secs = 30
"
                .to_string(),
            ),
            (
                "cycle-a".to_string(),
                "extends = cycle-b\ncpu = #112233\n".to_string(),
            ),
            (
                "cycle-b".to_string(),
                "extends = cycle-a\nram = #445566\n".to_string(),
            ),
        ];
        let reg = ThemeRegistry::from_custom_sources(&custom);
        let t = reg.find("amber-oled").expect("custom theme");
        assert_eq!(t.name, "Amber OLED");
        assert!(t.oled_shift, "inherited from oled");
        assert_eq!(t.bg, Rgb(0, 0, 0), "inherited pure black from oled");
        assert_eq!(t.cpu, Rgb(0xFF, 0xB0, 0x00), "overridden");
        assert_eq!(t.shift_interval_secs, 30);

        // Cycle resolves cleanly without stack overflow.
        let ca = reg.find("cycle-a").expect("cycle-a");
        assert_eq!(ca.cpu, Rgb(0x11, 0x22, 0x33));

        // Template round-trip preserves all values.
        let exported = t.export_template();
        let reg2 = ThemeRegistry::from_custom_sources(&[("roundtrip".into(), exported)]);
        let rt = reg2.find("roundtrip").unwrap();
        assert_eq!(rt.bg, t.bg);
        assert_eq!(rt.cpu, t.cpu);
        assert_eq!(rt.oled_shift, t.oled_shift);
    }
}

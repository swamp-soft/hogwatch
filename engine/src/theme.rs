//! Shared color palette, curated built-in themes, custom `.ini` theme templating (`extends = ...`),
//! and OLED burn-in pixel-shift orbit generator used by both `hogwatch` (GUI) and `hogwatch-tui` (TUI).

use crate::fmt::sanitize_meta;
use std::collections::HashMap;
use std::io::Read as _;
use std::path::PathBuf;

use hogwatch_core::{AgentKind, OwnerKind, Role, Severity, ToolKind};

const HOG_ID: &str = "hog";
pub const DEFAULT_THEME: &str = HOG_ID;
const MAX_CUSTOM_THEMES: usize = 64;
const MAX_THEME_FILE_BYTES: u64 = 64 * 1024;
const MAX_EXTENDS_DEPTH: usize = 4;

/// 24-bit sRGB color shared identically between the OpenGL desktop GUI and TrueColor TUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self(r, g, b)
    }

    /// Parse `#RRGGBB`, `RRGGBB`, `#RGB`, or `RGB` (case-insensitive, strict hex digits).
    pub fn from_hex(s: &str) -> Option<Self> {
        let hex = s.trim().strip_prefix('#').unwrap_or(s.trim());
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        match hex.len() {
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Self(r, g, b))
            }
            3 => {
                let dup = |c: &str| u8::from_str_radix(c, 16).ok().map(|n| (n << 4) | n);
                Some(Self(dup(&hex[0..1])?, dup(&hex[1..2])?, dup(&hex[2..3])?))
            }
            _ => None,
        }
    }

    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }

    /// Linearly blend `fg` over `bg` with alpha `a` in `0.0..=1.0`.
    pub fn blend(fg: Rgb, bg: Rgb, a: f32) -> Rgb {
        let a = a.clamp(0.0, 1.0);
        let mix = |x: u8, y: u8| ((x as f32) * a + (y as f32) * (1.0 - a)).round() as u8;
        Rgb(mix(fg.0, bg.0), mix(fg.1, bg.1), mix(fg.2, bg.2))
    }

    /// Scale RGB luminance by `factor` (e.g. `0.68` for low-glare OLED accents).
    pub fn scale(self, factor: f32) -> Rgb {
        let f = factor.clamp(0.0, 2.0);
        let ch = |v: u8| ((v as f32) * f).round().clamp(0.0, 255.0) as u8;
        Rgb(ch(self.0), ch(self.1), ch(self.2))
    }
}

/// Complete semantic theme definition shared by GUI and TUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub id: String,
    pub name: String,
    pub description: String,
    pub light: bool,
    /// Enable automatic 1-pixel serpentine pixel-shifting to mitigate OLED panel burn-in.
    pub oled_shift: bool,
    /// Seconds between each 1-pixel (GUI) or 1-cell (TUI) shift step (`10..=600`).
    pub shift_interval_secs: u16,
    /// Pixel shift half-amplitude (`1..=6`, yielding a `(2r+1) × (2r+1)` pixel grid).
    pub shift_radius_px: u8,
    // Surfaces
    pub bg: Rgb,
    pub panel: Rgb,
    pub card: Rgb,
    pub card_hi: Rgb,
    pub track: Rgb,
    pub row_alt: Rgb,
    pub row_hover: Rgb,
    pub row_sel: Rgb,
    pub border: Rgb,
    // Text
    pub text: Rgb,
    pub text2: Rgb,
    pub text3: Rgb,
    // Primary resource metrics
    pub cpu: Rgb,
    pub ram: Rgb,
    pub gpu: Rgb,
    pub vram: Rgb,
    // Alert severities
    pub crit: Rgb,
    pub warn: Rgb,
    pub info: Rgb,
    // Category badges
    pub owner_agent: Rgb,
    pub owner_game: Rgb,
    pub owner_app: Rgb,
    pub owner_bg: Rgb,
    pub owner_sys: Rgb,
    // AI agent accents
    pub claude: Rgb,
    pub agy: Rgb,
    pub codex: Rgb,
    pub vibe: Rgb,
    pub gemini: Rgb,
    pub cursor: Rgb,
    pub local_ai: Rgb,
    pub other_ai: Rgb,
}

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

    pub fn heat(&self, frac: f32, metric: Rgb) -> Rgb {
        if frac < 0.002 {
            self.text3
        } else if frac < 0.05 {
            self.text2
        } else if frac < 0.15 {
            self.text
        } else {
            metric
        }
    }

    /// Smooth 1-pixel-step serpentine (boustrophedon) orbit across `[0..=2r, 0..=2r]`.
    /// Returns `(0, 0)` when `oled_shift` is false. Because the caller reserves a constant `2r` px
    /// total outer margin (`left = dx, right = 2r - dx, top = dy, bottom = 2r - dy`), inner layout
    /// dimensions stay invariant while every static border and baseline drifts across OLED subpixels.
    pub fn pixel_shift_px(&self, elapsed_secs: u64) -> (u8, u8) {
        if !self.oled_shift {
            return (0, 0);
        }
        let r = self.shift_radius_px.clamp(1, 6) as u64;
        let span = 2 * r + 1;
        let interval = self.shift_interval_secs.clamp(10, 600) as u64;
        let step = elapsed_secs / interval;
        serpentine_pos(step, span, span)
    }

    /// Smooth 1-cell-step serpentine orbit across `[0..=2, 0..=1]` (6 positions) for the TUI.
    pub fn pixel_shift_cells(&self, elapsed_secs: u64) -> (u16, u16) {
        if !self.oled_shift {
            return (0, 0);
        }
        let interval = self.shift_interval_secs.clamp(10, 600) as u64;
        let step = elapsed_secs / interval;
        let (dx, dy) = serpentine_pos(step, 3, 2);
        (dx as u16, dy as u16)
    }

    /// Generate a self-documenting custom `.ini` theme template from this theme.
    pub fn export_template(&self) -> String {
        format!(
            "\
# hogwatch custom theme template
# Save as <your-name>.ini in the custom themes folder shown by --list-themes
# Any omitted color inherits automatically from `extends = {id}`.
# Switch live in the GUI header or press `p` in hogwatch-tui, or launch with `--theme <your-name>`.

name = {name} Custom
description = Custom theme based on {name}
extends = {id}
light = {light}

# OLED burn-in protection (true-black smooth 1-px serpentine shift; zero layout jitter)
oled_shift = {oled_shift}
shift_interval_secs = {interval}
shift_radius_px = {radius}

# Surfaces
bg = {bg}
panel = {panel}
card = {card}
card_hi = {card_hi}
track = {track}
row_alt = {row_alt}
row_hover = {row_hover}
row_sel = {row_sel}
border = {border}

# Typography
text = {text}
text2 = {text2}
text3 = {text3}

# Primary telemetry accents
cpu = {cpu}
ram = {ram}
gpu = {gpu}
vram = {vram}

# Alert severities
crit = {crit}
warn = {warn}
info = {info}

# Category pills
owner_agent = {owner_agent}
owner_game = {owner_game}
owner_app = {owner_app}
owner_bg = {owner_bg}
owner_sys = {owner_sys}

# AI agent accents
claude = {claude}
agy = {agy}
codex = {codex}
vibe = {vibe}
gemini = {gemini}
cursor = {cursor}
local_ai = {local_ai}
other_ai = {other_ai}
",
            id = self.id,
            name = self.name,
            light = self.light,
            oled_shift = self.oled_shift,
            interval = self.shift_interval_secs,
            radius = self.shift_radius_px,
            bg = self.bg.to_hex(),
            panel = self.panel.to_hex(),
            card = self.card.to_hex(),
            card_hi = self.card_hi.to_hex(),
            track = self.track.to_hex(),
            row_alt = self.row_alt.to_hex(),
            row_hover = self.row_hover.to_hex(),
            row_sel = self.row_sel.to_hex(),
            border = self.border.to_hex(),
            text = self.text.to_hex(),
            text2 = self.text2.to_hex(),
            text3 = self.text3.to_hex(),
            cpu = self.cpu.to_hex(),
            ram = self.ram.to_hex(),
            gpu = self.gpu.to_hex(),
            vram = self.vram.to_hex(),
            crit = self.crit.to_hex(),
            warn = self.warn.to_hex(),
            info = self.info.to_hex(),
            owner_agent = self.owner_agent.to_hex(),
            owner_game = self.owner_game.to_hex(),
            owner_app = self.owner_app.to_hex(),
            owner_bg = self.owner_bg.to_hex(),
            owner_sys = self.owner_sys.to_hex(),
            claude = self.claude.to_hex(),
            agy = self.agy.to_hex(),
            codex = self.codex.to_hex(),
            vibe = self.vibe.to_hex(),
            gemini = self.gemini.to_hex(),
            cursor = self.cursor.to_hex(),
            local_ai = self.local_ai.to_hex(),
            other_ai = self.other_ai.to_hex(),
        )
    }

    /// Louisiana wild hog. Copper, water, cypress and iris identify CPU,
    /// memory, GPU and VRAM respectively, on bristle brown and tusk ivory.
    pub fn hog() -> Self {
        Self {
            id: HOG_ID.into(),
            name: "Hog".into(),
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

    pub fn midnight() -> Self {
        Self {
            id: "midnight".into(),
            name: "Midnight".into(),
            description: "Obsidian dark slate tuned for side-monitor telemetry".into(),
            light: false,
            oled_shift: false,
            shift_interval_secs: 45,
            shift_radius_px: 2,
            bg: Rgb(0x0D, 0x0F, 0x13),
            panel: Rgb(0x12, 0x15, 0x1B),
            card: Rgb(0x17, 0x1B, 0x22),
            card_hi: Rgb(0x1F, 0x24, 0x2D),
            track: Rgb(0x24, 0x29, 0x33),
            row_alt: Rgb(0x14, 0x17, 0x1D),
            row_hover: Rgb(0x1C, 0x21, 0x2A),
            row_sel: Rgb(0x22, 0x29, 0x37),
            border: Rgb(0x23, 0x28, 0x32),
            text: Rgb(0xE7, 0xEA, 0xF0),
            text2: Rgb(0xA3, 0xAB, 0xBA),
            text3: Rgb(0x6A, 0x73, 0x84),
            cpu: Rgb(0x38, 0xBD, 0xF8),
            ram: Rgb(0xA7, 0x8B, 0xFA),
            gpu: Rgb(0x34, 0xD3, 0x99),
            vram: Rgb(0xFB, 0xBF, 0x24),
            crit: Rgb(0xF4, 0x3F, 0x5E),
            warn: Rgb(0xF5, 0x9E, 0x0B),
            info: Rgb(0x60, 0xA5, 0xFA),
            owner_agent: Rgb(0xE8, 0x79, 0xF9),
            owner_game: Rgb(0xA3, 0xE6, 0x35),
            owner_app: Rgb(0x60, 0xA5, 0xFA),
            owner_bg: Rgb(0xFB, 0x92, 0x3C),
            owner_sys: Rgb(0x94, 0xA3, 0xB8),
            claude: Rgb(0xE0, 0x8A, 0x5E),
            agy: Rgb(0x7C, 0xA8, 0xFF),
            codex: Rgb(0xD4, 0xD8, 0xE0),
            vibe: Rgb(0xFF, 0x8A, 0x3D),
            gemini: Rgb(0x8E, 0xB8, 0xFF),
            cursor: Rgb(0xC0, 0xC4, 0xCC),
            local_ai: Rgb(0x5E, 0xEA, 0xD4),
            other_ai: Rgb(0xE8, 0x79, 0xF9),
        }
    }

    /// True-black low-brightness OLED theme with automatic serpentine pixel-shifting to prevent burn-in.
    pub fn oled() -> Self {
        Self {
            id: "oled".into(),
            name: "OLED".into(),
            description: "True-black low-brightness theme with automatic burn-in pixel shifting"
                .into(),
            light: false,
            oled_shift: true,
            shift_interval_secs: 45,
            shift_radius_px: 2,
            bg: Rgb(0x00, 0x00, 0x00),
            panel: Rgb(0x00, 0x00, 0x00),
            card: Rgb(0x05, 0x06, 0x08),
            card_hi: Rgb(0x0B, 0x0D, 0x12),
            track: Rgb(0x12, 0x15, 0x1C),
            row_alt: Rgb(0x03, 0x04, 0x06),
            row_hover: Rgb(0x0B, 0x0E, 0x14),
            row_sel: Rgb(0x10, 0x15, 0x1F),
            border: Rgb(0x16, 0x1A, 0x22),
            text: Rgb(0x9A, 0xA3, 0xB2),
            text2: Rgb(0x6E, 0x77, 0x87),
            text3: Rgb(0x56, 0x60, 0x70),
            cpu: Rgb(0x36, 0x7A, 0xA8),
            ram: Rgb(0x6E, 0x5D, 0xA0),
            gpu: Rgb(0x28, 0x82, 0x62),
            vram: Rgb(0x9B, 0x74, 0x24),
            crit: Rgb(0xA8, 0x38, 0x48),
            warn: Rgb(0x9E, 0x6C, 0x1C),
            info: Rgb(0x44, 0x72, 0xA8),
            owner_agent: Rgb(0x98, 0x52, 0xA6),
            owner_game: Rgb(0x6B, 0x94, 0x2E),
            owner_app: Rgb(0x44, 0x72, 0xA8),
            owner_bg: Rgb(0xA2, 0x61, 0x2D),
            owner_sys: Rgb(0x60, 0x6A, 0x7A),
            claude: Rgb(0x9A, 0x60, 0x42),
            agy: Rgb(0x54, 0x74, 0xAE),
            codex: Rgb(0x88, 0x8E, 0x99),
            vibe: Rgb(0xA6, 0x5D, 0x2C),
            gemini: Rgb(0x5E, 0x7E, 0xB2),
            cursor: Rgb(0x7D, 0x82, 0x8C),
            local_ai: Rgb(0x3D, 0x96, 0x88),
            other_ai: Rgb(0x98, 0x52, 0xA6),
        }
    }

    pub fn nord() -> Self {
        Self {
            id: "nord".into(),
            name: "Nord".into(),
            description: "Arctic polar-night dark palette with frost and aurora accents".into(),
            light: false,
            oled_shift: false,
            shift_interval_secs: 45,
            shift_radius_px: 2,
            bg: Rgb(0x24, 0x29, 0x33),
            panel: Rgb(0x2A, 0x30, 0x3C),
            card: Rgb(0x2E, 0x34, 0x40),
            card_hi: Rgb(0x3B, 0x42, 0x52),
            track: Rgb(0x43, 0x4C, 0x5E),
            row_alt: Rgb(0x29, 0x2F, 0x3B),
            row_hover: Rgb(0x35, 0x3C, 0x4A),
            row_sel: Rgb(0x3D, 0x46, 0x57),
            border: Rgb(0x43, 0x4C, 0x5E),
            text: Rgb(0xEC, 0xEF, 0xF4),
            text2: Rgb(0xD8, 0xDE, 0xE9),
            text3: Rgb(0x88, 0x92, 0xA4),
            cpu: Rgb(0x88, 0xC0, 0xD0),
            ram: Rgb(0xB4, 0x8E, 0xAD),
            gpu: Rgb(0xA3, 0xBE, 0x8C),
            vram: Rgb(0xEB, 0xCB, 0x8B),
            crit: Rgb(0xBF, 0x61, 0x6A),
            warn: Rgb(0xD0, 0x87, 0x70),
            info: Rgb(0x81, 0xA1, 0xC1),
            owner_agent: Rgb(0xB4, 0x8E, 0xAD),
            owner_game: Rgb(0xA3, 0xBE, 0x8C),
            owner_app: Rgb(0x81, 0xA1, 0xC1),
            owner_bg: Rgb(0xD0, 0x87, 0x70),
            owner_sys: Rgb(0x9A, 0xA5, 0xB8),
            claude: Rgb(0xD0, 0x87, 0x70),
            agy: Rgb(0x88, 0xC0, 0xD0),
            codex: Rgb(0xD8, 0xDE, 0xE9),
            vibe: Rgb(0xEB, 0xCB, 0x8B),
            gemini: Rgb(0x81, 0xA1, 0xC1),
            cursor: Rgb(0xC8, 0xD0, 0xDD),
            local_ai: Rgb(0x8F, 0xBC, 0xBB),
            other_ai: Rgb(0xB4, 0x8E, 0xAD),
        }
    }

    pub fn gruvbox() -> Self {
        Self {
            id: "gruvbox".into(),
            name: "Gruvbox".into(),
            description: "Warm retro groove dark-hard palette with earthy contrast".into(),
            light: false,
            oled_shift: false,
            shift_interval_secs: 45,
            shift_radius_px: 2,
            bg: Rgb(0x1D, 0x20, 0x21),
            panel: Rgb(0x23, 0x23, 0x23),
            card: Rgb(0x28, 0x28, 0x28),
            card_hi: Rgb(0x32, 0x30, 0x2F),
            track: Rgb(0x3C, 0x38, 0x36),
            row_alt: Rgb(0x22, 0x22, 0x22),
            row_hover: Rgb(0x30, 0x2D, 0x2B),
            row_sel: Rgb(0x3C, 0x38, 0x36),
            border: Rgb(0x45, 0x40, 0x3D),
            text: Rgb(0xEB, 0xDB, 0xB2),
            text2: Rgb(0xBD, 0xAE, 0x93),
            text3: Rgb(0x92, 0x83, 0x74),
            cpu: Rgb(0x83, 0xA5, 0x98),
            ram: Rgb(0xD3, 0x86, 0x9B),
            gpu: Rgb(0xB8, 0xBB, 0x26),
            vram: Rgb(0xFA, 0xBD, 0x2F),
            crit: Rgb(0xFB, 0x49, 0x34),
            warn: Rgb(0xFE, 0x80, 0x19),
            info: Rgb(0x83, 0xA5, 0x98),
            owner_agent: Rgb(0xD3, 0x86, 0x9B),
            owner_game: Rgb(0xB8, 0xBB, 0x26),
            owner_app: Rgb(0x83, 0xA5, 0x98),
            owner_bg: Rgb(0xFE, 0x80, 0x19),
            owner_sys: Rgb(0xA8, 0x99, 0x84),
            claude: Rgb(0xFE, 0x80, 0x19),
            agy: Rgb(0x83, 0xA5, 0x98),
            codex: Rgb(0xD5, 0xC4, 0xA1),
            vibe: Rgb(0xFA, 0xBD, 0x2F),
            gemini: Rgb(0x8E, 0xC0, 0x7C),
            cursor: Rgb(0xBD, 0xAE, 0x93),
            local_ai: Rgb(0x8E, 0xC0, 0x7C),
            other_ai: Rgb(0xD3, 0x86, 0x9B),
        }
    }

    pub fn tokyo_night() -> Self {
        Self {
            id: "tokyo-night".into(),
            name: "Tokyo Night".into(),
            description: "Deep indigo night palette with crisp neon-pastels".into(),
            light: false,
            oled_shift: false,
            shift_interval_secs: 45,
            shift_radius_px: 2,
            bg: Rgb(0x16, 0x16, 0x1E),
            panel: Rgb(0x1A, 0x1B, 0x26),
            card: Rgb(0x1F, 0x23, 0x35),
            card_hi: Rgb(0x29, 0x2E, 0x42),
            track: Rgb(0x2E, 0x34, 0x4E),
            row_alt: Rgb(0x1B, 0x1D, 0x2B),
            row_hover: Rgb(0x24, 0x28, 0x3B),
            row_sel: Rgb(0x2C, 0x32, 0x4C),
            border: Rgb(0x31, 0x37, 0x52),
            text: Rgb(0xC0, 0xCA, 0xF5),
            text2: Rgb(0x9A, 0xA5, 0xCE),
            text3: Rgb(0x56, 0x5F, 0x89),
            cpu: Rgb(0x7A, 0xA2, 0xF7),
            ram: Rgb(0xBB, 0x9A, 0xF7),
            gpu: Rgb(0x9E, 0xCE, 0x6A),
            vram: Rgb(0xE0, 0xAF, 0x68),
            crit: Rgb(0xF7, 0x76, 0x8E),
            warn: Rgb(0xFF, 0x9E, 0x64),
            info: Rgb(0x7D, 0xCF, 0xFF),
            owner_agent: Rgb(0xBB, 0x9A, 0xF7),
            owner_game: Rgb(0x9E, 0xCE, 0x6A),
            owner_app: Rgb(0x7A, 0xA2, 0xF7),
            owner_bg: Rgb(0xFF, 0x9E, 0x64),
            owner_sys: Rgb(0x88, 0x92, 0xB8),
            claude: Rgb(0xFF, 0x9E, 0x64),
            agy: Rgb(0x7D, 0xCF, 0xFF),
            codex: Rgb(0xC0, 0xCA, 0xF5),
            vibe: Rgb(0xE0, 0xAF, 0x68),
            gemini: Rgb(0x7A, 0xA2, 0xF7),
            cursor: Rgb(0xA9, 0xB1, 0xD6),
            local_ai: Rgb(0x73, 0xDA, 0xCA),
            other_ai: Rgb(0xBB, 0x9A, 0xF7),
        }
    }

    pub fn catppuccin() -> Self {
        Self {
            id: "catppuccin".into(),
            name: "Catppuccin".into(),
            description: "Soothing Catppuccin Mocha pastel dark palette".into(),
            light: false,
            oled_shift: false,
            shift_interval_secs: 45,
            shift_radius_px: 2,
            bg: Rgb(0x18, 0x18, 0x25),
            panel: Rgb(0x1E, 0x1E, 0x2E),
            card: Rgb(0x24, 0x25, 0x38),
            card_hi: Rgb(0x31, 0x32, 0x44),
            track: Rgb(0x3B, 0x3D, 0x52),
            row_alt: Rgb(0x1F, 0x20, 0x30),
            row_hover: Rgb(0x29, 0x2B, 0x3D),
            row_sel: Rgb(0x34, 0x36, 0x4B),
            border: Rgb(0x3B, 0x3D, 0x52),
            text: Rgb(0xCD, 0xD6, 0xF4),
            text2: Rgb(0xA6, 0xAD, 0xC8),
            text3: Rgb(0x6C, 0x70, 0x86),
            cpu: Rgb(0x89, 0xB4, 0xFA),
            ram: Rgb(0xCB, 0xA6, 0xF7),
            gpu: Rgb(0xA6, 0xE3, 0xA1),
            vram: Rgb(0xF9, 0xE2, 0xAF),
            crit: Rgb(0xF3, 0x8B, 0xA8),
            warn: Rgb(0xFA, 0xB3, 0x87),
            info: Rgb(0x74, 0xC7, 0xEC),
            owner_agent: Rgb(0xF5, 0xC2, 0xE7),
            owner_game: Rgb(0xA6, 0xE3, 0xA1),
            owner_app: Rgb(0x89, 0xB4, 0xFA),
            owner_bg: Rgb(0xFA, 0xB3, 0x87),
            owner_sys: Rgb(0x93, 0x99, 0xB2),
            claude: Rgb(0xFA, 0xB3, 0x87),
            agy: Rgb(0x89, 0xDC, 0xEB),
            codex: Rgb(0xBA, 0xC2, 0xDE),
            vibe: Rgb(0xF9, 0xE2, 0xAF),
            gemini: Rgb(0x89, 0xB4, 0xFA),
            cursor: Rgb(0xB4, 0xBE, 0xFE),
            local_ai: Rgb(0x94, 0xE2, 0xD5),
            other_ai: Rgb(0xF5, 0xC2, 0xE7),
        }
    }

    pub fn daylight() -> Self {
        Self {
            id: "daylight".into(),
            name: "Daylight".into(),
            description: "Crisp high-legibility light theme for bright rooms and laptops".into(),
            light: true,
            oled_shift: false,
            shift_interval_secs: 45,
            shift_radius_px: 2,
            bg: Rgb(0xF2, 0xF4, 0xF8),
            panel: Rgb(0xFF, 0xFF, 0xFF),
            card: Rgb(0xFF, 0xFF, 0xFF),
            card_hi: Rgb(0xEA, 0xEE, 0xF3),
            track: Rgb(0xDC, 0xE2, 0xEA),
            row_alt: Rgb(0xF8, 0xFA, 0xFC),
            row_hover: Rgb(0xEB, 0xF0, 0xF6),
            row_sel: Rgb(0xDC, 0xEB, 0xFD),
            border: Rgb(0xD0, 0xD7, 0xDE),
            text: Rgb(0x1F, 0x23, 0x28),
            text2: Rgb(0x4E, 0x57, 0x62),
            text3: Rgb(0x59, 0x63, 0x6E),
            cpu: Rgb(0x09, 0x69, 0xDA),
            ram: Rgb(0x82, 0x50, 0xDF),
            gpu: Rgb(0x1A, 0x7F, 0x37),
            vram: Rgb(0x9A, 0x67, 0x00),
            crit: Rgb(0xCF, 0x22, 0x2E),
            warn: Rgb(0x9A, 0x57, 0x00),
            info: Rgb(0x09, 0x69, 0xDA),
            owner_agent: Rgb(0x82, 0x50, 0xDF),
            owner_game: Rgb(0x1A, 0x7F, 0x37),
            owner_app: Rgb(0x09, 0x69, 0xDA),
            owner_bg: Rgb(0xBC, 0x4C, 0x00),
            owner_sys: Rgb(0x57, 0x60, 0x6A),
            claude: Rgb(0xBC, 0x4C, 0x00),
            agy: Rgb(0x09, 0x69, 0xDA),
            codex: Rgb(0x24, 0x29, 0x2F),
            vibe: Rgb(0xB3, 0x59, 0x00),
            gemini: Rgb(0x1F, 0x6F, 0xEB),
            cursor: Rgb(0x42, 0x4A, 0x53),
            local_ai: Rgb(0x0F, 0x76, 0x6E),
            other_ai: Rgb(0x82, 0x50, 0xDF),
        }
    }
}

/// 1-step serpentine (boustrophedon) path across `[0..w) × [0..h)` that moves back-and-forth without
/// wrapping jumps so consecutive steps always differ by at most 1 pixel/cell in Manhattan distance.
fn serpentine_pos(step: u64, w: u64, h: u64) -> (u8, u8) {
    let total = (w * h).max(1);
    if total == 1 {
        return (0, 0);
    }
    let period = 2 * (total - 1);
    let idx = step % period;
    let linear = if idx < total { idx } else { period - idx };
    let y = linear / w;
    let x_in_row = linear % w;
    let x = if y.is_multiple_of(2) {
        x_in_row
    } else {
        w - 1 - x_in_row
    };
    (x as u8, y as u8)
}

pub fn builtin_themes() -> Vec<Theme> {
    vec![
        Theme::hog(),
        Theme::midnight(),
        Theme::oled(),
        Theme::nord(),
        Theme::gruvbox(),
        Theme::tokyo_night(),
        Theme::catppuccin(),
        Theme::daylight(),
    ]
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

/// Validate a theme identifier slug (`a-z`, `0-9`, `-`, `_`, 1..=48 chars).
pub fn sanitize_theme_id(s: &str) -> Option<String> {
    let trimmed = s.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.len() > 48 {
        return None;
    }
    if trimmed
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        Some(trimmed)
    } else {
        None
    }
}

/// Raw parsed key-value pairs for one `.ini` theme file (used to resolve `extends` chains cleanly).
#[derive(Debug, Clone)]
struct RawThemeIni {
    id: String,
    extends: Option<String>,
    pairs: Vec<(String, String)>,
}

fn parse_ini_pairs(id: String, text: &str) -> RawThemeIni {
    let mut extends = None;
    let mut pairs = Vec::new();
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with(';')
            || line.starts_with('[')
        {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let trimmed_v = v.trim();
        let val = if let Some(inner) = trimmed_v
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
        {
            inner.trim().to_string()
        } else if key == "name" || key == "description" {
            // Preserve `#` inside free-text descriptions (e.g. `Pure #000000 black`); only strip `;` comments.
            trimmed_v
                .split(" ;")
                .next()
                .unwrap_or("")
                .trim()
                .to_string()
        } else if let Some(rest) = trimmed_v.strip_prefix('#') {
            let hex_part = rest
                .split(|c: char| c.is_whitespace() || c == '#' || c == ';')
                .next()
                .unwrap_or("");
            format!("#{hex_part}")
        } else {
            trimmed_v
                .split(['#', ';'])
                .next()
                .unwrap_or("")
                .trim()
                .to_string()
        };
        if key == "extends" {
            extends = sanitize_theme_id(&val);
        } else {
            pairs.push((key, val));
        }
    }
    RawThemeIni { id, extends, pairs }
}

/// Decode UTF-8 (with or without BOM) or UTF-16 LE/BE with BOM (common PowerShell 5 `Out-File` output).
fn decode_theme_bytes(buf: &[u8]) -> Option<String> {
    if let Some(rest) = buf.strip_prefix(&[0xFF, 0xFE]) {
        let (pairs, rem) = rest.as_chunks::<2>();
        if !rem.is_empty() {
            return None;
        }
        let u16s: Vec<u16> = pairs.iter().copied().map(u16::from_le_bytes).collect();
        String::from_utf16(&u16s).ok()
    } else if let Some(rest) = buf.strip_prefix(&[0xFE, 0xFF]) {
        let (pairs, rem) = rest.as_chunks::<2>();
        if !rem.is_empty() {
            return None;
        }
        let u16s: Vec<u16> = pairs.iter().copied().map(u16::from_be_bytes).collect();
        String::from_utf16(&u16s).ok()
    } else {
        let rest = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(buf);
        String::from_utf8(rest.to_vec()).ok()
    }
}

fn apply_pairs(t: &mut Theme, id: &str, pairs: &[(String, String)]) {
    t.id = id.to_string();
    let mut custom_name = None;
    for (k, v) in pairs {
        match k.as_str() {
            "name" => {
                let clean = sanitize_meta(v, 32);
                if !clean.is_empty() {
                    custom_name = Some(clean);
                }
            }
            "description" => t.description = sanitize_meta(v, 96),
            "light" => {
                if let Ok(b) = v.parse() {
                    t.light = b;
                }
            }
            "oled_shift" => {
                if let Ok(b) = v.parse() {
                    t.oled_shift = b;
                }
            }
            "shift_interval_secs" => {
                if let Ok(s) = v.parse::<i64>() {
                    t.shift_interval_secs = s.clamp(10, 600) as u16;
                }
            }
            "shift_radius_px" => {
                if let Ok(r) = v.parse::<i64>() {
                    t.shift_radius_px = r.clamp(1, 6) as u8;
                }
            }
            "bg" => set_hex(&mut t.bg, v),
            "panel" => set_hex(&mut t.panel, v),
            "card" => set_hex(&mut t.card, v),
            "card_hi" => set_hex(&mut t.card_hi, v),
            "track" => set_hex(&mut t.track, v),
            "row_alt" => set_hex(&mut t.row_alt, v),
            "row_hover" => set_hex(&mut t.row_hover, v),
            "row_sel" => set_hex(&mut t.row_sel, v),
            "border" => set_hex(&mut t.border, v),
            "text" => set_hex(&mut t.text, v),
            "text2" => set_hex(&mut t.text2, v),
            "text3" => set_hex(&mut t.text3, v),
            "cpu" => set_hex(&mut t.cpu, v),
            "ram" => set_hex(&mut t.ram, v),
            "gpu" => set_hex(&mut t.gpu, v),
            "vram" => set_hex(&mut t.vram, v),
            "crit" => set_hex(&mut t.crit, v),
            "warn" => set_hex(&mut t.warn, v),
            "info" => set_hex(&mut t.info, v),
            "owner_agent" => set_hex(&mut t.owner_agent, v),
            "owner_game" => set_hex(&mut t.owner_game, v),
            "owner_app" => set_hex(&mut t.owner_app, v),
            "owner_bg" => set_hex(&mut t.owner_bg, v),
            "owner_sys" => set_hex(&mut t.owner_sys, v),
            "claude" => set_hex(&mut t.claude, v),
            "agy" => set_hex(&mut t.agy, v),
            "codex" => set_hex(&mut t.codex, v),
            "vibe" => set_hex(&mut t.vibe, v),
            "gemini" => set_hex(&mut t.gemini, v),
            "cursor" => set_hex(&mut t.cursor, v),
            "local_ai" => set_hex(&mut t.local_ai, v),
            "other_ai" => set_hex(&mut t.other_ai, v),
            _ => {}
        }
    }
    t.name = custom_name.unwrap_or_else(|| title_case_slug(id));
}

fn set_hex(dst: &mut Rgb, v: &str) {
    if let Some(c) = Rgb::from_hex(v) {
        *dst = c;
    }
}

fn title_case_slug(slug: &str) -> String {
    slug.split(['-', '_'])
        .filter(|s| !s.is_empty())
        .map(|w| {
            let mut ch = w.chars();
            match ch.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + ch.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Ordered catalog of built-in themes plus any user custom `.ini` themes discovered on disk.
#[derive(Debug, Clone)]
pub struct ThemeRegistry {
    themes: Vec<Theme>,
}

impl ThemeRegistry {
    /// Load all built-in themes and merge any valid `.ini` files from `%LOCALAPPDATA%\hogwatch\themes\`.
    pub fn load() -> Self {
        let mut custom = Vec::new();
        if let Some(dir) = themes_dir()
            && let Ok(entries) = std::fs::read_dir(dir)
        {
            for entry in entries.flatten().take(MAX_CUSTOM_THEMES * 8) {
                if custom.len() >= MAX_CUSTOM_THEMES {
                    break;
                }
                let path = entry.path();
                if !path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("ini"))
                {
                    continue;
                }
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if !meta.is_file() || meta.len() > MAX_THEME_FILE_BYTES {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let Some(id) = sanitize_theme_id(stem) else {
                    continue;
                };
                if let Ok(file) = std::fs::File::open(&path) {
                    let mut buf = Vec::new();
                    if file
                        .take(MAX_THEME_FILE_BYTES + 1)
                        .read_to_end(&mut buf)
                        .is_ok()
                        && (buf.len() as u64) <= MAX_THEME_FILE_BYTES
                        && let Some(text) = decode_theme_bytes(&buf)
                    {
                        custom.push((id, text));
                    }
                }
            }
        }
        Self::from_custom_sources(&custom)
    }

    /// Build a registry from built-ins plus in-memory `(id, ini_text)` pairs (unit-testable).
    pub fn from_custom_sources(custom: &[(String, String)]) -> Self {
        let mut themes = builtin_themes();
        let builtin_map: HashMap<String, Theme> =
            themes.iter().map(|t| (t.id.clone(), t.clone())).collect();

        let mut raw_map: HashMap<String, RawThemeIni> = HashMap::new();
        let mut order = Vec::new();
        for (id, text) in custom {
            if let Some(clean_id) = sanitize_theme_id(id) {
                if !raw_map.contains_key(&clean_id) {
                    order.push(clean_id.clone());
                }
                raw_map.insert(clean_id.clone(), parse_ini_pairs(clean_id, text));
            }
        }
        order.sort();

        for id in order {
            let resolved = resolve_raw(&id, &raw_map, &builtin_map, 0);
            if let Some(existing) = themes.iter_mut().find(|t| t.id == resolved.id) {
                *existing = resolved;
            } else {
                themes.push(resolved);
            }
        }
        Self { themes }
    }

    pub fn all(&self) -> &[Theme] {
        &self.themes
    }

    pub fn find(&self, id: &str) -> Option<&Theme> {
        let needle = id.trim().to_ascii_lowercase();
        self.themes.iter().find(|t| t.id == needle)
    }

    pub fn resolve(&self, id: &str) -> &Theme {
        self.find(id).unwrap_or(&self.themes[0])
    }

    pub fn next_after(&self, id: &str) -> &Theme {
        let needle = id.trim().to_ascii_lowercase();
        let pos = self.themes.iter().position(|t| t.id == needle).unwrap_or(0);
        &self.themes[(pos + 1) % self.themes.len()]
    }
}

fn resolve_raw(
    id: &str,
    raw_map: &HashMap<String, RawThemeIni>,
    builtin_map: &HashMap<String, Theme>,
    depth: usize,
) -> Theme {
    let Some(raw) = raw_map.get(id) else {
        return builtin_map.get(id).cloned().unwrap_or_else(Theme::midnight);
    };
    let mut base = if depth >= MAX_EXTENDS_DEPTH {
        Theme::midnight()
    } else if let Some(parent_id) = &raw.extends {
        if parent_id == id {
            builtin_map
                .get(parent_id)
                .cloned()
                .unwrap_or_else(Theme::midnight)
        } else if raw_map.contains_key(parent_id) {
            resolve_raw(parent_id, raw_map, builtin_map, depth + 1)
        } else {
            builtin_map
                .get(parent_id)
                .cloned()
                .unwrap_or_else(Theme::midnight)
        }
    } else {
        builtin_map.get(id).cloned().unwrap_or_else(Theme::midnight)
    };
    apply_pairs(&mut base, &raw.id, &raw.pairs);
    base
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hog_exports_inherits_and_keeps_its_labels_readable() {
        let hog = Theme::hog();
        let ini = hog.export_template();
        assert!(ini.contains("extends = hog"));
        let registry = ThemeRegistry::from_custom_sources(&[("my-hog".into(), ini)]);
        assert_eq!(registry.resolve("Hog").name, "Hog");
        assert_eq!(registry.resolve("").id, DEFAULT_THEME);
        let custom = registry.find("my-hog").unwrap();
        assert_eq!(custom.gpu, hog.gpu);
        assert_eq!(custom.bg, hog.bg);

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
        for bg in [
            hog.bg,
            hog.panel,
            hog.card,
            hog.card_hi,
            hog.row_alt,
            hog.row_hover,
            hog.row_sel,
        ] {
            for fg in [
                hog.text,
                hog.text2,
                hog.text3,
                hog.cpu,
                hog.ram,
                hog.gpu,
                hog.vram,
                hog.crit,
                hog.warn,
                hog.info,
                hog.owner_agent,
                hog.owner_game,
                hog.owner_app,
                hog.owner_bg,
                hog.owner_sys,
                hog.claude,
                hog.agy,
                hog.codex,
                hog.vibe,
                hog.gemini,
                hog.cursor,
                hog.local_ai,
                hog.other_ai,
            ] {
                let contrast = (luminance(fg) + 0.05) / (luminance(bg) + 0.05);
                assert!(contrast >= 4.5, "{fg:?} on {bg:?} has contrast {contrast}");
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
        let decoded = decode_theme_bytes(&utf16_bytes).expect("utf16 le");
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

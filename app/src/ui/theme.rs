//! Dynamic GUI palette, system font loading, and egui visuals backed by `hogwatch_engine::theme::Theme`.

use std::cell::Cell;
use std::sync::{Arc, LazyLock};

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
    Visuals,
    theme::{DefaultStyle, StyleProvider},
    widget_style::{ButtonStyle, CheckboxStyle, StyleArgs},
};
use hogwatch_core::{AgentKind, OwnerKind, Severity};
use hogwatch_engine::theme::{Rgb, Theme};

#[inline]
pub const fn to_c32(c: Rgb) -> Color32 {
    Color32::from_rgb(c.0, c.1, c.2)
}

#[derive(Debug, Clone, Copy)]
pub struct GuiPalette {
    pub light: bool,
    pub oled_shift: bool,
    pub bg: Color32,
    pub panel: Color32,
    pub card: Color32,
    pub card_hi: Color32,
    pub track: Color32,
    pub row_alt: Color32,
    pub row_hover: Color32,
    pub row_sel: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text2: Color32,
    pub text3: Color32,
    pub cpu: Color32,
    pub ram: Color32,
    pub gpu: Color32,
    pub vram: Color32,
    pub crit: Color32,
    pub warn: Color32,
    pub info: Color32,
    pub owner_agent: Color32,
    pub owner_game: Color32,
    pub owner_app: Color32,
    pub owner_bg: Color32,
    pub owner_sys: Color32,
    pub claude: Color32,
    pub agy: Color32,
    pub codex: Color32,
    pub vibe: Color32,
    pub gemini: Color32,
    pub cursor: Color32,
    pub local_ai: Color32,
    pub other_ai: Color32,
}

impl GuiPalette {
    pub fn from_theme(t: &Theme) -> Self {
        Self {
            light: t.light,
            oled_shift: t.oled_shift,
            bg: to_c32(t.bg),
            panel: to_c32(t.panel),
            card: to_c32(t.card),
            card_hi: to_c32(t.card_hi),
            track: to_c32(t.track),
            row_alt: to_c32(t.row_alt),
            row_hover: to_c32(t.row_hover),
            row_sel: to_c32(t.row_sel),
            border: to_c32(t.border),
            text: to_c32(t.text),
            text2: to_c32(t.text2),
            text3: to_c32(t.text3),
            cpu: to_c32(t.cpu),
            ram: to_c32(t.ram),
            gpu: to_c32(t.gpu),
            vram: to_c32(t.vram),
            crit: to_c32(t.crit),
            warn: to_c32(t.warn),
            info: to_c32(t.info),
            owner_agent: to_c32(t.owner_agent),
            owner_game: to_c32(t.owner_game),
            owner_app: to_c32(t.owner_app),
            owner_bg: to_c32(t.owner_bg),
            owner_sys: to_c32(t.owner_sys),
            claude: to_c32(t.claude),
            agy: to_c32(t.agy),
            codex: to_c32(t.codex),
            vibe: to_c32(t.vibe),
            gemini: to_c32(t.gemini),
            cursor: to_c32(t.cursor),
            local_ai: to_c32(t.local_ai),
            other_ai: to_c32(t.other_ai),
        }
    }
}

thread_local! {
    static ACTIVE: Cell<GuiPalette> = Cell::new(GuiPalette::from_theme(&Theme::hog()));
    static AIRCEO_LOGO: Cell<bool> = const { Cell::new(false) };
}

/// Whether the active theme shows the airceo logo. Every other theme shows the default one.
pub fn airceo_logo() -> bool {
    AIRCEO_LOGO.with(Cell::get)
}

#[inline]
pub fn pal() -> GuiPalette {
    ACTIVE.with(Cell::get)
}

pub fn set_active(t: &Theme) {
    let p = GuiPalette::from_theme(t);
    ACTIVE.with(|cell| cell.set(p));
    AIRCEO_LOGO.with(|cell| cell.set(t.id == hogwatch_engine::theme::AIRCEO_ID));
}

#[inline]
pub fn bg() -> Color32 {
    pal().bg
}
#[inline]
pub fn panel() -> Color32 {
    pal().panel
}
#[inline]
pub fn card() -> Color32 {
    pal().card
}
#[inline]
pub fn card_hi() -> Color32 {
    pal().card_hi
}
#[inline]
pub fn track() -> Color32 {
    pal().track
}
#[inline]
pub fn row_alt() -> Color32 {
    pal().row_alt
}
#[inline]
pub fn row_hover() -> Color32 {
    pal().row_hover
}
#[inline]
pub fn row_sel() -> Color32 {
    pal().row_sel
}
#[inline]
pub fn border() -> Color32 {
    pal().border
}
#[inline]
pub fn text() -> Color32 {
    pal().text
}
#[inline]
pub fn text2() -> Color32 {
    pal().text2
}
#[inline]
pub fn text3() -> Color32 {
    pal().text3
}
#[inline]
pub fn cpu() -> Color32 {
    pal().cpu
}
#[inline]
pub fn ram() -> Color32 {
    pal().ram
}
#[inline]
pub fn gpu() -> Color32 {
    pal().gpu
}
#[inline]
pub fn vram() -> Color32 {
    pal().vram
}
#[inline]
pub fn crit() -> Color32 {
    pal().crit
}
#[inline]
pub fn warn() -> Color32 {
    pal().warn
}

pub fn owner_color(k: OwnerKind) -> Color32 {
    let p = pal();
    match k {
        OwnerKind::Agent => p.owner_agent,
        OwnerKind::Game => p.owner_game,
        OwnerKind::App => p.owner_app,
        OwnerKind::Background => p.owner_bg,
        OwnerKind::System => p.owner_sys,
    }
}

pub fn agent_color(k: AgentKind) -> Color32 {
    let p = pal();
    match k {
        AgentKind::ClaudeCode => p.claude,
        AgentKind::Antigravity => p.agy,
        AgentKind::Codex => p.codex,
        AgentKind::MistralVibe => p.vibe,
        AgentKind::GeminiCli => p.gemini,
        AgentKind::Cursor => p.cursor,
        AgentKind::LocalModel => p.local_ai,
        AgentKind::OtherAi => p.other_ai,
    }
}

pub fn severity_color(s: Severity) -> Color32 {
    let p = pal();
    match s {
        Severity::Critical => p.crit,
        Severity::Warn => p.warn,
        Severity::Info => p.info,
    }
}

/// Blend `c` toward transparent: `a` in 0..=1.
pub fn alpha(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a.clamp(0.0, 1.0) * 255.0) as u8)
}

pub const SEMIBOLD: &str = "semibold";

static SEMIBOLD_FAMILY: LazyLock<FontFamily> =
    LazyLock::new(|| FontFamily::Name(Arc::from(SEMIBOLD)));

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, SEMIBOLD_FAMILY.clone())
}
pub fn body(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// Use Windows UI fonts when present (read at runtime, not shipped); drop redundant bundled fonts
/// when system fonts load cleanly so unused TTF bytes are not kept permanently in RAM.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    #[cfg(windows)]
    let dir = std::path::PathBuf::from(hogwatch_engine::sys::system_root()).join("Fonts");
    #[cfg(target_os = "linux")]
    let dir = std::path::PathBuf::from("/usr/share/fonts/truetype/dejavu");
    #[cfg(target_os = "macos")]
    let dir = std::path::PathBuf::from("/System/Library/Fonts/Supplemental");
    #[cfg(not(target_arch = "wasm32"))]
    let mut load = |key: &str, file: &str| -> bool {
        match std::fs::read(dir.join(file)) {
            Ok(bytes) => {
                fonts
                    .font_data
                    .insert(key.to_owned(), Arc::new(FontData::from_owned(bytes)));
                true
            }
            Err(_) => false,
        }
    };
    // A page cannot read the visitor's fonts. Selawik has the same metrics as Segoe UI.
    #[cfg(target_arch = "wasm32")]
    let (ui, sb, mono_ok) = {
        for (key, bytes) in [
            (
                "segoe",
                &include_bytes!("../../../web/fonts/selawk.ttf")[..],
            ),
            (
                "segoe-sb",
                include_bytes!("../../../web/fonts/selawksb.ttf"),
            ),
        ] {
            let data = Arc::new(FontData::from_static(bytes));
            fonts.font_data.insert(key.to_owned(), data);
        }
        (true, true, false)
    };
    #[cfg(target_os = "linux")]
    let (ui, sb, mono_ok) = (
        load("segoe", "DejaVuSans.ttf"),
        load("segoe-sb", "DejaVuSans-Bold.ttf"),
        load("cascadia", "DejaVuSansMono.ttf"),
    );
    #[cfg(target_os = "macos")]
    let (ui, sb, mono_ok) = (
        load("segoe", "Arial.ttf"),
        load("segoe-sb", "Arial Bold.ttf"),
        load("cascadia", "Andale Mono.ttf"),
    );
    #[cfg(windows)]
    let ui = load("segoe", "segoeui.ttf");
    #[cfg(windows)]
    let sb = load("segoe-sb", "seguisb.ttf");
    #[cfg(windows)]
    let mono_ok = load("cascadia", "CascadiaMono.ttf") || load("cascadia", "consola.ttf");

    if ui {
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe".into());
        for fam in fonts.families.values_mut() {
            fam.retain(|f| f != "Ubuntu-Light");
        }
        fonts.font_data.remove("Ubuntu-Light");
    }
    let mut semi = Vec::new();
    if sb {
        semi.push("segoe-sb".to_owned());
    }
    if let Some(prop) = fonts.families.get(&FontFamily::Proportional) {
        semi.extend(prop.iter().cloned());
    }
    fonts
        .families
        .insert(FontFamily::Name(Arc::from(SEMIBOLD)), semi);
    if mono_ok {
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "cascadia".into());
        for fam in fonts.families.values_mut() {
            fam.retain(|f| f != "Hack");
        }
        fonts.font_data.remove("Hack");
    }
    ctx.set_fonts(fonts);
}

/// Apply theme visuals & update the active thread-local palette (safe to call on live theme switch).
pub fn apply_visuals(ctx: &egui::Context, t: &Theme) {
    set_active(t);
    let p = pal();
    // egui keeps a style for light and one for dark, and follows the system between them. Pin the
    // one this theme fills in, or a system that is or turns light shows egui's own colors.
    ctx.set_theme(if t.light {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    });
    let mut v = if t.light {
        Visuals::light()
    } else {
        Visuals::dark()
    };
    v.panel_fill = p.bg;
    v.window_fill = p.card;
    v.extreme_bg_color = to_c32(if t.light {
        Rgb::blend(t.card, Rgb(255, 255, 255), 0.5)
    } else {
        Rgb::blend(t.bg, Rgb(0, 0, 0), 0.72)
    });
    v.faint_bg_color = p.row_alt;
    v.code.bg_color = to_c32(Rgb::blend(t.panel, t.bg, 0.5));
    v.window_stroke = Stroke::new(1.0_f32, p.border);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.override_text_color = None;
    v.hyperlink_color = p.cpu;
    v.selection.bg_fill = alpha(p.cpu, if t.light { 0.22 } else { 0.30 });
    v.selection.stroke = Stroke::new(1.0_f32, p.cpu);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = CornerRadius::same(6);
    }
    let hov_bg = to_c32(Rgb::blend(t.text, t.card_hi, 0.08));
    let hov_stroke = to_c32(Rgb::blend(
        t.text,
        t.border,
        if t.light { 0.20 } else { 0.16 },
    ));
    let act_bg = to_c32(Rgb::blend(
        t.text,
        t.card_hi,
        if t.light { 0.14 } else { 0.13 },
    ));
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text2);
    v.widgets.inactive.weak_bg_fill = p.card_hi;
    v.widgets.inactive.bg_fill = p.card_hi;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text2);
    v.widgets.hovered.weak_bg_fill = hov_bg;
    v.widgets.hovered.bg_fill = hov_bg;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, hov_stroke);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text);
    v.widgets.active.weak_bg_fill = act_bg;
    v.widgets.active.bg_fill = act_bg;
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.text);
    v.widgets.open.weak_bg_fill = act_bg;
    v.widgets.open.bg_fill = act_bg;
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, hov_stroke);
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, p.text);
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 4.0);
        s.spacing.interact_size.y = 26.0;
        s.interaction.tooltip_delay = 0.35;
        s.text_styles.insert(TextStyle::Body, body(13.5));
        s.text_styles.insert(TextStyle::Button, body(13.0));
        s.text_styles.insert(TextStyle::Small, body(11.5));
        s.text_styles.insert(TextStyle::Monospace, mono(12.5));
        s.text_styles.insert(TextStyle::Heading, semibold(17.0));
        s.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text2);
        // Keep the UI calm: no fades that would schedule extra repaints.
        s.animation_time = 0.0;
    });
}

/// egui 0.38 draws buttons, menus and checkboxes in the body font. Use [`TextStyle::Button`].
struct ButtonFont;

impl StyleProvider<ButtonStyle> for ButtonFont {
    fn style(&mut self, args: &StyleArgs<'_>) -> ButtonStyle {
        let mut style: ButtonStyle = DefaultStyle.style(args);
        style.atom_layout.text_style.font_id = TextStyle::Button.resolve(args.style);
        style
    }
}

impl StyleProvider<CheckboxStyle> for ButtonFont {
    fn style(&mut self, args: &StyleArgs<'_>) -> CheckboxStyle {
        let mut style: CheckboxStyle = DefaultStyle.style(args);
        style.atom_layout.text_style.font_id = TextStyle::Button.resolve(args.style);
        style
    }
}

pub fn apply(ctx: &egui::Context, t: &Theme) {
    ctx.add_widget_theme::<ButtonStyle>(ButtonFont);
    ctx.add_widget_theme::<CheckboxStyle>(ButtonFont);
    install_fonts(ctx);
    apply_visuals(ctx, t);
}

/// Run one frame without a window. Nothing paints, so the fonts have nowhere to be uploaded.
#[cfg(test)]
pub(super) fn headless(
    ctx: &egui::Context,
    input: egui::RawInput,
    draw: impl FnMut(&mut egui::Ui),
) -> egui::FullOutput {
    let mut out = ctx.run_ui(input, draw);
    out.textures_delta.clear();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_survive_the_system_switching_between_light_and_dark() {
        let ctx = egui::Context::default();
        let frame = |system| {
            let input = egui::RawInput {
                system_theme: Some(system),
                ..Default::default()
            };
            headless(&ctx, input, |_| {});
            ctx.global_style().visuals.panel_fill
        };
        frame(egui::Theme::Dark);
        let theme = hogwatch_engine::theme::ThemeRegistry::load()
            .resolve("oled")
            .clone();
        apply_visuals(&ctx, &theme);
        let dark = frame(egui::Theme::Dark);
        assert_eq!(dark, bg());
        assert_eq!(frame(egui::Theme::Light), dark);
    }

    #[test]
    fn install_fonts_and_all_builtin_themes_apply_cleanly() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        for t in hogwatch_engine::theme::builtin_themes() {
            apply_visuals(&ctx, &t);
            let _ = headless(&ctx, Default::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.label(egui::RichText::new(&t.name).font(semibold(14.0)));
                    ui.label(egui::RichText::new("mono").font(mono(12.0)));
                });
            });
        }
    }
}

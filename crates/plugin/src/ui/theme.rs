//! Colour tokens and fonts of the Digicore editor.
//!
//! Near-black ground, light line ink, grey hairlines and one orange accent that marks the single
//! active thing on screen (selected selector position, playing slice, active page, edited value).

use nih_plug_egui::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId};

/// Screen ground.
pub const VOID: Color32 = Color32::from_rgb(0x0A, 0x0A, 0x0A);
/// Recessed wells (waveform, sequencer grid).
pub const TELEMETRY: Color32 = Color32::from_rgb(0x07, 0x07, 0x07);
/// Card body, barely lifted from the ground: cards are mostly hairline outlines.
pub const CARD: Color32 = Color32::from_rgb(0x0C, 0x0C, 0x0C);
/// Raised surface (selected list row, pressed states).
pub const ELEVATED: Color32 = Color32::from_rgb(0x12, 0x12, 0x12);
/// Hover surface.
pub const HOVER: Color32 = Color32::from_rgb(0x1A, 0x1A, 0x1A);
/// Idle groove or track (unlit bars).
pub const TRACK: Color32 = Color32::from_rgb(0x2A, 0x2A, 0x2A);
/// 1 px structural hairline.
pub const HAIRLINE: Color32 = Color32::from_rgb(0x2A, 0x2A, 0x2A);
/// Stronger hairline for control outlines and hovered elements.
pub const HAIRLINE_HI: Color32 = Color32::from_rgb(0x3A, 0x3A, 0x3A);
/// The one accent.
pub const ACCENT: Color32 = Color32::from_rgb(0xFF, 0x5A, 0x1F);
/// Primary ink: values, names, line graphics.
pub const INK: Color32 = Color32::from_rgb(0xED, 0xED, 0xED);
/// Secondary ink: small uppercase labels.
pub const INK_SEC: Color32 = Color32::from_rgb(0x8A, 0x8A, 0x8A);
/// Muted ink: disabled and inactive text.
pub const INK_MUTED: Color32 = Color32::from_rgb(0x4E, 0x4E, 0x4E);

const GEIST: &str = "Geist";
const GEIST_MONO: &str = "Geist Mono";

/// `color` with a custom alpha (0..=255).
#[must_use]
pub fn with_alpha(c: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha)
}

/// Geist for names and titles.
#[must_use]
pub fn font_ui(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(GEIST.into()))
}

/// Geist Mono for numerals, labels and values.
#[must_use]
pub fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(GEIST_MONO.into()))
}

/// Registers Geist and Geist Mono (SIL OFL 1.1, `assets/fonts/`). Call once from the editor's build closure.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        GEIST.into(),
        std::sync::Arc::new(FontData::from_static(include_bytes!(
            "../../assets/fonts/Geist-Regular-Variable.ttf"
        ))),
    );
    fonts.font_data.insert(
        GEIST_MONO.into(),
        std::sync::Arc::new(FontData::from_static(include_bytes!(
            "../../assets/fonts/GeistMono-Regular-Variable.ttf"
        ))),
    );
    fonts
        .families
        .insert(FontFamily::Name(GEIST.into()), vec![GEIST.into()]);
    fonts
        .families
        .insert(FontFamily::Name(GEIST_MONO.into()), vec![GEIST_MONO.into()]);
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, GEIST.into());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, GEIST_MONO.into());
    ctx.set_fonts(fonts);
}

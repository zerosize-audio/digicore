//! LEDs: a small dot that glows with its brightness.

use nih_plug_egui::egui::{Color32, Painter, Pos2};

use crate::ui::theme::{TRACK, with_alpha};

/// Paints an LED of `color` at `brightness` (0..=255); dark, it shows as an unlit track dot.
pub fn paint(painter: &Painter, center: Pos2, radius: f32, color: Color32, brightness: u8) {
    painter.circle_filled(center, radius, TRACK);
    if brightness == 0 {
        return;
    }
    let b = f32::from(brightness) / 255.0;
    painter.circle_filled(center, radius * 3.0, with_alpha(color, (b * 36.0) as u8));
    painter.circle_filled(center, radius * 1.8, with_alpha(color, (b * 60.0) as u8));
    painter.circle_filled(center, radius, with_alpha(color, (40.0 + b * 215.0) as u8));
}

/// Paints the RGB LED from its three channels.
pub fn paint_rgb(painter: &Painter, center: Pos2, radius: f32, rgb: [u8; 3]) {
    let level = rgb.iter().copied().max().unwrap_or(0);
    if level == 0 {
        painter.circle_filled(center, radius, TRACK);
        return;
    }
    // Full-brightness hue; `level` drives the glow.
    let scale = 255.0 / f32::from(level);
    let c = Color32::from_rgb(
        (f32::from(rgb[0]) * scale) as u8,
        (f32::from(rgb[1]) * scale) as u8,
        (f32::from(rgb[2]) * scale) as u8,
    );
    paint(painter, center, radius, c, level);
}

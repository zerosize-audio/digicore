//! Momentary pad: a square button with its LED above the number.

use nih_plug_egui::egui::{self, Align2, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2};

use super::{led, text};
use crate::ui::theme::{ACCENT, CARD, HAIRLINE_HI, HOVER, INK, INK_SEC, font_mono};

/// What a pad shows.
#[derive(Debug, Clone, Copy, Default)]
pub struct PadView {
    /// Held here (mouse or computer keyboard).
    pub local: bool,
    /// Held as the firmware sees it (any source: editor, MIDI, host).
    pub held: bool,
    /// LED brightness, 0..=255.
    pub led: u8,
}

/// Draws pad `index` (0-based) into `rect`. The response is "pressed" while the pointer is down
/// on it.
pub fn pad(ui: &mut Ui, rect: Rect, index: usize, view: PadView) -> Response {
    let resp = ui
        .interact(rect, ui.id().with(("pad", index)), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    let down = view.local || view.held;
    let lit = down || view.led > 24;
    p.rect_filled(rect, 4.0, if down { HOVER } else { CARD });
    let border = if down {
        ACCENT
    } else if resp.hovered() {
        INK_SEC
    } else {
        HAIRLINE_HI
    };
    p.rect_stroke(rect, 4.0, Stroke::new(1.0_f32, border), StrokeKind::Inside);
    led::paint(
        p,
        pos2(rect.center().x, rect.top() + 23.0),
        3.0,
        ACCENT,
        view.led,
    );
    text(
        p,
        pos2(rect.center().x, rect.top() + 46.0),
        Align2::CENTER_CENTER,
        &(index + 1).to_string(),
        font_mono(18.0),
        if lit { INK } else { INK_SEC },
        2.0,
    );
    resp
}

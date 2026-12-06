//! Output level meter with a decaying peak hold.

use nih_plug::util::gain_to_db;
use nih_plug_egui::egui::{Painter, Rect, Stroke, Ui, pos2};

use crate::ui::theme::{ACCENT, INK, TRACK};

/// Bottom of the meter scale, dBFS.
const FLOOR_DB: f32 = -60.0;
/// Top of the scale, dBFS (a little headroom above full scale).
const TOP_DB: f32 = 6.0;
/// Peak hold fall rate, dB per second.
const FALL_DB_S: f32 = 24.0;

/// Position of `db` on the scale, 0..=1.
#[must_use]
pub fn db_frac(db: f32) -> f32 {
    ((db - FLOOR_DB) / (TOP_DB - FLOOR_DB)).clamp(0.0, 1.0)
}

/// Smooths a linear `peak` with a falling hold kept in egui's memory under `id`; returns dBFS.
pub fn ballistics(ui: &Ui, id: impl std::hash::Hash, peak: f32) -> f32 {
    let id = ui.id().with(id);
    let dt = ui.input(|i| i.unstable_dt).min(0.1);
    let db = if peak > 0.0 {
        gain_to_db(peak)
    } else {
        FLOOR_DB
    };
    let held = ui.ctx().data(|d| d.get_temp::<f32>(id)).unwrap_or(FLOOR_DB);
    let next = db.max(held - FALL_DB_S * dt).max(FLOOR_DB);
    ui.ctx().data_mut(|d| d.insert_temp(id, next));
    next
}

/// A horizontal meter: track, level, and a tick at 0 dBFS. Above 0 dBFS the level turns accent.
pub fn paint(painter: &Painter, rect: Rect, db: f32) {
    painter.rect_filled(rect, 0.0, TRACK);
    let mut lit = rect;
    lit.set_width(rect.width() * db_frac(db));
    painter.rect_filled(lit, 0.0, if db > 0.0 { ACCENT } else { INK });
    let zero = rect.left() + rect.width() * db_frac(0.0);
    painter.line_segment(
        [
            pos2(zero, rect.top() - 3.0),
            pos2(zero, rect.bottom() + 3.0),
        ],
        Stroke::new(1.0_f32, ACCENT),
    );
}

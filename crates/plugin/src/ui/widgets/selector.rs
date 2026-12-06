//! The eight-position selector: a detented knob plus a row of position numbers to jump to.

use nih_plug::prelude::{IntParam, ParamSetter};
use nih_plug_egui::egui::{Align2, Rect, Response, Ui, pos2};

use super::{choice, knob, set_param};
use crate::ui::theme::INK;

/// Detented knob for the selector parameter (1-8).
pub fn knob(ui: &mut Ui, rect: Rect, param: &IntParam, setter: &ParamSetter) -> Response {
    let pos = param.value();
    knob::param_knob(ui, rect, param, setter, &pos.to_string(), INK)
}

/// The row of position numbers 1-8 centred in `rect`; `current` is 0-based.
pub fn positions(ui: &mut Ui, rect: Rect, param: &IntParam, setter: &ParamSetter, current: usize) {
    const GAP: f32 = 13.0;
    const W: f32 = 10.0;
    let total = 8.0 * W + 7.0 * GAP;
    let left = rect.center().x - total / 2.0;
    for i in 0..8 {
        let x = left + i as f32 * (W + GAP) + W / 2.0;
        let label = (i + 1).to_string();
        let resp = choice(
            ui,
            pos2(x, rect.center().y),
            Align2::CENTER_CENTER,
            ("selpos", i),
            &label,
            15.0,
            i == current,
        );
        if resp.clicked() {
            set_param(setter, param, i32::try_from(i + 1).unwrap_or(1));
        }
        resp.on_hover_text(format!(
            "{} / {}",
            digicore_machine::SELECTOR_FUNCTIONS[i].0,
            digicore_machine::SELECTOR_FUNCTIONS[i].1
        ));
    }
}

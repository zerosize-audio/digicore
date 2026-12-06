//! Ring knob: a hairline circle with a dot on its rim and the value in the middle.

use nih_plug::prelude::{Param, ParamSetter};
use nih_plug_egui::egui::{
    self, Align2, Color32, Painter, Pos2, Rect, Response, Sense, Stroke, Ui,
};

use super::text;
use crate::ui::theme::{ACCENT, HAIRLINE_HI, INK, font_mono, with_alpha};

/// Rotation range: 270°, from 7:30 to 4:30.
const SWEEP_DEG: f32 = 270.0;

/// Pixels of drag for the full range (shift: ten times finer).
const DRAG_RANGE: f32 = 240.0;

/// Paints a knob centred at `center`. `norm` is 0..=1.
pub fn paint(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    norm: f32,
    value: &str,
    dot: Color32,
    hot: bool,
) {
    let ring = if hot { INK } else { HAIRLINE_HI };
    painter.circle_stroke(center, radius, Stroke::new(1.5_f32, ring));
    let a = (-SWEEP_DEG / 2.0 + norm.clamp(0.0, 1.0) * SWEEP_DEG).to_radians();
    let p = center + radius * egui::vec2(a.sin(), -a.cos());
    if dot == ACCENT {
        painter.circle_filled(p, 9.0, with_alpha(ACCENT, 40));
    }
    painter.circle_filled(p, (radius * 0.08).max(2.5), dot);
    let size = if value.chars().count() > 3 {
        radius * 0.42
    } else {
        radius * 0.55
    };
    text(
        painter,
        center,
        Align2::CENTER_CENTER,
        value,
        font_mono(size),
        INK,
        0.0,
    );
}

/// Makes `rect` drive `param`: vertical or horizontal drag (shift for fine), mouse wheel, and
/// double-click to reset. Each drag is one host gesture.
pub fn drive<P: Param>(
    ui: &mut Ui,
    rect: Rect,
    param: &P,
    setter: &ParamSetter,
    wheel_step: f32,
) -> Response {
    let id = ui.id().with(("knob", param.name()));
    let resp = ui
        .interact(rect, id, Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeVertical);
    let snap = |v: f32| param.preview_normalized(param.preview_plain(v.clamp(0.0, 1.0)));

    if resp.double_clicked() {
        setter.begin_set_parameter(param);
        setter.set_parameter_normalized(param, param.default_normalized_value());
        setter.end_set_parameter(param);
    } else if resp.drag_started() {
        setter.begin_set_parameter(param);
        let start = param.unmodulated_normalized_value();
        ui.ctx().data_mut(|d| d.insert_temp(id, start));
    } else if resp.dragged() {
        let d = resp.drag_delta();
        let fine = ui.input(|i| i.modifiers.shift);
        let range = if fine { DRAG_RANGE * 10.0 } else { DRAG_RANGE };
        let acc = ui
            .ctx()
            .data(|d| d.get_temp::<f32>(id))
            .unwrap_or_else(|| param.unmodulated_normalized_value());
        let acc = (acc + (d.x - d.y) / range).clamp(0.0, 1.0);
        ui.ctx().data_mut(|d| d.insert_temp(id, acc));
        let v = snap(acc);
        if (v - param.unmodulated_normalized_value()).abs() > f32::EPSILON {
            setter.set_parameter_normalized(param, v);
        }
    }
    if resp.drag_stopped() {
        setter.end_set_parameter(param);
    }
    if resp.hovered() && !resp.dragged() {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            let fine = ui.input(|i| i.modifiers.shift);
            let step = if fine { wheel_step / 10.0 } else { wheel_step };
            let v = snap(param.unmodulated_normalized_value() + scroll.signum() * step);
            setter.begin_set_parameter(param);
            setter.set_parameter_normalized(param, v);
            setter.end_set_parameter(param);
        }
    }
    resp
}

/// A complete knob bound to a host parameter, drawn into a square `rect`.
pub fn param_knob<P: Param>(
    ui: &mut Ui,
    rect: Rect,
    param: &P,
    setter: &ParamSetter,
    value: &str,
    dot: Color32,
) -> Response {
    let wheel_step = param.step_count().map_or(0.02, |n| 1.0 / n.max(1) as f32);
    let resp = drive(ui, rect, param, setter, wheel_step);
    let hot = resp.hovered() || resp.dragged();
    paint(
        ui.painter(),
        rect.center(),
        rect.width() / 2.0 - 6.0,
        param.unmodulated_normalized_value(),
        value,
        dot,
        hot,
    );
    resp.on_hover_text(param.normalized_value_to_string(param.unmodulated_normalized_value(), true))
}

//! The pages, laid out on the editor's fixed 1280 × 960 point canvas with the zerosize-ui
//! kit (see `examples/snapshot.rs` there for the reference layouts).

pub mod bank;
pub mod play;
pub mod sequence;
pub mod setup;

use nih_plug::prelude::{EnumParam, Param, ParamSetter};
use nih_plug_egui::egui::{self, Rect, Response, Ui, UiBuilder, vec2};
use zerosize_ui::{Header, metrics};

use crate::ui::Gui;

/// Steps a continuous parameter takes on a kit knob (the knob edits integers).
pub const FINE: i32 = 1000;
/// One wheel notch on a continuous knob: 2 % of the range.
pub const FINE_WHEEL: i32 = 20;

/// The rect at `(x, y)` with size `(w, h)` on the canvas of `ui`.
#[must_use]
pub fn rect(ui: &Ui, x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(ui.max_rect().min + vec2(x, y), vec2(w, h))
}

/// Lays out `add` inside `rect`.
pub fn at<R>(ui: &mut Ui, rect: Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope_builder(UiBuilder::new().max_rect(rect), add).inner
}

/// The header row across the top of the canvas, items left to right, 28 apart.
pub fn header<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let r = rect(ui, 40.0, 0.0, 1200.0, metrics::HEADER_H);
    at(ui, r, |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 28.0;
            add(ui)
        })
        .inner
    })
}

/// XMOD: routes between digicore and the other synths on this computer.
pub fn xmod(ui: &mut Ui, gui: &Gui) {
    let seat = &gui.ctx.params.xmod;
    let content = metrics::content_rect(ui.max_rect());
    Header::new("DIGICORE").show(ui, |ui| seat.readouts(ui), |ui| seat.tools(ui));
    seat.show(ui, content);
}

/// A continuous parameter on the fine integer scale of a kit knob.
#[must_use]
pub fn fine<P: Param>(param: &P) -> i32 {
    (param.unmodulated_normalized_value() * FINE as f32).round() as i32
}

/// The plain value a fine knob position stands for.
#[must_use]
pub fn fine_plain<P: Param>(param: &P, v: i32) -> P::Plain {
    param.preview_plain(v as f32 / FINE as f32)
}

/// Writes a knob's edit to `param` as host gestures: a drag is one gesture, any other change
/// (wheel, reset, typed value) one gesture of its own. `normalized` is the value the knob now
/// stands for, when it changed this frame.
pub fn commit<P: Param>(setter: &ParamSetter, param: &P, resp: &Response, normalized: Option<f32>) {
    if resp.drag_started() {
        setter.begin_set_parameter(param);
    }
    if let Some(v) = normalized {
        let v = param.preview_normalized(param.preview_plain(v));
        let gesture = resp.dragged();
        if !gesture {
            setter.begin_set_parameter(param);
        }
        setter.set_parameter_normalized(param, v);
        if !gesture {
            setter.end_set_parameter(param);
        }
    }
    if resp.drag_stopped() {
        setter.end_set_parameter(param);
    }
}

/// Sets a host parameter as a single begin/set/end gesture.
pub fn set_param<P: Param>(setter: &ParamSetter, param: &P, value: P::Plain) {
    setter.begin_set_parameter(param);
    setter.set_parameter(param, value);
    setter.end_set_parameter(param);
}

/// An enum parameter as a boxed [`zerosize_ui::Switch`] of `choices`.
pub fn enum_switch<T>(
    ui: &mut Ui,
    param: &EnumParam<T>,
    setter: &ParamSetter,
    choices: &[(T, &str)],
    width: f32,
) -> Response
where
    T: nih_plug::prelude::Enum + PartialEq + Copy + 'static,
{
    let value = param.value();
    let mut i = choices.iter().position(|(v, _)| *v == value).unwrap_or(0);
    let labels: Vec<&str> = choices.iter().map(|(_, l)| *l).collect();
    let resp = ui.add(zerosize_ui::Switch::new(&mut i, &labels).size(width, metrics::ROW_H));
    if resp.changed() {
        set_param(setter, param, choices[i].0);
    }
    resp
}

/// Reads a percentage typed into a knob (`50`, `50 %`) back on the fine scale.
#[must_use]
pub fn read_percent(text: &str) -> Option<i32> {
    let n: f32 = text.trim().trim_end_matches('%').trim().parse().ok()?;
    Some((n * FINE as f32 / 100.0).round() as i32)
}

/// Centre of column `i` of `n` across the 1200 point content width.
#[must_use]
pub fn column(i: usize, n: usize) -> f32 {
    40.0 + 1200.0 * (i as f32 + 0.5) / n as f32
}

/// The canvas point `(x, y)` of `ui`.
#[must_use]
pub fn point(ui: &Ui, x: f32, y: f32) -> egui::Pos2 {
    ui.max_rect().min + vec2(x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_percentages_read_on_the_fine_scale() {
        assert_eq!(read_percent("50"), Some(500));
        assert_eq!(read_percent(" 12.5 % "), Some(125));
        assert_eq!(read_percent("REC"), None);
    }

    #[test]
    fn columns_split_the_content_width() {
        assert!((column(0, 5) - 160.0).abs() < 1e-3);
        assert!((column(4, 5) - 1120.0).abs() < 1e-3);
    }
}

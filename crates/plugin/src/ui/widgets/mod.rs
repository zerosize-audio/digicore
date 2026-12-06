//! The editor's kit: letter-spaced text, outline buttons, segmented choices, number fields and the
//! hardware-like controls (knob, selector, pad, LED, meter, waveform).

pub mod knob;
pub mod led;
pub mod meter;
pub mod pad;
pub mod selector;
pub mod waveform;

use std::sync::Arc;

use nih_plug::prelude::{EnumParam, Param, ParamSetter};
use nih_plug_egui::egui::{
    self, Align2, Color32, FontId, Galley, Painter, Pos2, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, Vec2, pos2, text::LayoutJob,
};

use super::theme::{
    ACCENT, CARD, ELEVATED, HAIRLINE, HAIRLINE_HI, HOVER, INK, INK_MUTED, INK_SEC, TRACK,
    font_mono, with_alpha,
};

/// Lays out one line of text with extra space between letters (the design's uppercase labels).
#[must_use]
pub fn galley(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    spacing: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: font,
            color,
            extra_letter_spacing: spacing,
            ..Default::default()
        },
    );
    job.wrap.max_width = f32::INFINITY;
    painter.layout_job(job)
}

/// Paints letter-spaced text anchored at `pos` and returns where it went. The trailing letter
/// spacing is not counted, so centred and right-aligned labels sit where they should.
#[allow(clippy::must_use_candidate)]
pub fn text(
    painter: &Painter,
    pos: Pos2,
    align: Align2,
    text: &str,
    font: FontId,
    color: Color32,
    spacing: f32,
) -> Rect {
    let g = galley(painter, text, font, color, spacing);
    let size = Vec2::new((g.size().x - spacing).max(0.0), g.size().y);
    let rect = align.anchor_size(pos, size);
    painter.galley(rect.min, g, color);
    rect
}

/// Width of a letter-spaced line.
#[must_use]
pub fn text_width(painter: &Painter, s: &str, font: FontId, spacing: f32) -> f32 {
    (galley(painter, s, font, INK, spacing).size().x - spacing).max(0.0)
}

/// Wrapped body text in a column `width` wide; returns its height.
#[allow(clippy::must_use_candidate)]
pub fn paragraph(
    painter: &Painter,
    pos: Pos2,
    width: f32,
    s: &str,
    font: FontId,
    color: Color32,
) -> f32 {
    let mut job = LayoutJob::default();
    job.append(
        s,
        0.0,
        egui::TextFormat {
            font_id: font,
            color,
            line_height: Some(20.0),
            ..Default::default()
        },
    );
    job.wrap.max_width = width;
    let g = painter.layout_job(job);
    let h = g.size().y;
    painter.galley(pos, g, color);
    h
}

/// Look of an outline button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    /// Light outline, light text: the main action of a group.
    Primary,
    /// Grey outline, grey text.
    Secondary,
    /// Rounded pill (top-bar toggles).
    Pill,
}

/// An outline button drawn into `rect`. `active` lights it in the accent colour.
pub fn button(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash,
    label: &str,
    kind: ButtonKind,
    active: bool,
) -> Response {
    let resp = ui
        .interact(rect, ui.id().with(id), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let enabled = ui.is_enabled();
    let p = ui.painter();
    let hovered = resp.hovered() && enabled;
    let (radius, size, spacing) = match kind {
        ButtonKind::Pill => (rect.height() / 2.0, 13.0, 2.0),
        _ => (3.0, if rect.height() >= 38.0 { 14.0 } else { 13.0 }, 3.0),
    };
    let (mut border, mut ink) = match kind {
        ButtonKind::Primary => (INK, INK),
        ButtonKind::Secondary | ButtonKind::Pill => (HAIRLINE_HI, INK_SEC),
    };
    if active {
        border = ACCENT;
        ink = ACCENT;
    } else if hovered {
        border = INK;
        ink = INK;
    }
    if !enabled {
        border = HAIRLINE;
        ink = INK_MUTED;
    }
    if resp.is_pointer_button_down_on() && enabled {
        p.rect_filled(rect, radius, ELEVATED);
    } else if hovered {
        p.rect_filled(rect, radius, with_alpha(HOVER, 160));
    }
    p.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    text(
        p,
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        font_mono(size),
        ink,
        spacing,
    );
    resp
}

/// A borderless text choice (the selector positions, DAC and sync choices): accent when chosen.
pub fn choice(
    ui: &mut Ui,
    pos: Pos2,
    align: Align2,
    id: impl std::hash::Hash,
    label: &str,
    size: f32,
    on: bool,
) -> Response {
    let font = font_mono(size);
    let w = text_width(ui.painter(), label, font.clone(), 2.0);
    let rect = align
        .anchor_size(pos, Vec2::new(w, size * 1.2))
        .expand2(egui::vec2(3.0, 4.0));
    let resp = ui
        .interact(rect, ui.id().with(id), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let color = if on {
        ACCENT
    } else if resp.hovered() {
        INK_SEC
    } else {
        INK_MUTED
    };
    text(
        ui.painter(),
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        font,
        color,
        2.0,
    );
    resp
}

/// A row of boxed choices filling `rect`; returns the index clicked.
pub fn segmented(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash,
    labels: &[&str],
    current: usize,
) -> Option<usize> {
    let n = labels.len().max(1);
    let p = ui.painter().clone();
    p.rect_stroke(
        rect,
        3.0,
        Stroke::new(1.0_f32, HAIRLINE_HI),
        StrokeKind::Inside,
    );
    let w = rect.width() / n as f32;
    let base = ui.id().with(id);
    let mut out = None;
    for (i, label) in labels.iter().enumerate() {
        let r = Rect::from_min_size(
            pos2(rect.left() + w * i as f32, rect.top()),
            Vec2::new(w, rect.height()),
        );
        let resp = ui
            .interact(r, base.with(i), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let on = i == current;
        if on {
            p.rect_filled(r.shrink(1.0), 2.0, ELEVATED);
        } else if resp.hovered() {
            p.rect_filled(r.shrink(1.0), 2.0, with_alpha(HOVER, 160));
        }
        if i > 0 {
            p.line_segment(
                [
                    pos2(r.left(), r.top() + 6.0),
                    pos2(r.left(), r.bottom() - 6.0),
                ],
                Stroke::new(1.0_f32, HAIRLINE_HI),
            );
        }
        let color = if on {
            ACCENT
        } else if resp.hovered() {
            INK
        } else {
            INK_SEC
        };
        text(
            &p,
            r.center(),
            Align2::CENTER_CENTER,
            label,
            font_mono(12.0),
            color,
            2.0,
        );
        if resp.clicked() {
            out = Some(i);
        }
    }
    out
}

/// [`segmented`] bound to an enum host parameter, one gesture per click.
pub fn enum_param<T>(
    ui: &mut Ui,
    rect: Rect,
    param: &EnumParam<T>,
    setter: &ParamSetter,
    choices: &[(T, &str)],
) where
    T: nih_plug::prelude::Enum + PartialEq + Copy + 'static,
{
    let value = param.value();
    let current = choices.iter().position(|(v, _)| *v == value).unwrap_or(0);
    let labels: Vec<&str> = choices.iter().map(|(_, l)| *l).collect();
    if let Some(i) = segmented(ui, rect, param.name(), &labels, current) {
        set_param(setter, param, choices[i].0);
    }
}

/// Sets a host parameter as a single begin/set/end gesture.
pub fn set_param<P: Param>(setter: &ParamSetter, param: &P, value: P::Plain) {
    setter.begin_set_parameter(param);
    setter.set_parameter(param, value);
    setter.end_set_parameter(param);
}

/// A boxed integer field: drag up/right or scroll to change, shift for fine steps, double-click
/// for `default`. Returns the new value when it changed.
#[allow(clippy::too_many_arguments)]
pub fn int_field(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash,
    value: i32,
    range: std::ops::RangeInclusive<i32>,
    default: i32,
    display: &str,
    highlight: bool,
) -> (Response, Option<i32>) {
    let id = ui.id().with(id);
    let resp = ui
        .interact(rect, id, Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeVertical);
    let p = ui.painter();
    let border = if highlight || resp.dragged() {
        ACCENT
    } else if resp.hovered() {
        INK_SEC
    } else {
        HAIRLINE_HI
    };
    p.rect_filled(rect, 3.0, CARD);
    p.rect_stroke(rect, 3.0, Stroke::new(1.0_f32, border), StrokeKind::Inside);
    text(
        p,
        pos2(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        display,
        font_mono((rect.height() * 0.45).clamp(12.0, 18.0)),
        INK,
        1.0,
    );
    let mut next = value;
    if resp.double_clicked() {
        next = default;
    } else if resp.drag_started() {
        ui.ctx().data_mut(|d| d.insert_temp(id, value as f32));
    } else if resp.dragged() {
        let d = resp.drag_delta();
        let fine = ui.input(|i| i.modifiers.shift);
        let speed = if fine { 0.05 } else { 0.25 };
        let acc = ui
            .ctx()
            .data(|d| d.get_temp::<f32>(id))
            .unwrap_or(value as f32)
            + (d.x - d.y) * speed;
        let acc = acc.clamp(*range.start() as f32, *range.end() as f32);
        ui.ctx().data_mut(|d| d.insert_temp(id, acc));
        next = acc.round() as i32;
    } else if resp.hovered() {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            next = value + scroll.signum() as i32;
        }
    }
    let next = next.clamp(*range.start(), *range.end());
    (resp, (next != value).then_some(next))
}

/// Small uppercase section heading with a hairline under it.
pub fn section(painter: &Painter, rect: Rect, title: &str) {
    text(
        painter,
        rect.left_top(),
        Align2::LEFT_TOP,
        title,
        font_mono(12.0),
        INK_SEC,
        3.0,
    );
    painter.line_segment(
        [
            pos2(rect.left(), rect.top() + 24.0),
            pos2(rect.right(), rect.top() + 24.0),
        ],
        Stroke::new(1.0_f32, HAIRLINE),
    );
}

/// A thin horizontal bar, `frac` of it lit (capacity, break amount).
pub fn bar(painter: &Painter, rect: Rect, frac: f32, color: Color32) {
    painter.rect_filled(rect, 0.0, TRACK);
    let mut lit = rect;
    lit.set_width(rect.width() * frac.clamp(0.0, 1.0));
    painter.rect_filled(lit, 0.0, color);
}

/// Spinning arc shown while the worker is busy.
pub fn spinner(painter: &Painter, center: Pos2, radius: f32, time: f64) {
    let start = (time * 5.0) as f32;
    let points: Vec<Pos2> = (0..=24)
        .map(|i| {
            let a = start + i as f32 / 24.0 * std::f32::consts::PI * 1.5;
            center + radius * Vec2::new(a.cos(), a.sin())
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.6_f32, ACCENT)));
}

/// A chevron pointing left (`dir = -1`) or right (`dir = 1`), drawn as two strokes.
pub fn chevron(painter: &Painter, rect: Rect, dir: f32, color: Color32) {
    let c = rect.center();
    let w = rect.width() * 0.3;
    let h = rect.height() * 0.43;
    painter.add(egui::Shape::line(
        vec![
            pos2(c.x - dir * w, c.y - h),
            pos2(c.x + dir * w, c.y),
            pos2(c.x - dir * w, c.y + h),
        ],
        Stroke::new(1.6_f32, color),
    ));
}

/// A small filled triangle pointing up (`dir = -1`) or down (`dir = 1`).
pub fn triangle(painter: &Painter, center: Pos2, size: f32, dir: f32, color: Color32) {
    let h = size * 0.5;
    let mut points = vec![
        pos2(center.x - size * 0.6, center.y - dir * h),
        pos2(center.x + size * 0.6, center.y - dir * h),
        pos2(center.x, center.y + dir * h),
    ];
    if dir < 0.0 {
        // Keep the winding clockwise for egui's anti-aliasing.
        points.reverse();
    }
    painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
}

/// A single-line text field filling `rect`. `boxed` draws the input box of the design; without
/// it the text sits on the ground like a title. Commit on `lost_focus()` of the response.
pub fn text_field(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash,
    buf: &mut String,
    font: FontId,
    boxed: bool,
    limit: usize,
) -> Response {
    let id = ui.id().with(id);
    let focused = ui.memory(|m| m.has_focus(id));
    if boxed {
        let p = ui.painter();
        p.rect_filled(rect, 3.0, CARD);
        let border = if focused { ACCENT } else { HAIRLINE_HI };
        p.rect_stroke(rect, 3.0, Stroke::new(1.0_f32, border), StrokeKind::Inside);
    } else if focused {
        ui.painter().line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(1.0_f32, ACCENT),
        );
    }
    let margin = if boxed { 12 } else { 0 };
    ui.put(
        rect,
        egui::TextEdit::singleline(buf)
            .id(id)
            .font(font)
            .text_color(INK)
            .frame(false)
            .margin(egui::Margin::symmetric(margin, 0))
            .vertical_align(egui::Align::Center)
            .char_limit(limit),
    )
}

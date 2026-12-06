//! The four pages, laid out on the editor's fixed 1200 × 800 point canvas.

pub mod bank;
pub mod play;
pub mod sequence;
pub mod setup;

use nih_plug_egui::egui::{
    self, Align2, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};

use super::theme::{HAIRLINE_HI, HOVER, INK, INK_SEC, font_mono, with_alpha};
use super::widgets::{text, text_width};
use super::{Gui, Page};

/// `rect` at `(x, y)` with size `(w, h)` on the canvas whose top-left is `o`.
#[must_use]
pub fn at(o: Vec2, x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y) + o, vec2(w, h))
}

/// The page switch at the right of the top bar: a page name and the setup gear in one box.
pub fn gear_nav(ui: &mut Ui, gui: &mut Gui, o: Vec2, target: Page) {
    let label = target.title();
    let tw = text_width(ui.painter(), label, font_mono(13.0), 2.0);
    let text_w = tw + 32.0;
    let total = text_w + 1.0 + 40.0;
    let rect = at(o, 1160.0 - total, 12.0, total, 32.0);
    let p = ui.painter().clone();
    p.rect_stroke(
        rect,
        4.0,
        Stroke::new(1.0_f32, HAIRLINE_HI),
        StrokeKind::Inside,
    );

    let left = Rect::from_min_size(rect.min, vec2(text_w, 32.0));
    let resp = ui
        .interact(left, ui.id().with("nav-page"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        p.rect_filled(left.shrink(1.0), 3.0, with_alpha(HOVER, 160));
    }
    text(
        &p,
        left.center(),
        Align2::CENTER_CENTER,
        label,
        font_mono(13.0),
        INK,
        2.0,
    );
    if resp.clicked() {
        gui.page = target;
    }
    let sep = left.right() + 0.5;
    p.line_segment(
        [
            pos2(sep, rect.center().y - 9.0),
            pos2(sep, rect.center().y + 9.0),
        ],
        Stroke::new(1.0_f32, HAIRLINE_HI),
    );

    let right = Rect::from_min_max(pos2(sep + 0.5, rect.top()), rect.max);
    let resp = ui
        .interact(right, ui.id().with("nav-setup"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Setup");
    if resp.hovered() {
        p.rect_filled(right.shrink(1.0), 3.0, with_alpha(HOVER, 160));
    }
    gear(
        &p,
        right.center(),
        if gui.page == Page::Setup {
            INK
        } else {
            INK_SEC
        },
    );
    if resp.clicked() {
        gui.page = Page::Setup;
    }
}

/// The setup gear: a ring and eight spokes.
fn gear(p: &egui::Painter, c: Pos2, color: egui::Color32) {
    let s = 0.75;
    let stroke = Stroke::new(1.3_f32, color);
    p.circle_stroke(c, 3.2 * s, stroke);
    for k in 0..8 {
        let a = k as f32 * std::f32::consts::FRAC_PI_4;
        let d = vec2(a.cos(), a.sin());
        let (r0, r1) = if k % 2 == 0 { (6.5, 9.5) } else { (6.0, 8.8) };
        p.line_segment([c + d * r0 * s, c + d * r1 * s], stroke);
    }
}

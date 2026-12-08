//! The editor (PLAY, BANK, SEQUENCE and SETUP pages).
//!
//! Keyboard, while no text field has focus: keys 1-8 or A S D F G H J K hold pads 1-8.

// Screen geometry mixes pixel floats with counts and byte sizes far below the precision limits,
// and the page layouts read best as one function per panel.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::too_many_lines
)]

pub mod pages;
pub mod theme;
pub mod widgets;
pub mod worker;

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use nih_plug::prelude::*;
use nih_plug_egui::create_egui_editor;
use nih_plug_egui::egui::{self, Align2, Key, Stroke, pos2};

use crate::params::{CcTarget, DigicoreParams, PADS};
use crate::shared::{CC_WRITE_BACK, NO_OVERRIDE, Shared};
use theme::{ACCENT, ELEVATED, HAIRLINE, HAIRLINE_HI, INK, INK_SEC, VOID, font_mono};
use worker::{Job, Worker};

/// What the editor works with.
#[derive(Clone)]
pub struct EditorContext {
    pub params: Arc<DigicoreParams>,
    pub shared: Arc<Shared>,
}

/// Editor zoom steps, percent.
pub const UI_SCALES: [u16; 6] = [75, 100, 125, 150, 175, 200];

/// Letter keys for pads 1-8 (the digits 1-8 work too).
pub const PAD_LETTERS: [char; PADS] = ['A', 'S', 'D', 'F', 'G', 'H', 'J', 'K'];

const PAD_KEYS: [[Key; 2]; PADS] = [
    [Key::Num1, Key::A],
    [Key::Num2, Key::S],
    [Key::Num3, Key::D],
    [Key::Num4, Key::F],
    [Key::Num5, Key::G],
    [Key::Num6, Key::H],
    [Key::Num7, Key::J],
    [Key::Num8, Key::K],
];

/// The pages, in navigation order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Page {
    #[default]
    Play,
    Bank,
    Sequence,
    Setup,
}

impl Page {
    pub const ALL: [Page; 4] = [Page::Play, Page::Bank, Page::Sequence, Page::Setup];

    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Page::Play => "PLAY",
            Page::Bank => "BANK",
            Page::Sequence => "SEQUENCE",
            Page::Setup => "SETUP",
        }
    }
}

/// Editor state, kept while the plugin instance lives (across editor openings).
pub struct Gui {
    pub ctx: EditorContext,
    pub page: Page,
    /// Pads held with the mouse (bit per pad), from the last frame.
    pub mouse_pads: u8,
    /// Pads held with the computer keyboard.
    pub key_pads: u8,
    pub bank: pages::bank::BankUi,
    worker: Option<Worker>,
}

impl Gui {
    #[must_use]
    pub fn new(ctx: EditorContext) -> Self {
        Self {
            ctx,
            page: Page::Play,
            mouse_pads: 0,
            key_pads: 0,
            bank: pages::bank::BankUi::default(),
            worker: None,
        }
    }

    /// The worker thread, started on first use.
    pub fn worker(&mut self) -> &Worker {
        let (params, shared) = (self.ctx.params.clone(), self.ctx.shared.clone());
        self.worker
            .get_or_insert_with(|| Worker::spawn(params, shared))
    }

    /// Sets the editor zoom (percent) and asks the host for the matching window size.
    pub fn set_scale(&mut self, ctx: &egui::Context, percent: u16) {
        let percent = percent.clamp(75, 200);
        self.ctx
            .params
            .state
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .ui_scale = percent;
        ctx.set_zoom_factor(f32::from(percent) / 100.0);
        let size = scaled_size(percent);
        if self.ctx.params.editor_state.size() != size {
            self.ctx.params.editor_state.set_requested_size(size);
        }
    }

    fn scale(&self) -> u16 {
        self.ctx
            .params
            .state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .ui_scale
            .clamp(75, 200)
    }
}

/// Window size in logical points for a zoom in percent.
#[must_use]
pub fn scaled_size(percent: u16) -> (u32, u32) {
    let s = u32::from(percent);
    (
        crate::EDITOR_SIZE.0 * s / 100,
        crate::EDITOR_SIZE.1 * s / 100,
    )
}

/// Builds the editor.
#[must_use]
pub fn create(ctx: EditorContext) -> Option<Box<dyn Editor>> {
    create_egui_editor(
        ctx.params.editor_state.clone(),
        Gui::new(ctx),
        |egui_ctx, gui| {
            theme::install_fonts(egui_ctx);
            install_style(egui_ctx);
            let scale = gui.scale();
            gui.set_scale(egui_ctx, scale);
            if gui
                .ctx
                .shared
                .bank
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .samples
                .is_empty()
            {
                gui.worker().send(Job::Restore);
            }
        },
        update,
    )
}

fn install_style(ctx: &egui::Context) {
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.style_mut(|style| {
        use egui::{FontFamily, FontId, TextStyle};
        style.text_styles = [
            (TextStyle::Small, FontId::new(10.0, FontFamily::Monospace)),
            (TextStyle::Body, FontId::new(12.0, FontFamily::Monospace)),
            (TextStyle::Button, FontId::new(12.0, FontFamily::Monospace)),
            (
                TextStyle::Monospace,
                FontId::new(12.0, FontFamily::Monospace),
            ),
            (
                TextStyle::Heading,
                FontId::new(18.0, FontFamily::Proportional),
            ),
        ]
        .into();
        let v = &mut style.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = VOID;
        v.window_fill = ELEVATED;
        v.window_stroke = Stroke::new(1.0_f32, HAIRLINE_HI);
        v.window_shadow = egui::epaint::Shadow::NONE;
        v.popup_shadow = egui::epaint::Shadow::NONE;
        v.extreme_bg_color = theme::CARD;
        v.override_text_color = Some(INK);
        v.selection.bg_fill = theme::with_alpha(ACCENT, 90);
        v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
        v.text_cursor.stroke = Stroke::new(1.5_f32, ACCENT);
        v.hyperlink_color = ACCENT;
        style.interaction.tooltip_delay = 0.4;
    });
}

fn update(ctx: &egui::Context, setter: &ParamSetter, gui: &mut Gui) {
    let shared = gui.ctx.shared.clone();
    let snap = shared.snapshot();
    let scale = f32::from(gui.scale()) / 100.0;
    if (ctx.zoom_factor() - scale).abs() > f32::EPSILON {
        ctx.set_zoom_factor(scale);
    }
    apply_learned(gui);
    follow_cc(gui, setter);
    keyboard(ctx, gui);

    let mut mouse = 0;
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(VOID))
        .show(ctx, |ui| {
            let o = ui.max_rect().min.to_vec2();
            ui.painter().line_segment(
                [pos2(0.0, 56.0) + o, pos2(ui.max_rect().right(), 56.0 + o.y)],
                Stroke::new(1.0_f32, HAIRLINE),
            );
            match gui.page {
                Page::Play => mouse = pages::play::show(ui, gui, setter, &snap),
                Page::Bank => pages::bank::show(ui, gui, &snap),
                Page::Sequence => pages::sequence::show(ui, gui, &snap),
                Page::Setup => pages::setup::show(ui, gui, setter),
            }
            nav_bar(ui, gui);
        });

    gui.mouse_pads = mouse;
    let pads = gui.mouse_pads | gui.key_pads;
    if shared.gui_pads.load(Ordering::Relaxed) != pads {
        shared.gui_pads.store(pads, Ordering::Release);
    }
    shared.editor_frame.fetch_add(1, Ordering::Relaxed);
    ctx.request_repaint_after(Duration::from_millis(16));
}

/// Writes live MIDI CC overrides to their host parameters, so the panel shows what is playing and
/// the host can record the moves as automation. Once a parameter holds the CC's value the audio
/// thread drops the override (the parameter moved), so each move is written once.
fn follow_cc(gui: &Gui, setter: &ParamSetter) {
    let (shared, p) = (&gui.ctx.shared, &gui.ctx.params);
    for (slot, target) in shared.cc_overrides.iter().zip(CC_WRITE_BACK) {
        let bits = slot.load(Ordering::Relaxed);
        if bits == NO_OVERRIDE {
            continue;
        }
        let v = f32::from_bits(bits);
        match target {
            CcTarget::Selector => write_back(setter, &p.selector, v),
            CcTarget::KnobA => write_back(setter, &p.knob_a, v),
            CcTarget::KnobB => write_back(setter, &p.knob_b, v),
            CcTarget::FilterVol => write_back(setter, &p.filter_vol, v),
            CcTarget::Output => write_back(setter, &p.output, v),
            CcTarget::Pad(_) => {}
        }
    }
}

/// Sets `param` to the normalised `v` as one gesture, unless it already holds that value once
/// snapped to its steps (a stepped parameter would otherwise be written every frame).
fn write_back<P: Param>(setter: &ParamSetter, param: &P, v: f32) {
    let target = param.preview_normalized(param.preview_plain(v));
    if (target - param.unmodulated_normalized_value()).abs() > 1e-6 {
        setter.begin_set_parameter(param);
        setter.set_parameter_normalized(param, target);
        setter.end_set_parameter(param);
    }
}

/// Applies a finished MIDI learn to the saved CC map.
fn apply_learned(gui: &Gui) {
    let shared = &gui.ctx.shared;
    let v = shared.learned.load(Ordering::Acquire);
    if v == 0 {
        return;
    }
    let idx = ((v >> 8) & 0xff) as usize;
    if idx < CcTarget::ALL.len() {
        gui.ctx
            .params
            .state
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .cc_map[idx] = Some((v & 0x7f) as u8);
    }
    shared.learned.store(0, Ordering::Release);
    shared.learn_target.store(255, Ordering::Release);
}

/// Computer-keyboard pads, unless a text field has the keyboard.
fn keyboard(ctx: &egui::Context, gui: &mut Gui) {
    if ctx.wants_keyboard_input() {
        gui.key_pads = 0;
        return;
    }
    gui.key_pads = ctx.input(|i| {
        if i.modifiers.command || i.modifiers.alt {
            return 0;
        }
        PAD_KEYS
            .iter()
            .enumerate()
            .filter(|(_, keys)| keys.iter().any(|&k| i.key_down(k)))
            .fold(0u8, |m, (bit, _)| m | 1 << bit)
    });
}

/// The page tabs along the bottom edge; the active one carries the accent dot.
fn nav_bar(ui: &mut egui::Ui, gui: &mut Gui) {
    let o = ui.max_rect().min.to_vec2();
    let top = 756.0;
    let p = ui.painter().clone();
    p.line_segment(
        [pos2(0.0, top) + o, pos2(ui.max_rect().right(), top + o.y)],
        Stroke::new(1.0_f32, HAIRLINE),
    );
    let font = font_mono(15.0);
    let widths: Vec<f32> = Page::ALL
        .iter()
        .map(|pg| widgets::text_width(&p, pg.title(), font.clone(), 4.0))
        .collect();
    let gap = (1120.0 - widths.iter().sum::<f32>()) / (Page::ALL.len() - 1) as f32;
    let mut x = 40.0;
    let cy = top + 22.0;
    for (pg, w) in Page::ALL.iter().zip(widths) {
        let rect = egui::Rect::from_min_size(pos2(x, top + 1.0) + o, egui::vec2(w, 43.0))
            .expand2(egui::vec2(12.0, 0.0));
        let resp = ui
            .interact(
                rect,
                ui.id().with(("nav", pg.title())),
                egui::Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let on = *pg == gui.page;
        let color = if on || resp.hovered() { INK } else { INK_SEC };
        let r = widgets::text(
            &p,
            pos2(x, cy) + o,
            Align2::LEFT_CENTER,
            pg.title(),
            font.clone(),
            color,
            4.0,
        );
        if on {
            p.circle_filled(pos2(r.left() + 3.5, r.top() - 12.5), 3.5, ACCENT);
        }
        if resp.clicked() {
            gui.page = *pg;
        }
        x += w + gap;
    }
}

#[cfg(test)]
mod editor_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_sizes_follow_the_zoom() {
        assert_eq!(scaled_size(100), crate::EDITOR_SIZE);
        assert_eq!(scaled_size(150), (1800, 1200));
        assert_eq!(scaled_size(75), (900, 600));
    }

    #[test]
    fn every_pad_has_a_letter_and_keys() {
        assert_eq!(PAD_LETTERS.len(), PAD_KEYS.len());
        for (letter, keys) in PAD_LETTERS.iter().zip(PAD_KEYS) {
            assert_eq!(keys[1].name(), letter.to_string());
        }
    }

    #[test]
    fn page_titles_are_distinct() {
        let mut titles: Vec<_> = Page::ALL.iter().map(|p| p.title()).collect();
        titles.dedup();
        assert_eq!(titles.len(), 4);
    }
}

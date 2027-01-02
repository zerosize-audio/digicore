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
pub mod window;
pub mod worker;

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use egui::Key;
use nice_plug::prelude::*;
use zerosize_ui::window::{self as kit_window, ScaleLimits};
use zerosize_ui::{Chrome, Skin, Spread, TabBar};

use crate::params::{CcTarget, DigicoreParams, PADS};
use crate::shared::{CC_WRITE_BACK, NO_OVERRIDE, Shared};
use window::EditorWindow;
use worker::{Job, Worker};

/// What the editor works with.
#[derive(Clone)]
pub struct EditorContext {
    pub params: Arc<DigicoreParams>,
    pub shared: Arc<Shared>,
}

/// The sizes of the SETUP page's menu, percent of [`crate::EDITOR_SIZE`].
pub const UI_SCALES: [u16; 6] = [75, 100, 125, 150, 175, 200];

/// The range of the window's scale, the ends of [`UI_SCALES`].
pub const SCALE_LIMITS: ScaleLimits = ScaleLimits {
    min: 0.75,
    max: 2.0,
};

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

    /// Position in [`Page::ALL`].
    #[must_use]
    pub fn index(self) -> usize {
        Page::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }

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
    /// The resize grip was let go or double-clicked: save the window's scale next frame, once the
    /// host has answered.
    settled: bool,
    /// The window's size in the last frame, `None` before the first.
    window: Option<(u32, u32)>,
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
            settled: false,
            window: None,
            worker: None,
        }
    }

    /// The worker thread, started on first use.
    pub fn worker(&mut self) -> &Worker {
        let (params, shared) = (self.ctx.params.clone(), self.ctx.shared.clone());
        self.worker
            .get_or_insert_with(|| Worker::spawn(params, shared))
    }

    /// Saves a size picked in the menu (percent) and asks the host for it.
    pub fn set_scale(&mut self, percent: u16) {
        let percent = percent.clamp(75, 200);
        self.save_scale(percent);
        let size = scaled_size(percent);
        if self.ctx.params.editor_state.size() != size {
            self.ctx.params.editor_state.request(size);
        }
    }

    fn save_scale(&self, percent: u16) {
        self.ctx
            .params
            .state
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .ui_scale = percent;
    }
}

/// The size the editor opens at: that of the saved scale. A window the grip left at a scale that
/// rounds to it opens as it was.
fn opening_size(params: &DigicoreParams) -> (u32, u32) {
    let scale = params
        .state
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .ui_scale
        .clamp(75, 200);
    let window = params.editor_state.size();
    let left = SCALE_LIMITS.scale_of(window, crate::EDITOR_SIZE);
    if left.map(percent_of) == Some(scale) {
        window
    } else {
        scaled_size(scale)
    }
}

fn percent_of(scale: f32) -> u16 {
    (scale * 100.0).round() as u16
}

/// Window size in logical points for a scale in percent.
#[must_use]
pub fn scaled_size(percent: u16) -> (u32, u32) {
    SCALE_LIMITS.scaled_size(crate::EDITOR_SIZE, f32::from(percent) / 100.0)
}

/// Builds the editor.
#[must_use]
pub fn create(ctx: EditorContext) -> EditorWindow {
    EditorWindow::new(ctx)
}

/// A window has opened, and draws its first frame next.
fn opened(egui_ctx: &egui::Context, gui: &mut Gui) {
    install_style(egui_ctx);
    gui.window = None;
    gui.settled = false;
    let empty = gui
        .ctx
        .shared
        .bank
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .samples
        .is_empty();
    if empty {
        gui.worker().send(Job::Restore);
    }
}

/// The kit's fonts and Studio skin, and the editor's own options.
fn install_style(ctx: &egui::Context) {
    zerosize_ui::install(ctx, Skin::STUDIO);
    ctx.global_style_mut(|style| {
        use egui::{FontFamily, FontId, TextStyle};
        // egui's own text (tooltips, text fields) in Geist Mono 12, as the kit's notes.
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
        style.visuals.window_shadow = egui::epaint::Shadow::NONE;
        style.visuals.popup_shadow = egui::epaint::Shadow::NONE;
        style.interaction.tooltip_delay = 0.4;
    });
}

fn update(ui: &mut egui::Ui, setter: &ParamSetter, gui: &mut Gui) {
    let ctx = ui.ctx().clone();
    let state = gui.ctx.params.editor_state.clone();
    // First in every pass: the zoom follows the window.
    kit_window::apply_zoom_within(&ctx, state.size(), crate::EDITOR_SIZE, SCALE_LIMITS);
    // The first pass of a frame, so the host has answered the grip's last request. What the
    // window has is saved: a host may have refused what the grip asked for. A host may also answer
    // later, or resize the window itself.
    if ctx.current_pass_index() == 0 {
        let size = state.size();
        let resized = gui.window.replace(size).is_some_and(|last| last != size);
        let dragged = ctx.input(|i| i.pointer.any_down());
        if std::mem::take(&mut gui.settled) || resized && !dragged {
            let scale = SCALE_LIMITS.current_scale(size, crate::EDITOR_SIZE);
            gui.save_scale(percent_of(scale));
        }
    }

    let shared = gui.ctx.shared.clone();
    let snap = shared.snapshot();
    apply_learned(gui);
    follow_cc(gui, setter);
    keyboard(&ctx, gui);

    let mut mouse = 0;
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(ui, |ui| {
            zerosize_ui::chrome_with(ui, Chrome::Rules, gui.page.index(), &mut []);
            match gui.page {
                Page::Play => mouse = pages::play::show(ui, gui, setter, &snap),
                Page::Bank => pages::bank::show(ui, gui, &snap),
                Page::Sequence => pages::sequence::show(ui, gui, &snap),
                Page::Setup => pages::setup::show(ui, gui, setter),
            }
            nav_bar(ui, gui);
            // Last, so that it is on top.
            let grip = kit_window::resize_grip_within(
                ui,
                state.size(),
                crate::EDITOR_SIZE,
                1.0,
                SCALE_LIMITS,
            );
            if let Some(size) = grip.request {
                state.request(size);
            }
            gui.settled |= grip.settled.is_some();
        });
    // After the zoom, which also asks for a size: the last request of a frame counts.
    if let Some(size) = state.take_request() {
        kit_window::request_size(&ctx, size);
    }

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
    if ctx.egui_wants_keyboard_input() {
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
    let rect = Chrome::Rules.tabbar(ui.max_rect());
    let titles = Page::ALL.map(Page::title);
    let mut tab = gui.page.index();
    pages::at(ui, rect, |ui| {
        ui.add(TabBar::new(&mut tab, &titles).spread(Spread::Edges));
    });
    gui.page = Page::ALL[tab];
}

#[cfg(test)]
mod editor_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_sizes_follow_the_zoom() {
        assert_eq!(scaled_size(100), crate::EDITOR_SIZE);
        assert_eq!(scaled_size(150), (1920, 1440));
        assert_eq!(scaled_size(75), (960, 720));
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

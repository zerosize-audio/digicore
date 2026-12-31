//! SETUP: engine options (host parameters), MIDI notes and CC map, display, about.

use std::sync::PoisonError;
use std::sync::atomic::Ordering;

use nih_plug::prelude::{Param, ParamSetter};
use nih_plug_egui::egui::{self, Ui};
use zerosize_ui::{Button, Label, Link, NumberField, Readout, Switch, body, note, settings_row};

use super::{at, enum_switch, header, rect};
use crate::params::{
    CcTarget, DEFAULT_CC_MAP, DEFAULT_PAD_NOTES, DacParam, PADS, RandomMode, Resync, SyncMode,
    WhenStopped,
};
use crate::ui::{Gui, UI_SCALES, scaled_size};

/// Repository of the plugin.
pub const REPO_URL: &str = "https://github.com/zerosize-audio/digicore";
/// Where the hardware is sold.
pub const SHOP_URL: &str = "https://shop.infinitedigits.co/collections/pikocore";

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// `60` → `C3` (the convention most DAWs show).
#[must_use]
pub fn note_name(note: u8) -> String {
    let octave = i32::from(note / 12) - 2;
    format!("{}{octave}", NOTE_NAMES[usize::from(note % 12)])
}

/// Reads a typed note: a MIDI number (`60`) or a name in the same convention (`C3`, `f#-1`,
/// `Db4`).
#[must_use]
pub fn parse_note(text: &str) -> Option<i32> {
    let t = text.trim();
    if let Ok(n) = t.parse::<i32>() {
        return Some(n);
    }
    let mut chars = t.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    let mut semitone = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest = chars.as_str();
    let rest = if let Some(r) = rest.strip_prefix('#') {
        semitone += 1;
        r
    } else if let Some(r) = rest.strip_prefix('b') {
        semitone -= 1;
        r
    } else {
        rest
    };
    let octave: i32 = rest.trim().parse().ok()?;
    Some((octave + 2) * 12 + semitone)
}

/// A note field's text: the number and its name.
fn note_text(v: i32) -> String {
    let n = u8::try_from(v.clamp(0, 127)).unwrap_or(0);
    format!("{n:3}  {}", note_name(n))
}

/// Width of a settings row's label column.
const LABEL_W: f32 = 100.0;

/// Width left for the control of a settings row with a `label_w` label column.
fn control_width(ui: &Ui, label_w: f32) -> f32 {
    ui.available_width() - label_w - 24.0 - ui.spacing().item_spacing.x
}

pub fn show(ui: &mut Ui, gui: &mut Gui, setter: &ParamSetter) {
    header(ui, |ui| {
        ui.add(Readout::new(
            "SETUP",
            &format!("DIGICORE {}", env!("CARGO_PKG_VERSION")),
        ));
    });
    let left = rect(ui, 40.0, 90.0, 370.0, 780.0);
    at(ui, left, |ui| {
        ui.spacing_mut().item_spacing.y = 14.0;
        engine(ui, gui, setter);
        ui.add_space(18.0);
        display(ui, gui);
        ui.add_space(18.0);
        about(ui);
    });
    let middle = rect(ui, 440.0, 90.0, 340.0, 780.0);
    at(ui, middle, |ui| {
        ui.spacing_mut().item_spacing.y = 10.0;
        notes(ui, gui);
    });
    let right = rect(ui, 820.0, 90.0, 420.0, 780.0);
    at(ui, right, |ui| {
        ui.spacing_mut().item_spacing.y = 10.0;
        cc_map(ui, gui);
    });
}

fn engine(ui: &mut Ui, gui: &Gui, setter: &ParamSetter) {
    let params = gui.ctx.params.clone();
    let w = control_width(ui, LABEL_W);
    ui.add(Label::section("ENGINE"));
    settings_row(ui, "SYNC", LABEL_W, |ui| {
        enum_switch(
            ui,
            &params.sync,
            setter,
            &[(SyncMode::Host, "HOST"), (SyncMode::Internal, "INTERNAL")],
            w,
        );
    });
    settings_row(ui, "RESYNC", LABEL_W, |ui| {
        enum_switch(
            ui,
            &params.resync,
            setter,
            &[
                (Resync::StartOnly, "START"),
                (Resync::OneBar, "1"),
                (Resync::TwoBars, "2"),
                (Resync::FourBars, "4"),
            ],
            w,
        )
        .on_hover_text(
            "Re-anchor the loop to the song position: at start only, or every 1, 2 or 4 bars",
        );
    });
    settings_row(ui, "STOPPED", LABEL_W, |ui| {
        enum_switch(
            ui,
            &params.stopped,
            setter,
            &[
                (WhenStopped::Mute, "MUTE"),
                (WhenStopped::FreeRun, "FREE-RUN"),
            ],
            w,
        );
    });
    settings_row(ui, "RANDOM", LABEL_W, |ui| {
        enum_switch(
            ui,
            &params.random,
            setter,
            &[(RandomMode::Locked, "LOCKED"), (RandomMode::Free, "FREE")],
            w,
        );
    });
    settings_row(ui, "SEED", LABEL_W, |ui| {
        let mut v = params.seed.value();
        let before = v;
        let format = |v: i32| format!("{v:04}");
        let resp = ui.add(
            NumberField::new(&mut v, 0..=9999, "seed")
                .default(0)
                .format(&format)
                .size(w, zerosize_ui::metrics::ROW_H),
        );
        let changed = (v != before).then(|| params.seed.preview_normalized(v));
        super::commit(setter, &params.seed, &resp, changed);
    });
    settings_row(ui, "DAC", LABEL_W, |ui| {
        enum_switch(
            ui,
            &params.dac,
            setter,
            &[(DacParam::Pwm, "PWM"), (DacParam::Clean, "CLEAN")],
            w,
        );
    });
}

fn display(ui: &mut Ui, gui: &mut Gui) {
    ui.add(Label::section("DISPLAY"));
    let window = gui.ctx.params.editor_state.size();
    let labels: Vec<String> = UI_SCALES.iter().map(ToString::to_string).collect();
    // The step the window has now; none is marked at a size in between.
    let mut current = UI_SCALES
        .iter()
        .position(|&s| scaled_size(s) == window)
        .unwrap_or(UI_SCALES.len());
    let w = control_width(ui, LABEL_W);
    let changed = settings_row(ui, "UI SCALE", LABEL_W, |ui| {
        ui.add(Switch::new(&mut current, &labels).size(w, zerosize_ui::metrics::ROW_H))
            .on_hover_text("Editor size, percent; or drag the bottom-right corner")
            .changed()
    });
    if changed {
        gui.set_scale(UI_SCALES[current]);
    }
}

fn about(ui: &mut Ui) {
    ui.add(Label::section("ABOUT"));
    ui.add(Label::sub(&format!(
        "DIGICORE {}  \u{b7}  GPL-3.0",
        env!("CARGO_PKG_VERSION")
    )));
    body(ui, crate::CREDIT);
    for (label, url) in [
        ("Source code", REPO_URL),
        ("Get the Pikocore hardware", SHOP_URL),
    ] {
        if ui.add(Link::new(label)).on_hover_text(url).clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
    }
}

fn notes(ui: &mut Ui, gui: &Gui) {
    let state = gui.ctx.params.state.clone();
    let (mut pad_notes, mut trigger) = {
        let s = state.read().unwrap_or_else(PoisonError::into_inner);
        (s.pad_notes, s.trigger_note)
    };
    let mut changed = false;
    let w = 150.0;
    let label_w = ui.available_width() - w - 24.0 - ui.spacing().item_spacing.x;
    ui.add(Label::section("PAD NOTES"));
    for i in 0..PADS {
        settings_row(ui, &format!("PAD {}", i + 1), label_w, |ui| {
            let mut v = i32::from(pad_notes[i]);
            let resp = ui.add(
                NumberField::new(&mut v, 0..=127, ("pad-note", i))
                    .default(i32::from(DEFAULT_PAD_NOTES[i]))
                    .format(&note_text)
                    .parse(&parse_note)
                    .size(w, zerosize_ui::metrics::ROW_H),
            );
            if resp.changed()
                && let Ok(n) = u8::try_from(v)
            {
                pad_notes[i] = n;
                changed = true;
            }
        });
    }
    ui.add_space(18.0);
    ui.add(Label::section("TRIGGER OUT"));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 24.0;
        let mut on = usize::from(trigger.is_some());
        if ui
            .add(Switch::new(&mut on, &["OFF", "ON"]).size(110.0, zerosize_ui::metrics::ROW_H))
            .changed()
        {
            trigger = (on == 1).then_some(trigger.unwrap_or(60));
            changed = true;
        }
        if let Some(n) = trigger {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut v = i32::from(n);
                let resp = ui.add(
                    NumberField::new(&mut v, 0..=127, "trigger-note")
                        .default(60)
                        .format(&note_text)
                        .parse(&parse_note)
                        .size(w, zerosize_ui::metrics::ROW_H),
                );
                if resp.changed()
                    && let Ok(n) = u8::try_from(v)
                {
                    trigger = Some(n);
                    changed = true;
                }
            });
        }
    });
    note(
        ui,
        "Sends the trigger output as this MIDI note. Drag or scroll a note field to change it, double-click to type a number or a name (C3); Alt-click resets it.",
    );
    if changed {
        let mut s = state.write().unwrap_or_else(PoisonError::into_inner);
        s.pad_notes = pad_notes;
        s.trigger_note = trigger;
    }
}

fn cc_map(ui: &mut Ui, gui: &Gui) {
    let shared = gui.ctx.shared.clone();
    let state = gui.ctx.params.state.clone();
    let mut map = state.read().unwrap_or_else(PoisonError::into_inner).cc_map;
    let learning = shared.learn_target.load(Ordering::Acquire);
    let mut changed = false;
    let h = zerosize_ui::metrics::ROW_H;
    ui.add(Label::section("MIDI CC"));
    for target in CcTarget::ALL {
        let i = target.index();
        let is_learning = usize::from(learning) == i;
        settings_row(ui, &target.label(), 142.0, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let cc = map[i];
                let mut v = cc.map_or(-1, i32::from);
                let format = |v: i32| {
                    if v < 0 {
                        "\u{2014}".to_string()
                    } else {
                        v.to_string()
                    }
                };
                let resp = ui.add(
                    NumberField::new(&mut v, -1..=127, ("cc", i))
                        .default(DEFAULT_CC_MAP[i].map_or(-1, i32::from))
                        .format(&format)
                        .highlight(is_learning)
                        .size(72.0, h),
                );
                if resp.changed() {
                    map[i] = u8::try_from(v).ok();
                    changed = true;
                }
                if ui
                    .add(
                        Button::new(if is_learning { "CANCEL" } else { "LEARN" })
                            .active(is_learning)
                            .width(86.0)
                            .height(h),
                    )
                    .on_hover_text("Move a controller to assign it")
                    .clicked()
                {
                    let next = if is_learning {
                        255
                    } else {
                        u8::try_from(i).unwrap_or(255)
                    };
                    shared.learn_target.store(next, Ordering::Release);
                }
                if ui.add(Button::new("CLEAR").width(70.0).height(h)).clicked() && cc.is_some() {
                    map[i] = None;
                    changed = true;
                }
            });
        });
    }
    ui.add_space(8.0);
    if ui.add(Button::new("RESET TO DEFAULTS")).clicked() {
        map = DEFAULT_CC_MAP;
        shared.learn_target.store(255, Ordering::Release);
        changed = true;
    }
    note(
        ui,
        "Any channel. Pads count as pressed from value 64. Drag a CC number below 0 to unmap it.",
    );
    if learning != 255 {
        ui.ctx().request_repaint();
    }
    if changed {
        state.write().unwrap_or_else(PoisonError::into_inner).cc_map = map;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_names_read_back() {
        assert_eq!(note_name(60), "C3");
        for n in 0..=127u8 {
            assert_eq!(parse_note(&note_name(n)), Some(i32::from(n)), "{n}");
        }
        assert_eq!(parse_note("db4"), Some(73));
        assert_eq!(parse_note(" 36 "), Some(36));
        assert_eq!(parse_note("H2"), None);
        assert_eq!(note_text(36), " 36  C1");
    }
}

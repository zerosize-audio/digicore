//! SETUP: engine options (host parameters), MIDI notes and CC map, display, about.

use std::sync::PoisonError;
use std::sync::atomic::Ordering;

use nih_plug::prelude::ParamSetter;
use nih_plug_egui::egui::{self, Align2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};

use super::{at, gear_nav};
use crate::params::{
    CcTarget, DEFAULT_CC_MAP, DEFAULT_PAD_NOTES, DacParam, PADS, RandomMode, Resync, SyncMode,
    WhenStopped,
};
use crate::ui::theme::{ACCENT, INK, INK_MUTED, INK_SEC, font_mono, with_alpha};
use crate::ui::widgets::{
    ButtonKind, button, enum_param, int_field, paragraph, section, segmented, text,
};
use crate::ui::{Gui, Page, UI_SCALES};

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

pub fn show(ui: &mut Ui, gui: &mut Gui, setter: &ParamSetter) {
    let o = ui.max_rect().min.to_vec2();
    top_bar(ui, gui, o);
    engine(ui, gui, setter, o);
    display(ui, gui, o);
    about(ui, o);
    notes(ui, gui, o);
    cc_map(ui, gui, o);
}

fn top_bar(ui: &mut Ui, gui: &mut Gui, o: Vec2) {
    let y = 28.0 + o.y;
    let r = text(
        ui.painter(),
        pos2(40.0 + o.x, y),
        Align2::LEFT_CENTER,
        "SETUP",
        font_mono(15.0),
        INK,
        2.0,
    );
    text(
        ui.painter(),
        pos2(r.right() + 18.0, y),
        Align2::LEFT_CENTER,
        &format!("DIGICORE {}", env!("CARGO_PKG_VERSION")),
        font_mono(15.0),
        INK_MUTED,
        2.0,
    );
    gear_nav(ui, gui, o, Page::Play);
}

/// A label on the left of a settings row; returns the control rect on its right.
fn row(ui: &Ui, o: Vec2, x: f32, y: f32, w: f32, label: &str, control_w: f32) -> Rect {
    text(
        ui.painter(),
        pos2(x, y + 15.0) + o,
        Align2::LEFT_CENTER,
        label,
        font_mono(12.0),
        INK_SEC,
        3.0,
    );
    at(o, x + w - control_w, y, control_w, 30.0)
}

fn engine(ui: &mut Ui, gui: &mut Gui, setter: &ParamSetter, o: Vec2) {
    let params = gui.ctx.params.clone();
    let (x, w) = (40.0, 330.0);
    section(ui.painter(), at(o, x, 84.0, w, 30.0), "ENGINE");
    let cw = 220.0;
    let mut y = 124.0;
    let r = row(ui, o, x, y, w, "SYNC", cw);
    enum_param(
        ui,
        r,
        &params.sync,
        setter,
        &[(SyncMode::Host, "HOST"), (SyncMode::Internal, "INTERNAL")],
    );
    y += 44.0;
    let r = row(ui, o, x, y, w, "RESYNC", cw);
    enum_param(
        ui,
        r,
        &params.resync,
        setter,
        &[
            (Resync::StartOnly, "START"),
            (Resync::OneBar, "1"),
            (Resync::TwoBars, "2"),
            (Resync::FourBars, "4"),
        ],
    );
    ui.interact(r, ui.id().with("resync-tip"), Sense::hover())
        .on_hover_text(
            "Re-anchor the loop to the song position: at start only, or every 1, 2 or 4 bars",
        );
    y += 44.0;
    let r = row(ui, o, x, y, w, "STOPPED", cw);
    enum_param(
        ui,
        r,
        &params.stopped,
        setter,
        &[
            (WhenStopped::Mute, "MUTE"),
            (WhenStopped::FreeRun, "FREE-RUN"),
        ],
    );
    y += 44.0;
    let r = row(ui, o, x, y, w, "RANDOM", cw);
    enum_param(
        ui,
        r,
        &params.random,
        setter,
        &[(RandomMode::Locked, "LOCKED"), (RandomMode::Free, "FREE")],
    );
    y += 44.0;
    let r = row(ui, o, x, y, w, "SEED", cw);
    let seed = params.seed.value();
    let (resp, changed) = int_field(
        ui,
        r,
        "seed",
        seed,
        0..=9999,
        0,
        &format!("{seed:04}"),
        false,
    );
    if resp.drag_started() {
        setter.begin_set_parameter(&params.seed);
    }
    if let Some(v) = changed {
        let gesture = resp.dragged();
        if !gesture {
            setter.begin_set_parameter(&params.seed);
        }
        setter.set_parameter(&params.seed, v);
        if !gesture {
            setter.end_set_parameter(&params.seed);
        }
    }
    if resp.drag_stopped() {
        setter.end_set_parameter(&params.seed);
    }
    y += 44.0;
    let r = row(ui, o, x, y, w, "DAC", cw);
    enum_param(
        ui,
        r,
        &params.dac,
        setter,
        &[(DacParam::Pwm, "PWM"), (DacParam::Clean, "CLEAN")],
    );
}

fn display(ui: &mut Ui, gui: &mut Gui, o: Vec2) {
    let (x, w) = (40.0, 330.0);
    let top = 408.0;
    section(ui.painter(), at(o, x, top, w, 30.0), "DISPLAY");
    let (scale, updates) = {
        let s = gui
            .ctx
            .params
            .state
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        (s.ui_scale, s.check_updates)
    };
    let r = row(ui, o, x, top + 40.0, w, "UI SCALE", 220.0);
    let labels: Vec<String> = UI_SCALES.iter().map(ToString::to_string).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let current = UI_SCALES.iter().position(|&s| s == scale).unwrap_or(1);
    if let Some(i) = segmented(ui, r, "ui-scale", &labels, current) {
        gui.set_scale(ui.ctx(), UI_SCALES[i]);
    }
    let r = row(ui, o, x, top + 84.0, w, "UPDATES", 220.0);
    if let Some(i) = segmented(
        ui,
        r,
        "updates",
        &["OFF", "DAILY CHECK"],
        usize::from(updates),
    ) {
        gui.ctx
            .params
            .state
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .check_updates = i == 1;
    }
}

fn link(ui: &mut Ui, pos: egui::Pos2, label: &str, url: &str) -> f32 {
    let w = crate::ui::widgets::text_width(ui.painter(), label, font_mono(12.0), 1.0);
    let rect = Rect::from_min_size(pos, vec2(w, 18.0));
    let resp = ui
        .interact(rect, ui.id().with(("link", label)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(url);
    let c = if resp.hovered() { INK } else { ACCENT };
    text(
        ui.painter(),
        rect.left_center(),
        Align2::LEFT_CENTER,
        label,
        font_mono(12.0),
        c,
        1.0,
    );
    if resp.hovered() {
        ui.painter().line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(1.0_f32, INK),
        );
    }
    if resp.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
    rect.bottom()
}

fn about(ui: &mut Ui, o: Vec2) {
    let (x, w) = (40.0, 330.0);
    let top = 560.0;
    section(ui.painter(), at(o, x, top, w, 30.0), "ABOUT");
    let p = ui.painter();
    text(
        p,
        pos2(x, top + 36.0) + o,
        Align2::LEFT_TOP,
        &format!("digicore {}  \u{b7}  GPL-3.0", env!("CARGO_PKG_VERSION")),
        font_mono(12.0),
        INK,
        1.0,
    );
    let h = paragraph(
        p,
        pos2(x, top + 58.0) + o,
        w,
        crate::CREDIT,
        font_mono(12.0),
        INK_SEC,
    );
    let y = top + 64.0 + h;
    let y = link(ui, pos2(x, y) + o, "Source code", REPO_URL) + 4.0;
    link(ui, pos2(x + o.x, y), "Get the Pikocore hardware", SHOP_URL);
}

fn notes(ui: &mut Ui, gui: &mut Gui, o: Vec2) {
    let (x, w) = (410.0, 290.0);
    section(ui.painter(), at(o, x, 84.0, w, 30.0), "PAD NOTES");
    let state = gui.ctx.params.state.clone();
    let (mut pad_notes, mut trigger) = {
        let s = state.read().unwrap_or_else(PoisonError::into_inner);
        (s.pad_notes, s.trigger_note)
    };
    let mut changed = false;
    for i in 0..PADS {
        let r = row(
            ui,
            o,
            x,
            124.0 + i as f32 * 40.0,
            w,
            &format!("PAD {}", i + 1),
            130.0,
        );
        let n = pad_notes[i];
        let (_, v) = int_field(
            ui,
            r,
            ("pad-note", i),
            i32::from(n),
            0..=127,
            i32::from(DEFAULT_PAD_NOTES[i]),
            &format!("{n:3}  {}", note_name(n)),
            false,
        );
        if let Some(v) = v {
            pad_notes[i] = u8::try_from(v).unwrap_or(n);
            changed = true;
        }
    }
    let y = 124.0 + PADS as f32 * 40.0 + 20.0;
    section(ui.painter(), at(o, x, y, w, 30.0), "TRIGGER OUT");
    let r = at(o, x + w - 130.0, y + 40.0, 130.0, 30.0);
    let toggle = at(o, x, y + 40.0, 110.0, 30.0);
    if let Some(i) = segmented(
        ui,
        toggle,
        "trigger",
        &["OFF", "ON"],
        usize::from(trigger.is_some()),
    ) {
        trigger = (i == 1).then_some(trigger.unwrap_or(60));
        changed = true;
    }
    if let Some(n) = trigger {
        let (_, v) = int_field(
            ui,
            r,
            "trigger-note",
            i32::from(n),
            0..=127,
            60,
            &format!("{n:3}  {}", note_name(n)),
            false,
        );
        if let Some(v) = v {
            trigger = Some(u8::try_from(v).unwrap_or(n));
            changed = true;
        }
    }
    paragraph(
        ui.painter(),
        pos2(x, y + 84.0) + o,
        w,
        "Sends the trigger output as this MIDI note. Drag or scroll a note field to change it; double-click resets it.",
        font_mono(11.0),
        INK_MUTED,
    );
    if changed {
        let mut s = state.write().unwrap_or_else(PoisonError::into_inner);
        s.pad_notes = pad_notes;
        s.trigger_note = trigger;
    }
}

fn cc_map(ui: &mut Ui, gui: &mut Gui, o: Vec2) {
    let (x, w) = (740.0, 420.0);
    section(ui.painter(), at(o, x, 84.0, w, 30.0), "MIDI CC");
    let shared = gui.ctx.shared.clone();
    let state = gui.ctx.params.state.clone();
    let mut map = state.read().unwrap_or_else(PoisonError::into_inner).cc_map;
    let learning = shared.learn_target.load(Ordering::Acquire);
    let time = ui.input(|i| i.time);
    let blink = (time * 4.0).fract() < 0.5;
    let mut changed = false;
    let row_h = 34.0;
    for target in CcTarget::ALL {
        let i = target.index();
        let y = 124.0 + i as f32 * row_h;
        let row_rect = at(o, x, y - 2.0, w, row_h - 2.0);
        let is_learning = usize::from(learning) == i;
        if is_learning && blink {
            ui.painter()
                .rect_filled(row_rect, 3.0, with_alpha(ACCENT, 36));
        }
        text(
            ui.painter(),
            pos2(x + 10.0, y + 14.0) + o,
            Align2::LEFT_CENTER,
            &target.label(),
            font_mono(12.0),
            if is_learning { ACCENT } else { INK_SEC },
            2.0,
        );
        let cc = map[i];
        let display = cc.map_or_else(|| "\u{2014}".to_string(), |c| c.to_string());
        let (_, v) = int_field(
            ui,
            at(o, x + 170.0, y, 80.0, 28.0),
            ("cc", i),
            cc.map_or(-1, i32::from),
            -1..=127,
            DEFAULT_CC_MAP[i].map_or(-1, i32::from),
            &display,
            is_learning,
        );
        if let Some(v) = v {
            map[i] = u8::try_from(v).ok();
            changed = true;
        }
        if button(
            ui,
            at(o, x + 262.0, y, 84.0, 28.0),
            ("learn", i),
            if is_learning { "CANCEL" } else { "LEARN" },
            ButtonKind::Secondary,
            is_learning,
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
        if button(
            ui,
            at(o, x + 354.0, y, 66.0, 28.0),
            ("clear", i),
            "CLEAR",
            ButtonKind::Secondary,
            false,
        )
        .clicked()
            && cc.is_some()
        {
            map[i] = None;
            changed = true;
        }
    }
    let y = 124.0 + CcTarget::ALL.len() as f32 * row_h + 12.0;
    if button(
        ui,
        at(o, x, y, 200.0, 32.0),
        "cc-defaults",
        "RESET TO DEFAULTS",
        ButtonKind::Secondary,
        false,
    )
    .clicked()
    {
        map = DEFAULT_CC_MAP;
        shared.learn_target.store(255, Ordering::Release);
        changed = true;
    }
    paragraph(
        ui.painter(),
        pos2(x, y + 44.0) + o,
        w,
        "Any channel. Pads count as pressed from value 64. Drag a CC number below 0 to unmap it.",
        font_mono(11.0),
        INK_MUTED,
    );
    if changed {
        state.write().unwrap_or_else(PoisonError::into_inner).cc_map = map;
    }
}

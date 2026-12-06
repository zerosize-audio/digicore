//! PLAY: the hardware panel. Hero sample readout, slice row, the four knobs plus output, pads.

use digicore_machine::{ClockView, SELECTOR_FUNCTIONS, UiSnapshot};
use nih_plug::prelude::ParamSetter;
use nih_plug_egui::egui::{self, Align2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};

use super::{at, gear_nav};
use crate::params::{DacParam, PADS, SyncMode};
use crate::shared::{Combo, Command};
use crate::ui::theme::{ACCENT, HAIRLINE, INK, INK_MUTED, INK_SEC, font_mono, font_ui};
use crate::ui::widgets::{
    ButtonKind, bar, button, chevron, choice, knob, led, meter, pad, selector, set_param, text,
    text_width,
};
use crate::ui::{Gui, Page};

/// Draws the page. Returns the pads held with the mouse.
pub fn show(ui: &mut Ui, gui: &mut Gui, setter: &ParamSetter, snap: &UiSnapshot) -> u8 {
    let o = ui.max_rect().min.to_vec2();
    top_bar(ui, gui, setter, snap, o);
    hero(ui, gui, snap, o);
    slices(ui, snap, o);
    ui.painter().line_segment(
        [pos2(40.0, 404.0) + o, pos2(1160.0, 404.0) + o],
        Stroke::new(1.0_f32, HAIRLINE),
    );
    knobs(ui, gui, setter, snap, o);
    let held = pads(ui, gui, snap, o);
    text(
        ui.painter(),
        pos2(600.0, 747.0) + o,
        Align2::CENTER_CENTER,
        crate::CREDIT,
        font_ui(11.0),
        INK_MUTED,
        0.0,
    );
    held
}

/// Label + value pair of the top bar; returns the x after it.
#[must_use]
pub fn stat(ui: &Ui, x: f32, y: f32, label: &str, value: &str) -> f32 {
    let p = ui.painter();
    let r = text(
        p,
        pos2(x, y),
        Align2::LEFT_CENTER,
        label,
        font_mono(15.0),
        INK_SEC,
        2.0,
    );
    let v = text(
        p,
        pos2(r.right() + 12.0, y),
        Align2::LEFT_CENTER,
        value,
        font_mono(15.0),
        INK,
        2.0,
    );
    v.right()
}

fn top_bar(ui: &mut Ui, gui: &mut Gui, setter: &ParamSetter, snap: &UiSnapshot, o: Vec2) {
    let params = gui.ctx.params.clone();
    let y = 28.0 + o.y;
    let mut x = 40.0 + o.x;

    // SYNC HOST / INT: the host parameter, lit where the firmware's clock actually comes from.
    let r = text(
        ui.painter(),
        pos2(x, y),
        Align2::LEFT_CENTER,
        "SYNC",
        font_mono(15.0),
        INK_SEC,
        2.0,
    );
    x = r.right() + 12.0;
    let sync = params.sync.value();
    for (mode, label) in [(SyncMode::Host, "HOST"), (SyncMode::Internal, "INT")] {
        let resp = choice(
            ui,
            pos2(x, y),
            Align2::LEFT_CENTER,
            ("sync", label),
            label,
            15.0,
            sync == mode,
        );
        if resp.clicked() {
            set_param(setter, &params.sync, mode);
        }
        x = resp.rect.right() + 6.0;
    }
    x += 24.0;
    x = stat(
        ui,
        x,
        y,
        "BPM",
        &format!("{:.2}", f64::from(snap.bpm_x100) / 100.0),
    ) + 30.0;
    x = stat(ui, x, y, "BAR", &format!("{:03}.{}", snap.bar, snap.beat)) + 30.0;
    let slice = if snap.slices == 0 {
        "--/--".to_string()
    } else {
        format!("{:02}/{:02}", snap.select_beat + 1, snap.slices)
    };
    x = stat(ui, x, y, "SLICE", &slice) + 30.0;

    for (label, combo, on, tip) in [
        (
            "LOCK CLK",
            Combo::LockClock,
            snap.lock_clock,
            "Lock clock (pads 2+3+6+7)",
        ),
        (
            "MUTE",
            Combo::StartStop,
            snap.muted,
            "Start / stop (pads 1+4+5+8)",
        ),
    ] {
        let w = text_width(ui.painter(), label, font_mono(13.0), 2.0) + 36.0;
        let rect = Rect::from_min_size(pos2(x, y - 15.0), vec2(w, 30.0));
        if button(ui, rect, ("combo", label), label, ButtonKind::Pill, on)
            .on_hover_text(tip)
            .clicked()
        {
            let _ = gui.ctx.shared.send(Command::Combo(combo));
        }
        x = rect.right() + 20.0;
    }

    // Beat LED and the RGB LED.
    let beat = pos2(x + 6.0, y);
    led::paint(
        ui.painter(),
        beat,
        4.0,
        INK,
        if snap.beat_led { 255 } else { 0 },
    );
    ui.interact(
        Rect::from_center_size(beat, vec2(14.0, 14.0)),
        ui.id().with("beat-led"),
        Sense::hover(),
    )
    .on_hover_text("Beat");
    let rgb = pos2(x + 28.0, y);
    led::paint_rgb(ui.painter(), rgb, 4.0, snap.rgb);
    ui.interact(
        Rect::from_center_size(rgb, vec2(14.0, 14.0)),
        ui.id().with("rgb-led"),
        Sense::hover(),
    )
    .on_hover_text("RGB LED: knob A red, knob B blue");

    gear_nav(ui, gui, o, Page::Bank);
}

fn hero(ui: &mut Ui, gui: &mut Gui, snap: &UiSnapshot, o: Vec2) {
    let shared = gui.ctx.shared.clone();
    let count = snap.sample_count;
    let has = count > 0;
    let cy = 180.0;

    for (dir, x) in [(-1.0_f32, 40.0), (1.0, 372.0)] {
        let rect = at(o, x, cy - 30.0, 28.0, 60.0);
        let resp = ui
            .interact(rect, ui.id().with(("chev", x as i32)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(if dir < 0.0 {
                "Previous sample"
            } else {
                "Next sample"
            });
        let c = if !has {
            INK_MUTED
        } else if resp.hovered() {
            INK
        } else {
            INK_SEC
        };
        chevron(ui.painter(), rect.shrink2(vec2(6.0, 15.0)), dir, c);
        if resp.clicked() && has {
            let cur = snap.sample_selected.min(count - 1);
            let next = if dir < 0.0 {
                (cur + count - 1) % count
            } else {
                (cur + 1) % count
            };
            let _ = shared.send(Command::SelectSample(next));
        }
    }
    let number = if has {
        format!("{:02}", snap.sample_selected + 1)
    } else {
        "--".into()
    };
    text(
        ui.painter(),
        pos2(220.0, cy) + o,
        Align2::CENTER_CENTER,
        &number,
        font_mono(168.0),
        INK,
        -4.0,
    );

    let p = ui.painter();
    let name = if has {
        snap.sample_name()
    } else {
        "no samples"
    };
    let mut size = 56.0;
    while size > 24.0 && text_width(p, name, font_ui(size), 0.0) > 690.0 {
        size -= 2.0;
    }
    text(
        p,
        pos2(470.0, 141.0) + o,
        Align2::LEFT_CENTER,
        name,
        font_ui(size),
        INK,
        0.0,
    );
    let info = if has {
        format!(
            "{} BPM / {} BEATS \u{b7} {} SLICES",
            snap.sample_bpm,
            snap.slices / 2,
            snap.slices
        )
    } else {
        "IMPORT AUDIO ON THE BANK PAGE".into()
    };
    text(
        p,
        pos2(470.0, 197.0) + o,
        Align2::LEFT_CENTER,
        &info,
        font_mono(15.0),
        INK_SEC,
        3.0,
    );

    // BREAK amount: readout, and a drag on the bar sets it directly.
    let y = 245.0;
    text(
        p,
        pos2(470.0, y) + o,
        Align2::LEFT_CENTER,
        "BREAK",
        font_mono(15.0),
        INK_SEC,
        3.0,
    );
    let frac = f32::from(snap.break_amount) / 4095.0;
    let track = at(o, 550.0, y - 1.0, 160.0, 2.0);
    bar(p, track, frac, ACCENT);
    text(
        p,
        pos2(730.0, y) + o,
        Align2::LEFT_CENTER,
        &format!("{}%", (frac * 100.0).round()),
        font_mono(18.0),
        INK,
        0.0,
    );
    let resp = ui
        .interact(
            track.expand2(vec2(4.0, 12.0)),
            ui.id().with("break"),
            Sense::click_and_drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .on_hover_text("Drag to set the break amount");
    if (resp.clicked() || resp.dragged())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let f = ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0);
        let v = (f * 4095.0).round() as u16;
        if v != snap.break_amount {
            let _ = shared.send(Command::SetBreak(v));
        }
    }

    if button(
        ui,
        at(o, 798.0, y - 19.0, 232.0, 38.0),
        "reset-fx",
        "RESET FX",
        ButtonKind::Primary,
        false,
    )
    .on_hover_text("Reset the break effects (pads 1+2+7+8)")
    .clicked()
    {
        let _ = shared.send(Command::Combo(Combo::ResetFx));
    }
    let label = if snap.muted { "START" } else { "STOP" };
    if button(
        ui,
        at(o, 1050.0, y - 19.0, 110.0, 38.0),
        "start-stop",
        label,
        ButtonKind::Secondary,
        snap.muted,
    )
    .on_hover_text("Start / stop (pads 1+4+5+8)")
    .clicked()
    {
        let _ = shared.send(Command::Combo(Combo::StartStop));
    }
}

fn slices(ui: &Ui, snap: &UiSnapshot, o: Vec2) {
    let p = ui.painter();
    text(
        p,
        pos2(40.0, 328.0) + o,
        Align2::LEFT_CENTER,
        "SLICES",
        font_mono(12.0),
        INK_SEC,
        3.0,
    );
    p.line_segment(
        [pos2(150.0, 334.0) + o, pos2(1130.0, 334.0) + o],
        Stroke::new(1.0_f32, HAIRLINE),
    );
    let total = usize::from(snap.slices);
    if total == 0 {
        return;
    }
    // At most 32 nodes; longer samples page through in windows of 32.
    let window = total.min(32);
    let current = usize::from(snap.select_beat).min(total - 1);
    let first = current / window * window;
    let shown = window.min(total - first);
    let col = (1160.0 - 136.0) / window as f32;
    for k in 0..shown {
        let idx = first + k;
        let cx = 136.0 + col * (k as f32 + 0.5);
        let on = idx == current;
        let c = pos2(cx, 334.0) + o;
        if on {
            p.circle_filled(c, 6.0, ACCENT);
        } else {
            p.circle_filled(c, 6.0, crate::ui::theme::VOID);
            p.circle_stroke(c, 5.25, Stroke::new(1.5_f32, INK));
        }
        text(
            p,
            pos2(cx, 355.0) + o,
            Align2::CENTER_CENTER,
            &(idx + 1).to_string(),
            font_mono(11.0),
            if on { ACCENT } else { INK_MUTED },
            1.0,
        );
    }
}

fn pct(v: f32) -> String {
    format!("{}", (v * 100.0).round())
}

/// Text in the middle of knob A for selector position `sel`.
fn value_a(sel: usize, snap: &UiSnapshot, knob: f32) -> String {
    match sel {
        0 if snap.sample_count == 0 => "--".into(),
        0 => format!("{:02}", snap.sample_selected + 1),
        5 => if snap.seq_recording { "REC" } else { "OFF" }.into(),
        6 => "\u{2014}".into(),
        _ => pct(knob),
    }
}

/// Text in the middle of knob B for selector position `sel`.
fn value_b(sel: usize, snap: &UiSnapshot, knob: f32) -> String {
    match sel {
        0 => pct(f32::from(snap.break_amount) / 4095.0),
        1 => format!("{:.2}", snap.stretch_q8 as f32 / 256.0),
        5 => if snap.seq_playing { "ON" } else { "OFF" }.into(),
        6 => "\u{2014}".into(),
        7 if snap.clock == ClockView::Host => "HOST".into(),
        7 => snap.internal_bpm.to_string(),
        _ => pct(knob),
    }
}

fn knobs(ui: &mut Ui, gui: &mut Gui, setter: &ParamSetter, snap: &UiSnapshot, o: Vec2) {
    let params = gui.ctx.params.clone();
    let sel = usize::try_from(params.selector.value() - 1)
        .unwrap_or(0)
        .min(7);
    let (fa, fb) = SELECTOR_FUNCTIONS[sel];
    let col_w = (1120.0 - 4.0 * 24.0) / 5.0;
    let cx = |i: usize| o.x + 40.0 + col_w * (i as f32 + 0.5) + 24.0 * i as f32;
    let label_y = 434.0 + o.y;
    let knob_rect = |i: usize| Rect::from_center_size(pos2(cx(i), 523.0 + o.y), Vec2::splat(136.0));
    let bottom_y = 612.0 + o.y;
    let sub_y = 636.0 + o.y;
    let n = sel + 1;

    let head = |ui: &Ui, i: usize, s: &str| {
        text(
            ui.painter(),
            pos2(cx(i), label_y),
            Align2::CENTER_CENTER,
            s,
            font_mono(14.0),
            INK_SEC,
            3.0,
        );
    };
    let foot = |ui: &Ui, i: usize, s: &str, on: bool| {
        text(
            ui.painter(),
            pos2(cx(i), bottom_y),
            Align2::CENTER_CENTER,
            s,
            font_mono(14.0),
            if on { INK } else { INK_SEC },
            3.0,
        );
    };

    // Selector.
    head(ui, 0, "SELECTOR");
    selector::knob(ui, knob_rect(0), &params.selector, setter);
    foot(ui, 0, &format!("{fa} / {fb}"), false);
    selector::positions(
        ui,
        Rect::from_center_size(pos2(cx(0), sub_y), vec2(col_w, 20.0)),
        &params.selector,
        setter,
        sel,
    );

    // Function A and B.
    head(ui, 1, &format!("A{n}"));
    let va = value_a(sel, snap, params.knob_a.value());
    knob::param_knob(ui, knob_rect(1), &params.knob_a, setter, &va, ACCENT);
    foot(ui, 1, fa, true);
    head(ui, 2, &format!("B{n}"));
    let vb = value_b(sel, snap, params.knob_b.value());
    knob::param_knob(ui, knob_rect(2), &params.knob_b, setter, &vb, INK);
    foot(ui, 2, fb, true);

    // The analog Filter/Vol knob and the DAC choice.
    head(ui, 3, "ANALOG");
    let vf = pct(params.filter_vol.value());
    knob::param_knob(ui, knob_rect(3), &params.filter_vol, setter, &vf, INK);
    foot(ui, 3, "FILTER / VOL", false);
    let dac = params.dac.value();
    for (mode, label, dx) in [
        (DacParam::Pwm, "PWM DAC", -11.0),
        (DacParam::Clean, "CLEAN", 11.0),
    ] {
        let align = if dx < 0.0 {
            Align2::RIGHT_CENTER
        } else {
            Align2::LEFT_CENTER
        };
        if choice(
            ui,
            pos2(cx(3) + dx, sub_y),
            align,
            ("dac", label),
            label,
            13.0,
            dac == mode,
        )
        .clicked()
        {
            set_param(setter, &params.dac, mode);
        }
    }

    // Output gain and level.
    head(ui, 4, "OUTPUT");
    let db = nih_plug::util::gain_to_db(params.output.value());
    let vo = if db <= -59.95 {
        "-INF".to_string()
    } else {
        format!("{db:.1}")
    };
    knob::param_knob(ui, knob_rect(4), &params.output, setter, &vo, INK);
    let level = meter::ballistics(ui, "out-meter", snap.output_peak);
    meter::paint(
        ui.painter(),
        Rect::from_center_size(pos2(cx(4), bottom_y), vec2(136.0, 2.0)),
        level,
    );
    let readout = if level <= -59.9 {
        "-INF DBFS".to_string()
    } else {
        format!("{level:.1} DBFS")
    };
    text(
        ui.painter(),
        pos2(cx(4), sub_y),
        Align2::CENTER_CENTER,
        &readout,
        font_mono(13.0),
        if level > 0.0 { ACCENT } else { INK_MUTED },
        2.0,
    );
}

fn pads(ui: &mut Ui, gui: &Gui, snap: &UiSnapshot, o: Vec2) -> u8 {
    let w = (1120.0 - 7.0 * 14.0) / PADS as f32;
    let keys = gui.key_pads;
    let mut held = 0u8;
    for i in 0..PADS {
        let rect = at(o, 40.0 + i as f32 * (w + 14.0), 668.0, w, 70.0);
        let bit = 1u8 << i;
        let view = pad::PadView {
            local: gui.mouse_pads & bit != 0 || keys & bit != 0,
            held: snap.pads & bit != 0,
            led: snap.leds[i],
        };
        let resp = pad::pad(ui, rect, i, view).on_hover_text(format!(
            "Pad {} (keys {} or {})",
            i + 1,
            i + 1,
            crate::ui::PAD_LETTERS[i]
        ));
        if resp.is_pointer_button_down_on() {
            held |= bit;
        }
    }
    held
}

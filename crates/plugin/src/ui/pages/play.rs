//! PLAY: the hardware panel. Hero sample readout, slice row, the four knobs plus output, pads.

use digicore_machine::{ClockView, SELECTOR_FUNCTIONS, UiSnapshot};
use nih_plug::prelude::{Param, ParamSetter};
use nih_plug_egui::egui::{self, Align2, Rect, Sense, Ui, vec2};
use zerosize_ui::{
    AmountSlider, Button, Capsule, Knob, KnobStyle, Label, LevelMeter, Mark, NavHit, Pad, PadState,
    Readout, Segment, Skin, SliceRow, Step, Type, nav_switch, patch_stepper,
};

use super::{FINE, FINE_WHEEL, at, commit, fine, fine_plain, header, point, read_percent, rect};
use crate::params::{DacParam, PADS, SyncMode};
use crate::shared::{Combo, Command};
use crate::ui::{Gui, Page};

/// Draws the page. Returns the pads held with the mouse.
pub fn show(ui: &mut Ui, gui: &mut Gui, setter: &ParamSetter, snap: &UiSnapshot) -> u8 {
    top_bar(ui, gui, setter, snap);
    hero(ui, gui, snap);
    let slices = rect(ui, 40.0, 340.0, 1200.0, 50.0);
    at(ui, slices, |ui| {
        let total = usize::from(snap.slices);
        let current = (total > 0).then(|| usize::from(snap.select_beat).min(total - 1));
        ui.add(SliceRow::new(total, current));
    });
    let rule = rect(ui, 40.0, 400.0, 1200.0, 2.0);
    at(ui, rule, zerosize_ui::rule);
    knobs(ui, gui, setter, snap);
    let held = pads(ui, gui, snap);
    let skin = Skin::current(ui.ctx());
    zerosize_ui::paint_tracked(
        ui.painter(),
        point(ui, 640.0, 820.0),
        Align2::CENTER_CENTER,
        crate::CREDIT,
        Type {
            mono: false,
            size: 13.0,
            tracking: 0.0,
        },
        skin.ink_3(),
    );
    held
}

fn top_bar(ui: &mut Ui, gui: &mut Gui, setter: &ParamSetter, snap: &UiSnapshot) {
    let params = gui.ctx.params.clone();
    let shared = gui.ctx.shared.clone();
    let nav = header(ui, |ui| {
        // SYNC HOST / INT: the host parameter.
        let mut sync = usize::from(params.sync.value() == SyncMode::Internal);
        if ui
            .add(
                Segment::new(&mut sync, &["HOST", "INT"])
                    .caption("SYNC")
                    .mark(Mark::Accent)
                    .gap(10.0),
            )
            .on_hover_text("Clock from the host or the firmware's own tempo")
            .changed()
        {
            let mode = if sync == 1 {
                SyncMode::Internal
            } else {
                SyncMode::Host
            };
            super::set_param(setter, &params.sync, mode);
        }
        ui.add(Readout::new(
            "BPM",
            &format!("{:.2}", f64::from(snap.bpm_x100) / 100.0),
        ));
        ui.add(Readout::new(
            "BAR",
            &format!("{:03}.{}", snap.bar, snap.beat),
        ));
        let slice = if snap.slices == 0 {
            "--/--".to_string()
        } else {
            format!("{:02}/{:02}", snap.select_beat + 1, snap.slices)
        };
        ui.add(Readout::new("SLICE", &slice));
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
            // The capsule shows the firmware's state; a click asks the firmware to change it.
            let mut shown = on;
            if ui
                .add(Capsule::new(&mut shown, label))
                .on_hover_text(tip)
                .clicked()
            {
                let _ = shared.send(Command::Combo(combo));
            }
        }
        let (beat, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
        zerosize_ui::led(
            ui.painter(),
            beat.center(),
            4.0,
            Skin::current(ui.ctx()).ink,
            if snap.beat_led { 255 } else { 0 },
        );
        ui.interact(beat, ui.scope_id().with("beat-led"), Sense::hover())
            .on_hover_text("Beat");
        let (rgb, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
        zerosize_ui::led_rgb(ui.painter(), rgb.center(), 4.0, snap.rgb);
        ui.interact(rgb, ui.scope_id().with("rgb-led"), Sense::hover())
            .on_hover_text("RGB LED: knob A red, knob B blue");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            nav_switch(ui, "BANK", false)
        })
        .inner
    });
    match nav {
        Some(NavHit::Page) => gui.page = Page::Bank,
        Some(NavHit::Setup) => gui.page = Page::Setup,
        None => {}
    }
}

fn hero(ui: &mut Ui, gui: &Gui, snap: &UiSnapshot) {
    let shared = gui.ctx.shared.clone();
    let count = snap.sample_count;
    let has = count > 0;
    let number = if has {
        format!("{:02}", snap.sample_selected + 1)
    } else {
        "--".into()
    };
    let stepper = rect(ui, 40.0, 100.0, 420.0, 150.0);
    let step = at(ui, stepper, |ui| patch_stepper(ui, &number, 150.0));
    if let Some(step) = step
        && has
    {
        let cur = snap.sample_selected.min(count - 1);
        let next = match step {
            Step::Prev => (cur + count - 1) % count,
            Step::Next => (cur + 1) % count,
        };
        let _ = shared.send(Command::SelectSample(next));
    }

    let area = rect(ui, 560.0, 110.0, 680.0, 200.0);
    at(ui, area, |ui| {
        ui.spacing_mut().item_spacing.y = 16.0;
        let name = if has {
            snap.sample_name()
        } else {
            "no samples"
        };
        // The name shrinks to fit the panel.
        let mut style = Type::TITLE;
        while style.size > 24.0
            && zerosize_ui::tracked_width(ui.painter(), style, name) > ui.available_width()
        {
            style = style.sized(style.size - 2.0);
        }
        ui.add(Label::title(name).style(style));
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
        ui.add(Label::caption(&info));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 24.0;
            let mut amount = f32::from(snap.break_amount) / 4095.0;
            let resp = ui
                .add(AmountSlider::new(&mut amount).caption("BREAK").track(160.0))
                .on_hover_text("Drag to set the break amount");
            if resp.changed() {
                let v = (amount.clamp(0.0, 1.0) * 4095.0).round() as u16;
                if v != snap.break_amount {
                    let _ = shared.send(Command::SetBreak(v));
                }
            }
            if ui
                .add(Button::new("RESET FX").strong(true).width(230.0))
                .on_hover_text("Reset the break effects (pads 1+2+7+8)")
                .clicked()
            {
                let _ = shared.send(Command::Combo(Combo::ResetFx));
            }
            let label = if snap.muted { "START" } else { "STOP" };
            if ui
                .add(Button::new(label).active(snap.muted).width(110.0))
                .on_hover_text("Start / stop (pads 1+4+5+8)")
                .clicked()
            {
                let _ = shared.send(Command::Combo(Combo::StartStop));
            }
        });
    });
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

/// The 220 × 240 box of knob column `i`, the knob centred 540 down the canvas.
fn column(ui: &Ui, i: usize) -> Rect {
    let c = super::point(ui, super::column(i, 5), 540.0);
    Rect::from_center_size(c, vec2(220.0, 240.0))
}

fn knobs(ui: &mut Ui, gui: &Gui, setter: &ParamSetter, snap: &UiSnapshot) {
    let params = gui.ctx.params.clone();
    let sel = usize::try_from(params.selector.value() - 1)
        .unwrap_or(0)
        .min(7);
    let (fa, fb) = SELECTOR_FUNCTIONS[sel];
    let n = sel + 1;

    // Selector, with its positions to jump to.
    let col = column(ui, 0);
    at(ui, col, |ui| {
        ui.vertical_centered(|ui| {
            let mut v = params.selector.value();
            let before = v;
            let format = |v: i32| v.to_string();
            let label = format!("{fa} / {fb}");
            let resp = ui
                .add(
                    Knob::new(&mut v, 1..=8)
                        .slot("SELECTOR")
                        .label(&label)
                        .default(1)
                        .format(&format)
                        .style(KnobStyle::Dot)
                        .id_salt("selector"),
                )
                .on_hover_text(format!("Selector position {before}"));
            let changed = (v != before).then(|| params.selector.preview_normalized(v));
            commit(setter, &params.selector, &resp, changed);
            ui.add_space(6.0);
            let mut pos = sel;
            let resp = ui.add(
                Segment::new(&mut pos, &["1", "2", "3", "4", "5", "6", "7", "8"])
                    .mark(Mark::Accent)
                    .gap(12.0),
            );
            if resp.changed() {
                super::set_param(
                    setter,
                    &params.selector,
                    i32::try_from(pos + 1).unwrap_or(1),
                );
            }
        });
    });

    // Function A and B.
    for (i, param, slot, label) in [
        (1, &params.knob_a, format!("A{n}"), fa),
        (2, &params.knob_b, format!("B{n}"), fb),
    ] {
        let col = column(ui, i);
        at(ui, col, |ui| {
            ui.vertical_centered(|ui| {
                let mut v = fine(param);
                let before = v;
                let format = |v: i32| {
                    let knob = fine_plain(param, v);
                    if i == 1 {
                        value_a(sel, snap, knob)
                    } else {
                        value_b(sel, snap, knob)
                    }
                };
                let resp = ui
                    .add(
                        Knob::new(&mut v, 0..=FINE)
                            .slot(&slot)
                            .label(label)
                            .default((param.default_normalized_value() * FINE as f32) as i32)
                            .format(&format)
                            .parse(&read_percent)
                            .wheel_step(FINE_WHEEL)
                            .style(KnobStyle::Dot)
                            .id_salt(("function", i)),
                    )
                    .on_hover_text(param.to_string());
                commit(
                    setter,
                    param,
                    &resp,
                    (v != before).then_some(v as f32 / FINE as f32),
                );
            });
        });
    }

    // The analog Filter/Vol knob and the DAC choice.
    let col = column(ui, 3);
    at(ui, col, |ui| {
        ui.vertical_centered(|ui| {
            let param = &params.filter_vol;
            let mut v = fine(param);
            let before = v;
            let format = |v: i32| pct(fine_plain(param, v));
            let resp = ui
                .add(
                    Knob::new(&mut v, 0..=FINE)
                        .slot("ANALOG")
                        .label("FILTER / VOL")
                        .default((param.default_normalized_value() * FINE as f32) as i32)
                        .format(&format)
                        .parse(&read_percent)
                        .wheel_step(FINE_WHEEL)
                        .style(KnobStyle::Dot)
                        .id_salt("filter-vol"),
                )
                .on_hover_text(param.to_string());
            commit(
                setter,
                param,
                &resp,
                (v != before).then_some(v as f32 / FINE as f32),
            );
            ui.add_space(6.0);
            let mut dac = usize::from(params.dac.value() == DacParam::Clean);
            if ui
                .add(
                    Segment::new(&mut dac, &["PWM DAC", "CLEAN"])
                        .mark(Mark::Accent)
                        .gap(16.0),
                )
                .changed()
            {
                let mode = if dac == 1 {
                    DacParam::Clean
                } else {
                    DacParam::Pwm
                };
                super::set_param(setter, &params.dac, mode);
            }
        });
    });

    // Output gain and level.
    let col = column(ui, 4);
    at(ui, col, |ui| {
        ui.vertical_centered(|ui| {
            let param = &params.output;
            let mut v = fine(param);
            let before = v;
            let format = |v: i32| {
                let db = nih_plug::util::gain_to_db(fine_plain(param, v));
                if db <= -59.95 {
                    "-INF".to_string()
                } else if db.abs() < 0.05 {
                    "0.0".to_string()
                } else {
                    format!("{db:.1}")
                }
            };
            let parse = |t: &str| {
                let t = t.trim();
                if t.eq_ignore_ascii_case("-inf") {
                    return Some(0);
                }
                param
                    .string_to_normalized_value(t)
                    .map(|n| (n * FINE as f32).round() as i32)
            };
            let resp = ui
                .add(
                    Knob::new(&mut v, 0..=FINE)
                        .slot("OUTPUT")
                        .label("GAIN DB")
                        .default((param.default_normalized_value() * FINE as f32).round() as i32)
                        .format(&format)
                        .parse(&parse)
                        .wheel_step(FINE_WHEEL)
                        .style(KnobStyle::Dot)
                        .id_salt("output"),
                )
                .on_hover_text(param.to_string());
            commit(
                setter,
                param,
                &resp,
                (v != before).then_some(v as f32 / FINE as f32),
            );
            ui.add_space(6.0);
            let level = zerosize_ui::meter_ballistics(ui, "out-meter", snap.output_peak);
            ui.add(LevelMeter::new(level).readout(true));
        });
    });
}

fn pads(ui: &mut Ui, gui: &Gui, snap: &UiSnapshot) -> u8 {
    let keys = gui.key_pads;
    let row = rect(ui, 40.0, 690.0, 1200.0, 80.0);
    at(ui, row, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let w = (1200.0 - 7.0 * 14.0) / PADS as f32;
            let mut held = 0u8;
            for i in 0..PADS {
                let bit = 1u8 << i;
                let state = PadState {
                    held: gui.mouse_pads & bit != 0 || keys & bit != 0 || snap.pads & bit != 0,
                    led: snap.leds[i],
                };
                let label = (i + 1).to_string();
                let resp = ui
                    .add(Pad::new(&label, state).size(w, 72.0))
                    .on_hover_text(format!(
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
        })
        .inner
    })
}

//! SEQUENCE: the firmware sequencer's memory, recording and playback state.

use digicore_machine::UiSnapshot;
use nih_plug_egui::egui::{Align2, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

use super::play::stat;
use super::{at, gear_nav};
use crate::shared::Command;
use crate::ui::theme::{
    ACCENT, HAIRLINE, HAIRLINE_HI, INK, INK_MUTED, INK_SEC, TELEMETRY, font_mono, with_alpha,
};
use crate::ui::widgets::{ButtonKind, button, choice, paragraph, text};
use crate::ui::{Gui, Page};

const COLS: usize = 16;
const ROWS: usize = 8;

pub fn show(ui: &mut Ui, gui: &mut Gui, snap: &UiSnapshot) {
    let o = ui.max_rect().min.to_vec2();
    top_bar(ui, gui, snap, o);
    grid(ui, snap, o);
    help(ui, o);
}

fn top_bar(ui: &mut Ui, gui: &mut Gui, snap: &UiSnapshot, o: Vec2) {
    let y = 28.0 + o.y;
    let r = text(
        ui.painter(),
        pos2(40.0 + o.x, y),
        Align2::LEFT_CENTER,
        "SEQUENCER",
        font_mono(15.0),
        INK_SEC,
        2.0,
    );
    let mut x = r.right() + 12.0;
    for (label, on) in [("REC", snap.seq_recording), ("PLAY", snap.seq_playing)] {
        let resp = choice(
            ui,
            pos2(x, y),
            Align2::LEFT_CENTER,
            ("seq-state", label),
            label,
            15.0,
            on,
        );
        x = resp.rect.right() + 6.0;
    }
    x += 24.0;
    x = stat(ui, x, y, "LENGTH", &format!("{:03}", snap.seq_len)) + 30.0;
    let last = if snap.seq_last == 255 {
        "---".to_string()
    } else {
        format!("{:03}", u16::from(snap.seq_last) + 1)
    };
    x = stat(ui, x, y, "LAST", &last) + 30.0;
    if button(
        ui,
        at(o, x - o.x, 12.0, 110.0, 32.0),
        "seq-clear",
        "CLEAR",
        ButtonKind::Secondary,
        false,
    )
    .on_hover_text("Erase the sequencer memory")
    .clicked()
    {
        let _ = gui.ctx.shared.send(Command::ClearSequencer);
    }
    gear_nav(ui, gui, o, Page::Play);
}

fn grid(ui: &Ui, snap: &UiSnapshot, o: Vec2) {
    let p = ui.painter();
    let well = at(o, 40.0, 96.0, 1120.0, 28.0 + ROWS as f32 * 56.0);
    p.rect_filled(well, 4.0, TELEMETRY);
    p.rect_stroke(
        well,
        4.0,
        Stroke::new(1.0_f32, HAIRLINE),
        StrokeKind::Inside,
    );
    let inner = well.shrink(14.0);
    let gap = 6.0;
    let cw = (inner.width() - gap * (COLS - 1) as f32) / COLS as f32;
    let ch = (inner.height() - gap * (ROWS - 1) as f32) / ROWS as f32;
    let len = usize::from(snap.seq_len).min(snap.seq_mem.len());
    for (i, &v) in snap.seq_mem.iter().enumerate() {
        let (row, col) = (i / COLS, i % COLS);
        let cell = egui_rect(
            inner.left() + col as f32 * (cw + gap),
            inner.top() + row as f32 * (ch + gap),
            cw,
            ch,
        );
        let used = i < len;
        let last = usize::from(snap.seq_last) == i;
        let border = if last {
            ACCENT
        } else if used {
            HAIRLINE_HI
        } else {
            HAIRLINE
        };
        if last && (snap.seq_recording || snap.seq_playing) {
            p.rect_filled(cell, 3.0, with_alpha(ACCENT, 28));
        }
        p.rect_stroke(cell, 3.0, Stroke::new(1.0_f32, border), StrokeKind::Inside);
        text(
            p,
            cell.left_top() + vec2(6.0, 5.0),
            Align2::LEFT_TOP,
            &format!("{:03}", i + 1),
            font_mono(9.0),
            INK_MUTED,
            0.0,
        );
        text(
            p,
            cell.center() + vec2(0.0, 5.0),
            Align2::CENTER_CENTER,
            &v.to_string(),
            font_mono(16.0),
            if last {
                ACCENT
            } else if used {
                INK
            } else {
                INK_MUTED
            },
            0.0,
        );
    }
    if len == 0 {
        p.rect_filled(well.shrink(1.0), 4.0, with_alpha(TELEMETRY, 190));
        text(
            p,
            well.center(),
            Align2::CENTER_CENTER,
            "EMPTY",
            font_mono(18.0),
            INK_SEC,
            6.0,
        );
    }
}

fn egui_rect(x: f32, y: f32, w: f32, h: f32) -> nih_plug_egui::egui::Rect {
    nih_plug_egui::egui::Rect::from_min_size(pos2(x, y), vec2(w, h))
}

fn help(ui: &Ui, o: Vec2) {
    let p = ui.painter();
    let y = 96.0 + 28.0 + ROWS as f32 * 56.0 + 28.0;
    text(
        p,
        pos2(40.0, y) + o,
        Align2::LEFT_TOP,
        "HOW IT WORKS",
        font_mono(12.0),
        INK_SEC,
        3.0,
    );
    paragraph(
        p,
        pos2(40.0, y + 26.0) + o,
        1120.0,
        "The sequencer belongs to the firmware. Record with the sequencer selector position \
         (6: SEQ REC / SEQ PLAY): function A records, function B plays back what was recorded. \
         While recording, what you play on the pads is written into the step memory above; \
         the last step written is marked. The memory is part of the firmware's settings and is \
         saved with the project. CLEAR erases it.",
        font_mono(12.0),
        INK_SEC,
    );
}

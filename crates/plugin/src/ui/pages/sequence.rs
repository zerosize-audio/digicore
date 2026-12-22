//! SEQUENCE: the firmware sequencer's memory, recording and playback state.

use digicore_machine::UiSnapshot;
use nih_plug_egui::egui::{self, Ui};
use zerosize_ui::{Button, Label, MemoryGrid, Readout, body};

use super::{at, header, rect};
use crate::shared::Command;
use crate::ui::Gui;

const COLS: usize = 16;
const ROWS: usize = 8;

pub fn show(ui: &mut Ui, gui: &mut Gui, snap: &UiSnapshot) {
    top_bar(ui, gui, snap);
    let len = usize::from(snap.seq_len).min(snap.seq_mem.len());
    let current = (snap.seq_last != 255).then_some(usize::from(snap.seq_last));
    let value = |i: usize| snap.seq_mem.get(i).map_or(String::new(), u8::to_string);
    let grid = rect(ui, 40.0, 100.0, 1200.0, 28.0 + ROWS as f32 * 60.0);
    MemoryGrid::new(COLS * ROWS, COLS, &value)
        .len(len)
        .current(current)
        .live(snap.seq_recording || snap.seq_playing)
        .show_at(ui, grid);
    let help = rect(
        ui,
        40.0,
        grid.bottom() - ui.max_rect().top() + 32.0,
        1200.0,
        160.0,
    );
    at(ui, help, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        ui.add(Label::section("HOW IT WORKS"));
        body(
            ui,
            "The sequencer belongs to the firmware. Record with the sequencer selector position \
             (6: SEQ REC / SEQ PLAY): function A records, function B plays back what was recorded. \
             While recording, what you play on the pads is written into the step memory above; \
             the last step written is marked. The memory is part of the firmware's settings and \
             is saved with the project. CLEAR erases it.",
        );
    });
}

fn top_bar(ui: &mut Ui, gui: &Gui, snap: &UiSnapshot) {
    let last = if snap.seq_last == 255 {
        "---".to_string()
    } else {
        format!("{:03}", u16::from(snap.seq_last) + 1)
    };
    header(ui, |ui| {
        let on_off = |on: bool| if on { "ON" } else { "OFF" };
        ui.add(Readout::new("REC", on_off(snap.seq_recording)).accent(snap.seq_recording));
        ui.add(Readout::new("PLAY", on_off(snap.seq_playing)).accent(snap.seq_playing));
        ui.add(Readout::new("LENGTH", &format!("{:03}", snap.seq_len)));
        ui.add(Readout::new("LAST", &last));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add(Button::new("CLEAR"))
                .on_hover_text("Erase the sequencer memory")
                .clicked()
            {
                let _ = gui.ctx.shared.send(Command::ClearSequencer);
            }
        });
    });
}

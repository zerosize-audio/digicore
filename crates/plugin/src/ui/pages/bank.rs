//! BANK: the sample list, the selected sample's waveform and settings, and bank files.

use std::sync::PoisonError;
use std::sync::atomic::Ordering;

use digicore_bank::{Bank, CAPACITY_BYTES, MAX_SAMPLES, NAME_BYTES, SAMPLE_RATE, Sample};
use digicore_machine::UiSnapshot;
use nih_plug_egui::egui::{self, Align2, Id, Sense, Ui, Vec2, vec2};
use zerosize_ui::{
    Bar, Button, Columns, Field, Label, Notice, NumberField, Peaks, PopupList, Readout, Skin,
    TableRow, Type, Waveform, note, paint_tracked, table_header,
};

use super::{at, header, rect};
use crate::shared::Command;
use crate::ui::Gui;
use crate::ui::worker::{Job, human_bytes};

/// Row height of the sample list.
const ROW: f32 = 48.0;
/// Seconds a DELETE click stays armed waiting for the confirming click.
const DELETE_ARM_S: f64 = 3.0;

/// Editor-side state of the bank page.
#[derive(Debug, Default)]
pub struct BankUi {
    selected: usize,
    /// `(bank_serial, index)` the cached peaks and the field texts belong to.
    loaded: Option<(u32, usize)>,
    peaks: Peaks,
    name: String,
    bpm: i32,
    beats: i32,
    /// Kept range of the selected sample, as fractions.
    crop: (f32, f32),
    delete_armed: Option<f64>,
}

/// An edit collected while the bank is read, applied once the read lock is gone.
enum Edit {
    Move(usize, usize),
    Rename(usize, String),
    Bpm(usize, u16),
    Beats(usize, u16),
    Crop(usize, (f32, f32)),
    Delete(usize),
}

/// Printable ASCII only, at most the hardware's 47 name bytes.
fn clean_name(s: &str) -> String {
    s.chars()
        .filter(|c| (' '..='~').contains(c))
        .take(NAME_BYTES - 1)
        .collect::<String>()
        .trim()
        .to_string()
}

fn seconds(pcm_len: usize) -> f32 {
    pcm_len as f32 / SAMPLE_RATE as f32
}

/// Cuts `sample` down to the fractions `crop`, keeping its tempo: the beat count shrinks with it.
pub fn crop_sample(sample: &mut Sample, crop: (f32, f32)) {
    let len = sample.pcm.len();
    if len < 2 {
        return;
    }
    let a = ((crop.0.clamp(0.0, 1.0) * len as f32) as usize).min(len - 1);
    let b = ((crop.1.clamp(0.0, 1.0) * len as f32).round() as usize).clamp(a + 1, len);
    let kept = b - a;
    sample.crop(a, b);
    let beats = (f64::from(sample.beats) * kept as f64 / len as f64).round();
    sample.beats = (beats as u16).max(1);
}

fn apply(bank: &mut Bank, edit: Edit) {
    match edit {
        Edit::Move(from, to) => {
            if from < bank.samples.len() && to < bank.samples.len() {
                bank.samples.swap(from, to);
            }
        }
        Edit::Rename(i, name) => {
            if let Some(s) = bank.samples.get_mut(i) {
                s.name = name;
            }
        }
        Edit::Bpm(i, v) => {
            if let Some(s) = bank.samples.get_mut(i) {
                s.source_bpm = v;
            }
        }
        Edit::Beats(i, v) => {
            if let Some(s) = bank.samples.get_mut(i) {
                s.beats = v;
            }
        }
        Edit::Crop(i, c) => {
            if let Some(s) = bank.samples.get_mut(i) {
                crop_sample(s, c);
            }
        }
        Edit::Delete(i) => {
            if i < bank.samples.len() {
                bank.samples.remove(i);
            }
        }
    }
}

/// The sample list's columns: index, name, BPM, beats, length, size.
const COLUMNS: Columns<'static> = &[
    ("#", 0.0),
    ("NAME", 44.0),
    ("BPM", 260.0),
    ("BEATS", 316.0),
    ("LEN", 380.0),
    ("SIZE", 444.0),
];
/// Rows of the list shown at once; more scroll.
const VISIBLE_ROWS: f32 = 12.0;
/// The detail panel: left edge and width.
const DETAIL_X: f32 = 610.0;
const DETAIL_W: f32 = 630.0;
/// The FILE menu.
const FILE_ITEMS: [&str; 4] = [
    "OPEN BANK...",
    "SAVE BANK AS...",
    "EXPORT HARDWARE .BIN...",
    "FACTORY BANK",
];

/// Peaks of 8-bit unsigned PCM, for the kit's waveform.
fn peaks_from_pcm(pcm: &[u8]) -> Peaks {
    if pcm.is_empty() {
        return Peaks::default();
    }
    let n = Peaks::COLUMNS.min(pcm.len());
    let cols = (0..n)
        .map(|c| {
            let a = c * pcm.len() / n;
            let b = ((c + 1) * pcm.len() / n).max(a + 1);
            pcm[a..b].iter().fold((1.0_f32, -1.0_f32), |(lo, hi), &v| {
                let s = (f32::from(v) - 128.0) / 128.0;
                (lo.min(s), hi.max(s))
            })
        })
        .collect();
    Peaks { cols }
}

pub fn show(ui: &mut Ui, gui: &mut Gui, snap: &UiSnapshot) {
    let shared = gui.ctx.shared.clone();
    let serial = shared.bank_serial.load(Ordering::Acquire);
    let busy = shared.busy.load(Ordering::Acquire);
    let mut edits = Vec::new();

    {
        let bank = shared.bank.read().unwrap_or_else(PoisonError::into_inner);
        let count = bank.samples.len();
        if count > 0 {
            gui.bank.selected = gui.bank.selected.min(count - 1);
        }
        let sel = gui.bank.selected;
        if gui.bank.loaded != Some((serial, sel)) {
            load_selection(gui, &bank, serial, sel);
        }
        top_bar(ui, gui, &bank, busy);
        list(ui, gui, &bank, snap, &mut edits);
        let panel = rect(ui, DETAIL_X, 90.0, DETAIL_W, 770.0);
        at(ui, panel, |ui| {
            ui.spacing_mut().item_spacing.y = 16.0;
            if let Some(sample) = bank.samples.get(sel) {
                detail(ui, gui, sample, snap, &mut edits);
            } else {
                empty(ui);
            }
            status(ui, gui, busy);
        });
    }

    if !edits.is_empty() {
        let mut bank = shared.bank.write().unwrap_or_else(PoisonError::into_inner);
        for e in edits {
            if let Edit::Move(_, to) = e {
                gui.bank.selected = to;
            }
            apply(&mut bank, e);
        }
        drop(bank);
        shared.bump_bank();
        gui.worker().send(Job::Push);
    }
}

fn load_selection(gui: &mut Gui, bank: &Bank, serial: u32, sel: usize) {
    let same_sample = gui.bank.loaded.is_some_and(|(_, i)| i == sel);
    gui.bank.loaded = Some((serial, sel));
    if let Some(s) = bank.samples.get(sel) {
        gui.bank.peaks = peaks_from_pcm(&s.pcm);
        gui.bank.name.clone_from(&s.name);
        gui.bank.bpm = i32::from(s.source_bpm);
        gui.bank.beats = i32::from(s.beats);
    } else {
        gui.bank.peaks = Peaks::default();
        gui.bank.name.clear();
    }
    if !same_sample || gui.bank.crop.1 <= gui.bank.crop.0 {
        gui.bank.delete_armed = None;
    }
    gui.bank.crop = (0.0, 1.0);
}

fn top_bar(ui: &mut Ui, gui: &mut Gui, bank: &Bank, busy: bool) {
    let mut name: String = if bank.name.is_empty() {
        "UNTITLED".into()
    } else {
        bank.name.to_uppercase()
    };
    if name.chars().count() > 16 {
        name = name.chars().take(15).collect::<String>() + ".";
    }
    let used = bank.audio_bytes();
    let frac = used as f32 / CAPACITY_BYTES as f32;
    let menu = Id::unique("bank-file-menu");
    let file = header(ui, |ui| {
        ui.add(Readout::new("BANK", &name));
        ui.add(Readout::new(
            "SAMPLES",
            &format!("{} / {MAX_SAMPLES}", bank.samples.len()),
        ));
        ui.add(Readout::new(
            "USED",
            &format!(
                "{} / {:.1} MB",
                trim_mb(used),
                CAPACITY_BYTES as f64 / 1_048_576.0
            ),
        ));
        ui.add(Bar::new(frac).size(140.0, 2.0).accent(frac > 0.95));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            let file = ui.add(Button::new("FILE"));
            if file.clicked() {
                PopupList::set_open(ui.ctx(), menu, !PopupList::is_open(ui.ctx(), menu));
            }
            if ui
                .add(Button::new("IMPORT").strong(true))
                .on_hover_text("Add audio files (WAV, AIFF, FLAC, MP3, OGG)")
                .clicked()
            {
                gui.worker().send(Job::Import);
            }
            if busy {
                let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                zerosize_ui::spinner(ui.painter(), r.center(), 7.0, ui.input(|i| i.time));
            }
            file.rect
        })
        .inner
    });
    if PopupList::is_open(ui.ctx(), menu) {
        let list = PopupList::new(menu, &FILE_ITEMS)
            .rows(FILE_ITEMS.len())
            .row_height(34.0)
            .show(ui, file);
        if let Some(i) = list.picked {
            let job = match i {
                0 => Job::Open,
                1 => Job::Save,
                2 => Job::Export,
                _ => Job::Factory,
            };
            gui.worker().send(job);
        }
        if list.close {
            PopupList::set_open(ui.ctx(), menu, false);
        }
    }
}

fn trim_mb(n: usize) -> String {
    format!("{:.1}", n as f64 / 1_048_576.0)
}

fn list(ui: &mut Ui, gui: &mut Gui, bank: &Bank, snap: &UiSnapshot, edits: &mut Vec<Edit>) {
    let area = rect(ui, 40.0, 90.0, 560.0, 770.0);
    let count = bank.samples.len();
    let mut select = None;
    let mut preview = None;
    at(ui, area, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        table_header(ui, COLUMNS);
        egui::ScrollArea::vertical()
            .id_salt("bank-list")
            .max_height(ROW * VISIBLE_ROWS)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                for (i, s) in bank.samples.iter().enumerate() {
                    let index = format!("{:02}", i + 1);
                    let bpm = s.source_bpm.to_string();
                    let beats = s.beats.to_string();
                    let len = format!("{:.1}s", seconds(s.pcm.len()));
                    let size = human_bytes(s.pcm.len());
                    let cells = [s.name.as_str(), &bpm, &beats, &len, &size];
                    let ev = TableRow::new(&index, &cells, COLUMNS)
                        .selected(i == gui.bank.selected)
                        .marked(usize::from(snap.sample) == i && snap.sample_count > 0)
                        .reorder(i > 0, i + 1 < count)
                        .small_from(4)
                        .show(ui);
                    if ev.clicked {
                        select = Some(i);
                    }
                    if ev.double_clicked {
                        preview = Some(i);
                    }
                    match ev.moved {
                        Some(-1) if i > 0 => edits.push(Edit::Move(i, i - 1)),
                        Some(1) if i + 1 < count => edits.push(Edit::Move(i, i + 1)),
                        _ => {}
                    }
                }
            });
        ui.add_space(16.0);
        note(
            ui,
            "Reorder with the arrows; double-click a row to preview. A1 SAMPLE picks by position in this list.",
        );
    });
    if let Some(i) = select {
        gui.bank.selected = i;
    }
    if let Some(i) = preview {
        let _ = gui.ctx.shared.send(Command::Preview(u16::try_from(i).ok()));
    }
}

fn empty(ui: &mut Ui) {
    let skin = Skin::current(ui.ctx());
    ui.add(
        Label::title("--")
            .style(Type::TITLE.sized(64.0))
            .color(skin.ink_3()),
    );
    note(
        ui,
        "The bank is empty. IMPORT adds audio files; FILE opens a saved bank or restores the factory bank.",
    );
}

/// A number field committed to the bank when a gesture ends: a drag once, on release; a
/// wheel notch, reset or typed value at once.
fn field_commit(resp: &egui::Response) -> bool {
    (resp.changed() && !resp.dragged()) || resp.drag_stopped()
}

fn detail(ui: &mut Ui, gui: &mut Gui, sample: &Sample, snap: &UiSnapshot, edits: &mut Vec<Edit>) {
    let sel = gui.bank.selected;
    let skin = Skin::current(ui.ctx());

    // Number and the name, editable in place.
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        let big = Type::TITLE.sized(64.0);
        let num = format!("{:02}", sel + 1);
        let w = zerosize_ui::tracked_width(ui.painter(), big, &num);
        let (r, _) = ui.allocate_exact_size(vec2(w, 64.0), Sense::hover());
        paint_tracked(
            ui.painter(),
            r.left_center(),
            Align2::LEFT_CENTER,
            &num,
            big,
            skin.ink,
        );
        let resp = ui
            .add(
                Field::editable(&mut gui.bank.name)
                    .font(zerosize_ui::text::sans(30.0))
                    .width(ui.available_width())
                    .height(56.0)
                    .char_limit(NAME_BYTES - 1),
            )
            .on_hover_text("Click to rename");
        if resp.lost_focus() {
            let name = clean_name(&gui.bank.name);
            if !name.is_empty() && name != sample.name {
                edits.push(Edit::Rename(sel, name));
            } else {
                gui.bank.name.clone_from(&sample.name);
            }
        }
    });

    // Waveform with slice numbers and crop handles.
    let playing = (usize::from(snap.sample) == sel && snap.sample_count > 0 && !snap.muted)
        .then_some(u32::from(snap.select_beat));
    ui.add(
        Waveform::new(&gui.bank.peaks)
            .slices(sample.slices())
            .playing(playing)
            .size(DETAIL_W, 170.0)
            .crop(&mut gui.bank.crop),
    );

    // Source BPM, beats, slices.
    let fw = (DETAIL_W - 48.0) / 3.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 24.0;
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.add(Label::caption("SOURCE BPM"));
            let resp = ui.add(
                NumberField::new(&mut gui.bank.bpm, 20..=999, ("bpm", sel))
                    .default(i32::from(sample.source_bpm))
                    .size(fw, 40.0),
            );
            if field_commit(&resp) {
                match u16::try_from(gui.bank.bpm) {
                    Ok(v) if v != sample.source_bpm => edits.push(Edit::Bpm(sel, v)),
                    _ => {}
                }
            }
        });
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.add(Label::caption("BEATS"));
            let resp = ui.add(
                NumberField::new(&mut gui.bank.beats, 1..=256, ("beats", sel))
                    .default(i32::from(sample.beats))
                    .size(fw, 40.0),
            );
            if field_commit(&resp) {
                match u16::try_from(gui.bank.beats) {
                    Ok(v) if v != sample.beats => edits.push(Edit::Beats(sel, v)),
                    _ => {}
                }
            }
        });
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.add(Label::caption("SLICES"));
            ui.add(
                Field::new(&sample.slices().to_string())
                    .font(zerosize_ui::text::mono(18.0))
                    .width(fw)
                    .height(40.0),
            )
            .on_hover_text("Two per beat");
        });
    });

    note(
        ui,
        "Imported audio becomes 24 kHz, 8-bit mono, peak -1 dBFS, like the hardware loader. BPM and beats are read from the file name (bpm172_beats8) or guessed from the length.",
    );

    // Preview, replace, delete.
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let previewing = snap.previewing;
        let label = if previewing {
            "STOP PREVIEW"
        } else {
            "PREVIEW"
        };
        if ui
            .add(
                Button::new(label)
                    .strong(true)
                    .active(previewing)
                    .width(DETAIL_W - 328.0),
            )
            .clicked()
        {
            let cmd = if previewing {
                Command::Preview(None)
            } else {
                Command::Preview(u16::try_from(sel).ok())
            };
            let _ = gui.ctx.shared.send(cmd);
        }
        if ui
            .add(Button::new("REPLACE").width(150.0))
            .on_hover_text("Replace this sample with another audio file")
            .clicked()
        {
            gui.worker().send(Job::Replace(sel));
        }
        let now = ui.input(|i| i.time);
        let armed = gui
            .bank
            .delete_armed
            .is_some_and(|t| now - t < DELETE_ARM_S);
        let label = if armed { "CONFIRM" } else { "DELETE" };
        if ui
            .add(Button::new(label).active(armed).width(150.0))
            .clicked()
        {
            if armed {
                gui.bank.delete_armed = None;
                edits.push(Edit::Delete(sel));
            } else {
                gui.bank.delete_armed = Some(now);
            }
        }
    });

    // Crop.
    let (c0, c1) = gui.bank.crop;
    let len = seconds(sample.pcm.len());
    if c0 > 0.0 || c1 < 1.0 {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            ui.add(
                Label::caption(&format!(
                    "CROP {:.2}s - {:.2}s ({:.2}s)",
                    c0 * len,
                    c1 * len,
                    (c1 - c0) * len
                ))
                .accent(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                if ui.add(Button::new("RESET").width(150.0)).clicked() {
                    gui.bank.crop = (0.0, 1.0);
                }
                if ui
                    .add(Button::new("APPLY CROP").strong(true).width(150.0))
                    .on_hover_text(
                        "Cut the sample to the marked range; the beat count shrinks with it",
                    )
                    .clicked()
                {
                    edits.push(Edit::Crop(sel, (c0, c1)));
                }
            });
        });
    } else {
        note(ui, "Drag the edges of the waveform to crop.");
    }
}

fn status(ui: &mut Ui, gui: &Gui, busy: bool) {
    let error = gui
        .ctx
        .shared
        .last_error
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if let Some(msg) = error {
        if Notice::error(&msg).show(ui).dismissed {
            gui.ctx.shared.set_error(None);
        }
    } else if busy {
        Notice::busy("WORKING...").show(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(len: usize, beats: u16) -> Sample {
        Sample {
            name: "t".into(),
            source_bpm: 120,
            beats,
            peak: 0,
            pcm: (0..len)
                .map(|i| if i < len / 2 { 128 } else { 228 })
                .collect(),
        }
    }

    #[test]
    fn crop_keeps_the_range_and_scales_beats() {
        let mut s = sample(1000, 8);
        crop_sample(&mut s, (0.5, 1.0));
        assert_eq!(s.pcm.len(), 500);
        assert_eq!(s.beats, 4);
        assert_eq!(s.peak, 100);
        let mut s = sample(1000, 8);
        crop_sample(&mut s, (0.0, 0.01));
        assert_eq!(s.beats, 1);
    }

    #[test]
    fn names_are_printable_ascii_and_fit() {
        assert_eq!(clean_name("  kick\u{e9} loop\t"), "kick loop");
        assert_eq!(clean_name(&"x".repeat(80)).len(), NAME_BYTES - 1);
    }

    #[test]
    fn edits_reorder_and_delete() {
        let mut bank = Bank {
            name: String::new(),
            samples: vec![sample(10, 1), sample(20, 2)],
        };
        apply(&mut bank, Edit::Move(0, 1));
        assert_eq!(bank.samples[0].beats, 2);
        apply(&mut bank, Edit::Delete(0));
        assert_eq!(bank.samples.len(), 1);
        assert_eq!(bank.samples[0].beats, 1);
    }
}

//! BANK: the sample list, the selected sample's waveform and settings, and bank files.

use std::sync::PoisonError;
use std::sync::atomic::Ordering;

use digicore_bank::{Bank, CAPACITY_BYTES, MAX_SAMPLES, NAME_BYTES, SAMPLE_RATE, Sample};
use digicore_machine::UiSnapshot;
use nih_plug_egui::egui::{
    self, Align2, PopupCloseBehavior, Rect, Sense, Stroke, Ui, UiBuilder, Vec2, pos2, vec2,
};

use super::at;
use super::play::stat;
use crate::shared::Command;
use crate::ui::Gui;
use crate::ui::theme::{
    ACCENT, CARD, ELEVATED, HAIRLINE, HOVER, INK, INK_MUTED, INK_SEC, VOID, font_mono, font_ui,
    with_alpha,
};
use crate::ui::widgets::waveform::{self, Peaks, WaveView};
use crate::ui::widgets::{ButtonKind, bar, button, paragraph, spinner, text, text_field, triangle};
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
    bpm: String,
    beats: String,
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
    sample.pcm = sample.pcm[a..b].to_vec();
    sample.peak = sample
        .pcm
        .iter()
        .map(|&v| (i16::from(v) - 128).unsigned_abs())
        .max()
        .unwrap_or(0)
        .min(128) as u8;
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

pub fn show(ui: &mut Ui, gui: &mut Gui, snap: &UiSnapshot) {
    let o = ui.max_rect().min.to_vec2();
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
        top_bar(ui, gui, &bank, busy, o);
        list(ui, gui, &bank, snap, o, &mut edits);
        if let Some(sample) = bank.samples.get(sel) {
            detail(ui, gui, sample, snap, o, &mut edits);
        } else {
            empty(ui, o);
        }
    }
    status(ui, gui, busy, o);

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
        gui.bank.peaks = Peaks::from_pcm(&s.pcm);
        gui.bank.name.clone_from(&s.name);
        gui.bank.bpm = s.source_bpm.to_string();
        gui.bank.beats = s.beats.to_string();
    } else {
        gui.bank.peaks = Peaks::default();
        gui.bank.name.clear();
    }
    if !same_sample || gui.bank.crop.1 <= gui.bank.crop.0 {
        gui.bank.delete_armed = None;
    }
    gui.bank.crop = (0.0, 1.0);
}

fn top_bar(ui: &mut Ui, gui: &mut Gui, bank: &Bank, busy: bool, o: Vec2) {
    let y = 28.0 + o.y;
    let mut name: String = if bank.name.is_empty() {
        "UNTITLED".into()
    } else {
        bank.name.to_uppercase()
    };
    if name.chars().count() > 16 {
        name = name.chars().take(15).collect::<String>() + ".";
    }
    let mut x = stat(ui, 40.0 + o.x, y, "BANK", &name) + 30.0;
    x = stat(
        ui,
        x,
        y,
        "SAMPLES",
        &format!("{} / {MAX_SAMPLES}", bank.samples.len()),
    ) + 30.0;
    let used = bank.audio_bytes();
    x = stat(
        ui,
        x,
        y,
        "USED",
        &format!(
            "{} / {:.1} MB",
            trim_mb(used),
            CAPACITY_BYTES as f64 / 1_048_576.0
        ),
    ) + 30.0;
    let frac = used as f32 / CAPACITY_BYTES as f32;
    bar(
        ui.painter(),
        Rect::from_min_size(pos2(x, y - 1.0), vec2(140.0, 2.0)),
        frac,
        if frac > 0.95 { ACCENT } else { INK },
    );

    let file = at(o, 1080.0, 12.0, 80.0, 32.0);
    let import = at(o, 960.0, 12.0, 104.0, 32.0);
    if busy {
        spinner(
            ui.painter(),
            pos2(import.left() - 22.0, y),
            7.0,
            ui.input(|i| i.time),
        );
    }
    if button(ui, import, "import", "IMPORT", ButtonKind::Primary, false)
        .on_hover_text("Add audio files (WAV, AIFF, FLAC, MP3, OGG)")
        .clicked()
    {
        gui.worker().send(Job::Import);
    }
    let resp = button(ui, file, "file", "FILE", ButtonKind::Secondary, false);
    let popup = ui.id().with("file-menu");
    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup));
    }
    egui::popup_below_widget(ui, popup, &resp, PopupCloseBehavior::CloseOnClick, |ui| {
        ui.set_min_width(240.0);
        for (label, job) in [
            ("OPEN BANK...", Job::Open),
            ("SAVE BANK AS...", Job::Save),
            ("EXPORT HARDWARE .BIN...", Job::Export),
            ("FACTORY BANK", Job::Factory),
        ] {
            let (rect, _) = ui.allocate_exact_size(vec2(240.0, 34.0), Sense::hover());
            let r = ui
                .interact(rect, ui.id().with(label), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if r.hovered() {
                ui.painter().rect_filled(rect, 2.0, HOVER);
            }
            text(
                ui.painter(),
                pos2(rect.left() + 12.0, rect.center().y),
                Align2::LEFT_CENTER,
                label,
                font_mono(12.0),
                if r.hovered() { INK } else { INK_SEC },
                2.0,
            );
            if r.clicked() {
                gui.worker().send(job);
            }
        }
    });
}

fn trim_mb(n: usize) -> String {
    format!("{:.1}", n as f64 / 1_048_576.0)
}

fn list(
    ui: &mut Ui,
    gui: &mut Gui,
    bank: &Bank,
    snap: &UiSnapshot,
    o: Vec2,
    edits: &mut Vec<Edit>,
) {
    const W: f32 = 520.0;
    // Column lefts: #, name, bpm, beats, len, size, reorder.
    const COLS: [f32; 7] = [0.0, 44.0, 252.0, 306.0, 362.0, 424.0, 488.0];
    let p = ui.painter().clone();
    for (label, x) in [
        ("#", COLS[0]),
        ("NAME", COLS[1]),
        ("BPM", COLS[2]),
        ("BEATS", COLS[3]),
        ("LEN", COLS[4]),
        ("SIZE", COLS[5]),
    ] {
        text(
            &p,
            pos2(40.0 + x, 84.0) + o,
            Align2::LEFT_TOP,
            label,
            font_mono(12.0),
            INK_SEC,
            3.0,
        );
    }
    p.line_segment(
        [pos2(40.0, 108.0) + o, pos2(40.0 + W, 108.0) + o],
        Stroke::new(1.0_f32, HAIRLINE),
    );

    let area = at(o, 40.0, 109.0, W, ROW * 12.0);
    let count = bank.samples.len();
    let mut select = None;
    let mut preview = None;
    ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
        egui::ScrollArea::vertical()
            .id_salt("bank-list")
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                for (i, s) in bank.samples.iter().enumerate() {
                    let (rect, resp) = ui.allocate_exact_size(vec2(W, ROW), Sense::click());
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    let on = i == gui.bank.selected;
                    let p = ui.painter();
                    if on {
                        p.rect_filled(rect, 0.0, ELEVATED);
                    } else if resp.hovered() {
                        p.rect_filled(rect, 0.0, CARD);
                    }
                    p.line_segment(
                        [rect.left_bottom(), rect.right_bottom()],
                        Stroke::new(1.0_f32, HOVER),
                    );
                    let y = rect.center().y;
                    let ink = if on { INK } else { INK_SEC };
                    text(
                        p,
                        pos2(rect.left() + COLS[0], y),
                        Align2::LEFT_CENTER,
                        &format!("{:02}", i + 1),
                        font_mono(15.0),
                        if on { ACCENT } else { INK_MUTED },
                        1.0,
                    );
                    if usize::from(snap.sample) == i && snap.sample_count > 0 {
                        p.circle_filled(pos2(rect.left() + 34.0, y), 2.5, INK);
                    }
                    let name_rect = Rect::from_min_max(
                        pos2(rect.left() + COLS[1], rect.top()),
                        pos2(rect.left() + COLS[2] - 10.0, rect.bottom()),
                    );
                    text(
                        &ui.painter_at(name_rect),
                        pos2(name_rect.left(), y),
                        Align2::LEFT_CENTER,
                        &s.name,
                        font_mono(15.0),
                        ink,
                        1.0,
                    );
                    for (txt, x) in [
                        (s.source_bpm.to_string(), COLS[2]),
                        (s.beats.to_string(), COLS[3]),
                        (format!("{:.1}s", seconds(s.pcm.len())), COLS[4]),
                        (human_bytes(s.pcm.len()), COLS[5]),
                    ] {
                        text(
                            p,
                            pos2(rect.left() + x, y),
                            Align2::LEFT_CENTER,
                            &txt,
                            font_mono(if x == COLS[5] { 12.0 } else { 15.0 }),
                            ink,
                            1.0,
                        );
                    }
                    // Reorder arrows on the hovered or selected row.
                    if on || resp.hovered() {
                        for (k, dir) in [(0usize, -1.0f32), (1, 1.0)] {
                            let r = Rect::from_center_size(
                                pos2(rect.left() + COLS[6] + 8.0 + k as f32 * 18.0, y),
                                vec2(16.0, 24.0),
                            );
                            let enabled = if dir < 0.0 { i > 0 } else { i + 1 < count };
                            let a = ui
                                .interact(r, ui.id().with(("move", i, k)), Sense::click())
                                .on_hover_text(if dir < 0.0 { "Move up" } else { "Move down" });
                            let c = if !enabled {
                                INK_MUTED
                            } else if a.hovered() {
                                ACCENT
                            } else {
                                INK_SEC
                            };
                            triangle(ui.painter(), r.center(), 8.0, dir, c);
                            if a.clicked() && enabled {
                                let to = if dir < 0.0 { i - 1 } else { i + 1 };
                                edits.push(Edit::Move(i, to));
                            }
                        }
                    }
                    if resp.clicked() {
                        select = Some(i);
                    }
                    if resp.double_clicked() {
                        preview = Some(i);
                    }
                }
            });
    });
    if let Some(i) = select {
        gui.bank.selected = i;
    }
    if let Some(i) = preview {
        let _ = gui.ctx.shared.send(Command::Preview(u16::try_from(i).ok()));
    }

    let foot_y = 109.0 + ROW * 12.0 + 16.0;
    paragraph(
        ui.painter(),
        pos2(40.0, foot_y) + o,
        W,
        "Reorder with the arrows; double-click a row to preview. A1 SAMPLE picks by position in this list.",
        font_mono(12.0),
        INK_MUTED,
    );
}

fn empty(ui: &Ui, o: Vec2) {
    let p = ui.painter();
    text(
        p,
        pos2(610.0, 84.0) + o,
        Align2::LEFT_TOP,
        "--",
        font_mono(64.0),
        INK_MUTED,
        0.0,
    );
    paragraph(
        p,
        pos2(610.0, 180.0) + o,
        550.0,
        "The bank is empty. IMPORT adds audio files; FILE opens a saved bank or restores the factory bank.",
        font_mono(12.0),
        INK_SEC,
    );
}

fn detail(
    ui: &mut Ui,
    gui: &mut Gui,
    sample: &Sample,
    snap: &UiSnapshot,
    o: Vec2,
    edits: &mut Vec<Edit>,
) {
    let sel = gui.bank.selected;
    let x0 = 610.0;
    let w = 550.0;

    // Number and the name, editable in place.
    let num = format!("{:02}", sel + 1);
    let r = text(
        ui.painter(),
        pos2(x0, 84.0) + o,
        Align2::LEFT_TOP,
        &num,
        font_mono(64.0),
        INK,
        0.0,
    );
    let name_rect = Rect::from_min_max(
        pos2(r.right() + 18.0, r.bottom() - 52.0),
        pos2(x0 + w, r.bottom() - 6.0),
    );
    let resp = text_field(
        ui,
        name_rect,
        ("sample-name", sel),
        &mut gui.bank.name,
        font_ui(32.0),
        false,
        NAME_BYTES - 1,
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

    // Waveform with slice numbers and crop handles.
    let wave = at(o, x0, 166.0, w, 170.0);
    let numbers = at(o, x0, 346.0, w, 16.0);
    let playing = (usize::from(snap.sample) == sel && snap.sample_count > 0 && !snap.muted)
        .then_some(u32::from(snap.select_beat));
    waveform::waveform(
        ui,
        wave,
        numbers,
        &gui.bank.peaks,
        WaveView {
            slices: sample.slices(),
            playing,
        },
        &mut gui.bank.crop,
    );

    // Source BPM, beats, slices.
    let fw = (w - 48.0) / 3.0;
    let label_y = 380.0;
    let field_y = 400.0;
    for (k, label) in ["SOURCE BPM", "BEATS", "SLICES"].iter().enumerate() {
        text(
            ui.painter(),
            pos2(x0 + k as f32 * (fw + 24.0), label_y) + o,
            Align2::LEFT_TOP,
            label,
            font_mono(12.0),
            INK_SEC,
            3.0,
        );
    }
    let r_bpm = at(o, x0, field_y, fw, 40.0);
    let resp = text_field(
        ui,
        r_bpm,
        ("bpm", sel),
        &mut gui.bank.bpm,
        font_mono(18.0),
        true,
        3,
    );
    if resp.lost_focus() {
        match gui.bank.bpm.trim().parse::<u16>() {
            Ok(v) if (20..=999).contains(&v) && v != sample.source_bpm => {
                edits.push(Edit::Bpm(sel, v));
            }
            _ => gui.bank.bpm = sample.source_bpm.to_string(),
        }
    }
    let r_beats = at(o, x0 + fw + 24.0, field_y, fw, 40.0);
    let resp = text_field(
        ui,
        r_beats,
        ("beats", sel),
        &mut gui.bank.beats,
        font_mono(18.0),
        true,
        3,
    );
    if resp.lost_focus() {
        match gui.bank.beats.trim().parse::<u16>() {
            Ok(v) if (1..=256).contains(&v) && v != sample.beats => {
                edits.push(Edit::Beats(sel, v));
            }
            _ => gui.bank.beats = sample.beats.to_string(),
        }
    }
    let r_slices = at(o, x0 + 2.0 * (fw + 24.0), field_y, fw, 40.0);
    let p = ui.painter();
    p.rect_filled(r_slices, 3.0, VOID);
    p.rect_stroke(
        r_slices,
        3.0,
        Stroke::new(1.0_f32, HAIRLINE),
        egui::StrokeKind::Inside,
    );
    text(
        p,
        pos2(r_slices.left() + 12.0, r_slices.center().y),
        Align2::LEFT_CENTER,
        &sample.slices().to_string(),
        font_mono(18.0),
        INK_SEC,
        0.0,
    );

    paragraph(
        p,
        pos2(x0, 458.0) + o,
        w,
        "Imported audio becomes 24 kHz, 8-bit mono, peak -1 dBFS, like the hardware loader. BPM and beats are read from the file name (bpm172_beats8) or guessed from the length.",
        font_mono(12.0),
        INK_SEC,
    );

    // Preview, replace, delete.
    let by = 536.0;
    let previewing = snap.previewing;
    if button(
        ui,
        at(o, x0, by, w - 328.0, 40.0),
        "preview",
        if previewing {
            "STOP PREVIEW"
        } else {
            "PREVIEW"
        },
        ButtonKind::Primary,
        previewing,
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
    if button(
        ui,
        at(o, x0 + w - 314.0, by, 150.0, 40.0),
        "replace",
        "REPLACE",
        ButtonKind::Secondary,
        false,
    )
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
    if button(
        ui,
        at(o, x0 + w - 150.0, by, 150.0, 40.0),
        "delete",
        if armed { "CONFIRM" } else { "DELETE" },
        ButtonKind::Secondary,
        armed,
    )
    .clicked()
    {
        if armed {
            gui.bank.delete_armed = None;
            edits.push(Edit::Delete(sel));
        } else {
            gui.bank.delete_armed = Some(now);
        }
    }

    // Crop.
    let cy = 600.0;
    let (c0, c1) = gui.bank.crop;
    let cropped = c0 > 0.0 || c1 < 1.0;
    let len = seconds(sample.pcm.len());
    if cropped {
        text(
            ui.painter(),
            pos2(x0, cy + 16.0) + o,
            Align2::LEFT_CENTER,
            &format!(
                "CROP {:.2}s - {:.2}s ({:.2}s)",
                c0 * len,
                c1 * len,
                (c1 - c0) * len
            ),
            font_mono(12.0),
            ACCENT,
            2.0,
        );
        if button(
            ui,
            at(o, x0 + w - 314.0, cy, 150.0, 32.0),
            "crop-apply",
            "APPLY CROP",
            ButtonKind::Primary,
            false,
        )
        .on_hover_text("Cut the sample to the marked range; the beat count shrinks with it")
        .clicked()
        {
            edits.push(Edit::Crop(sel, (c0, c1)));
        }
        if button(
            ui,
            at(o, x0 + w - 150.0, cy, 150.0, 32.0),
            "crop-reset",
            "RESET",
            ButtonKind::Secondary,
            false,
        )
        .clicked()
        {
            gui.bank.crop = (0.0, 1.0);
        }
    } else {
        text(
            ui.painter(),
            pos2(x0, cy + 16.0) + o,
            Align2::LEFT_CENTER,
            "Drag the edges of the waveform to crop.",
            font_mono(12.0),
            INK_MUTED,
            0.0,
        );
    }
}

fn status(ui: &mut Ui, gui: &mut Gui, busy: bool, o: Vec2) {
    let error = gui
        .ctx
        .shared
        .last_error
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let area = at(o, 610.0, 652.0, 550.0, 84.0);
    if let Some(msg) = error {
        let p = ui.painter();
        p.rect_filled(area, 3.0, with_alpha(ACCENT, 18));
        p.rect_stroke(
            area,
            3.0,
            Stroke::new(1.0_f32, with_alpha(ACCENT, 120)),
            egui::StrokeKind::Inside,
        );
        let clip = ui.painter_at(area.shrink(1.0));
        paragraph(
            &clip,
            area.min + vec2(14.0, 10.0),
            area.width() - 130.0,
            &msg,
            font_mono(12.0),
            INK,
        );
        if button(
            ui,
            Rect::from_min_size(area.right_top() + vec2(-104.0, 10.0), vec2(90.0, 28.0)),
            "dismiss",
            "DISMISS",
            ButtonKind::Secondary,
            false,
        )
        .clicked()
        {
            gui.ctx.shared.set_error(None);
        }
    } else if busy {
        let p = ui.painter();
        spinner(p, area.min + vec2(10.0, 16.0), 7.0, ui.input(|i| i.time));
        text(
            p,
            area.min + vec2(28.0, 16.0),
            Align2::LEFT_CENTER,
            "WORKING...",
            font_mono(12.0),
            INK_SEC,
            3.0,
        );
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

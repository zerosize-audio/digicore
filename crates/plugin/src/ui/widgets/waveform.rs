//! Sample waveform as a row of bars, with slice marks and crop handles.

use nih_plug_egui::egui::{self, Align2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

use super::text;
use crate::ui::theme::{ACCENT, HAIRLINE, INK, INK_MUTED, TELEMETRY, VOID, font_mono, with_alpha};

/// Min/max of a sample's audio in fixed columns, computed once per bank edit.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Peaks {
    /// `(min, max)` per column, -1..=1.
    pub cols: Vec<(f32, f32)>,
}

impl Peaks {
    /// Columns kept per sample.
    pub const COLUMNS: usize = 1024;

    /// Peaks of 8-bit unsigned PCM (128 = silence).
    #[must_use]
    pub fn from_pcm(pcm: &[u8]) -> Self {
        if pcm.is_empty() {
            return Self::default();
        }
        let n = Self::COLUMNS.min(pcm.len());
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
        Self { cols }
    }

    /// Largest magnitude between fractions `t0` and `t1` of the sample.
    #[must_use]
    pub fn amplitude(&self, t0: f32, t1: f32) -> f32 {
        let n = self.cols.len();
        if n == 0 {
            return 0.0;
        }
        let a = ((t0 * n as f32) as usize).min(n - 1);
        let b = ((t1 * n as f32).ceil() as usize).clamp(a + 1, n);
        self.cols[a..b]
            .iter()
            .fold(0.0_f32, |m, &(lo, hi)| m.max(-lo).max(hi))
    }
}

/// What the waveform shows besides the audio.
#[derive(Debug, Clone, Copy)]
pub struct WaveView {
    /// Eighth-note slices of the sample.
    pub slices: u32,
    /// The slice playing now, if this sample is the one playing.
    pub playing: Option<u32>,
}

/// Draws the waveform well into `rect` and the slice numbers below it (`numbers` rect). `crop`
/// holds the kept range as fractions; dragging the handles edits it. Returns true when it changed.
pub fn waveform(
    ui: &mut Ui,
    rect: Rect,
    numbers: Rect,
    peaks: &Peaks,
    view: WaveView,
    crop: &mut (f32, f32),
) -> bool {
    let p = ui.painter().clone();
    p.rect_filled(rect, 4.0, TELEMETRY);
    p.rect_stroke(
        rect,
        4.0,
        Stroke::new(1.0_f32, HAIRLINE),
        StrokeKind::Inside,
    );

    let inner = rect.shrink2(vec2(14.0, 16.0));
    let slices = view.slices.max(1);
    let bar_w = 3.5_f32;
    let gap = 2.0_f32;
    let count = ((inner.width() + gap) / (bar_w + gap)).floor().max(1.0) as usize;
    let step = (inner.width() + gap) / count as f32;
    for i in 0..count {
        let t0 = i as f32 / count as f32;
        let t1 = (i + 1) as f32 / count as f32;
        let amp = peaks.amplitude(t0, t1);
        let h = (amp * inner.height()).max(2.0);
        let x = inner.left() + i as f32 * step;
        let slice = (t0 * slices as f32) as u32;
        let slice_start = i == 0 || ((i - 1) as f32 / count as f32 * slices as f32) as u32 != slice;
        let color = if view.playing == Some(slice) {
            ACCENT
        } else {
            INK
        };
        let alpha = if slice_start { 255 } else { 140 };
        let bar = Rect::from_center_size(pos2(x + bar_w / 2.0, inner.center().y), vec2(bar_w, h));
        p.rect_filled(bar, 0.0, with_alpha(color, alpha));
    }

    // Slice numbers, thinned out so they never overlap.
    let every = (slices as f32 * 26.0 / numbers.width()).ceil().max(1.0) as u32;
    for s in (0..slices).step_by(every as usize) {
        let x = inner.left() + (s as f32 + 0.5) / slices as f32 * inner.width();
        text(
            &p,
            pos2(x, numbers.center().y),
            Align2::CENTER_CENTER,
            &(s + 1).to_string(),
            font_mono(11.0),
            if view.playing == Some(s) {
                ACCENT
            } else {
                INK_MUTED
            },
            0.0,
        );
    }

    // Crop: dim what is cut, handles at both ends.
    let x_of = |t: f32| inner.left() + t * inner.width();
    let dim = with_alpha(VOID, 200);
    if crop.0 > 0.0 {
        p.rect_filled(
            Rect::from_min_max(rect.min, pos2(x_of(crop.0), rect.bottom())),
            0.0,
            dim,
        );
    }
    if crop.1 < 1.0 {
        p.rect_filled(
            Rect::from_min_max(pos2(x_of(crop.1), rect.top()), rect.max),
            0.0,
            dim,
        );
    }
    let mut changed = false;
    for (k, t) in [crop.0, crop.1].into_iter().enumerate() {
        let x = x_of(t);
        let hit = Rect::from_center_size(pos2(x, rect.center().y), Vec2::new(14.0, rect.height()));
        let resp = ui
            .interact(hit, ui.id().with(("crop", k)), Sense::drag())
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
            .on_hover_text("Drag to crop");
        let hot = resp.hovered() || resp.dragged();
        let c = if hot || (k == 0 && t > 0.0) || (k == 1 && t < 1.0) {
            ACCENT
        } else {
            INK_MUTED
        };
        p.line_segment(
            [pos2(x, rect.top() + 1.0), pos2(x, rect.bottom() - 1.0)],
            Stroke::new(if hot { 2.0_f32 } else { 1.0 }, c),
        );
        let tab = if k == 0 {
            Rect::from_min_size(pos2(x, rect.top()), vec2(8.0, 14.0))
        } else {
            Rect::from_min_size(pos2(x - 8.0, rect.top()), vec2(8.0, 14.0))
        };
        p.rect_filled(tab, 0.0, c);
        if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let t = ((pos.x - inner.left()) / inner.width()).clamp(0.0, 1.0);
            let min_gap = 0.01;
            if k == 0 {
                crop.0 = t.min(crop.1 - min_gap).max(0.0);
            } else {
                crop.1 = t.max(crop.0 + min_gap).min(1.0);
            }
            changed = true;
        }
    }
    changed
}

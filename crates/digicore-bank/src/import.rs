//! Audio import: decoding, the hardware loader's conversion to 24 kHz 8-bit, and the loop
//! tempo guesses.

use std::io::Cursor;
use std::path::Path;

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::{BankError, MAX_NAME_LEN, SAMPLE_RATE, Sample, resample};

const LOOP_BEAT_COUNTS: [u16; 8] = [4, 8, 16, 32, 48, 64, 72, 96];
const BPM_MIN: f64 = 100.0;
const BPM_MAX: f64 = 200.0;
/// −1 dBFS, `10^(−1/20)`.
const TARGET_PEAK: f64 = 0.891_250_938_133_745_6;

/// JavaScript's `Math.round` (halves round towards +∞).
fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// Makes a name storable: printable ASCII only (anything else becomes `_`, one per character),
/// at most [`MAX_NAME_LEN`] bytes, surrounding whitespace trimmed.
#[must_use]
pub fn sanitize_name(name: &str) -> String {
    name.trim()
        .chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '_' })
        .take(MAX_NAME_LEN)
        .collect()
}

// Exact comparisons on purpose: this mirrors the hardware loader's tie-breaking.
#[allow(clippy::float_cmp)]
pub(crate) fn estimate_loop(frames: usize) -> (u16, u16) {
    let seconds = frames as f64 / f64::from(SAMPLE_RATE);
    // (range error, rounding error, beats, bpm)
    let mut best: Option<(f64, f64, u16, f64)> = None;
    for beats in LOOP_BEAT_COUNTS {
        let exact = f64::from(beats) * 60.0 / seconds;
        let clamped = exact.clamp(BPM_MIN, BPM_MAX);
        let rounded = js_round(clamped);
        let cand = (
            (exact - clamped).abs(),
            (clamped - rounded).abs(),
            beats,
            rounded,
        );
        let better = match best {
            None => true,
            Some(b) => {
                cand.0 < b.0
                    || (cand.0 == b.0 && cand.1 < b.1)
                    || (cand.0 == b.0 && cand.1 == b.1 && cand.2 > b.2)
            }
        };
        if better {
            best = Some(cand);
        }
    }
    best.map_or((120, 8), |b| (b.3 as u16, b.2))
}

/// Finds `keyword` (ASCII, case-insensitive) followed by an optional `_`/`-` and digits, like
/// the regex `keyword[_-]?(\d+(\.\d+)?)` (the fraction only if `fraction`). Returns the number.
fn find_number(name: &str, keyword: &str, fraction: bool) -> Option<f64> {
    let s = name.as_bytes();
    let kw = keyword.as_bytes();
    let digits_from = |mut j: usize| {
        let start = j;
        while j < s.len() && s[j].is_ascii_digit() {
            j += 1;
        }
        (j > start).then_some((start, j))
    };
    for i in 0..s.len().saturating_sub(kw.len() - 1) {
        if !s[i..i + kw.len()].eq_ignore_ascii_case(kw) {
            continue;
        }
        let j = i + kw.len();
        let found = if j < s.len() && (s[j] == b'_' || s[j] == b'-') {
            digits_from(j + 1).or_else(|| digits_from(j))
        } else {
            digits_from(j)
        };
        let Some((start, mut end)) = found else {
            continue;
        };
        if fraction
            && end + 1 < s.len()
            && s[end] == b'.'
            && let Some((_, frac_end)) = digits_from(end + 1)
        {
            end = frac_end;
        }
        // Only ASCII digits and '.' were taken, so this is valid UTF-8 and parses.
        return std::str::from_utf8(&s[start..end]).ok()?.parse().ok();
    }
    None
}

pub(crate) fn name_hints(name: &str) -> (Option<u16>, Option<u16>) {
    let hint = |v: Option<f64>| {
        let r = js_round(v?);
        (r > 0.0).then(|| r.min(f64::from(u16::MAX)) as u16)
    };
    (
        hint(find_number(name, "bpm", true)),
        hint(find_number(name, "beats", false)),
    )
}

/// The conversion of the hardware loader: mono mix, 24 kHz, −1 dBFS peak, 8-bit. Hints come
/// from `hint_source` (the full file name for files), the stored name from `name`.
pub(crate) fn import_frames_hinted(
    name: &str,
    hint_source: &str,
    interleaved: &[f32],
    channels: usize,
    rate: u32,
) -> Sample {
    let channels = channels.max(1);
    let rate = rate.max(1);
    let frames = interleaved.len() / channels;

    let inv = channels as f32;
    let mono: Vec<f32> = interleaved
        .chunks_exact(channels)
        .map(|f| f.iter().fold(0.0f32, |m, &v| m + v / inv))
        .collect();

    let out_len = ((frames as f64 / f64::from(rate)) * f64::from(SAMPLE_RATE))
        .floor()
        .max(1.0) as usize;
    let data = resample::resample(&mono, rate, SAMPLE_RATE, out_len);

    let peak_float = data
        .iter()
        .map(|v| f64::from(v.abs()))
        .filter(|v| v.is_finite())
        .fold(0.0f64, f64::max);
    let gain = if peak_float > 0.0 {
        TARGET_PEAK / peak_float
    } else {
        1.0
    };

    let mut peak = 0u8;
    let pcm: Vec<u8> = data
        .iter()
        .map(|&v| {
            let v = if v.is_finite() { f64::from(v) } else { 0.0 };
            let q = js_round(v * gain * 127.0).clamp(-128.0, 127.0) as i16;
            peak = peak.max(q.unsigned_abs() as u8);
            (q + 128) as u8
        })
        .collect();

    let (bpm_hint, beats_hint) = name_hints(hint_source);
    let (bpm, beats) = estimate_loop(pcm.len());
    Sample {
        name: sanitize_name(name),
        source_bpm: bpm_hint.unwrap_or(bpm),
        beats: beats_hint.unwrap_or(beats),
        peak,
        pcm,
    }
}

/// Decodes a whole audio stream to interleaved f32: `(samples, channels, rate)`.
fn decode(
    source: Box<dyn symphonia::core::io::MediaSource>,
    extension: Option<&str>,
) -> Result<(Vec<f32>, usize, u32), BankError> {
    let err = |e: SymError| BankError::Decode(e.to_string());
    let mss = MediaSourceStream::new(
        source,
        symphonia::core::io::MediaSourceStreamOptions::default(),
    );
    let mut hint = Hint::new();
    if let Some(ext) = extension {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(err)?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| BankError::Decode("no audio track".into()))?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| BankError::Decode("no audio codec parameters".into()))?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(err)?;

    let mut samples: Vec<f32> = Vec::new();
    let mut chunk: Vec<f32> = Vec::new();
    let mut spec: Option<(usize, u32)> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) | Err(SymError::ResetRequired) => break,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(err(e)),
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buf) => {
                let channels = buf.spec().channels().count().max(1);
                let rate = buf.spec().rate();
                match spec {
                    None => spec = Some((channels, rate)),
                    Some(s) if s != (channels, rate) => {
                        return Err(BankError::Decode(
                            "the stream changes channel count or rate".into(),
                        ));
                    }
                    Some(_) => {}
                }
                chunk.clear();
                chunk.resize(buf.samples_interleaved(), 0.0);
                buf.copy_to_slice_interleaved(&mut chunk[..]);
                samples.extend_from_slice(&chunk);
            }
            Err(SymError::DecodeError(_) | SymError::IoError(_)) => {}
            Err(e) => return Err(err(e)),
        }
    }
    let (channels, rate) = spec.ok_or_else(|| BankError::Decode("no audio decoded".into()))?;
    if samples.is_empty() {
        return Err(BankError::Decode("no audio decoded".into()));
    }
    Ok((samples, channels, rate))
}

pub(crate) fn import_file(path: &Path) -> Result<Sample, BankError> {
    let file = std::fs::File::open(path)?;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = path
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path.extension().map(|e| e.to_string_lossy().into_owned());
    let (samples, channels, rate) = decode(Box::new(file), ext.as_deref())?;
    Ok(import_frames_hinted(
        &stem, &file_name, &samples, channels, rate,
    ))
}

/// Like [`import_file`](crate::import_file) for a file already in memory (a drag-and-drop
/// payload, say). `file_name` gives the sample name (its stem), the format hint (its extension)
/// and the tempo hints.
///
/// # Errors
/// Undecodable data.
pub fn import_bytes(file_name: &str, bytes: Vec<u8>) -> Result<Sample, BankError> {
    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path.extension().map(|e| e.to_string_lossy().into_owned());
    let (samples, channels, rate) = decode(Box::new(Cursor::new(bytes)), ext.as_deref())?;
    Ok(import_frames_hinted(
        &stem, file_name, &samples, channels, rate,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_follow_the_loader_regexes() {
        assert_eq!(
            name_hints("break_bpm172_beats16.wav"),
            (Some(172), Some(16))
        );
        assert_eq!(name_hints("BPM-92.5 Beats_8"), (Some(93), Some(8)));
        assert_eq!(name_hints("bpm92.4"), (Some(92), None));
        assert_eq!(name_hints("bpm_x bpm140"), (Some(140), None));
        assert_eq!(name_hints("bpm-_120"), (None, None));
        assert_eq!(name_hints("bpm0 beats0"), (None, None));
        assert_eq!(name_hints("bpm120."), (Some(120), None));
        assert_eq!(name_hints("beats4.5"), (None, Some(4)));
        assert_eq!(name_hints("loop 174bpm"), (None, None));
        assert_eq!(name_hints("bpm99999"), (Some(u16::MAX), None));
        assert_eq!(name_hints(""), (None, None));
        assert_eq!(name_hints("bp"), (None, None));
    }

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_name("  kick é\t1 "), "kick __1");
        assert_eq!(sanitize_name(&"a".repeat(60)).len(), MAX_NAME_LEN);
    }
}

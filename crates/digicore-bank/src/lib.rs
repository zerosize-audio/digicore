//! Sample banks: the hardware-compatible bank blob, the `.dcbank` container, audio import and
//! the procedurally generated factory bank. None of this runs on the audio thread.
//!
//! The blob layout and the import conversion follow the hardware's own bank loader, so a bank
//! written here can be flashed to a device and a bank read back from a device loads here.

// Signal-processing code: counts become floats all the time and short maths names read best.
#![allow(clippy::cast_precision_loss, clippy::many_single_char_names)]

use std::path::Path;

mod blob;
mod dmath;
mod factory;
mod import;
mod resample;

pub use blob::crc32;
pub use import::{import_bytes, sanitize_name};

/// `"PIKO"` little-endian.
pub const BANK_MAGIC: u32 = 0x4f4b_4950;
pub const BANK_VERSION: u32 = 2;
pub const HEADER_SIZE: usize = 12_288;
pub const SAMPLE_RATE: u32 = 24_000;
pub const MAX_SAMPLES: usize = 128;
pub const RECORD_SIZE: usize = 64;
pub const NAME_BYTES: usize = 48;
/// Audio capacity of a 16 MiB part: 16 MiB − 512 KiB firmware reserve − the 12 KiB header.
pub const CAPACITY_BYTES: usize = 16 * 1024 * 1024 - 512 * 1024 - HEADER_SIZE;
/// `.dcbank` container magic.
pub const DCBANK_MAGIC: [u8; 4] = *b"DCBK";
pub const DCBANK_VERSION: u32 = 1;
/// Size of the `.dcbank` container header that precedes the hardware blob.
pub const DCBANK_HEADER_SIZE: usize = 16;
/// Longest sample name the firmware keeps (the record holds a NUL-terminated 48-byte field).
pub const MAX_NAME_LEN: usize = NAME_BYTES - 1;

#[derive(Debug, thiserror::Error)]
pub enum BankError {
    #[error("not a bank file: {0}")]
    Format(String),
    #[error("the bank is full: {0}")]
    Capacity(String),
    #[error("cannot decode audio: {0}")]
    Decode(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// One sample: 24 kHz, 8-bit unsigned mono (128 = silence).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    /// At most 47 bytes of printable ASCII once written.
    pub name: String,
    pub source_bpm: u16,
    /// Beats (quarter notes). The firmware plays `beats * 2` eighth-note slices.
    pub beats: u16,
    /// `max |q|` over the signed values, 0..=128.
    pub peak: u8,
    pub pcm: Vec<u8>,
}

impl Sample {
    /// Eighth-note slices the firmware plays.
    #[must_use]
    pub fn slices(&self) -> u32 {
        u32::from(self.beats) * 2
    }

    /// Length in frames (bytes) at [`SAMPLE_RATE`].
    #[must_use]
    pub fn frames(&self) -> usize {
        self.pcm.len()
    }

    /// Length in seconds.
    #[must_use]
    pub fn seconds(&self) -> f64 {
        self.pcm.len() as f64 / f64::from(SAMPLE_RATE)
    }

    /// Keeps frames `start..end` (clamped to the sample, like the hardware loader's crop) and
    /// recomputes the peak. Tempo and beat count are left alone.
    pub fn crop(&mut self, start: usize, end: usize) {
        let len = self.pcm.len();
        let start = start.min(len);
        let end = end.clamp(start, len);
        self.pcm.truncate(end);
        self.pcm.drain(..start);
        self.peak = pcm_peak(&self.pcm);
    }

    /// Renames the sample, keeping what the firmware can store: printable ASCII, at most
    /// [`MAX_NAME_LEN`] bytes (see [`sanitize_name`]).
    pub fn set_name(&mut self, name: &str) {
        self.name = sanitize_name(name);
    }
}

/// `max |q|` of unsigned 8-bit PCM (128 = silence).
#[must_use]
pub fn pcm_peak(pcm: &[u8]) -> u8 {
    pcm.iter()
        .map(|&b| (i16::from(b) - 128).unsigned_abs())
        .max()
        .unwrap_or(0) as u8
}

/// An ordered set of up to [`MAX_SAMPLES`] samples.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bank {
    pub name: String,
    pub samples: Vec<Sample>,
}

impl Bank {
    /// Audio bytes the samples occupy.
    #[must_use]
    pub fn audio_bytes(&self) -> usize {
        self.samples.iter().map(|s| s.pcm.len()).sum()
    }

    /// Audio bytes still free on a 16 MiB device.
    #[must_use]
    pub fn free_bytes(&self) -> usize {
        CAPACITY_BYTES.saturating_sub(self.audio_bytes())
    }

    /// Appends a sample if it fits (sample count and audio capacity).
    ///
    /// # Errors
    /// [`BankError::Capacity`] when the bank is full; the bank is unchanged.
    pub fn try_push(&mut self, sample: Sample) -> Result<(), BankError> {
        if self.samples.len() >= MAX_SAMPLES {
            return Err(BankError::Capacity(format!(
                "already {MAX_SAMPLES} samples"
            )));
        }
        if sample.pcm.len() > self.free_bytes() {
            return Err(BankError::Capacity(format!(
                "{} bytes needed, {} free",
                sample.pcm.len(),
                self.free_bytes()
            )));
        }
        self.samples.push(sample);
        Ok(())
    }

    /// The hardware bank blob (header + audio), byte-compatible with the hardware loader.
    ///
    /// # Errors
    /// Too many samples or too much audio.
    pub fn to_blob(&self) -> Result<Vec<u8>, BankError> {
        if self.samples.len() > MAX_SAMPLES {
            return Err(BankError::Capacity(format!(
                "{} samples, at most {MAX_SAMPLES}",
                self.samples.len()
            )));
        }
        let audio = self.audio_bytes();
        if audio > CAPACITY_BYTES {
            return Err(BankError::Capacity(format!(
                "{audio} bytes of audio, at most {CAPACITY_BYTES}"
            )));
        }
        let mut blob = vec![0xff_u8; HEADER_SIZE + audio];
        let put32 =
            |b: &mut [u8], at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put32(&mut blob, 0, BANK_MAGIC);
        put32(&mut blob, 4, BANK_VERSION);
        put32(&mut blob, 8, HEADER_SIZE as u32);
        put32(&mut blob, 12, SAMPLE_RATE);
        put32(&mut blob, 16, self.samples.len() as u32);
        put32(&mut blob, 20, audio as u32);
        put32(&mut blob, 24, CAPACITY_BYTES as u32);
        put32(&mut blob, 28, 0);
        let mut offset = 0usize;
        for (i, s) in self.samples.iter().enumerate() {
            let r = 32 + i * RECORD_SIZE;
            put32(&mut blob, r, offset as u32);
            put32(&mut blob, r + 4, s.pcm.len() as u32);
            blob[r + 8..r + 10].copy_from_slice(&s.source_bpm.max(1).to_le_bytes());
            blob[r + 10..r + 12].copy_from_slice(&s.beats.max(1).to_le_bytes());
            blob[r + 12] = s.peak;
            blob[r + 13] = 0;
            let name = &mut blob[r + 14..r + 14 + NAME_BYTES];
            name.fill(0);
            let bytes = s.name.as_bytes();
            let n = bytes.len().min(NAME_BYTES - 1);
            name[..n].copy_from_slice(&bytes[..n]);
            blob[HEADER_SIZE + offset..HEADER_SIZE + offset + s.pcm.len()].copy_from_slice(&s.pcm);
            offset += s.pcm.len();
        }
        Ok(blob)
    }

    /// Parses a hardware bank blob, accepting exactly what both the hardware loader's parser and
    /// the firmware's bank scan accept. The blob carries no bank name, so `name` is empty.
    ///
    /// Sample names are read up to the first NUL or 0xff byte (at most 47 bytes), with
    /// non-printable bytes replaced by `_` as the firmware does; an empty name becomes
    /// `"Sample N"` (1-based).
    ///
    /// # Errors
    /// A malformed blob, or one the firmware would refuse to play.
    pub fn from_blob(blob: &[u8]) -> Result<Self, BankError> {
        blob::parse_blob(blob)
    }

    /// `.dcbank`: `"DCBK"`, u32 version, u32 CRC-32 of the blob, u32 reserved, then the blob.
    ///
    /// # Errors
    /// As [`Bank::to_blob`].
    pub fn to_dcbank(&self) -> Result<Vec<u8>, BankError> {
        Ok(blob::wrap_dcbank(&self.to_blob()?))
    }

    /// Reads a `.dcbank` file's bytes, or a plain hardware blob.
    ///
    /// # Errors
    /// A malformed file or a CRC mismatch.
    pub fn from_dcbank(bytes: &[u8]) -> Result<Self, BankError> {
        blob::parse_dcbank(bytes)
    }

    /// Reads a `.dcbank` or a plain hardware blob from disk.
    ///
    /// # Errors
    /// Unreadable or malformed file.
    pub fn load(path: &Path) -> Result<Self, BankError> {
        Self::from_dcbank(&std::fs::read(path)?)
    }

    /// Writes the bank to disk as a `.dcbank`.
    ///
    /// # Errors
    /// As [`Bank::to_blob`], or a write error.
    pub fn save_dcbank(&self, path: &Path) -> Result<(), BankError> {
        std::fs::write(path, self.to_dcbank()?)?;
        Ok(())
    }
}

/// Decodes an audio file (WAV, AIFF, FLAC, MP3, OGG/Vorbis) and converts it as the hardware
/// loader does (see [`import_frames`]). The sample is named after the file stem; tempo and beat
/// hints come from the file name (see [`name_hints`]).
///
/// # Errors
/// Unreadable or undecodable file.
pub fn import_file(path: &Path) -> Result<Sample, BankError> {
    import::import_file(path)
}

/// Converts decoded audio: interleaved `channels`-channel f32 at `rate` Hz.
///
/// Mixes to mono, resamples to 24 kHz (windowed sinc), normalises the peak to −1 dBFS and
/// quantises to 8 bits. Tempo and beats come from [`name_hints`] on `name`, else
/// [`estimate_loop`]. The name is stored through [`sanitize_name`].
#[must_use]
pub fn import_frames(name: &str, interleaved: &[f32], channels: usize, rate: u32) -> Sample {
    import::import_frames_hinted(name, name, interleaved, channels, rate)
}

/// `(bpm, beats)` hints from a file name (`bpm172`, `BPM_92.5`, `beats-8`), case-insensitive.
/// A fractional tempo is rounded; zero counts as no hint.
#[must_use]
pub fn name_hints(name: &str) -> (Option<u16>, Option<u16>) {
    import::name_hints(name)
}

/// Loop length guess from the frame count at 24 kHz: `(bpm, beats)`.
///
/// Tries 4, 8, 16, 32, 48, 64, 72 and 96 beats and keeps the one whose tempo falls inside
/// 100–200 BPM, then the one closest to a whole BPM, then the most beats.
#[must_use]
pub fn estimate_loop(frames: usize) -> (u16, u16) {
    import::estimate_loop(frames)
}

/// The factory bank: original procedurally synthesised breaks, reproducible from `seed`.
///
/// The same seed gives a byte-identical bank on every platform.
#[must_use]
pub fn factory_bank(seed: u64) -> Bank {
    factory::factory_bank(seed)
}

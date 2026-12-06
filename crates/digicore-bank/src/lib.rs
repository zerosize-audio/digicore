//! Sample banks: the hardware-compatible bank blob, the `.dcbank` container, audio import and
//! the procedurally generated factory bank. None of this runs on the audio thread.
//!
//! PLACEHOLDER: format constants and types are final; import and the factory generator are
//! stand-ins to be replaced.

use std::path::Path;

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

    /// Parses a hardware bank blob.
    ///
    /// # Errors
    /// A malformed blob.
    pub fn from_blob(_blob: &[u8]) -> Result<Self, BankError> {
        Err(BankError::Format("not implemented yet".into()))
    }

    /// `.dcbank`: `"DCBK"`, u32 version, u32 CRC-32 of the blob, u32 reserved, then the blob.
    ///
    /// # Errors
    /// As [`Bank::to_blob`].
    pub fn to_dcbank(&self) -> Result<Vec<u8>, BankError> {
        Err(BankError::Format("not implemented yet".into()))
    }

    /// Reads a `.dcbank` file's bytes, or a plain hardware blob.
    ///
    /// # Errors
    /// A malformed file or a CRC mismatch.
    pub fn from_dcbank(_bytes: &[u8]) -> Result<Self, BankError> {
        Err(BankError::Format("not implemented yet".into()))
    }
}

/// Decodes an audio file (WAV, AIFF, FLAC, MP3, OGG) and converts it as the hardware loader does.
///
/// # Errors
/// Unreadable or undecodable file.
pub fn import_file(_path: &Path) -> Result<Sample, BankError> {
    Err(BankError::Decode("not implemented yet".into()))
}

/// Converts decoded audio: interleaved `channels`-channel f32 at `rate` Hz.
#[must_use]
pub fn import_frames(name: &str, interleaved: &[f32], channels: usize, rate: u32) -> Sample {
    let channels = channels.max(1);
    let frames = interleaved.len() / channels;
    let out_len = ((frames as f64 / f64::from(rate)) * f64::from(SAMPLE_RATE))
        .floor()
        .max(1.0) as usize;
    let mut pcm = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src = (i as f64 * f64::from(rate) / f64::from(SAMPLE_RATE)) as usize;
        let mut m = 0.0;
        for c in 0..channels {
            m += interleaved.get(src * channels + c).copied().unwrap_or(0.0);
        }
        let q = ((m / channels as f32) * 127.0).round().clamp(-128.0, 127.0) as i32;
        pcm.push((q + 128) as u8);
    }
    let (bpm, beats) = estimate_loop(pcm.len());
    Sample {
        name: name.to_string(),
        source_bpm: bpm,
        beats,
        peak: 127,
        pcm,
    }
}

/// `(bpm, beats)` hints from a file name (`bpm172`, `beats8`).
#[must_use]
pub fn name_hints(_name: &str) -> (Option<u16>, Option<u16>) {
    (None, None)
}

/// Loop length guess from the frame count at 24 kHz: `(bpm, beats)`.
#[must_use]
pub fn estimate_loop(_frames: usize) -> (u16, u16) {
    (120, 8)
}

/// The factory bank: original procedurally synthesised breaks, reproducible from `seed`.
#[must_use]
pub fn factory_bank(_seed: u64) -> Bank {
    let mut pcm = vec![128u8; 24_000 * 2];
    for (i, v) in pcm.iter_mut().enumerate() {
        if i % 12_000 < 600 {
            let t = (i % 12_000) as f32 / 24_000.0;
            *v = (128.0
                + 100.0 * (1.0 - t * 40.0).max(0.0) * (t * 2.0 * std::f32::consts::PI * 60.0).sin())
                as u8;
        }
    }
    Bank {
        name: "FACTORY".into(),
        samples: vec![Sample {
            name: "placeholder-120".into(),
            source_bpm: 120,
            beats: 4,
            peak: 100,
            pcm,
        }],
    }
}

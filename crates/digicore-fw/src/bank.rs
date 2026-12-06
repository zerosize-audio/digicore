//! Port of upstream `src/PikoAudioBank.{h,cpp}`: the sample bank as the firmware sees it in
//! flash. The bank blob (header + audio) lives at [`AUDIO_FLASH_OFFSET`]; bytes past the end of
//! the blob read as erased flash (`0xff`).

/// `"PIKO"` little-endian.
pub const BANK_MAGIC: u32 = 0x4f4b_4950;
pub const BANK_VERSION: u32 = 2;
pub const BANK_HEADER_SIZE: u32 = 12_288;
pub const BANK_SAMPLE_RATE: u32 = 24_000;
pub const BANK_MAX_SAMPLES: usize = 128;
pub const FLASH_SECTOR_SIZE: u32 = 4096;
/// `PICO_FLASH_SIZE_BYTES` of the 16 MB build.
pub const FLASH_TOTAL_BYTES: u32 = 16 * 1024 * 1024;
/// `PIKO_FIRMWARE_RESERVE`.
pub const FIRMWARE_RESERVE: u32 = 512 * 1024;
/// The settings sector: the last sector of the firmware reserve.
pub const SETTINGS_FLASH_OFFSET: u32 = FIRMWARE_RESERVE - FLASH_SECTOR_SIZE;
pub const AUDIO_FLASH_OFFSET: u32 = FIRMWARE_RESERVE;
/// Audio bytes a bank can hold on the 16 MB part.
pub const AUDIO_CAPACITY_BYTES: u32 = FLASH_TOTAL_BYTES - AUDIO_FLASH_OFFSET - BANK_HEADER_SIZE;
const RECORD_SIZE: usize = 64;
const RECORDS_AT: usize = 32;

/// upstream: src/PikoAudioBank.h `struct PikoAudioSample`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioSample {
    pub offset: u32,
    pub frame_count: u32,
    pub source_bpm: u16,
    pub beat_count: u16,
    pub peak: u8,
    pub flags: u8,
    /// NUL-terminated, sanitised to printable ASCII.
    pub name: [u8; 48],
}

impl AudioSample {
    const ZERO: Self = Self {
        offset: 0,
        frame_count: 0,
        source_bpm: 0,
        beat_count: 0,
        peak: 0,
        flags: 0,
        name: [0; 48],
    };

    /// `empty_sample`, returned for out-of-range indices.
    const EMPTY: Self = {
        let mut name = [0u8; 48];
        let s = b"empty";
        let mut i = 0;
        while i < s.len() {
            name[i] = s[i];
            i += 1;
        }
        Self {
            offset: 0,
            frame_count: 1,
            source_bpm: 165,
            beat_count: 1,
            peak: 0,
            flags: 0,
            name,
        }
    };

    /// The name as text.
    #[must_use]
    pub fn name_str(&self) -> &str {
        let end = self.name.iter().position(|&b| b == 0).unwrap_or(48);
        std::str::from_utf8(&self.name[..end]).unwrap_or("")
    }
}

/// The bank: the flash blob and the sample table parsed from it.
#[derive(Debug, Clone)]
pub struct AudioBank {
    blob: Box<[u8]>,
    samples: [AudioSample; BANK_MAX_SAMPLES],
    sample_count: u32,
    audio_bytes: u32,
    audio_capacity_bytes: u32,
    bank_valid: bool,
    bank_mutating: bool,
}

impl Default for AudioBank {
    fn default() -> Self {
        Self {
            blob: Box::default(),
            samples: [AudioSample::ZERO; BANK_MAX_SAMPLES],
            sample_count: 0,
            audio_bytes: 0,
            audio_capacity_bytes: 0,
            bank_valid: false,
            bank_mutating: false,
        }
    }
}

impl AudioBank {
    /// A byte of the bank region of flash.
    fn flash_byte(&self, at: usize) -> u8 {
        self.blob.get(at).copied().unwrap_or(0xff)
    }

    fn flash_u32(&self, at: usize) -> u32 {
        u32::from_le_bytes([
            self.flash_byte(at),
            self.flash_byte(at + 1),
            self.flash_byte(at + 2),
            self.flash_byte(at + 3),
        ])
    }

    fn flash_u16(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.flash_byte(at), self.flash_byte(at + 1)])
    }

    /// Replaces the flash contents of the bank region; call [`AudioBank::rescan`] after.
    pub fn replace_blob(&mut self, blob: Box<[u8]>) -> Box<[u8]> {
        std::mem::replace(&mut self.blob, blob)
    }

    #[must_use]
    pub fn blob(&self) -> &[u8] {
        &self.blob
    }

    /// upstream: src/PikoAudioBank.cpp:79 `piko_audio_bank_init()`. The flash ID command gets
    /// no answer, so the compiled 16 MiB size is used.
    pub fn init(&mut self) {
        self.audio_capacity_bytes = AUDIO_CAPACITY_BYTES;
        self.rescan();
    }

    /// upstream: src/PikoAudioBank.cpp:88 `piko_audio_bank_rescan()`
    pub fn rescan(&mut self) {
        self.bank_valid = false;
        self.sample_count = 0;
        self.audio_bytes = 0;
        self.samples = [AudioSample::ZERO; BANK_MAX_SAMPLES];

        let magic = self.flash_u32(0);
        let version = self.flash_u32(4);
        let header_size = self.flash_u32(8);
        let sample_rate = self.flash_u32(12);
        let sample_count = self.flash_u32(16);
        let audio_bytes = self.flash_u32(20);
        let capacity_bytes = self.flash_u32(24);
        if magic != BANK_MAGIC
            || version != BANK_VERSION
            || header_size != BANK_HEADER_SIZE
            || sample_rate != BANK_SAMPLE_RATE
            || sample_count > BANK_MAX_SAMPLES as u32
            || audio_bytes > self.audio_capacity_bytes
            || capacity_bytes > self.audio_capacity_bytes
        {
            return;
        }

        for i in 0..sample_count as usize {
            let r = RECORDS_AT + i * RECORD_SIZE;
            let record = AudioSample {
                offset: self.flash_u32(r),
                frame_count: self.flash_u32(r + 4),
                source_bpm: self.flash_u16(r + 8),
                beat_count: self.flash_u16(r + 10),
                peak: self.flash_byte(r + 12),
                flags: self.flash_byte(r + 13),
                name: std::array::from_fn(|j| self.flash_byte(r + 14 + j)),
            };
            if !record_valid(&record, audio_bytes) {
                return;
            }
            self.samples[i] = record;
            sanitize_name(&mut self.samples[i].name);
        }

        self.sample_count = sample_count;
        self.audio_bytes = audio_bytes;
        self.bank_valid = true;
    }

    #[must_use]
    pub fn valid(&self) -> bool {
        self.bank_valid
    }

    #[must_use]
    pub fn mutating(&self) -> bool {
        self.bank_mutating
    }

    pub fn set_mutating(&mut self, mutating: bool) {
        self.bank_mutating = mutating;
    }

    /// `piko_audio_sample_count()`
    #[must_use]
    pub fn sample_count(&self) -> u32 {
        if self.bank_valid {
            self.sample_count
        } else {
            0
        }
    }

    #[must_use]
    pub fn audio_bytes(&self) -> u32 {
        if self.bank_valid { self.audio_bytes } else { 0 }
    }

    #[must_use]
    pub fn capacity_bytes(&self) -> u32 {
        self.audio_capacity_bytes
    }

    /// `piko_audio_sample()`
    #[must_use]
    pub fn sample(&self, index: u32) -> &AudioSample {
        if !self.bank_valid || self.sample_count == 0 || index >= self.sample_count {
            return &AudioSample::EMPTY;
        }
        &self.samples[index as usize]
    }

    /// `piko_audio_read_byte()`: a byte of the audio area.
    #[must_use]
    pub fn read_byte(&self, offset: u32) -> u8 {
        self.flash_byte(BANK_HEADER_SIZE as usize + offset as usize)
    }

    fn clamp_sample_index(&self, sample_index: u32) -> usize {
        if self.sample_count == 0 {
            0
        } else {
            (sample_index % self.sample_count) as usize
        }
    }

    /// `piko_raw_val()`: frame `frame_index` (wrapped) of a sample, 128 = silence.
    #[must_use]
    pub fn raw_val(&self, sample_index: u32, frame_index: u32) -> u8 {
        if !self.bank_valid || self.sample_count == 0 {
            return 128;
        }
        let sample = &self.samples[self.clamp_sample_index(sample_index)];
        if sample.frame_count == 0 {
            return 128;
        }
        self.read_byte(sample.offset.wrapping_add(frame_index % sample.frame_count))
    }

    /// `piko_raw_len()`: frames of a sample.
    #[must_use]
    pub fn raw_len(&self, sample_index: u32) -> u32 {
        if !self.bank_valid || self.sample_count == 0 {
            return 1;
        }
        self.samples[self.clamp_sample_index(sample_index)].frame_count
    }

    /// `piko_raw_beats()`: eighth-note slices of a sample (`beat_count * 2`).
    #[must_use]
    pub fn raw_beats(&self, sample_index: u32) -> u32 {
        if !self.bank_valid || self.sample_count == 0 {
            return 1;
        }
        u32::from(self.samples[self.clamp_sample_index(sample_index)].beat_count) * 2
    }
}

/// upstream: src/PikoAudioBank.cpp:46
fn record_valid(record: &AudioSample, total_audio_bytes: u32) -> bool {
    if record.frame_count == 0 || record.source_bpm == 0 || record.beat_count == 0 {
        return false;
    }
    if record.offset > total_audio_bytes {
        return false;
    }
    record.frame_count <= total_audio_bytes - record.offset
}

/// upstream: src/PikoAudioBank.cpp:56
fn sanitize_name(name: &mut [u8; 48]) {
    name[47] = 0;
    for b in name.iter_mut().take(47) {
        if *b == 0 || *b == 0xff {
            *b = 0;
            break;
        }
        if *b < 0x20 || *b > 0x7e {
            *b = b'_';
        }
    }
}

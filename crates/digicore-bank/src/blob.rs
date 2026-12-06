//! Parsing the hardware bank blob and the `.dcbank` container around it.

use crate::{
    BANK_MAGIC, BANK_VERSION, Bank, BankError, CAPACITY_BYTES, DCBANK_HEADER_SIZE, DCBANK_MAGIC,
    DCBANK_VERSION, HEADER_SIZE, MAX_NAME_LEN, MAX_SAMPLES, RECORD_SIZE, SAMPLE_RATE, Sample,
};

/// The part of the header before the sample records.
const FIXED_HEADER_SIZE: usize = 32;

fn get32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn get16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn format_err(msg: impl Into<String>) -> BankError {
    BankError::Format(msg.into())
}

/// A record's name as the firmware sees it: up to 47 bytes, ending at NUL or 0xff, with
/// non-printable bytes replaced by `_`.
fn read_name(field: &[u8]) -> String {
    field
        .iter()
        .take(MAX_NAME_LEN)
        .take_while(|&&b| b != 0 && b != 0xff)
        .map(|&b| {
            if (0x20..=0x7e).contains(&b) {
                b as char
            } else {
                '_'
            }
        })
        .collect()
}

pub(crate) fn parse_blob(blob: &[u8]) -> Result<Bank, BankError> {
    if blob.len() < FIXED_HEADER_SIZE {
        return Err(format_err("bank blob is too small"));
    }
    let magic = get32(blob, 0);
    let version = get32(blob, 4);
    let header_size = get32(blob, 8) as usize;
    let sample_rate = get32(blob, 12);
    let sample_count = get32(blob, 16) as usize;
    let audio_bytes = get32(blob, 20) as usize;
    let capacity_bytes = get32(blob, 24) as usize;

    if magic != BANK_MAGIC || version != BANK_VERSION || header_size != HEADER_SIZE {
        return Err(format_err(
            "unsupported bank (magic, version or header size)",
        ));
    }
    if blob.len() < HEADER_SIZE {
        return Err(format_err("bank blob is too small"));
    }
    if sample_rate != SAMPLE_RATE {
        return Err(format_err(format!("unsupported sample rate {sample_rate}")));
    }
    if sample_count > MAX_SAMPLES {
        return Err(format_err(format!(
            "{sample_count} samples, at most {MAX_SAMPLES}"
        )));
    }
    if audio_bytes > CAPACITY_BYTES || capacity_bytes > CAPACITY_BYTES {
        return Err(format_err(format!(
            "audio ({audio_bytes} bytes) or capacity ({capacity_bytes} bytes) exceeds \
             the device's {CAPACITY_BYTES} bytes"
        )));
    }
    if HEADER_SIZE + audio_bytes > blob.len() {
        return Err(format_err("bank audio is truncated"));
    }

    let audio = &blob[HEADER_SIZE..HEADER_SIZE + audio_bytes];
    let mut samples = Vec::with_capacity(sample_count);
    for index in 0..sample_count {
        let r = FIXED_HEADER_SIZE + index * RECORD_SIZE;
        let offset = get32(blob, r) as usize;
        let frame_count = get32(blob, r + 4) as usize;
        let source_bpm = get16(blob, r + 8);
        let beats = get16(blob, r + 10);
        let peak = blob[r + 12];
        let n = index + 1;
        if frame_count == 0 || source_bpm == 0 || beats == 0 {
            return Err(format_err(format!(
                "sample {n} has no frames, no tempo or no beats"
            )));
        }
        if offset > audio_bytes || frame_count > audio_bytes - offset {
            return Err(format_err(format!("sample {n} range exceeds bank audio")));
        }
        let mut name = read_name(&blob[r + 14..r + 14 + crate::NAME_BYTES]);
        if name.is_empty() {
            name = format!("Sample {n}");
        }
        samples.push(Sample {
            name,
            source_bpm,
            beats,
            peak,
            pcm: audio[offset..offset + frame_count].to_vec(),
        });
    }
    Ok(Bank {
        name: String::new(),
        samples,
    })
}

pub(crate) fn wrap_dcbank(blob: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(DCBANK_HEADER_SIZE + blob.len());
    out.extend_from_slice(&DCBANK_MAGIC);
    out.extend_from_slice(&DCBANK_VERSION.to_le_bytes());
    out.extend_from_slice(&crc32(blob).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(blob);
    out
}

pub(crate) fn parse_dcbank(bytes: &[u8]) -> Result<Bank, BankError> {
    if bytes.len() >= 4 && bytes[..4] == DCBANK_MAGIC {
        if bytes.len() < DCBANK_HEADER_SIZE {
            return Err(format_err(".dcbank header is truncated"));
        }
        let version = get32(bytes, 4);
        if version != DCBANK_VERSION {
            return Err(format_err(format!("unsupported .dcbank version {version}")));
        }
        let blob = &bytes[DCBANK_HEADER_SIZE..];
        let stored = get32(bytes, 8);
        let actual = crc32(blob);
        if stored != actual {
            return Err(format_err(format!(
                "checksum mismatch (stored {stored:08x}, computed {actual:08x})"
            )));
        }
        parse_blob(blob)
    } else if bytes.len() >= 4 && get32(bytes, 0) == BANK_MAGIC {
        parse_blob(bytes)
    } else {
        Err(format_err("neither a .dcbank nor a hardware bank"))
    }
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 {
                0xedb8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// CRC-32 (IEEE 802.3, reflected, as used by zip and PNG).
#[must_use]
pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| {
        CRC_TABLE[((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_check_value() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn names_are_sanitised_like_the_firmware() {
        let mut field = [0u8; 48];
        field[..6].copy_from_slice(b"ab\x07c\xe9d");
        assert_eq!(read_name(&field), "ab_c_d");
        let mut field = [b'x'; 48];
        assert_eq!(read_name(&field).len(), 47);
        field[3] = 0xff;
        assert_eq!(read_name(&field), "xxx");
    }
}

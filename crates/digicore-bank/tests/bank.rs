//! Format, import and factory-bank tests.

#![allow(clippy::cast_precision_loss)]

use std::f64::consts::TAU;
use std::path::PathBuf;

use digicore_bank::{
    Bank, BankError, CAPACITY_BYTES, DCBANK_HEADER_SIZE, HEADER_SIZE, MAX_SAMPLES, Sample,
    estimate_loop, factory_bank, import_bytes, import_file, import_frames, name_hints, pcm_peak,
};

fn sample(name: &str, bpm: u16, beats: u16, pcm: Vec<u8>) -> Sample {
    Sample {
        name: name.into(),
        source_bpm: bpm,
        beats,
        peak: pcm_peak(&pcm),
        pcm,
    }
}

fn test_bank() -> Bank {
    Bank {
        name: String::new(),
        samples: vec![
            sample("kick", 120, 4, (0..1000).map(|i| (i % 256) as u8).collect()),
            sample("break bpm172", 172, 16, vec![128, 0, 255, 7]),
            sample(&"n".repeat(47), 65_535, 96, vec![1; 333]),
        ],
    }
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

type Corrupt = Box<dyn Fn(&mut Vec<u8>)>;

fn is_format_err<T>(r: &Result<T, BankError>) -> bool {
    matches!(r, Err(BankError::Format(_)))
}

#[test]
fn blob_round_trip() {
    let bank = test_bank();
    let blob = bank.to_blob().unwrap();
    assert_eq!(blob.len(), HEADER_SIZE + bank.audio_bytes());
    assert_eq!(Bank::from_blob(&blob).unwrap(), bank);
    // Unused header space stays erased flash.
    assert!(blob[32 + 3 * 64..HEADER_SIZE].iter().all(|&b| b == 0xff));
}

#[test]
fn dcbank_round_trip_and_crc() {
    let mut bank = test_bank();
    let file = bank.to_dcbank().unwrap();
    assert_eq!(&file[..4], b"DCBK");
    assert_eq!(u32::from_le_bytes(file[4..8].try_into().unwrap()), 1);
    assert_eq!(&file[12..16], &[0; 4]);
    assert_eq!(&file[DCBANK_HEADER_SIZE..], &bank.to_blob().unwrap()[..]);
    assert_eq!(
        u32::from_le_bytes(file[8..12].try_into().unwrap()),
        digicore_bank::crc32(&file[DCBANK_HEADER_SIZE..])
    );
    assert_eq!(Bank::from_dcbank(&file).unwrap(), bank);

    // A plain hardware blob is accepted too.
    assert_eq!(Bank::from_dcbank(&bank.to_blob().unwrap()).unwrap(), bank);

    // Any flipped bit in the payload is caught.
    for at in [DCBANK_HEADER_SIZE, DCBANK_HEADER_SIZE + 40, file.len() - 1] {
        let mut bad = file.clone();
        bad[at] ^= 0x10;
        let err = Bank::from_dcbank(&bad).unwrap_err();
        assert!(err.to_string().contains("checksum"), "{err}");
    }
    let mut bad = file.clone();
    bad[8] ^= 1;
    assert!(is_format_err(&Bank::from_dcbank(&bad)));
    let mut bad = file.clone();
    bad[4] = 2;
    assert!(is_format_err(&Bank::from_dcbank(&bad)));
    assert!(is_format_err(&Bank::from_dcbank(&file[..10])));
    assert!(is_format_err(&Bank::from_dcbank(b"RIFF....")));
    assert!(is_format_err(&Bank::from_dcbank(&[])));

    // Through the file system as well.
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("round-trip.dcbank");
    bank.name = String::new();
    bank.save_dcbank(&path).unwrap();
    assert_eq!(Bank::load(&path).unwrap(), bank);
}

/// A sample as the web loader holds it.
struct TsSample {
    name: &'static str,
    bpm: f64,
    beats: f64,
    peak: u8,
    pcm: Vec<u8>,
    crop_start: usize,
    crop_end: usize,
}

/// `buildBankBlob` from the hardware's web loader, transcribed step by step.
fn ts_build_bank_blob(samples: &[TsSample], capacity: u32) -> Vec<u8> {
    let cropped = |s: &TsSample| {
        let start = s.crop_start.min(s.pcm.len());
        let end = start.max(s.pcm.len().min(s.crop_end));
        s.pcm[start..end].to_vec()
    };
    let audio_bytes: usize = samples.iter().map(|s| cropped(s).len()).sum();
    let mut blob = vec![0xffu8; HEADER_SIZE + audio_bytes];
    put32(&mut blob, 0, 0x4f4b_4950);
    put32(&mut blob, 4, 2);
    put32(&mut blob, 8, 12_288);
    put32(&mut blob, 12, 24_000);
    put32(&mut blob, 16, samples.len() as u32);
    put32(&mut blob, 20, audio_bytes as u32);
    put32(&mut blob, 24, capacity);
    put32(&mut blob, 28, 0);
    let js_round = |x: f64| (x + 0.5).floor();
    let mut audio_offset = 0;
    for (index, s) in samples.iter().enumerate() {
        let pcm = cropped(s);
        let r = 32 + index * 64;
        put32(&mut blob, r, audio_offset as u32);
        put32(&mut blob, r + 4, pcm.len() as u32);
        put16(
            &mut blob,
            r + 8,
            js_round(s.bpm).clamp(1.0, 65_535.0) as u16,
        );
        put16(
            &mut blob,
            r + 10,
            js_round(s.beats).clamp(1.0, 65_535.0) as u16,
        );
        blob[r + 12] = s.peak;
        blob[r + 13] = 0;
        let encoded = s.name.as_bytes();
        let len = encoded.len().min(47);
        blob[r + 14..r + 14 + 48].fill(0);
        blob[r + 14..r + 14 + len].copy_from_slice(&encoded[..len]);
        blob[HEADER_SIZE + audio_offset..HEADER_SIZE + audio_offset + pcm.len()]
            .copy_from_slice(&pcm);
        audio_offset += pcm.len();
    }
    blob
}

#[test]
fn web_loader_blob_parses_identically() {
    let pcm: Vec<u8> = (0..500).map(|i| (i * 7 % 256) as u8).collect();
    let ts = vec![
        TsSample {
            name: "amen-ish",
            bpm: 171.6,
            beats: 16.0,
            peak: 127,
            pcm: pcm.clone(),
            crop_start: 100,
            crop_end: 400,
        },
        TsSample {
            name: "",
            bpm: 0.2,
            beats: 8.0,
            peak: 3,
            pcm: vec![130, 125, 128],
            crop_start: 0,
            crop_end: 99,
        },
        TsSample {
            name: "a name that is far too long for the record field ok",
            bpm: 120.0,
            beats: 4.0,
            peak: 128,
            pcm: vec![0, 255],
            crop_start: 0,
            crop_end: 2,
        },
    ];
    let blob = ts_build_bank_blob(&ts, CAPACITY_BYTES as u32);
    let bank = Bank::from_blob(&blob).unwrap();
    assert_eq!(bank.samples.len(), 3);
    let s = &bank.samples;
    assert_eq!(
        (s[0].name.as_str(), s[0].source_bpm, s[0].beats, s[0].peak),
        ("amen-ish", 172, 16, 127)
    );
    assert_eq!(s[0].pcm, &pcm[100..400]);
    assert_eq!(
        (s[1].name.as_str(), s[1].source_bpm, s[1].beats, s[1].peak),
        ("Sample 2", 1, 8, 3)
    );
    assert_eq!(s[1].pcm, [130, 125, 128]);
    assert_eq!(s[2].name, "a name that is far too long for the record fiel");
    assert_eq!(s[2].pcm, [0, 255]);

    // Writing the parsed bank back gives the web loader's bytes, apart from the names this
    // side invented.
    let mut again = bank.clone();
    again.samples[1].name = String::new();
    assert_eq!(again.to_blob().unwrap(), blob);
}

#[test]
fn firmware_invalid_blobs_are_rejected() {
    let good = test_bank().to_blob().unwrap();
    assert!(Bank::from_blob(&good).is_ok());
    let audio = test_bank().audio_bytes() as u32;
    let r1 = 32 + 64; // second record
    let corrupt: Vec<(&str, Corrupt)> = vec![
        ("magic", Box::new(|b| b[0] = b'X')),
        ("version", Box::new(|b| put32(b, 4, 1))),
        ("header size", Box::new(|b| put32(b, 8, 4096))),
        ("rate", Box::new(|b| put32(b, 12, 22_050))),
        ("count", Box::new(|b| put32(b, 16, MAX_SAMPLES as u32 + 1))),
        (
            "audio > capacity",
            Box::new(|b| put32(b, 20, CAPACITY_BYTES as u32 + 1)),
        ),
        (
            "capacity",
            Box::new(|b| put32(b, 24, CAPACITY_BYTES as u32 + 1)),
        ),
        ("truncated audio", Box::new(|b| b.truncate(b.len() - 1))),
        (
            "truncated header",
            Box::new(|b| b.truncate(HEADER_SIZE - 1)),
        ),
        ("tiny", Box::new(|b| b.truncate(20))),
        ("frame count 0", Box::new(move |b| put32(b, r1 + 4, 0))),
        ("bpm 0", Box::new(move |b| put16(b, r1 + 8, 0))),
        ("beats 0", Box::new(move |b| put16(b, r1 + 10, 0))),
        (
            "offset past audio",
            Box::new(move |b| put32(b, r1, audio + 1)),
        ),
        (
            "range past audio",
            Box::new(move |b| put32(b, r1 + 4, audio)),
        ),
        ("range wraps", Box::new(move |b| put32(b, r1 + 4, u32::MAX))),
        // Claims a third sample whose record is erased flash: frame count 0xffffffff.
        ("count beyond records", Box::new(|b| put32(b, 16, 4))),
    ];
    for (what, f) in corrupt {
        let mut b = good.clone();
        f(&mut b);
        assert!(is_format_err(&Bank::from_blob(&b)), "{what} accepted");
    }

    // Extra bytes after the audio are tolerated, as by the web loader.
    let mut longer = good.clone();
    longer.extend_from_slice(&[0xff; 100]);
    assert_eq!(Bank::from_blob(&longer).unwrap(), test_bank());
    // Garbage names come back sanitised.
    let mut b = good.clone();
    b[32 + 14] = 0x07;
    b[32 + 15] = 0xc3;
    assert_eq!(Bank::from_blob(&b).unwrap().samples[0].name, "__ck");
}

#[test]
fn estimate_loop_matches_the_web_loader() {
    // Reference values from the web loader's `estimateLoopFromFrames`.
    let cases = [
        (0, 200, 96),
        (1, 200, 4),
        (1000, 200, 4),
        (24_000, 200, 4),
        (48_000, 120, 4),
        (72_000, 160, 8),
        (100_000, 115, 8),
        (133_953, 172, 16),
        (144_000, 160, 16),
        (180_000, 128, 16),
        (240_000, 192, 32),
        (288_000, 160, 32),
        (333_333, 138, 32),
        (1_440_000, 100, 96),
        (5_000_000, 100, 96),
    ];
    for (frames, bpm, beats) in cases {
        assert_eq!(estimate_loop(frames), (bpm, beats), "{frames} frames");
    }
}

#[test]
fn name_hint_cases() {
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
}

fn sine(freq: f64, rate: u32, secs: f64, amp: f64, channels: usize) -> Vec<f32> {
    let n = (secs * f64::from(rate)) as usize;
    (0..n)
        .flat_map(|i| {
            let v = (amp * (TAU * freq * i as f64 / f64::from(rate)).sin()) as f32;
            std::iter::repeat_n(v, channels)
        })
        .collect()
}

/// Rising zero crossings of the signed PCM, ignoring the edges.
fn cycles(pcm: &[u8]) -> usize {
    let s: Vec<i16> = pcm[100..pcm.len() - 100]
        .iter()
        .map(|&b| i16::from(b) - 128)
        .collect();
    s.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count()
}

#[test]
fn import_frames_sine() {
    for rate in [44_100, 48_000] {
        // Quiet input: normalisation brings it to −1 dBFS, i.e. round(0.891 * 127) = 113.
        let s = import_frames("tone", &sine(1000.0, rate, 2.0, 0.25, 2), 2, rate);
        assert_eq!(s.pcm.len(), 48_000, "{rate}");
        assert_eq!(s.peak, 113, "{rate}");
        assert_eq!(digicore_bank::pcm_peak(&s.pcm), 113);
        let c = cycles(&s.pcm);
        assert!((1990..=1992).contains(&c), "{rate}: {c} cycles");
        assert_eq!((s.source_bpm, s.beats), estimate_loop(48_000));
        assert_eq!(s.name, "tone");
    }
    // Odd lengths follow floor(frames / rate * 24000).
    let s = import_frames("x", &sine(440.0, 44_100, 0.0, 1.0, 1)[..0], 1, 44_100);
    assert_eq!(s.pcm, [128]);
    assert_eq!(s.peak, 0);
    let s = import_frames("x", &vec![0.1; 44_099], 1, 44_100);
    assert_eq!(s.pcm.len(), 23_999);
    // Out-of-phase stereo mixes to silence.
    let left_right: Vec<f32> = sine(300.0, 48_000, 0.5, 0.5, 1)
        .into_iter()
        .flat_map(|v| [v, -v])
        .collect();
    let s = import_frames("null", &left_right, 2, 48_000);
    assert!(s.pcm.iter().all(|&b| b == 128));
    // Hints come from the name.
    let s = import_frames("loop bpm_174 beats-16", &vec![0.0; 4800], 1, 48_000);
    assert_eq!((s.source_bpm, s.beats), (174, 16));
}

/// A 16-bit PCM WAV file.
fn wav_bytes(samples: &[i16], channels: u16, rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&channels.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    b.extend_from_slice(&(channels * 2).to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&s.to_le_bytes());
    }
    b
}

#[test]
fn wav_import_through_symphonia() {
    let pcm: Vec<i16> = sine(500.0, 44_100, 1.5, 0.5, 2)
        .iter()
        .map(|&v| (v * 32767.0) as i16)
        .collect();
    let wav = wav_bytes(&pcm, 2, 44_100);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("drum loop_bpm140_beats8.wav");
    std::fs::write(&path, &wav).unwrap();

    let s = import_file(&path).unwrap();
    assert_eq!(s.name, "drum loop_bpm140_beats8");
    assert_eq!((s.source_bpm, s.beats), (140, 8));
    assert_eq!(s.pcm.len(), 36_000);
    assert_eq!(s.peak, 113);
    let c = cycles(&s.pcm);
    assert!((744..=746).contains(&c), "{c} cycles");

    // Same thing from memory, and the same result as converting the samples directly.
    let from_mem = import_bytes("drum loop_bpm140_beats8.wav", wav).unwrap();
    assert_eq!(from_mem, s);
    let floats: Vec<f32> = pcm.iter().map(|&v| f32::from(v) / 32768.0).collect();
    let direct = import_frames("drum loop_bpm140_beats8", &floats, 2, 44_100);
    assert_eq!(direct, s);

    // Garbage is a decode error, a missing file an I/O error.
    assert!(matches!(
        import_bytes("x.wav", vec![1, 2, 3, 4, 5]),
        Err(BankError::Decode(_))
    ));
    assert!(matches!(
        import_file(&path.with_file_name("missing.wav")),
        Err(BankError::Io(_))
    ));
}

#[test]
fn crop_and_rename() {
    let mut s = sample("x", 120, 4, vec![128, 130, 0, 140, 128]);
    assert_eq!(s.peak, 128);
    s.crop(3, 99);
    assert_eq!(s.pcm, [140, 128]);
    assert_eq!(s.peak, 12);
    s.crop(5, 1);
    assert_eq!(s.pcm.len(), 0);
    assert_eq!(s.peak, 0);
    s.set_name(&format!("ünïcode {}", "z".repeat(60)));
    assert_eq!(s.name.len(), 47);
    assert!(s.name.starts_with("_n_code zz"));
}

#[test]
fn try_push_respects_capacity() {
    let mut bank = Bank::default();
    for _ in 0..MAX_SAMPLES {
        bank.try_push(sample("s", 120, 4, vec![128; 10])).unwrap();
    }
    assert!(matches!(
        bank.try_push(sample("s", 120, 4, vec![128])),
        Err(BankError::Capacity(_))
    ));
    let mut bank = Bank::default();
    assert!(
        bank.try_push(sample("big", 1, 1, vec![128; CAPACITY_BYTES + 1]))
            .is_err()
    );
    assert_eq!(bank.samples.len(), 0);
}

#[test]
fn factory_bank_is_deterministic_and_valid() {
    let start = std::time::Instant::now();
    let bank = factory_bank(1);
    let elapsed = start.elapsed();
    eprintln!("factory bank: {elapsed:?}");
    assert_eq!(bank.name, "FACTORY 01");
    assert_eq!(bank.samples.len(), 10);
    assert_eq!(factory_bank(1), bank);
    assert_ne!(factory_bank(2).samples, bank.samples);

    let file = bank.to_dcbank().unwrap();
    assert!(file.len() < 16 * 1024 * 1024);
    let parsed = Bank::from_dcbank(&file).unwrap();
    assert_eq!(parsed.samples, bank.samples);

    let mut names = std::collections::HashSet::new();
    for s in &bank.samples {
        eprintln!(
            "{:20} {:3} bpm {:2} beats {:7} bytes",
            s.name,
            s.source_bpm,
            s.beats,
            s.pcm.len()
        );
        assert!(names.insert(s.name.clone()));
        assert!(s.name.ends_with(&s.source_bpm.to_string()));
        assert!((120..=180).contains(&s.source_bpm));
        assert!(s.beats == 8 || s.beats == 16);
        let exact = f64::from(s.beats) * 60.0 * 24_000.0 / f64::from(s.source_bpm);
        assert!((s.pcm.len() as f64 - exact).abs() <= 1.0, "{}", s.name);
        assert_eq!(s.peak, 113, "{}", s.name);
        assert_eq!(digicore_bank::pcm_peak(&s.pcm), s.peak);
    }
}

#[test]
fn sample_lengths_and_slices() {
    let s = sample("x", 120, 4, vec![128; 24_000]);
    assert_eq!(s.slices(), 8);
    assert_eq!(s.frames(), 24_000);
    assert!((s.seconds() - 1.0).abs() < 1e-12);
}

#[test]
fn an_oversized_bank_cannot_be_written() {
    let many = Bank {
        name: String::new(),
        samples: vec![sample("s", 120, 1, vec![128]); MAX_SAMPLES + 1],
    };
    assert!(matches!(many.to_blob(), Err(BankError::Capacity(_))));
    assert!(matches!(many.to_dcbank(), Err(BankError::Capacity(_))));

    let big = Bank {
        name: String::new(),
        samples: vec![sample("big", 120, 4, vec![128; CAPACITY_BYTES / 2 + 1]); 2],
    };
    let err = big.to_blob().unwrap_err();
    assert!(matches!(err, BankError::Capacity(_)));
    assert!(err.to_string().contains("at most"), "{err}");
}

#[test]
fn audio_that_is_not_audio_is_refused() {
    assert!(matches!(
        import_bytes("x.wav", b"RIFF....WAVE".to_vec()),
        Err(BankError::Decode(_))
    ));
    assert!(matches!(
        import_bytes("x.txt", b"hello, not audio".to_vec()),
        Err(BankError::Decode(_))
    ));
    // A valid WAV with no frames decodes to nothing.
    let empty = wav_bytes(&[], 1, 44_100);
    let err = import_bytes("empty.wav", empty).unwrap_err();
    assert!(matches!(err, BankError::Decode(_)), "{err}");
}

#[test]
fn a_missing_file_is_an_io_error() {
    let path = std::env::temp_dir().join("digicore-definitely-missing.wav");
    assert!(matches!(import_file(&path), Err(BankError::Io(_))));
    assert!(matches!(Bank::load(&path), Err(BankError::Io(_))));
}

#[test]
fn a_bank_saves_and_loads_through_a_file() {
    let path = std::env::temp_dir().join(format!("digicore-bank-{}.dcbank", std::process::id()));
    let bank = test_bank();
    bank.save_dcbank(&path).unwrap();
    let loaded = Bank::load(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(loaded.samples, bank.samples);
}

//! The machine around the firmware: block-size independence, host sync, pads from MIDI, the
//! preview player, commands and the snapshot.

#![allow(clippy::cast_precision_loss, clippy::field_reassign_with_default)]

use digicore_machine::{
    Combo, Command, Inputs, Machine, MidiOut, RandomMode, Resync, SyncMode, SyncOptions, Transport,
    UiSnapshot, WhenStopped,
};

const SR: f32 = 44_100.0;

/// A decaying hit on each eighth-note slice, different per slice.
fn synth(bpm: u16, beats: u16, seed: u32) -> Vec<u8> {
    let frames = (24_000.0 * 60.0 / f64::from(bpm) * f64::from(beats)) as usize;
    let eighth = frames / (usize::from(beats) * 2);
    let mut x = seed.wrapping_mul(2_654_435_761) | 1;
    (0..frames)
        .map(|i| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let slice = i / eighth;
            let pos = (i % eighth) as f64 / eighth as f64;
            let saw = ((i * (3 + slice)) % 61) as f64 / 30.5 - 1.0;
            let noise = f64::from(x >> 24) / 127.5 - 1.0;
            let v = (1.0 - pos) * (0.7 * saw + 0.3 * noise);
            (128.0 + v * 120.0).round() as u8
        })
        .collect()
}

/// A hardware bank blob with the given `(bpm, beats, pcm)` samples.
fn bank(samples: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
    const HEADER: usize = 12_288;
    let audio: usize = samples.iter().map(|s| s.2.len()).sum();
    let mut blob = vec![0u8; HEADER + audio];
    let mut put = |at: usize, v: u32| blob[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(0, 0x4f4b_4950);
    put(4, 2);
    put(8, HEADER as u32);
    put(12, 24_000);
    put(16, samples.len() as u32);
    put(20, audio as u32);
    put(24, (16 * 1024 * 1024 - 512 * 1024 - HEADER) as u32);
    let mut offset = 0;
    for (i, (bpm, beats, pcm)) in samples.iter().enumerate() {
        let r = 32 + i * 64;
        blob[r..r + 4].copy_from_slice(&(offset as u32).to_le_bytes());
        blob[r + 4..r + 8].copy_from_slice(&(pcm.len() as u32).to_le_bytes());
        blob[r + 8..r + 10].copy_from_slice(&bpm.to_le_bytes());
        blob[r + 10..r + 12].copy_from_slice(&beats.to_le_bytes());
        blob[r + 12] = 120;
        let name = format!("sample {i}");
        blob[r + 14..r + 14 + name.len()].copy_from_slice(name.as_bytes());
        blob[HEADER + offset..HEADER + offset + pcm.len()].copy_from_slice(pcm);
        offset += pcm.len();
    }
    blob
}

/// One 4/4 bar per sample (8 slices) at 165 BPM, and a 2-beat loop.
fn test_bank() -> Vec<u8> {
    bank(&[(165, 4, synth(165, 4, 1)), (120, 2, synth(120, 2, 2))])
}

fn machine() -> Machine {
    let mut m = Machine::new(SR);
    m.set_bank(&test_bank()).expect("valid bank");
    m
}

fn host(mode: SyncMode, resync: Resync, random: RandomMode) -> SyncOptions {
    SyncOptions {
        mode,
        resync,
        when_stopped: WhenStopped::Mute,
        random,
        seed: 1234,
    }
}

/// Renders `len` samples in blocks of `blocks()` with the transport playing at `bpm` from
/// `start_ppq` (when `playing`). Returns the audio and the note-ons as (sample, note).
fn render(
    m: &mut Machine,
    len: usize,
    mut blocks: impl FnMut() -> usize,
    bpm: f64,
    start_ppq: f64,
    playing: bool,
    opts: SyncOptions,
) -> (Vec<f32>, Vec<(usize, u8)>) {
    let mut out = vec![0.0f32; len];
    let mut notes = Vec::new();
    let mut pos = 0;
    while pos < len {
        let n = blocks().clamp(1, len - pos);
        let ppq = start_ppq + pos as f64 / f64::from(SR) * bpm / 60.0;
        let t = Transport {
            playing,
            bpm,
            ppq_pos: ppq,
            bar_start_ppq: (ppq / 4.0).floor() * 4.0,
            time_sig_num: 4,
            time_sig_den: 4,
        };
        m.set_transport(&t, opts);
        m.process_with_midi(&mut out[pos..pos + n], &mut |e: MidiOut| {
            if e.status == 0x90 && e.data2 > 0 {
                notes.push((pos + e.offset as usize, e.data1));
            }
        });
        pos += n;
    }
    (out, notes)
}

const NOTES: [u8; 8] = [36, 38, 40, 41, 43, 45, 47, 48];

fn slice_of(note: u8) -> usize {
    NOTES
        .iter()
        .position(|&n| n == note)
        .expect("a firmware note")
}

#[test]
fn output_does_not_depend_on_block_size() {
    for opts in [
        host(SyncMode::Internal, Resync::OneBar, RandomMode::Free),
        host(SyncMode::Host, Resync::OneBar, RandomMode::Locked),
    ] {
        let mut inputs = Inputs::default();
        inputs.knob_b = 0.85; // BREAK: random jumps, retriggers, reverses
        let mut reference = None;
        for sizes in [vec![4096usize], vec![1], vec![64, 1000, 3, 511, 17]] {
            let mut m = machine();
            m.set_inputs(inputs);
            let mut it = sizes.iter().copied().cycle();
            let got = render(
                &mut m,
                200_000,
                || it.next().unwrap(),
                128.0,
                0.0,
                true,
                opts,
            );
            assert!(got.1.len() >= 18, "beats were played: {:?}", got.1);
            match &reference {
                None => reference = Some(got),
                Some(r) => {
                    assert!(r.1 == got.1, "note-ons differ with block sizes {sizes:?}");
                    let first =
                        r.0.iter()
                            .zip(&got.0)
                            .position(|(a, b)| a.to_bits() != b.to_bits());
                    assert_eq!(first, None, "audio differs with block sizes {sizes:?}");
                }
            }
        }
    }
}

/// Note-ons at bar lines: each bar must start on slice 0, on time.
fn check_bar_lock(bpm: f64) {
    let opts = host(SyncMode::Host, Resync::OneBar, RandomMode::Locked);
    let mut m = machine();
    let mut sizes = [512usize, 300, 2048, 64].into_iter().cycle();
    let bar_samples = f64::from(SR) * 60.0 / bpm * 4.0;
    // Two bars, then a pad hold mid-bar knocks the slice order off, then more bars.
    let (_, mut notes) = render(
        &mut m,
        (bar_samples * 2.5) as usize,
        || sizes.next().unwrap(),
        bpm,
        0.0,
        true,
        opts,
    );
    let mut inputs = Inputs::default();
    inputs.pads = 1 << 1;
    m.set_inputs(inputs);
    let held = (bar_samples / 8.0 * 1.3) as usize;
    let start = (bar_samples * 2.5) as usize;
    let (_, n2) = render(
        &mut m,
        held,
        || 128,
        bpm,
        start as f64 / f64::from(SR) * bpm / 60.0,
        true,
        opts,
    );
    notes.extend(n2.into_iter().map(|(p, n)| (p + start, n)));
    m.set_inputs(Inputs::default());
    let start = start + held;
    let rest = (bar_samples * 6.0) as usize - start;
    let (_, n3) = render(
        &mut m,
        rest,
        || 256,
        bpm,
        start as f64 / f64::from(SR) * bpm / 60.0,
        true,
        opts,
    );
    notes.extend(n3.into_iter().map(|(p, n)| (p + start, n)));

    let eighth = bar_samples / 8.0;
    let mut bars_checked = 0;
    for bar in 0..6 {
        let at = bar as f64 * bar_samples;
        let onset = notes
            .iter()
            .find(|(p, _)| (*p as f64 - at).abs() < eighth / 2.0)
            .unwrap_or_else(|| panic!("{bpm} BPM: no note near bar {bar} (sample {at})"));
        assert!(
            (onset.0 as f64 - at).abs() <= 2.0,
            "{bpm} BPM: bar {bar} onset at {} instead of {at}",
            onset.0
        );
        assert_eq!(
            slice_of(onset.1),
            0,
            "{bpm} BPM: bar {bar} starts on slice 0"
        );
        bars_checked += 1;
    }
    assert_eq!(bars_checked, 6);
    // Every eighth note was played, on time.
    let in_range: Vec<_> = notes
        .iter()
        .filter(|(p, _)| (*p as f64) < 6.0 * bar_samples - eighth / 2.0)
        .collect();
    assert_eq!(in_range.len(), 48, "{bpm} BPM: one note per eighth");
    for (k, (p, _)) in in_range.iter().enumerate() {
        let want = k as f64 * eighth;
        assert!(
            (*p as f64 - want).abs() <= 2.0,
            "{bpm} BPM: eighth {k} at {p}, want {want}"
        );
    }
    // The pad hold did knock the order off within its bar.
    let bar2: Vec<usize> = notes
        .iter()
        .filter(|(p, _)| {
            (*p as f64) >= 2.0 * bar_samples && (*p as f64) < 3.0 * bar_samples - eighth / 2.0
        })
        .map(|&(_, n)| slice_of(n))
        .collect();
    assert_ne!(
        bar2,
        (0..8).collect::<Vec<_>>(),
        "{bpm} BPM: the pad changed bar 3"
    );
}

#[test]
fn host_sync_locks_bars_at_120_bpm() {
    check_bar_lock(120.0);
}

#[test]
fn host_sync_locks_bars_at_174_bpm() {
    check_bar_lock(174.0);
}

#[test]
fn start_only_does_not_pull_back() {
    let opts = host(SyncMode::Host, Resync::StartOnly, RandomMode::Locked);
    let mut m = machine();
    let bpm = 120.0;
    let bar = (f64::from(SR) * 2.0) as usize;
    render(&mut m, bar / 2 + bar / 16, || 512, bpm, 0.0, true, opts);
    let mut inputs = Inputs::default();
    inputs.pads = 1 << 1;
    m.set_inputs(inputs);
    let start = bar / 2 + bar / 16;
    render(
        &mut m,
        bar / 8,
        || 512,
        bpm,
        start as f64 / f64::from(SR) * 2.0,
        true,
        opts,
    );
    m.set_inputs(Inputs::default());
    let start = start + bar / 8;
    let (_, notes) = render(
        &mut m,
        2 * bar - start,
        || 512,
        bpm,
        start as f64 / f64::from(SR) * 2.0,
        true,
        opts,
    );
    let at_bar = notes
        .iter()
        .find(|(p, _)| (start + p).abs_diff(bar) < 100)
        .expect("a note at bar 2");
    assert_ne!(slice_of(at_bar.1), 0, "without resync the drift stays");
}

#[test]
fn mute_when_stopped_and_free_run() {
    let mut opts = host(SyncMode::Host, Resync::OneBar, RandomMode::Locked);
    let mut m = machine();
    let (out, notes) = render(&mut m, 60_000, || 1024, 120.0, 0.0, false, opts);
    assert_eq!(notes.len(), 0, "notes while stopped: {notes:?}");
    assert!(
        out[1000..].iter().all(|s| *s == 0.0),
        "silent while stopped"
    );
    let mut snap = UiSnapshot::default();
    m.snapshot(&mut snap);
    assert!(snap.muted && !snap.host_playing);

    let (out, notes) = render(&mut m, 60_000, || 1024, 120.0, 0.0, true, opts);
    assert!(notes.len() >= 4);
    assert!(out.iter().any(|s| *s != 0.0));
    m.snapshot(&mut snap);
    assert!(!snap.muted && snap.host_playing);

    opts.when_stopped = WhenStopped::FreeRun;
    let (out, notes) = render(&mut m, 60_000, || 1024, 120.0, 4.0, false, opts);
    assert!(notes.len() >= 4, "free-running while stopped");
    assert!(out.iter().any(|s| *s != 0.0));
}

#[test]
fn locked_random_repeats_from_the_same_position() {
    let opts = host(SyncMode::Host, Resync::OneBar, RandomMode::Locked);
    let mut inputs = Inputs::default();
    inputs.knob_b = 0.9;
    let mut m = machine();
    m.set_inputs(inputs);
    let len = (f64::from(SR) * 2.0 * 3.0) as usize;
    // Let the knob settle (stopped), play from bar 3, stop, play something else, then play
    // from bar 3 again.
    render(&mut m, 30_000, || 512, 120.0, 0.0, false, opts);
    let first = render(&mut m, len, || 512, 120.0, 8.0, true, opts);
    render(&mut m, 30_000, || 512, 120.0, 0.0, false, opts);
    render(&mut m, 50_000, || 700, 120.0, 30.0, true, opts);
    render(&mut m, 30_000, || 512, 120.0, 0.0, false, opts);
    let second = render(&mut m, len, || 333, 120.0, 8.0, true, opts);
    assert!(first.1.len() > 20);
    assert_eq!(first.1, second.1, "the same slices at the same times");
    // The declicker smooths the jump from whatever played before over its first milliseconds;
    // from then on the audio is bit-identical.
    let settle = (SR * 0.1) as usize;
    let differs = first.0[settle..]
        .iter()
        .zip(&second.0[settle..])
        .position(|(a, b)| a.to_bits() != b.to_bits());
    assert_eq!(differs, None, "the same audio after the declick settles");
    // A fresh machine (other history) renders the same too.
    let mut other = machine();
    other.set_inputs(inputs);
    render(&mut other, 12_345, || 512, 120.0, 0.0, true, opts);
    let third = render(&mut other, len, || 4096, 120.0, 8.0, true, opts);
    assert_eq!(first.1, third.1);
    let differs = first.0[settle..]
        .iter()
        .zip(&third.0[settle..])
        .position(|(a, b)| a.to_bits() != b.to_bits());
    assert_eq!(
        differs, None,
        "a machine with another history renders the same audio"
    );

    // Free random does not repeat.
    let free = host(SyncMode::Host, Resync::OneBar, RandomMode::Free);
    let a = render(&mut m, len, || 512, 120.0, 8.0, true, free);
    render(&mut m, 30_000, || 512, 120.0, 0.0, false, free);
    let b = render(&mut m, len, || 512, 120.0, 8.0, true, free);
    assert_ne!(a.1, b.1);
}

#[test]
fn midi_notes_hold_pads() {
    let mut m = machine();
    let opts = host(SyncMode::Internal, Resync::OneBar, RandomMode::Free);
    let mut snap = UiSnapshot::default();
    m.note(40, 100);
    render(&mut m, 4_000, || 512, 120.0, 0.0, false, opts);
    m.snapshot(&mut snap);
    assert_eq!(snap.pads, 0b100);
    m.note(48, 90);
    m.note(40, 0);
    render(&mut m, 4_000, || 512, 120.0, 0.0, false, opts);
    m.snapshot(&mut snap);
    assert_eq!(snap.pads, 0b1000_0000);
    m.note(48, 0);
    m.set_pad_notes([60, 61, 62, 63, 64, 65, 66, 67]);
    m.note(36, 100);
    m.note(61, 100);
    render(&mut m, 4_000, || 512, 120.0, 0.0, false, opts);
    m.snapshot(&mut snap);
    assert_eq!(snap.pads, 0b10);
}

#[test]
fn preview_plays_the_raw_sample() {
    let blob = test_bank();
    let mut m = Machine::new(SR);
    m.set_bank(&blob).unwrap();
    // Silence the firmware so only the preview sounds.
    let opts = host(SyncMode::Host, Resync::OneBar, RandomMode::Locked);
    m.set_transport(&Transport::default(), opts);
    let mut levels = vec![0u8; 1000];
    m.process_levels(&mut levels);
    assert!(levels.iter().all(|&l| l == 128));
    assert!(m.command(Command::Preview(Some(1))).is_none());
    assert!(m.previewing());
    let frames = m.firmware().bank().raw_len(1);
    let ticks = (u64::from(frames) * 484_375 / 4 / 24_000) as usize;
    let mut levels = vec![0u8; ticks + 100];
    m.process_levels(&mut levels);
    for (k, &l) in levels[..ticks - 10].iter().enumerate() {
        let frame = ((k as u64 * ((24_000u64 << 32) * 4 / 484_375)) >> 32) as u32;
        assert_eq!(l, m.firmware().bank().raw_val(1, frame), "tick {k}");
    }
    assert!(!m.previewing(), "stops at the end");
    assert!(levels[ticks + 10..].iter().all(|&l| l == 128));
    let mut snap = UiSnapshot::default();
    m.command(Command::Preview(Some(0)));
    m.snapshot(&mut snap);
    assert!(snap.previewing);
    m.command(Command::Preview(None));
    m.snapshot(&mut snap);
    assert!(!snap.previewing);
}

#[test]
fn combos_and_commands() {
    let mut m = machine();
    let opts = host(SyncMode::Internal, Resync::OneBar, RandomMode::Free);
    let mut snap = UiSnapshot::default();
    let run = |m: &mut Machine| render(m, 30_000, || 512, 120.0, 0.0, false, opts);
    run(&mut m);
    m.snapshot(&mut snap);
    assert!(!snap.muted && !snap.lock_clock);
    m.command(Command::Combo(Combo::StartStop));
    m.command(Command::Combo(Combo::LockClock));
    run(&mut m);
    m.snapshot(&mut snap);
    assert!(snap.muted && snap.lock_clock);
    m.command(Command::Combo(Combo::StartStop));
    run(&mut m);
    m.snapshot(&mut snap);
    assert!(!snap.muted);

    m.command(Command::SelectSample(1));
    run(&mut m);
    m.snapshot(&mut snap);
    assert_eq!(snap.sample, 1);
    assert_eq!(snap.sample_name(), "sample 1");
    assert_eq!(
        (snap.sample_count, snap.slices, snap.sample_bpm),
        (2, 4, 120)
    );

    m.command(Command::SetBreak(3000));
    m.snapshot(&mut snap);
    assert_eq!(snap.break_amount, 3000);
    assert!(snap.prob_jump > 0);
    m.command(Command::Combo(Combo::ResetFx));
    run(&mut m);
    m.snapshot(&mut snap);
    assert_eq!((snap.prob_jump, snap.prob_retrig), (0, 0), "reset fx");

    // A settings page with tempo 140 and a four-step sequence.
    let mut page = [0u8; 256];
    page[2..4].copy_from_slice(&140u16.to_be_bytes());
    page[98] = 4;
    page[100..104].copy_from_slice(&[1, 2, 3, 4]);
    page[252..].copy_from_slice(&[4, 3, 2, 1]);
    let serial = snap.settings_serial;
    let garbage = m.command(Command::SetSettings(Box::new(page)));
    assert!(matches!(
        garbage,
        Some(digicore_machine::Garbage::Settings(_))
    ));
    run(&mut m);
    m.snapshot(&mut snap);
    assert_eq!(snap.internal_bpm, 140);
    assert_eq!(snap.seq_len, 4);
    assert_eq!(&snap.seq_mem[..4], &[1, 2, 3, 4]);
    assert_eq!(snap.settings, page);
    assert_ne!(snap.settings_serial, serial);
    assert_eq!(m.settings(), page);

    m.command(Command::ClearSequencer);
    m.snapshot(&mut snap);
    assert_eq!(snap.seq_len, 0);

    let old = m.command(Command::SetBank(
        bank(&[(100, 1, synth(100, 1, 5))]).into_boxed_slice(),
    ));
    assert!(matches!(old, Some(digicore_machine::Garbage::Bank(b)) if b.len() > 12_288));
    run(&mut m);
    m.snapshot(&mut snap);
    assert_eq!((snap.sample_count, snap.sample), (1, 0));
}

#[test]
fn snapshot_follows_the_panel() {
    let mut m = machine();
    let opts = host(SyncMode::Host, Resync::OneBar, RandomMode::Locked);
    let mut inputs = Inputs::default();
    inputs.selector = 8;
    inputs.knob_b = 0.5;
    m.set_inputs(inputs);
    render(&mut m, 80_000, || 512, 120.0, 0.0, true, opts);
    let mut snap = UiSnapshot::default();
    m.snapshot(&mut snap);
    assert_eq!(snap.selector, 7);
    assert!(snap.knob_b.abs_diff(2048) < 4);
    assert_eq!(snap.clock, digicore_machine::ClockView::Host);
    assert_eq!(snap.bpm_x100, 12_000);
    assert!(snap.output_peak > 0.0);
    assert_eq!((snap.bar, snap.beat), (1, 4));
    assert!(snap.leds.iter().any(|&l| l > 0));
    assert_eq!(snap.sample_name(), "sample 0");
}

#[test]
fn bad_banks_are_refused() {
    let mut m = machine();
    assert!(m.set_bank(&[0u8; 100]).is_err());
    let mut blob = test_bank();
    blob[16] = 3; // three samples declared, two records
    assert!(m.set_bank(&blob).is_err());
    let mut snap = UiSnapshot::default();
    m.snapshot(&mut snap);
    assert_eq!(snap.sample_count, 2, "the old bank stays");
}

#[test]
fn reset_keeps_bank_and_settings() {
    let mut m = machine();
    let mut page = [0u8; 256];
    page[2..4].copy_from_slice(&150u16.to_be_bytes());
    page[252..].copy_from_slice(&[4, 3, 2, 1]);
    m.set_settings(&page);
    m.reset();
    let mut snap = UiSnapshot::default();
    m.snapshot(&mut snap);
    assert_eq!(snap.sample_count, 2);
    assert_eq!(snap.internal_bpm, 150, "loaded at boot");
}

#[test]
fn transport_jumps_do_not_click() {
    // Loop a two-bar region: every wrap relocates and hard-resets the playback.
    let opts = host(SyncMode::Host, Resync::OneBar, RandomMode::Locked);
    let mut m = machine();
    let mut inputs = Inputs::default();
    inputs.filter_vol = 1.0;
    m.set_inputs(inputs);
    let block = 256;
    let mut out = vec![0.0f32; block];
    let mut ppq = 0.0f64;
    let mut prev = 0.0f32;
    let mut worst_at_wrap = 0.0f32;
    for _ in 0..(SR as usize * 8 / block) {
        let wrapped = ppq >= 8.0;
        if wrapped {
            ppq -= 8.0;
        }
        let t = Transport {
            playing: true,
            bpm: 120.0,
            ppq_pos: ppq,
            ..Transport::default()
        };
        m.set_transport(&t, opts);
        m.process(&mut out);
        if wrapped {
            for &s in &out[..8] {
                worst_at_wrap = worst_at_wrap.max((s - prev).abs());
                prev = s;
            }
        }
        prev = out[block - 1];
        ppq += block as f64 / f64::from(SR) * 2.0;
    }
    assert!(worst_at_wrap < 0.02, "step at a loop wrap: {worst_at_wrap}");
}

/// Renders with a host whose tempo follows `bpm_at(ppq)`, integrating the song position the
/// way a host does. Returns each note-on as (song position in eighths, note).
fn render_tempo_map(
    m: &mut Machine,
    rate: f32,
    quarters: f64,
    block: usize,
    bpm_at: impl Fn(f64) -> f64,
    loop_len: Option<f64>,
) -> Vec<(f64, u8)> {
    let opts = host(SyncMode::Host, Resync::OneBar, RandomMode::Locked);
    let mut out = vec![0.0f32; block];
    let mut notes = Vec::new();
    let (mut ppq, mut played) = (0.0f64, 0.0f64);
    while played < quarters {
        if let Some(len) = loop_len
            && ppq >= len
        {
            ppq -= len;
        }
        let bpm = bpm_at(played);
        let t = Transport {
            playing: true,
            bpm,
            ppq_pos: ppq,
            bar_start_ppq: (ppq / 4.0).floor() * 4.0,
            time_sig_num: 4,
            time_sig_den: 4,
        };
        m.set_transport(&t, opts);
        let (start, start_played) = (ppq, played);
        let end = quarters;
        m.process_with_midi(&mut out, &mut |e: MidiOut| {
            let into = f64::from(e.offset) / f64::from(rate) * bpm / 60.0;
            // The last block runs past the end: keep only notes that started before it.
            if e.status == 0x90 && e.data2 > 0 && start_played + into < end - 0.25 {
                notes.push(((start + into) * 2.0, e.data1));
            }
        });
        let step = block as f64 / f64::from(rate) * bpm / 60.0;
        ppq += step;
        played += step;
    }
    notes
}

/// Every note lands on an eighth of the song (within `tol` eighths) and plays slice `e % 8`.
fn assert_on_grid(notes: &[(f64, u8)], tol: f64, what: &str) {
    for &(e, note) in notes {
        let k = e.round();
        assert!((e - k).abs() <= tol, "{what}: note at eighth {e:.4}");
        let slice = (k as i64).rem_euclid(8) as usize;
        assert_eq!(
            slice_of(note),
            slice,
            "{what}: eighth {k} plays slice {slice}"
        );
    }
}

#[test]
fn tempo_ramp_keeps_lock() {
    // 90 to 180 BPM over 8 bars, as a host's tempo automation would report it per block.
    let mut m = machine();
    let notes = render_tempo_map(
        &mut m,
        SR,
        32.0,
        512,
        |q| 90.0 + 90.0 * (q / 32.0).min(1.0),
        None,
    );
    assert_eq!(notes.len(), 64, "one note per eighth");
    // Within a block the tempo is held, so allow the ramp's drift over one 512-sample block.
    assert_on_grid(&notes, 0.01, "tempo ramp");
}

#[test]
fn loop_wrap_resyncs_at_once() {
    // A two-bar loop region played four times: each wrap starts over at slice 0, on time.
    let mut m = machine();
    let notes = render_tempo_map(&mut m, SR, 32.0, 256, |_| 128.0, Some(8.0));
    assert_eq!(notes.len(), 64, "one note per eighth across the wraps");
    // MIDI events are stamped with the host sample being produced when the tick fires, and the
    // resampler carries samples across blocks: up to a sample and a half either way.
    let sample = 128.0 / 30.0 / f64::from(SR);
    assert_on_grid(&notes, 1.5 * sample, "loop wrap");
}

#[test]
fn instances_do_not_share_state() {
    let opts = host(SyncMode::Host, Resync::OneBar, RandomMode::Free);
    let len = 40_000;
    let solo = |knob_b: f32| {
        let mut m = machine();
        let mut i = Inputs::default();
        i.knob_b = knob_b;
        m.set_inputs(i);
        render(&mut m, len, || 512, 120.0, 0.0, true, opts).0
    };
    let (want_a, want_b) = (solo(0.2), solo(0.9));
    // The same two, rendered block by block in turn.
    let (mut a, mut b) = (machine(), machine());
    let mut ia = Inputs::default();
    ia.knob_b = 0.2;
    a.set_inputs(ia);
    let mut ib = Inputs::default();
    ib.knob_b = 0.9;
    b.set_inputs(ib);
    let (mut got_a, mut got_b) = (vec![0.0f32; len], vec![0.0f32; len]);
    let mut pos = 0;
    while pos < len {
        let n = 512.min(len - pos);
        for (m, out) in [(&mut a, &mut got_a), (&mut b, &mut got_b)] {
            let ppq = pos as f64 / f64::from(SR) * 2.0;
            let t = Transport {
                playing: true,
                bpm: 120.0,
                ppq_pos: ppq,
                bar_start_ppq: (ppq / 4.0).floor() * 4.0,
                time_sig_num: 4,
                time_sig_den: 4,
            };
            m.set_transport(&t, opts);
            m.process(&mut out[pos..pos + n]);
        }
        pos += n;
    }
    assert!(
        got_a == want_a && got_b == want_b,
        "interleaved instances render as alone"
    );
    assert_ne!(want_a, want_b);
}

#[test]
fn every_supported_sample_rate_plays_in_time() {
    for rate in [
        44_100.0f32,
        48_000.0,
        88_200.0,
        96_000.0,
        176_400.0,
        192_000.0,
    ] {
        let mut m = Machine::new(rate);
        m.set_bank(&test_bank()).expect("valid bank");
        let latency = m.latency_samples();
        assert!((16..=96).contains(&latency), "{rate} Hz: latency {latency}");
        let notes = render_tempo_map(&mut m, rate, 16.0, 1024, |_| 140.0, None);
        assert_eq!(notes.len(), 32, "{rate} Hz: one note per eighth");
        assert_on_grid(&notes, 1e-3, &format!("{rate} Hz"));
        // And it makes sound.
        let mut out = vec![0.0f32; rate as usize / 2];
        m.process(&mut out);
        let peak = out.iter().fold(0.0f32, |p, s| p.max(s.abs()));
        assert!(
            peak > 0.01 && out.iter().all(|s| s.is_finite()),
            "{rate} Hz: peak {peak}"
        );
    }
}

/// Firmware pad state after rendering `blocks` blocks of 512.
fn pads_after(m: &mut Machine, blocks: usize) -> u8 {
    let opts = host(SyncMode::Host, Resync::OneBar, RandomMode::Locked);
    let mut snap = UiSnapshot::default();
    for _ in 0..blocks {
        render(m, 512, || 512, 120.0, 0.0, true, opts);
    }
    m.snapshot(&mut snap);
    snap.pads
}

#[test]
fn a_held_note_holds_its_pad_while_the_host_resends_the_pad_notes() {
    let mut m = machine();
    pads_after(&mut m, 40);
    m.note(38, 100);
    for _ in 0..20 {
        // The plugin passes the saved pad notes on every block.
        m.set_pad_notes(NOTES);
        assert_eq!(pads_after(&mut m, 1), 0b10);
    }
    m.note(38, 0);
    assert_eq!(pads_after(&mut m, 2), 0);
}

#[test]
fn changing_the_pad_notes_releases_held_pads() {
    let mut m = machine();
    pads_after(&mut m, 40);
    m.note(36, 100);
    assert_eq!(pads_after(&mut m, 2), 0b1);
    m.set_pad_notes([60, 61, 62, 63, 64, 65, 66, 67]);
    assert_eq!(pads_after(&mut m, 2), 0);
    m.note(36, 100);
    assert_eq!(pads_after(&mut m, 2), 0, "36 is no longer a pad");
    m.note(67, 100);
    assert_eq!(pads_after(&mut m, 2), 0b1000_0000);
    m.all_notes_off();
    assert_eq!(pads_after(&mut m, 2), 0);
}

#[test]
fn trigger_out_sends_the_chosen_note_on_and_off() {
    let opts = host(SyncMode::Host, Resync::OneBar, RandomMode::Locked);
    let mut m = machine();
    m.set_trigger_note(Some(0xff));
    let len = SR as usize * 4;
    let mut out = vec![0.0f32; 512];
    let mut events = Vec::new();
    let mut pos = 0usize;
    while pos < len {
        let ppq = pos as f64 / f64::from(SR) * 2.0;
        let t = Transport {
            playing: true,
            bpm: 120.0,
            ppq_pos: ppq,
            bar_start_ppq: (ppq / 4.0).floor() * 4.0,
            time_sig_num: 4,
            time_sig_den: 4,
        };
        m.set_transport(&t, opts);
        m.process_with_midi(&mut out, &mut |e: MidiOut| {
            if e.data1 == 0x7f {
                events.push((pos + e.offset as usize, e.status, e.data2));
            }
        });
        pos += 512;
    }
    assert!(events.len() >= 4, "trigger edges: {events:?}");
    // Alternating on (velocity 100) and off, in time order, masked to a 7-bit note.
    for pair in events.windows(2) {
        assert!(pair[0].0 <= pair[1].0);
        assert_ne!(pair[0].1, pair[1].1, "on and off alternate");
    }
    for &(_, status, velocity) in &events {
        match status {
            0x90 => assert_eq!(velocity, 100),
            0x80 => assert_eq!(velocity, 0),
            s => panic!("status {s:#x}"),
        }
    }

    m.set_trigger_note(None);
    let mut more = 0;
    m.process_with_midi(&mut out, &mut |e: MidiOut| {
        more += usize::from(e.data1 == 0x7f);
    });
    assert_eq!(more, 0, "off sends nothing");
}

#[test]
fn an_invalid_or_oversized_bank_is_refused_and_the_old_one_kept() {
    use digicore_machine::BankError;
    let mut m = machine();
    let mut snap = UiSnapshot::default();
    m.snapshot(&mut snap);
    let count = snap.sample_count;
    assert!(count > 0);

    assert_eq!(m.set_bank(&[0x12; 4096]), Err(BankError::Invalid));
    assert_eq!(BankError::Invalid.to_string(), "not a valid digicore bank");
    let huge = vec![0xff; 32 * 1024 * 1024];
    assert_eq!(m.set_bank(&huge), Err(BankError::TooLarge));
    assert!(BankError::TooLarge.to_string().contains("larger"));

    m.snapshot(&mut snap);
    assert_eq!(snap.sample_count, count, "the bank in use is kept");
}

#[test]
fn reports_its_rate_and_counts_ticks() {
    let mut m = Machine::new(48_000.0);
    assert!((m.sample_rate() - 48_000.0).abs() < f32::EPSILON);
    let before = m.tick();
    let mut out = vec![0.0f32; 4800];
    m.process(&mut out);
    // 0.1 s of the 121 093.75 Hz carrier, give or take the resampler's phase.
    let ticks = m.tick() - before;
    assert!((12_000..=12_220).contains(&ticks), "{ticks}");
    assert!(Machine::default().sample_rate() > 0.0);
}

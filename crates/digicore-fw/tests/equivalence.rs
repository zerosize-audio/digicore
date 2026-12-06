//! The Rust port against the upstream C++ firmware (digicore-oracle), tick by tick: every PWM
//! level, every GPIO output after each control-loop iteration, the RGB LED, every USB MIDI byte,
//! the settings page and the internal state every 1024 ticks.
//!
//! The long runs are `#[ignore]`d; run them with
//! `cargo test -p digicore-fw --test equivalence -- --ignored`.
#![cfg(unix)]

mod common;

use common::{Fuzz, Pair, test_bank};
use digicore_oracle::Oracle;

#[test]
fn tables_match_compiled_c() {
    let o = Oracle::new();
    let curves = [
        &digicore_fw::tables::EASE_DISTORTION,
        &digicore_fw::tables::EASE_FILTER_FC,
        &digicore_fw::tables::EASE_PROBABILITY_DIRECTION,
        &digicore_fw::tables::EASE_PROBABILITY_GATE,
        &digicore_fw::tables::EASE_PROBABILITY_JUMP,
        &digicore_fw::tables::EASE_PROBABILITY_RETRIG,
        &digicore_fw::tables::EASE_PROBABILITY_TUNNEL,
    ];
    for (which, curve) in curves.iter().enumerate() {
        for v in 0..=u16::MAX {
            assert_eq!(
                digicore_fw::tables::ease(curve, v),
                o.ease(which as u32, v),
                "curve {which} at {v}"
            );
        }
    }
}

#[test]
fn lpf_matches_compiled_c() {
    let mut o = Oracle::new();
    let mut lpf = digicore_fw::Lpf::default();
    let mut f = Fuzz(7);
    for i in 0..200_000 {
        // Cutoffs include negatives and values past the byte range, as the ISR can pass.
        let fc = (f.below(400) as i32) - 200;
        let fc = if i % 1000 < 500 {
            fc.rem_euclid(46)
        } else {
            fc
        };
        let x = f.below(256) as i32;
        assert_eq!(
            lpf.filter_lpf(x, fc, 0),
            o.filter_lpf(x, fc, 0),
            "step {i}, f {fc}"
        );
        let s = o.filter_state();
        assert_eq!([lpf.x1, lpf.x2, lpf.y1, lpf.y2], s);
    }
}

#[test]
fn randint_matches_compiled_c() {
    let mut o = Oracle::new();
    let mut r = digicore_fw::NewlibRand::default();
    let mut f = Fuzz(11);
    for _ in 0..100_000 {
        let min = f.below(300) as i32 - 50;
        let max = min + f.below(300) as i32;
        assert_eq!(r.randint(min, max), o.randint(min, max));
    }
    assert_eq!(r.state(), o.rand_state());
}

#[test]
fn boot_and_idle_without_bank() {
    let mut p = Pair::boot(None, None, [2048; 3], 0);
    p.run(100_000);
    p.finish();
}

#[test]
fn boot_and_idle_with_bank() {
    let bank = test_bank();
    let mut p = Pair::boot(Some(&bank), None, [2048; 3], 0);
    p.run(250_000);
    p.finish();
    assert!(
        p.beats_heard >= 10,
        "the slices played ({} note-ons)",
        p.beats_heard
    );
}

#[test]
fn pads_held_at_power_up() {
    let bank = test_bank();
    let mut p = Pair::boot(Some(&bank), None, [100, 4000, 0], 0b1001_0110);
    p.run(30_000);
    p.set_pads(0);
    p.run(30_000);
    p.finish();
}

/// Hold `pads` for `hold` ticks, then release and wait `gap` ticks.
fn press(p: &mut Pair, pads: u8, hold: u64, gap: u64) {
    p.set_pads(pads);
    p.run(hold);
    p.set_pads(0);
    p.run(gap);
}

/// Waits out the knob startup window after a selector change: the selector reading has to
/// settle first, then knobs A and B ignore 400 reads of 16 iterations of 7 ticks.
const SETTLE: u64 = 60_000;

/// Every selector function, pads, two-pad retriggers, the three key combos, the sequencer and
/// save/load, in one scripted session.
#[allow(clippy::too_many_lines)]
fn scripted_session(p: &mut Pair) {
    // Selector 1: sample and break.
    p.run(SETTLE);
    p.set_knob(1, 2000); // sample 2 of 3
    p.run(20_000);
    p.set_knob(2, 3300); // break: eased probabilities and distortion
    p.run(60_000);
    p.set_knob(2, 3900);
    p.run(60_000);
    p.set_knob(2, 0);
    p.run(10_000);
    p.set_knob(1, 0);
    p.run(20_000);

    // Single pads, then two-pad retriggers with each second pad.
    for pad in 0..8u8 {
        press(p, 1 << pad, 9_000, 3_000);
    }
    for second in [1u8, 3, 5, 7, 0, 6] {
        p.set_pads(1 << 2);
        p.run(4_000);
        p.set_pads((1 << 2) | (1 << second));
        p.run(14_000);
        p.set_pads(0);
        p.run(6_000);
    }

    // Key combos: lock clock on/off, reset fx, stop, start.
    press(p, 0b0110_0110, 6_000, 20_000);
    press(p, 0b0110_0110, 6_000, 20_000);
    press(p, 0b1100_0011, 6_000, 10_000);
    press(p, 0b1001_1001, 6_000, 20_000);
    press(p, 0b1001_1001, 6_000, 20_000);

    // Selector 2: filter sweep and timestretch on/off.
    p.set_selector(1);
    p.run(SETTLE);
    for v in [4095u16, 3000, 2000, 1000, 400, 0, 2600] {
        p.set_knob(1, v);
        p.run(8_000);
    }
    p.set_knob(2, 3500); // stretch on
    p.run(40_000);
    press(p, 1 << 4, 8_000, 4_000); // pads while stretched reset retriggers
    p.set_knob(2, 2000);
    p.run(30_000);
    p.set_knob(2, 0); // stretch off
    p.run(20_000);
    p.set_knob(1, 4095); // filter bypass
    p.run(5_000);

    // Selector 3: gate length and gate probability.
    p.set_selector(2);
    p.run(SETTLE);
    p.set_knob(1, 1500);
    p.run(20_000);
    p.set_knob(2, 3000);
    p.run(40_000);
    p.set_knob(1, 3900);
    p.set_knob(2, 0);
    p.run(10_000);

    // Selector 4: jump and retrigger probabilities.
    p.set_selector(3);
    p.run(SETTLE);
    p.set_knob(1, 3000);
    p.run(5_000);
    p.set_knob(2, 3000);
    p.run(60_000);
    p.set_knob(1, 0);
    p.set_knob(2, 0);
    p.run(20_000);

    // Selector 5: tunnel and reverse probabilities.
    p.set_selector(4);
    p.run(SETTLE);
    p.set_knob(1, 3500);
    p.set_knob(2, 3000);
    p.run(60_000);
    p.set_knob(1, 0);
    p.set_knob(2, 0);
    p.run(10_000);

    // Selector 6: record a few pads, play them back, clear.
    p.set_selector(5);
    p.run(SETTLE);
    p.set_knob(1, 4000); // record
    p.run(5_000);
    for pad in [0u8, 3, 3, 6] {
        press(p, 1 << pad, 5_000, 1_000);
    }
    p.set_knob(1, 2000); // stop recording
    p.run(3_000);
    assert!(p.fw.view().seq_len > 0, "the sequencer recorded");
    p.set_knob(2, 3000); // play
    p.run(40_000);
    assert!(p.fw.view().seq_playing, "the sequencer plays");
    p.set_knob(2, 0); // stop
    p.run(5_000);

    // Selector 8: volume/fold and tempo.
    p.set_selector(7);
    p.run(SETTLE);
    for v in [500u16, 1500, 2500, 3500, 4095, 2500] {
        p.set_knob(1, v);
        p.run(8_000);
    }
    for v in [0u16, 1000, 2500, 4095, 1700] {
        p.set_knob(2, v);
        p.run(15_000);
    }

    // Selector 7: save (after 64000 loop iterations), change something, load it back.
    p.set_selector(6);
    p.run(SETTLE);
    p.set_knob(1, 3000); // save requested
    let save_at = (64_000 + 32_000 + 500) * common::LOOP_TICKS;
    p.run_until(save_at.max(p.tick + 32_500 * common::LOOP_TICKS));
    assert_eq!(p.fw.settings_serial(), 1, "the settings were saved");
    let saved_bpm = p.fw.view().internal_bpm;
    p.set_selector(7);
    p.run(SETTLE);
    p.set_knob(2, 300); // tempo change
    p.run(10_000);
    assert_ne!(p.fw.view().internal_bpm, saved_bpm);
    p.set_selector(6);
    p.run(SETTLE);
    p.set_knob(2, 4095); // load
    p.run(30_000);
    assert_eq!(
        p.fw.view().internal_bpm,
        saved_bpm,
        "the saved tempo came back"
    );
}

#[test]
fn scripted_session_matches() {
    let bank = test_bank();
    let mut p = Pair::boot(Some(&bank), None, [common::selector_raw(0), 4095, 4095], 0);
    scripted_session(&mut p);
    p.finish();
    assert!(
        p.fw.settings_page()[255] == 1,
        "the session saved its settings"
    );
    eprintln!("scripted session: {} ticks compared", p.tick);
}

/// Random inputs: knob jumps (selector included), pad holds and combos at random intervals.
fn fuzz(seed: u64, ticks: u64, bank: &[u8], settings: Option<&[u8; 256]>) -> Pair {
    let mut f = Fuzz(seed);
    let adc = [
        common::selector_raw(f.below(8) as u8),
        f.below(4096) as u16,
        f.below(4096) as u16,
    ];
    let mut p = Pair::boot(Some(bank), settings, adc, 0);
    while p.tick < ticks {
        match f.below(10) {
            0 => {
                let pos = f.below(8) as u8;
                p.set_selector(pos);
            }
            1..=3 => {
                let which = 1 + f.below(2) as usize;
                // Full knob travel, avoiding raw 0 on the selector (undefined upstream).
                p.set_adc(which, f.below(4096) as u16);
            }
            4..=6 => {
                let pads = match f.below(6) {
                    0 => 0b0110_0110,
                    1 => 0b1100_0011,
                    2 => 0b1001_1001,
                    3 | 4 => 1 << f.below(8),
                    _ => (1 << f.below(8)) | (1 << f.below(8)),
                };
                p.set_pads(pads);
            }
            _ => p.set_pads(0),
        }
        let wait = 500 + f.below(30_000);
        p.run(wait.min(ticks - p.tick));
    }
    p.finish();
    p
}

#[test]
fn fuzz_short() {
    let bank = test_bank();
    for seed in 1..=8 {
        let p = fuzz(seed, 400_000, &bank, None);
        eprintln!(
            "seed {seed}: {} ticks, {} note-ons, {} midi",
            p.tick, p.beats_heard, p.midi_messages
        );
        assert!(p.beats_heard > 0);
    }
}

#[test]
#[ignore = "long: 12 million ticks"]
fn fuzz_long() {
    let bank = test_bank();
    let mut total = 0;
    for seed in 100..112 {
        let p = fuzz(seed, 1_000_000, &bank, None);
        total += p.tick;
    }
    eprintln!("fuzz: {total} ticks compared");
}

#[test]
#[ignore = "long: 1000 fuzz runs, 200 million ticks (CI runs it in release)"]
fn fuzz_thousand() {
    let bank = test_bank();
    let mut total = 0;
    for seed in 1_000..2_000 {
        let p = fuzz(seed, 200_000, &bank, None);
        total += p.tick;
    }
    eprintln!("fuzz: 1000 runs, {total} ticks compared");
}

#[test]
fn loads_saved_settings_at_boot() {
    let bank = test_bank();
    // A page as the firmware writes it: volume 3500 (fold), bpm 140, sample 1, gate 900,
    // probabilities, clock mode, ppqn, a 4-step sequence playing, the markers.
    let mut page = [0u8; 256];
    page[0..2].copy_from_slice(&3500u16.to_be_bytes());
    page[2..4].copy_from_slice(&140u16.to_be_bytes());
    page[5] = 1;
    page[6..8].copy_from_slice(&900u16.to_be_bytes());
    page[8] = 40;
    page[9] = 60;
    page[10] = 80;
    page[11] = 30;
    page[12] = 20;
    page[13] = 0;
    page[14] = 4;
    page[98] = 4;
    page[99] = 1;
    page[100..104].copy_from_slice(&[0, 5, 2, 7]);
    page[252..256].copy_from_slice(&[4, 3, 2, 1]);
    let mut p = Pair::boot(Some(&bank), Some(&page), [2048; 3], 0);
    p.run(220_000);
    p.finish();
}

#[test]
fn empty_and_single_sample_banks() {
    let empty = common::bank_blob(&[]);
    let mut p = Pair::boot(Some(&empty), None, [2048; 3], 0);
    p.run(30_000);
    p.finish();
    let one = common::bank_blob(&[common::synth_sample("solo", 174, 8, 9)]);
    let mut p = Pair::boot(Some(&one), None, [common::selector_raw(0), 0, 4095], 0);
    p.run(60_000);
    p.set_knob(1, 4095);
    p.set_pads(0b11);
    p.run(30_000);
    p.finish();
}

#[test]
fn bank_rescan_while_running() {
    let bank = test_bank();
    let mut p = Pair::boot(None, None, [2048; 3], 0);
    p.run(20_000);
    // A bank upload while running: both re-read the header and keep the old slice timing
    // until the next sample change.
    let _ = p.fw.rescan_bank(bank.clone().into_boxed_slice());
    p.oracle.load_bank(&bank);
    p.oracle.bank_rescan();
    p.run(100_000);
    p.finish();
}

#[test]
#[ignore = "long: 128 samples, 2 million ticks"]
fn many_samples() {
    let samples: Vec<_> = (0..128)
        .map(|i| common::synth_sample("s", 90 + (i % 7) as u16 * 20, 1 + (i % 4) as u16, i))
        .collect();
    let bank = common::bank_blob(&samples);
    let p = fuzz(77, 2_000_000, &bank, None);
    assert!(p.beats_heard > 0);
}

#[test]
#[should_panic(expected = "diverged")]
fn a_perturbed_port_is_caught() {
    let bank = test_bank();
    let mut p = Pair::boot(Some(&bank), None, [common::selector_raw(3), 3500, 3500], 0);
    p.run(70_000);
    let state = p.fw.rng().state();
    p.fw.rng_mut().set_state(state ^ 1);
    p.run(400_000);
}

//! Shared helpers for the oracle equivalence tests: a synthetic bank and a lock-step runner.
#![allow(dead_code, clippy::cast_precision_loss)]

use digicore_fw::{Firmware, VirtualIo};
use digicore_oracle::{Oracle, STATE_FIELDS};

/// Control-loop iteration every this many carrier ticks, after the ISR (as the machine runs it).
pub const LOOP_TICKS: u64 = 7;

/// `time_us_32()` at a carrier tick of exactly 121 093.75 Hz.
pub fn time_us_at_tick(tick: u64) -> u32 {
    (u128::from(tick) * 4_000_000 / 484_375) as u32
}

/// Raw ADC value for a selector position 0..=7 (centre of its range).
pub fn selector_raw(pos: u8) -> u16 {
    4095 - ((f64::from(pos) + 0.5) / 8.0 * 4095.0).round() as u16
}

/// Raw ADC value for a knob `Value()` 0..=4095.
pub fn knob_raw(value: u16) -> u16 {
    4095 - value.min(4095)
}

/// One synthetic sample for the test bank.
pub struct TestSample {
    pub name: &'static str,
    pub bpm: u16,
    pub beats: u16,
    pub pcm: Vec<u8>,
}

/// Deterministic test audio: decaying saw/noise hits on every eighth, silence between some of
/// them (so the noise gate and silence handling are exercised), full-scale peaks.
pub fn synth_sample(name: &'static str, bpm: u16, beats: u16, seed: u32) -> TestSample {
    let frames = (24_000.0 * 60.0 / f64::from(bpm) * f64::from(beats)) as usize;
    let eighth = frames / (usize::from(beats) * 2);
    let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    let mut pcm = Vec::with_capacity(frames);
    for i in 0..frames {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let slice = i / eighth.max(1);
        let pos = i % eighth.max(1);
        let env = 1.0 - (pos as f64 / eighth as f64);
        let v = if (slice + seed as usize) % 5 == 3 && pos > eighth / 3 {
            0.0
        } else {
            let saw = ((pos * (3 + slice % 7)) % 97) as f64 / 48.5 - 1.0;
            let noise = f64::from(x >> 24) / 127.5 - 1.0;
            env * (0.7 * saw + 0.3 * noise)
        };
        pcm.push((128.0 + v * 127.0).round().clamp(0.0, 255.0) as u8);
    }
    TestSample {
        name,
        bpm,
        beats,
        pcm,
    }
}

/// A hardware bank blob (layout of upstream `web/src/bank.ts` / `PikoAudioBank.h`).
pub fn bank_blob(samples: &[TestSample]) -> Vec<u8> {
    const HEADER: usize = 12_288;
    let audio: usize = samples.iter().map(|s| s.pcm.len()).sum();
    let mut blob = vec![0u8; HEADER + audio];
    let put32 = |b: &mut [u8], at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put32(&mut blob, 0, 0x4f4b_4950);
    put32(&mut blob, 4, 2);
    put32(&mut blob, 8, HEADER as u32);
    put32(&mut blob, 12, 24_000);
    put32(&mut blob, 16, samples.len() as u32);
    put32(&mut blob, 20, audio as u32);
    put32(
        &mut blob,
        24,
        (16 * 1024 * 1024 - 512 * 1024 - HEADER) as u32,
    );
    let mut offset = 0usize;
    for (i, s) in samples.iter().enumerate() {
        let r = 32 + i * 64;
        put32(&mut blob, r, offset as u32);
        put32(&mut blob, r + 4, s.pcm.len() as u32);
        blob[r + 8..r + 10].copy_from_slice(&s.bpm.to_le_bytes());
        blob[r + 10..r + 12].copy_from_slice(&s.beats.to_le_bytes());
        blob[r + 12] = 127;
        let n = s.name.len().min(47);
        blob[r + 14..r + 14 + n].copy_from_slice(&s.name.as_bytes()[..n]);
        blob[HEADER + offset..HEADER + offset + s.pcm.len()].copy_from_slice(&s.pcm);
        offset += s.pcm.len();
    }
    blob
}

/// The default test bank: three samples with different tempi and lengths.
pub fn test_bank() -> Vec<u8> {
    bank_blob(&[
        synth_sample("break-165", 165, 4, 1),
        synth_sample("loop-120", 120, 2, 2),
        synth_sample("odd-97", 97, 3, 3),
    ])
}

/// The Rust port and the oracle in lock step.
pub struct Pair {
    pub fw: Firmware,
    pub io: VirtualIo,
    pub oracle: Oracle,
    pub tick: u64,
    fw_midi: Vec<u8>,
    oracle_midi: Vec<u8>,
    pub midi_messages: u64,
    pub beats_heard: u64,
}

impl Pair {
    /// Both boot with the given flash contents and inputs.
    pub fn boot(
        bank: Option<&[u8]>,
        settings: Option<&[u8; 256]>,
        adc: [u16; 3],
        pads: u8,
    ) -> Self {
        let mut fw = Firmware::new();
        let mut io = VirtualIo::default();
        let mut oracle = Oracle::new();
        if let Some(blob) = bank {
            let _ = fw.install_bank(blob.to_vec().into_boxed_slice());
            oracle.load_bank(blob);
        }
        if let Some(page) = settings {
            fw.write_settings_page(page);
            oracle.write_flash(digicore_oracle::SETTINGS_FLASH_OFFSET, page);
        }
        io.adc = adc;
        io.buttons = pads;
        for (ch, raw) in adc.iter().enumerate() {
            oracle.set_adc(ch as u32, *raw);
        }
        oracle.set_buttons(pads);
        fw.boot(&mut io);
        oracle.boot();
        let pair = Self {
            fw,
            io,
            oracle,
            tick: 0,
            fw_midi: Vec::new(),
            oracle_midi: Vec::new(),
            midi_messages: 0,
            beats_heard: 0,
        };
        pair.compare_state("after boot");
        pair
    }

    pub fn set_adc(&mut self, ch: usize, raw: u16) {
        self.io.adc[ch] = raw;
        self.oracle.set_adc(ch as u32, raw);
    }

    pub fn set_pads(&mut self, pads: u8) {
        self.io.buttons = pads;
        self.oracle.set_buttons(pads);
    }

    pub fn set_selector(&mut self, pos: u8) {
        self.set_adc(0, selector_raw(pos));
    }

    pub fn set_knob(&mut self, which: usize, value: u16) {
        self.set_adc(which, knob_raw(value));
    }

    fn compare_state(&self, at: &str) {
        let a = self.fw.debug_state();
        let b = self.oracle.state();
        if a != b {
            let diffs: Vec<String> = STATE_FIELDS
                .iter()
                .zip(a.iter().zip(b.iter()))
                .filter(|(_, (x, y))| x != y)
                .map(|(name, (x, y))| format!("  {name}: port {x} oracle {y}"))
                .collect();
            panic!(
                "state diverged {at} (tick {}):\n{}",
                self.tick,
                diffs.join("\n")
            );
        }
    }

    /// One carrier tick on both, comparing every output.
    pub fn step(&mut self) {
        let t = time_us_at_tick(self.tick);
        self.io.time_us = t;
        self.oracle.set_time_us(t);
        let level = self.fw.isr(&mut self.io);
        let oracle_pwm = self.oracle.isr();
        if self.io.pwm_level != oracle_pwm || u16::from(level) * 8 != oracle_pwm {
            self.compare_state("at a PWM mismatch");
            panic!(
                "PWM level diverged at tick {}: port {} oracle {}",
                self.tick, self.io.pwm_level, oracle_pwm
            );
        }
        if self.tick.is_multiple_of(LOOP_TICKS) {
            self.fw.loop_iter(&mut self.io);
            self.oracle.loop_iter();
            let (g1, g2) = (self.io.gpio_out, self.oracle.gpio_out());
            if g1 != g2 {
                self.compare_state("at a GPIO mismatch");
                panic!(
                    "GPIO diverged at tick {}: port {g1:#010x} oracle {g2:#010x}",
                    self.tick
                );
            }
            assert_eq!(
                self.io.rgb,
                self.oracle.rgb(),
                "RGB diverged at tick {}",
                self.tick
            );
        }
        if !self.io.midi.is_empty() || self.tick.is_multiple_of(64) {
            for m in self.io.midi.as_slice() {
                self.fw_midi.extend_from_slice(&m.bytes());
                if m.status == 0x90 {
                    self.beats_heard += 1;
                }
            }
            self.midi_messages += self.io.midi.as_slice().len() as u64;
            self.io.midi.clear();
            self.oracle.take_midi(&mut self.oracle_midi);
            assert_eq!(
                self.fw_midi, self.oracle_midi,
                "USB MIDI diverged at tick {}",
                self.tick
            );
            self.fw_midi.clear();
            self.oracle_midi.clear();
        }
        if self.tick.is_multiple_of(1024) {
            self.compare_state("at a periodic check");
            assert_eq!(
                self.fw.settings_page(),
                self.oracle.settings(),
                "settings page diverged at tick {}",
                self.tick
            );
        }
        self.tick += 1;
    }

    pub fn run(&mut self, ticks: u64) {
        for _ in 0..ticks {
            self.step();
        }
    }

    pub fn run_until(&mut self, tick: u64) {
        while self.tick < tick {
            self.step();
        }
    }

    pub fn finish(&mut self) {
        self.compare_state("at the end");
        assert_eq!(self.fw.settings_page(), self.oracle.settings());
    }
}

/// Tiny deterministic generator for fuzzing (xorshift64*).
pub struct Fuzz(pub u64);

impl Fuzz {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

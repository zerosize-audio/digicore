//! digicore machine: the emulated box behind a block-processing API.
//!
//! [`Machine`] runs the firmware port ([`digicore_fw::Firmware`]) one PWM carrier period at a
//! time (the PWM wrap interrupt every tick, a control-loop iteration every [`LOOP_TICKS`]
//! ticks), feeds the PWM levels to the DAC model ([`digicore_dac::Dac`]) and pulls host-rate
//! samples out of it. Around the firmware it adds what a plugin needs: host transport sync,
//! MIDI notes as pads, the firmware's USB MIDI notes as output events, a bank preview player,
//! the pad combos and a snapshot of the visible state.
//!
//! Everything is allocated in [`Machine::new`]; the other methods do not allocate, lock or
//! block, except the ones documented as allocating ([`Machine::set_bank`], [`Machine::reset`]).

pub mod snapshot;
mod sync;

use digicore_dac::{AnalogStage, Dac};
use digicore_fw::{AudioBank, Firmware, SETTINGS_PAGE, VirtualIo};

pub use digicore_dac::DacMode;
pub use digicore_fw::{
    CHANCE_STEPS, FILTER_STEPS, FOLD_STEPS, Offsets, STRETCH_STEPS_Q8, Signals, VOLUME_STEPS,
};
pub use snapshot::{ClockView, SELECTOR_FUNCTIONS, UiSnapshot};
pub use sync::{RandomMode, Resync, SyncMode, SyncOptions, Transport, WhenStopped, locked_seed};

/// The PWM carrier rate as an exact fraction: 248 MHz / 2048 = 484 375 / 4 Hz.
pub const CARRIER_HZ_NUM: u64 = 484_375;
/// Denominator of [`CARRIER_HZ_NUM`].
pub const CARRIER_HZ_DEN: u64 = 4;
/// The PWM carrier rate, Hz.
pub const CARRIER_HZ: f64 = 121_093.75;

/// Carrier ticks per control-loop iteration (the firmware's main loop runs at about 17 kHz).
pub const LOOP_TICKS: u64 = 7;

/// Ticks run at construction and reset before any audio is produced: boot, the settings load
/// at loop iteration 100 and the knobs' start-up window are behind it (1.5 s).
pub const PREROLL_TICKS: u64 = 181_641;

/// Pad combos: three pads go down first, the last one after this many ticks (about 10 ms, a
/// few button scans), all four are held for as long again and then released for
/// [`COMBO_GAP_TICKS`] (about 60 ms).
const COMBO_STAGE_TICKS: u32 = 1_200;
const COMBO_GAP_TICKS: u32 = 7_300;
const COMBO_HOLD_END: u32 = 2 * COMBO_STAGE_TICKS;

/// A bank sample plays at 24 kHz: frames per carrier tick in Q32.
const PREVIEW_INC_Q32: u64 = (24_000u64 << 32) * CARRIER_HZ_DEN / CARRIER_HZ_NUM;

/// Emulated `time_us_32()` at a carrier tick: `floor(tick * 1e6 / 121 093.75)`.
#[must_use]
pub fn time_us_at_tick(tick: u64) -> u64 {
    (u128::from(tick) * 1_000_000 * u128::from(CARRIER_HZ_DEN) / u128::from(CARRIER_HZ_NUM)) as u64
}

/// Raw ADC reading for a knob parameter `v` in 0..=1 (fully clockwise reads 0).
#[must_use]
pub fn knob_raw(v: f32) -> u16 {
    ((1.0 - v.clamp(0.0, 1.0)) * 4095.0).round() as u16
}

/// Raw ADC reading for selector position `k` in 1..=8 (the middle of its range).
#[must_use]
pub fn selector_raw(k: u8) -> u16 {
    let k = f64::from(k.clamp(1, 8));
    4095 - ((k - 0.5) / 8.0 * 4095.0).round() as u16
}

/// The panel controls.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Inputs {
    /// Selector position as printed on the panel, 1..=8.
    pub selector: u8,
    /// Knob A and knob B, 0..=1 (clockwise).
    pub knob_a: f32,
    pub knob_b: f32,
    /// The Filter/Vol pot of the analog output stage, 0..=1.
    pub filter_vol: f32,
    /// Pads held from the editor or by MIDI CC, bit per pad.
    pub pads: u8,
    pub dac_mode: DacMode,
}

impl Default for Inputs {
    fn default() -> Self {
        Self {
            selector: 1,
            knob_a: 0.0,
            knob_b: 0.0,
            filter_vol: 0.7,
            pads: 0,
            dac_mode: DacMode::Pwm,
        }
    }
}

/// A MIDI message the firmware sent, at a sample offset in the current block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiOut {
    pub offset: u32,
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
}

/// What other synths plug into the machine while it renders a block.
pub trait Patchbay {
    /// What to add while this sample is produced. `None` if nothing is plugged in.
    fn offsets(&self, _frame: usize) -> Option<Offsets> {
        None
    }

    /// The firmware after a tick that belongs to this sample. Ask for the signals only if somebody
    /// listens. `trigger` is the trigger output.
    fn hear(&mut self, _frame: usize, _trigger: bool, _signals: impl Fn() -> Signals) {}

    /// The firmware starts (velocity > 0) or ends the note of a slice.
    fn slice(&mut self, _frame: usize, _note: u8, _velocity: u8) {}
}

/// Nothing is plugged in.
impl Patchbay for () {}

/// The firmware's four-pad key combos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combo {
    /// Pads 2+3+6+7: toggle lock clock.
    LockClock,
    /// Pads 1+2+7+8: reset the break effects.
    ResetFx,
    /// Pads 1+4+5+8: start/stop.
    StartStop,
}

impl Combo {
    /// The pads (bit per pad) the combo holds.
    #[must_use]
    pub fn mask(self) -> u8 {
        match self {
            Combo::LockClock => 0b0110_0110,
            Combo::ResetFx => 0b1100_0011,
            Combo::StartStop => 0b1001_1001,
        }
    }

    /// The pad pressed last. The firmware checks the combos while it scans the pads one by one
    /// and each check consumes the pads' change flags (main.cpp:1702-1744), so four pads going
    /// down in the same scan only fire the combo whose last-scanned pad no earlier check reads
    /// (lock clock). Pressing a pad that belongs to this combo alone last fires every combo.
    #[must_use]
    pub fn last_pad(self) -> u8 {
        match self {
            Combo::LockClock => 2,
            Combo::ResetFx => 0,
            Combo::StartStop => 3,
        }
    }
}

/// Requests from the editor, applied between ticks.
#[derive(Debug)]
pub enum Command {
    /// Replace the bank with this hardware blob.
    SetBank(Box<[u8]>),
    /// Replace the settings page (saved settings and sequencer memory) and load it.
    SetSettings(Box<[u8; SETTINGS_PAGE]>),
    /// Clear the sequencer memory.
    ClearSequencer,
    /// Preview a bank sample (raw, at its own speed) instead of the firmware's output, or stop.
    Preview(Option<u16>),
    /// Hold a combo's pads long enough for the firmware to see it, then release.
    Combo(Combo),
    /// Jump to a bank sample, as selector 1 / knob A does.
    SelectSample(u16),
    /// Set BREAK as selector 1 / knob B does, 0..=4095.
    SetBreak(u16),
}

/// Buffers a [`Command`] let go of; drop them off the audio thread.
#[derive(Debug)]
pub enum Garbage {
    Bank(Box<[u8]>),
    Settings(Box<[u8; SETTINGS_PAGE]>),
}

/// Why [`Machine::set_bank`] refused a blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BankError {
    /// The header is not a valid version-2 bank, or a sample record points outside the audio.
    Invalid,
    /// Larger than the flash area the firmware can address.
    TooLarge,
}

impl std::fmt::Display for BankError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Invalid => "not a valid digicore bank",
            Self::TooLarge => "bank larger than the flash area",
        })
    }
}

impl std::error::Error for BankError {}

#[derive(Debug, Clone, Copy)]
struct ComboRun {
    combo: Combo,
    /// Ticks into the run.
    at: u32,
}

#[derive(Debug, Clone, Copy)]
struct Preview {
    sample: u32,
    frames: u32,
    pos_q32: u64,
}

/// Time constant of the declicker, in seconds.
const DECLICK_S: f32 = 0.002;

/// One emulated unit. Every plugin instance owns its own.
#[derive(Debug)]
pub struct Machine {
    fw: Box<Firmware>,
    io: VirtualIo,
    dac: Dac,
    host_rate: f32,
    /// Carrier ticks since boot.
    tick: u64,
    inputs: Inputs,
    midi_pads: u8,
    pad_notes: [u8; 8],
    combos: [Option<Combo>; 4],
    combo: Option<ComboRun>,
    preview: Option<Preview>,
    sync: sync::HostSync,
    options: SyncOptions,
    carry: Option<f32>,
    peak: f32,
    led_on: [u32; 8],
    led_frames: u32,
    trigger_note: Option<u8>,
    trigger: bool,
    /// Declicker: a hard cut (relocation, mute, clock source change) is armed here and its step
    /// turned into an offset that decays over a couple of milliseconds.
    declick_armed: bool,
    declick: f32,
    declick_coef: f32,
    last_out: f32,
}

impl Default for Machine {
    fn default() -> Self {
        Self::new(44_100.0)
    }
}

impl Machine {
    /// A booted machine at host rate `host_rate` (44.1-192 kHz), empty bank, erased settings,
    /// with the pre-roll done. Allocates.
    #[must_use]
    pub fn new(host_rate: f32) -> Self {
        let host_rate = if host_rate.is_finite() && host_rate > 0.0 {
            host_rate
        } else {
            44_100.0
        };
        let mut machine = Self {
            fw: Box::new(Firmware::new()),
            io: VirtualIo::default(),
            dac: Dac::new(f64::from(host_rate), AnalogStage::default()),
            host_rate,
            tick: 0,
            inputs: Inputs::default(),
            midi_pads: 0,
            pad_notes: digicore_fw::DEFAULT_MIDI_NOTES,
            combos: [None; 4],
            combo: None,
            preview: None,
            sync: sync::HostSync::default(),
            options: SyncOptions::default(),
            carry: None,
            peak: 0.0,
            led_on: [0; 8],
            led_frames: 0,
            trigger_note: None,
            trigger: false,
            declick_armed: false,
            declick: 0.0,
            declick_coef: (-1.0 / (DECLICK_S * host_rate)).exp(),
            last_out: 0.0,
        };
        machine.power_on();
        machine
    }

    #[must_use]
    pub fn sample_rate(&self) -> f32 {
        self.host_rate
    }

    /// Boots the firmware with the current flash contents and runs the pre-roll.
    fn power_on(&mut self) {
        self.tick = 0;
        self.io = VirtualIo::default();
        self.apply_inputs();
        self.io.buttons = 0;
        self.fw.boot(&mut self.io);
        for _ in 0..PREROLL_TICKS {
            self.step();
            self.io.midi.clear();
        }
        self.dac.reset();
        self.carry = None;
        self.peak = 0.0;
        self.led_on = [0; 8];
        self.led_frames = 0;
    }

    /// Power-cycles the box: a fresh firmware with the same bank and settings page, booted and
    /// pre-rolled. The host transport is taken again from the next
    /// [`Machine::set_transport`]. Allocates the firmware state.
    pub fn reset(&mut self) {
        let blob = self.fw.install_bank(Box::default());
        let page = self.fw.settings_page();
        let mut fw = Box::new(Firmware::new());
        let _ = fw.install_bank(blob);
        if page.iter().any(|&b| b != 0xff) {
            fw.write_settings_page(&page);
        }
        self.fw = fw;
        self.sync = sync::HostSync::default();
        self.combo = None;
        self.combos = [None; 4];
        self.preview = None;
        self.midi_pads = 0;
        self.declick_armed = false;
        self.declick = 0.0;
        self.last_out = 0.0;
        self.power_on();
    }

    /// Host samples of delay from the DAC model, to report to the host.
    #[must_use]
    pub fn latency_samples(&self) -> u32 {
        self.dac.latency_samples()
    }

    /// The firmware (read-only), for inspection and tests.
    #[must_use]
    pub fn firmware(&self) -> &Firmware {
        &self.fw
    }

    /// Carrier ticks since boot (the pre-roll included).
    #[must_use]
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Validates and installs a bank blob; the firmware re-reads it at once. Allocates.
    ///
    /// # Errors
    /// [`BankError`] if the blob is not a bank the firmware would accept; the old bank stays.
    pub fn set_bank(&mut self, blob: &[u8]) -> Result<(), BankError> {
        if blob.len() > (digicore_fw::FLASH_TOTAL_BYTES - digicore_fw::AUDIO_FLASH_OFFSET) as usize
        {
            return Err(BankError::TooLarge);
        }
        let mut check = AudioBank::default();
        let _ = check.replace_blob(blob.into());
        check.init();
        if !check.valid() {
            return Err(BankError::Invalid);
        }
        let _ = self.swap_bank(check.replace_blob(Box::default()));
        Ok(())
    }

    /// Installs a bank blob without validation (an invalid one leaves the box with no samples)
    /// and returns the previous one. Real-time safe.
    pub fn swap_bank(&mut self, blob: Box<[u8]>) -> Box<[u8]> {
        self.preview = None;
        self.fw.install_bank(blob)
    }

    /// The settings page as last saved (by the firmware or [`Machine::set_settings`]).
    #[must_use]
    pub fn settings(&self) -> [u8; SETTINGS_PAGE] {
        self.fw.settings_page()
    }

    /// Writes the settings page and has the firmware load it on its next loop iteration.
    pub fn set_settings(&mut self, page: &[u8; SETTINGS_PAGE]) {
        self.fw.write_settings_page(page);
        self.fw.request_load();
    }

    /// Sets the panel controls; the firmware sees them from the next tick.
    pub fn set_inputs(&mut self, inputs: Inputs) {
        self.inputs = inputs;
        self.apply_inputs();
    }

    #[must_use]
    pub fn inputs(&self) -> Inputs {
        self.inputs
    }

    fn apply_inputs(&mut self) {
        let i = &self.inputs;
        self.io.adc = [
            selector_raw(i.selector),
            knob_raw(i.knob_a),
            knob_raw(i.knob_b),
        ];
        self.dac.set_mode(i.dac_mode);
        self.dac.set_filter_vol(i.filter_vol);
    }

    /// Moves the Filter/Vol pot alone, until the next [`Machine::set_inputs`]. The inputs keep what
    /// they were set to.
    pub fn move_filter_vol(&mut self, x: f32) {
        self.dac.set_filter_vol(x);
    }

    /// MIDI notes for pads 1-8 (default 36 38 40 41 43 45 47 48). Changing them releases the
    /// pads held by MIDI; setting the same notes again (as a host does every block) keeps them.
    pub fn set_pad_notes(&mut self, notes: [u8; 8]) {
        if notes != self.pad_notes {
            self.pad_notes = notes;
            self.midi_pads = 0;
        }
    }

    /// A MIDI note on (velocity > 0) or off: holds or releases the pads mapped to it.
    pub fn note(&mut self, note: u8, velocity: u8) {
        for (pad, &n) in self.pad_notes.iter().enumerate() {
            if n == note {
                if velocity > 0 {
                    self.midi_pads |= 1 << pad;
                } else {
                    self.midi_pads &= !(1 << pad);
                }
            }
        }
    }

    /// Sends the trigger output as this MIDI note (on at the rising edge, off at the falling
    /// edge), or nothing with `None`.
    pub fn set_trigger_note(&mut self, note: Option<u8>) {
        self.trigger_note = note.map(|n| n & 0x7f);
    }

    /// Releases every pad held by MIDI.
    pub fn all_notes_off(&mut self) {
        self.midi_pads = 0;
    }

    /// The host transport at the start of the next block, and how to follow it.
    pub fn set_transport(&mut self, transport: &Transport, options: SyncOptions) {
        self.options = options;
        let a = self.sync.update(self.tick, transport, &options);
        if a.relocate.is_some() || a.mute || a.unmute || a.host_clock.is_some() {
            self.declick_armed = true;
        }
        if let Some(host) = a.host_clock {
            self.fw.set_host_clock(host);
        }
        if self.sync.host_mode() {
            self.fw
                .set_host_bpm_x100((self.sync.bpm() * 100.0).round() as u32);
        }
        if a.unmute {
            self.fw.start_everything();
        }
        if a.mute {
            self.fw.stop_everything();
        }
        if let Some(r) = a.relocate {
            // Restart the DAC too, so that the ticks fall on the same host samples whatever
            // was played before: a render from a song position is then repeatable to the sample.
            self.dac.reset();
            self.carry = None;
            self.fw
                .host_resync(r.eighth as u32, r.frac, r.beat_now, true);
            if options.random == RandomMode::Locked {
                self.reseed(r.eighth);
            }
        }
    }

    fn reseed(&mut self, eighth: i64) {
        let seed = locked_seed(self.options.seed, eighth);
        self.fw.rng_mut().set_state(seed);
    }

    /// Applies an editor command. Returns a buffer to drop elsewhere, if one was let go of.
    pub fn command(&mut self, cmd: Command) -> Option<Garbage> {
        if matches!(cmd, Command::SetBank(_) | Command::Preview(_)) {
            self.declick_armed = true;
        }
        match cmd {
            Command::SetBank(blob) => return Some(Garbage::Bank(self.swap_bank(blob))),
            Command::SetSettings(page) => {
                self.set_settings(&page);
                return Some(Garbage::Settings(page));
            }
            Command::ClearSequencer => self.fw.clear_sequencer(),
            Command::Preview(sample) => self.preview(sample),
            Command::Combo(combo) => self.combo(combo),
            Command::SelectSample(index) => self.fw.select_sample(index),
            Command::SetBreak(knob) => self.fw.set_break(knob),
        }
        None
    }

    /// Plays bank sample `sample` raw (24 kHz, no effects) in place of the firmware's output,
    /// once, or stops a preview with `None`.
    pub fn preview(&mut self, sample: Option<u16>) {
        self.preview = sample.and_then(|s| {
            let bank = self.fw.bank();
            let s = u32::from(s);
            (bank.valid() && s < bank.sample_count()).then(|| Preview {
                sample: s,
                frames: bank.raw_len(s),
                pos_q32: 0,
            })
        });
    }

    #[must_use]
    pub fn previewing(&self) -> bool {
        self.preview.is_some()
    }

    /// Queues a pad combo (up to four wait their turn; more are dropped).
    pub fn combo(&mut self, combo: Combo) {
        if self.combo.is_none() {
            self.combo = Some(ComboRun { combo, at: 0 });
        } else if let Some(slot) = self.combos.iter_mut().find(|c| c.is_none()) {
            *slot = Some(combo);
        }
    }

    fn combo_pads(&mut self) -> u8 {
        let Some(run) = &mut self.combo else {
            return 0;
        };
        let combo = run.combo;
        run.at += 1;
        let pads = if run.at <= COMBO_STAGE_TICKS {
            combo.mask() & !(1 << combo.last_pad())
        } else if run.at <= COMBO_HOLD_END {
            combo.mask()
        } else {
            0
        };
        if run.at >= COMBO_HOLD_END + COMBO_GAP_TICKS {
            self.combo = self.combos[0].map(|combo| ComboRun { combo, at: 0 });
            self.combos.rotate_left(1);
            self.combos[3] = None;
        }
        pads
    }

    /// One carrier tick: host clock, the PWM interrupt, every [`LOOP_TICKS`] a loop iteration.
    /// Returns the level the DAC hears.
    fn step(&mut self) -> u8 {
        while let Some(e) = self.sync.next_beat(self.tick) {
            if let Some(bar) = self.sync.bar_onset(e) {
                if self.options.random == RandomMode::Locked {
                    self.reseed(e);
                }
                if self
                    .options
                    .resync
                    .bars()
                    .is_some_and(|n| bar.rem_euclid(n) == 0)
                {
                    self.fw.host_anchor(e as u32);
                }
            }
            self.fw.host_beat();
        }
        self.io.time_us = time_us_at_tick(self.tick) as u32;
        self.io.buttons = self.inputs.pads | self.midi_pads | self.combo_pads();
        let mut level = self.fw.isr(&mut self.io);
        if self.tick.is_multiple_of(LOOP_TICKS) {
            self.fw.loop_iter(&mut self.io);
            let leds = self.io.leds();
            for (i, on) in self.led_on.iter_mut().enumerate() {
                *on += u32::from((leds >> i) & 1);
            }
            self.led_frames += 1;
        }
        if let Some(p) = &mut self.preview {
            let frame = (p.pos_q32 >> 32) as u32;
            if frame >= p.frames {
                self.preview = None;
            } else {
                level = self.fw.bank().raw_val(p.sample, frame);
                p.pos_q32 += PREVIEW_INC_Q32;
            }
        }
        self.tick += 1;
        level
    }

    /// Runs one carrier tick per entry and stores the PWM level the DAC would hear, bypassing
    /// the DAC (for analysis and tests). MIDI output is discarded.
    pub fn process_levels(&mut self, levels: &mut [u8]) {
        for l in levels {
            *l = self.step();
            self.io.midi.clear();
        }
    }

    /// Renders one block of mono output, discarding the firmware's MIDI output.
    pub fn process(&mut self, out: &mut [f32]) {
        self.process_with_midi(out, &mut |_| {});
    }

    /// Renders one block of mono output; MIDI the firmware sends goes to `midi_out` with the
    /// offset of the sample being produced.
    pub fn process_with_midi(&mut self, out: &mut [f32], midi_out: &mut impl FnMut(MidiOut)) {
        self.process_with(out, midi_out, &mut ());
    }

    /// The same with other synths plugged in. What they add is gone after the block.
    pub fn process_with(
        &mut self,
        out: &mut [f32],
        midi_out: &mut impl FnMut(MidiOut),
        bay: &mut impl Patchbay,
    ) {
        let mut moved = false;
        self.dac.begin_block();
        let mut i = 0;
        if let Some(s) = self.carry.take()
            && let Some(slot) = out.first_mut()
        {
            *slot = s;
            i = 1;
        }
        // A cut armed before this block lands after the sample carried over from the last one.
        let cut_at = self.declick_armed.then_some(i);
        self.declick_armed = false;
        while i < out.len() {
            if let Some(offsets) = bay.offsets(i) {
                self.fw.set_offsets(offsets);
                moved = true;
            }
            let level = self.step();
            if !self.io.midi.is_empty() {
                for m in self.io.midi.as_slice() {
                    midi_out(MidiOut {
                        offset: i as u32,
                        status: m.status,
                        data1: m.data1,
                        data2: m.data2,
                    });
                    let velocity = if m.status & 0xf0 == 0x90 { m.data2 } else { 0 };
                    bay.slice(i, m.data1, velocity);
                }
                self.io.midi.clear();
            }
            let trigger = self.io.trigger();
            bay.hear(i, trigger, || self.fw.signals());
            if trigger != self.trigger {
                self.trigger = trigger;
                if let Some(note) = self.trigger_note {
                    midi_out(MidiOut {
                        offset: i as u32,
                        status: if trigger { 0x90 } else { 0x80 },
                        data1: note,
                        data2: if trigger { 100 } else { 0 },
                    });
                }
            }
            for &s in self.dac.push_period(level).as_slice() {
                if i < out.len() {
                    out[i] = s;
                    i += 1;
                } else {
                    self.carry = Some(s);
                }
            }
        }
        if moved {
            self.fw.set_offsets(Offsets::default());
        }
        self.declick(out, cut_at);
        for s in out.iter() {
            self.peak = self.peak.max(s.abs());
        }
    }

    /// Smooths a hard cut at `cut_at`: the step from the previous output sample becomes an
    /// offset that decays to zero. Otherwise only lets a running offset finish decaying.
    fn declick(&mut self, out: &mut [f32], cut_at: Option<usize>) {
        if out.is_empty() {
            return;
        }
        if cut_at.is_none() && self.declick == 0.0 {
            self.last_out = out[out.len() - 1];
            return;
        }
        for (i, s) in out.iter_mut().enumerate() {
            if cut_at == Some(i) {
                self.declick = self.last_out - *s;
            }
            *s += self.declick;
            self.declick *= self.declick_coef;
            if self.declick.abs() < 1e-6 {
                self.declick = 0.0;
            }
            self.last_out = *s;
        }
    }

    /// Fills `snap` with the visible state and restarts the peak and LED averaging.
    pub fn snapshot(&mut self, snap: &mut UiSnapshot) {
        let v = self.fw.view();
        let frames = self.led_frames.max(1);
        if self.led_frames == 0 {
            let leds = self.io.leds();
            for (i, l) in snap.leds.iter_mut().enumerate() {
                *l = if (leds >> i) & 1 == 1 { 255 } else { 0 };
            }
        } else {
            for (l, on) in snap.leds.iter_mut().zip(self.led_on) {
                *l = (on * 255 / frames) as u8;
            }
        }
        self.led_on = [0; 8];
        self.led_frames = 0;
        snap.beat_led = self.io.beat_led();
        snap.rgb = self.io.rgb;
        snap.selector = v.selector.min(7);
        snap.knob_a = v.knob_a;
        snap.knob_b = v.knob_b;
        snap.sample = v.sample;
        snap.sample_count = v.sample_count;
        snap.sample_selected = v.sample_selected;
        let bank = self.fw.bank();
        if bank.valid() && u32::from(v.sample) < bank.sample_count() {
            let s = bank.sample(u32::from(v.sample));
            snap.sample_name = s.name;
            if let Some(nul) = snap.sample_name.iter().position(|&b| b == 0) {
                snap.sample_name[nul..].fill(0);
            }
        } else {
            snap.sample_name = [0; 48];
        }
        snap.sample_bpm = v.sample_source_bpm;
        snap.slices = v.slices;
        snap.select_beat = v.select_beat;
        snap.filter_fc = v.filter_fc;
        snap.noise_gate_thresh = v.noise_gate_thresh;
        snap.prob_jump = v.probability_jump;
        snap.prob_retrig = v.probability_retrig;
        snap.prob_gate = v.probability_gate;
        snap.prob_direction = v.probability_direction;
        snap.prob_tunnel = v.probability_tunnel;
        snap.distortion = v.distortion;
        snap.volume_reduce = v.volume_reduce;
        snap.stretch_q8 = v.stretch_q8;
        snap.break_amount = v.break_knob;
        snap.seq_recording = v.seq_recording;
        snap.seq_playing = v.seq_playing;
        snap.seq_len = v.seq_len;
        snap.seq_last = v.seq_last;
        snap.seq_mem = *self.fw.sequencer().mem();
        snap.bpm_x100 = v.bpm_x100;
        snap.internal_bpm = v.internal_bpm;
        snap.clock = if self.fw.host_clock() {
            ClockView::Host
        } else {
            ClockView::Internal
        };
        snap.host_playing = self.sync.host_playing();
        (snap.bar, snap.beat) = self.sync.bar_beat(self.tick);
        snap.muted = v.muted;
        snap.lock_clock = v.lock_clock;
        snap.retrig = v.retrig;
        snap.pads = v.pads;
        snap.output_peak = self.peak;
        self.peak = 0.0;
        snap.settings = self.fw.settings_page();
        snap.settings_serial = self.fw.settings_serial();
        snap.previewing = self.preview.is_some();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carrier_time_base_is_exact() {
        assert_eq!(time_us_at_tick(484_375), 4_000_000);
        assert_eq!(time_us_at_tick(0), 0);
        assert_eq!(time_us_at_tick(1), 8);
        assert_eq!(PREROLL_TICKS, (1.5 * CARRIER_HZ).round() as u64);
    }

    #[test]
    fn control_mappings() {
        assert_eq!(knob_raw(0.0), 4095);
        assert_eq!(knob_raw(1.0), 0);
        for k in 1..=8u8 {
            let value = u32::from(4095 - selector_raw(k));
            assert_eq!(value * 8 / 4095, u32::from(k - 1), "selector {k}");
        }
    }
}

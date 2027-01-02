//! Port of upstream `src/main.cpp`: the PWM wrap interrupt (the audio engine), the boot code and
//! one iteration of the control loop.
//!
//! The firmware's globals and the ISR's static locals are fields of [`Firmware`]; `main()`'s
//! locals live in [`LoopState`]. Integer widths and wrap-around follow the C on the RP2040
//! (32-bit `int`, truncation where C assigns to a narrower type). Code that exists only for the
//! USB serial bank loader, the clock-in jack's one-wire MIDI and debug printing is left out;
//! the build has `MIDI_IN_ENABLED=0`, `MIDI_NOTE_KEY=0` and `WS2812_ENABLED=1`.
//!
//! Additions that are not in upstream (host sync, plugin commands) are grouped at the end and
//! marked as such.

mod ext;
mod patchbay;

pub use ext::FirmwareView;
pub use patchbay::{
    CHANCE_STEPS, FILTER_STEPS, FOLD_STEPS, Offsets, STRETCH_STEPS_Q8, Signals, VOLUME_STEPS,
};

use crate::bank::{AudioBank, FLASH_SECTOR_SIZE};
use crate::clock_sync::{ClockEvent, ClockEventType, ClockSource, ClockSync};
use crate::controls::{Button, Knob, LedArray, Sequencer, TriggerOut};
use crate::filter::{LPF_MAX, Lpf};
use crate::io::{
    AUDIO_PIN, BEAT_LED_PIN, LED_PIN_BASE, MidiMessage, RGB_PIN, TRIGGER_PIN, VirtualIo,
};
use crate::queue::SpscQueue;
use crate::rand::NewlibRand;
use crate::tables;

const CLOCK_RATE_HZ: u32 = 248_000_000;
const BPM_SAMPLED: u16 = 165;
const SAMPLES_PER_BEAT: u32 = 4364;
const NUM_RETRIGS: u8 = 19;
const NUM_BUTTONS: u8 = 8;
const NUM_KNOBS: usize = 3;
const DISTORTION_MAX: i32 = 30;
const VOLUME_REDUCE_MAX: u8 = 30;
const HEAD_SHIFT: u32 = 10;
/// `flag_half_time` is never set in this firmware.
const FLAG_HALF_TIME: u32 = 0;
const MAIN_LOOP_HZ: u16 = 4;

/// `FLASH_PAGE_SIZE`: the settings page.
pub const SETTINGS_PAGE: usize = 256;
const SAVE_VOLUME: usize = 0;
const SAVE_BPM: usize = 2;
const SAVE_SAMPLE: usize = 5;
const SAVE_GATE: usize = 6;
const SAVE_PROB_DIRECTION: usize = 8;
const SAVE_PROB_RETRIG: usize = 9;
const SAVE_PROB_JUMP: usize = 10;
const SAVE_PROB_GATE: usize = 11;
const SAVE_PROB_TUNNEL: usize = 12;
const SAVE_CLOCK_INPUT_MODE: usize = 13;
const SAVE_PULSE_PPQN: usize = 14;
const CLOCK_INPUT_CLOCK: u8 = 0;
const CLOCK_INPUT_MIDI: u8 = 1;

const KNOB_MAX: u32 = 4095;
const STRETCH_Q8_ONE: u32 = 256;
const STRETCH_Q8_BYPASS: u32 = (11 * STRETCH_Q8_ONE + 5) / 10;
const STRETCH_Q8_MAX: u32 = 10 * STRETCH_Q8_ONE;
const GRAIN_LENGTH_SAMPLES: u32 = 2048;
const GRAIN_HOP_SAMPLES: u32 = 1024;
const GRAIN_HOP_SHIFT: u32 = 10;
const TIMESTRETCH_PHASE_INC_Q32: u64 = 1 << 32;
const PWM_WRAP: u16 = 2047;
const PWM_LEVEL_SCALE: u16 = (PWM_WRAP + 1) / 256;
const PHASE_ONE: u64 = 1 << 32;

const MIDI_NOTES_AVAILABLE: [u8; 28] = [
    36, 38, 40, 41, 43, 45, 47, 48, 50, 52, 53, 55, 57, 59, 60, 62, 64, 65, 67, 69, 71, 72, 74, 76,
    77, 79, 81, 83,
];

/// The firmware's default MIDI note per pad.
pub const DEFAULT_MIDI_NOTES: [u8; 8] = [36, 38, 40, 41, 43, 45, 47, 48];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TimestretchGrain {
    start_phase_q32: u64,
    phase_inc_q32: u64,
    age: u16,
}

/// `main()`'s locals (main.cpp:1452-1507), alive for as long as the control loop runs.
#[derive(Debug, Clone)]
pub struct LoopState {
    pub clock_ms: u32,
    pub selector_knob: u8,
    ledarray_sel: u16,
    ledarray_sel_debounce: u32,
    ledarray_load: u16,
    ledarray_binary_debounce: u32,
    ledarray_binary: u8,
    debounce_sample: u16,
    debounce_lock_clock: u16,
    pub debounce_saving: u32,
    debounce_led_save: u32,
    debounce_led_sequencer: u8,
    debounce_led_load: u8,
    has_saved: bool,
    do_load: bool,
    first_time: bool,
    has_loaded: bool,
    /// The settings image written on save.
    pub save_data: [u8; SETTINGS_PAGE],
}

impl Default for LoopState {
    fn default() -> Self {
        Self {
            clock_ms: 0,
            selector_knob: 0,
            ledarray_sel: 0,
            ledarray_sel_debounce: 0,
            ledarray_load: 0,
            ledarray_binary_debounce: 0,
            ledarray_binary: 0,
            debounce_sample: 0,
            debounce_lock_clock: 0,
            debounce_saving: 0,
            debounce_led_save: 0,
            debounce_led_sequencer: 0,
            debounce_led_load: 0,
            has_saved: false,
            do_load: false,
            first_time: false,
            has_loaded: false,
            save_data: [0; SETTINGS_PAGE],
        }
    }
}

/// The emulated firmware: all of its state, no I/O of its own.
#[derive(Debug, Clone)]
pub struct Firmware {
    // inputs/outputs
    input_button: [Button; NUM_BUTTONS as usize],
    input_knob: [Knob; NUM_KNOBS],
    ledarray: LedArray,
    output_trigger: TriggerOut,

    // audio tracking
    audio_now: u8,
    playback_phase_q32: u64,
    playback_increment_q32: u64,
    playback_effective_increment_q32: u64,
    pwm_carrier_hz: u32,
    playback_target_bpm_x100: u32,
    do_mute: bool,
    do_mute_debounce: u8,

    // sample tracking
    sample: u16,
    sample_beats: u16,
    sample_source_bpm: u16,
    sample_frames_per_slice: u32,
    sample_change: u16,
    sample_add: u16,
    sample_set: u16,
    phase_sample: [u32; 2],
    phase_retrig: u32,
    phase_head: bool,
    phase_xfade: u32,

    // beat tracking
    select_beat: u16,
    select_beat_freeze: u16,
    direction: [bool; 2],
    base_direction: bool,
    volume_mod: u8,

    // volume/distortion/filter/stretch
    distortion: u8,
    volume_reduce: u8,
    filter_fc: u8,
    filter_q: u8,
    stretch_q8: u32,
    timestretch_applied_q8: u32,
    timestretch_phase_q32: u64,
    timestretch_source_inc_q32: u64,
    timestretch_grains: [TimestretchGrain; 2],
    timestretch_audio_now: u8,
    timestretch_active: bool,
    timestretch_grains_initialized: bool,
    do_lock_clock: bool,

    bpm_set: u16,
    internal_bpm_set: u16,
    beat_num_total: u32,
    beat_onset: bool,
    beat_led: bool,
    btn_reset: bool,
    soft_sync: bool,
    resume_transport_phase: bool,

    probability_jump: u8,
    probability_direction: u8,
    probability_retrig: u8,
    probability_gate: u8,
    probability_tunnel: u8,

    fx_retrig: bool,
    btn_retrig: bool,
    retrig_sel: u8,
    retrig_count: u8,
    retrig_max: u8,
    retrig_filter: u8,
    retrig_filter_change: u8,
    retrig_pitch_change: i8,
    retrig_volume_reduce: u8,
    button_on: u8,
    button_on2: u8,
    button_filter: u8,
    button_filter_on: bool,
    retrig_volume_reduce_change: u8,
    retrig_pitch_up: bool,
    retrig_pitch_down: bool,

    noise_gate_val: u16,
    noise_gate_thresh: u16,
    noise_gate_thresh_use: u16,
    noise_gate_fade: u8,

    sequencer: Sequencer,
    midi_notes_set: [u8; 8],
    clock_input_ittybittymidi: bool,
    pulse_ppqn: u8,

    clock_sync: ClockSync,
    clock_event_queue: SpscQueue<ClockEvent, 32>,

    // static locals of pwm_interrupt_handler()
    timing_check_divider: u16,
    cached_now_us: u32,

    lpf: Lpf,
    rng: NewlibRand,
    bank: AudioBank,
    settings_sector: [u8; FLASH_SECTOR_SIZE as usize],
    settings_serial: u32,
    /// `usb_last_note` of src/PikoRuntime.cpp.
    usb_last_note: i16,
    /// Last BREAK knob value (selector 1, knob B), for display; not in upstream.
    break_knob: u16,
    booted: bool,
    /// What other synths add, and the sample offset that plays now; not in upstream.
    offsets: Offsets,
    sample_moved: i32,
    lp: LoopState,
}

impl Default for Firmware {
    fn default() -> Self {
        Self::new()
    }
}

impl Firmware {
    /// The firmware as loaded, before `main()` runs: global initialisers only, no bank, erased
    /// settings sector.
    #[must_use]
    #[allow(clippy::too_many_lines)] // one line per upstream global
    pub fn new() -> Self {
        Self {
            input_button: [Button::default(); NUM_BUTTONS as usize],
            input_knob: [Knob::default(); NUM_KNOBS],
            ledarray: LedArray::default(),
            output_trigger: TriggerOut::default(),
            audio_now: 0,
            playback_phase_q32: 0,
            playback_increment_q32: 1,
            playback_effective_increment_q32: 1,
            pwm_carrier_hz: 1,
            playback_target_bpm_x100: 16_500,
            do_mute: false,
            do_mute_debounce: 0,
            sample: 0,
            sample_beats: 8,
            sample_source_bpm: BPM_SAMPLED,
            sample_frames_per_slice: SAMPLES_PER_BEAT,
            sample_change: 0,
            sample_add: 0,
            sample_set: 0,
            phase_sample: [0, 0],
            phase_retrig: 0,
            phase_head: false,
            phase_xfade: 0,
            select_beat: 0,
            select_beat_freeze: 0,
            direction: [true, true],
            base_direction: true,
            volume_mod: 0,
            distortion: 0,
            volume_reduce: 0,
            filter_fc: (LPF_MAX + 10) as u8,
            filter_q: 0,
            stretch_q8: STRETCH_Q8_ONE,
            timestretch_applied_q8: STRETCH_Q8_ONE,
            timestretch_phase_q32: 0,
            timestretch_source_inc_q32: TIMESTRETCH_PHASE_INC_Q32,
            timestretch_grains: [
                TimestretchGrain {
                    start_phase_q32: 0,
                    phase_inc_q32: TIMESTRETCH_PHASE_INC_Q32,
                    age: 0,
                },
                TimestretchGrain {
                    start_phase_q32: 0,
                    phase_inc_q32: TIMESTRETCH_PHASE_INC_Q32,
                    age: GRAIN_HOP_SAMPLES as u16,
                },
            ],
            timestretch_audio_now: 128,
            timestretch_active: false,
            timestretch_grains_initialized: false,
            do_lock_clock: false,
            bpm_set: 79,
            internal_bpm_set: 165,
            beat_num_total: 0,
            beat_onset: false,
            beat_led: false,
            btn_reset: false,
            soft_sync: false,
            resume_transport_phase: false,
            probability_jump: 0,
            probability_direction: 0,
            probability_retrig: 0,
            probability_gate: 0,
            probability_tunnel: 0,
            fx_retrig: false,
            btn_retrig: false,
            retrig_sel: 4,
            retrig_count: 0,
            retrig_max: 2,
            retrig_filter: 0,
            retrig_filter_change: 0,
            retrig_pitch_change: 0,
            retrig_volume_reduce: 0,
            button_on: NUM_BUTTONS,
            button_on2: 3,
            button_filter: 0,
            button_filter_on: false,
            retrig_volume_reduce_change: 0,
            retrig_pitch_up: false,
            retrig_pitch_down: false,
            noise_gate_val: 0,
            noise_gate_thresh: 0,
            noise_gate_thresh_use: 0,
            noise_gate_fade: 0,
            sequencer: Sequencer::default(),
            midi_notes_set: DEFAULT_MIDI_NOTES,
            clock_input_ittybittymidi: false,
            pulse_ppqn: 2,
            clock_sync: ClockSync::new(1),
            clock_event_queue: SpscQueue::default(),
            timing_check_divider: 0,
            cached_now_us: 0,
            lpf: Lpf::default(),
            rng: NewlibRand::default(),
            bank: AudioBank::default(),
            settings_sector: [0xff; FLASH_SECTOR_SIZE as usize],
            settings_serial: 0,
            usb_last_note: -1,
            break_knob: 0,
            booted: false,
            offsets: Offsets::default(),
            sample_moved: 0,
            lp: LoopState::default(),
        }
    }

    // ---------------------------------------------------------------------------------------
    // Helpers (main.cpp:236-701)
    // ---------------------------------------------------------------------------------------

    // upstream: src/main.cpp:236
    fn set_audio_pwm_level(io: &mut VirtualIo, level: u8) {
        io.pwm_level = u16::from(level) * PWM_LEVEL_SCALE;
    }

    fn randint(&mut self, min: i32, max: i32) -> i32 {
        self.rng.randint(min, max)
    }

    // upstream: src/main.cpp:247 (always called with the globals and `save_data`)
    fn param_set_break(&mut self, knob_val: u16) {
        if knob_val < 50 {
            self.distortion = 0;
            self.probability_jump = 0;
            self.probability_retrig = 0;
            self.probability_gate = 0;
            self.probability_direction = 0;
            self.probability_tunnel = 0;
        } else {
            self.distortion = (i32::from(tables::ease(&tables::EASE_DISTORTION, knob_val))
                * DISTORTION_MAX
                / 255) as u8;
            self.probability_jump = tables::ease(&tables::EASE_PROBABILITY_JUMP, knob_val);
            self.probability_retrig = tables::ease(&tables::EASE_PROBABILITY_RETRIG, knob_val);
            self.probability_gate = tables::ease(&tables::EASE_PROBABILITY_GATE, knob_val);
            self.probability_direction =
                tables::ease(&tables::EASE_PROBABILITY_DIRECTION, knob_val);
            self.probability_tunnel = tables::ease(&tables::EASE_PROBABILITY_TUNNEL, knob_val);
        }
        let s = &mut self.lp.save_data;
        s[SAVE_PROB_JUMP] = self.probability_jump;
        s[SAVE_PROB_DIRECTION] = self.probability_direction;
        // Upstream stores jump and direction in the retrig and gate slots (main.cpp:271-272).
        s[SAVE_PROB_RETRIG] = self.probability_jump;
        s[SAVE_PROB_GATE] = self.probability_direction;
        s[SAVE_PROB_TUNNEL] = self.probability_tunnel;
        let v = i32::from(self.distortion) * 1095 / DISTORTION_MAX + 3000;
        s[SAVE_VOLUME] = (v >> 8) as u8;
        s[SAVE_VOLUME + 1] = v as u8;
    }

    // upstream: src/main.cpp:280
    fn update_playback_rate(&mut self) {
        self.playback_target_bpm_x100 = self.clock_sync.target_bpm_x100();
        self.playback_increment_q32 = ClockSync::playback_increment_q32(
            self.pwm_carrier_hz,
            self.playback_target_bpm_x100,
            u32::from(self.sample_source_bpm),
        );
        if self.playback_increment_q32 == 0 {
            self.playback_increment_q32 = 1;
        }
        let period_q16 = (1u64 << 48) / self.playback_increment_q32;
        let mut adjusted_period_q16 =
            (period_q16 as i64).wrapping_add(i64::from(self.retrig_pitch_change) * 65_536);
        if adjusted_period_q16 < 1 << 16 {
            adjusted_period_q16 = 1 << 16;
        }
        self.playback_effective_increment_q32 = (1u64 << 48) / adjusted_period_q16 as u64;
        if self.playback_effective_increment_q32 == 0 {
            self.playback_effective_increment_q32 = 1;
        }
    }

    // upstream: src/main.cpp:301
    fn param_set_bpm(&mut self, bpm: u16) {
        if !(30..=360).contains(&bpm) {
            return;
        }
        self.internal_bpm_set = bpm;
        self.clock_sync.set_internal_bpm_x100(u32::from(bpm) * 100);
        self.bpm_set = ((self.clock_sync.target_bpm_x100() + 50) / 100) as u16;
        self.update_playback_rate();
    }

    // upstream: src/main.cpp:314. Upstream writes the global `distortion` in two branches
    // instead of the reference argument; it is only ever called with the globals, so the
    // effect is the same.
    fn param_set_volume(&mut self, knobval: u16) {
        let knobval = i32::from(knobval);
        if knobval < 2000 {
            self.distortion = 0;
            self.volume_reduce =
                ((2000 - knobval) * (i32::from(VOLUME_REDUCE_MAX) + 3) / 2000) as u8;
        } else if knobval > 3000 {
            self.volume_reduce = 0;
            self.distortion = ((knobval - 3000) * DISTORTION_MAX / (4095 - 3000)) as u8;
        } else {
            self.volume_reduce = 0;
            self.distortion = 0;
        }
    }

    // upstream: src/main.cpp:339
    fn retrig_len(&self, index: u8) -> u32 {
        const RETRIG_Q8: [u16; NUM_RETRIGS as usize] = [
            1024, 939, 768, 683, 640, 512, 384, 341, 256, 192, 171, 128, 96, 85, 64, 48, 32, 24, 16,
        ];
        let index = index.min(NUM_RETRIGS - 1);
        let value = self
            .sample_frames_per_slice
            .wrapping_mul(u32::from(RETRIG_Q8[usize::from(index)]))
            .wrapping_add(128)
            >> 8;
        if value > 0 { value } else { 1 }
    }

    // upstream: src/main.cpp:350
    fn clamp_gate_thresh(value: u32) -> u16 {
        if value > 0xffff { 0xffff } else { value as u16 }
    }

    // upstream: src/main.cpp:354
    fn gate_default_thresh(&self) -> u16 {
        Self::clamp_gate_thresh(self.sample_frames_per_slice.wrapping_mul(4))
    }

    // upstream: src/main.cpp:358
    fn gate_scaled_thresh(&self, knob_value: u16, knob_max: u16) -> u16 {
        if knob_max == 0 {
            return 1;
        }
        let scaled_q1000 = u32::from(knob_value) * 1000 / u32::from(knob_max);
        Self::clamp_gate_thresh(self.sample_frames_per_slice.wrapping_mul(scaled_q1000) / 1000)
    }

    // upstream: src/main.cpp:366
    fn refresh_sample_timing(&mut self, sample_index: u16) {
        let idx = u32::from(sample_index);
        self.sample_beats = self.bank.raw_beats(idx) as u16;
        if self.sample_beats == 0 {
            self.sample_beats = 1;
        }
        self.sample_frames_per_slice = self.bank.raw_len(idx) / u32::from(self.sample_beats);
        if self.sample_frames_per_slice == 0 {
            self.sample_frames_per_slice = 1;
        }
        self.sample_source_bpm = self.bank.sample(idx).source_bpm;
        if self.sample_source_bpm == 0 {
            self.sample_source_bpm = BPM_SAMPLED;
        }
        self.update_playback_rate();
    }

    // upstream: src/main.cpp:382
    fn stretch_from_knob_q8(knob: u16) -> u32 {
        let eased_knob = u64::from(knob) * u64::from(knob) * u64::from(knob);
        let eased_max = u64::from(KNOB_MAX) * u64::from(KNOB_MAX) * u64::from(KNOB_MAX);
        let range = u64::from(STRETCH_Q8_MAX - STRETCH_Q8_ONE);
        (u64::from(STRETCH_Q8_ONE) + (eased_knob * range + eased_max / 2) / eased_max) as u32
    }

    // upstream: src/main.cpp:391
    fn set_timestretch_knob(&mut self, knob: u16) {
        self.stretch_q8 = Self::stretch_from_knob_q8(knob);
    }

    // upstream: src/main.cpp:395
    fn wrap_stretch_phase(phase_q32: u64, frame_count: u32) -> u64 {
        if frame_count == 0 {
            return 0;
        }
        phase_q32 % (u64::from(frame_count) << 32)
    }

    // upstream: src/main.cpp:406
    fn subtract_stretch_phase(phase_q32: u64, amount_q32: u64, frame_count: u32) -> u64 {
        if frame_count == 0 {
            return 0;
        }
        let loop_len_q32 = u64::from(frame_count) << 32;
        let amount_q32 = amount_q32 % loop_len_q32;
        if phase_q32 >= amount_q32 {
            return phase_q32 - amount_q32;
        }
        loop_len_q32.wrapping_sub(amount_q32 - phase_q32)
    }

    // upstream: src/main.cpp:421
    fn grain_window(age: u16) -> u32 {
        let age = u32::from(age);
        if age >= GRAIN_LENGTH_SAMPLES {
            return 0;
        }
        if age <= GRAIN_HOP_SAMPLES {
            return age;
        }
        GRAIN_LENGTH_SAMPLES - age
    }

    // upstream: src/main.cpp:431
    fn read_interpolated_stretch_sample(&self, sample_index: u16, phase_q32: u64) -> i16 {
        let idx = u32::from(sample_index);
        let frame_count = self.bank.raw_len(idx);
        let phase_q32 = Self::wrap_stretch_phase(phase_q32, frame_count);
        let frame = (phase_q32 >> 32) as u32;
        let next_frame = if frame.wrapping_add(1) < frame_count {
            frame + 1
        } else {
            0
        };
        let frac = phase_q32 as u32;
        let a = i16::from(self.bank.raw_val(idx, frame)) - 128;
        let b = i16::from(self.bank.raw_val(idx, next_frame)) - 128;
        let diff = i32::from(b) - i32::from(a);
        (i32::from(a) + ((i64::from(diff) * i64::from(frac)) >> 32) as i32) as i16
    }

    // upstream: src/main.cpp:448
    fn invalidate_timestretch_grains(&mut self) {
        self.timestretch_grains_initialized = false;
    }

    // upstream: src/main.cpp:452
    fn initialize_timestretch_grains(&mut self) {
        let frame_count = self.bank.raw_len(u32::from(self.sample));
        self.timestretch_phase_q32 =
            Self::wrap_stretch_phase(self.timestretch_phase_q32, frame_count);
        let previous_grain_offset = u64::from(GRAIN_HOP_SAMPLES) * TIMESTRETCH_PHASE_INC_Q32;
        self.timestretch_grains[0] = TimestretchGrain {
            start_phase_q32: self.timestretch_phase_q32,
            phase_inc_q32: TIMESTRETCH_PHASE_INC_Q32,
            age: 0,
        };
        self.timestretch_grains[1] = TimestretchGrain {
            start_phase_q32: Self::subtract_stretch_phase(
                self.timestretch_phase_q32,
                previous_grain_offset,
                frame_count,
            ),
            phase_inc_q32: TIMESTRETCH_PHASE_INC_Q32,
            age: GRAIN_HOP_SAMPLES as u16,
        };
        self.timestretch_grains_initialized = true;
    }

    // upstream: src/main.cpp:465
    fn advance_timestretch_phase_by(&mut self, increment_q32: u64) {
        self.timestretch_phase_q32 = Self::wrap_stretch_phase(
            self.timestretch_phase_q32.wrapping_add(increment_q32),
            self.bank.raw_len(u32::from(self.sample)),
        );
    }

    // upstream: src/main.cpp:470
    fn accumulate_timestretch_grain(&self, grain: TimestretchGrain, mixed: &mut i32) {
        let weight = Self::grain_window(grain.age);
        if weight == 0 {
            return;
        }
        let grain_phase = grain
            .start_phase_q32
            .wrapping_add(u64::from(grain.age).wrapping_mul(grain.phase_inc_q32));
        *mixed = mixed.wrapping_add(
            i32::from(
                self.read_interpolated_stretch_sample(self.sample, self.read_phase(grain_phase)),
            )
            .wrapping_mul(weight as i32),
        );
    }

    // upstream: src/main.cpp:485
    fn advance_timestretch_grain(grain: &mut TimestretchGrain, timestretch_phase_q32: u64) {
        grain.age = grain.age.wrapping_add(1);
        if u32::from(grain.age) < GRAIN_LENGTH_SAMPLES {
            return;
        }
        grain.start_phase_q32 = timestretch_phase_q32;
        grain.phase_inc_q32 = TIMESTRETCH_PHASE_INC_Q32;
        grain.age = 0;
    }

    // upstream: src/main.cpp:496
    fn render_stretched_sample(&mut self) -> u8 {
        if !self.timestretch_grains_initialized {
            self.initialize_timestretch_grains();
        }
        let mut mixed: i32 = 0;
        self.accumulate_timestretch_grain(self.timestretch_grains[0], &mut mixed);
        self.accumulate_timestretch_grain(self.timestretch_grains[1], &mut mixed);

        self.advance_timestretch_phase_by(self.timestretch_source_inc_q32);
        let phase = self.timestretch_phase_q32;
        Self::advance_timestretch_grain(&mut self.timestretch_grains[0], phase);
        Self::advance_timestretch_grain(&mut self.timestretch_grains[1], phase);

        let centered = mixed >> GRAIN_HOP_SHIFT;
        let output = centered + 128;
        output.clamp(0, 255) as u8
    }

    // upstream: src/main.cpp:520
    fn reset_retrig_fx(&mut self) {
        self.retrig_filter = 0;
        self.retrig_pitch_up = false;
        self.retrig_pitch_down = false;
        self.retrig_pitch_change = 0;
        self.retrig_volume_reduce = 0;
        self.retrig_volume_reduce_change = 0;
        self.button_filter_on = false;
        self.fx_retrig = false;
        self.btn_retrig = false;
        self.update_playback_rate();
    }

    // upstream: src/main.cpp:533
    fn sync_phase_sample_from_timestretch(&mut self) {
        let frame_count = self.bank.raw_len(u32::from(self.sample));
        self.timestretch_phase_q32 =
            Self::wrap_stretch_phase(self.timestretch_phase_q32, frame_count);
        let frame = (self.timestretch_phase_q32 >> 32) as u32;
        let head = usize::from(self.phase_head);
        self.phase_sample[head] = frame;
        self.phase_sample[1 - head] = frame;
        self.phase_xfade = 0;
    }

    // upstream: src/main.cpp:542
    fn update_timestretch_state(&mut self) {
        let target_stretch_q8 = self.stretch();
        if target_stretch_q8 < STRETCH_Q8_BYPASS {
            if self.timestretch_active {
                self.sync_phase_sample_from_timestretch();
                self.invalidate_timestretch_grains();
            }
            self.timestretch_active = false;
            self.timestretch_applied_q8 = STRETCH_Q8_ONE;
            self.timestretch_source_inc_q32 = TIMESTRETCH_PHASE_INC_Q32;
            return;
        }

        if !self.timestretch_active {
            let head = usize::from(self.phase_head);
            let sample = u32::from(self.sample);
            self.timestretch_phase_q32 =
                u64::from(self.phase_sample[head] % self.bank.raw_len(sample)) << 32;
            self.timestretch_audio_now = self.bank.raw_val(sample, self.phase_sample[head]);
            self.invalidate_timestretch_grains();
            self.reset_retrig_fx();
        }

        self.timestretch_active = true;
        if target_stretch_q8 != self.timestretch_applied_q8 {
            self.timestretch_applied_q8 = target_stretch_q8;
            self.timestretch_source_inc_q32 =
                (TIMESTRETCH_PHASE_INC_Q32 << 8) / u64::from(target_stretch_q8);
        }
    }

    // upstream: src/main.cpp:571
    fn sync_timestretch_sample_selection(&mut self) {
        let sample_count = self.bank.sample_count();
        if sample_count == 0
            || (self.sample_set == self.sample_change && self.sample_steps() == self.sample_moved)
        {
            return;
        }
        self.sample_set = (u32::from(self.sample_change) % sample_count) as u16;
        self.sample_change = self.sample_set;
        self.sample = self.moved_sample(u32::from(self.sample_set), sample_count);
        self.sample_add = 0;
        self.refresh_sample_timing(self.sample);
        self.timestretch_phase_q32 = Self::wrap_stretch_phase(
            self.timestretch_phase_q32,
            self.bank.raw_len(u32::from(self.sample)),
        );
        self.invalidate_timestretch_grains();
    }

    // upstream: src/main.cpp:590
    fn restart_loop_from_beginning(&mut self) {
        self.reset_retrig_fx();
        self.beat_num_total = 0;
        self.select_beat = 0;
        self.select_beat_freeze = 0;
        self.phase_sample = [0, 0];
        self.phase_head = false;
        self.phase_xfade = 0;
        self.phase_retrig = 0;
        self.playback_phase_q32 = 0;
        self.timestretch_phase_q32 = 0;
        self.timestretch_audio_now = 128;
        self.invalidate_timestretch_grains();
        self.resume_transport_phase = false;
        self.btn_reset = true;
    }

    // upstream: src/main.cpp:647
    fn configure_clock_capture(&mut self, midi: bool, now_us: u32) {
        self.clock_event_queue.clear();
        self.clock_input_ittybittymidi = midi;
        let source = if midi {
            ClockSource::Midi
        } else {
            ClockSource::Pulse
        };
        self.clock_sync.set_source(source, self.pulse_ppqn, now_us);
        self.update_playback_rate();
    }

    // upstream: src/main.cpp:674
    fn service_clock_transport(&mut self, now_us: &mut u32) -> bool {
        while let Some(event) = self.clock_event_queue.pop() {
            *now_us = event.timestamp_us;
            match event.kind {
                ClockEventType::MidiStart | ClockEventType::MidiContinue => {
                    self.do_start_everything();
                    self.soft_sync = false;
                    self.btn_reset = false;
                }
                ClockEventType::MidiStop => {
                    self.do_stop_everything();
                    self.soft_sync = false;
                    self.btn_reset = false;
                }
                ClockEventType::Pulse | ClockEventType::MidiClock => {}
            }
            self.clock_sync.process(event);
            if self.clock_sync.consume_loop_restart() {
                self.restart_loop_from_beginning();
            }
        }
        let target = self.clock_sync.target_bpm_x100();
        if target != self.playback_target_bpm_x100 {
            self.bpm_set = ((target + 50) / 100) as u16;
            self.update_playback_rate();
        }
        self.clock_sync.advance_carrier(*now_us)
    }

    /// `piko_usb_midi_note_on()` as serviced by `piko_runtime_service_usb_midi()`
    /// (src/PikoRuntime.cpp:76-104): a note-off for the previous note, then the note-on.
    fn usb_midi_note_on(&mut self, io: &mut VirtualIo, note: u8, velocity: u8) {
        if self.usb_last_note >= 0 {
            io.midi.push(MidiMessage {
                status: 0x80,
                data1: self.usb_last_note as u8,
                data2: 0,
            });
        }
        io.midi.push(MidiMessage {
            status: 0x90,
            data1: note,
            data2: velocity,
        });
        self.usb_last_note = i16::from(note);
    }

    fn button_on_at(&self, i: u8) -> bool {
        self.input_button[usize::from(i)].on()
    }

    // ---------------------------------------------------------------------------------------
    // The audio engine
    // ---------------------------------------------------------------------------------------

    /// One PWM wrap interrupt (upstream: src/main.cpp:706 `pwm_interrupt_handler()`). Writes
    /// `io.pwm_level` and returns the 8-bit level (`audio_now`, 128 = silence).
    pub fn isr(&mut self, io: &mut VirtualIo) -> u8 {
        self.timing_check_divider = self.timing_check_divider.wrapping_add(1);
        if self.timing_check_divider >= 1024 || !self.clock_event_queue.is_empty() {
            self.timing_check_divider = 0;
            self.cached_now_us = io.time_us;
        }
        let mut now = self.cached_now_us;
        let transport_beat = self.service_clock_transport(&mut now);
        self.cached_now_us = now;

        if self.clock_sync.transport_paused() {
            Self::set_audio_pwm_level(io, 128);
            return 128;
        }

        if self.bank.mutating() || self.bank.sample_count() == 0 || self.do_mute {
            if transport_beat {
                self.beat_num_total = self.beat_num_total.wrapping_add(1);
                self.beat_onset = true;
                self.resume_transport_phase = true;
            }
            Self::set_audio_pwm_level(io, 128);
            return 128;
        }

        if self.resume_transport_phase && self.beat_onset && self.sample_beats > 0 {
            let b = if self.beat_num_total == 0 {
                0
            } else {
                self.beat_num_total - 1
            };
            self.select_beat = (b % u32::from(self.sample_beats)) as u16;
            self.resume_transport_phase = false;
        }

        if transport_beat || self.btn_reset || self.soft_sync {
            self.transport_event(io);
        }

        // disable beat interrupts during fx
        if self.fx_retrig && !self.timestretch_active {
            self.beat_onset = false;
        }

        self.playback_phase_q32 = self.playback_phase_q32.wrapping_add(self.playback_step());
        let audio_tick = self.playback_phase_q32 >= PHASE_ONE;
        if audio_tick {
            self.playback_phase_q32 -= PHASE_ONE;
        }
        if !audio_tick && !self.beat_onset {
            Self::set_audio_pwm_level(io, self.audio_now);
            return self.audio_now;
        }

        self.update_timestretch_state();

        if self.timestretch_active {
            if audio_tick {
                self.sync_timestretch_sample_selection();
                self.noise_gate_step();
                self.timestretch_audio_now = self.render_stretched_sample();
                self.sync_phase_sample_from_timestretch();
            }
            if self.beat_onset {
                self.beat_onset = false;
                self.btn_reset = false;
            }
        } else {
            if self.beat_onset && !self.fx_retrig {
                self.beat_onset_step(io);
            } else {
                self.noise_gate_step();
                let len = self.bank.raw_len(u32::from(self.sample));
                for i in 0..2 {
                    if self.direction[i] {
                        self.phase_sample[i] = self.phase_sample[i].wrapping_add(1);
                        if self.phase_sample[i] == len.wrapping_sub(1) {
                            self.phase_sample[i] = 0;
                        }
                    } else if self.phase_sample[i] == 0 {
                        self.phase_sample[i] = len.wrapping_sub(2);
                    } else {
                        self.phase_sample[i] -= 1;
                    }
                }
            }
            if self.fx_retrig {
                self.retrig_step(io);
            }
        }

        self.render_output();
        Self::set_audio_pwm_level(io, self.audio_now);
        self.audio_now
    }

    /// The noise gate's per-frame update. Upstream writes the first test with a bitwise `&`
    /// (main.cpp:966, 1096); both sides are plain comparisons, so it equals `&&`.
    fn noise_gate_step(&mut self) {
        self.noise_gate_val = self.noise_gate_val.wrapping_add(1);
        if (self.noise_gate_val < 10) && (self.noise_gate_fade > 0) {
            self.noise_gate_fade -= 1;
        } else if u32::from(self.noise_gate_val) > self.gate_length()
            && self.noise_gate_val.is_multiple_of(100)
            && self.noise_gate_fade < 8
        {
            self.noise_gate_fade += 1;
        }
    }

    /// The unified eighth-note transport event (main.cpp:767-942).
    fn transport_event(&mut self, io: &mut VirtualIo) {
        self.soft_sync = false;
        self.beat_num_total = self.beat_num_total.wrapping_add(1);
        self.beat_onset = true;
        self.beat_led = !self.beat_led;
        self.noise_gate_val = 0;
        if self.btn_reset {
            self.beat_led = true;
            self.beat_num_total = 0;
        }
        io.gpio_put(BEAT_LED_PIN, self.beat_led);
        self.output_trigger.trigger(io.time_us);
        io.gpio_put(TRIGGER_PIN, true);

        if self.do_mute_debounce > 0 {
            self.do_mute_debounce -= 1;
        }

        // check button 1
        if self.button_on < NUM_BUTTONS {
            if !self.button_on_at(self.button_on) {
                self.button_on = NUM_BUTTONS;
                self.button_on2 = NUM_BUTTONS;
                self.select_beat_freeze = 0;
                self.button_filter_on = false;
                self.retrig_volume_reduce = 0;
                self.retrig_volume_reduce_change = 0;
                if self.btn_reset {
                    self.retrig_count = self.retrig_max;
                }
            }
        } else if self.do_mute_debounce == 0 {
            for i in 0..NUM_BUTTONS {
                if self.button_on_at(i) {
                    if self.button_on >= NUM_BUTTONS {
                        self.select_beat_freeze =
                            (self.select_beat / u16::from(NUM_BUTTONS)) * u16::from(NUM_BUTTONS);
                    }
                    self.button_on = i;
                    break;
                }
            }
        }

        // check button 2
        if self.button_on2 < NUM_BUTTONS && !self.button_on_at(self.button_on2) {
            self.button_on2 = NUM_BUTTONS;
            self.button_filter_on = false;
        }
        if self.timestretch_active {
            self.reset_retrig_fx();
        } else if !self.btn_retrig {
            if self.button_on < NUM_BUTTONS && self.do_mute_debounce == 0 {
                for i in 0..NUM_BUTTONS {
                    if i == self.button_on {
                        continue;
                    }
                    if self.button_on_at(i) {
                        self.btn_retrig = true;
                        self.button_on2 = i;
                    }
                }
            } else if self.randint(0, 254)
                < i32::from(Self::chance(self.probability_retrig, self.offsets.retrig))
            {
                self.btn_retrig = true;
            }
        } else if self.button_on == NUM_BUTTONS || self.button_on2 == NUM_BUTTONS {
            // turn off retrig if one of the buttons is released
            self.retrig_count = self.retrig_max;
        }

        if !self.fx_retrig && self.btn_retrig {
            self.start_retrig();
        }
    }

    /// Sets up a retrigger (main.cpp:866-940).
    fn start_retrig(&mut self) {
        self.fx_retrig = true;
        let r1 = self.randint(0, 100) as u8;
        let r2 = self.randint(0, 100) as u8;
        let r3 = self.randint(0, 100) as u8;
        let r4 = self.randint(0, 100) as u8;
        self.retrig_count = 0;
        self.retrig_sel = if self.button_on2 >= NUM_BUTTONS {
            self.randint(2, 16) as u8
        } else {
            let lo = i32::from(self.button_on2) * 2;
            self.randint(lo, lo + 2) as u8
        };
        self.retrig_max = self.randint(3, 16) as u8;
        if self.retrig_sel < 6 {
            self.retrig_max /= 2;
        } else if self.retrig_sel > 11 {
            self.retrig_max = self.retrig_max.wrapping_mul(2);
        }
        if r1 <= 15 {
            self.retrig_pitch_up = true;
        } else if r2 <= 15 {
            self.retrig_pitch_down = true;
        }
        if r3 < 30 {
            self.retrig_filter = self.retrig_max;
            self.retrig_filter_change = ((LPF_MAX - 10) / i32::from(self.retrig_max)) as u8;
        }
        if r4 < 20 && self.retrig_sel > 6 {
            self.retrig_volume_reduce = self.retrig_max.min(5);
            self.retrig_volume_reduce_change = 1; // volume increases
            if self.randint(1, 100) < 30 {
                // delay fx
                self.retrig_volume_reduce_change = 2; // volume decreases
                self.retrig_volume_reduce = 1;
            }
        }
        self.playback_phase_q32 = PHASE_ONE.wrapping_sub(self.playback_effective_increment_q32);
        self.phase_retrig = (self.retrig_len(self.retrig_sel) << FLAG_HALF_TIME).wrapping_sub(1);
    }

    /// A beat onset: pick the next slice (main.cpp:982-1092).
    fn beat_onset_step(&mut self, io: &mut VirtualIo) {
        let mut do_switch_heads = true;
        let count = self.bank.sample_count();
        let tunnel = Self::chance(self.probability_tunnel, self.offsets.tunnel);
        let jump = Self::chance(self.probability_jump, self.offsets.jump);
        let gate = Self::chance(self.probability_gate, self.offsets.gate_chance);
        let reverse = Self::chance(self.probability_direction, self.offsets.reverse);

        if tunnel > 0 {
            if self.randint(0, 255) < i32::from(tunnel) {
                self.sample_add = self.randint(0, count.wrapping_sub(1) as i32) as u16;
            } else {
                self.sample_add = 0;
            }
        } else {
            self.sample_add = 0;
        }
        if self.sample_set != self.sample_change {
            self.sample_set = self.sample_change;
        }
        let sample = (u32::from(self.sample_set) + u32::from(self.sample_add)) % count;
        self.sample = self.moved_sample(sample, count);
        self.refresh_sample_timing(self.sample);

        self.beat_onset = false;
        if self.do_lock_clock {
            self.select_beat = (self.beat_num_total % u32::from(self.sample_beats)) as u16;
        } else {
            self.select_beat = self.select_beat.wrapping_add(1);
        }
        if self.select_beat >= self.sample_beats {
            do_switch_heads = false;
            self.select_beat = 0;
        }

        // random jumps
        if jump > 0 && self.randint(0, 255) < i32::from(jump) {
            self.select_beat = self.randint(0, i32::from(self.sample_beats) - 1) as u16;
        }

        // random gate
        if gate > 0 {
            if self.randint(0, 255) < i32::from(gate) {
                let r = self.randint(800, 1000) as u32;
                self.noise_gate_thresh_use =
                    (self.sample_frames_per_slice.wrapping_mul(r) / 1000) as u16;
            } else {
                self.noise_gate_thresh_use = self.noise_gate_thresh;
            }
        } else {
            self.noise_gate_thresh_use = self.noise_gate_thresh;
        }

        if self.btn_reset {
            self.btn_reset = false;
            self.select_beat = 0;
        }

        if self.sequencer.is_playing() {
            self.select_beat = u16::from(self.sequencer.next(self.beat_num_total));
        }

        // hold button down to play that beat
        if self.button_on < NUM_BUTTONS {
            self.select_beat = ((u32::from(self.button_on) + u32::from(self.select_beat_freeze))
                % u32::from(self.sample_beats)) as u16;
            self.sequencer.record(self.select_beat as u8);
        }
        let note = self.midi_notes_set[usize::from(self.played_beat() % 8)];
        self.usb_midi_note_on(io, note, 127);

        if do_switch_heads {
            self.phase_head = !self.phase_head;
            self.phase_xfade = 1 << HEAD_SHIFT;
        }
        let head = usize::from(self.phase_head);
        self.phase_sample[head] = u32::from(self.played_beat())
            .wrapping_mul(self.sample_frames_per_slice << FLAG_HALF_TIME);

        // random direction for the new head
        if reverse > 0 {
            let r1 = self.randint(0, 255) as u8;
            if self.direction[head] == self.base_direction {
                if r1 < reverse {
                    self.direction[head] = !self.base_direction;
                }
            } else if r1 > reverse {
                self.direction[head] = self.base_direction;
            }
        } else {
            self.direction[head] = self.base_direction;
        }
    }

    /// Retrigger progress per source frame (main.cpp:1123-1187).
    fn retrig_step(&mut self, io: &mut VirtualIo) {
        self.phase_retrig = self.phase_retrig.wrapping_add(1);
        // prevent noise gating
        self.noise_gate_fade = 0;
        self.noise_gate_val = 0;

        if !self
            .phase_retrig
            .is_multiple_of(self.retrig_len(self.retrig_sel) << FLAG_HALF_TIME)
        {
            return;
        }
        self.retrig_count = self.retrig_count.wrapping_add(1);
        if self.retrig_filter > 0 {
            self.retrig_filter -= 1;
        }
        let note = self.midi_notes_set[usize::from(self.played_beat() % 8)];
        let velocity = (120 * i32::from(self.retrig_count))
            .checked_div(i32::from(self.retrig_max))
            .unwrap_or(0) as u8;
        self.usb_midi_note_on(io, note, velocity);

        if self.retrig_volume_reduce_change == 1 && self.retrig_volume_reduce > 0 {
            if self.retrig_sel > 11 {
                if self.retrig_count.is_multiple_of(2) {
                    self.retrig_volume_reduce -= 1;
                }
            } else {
                self.retrig_volume_reduce -= 1;
            }
        } else if self.retrig_volume_reduce_change == 2
            && self.retrig_volume_reduce < 8
            && self.retrig_count.is_multiple_of(2)
        {
            if self.retrig_sel > 11 {
                if self.retrig_count.is_multiple_of(4) {
                    self.retrig_volume_reduce += 1;
                }
            } else {
                self.retrig_volume_reduce += 1;
            }
        }
        if self.retrig_pitch_up {
            self.retrig_pitch_change = self.retrig_pitch_change.wrapping_add(1);
            self.update_playback_rate();
        } else if self.retrig_pitch_down {
            self.retrig_pitch_change = self.retrig_pitch_change.wrapping_sub(1);
            self.update_playback_rate();
        }
        if self.retrig_count >= self.retrig_max {
            self.reset_retrig_fx();
        }
        self.phase_head = !self.phase_head;
        self.phase_xfade = 1 << HEAD_SHIFT;
        let head = usize::from(self.phase_head);
        self.phase_sample[head] = u32::from(self.played_beat())
            .wrapping_mul(self.sample_frames_per_slice << FLAG_HALF_TIME);
        self.phase_retrig = 0;
    }

    /// Head crossfade, volume/fold, gate and filter (main.cpp:1191-1284).
    fn render_output(&mut self) {
        if self.timestretch_active {
            self.audio_now = self.timestretch_audio_now;
        } else {
            let sample = u32::from(self.sample);
            let head = usize::from(self.phase_head);
            if self.phase_xfade == 0 {
                self.audio_now = self
                    .bank
                    .raw_val(sample, self.read_frame(self.phase_sample[head]));
            } else {
                self.phase_xfade -= 1;
                let [now, before] = [head, 1 - head].map(|head| {
                    let frame = self.read_frame(self.phase_sample[head]);
                    self.bank.raw_val(sample, frame)
                });
                let u = u32::from(now).wrapping_mul((1 << HEAD_SHIFT) - self.phase_xfade);
                let v = u32::from(before).wrapping_mul(self.phase_xfade);
                self.audio_now = (u.wrapping_add(v) >> HEAD_SHIFT) as u8;
            }
        }

        // <volume>
        let vr = self.reduced_by();
        if vr >= i32::from(VOLUME_REDUCE_MAX) {
            self.audio_now = 128;
        }
        if self.audio_now != 128 {
            let d = self.fold();
            if d > 0 {
                let a = i32::from(self.audio_now);
                let div = (d >> 4) + 1;
                if a > 128 {
                    self.audio_now = if a < 255 - d {
                        (a + d) as u8
                    } else {
                        (255 - d) as u8
                    };
                    self.audio_now = (128 + (i32::from(self.audio_now) - 128) / div) as u8;
                } else {
                    self.audio_now = if a > d { (a - d) as u8 } else { (d - a) as u8 };
                    self.audio_now = (128 - (128 - i32::from(self.audio_now)) / div) as u8;
                }
            }
            if vr > 0 {
                if self.audio_now > 128 {
                    self.audio_now = (i32::from(self.audio_now) - vr) as u8;
                    if self.audio_now < 128 {
                        self.audio_now = 128;
                    }
                } else {
                    self.audio_now = (i32::from(self.audio_now) + vr) as u8;
                    if self.audio_now > 128 {
                        self.audio_now = 128;
                    }
                }
            }
            let shift = u32::from(self.volume_mod)
                + u32::from(self.retrig_volume_reduce)
                + u32::from(self.noise_gate_fade);
            if shift > 0 && self.audio_now != 128 {
                let a = i32::from(self.audio_now);
                self.audio_now = if a > 128 {
                    ((a - 128).checked_shr(shift).unwrap_or(0) + 128) as u8
                } else {
                    (128 - (128 - a).checked_shr(shift).unwrap_or(0)) as u8
                };
            }
        }

        // <filter>: the cutoff can go negative during a retrigger; filter_lpf() clamps it.
        let fc = i32::from(self.filter_fc)
            - i32::from(self.retrig_filter) * i32::from(self.retrig_filter_change)
            - i32::from(self.button_filter)
            + self.offsets.filter;
        if fc <= LPF_MAX {
            self.audio_now = self
                .lpf
                .filter_lpf(i32::from(self.audio_now), fc, self.filter_q);
        }
    }

    // upstream: src/main.cpp:1306
    fn do_stop_everything(&mut self) {
        self.do_mute = true;
    }

    // upstream: src/main.cpp:1307
    fn do_start_everything(&mut self) {
        self.do_mute_debounce = 8;
        self.button_on = NUM_BUTTONS;
        self.button_on2 = NUM_BUTTONS;
        self.btn_reset = true;
        self.retrig_filter = 0;
        self.retrig_pitch_up = false;
        self.retrig_pitch_down = false;
        self.retrig_pitch_change = 0;
        self.retrig_volume_reduce = 0;
        self.retrig_volume_reduce_change = 0;
        self.button_filter_on = false;
        self.fx_retrig = false;
        self.btn_retrig = false;
        self.do_mute = false;
        self.update_playback_rate();
    }

    // ---------------------------------------------------------------------------------------
    // main()
    // ---------------------------------------------------------------------------------------

    /// `main()` up to the control loop (main.cpp:1391-1539). Inputs in `io` (pads held, knob
    /// positions) are sampled as on power-up. Re-booting a booted firmware starts from scratch
    /// but keeps the bank, the settings sector and the RNG state.
    pub fn boot(&mut self, io: &mut VirtualIo) {
        if self.booted {
            let bank = std::mem::take(&mut self.bank);
            let sector = self.settings_sector;
            let rng = self.rng;
            let serial = self.settings_serial;
            *self = Self::new();
            self.bank = bank;
            self.settings_sector = sector;
            self.rng = rng;
            self.settings_serial = serial;
        }
        self.booted = true;
        let now = io.time_us;

        self.bank.init();

        // ledarray.Init()
        self.ledarray = LedArray::default();
        for i in 0..8 {
            io.gpio_put(LED_PIN_BASE + i, false);
        }

        io.pwm_level = 0;
        debug_assert_eq!(AUDIO_PIN, 20);
        self.pwm_carrier_hz = CLOCK_RATE_HZ / (u32::from(PWM_WRAP) + 1);
        self.clock_sync.set_carrier_hz(self.pwm_carrier_hz);

        if self.bank.sample_count() > 0 {
            self.refresh_sample_timing(0);
        }
        self.param_set_bpm(BPM_SAMPLED);

        io.gpio_put(RGB_PIN, false);

        for i in 0..NUM_BUTTONS {
            self.input_button[usize::from(i)].init(10, io.pad(i));
        }
        for knob in &mut self.input_knob {
            knob.init();
        }
        self.sequencer.init();

        let lp = &mut self.lp;
        lp.save_data = [0; SETTINGS_PAGE];
        lp.save_data[SAVE_VOLUME] = (2500u16 >> 8) as u8;
        lp.save_data[SAVE_VOLUME + 1] = 2500u16 as u8;
        lp.save_data[SAVE_BPM] = (165u16 >> 8) as u8;
        lp.save_data[SAVE_BPM + 1] = 165u16 as u8;
        self.noise_gate_thresh = self.gate_default_thresh();
        self.noise_gate_thresh_use = self.noise_gate_thresh;
        let lp = &mut self.lp;
        lp.save_data[SAVE_GATE] = (self.noise_gate_thresh >> 8) as u8;
        lp.save_data[SAVE_GATE + 1] = self.noise_gate_thresh as u8;
        lp.save_data[SAVE_CLOCK_INPUT_MODE] = CLOCK_INPUT_CLOCK;
        lp.save_data[SAVE_PULSE_PPQN] = 2;

        self.output_trigger.init(10);
        let _ = MAIN_LOOP_HZ;

        let save_data = self.lp.save_data;
        self.lp = LoopState {
            save_data,
            ..LoopState::default()
        };

        self.configure_clock_capture(false, now);
    }

    /// `save_settings` (main.cpp:1494): markers in the last four bytes, then the sequencer,
    /// then erase + program the settings page.
    fn save_settings(&mut self) {
        let s = &mut self.lp.save_data;
        s[SETTINGS_PAGE - 1] = 0x01;
        s[SETTINGS_PAGE - 2] = 0x02;
        s[SETTINGS_PAGE - 3] = 0x03;
        s[SETTINGS_PAGE - 4] = 0x04;
        self.sequencer.save(&mut self.lp.save_data);
        self.settings_sector.fill(0xff);
        self.settings_sector[..SETTINGS_PAGE].copy_from_slice(&self.lp.save_data);
        self.settings_serial = self.settings_serial.wrapping_add(1);
    }

    /// The load branch of the control loop (main.cpp:1631-1698).
    fn load_settings(&mut self, now_us: u32) {
        self.lp.do_load = false;
        self.lp.ledarray_load = 16_000;
        self.lp.debounce_saving = 0;
        let page = &self.settings_sector[..SETTINGS_PAGE];
        if !(page[SETTINGS_PAGE - 1] == 0x01
            && page[SETTINGS_PAGE - 2] == 0x02
            && page[SETTINGS_PAGE - 3] == 0x03
            && page[SETTINGS_PAGE - 4] == 0x04)
        {
            return;
        }
        self.lp.save_data.copy_from_slice(page);
        let s = self.lp.save_data;
        self.param_set_volume((u16::from(s[SAVE_VOLUME]) << 8) + u16::from(s[SAVE_VOLUME + 1]));
        self.sample_change = u16::from(s[SAVE_SAMPLE]);
        let count = self.bank.sample_count();
        if count > 0 {
            self.sample_change = (u32::from(self.sample_change) % count) as u16;
            self.sample = self.sample_change;
            self.refresh_sample_timing(self.sample);
        } else {
            self.sample_change = 0;
            self.sample = 0;
        }
        self.param_set_bpm((u16::from(s[SAVE_BPM]) << 8) + u16::from(s[SAVE_BPM + 1]));
        self.noise_gate_thresh = (u16::from(s[SAVE_GATE]) << 8) + u16::from(s[SAVE_GATE + 1]);
        self.probability_direction = s[SAVE_PROB_DIRECTION];
        self.probability_jump = s[SAVE_PROB_JUMP];
        self.probability_retrig = s[SAVE_PROB_RETRIG];
        self.probability_gate = s[SAVE_PROB_GATE];
        self.probability_tunnel = s[SAVE_PROB_TUNNEL];
        self.clock_input_ittybittymidi = s[SAVE_CLOCK_INPUT_MODE] == CLOCK_INPUT_MIDI;
        self.lp.save_data[SAVE_CLOCK_INPUT_MODE] = if self.clock_input_ittybittymidi {
            CLOCK_INPUT_MIDI
        } else {
            CLOCK_INPUT_CLOCK
        };
        self.pulse_ppqn = if ClockSync::valid_pulse_ppqn(s[SAVE_PULSE_PPQN]) {
            s[SAVE_PULSE_PPQN]
        } else {
            2
        };
        self.lp.save_data[SAVE_PULSE_PPQN] = self.pulse_ppqn;
        self.configure_clock_capture(self.clock_input_ittybittymidi, now_us);
        self.sequencer.load(&self.lp.save_data);
    }

    /// One iteration of the control loop (main.cpp:1542-2027).
    pub fn loop_iter(&mut self, io: &mut VirtualIo) {
        let now = io.time_us;
        self.lp.clock_ms = self.lp.clock_ms.wrapping_add(1);

        if self.lp.clock_ms.is_multiple_of(200) {
            let k1 = &self.input_knob[1];
            let k2 = &self.input_knob[2];
            let red = (u32::from(k1.value()) * 120)
                .checked_div(u32::from(k1.value_max()))
                .unwrap_or(0) as u8;
            let blue = (u32::from(k2.value()) * 120)
                .checked_div(u32::from(k2.value_max()))
                .unwrap_or(0) as u8;
            let lp = &mut self.lp;
            lp.debounce_led_save = lp.debounce_led_save.saturating_sub(1);
            lp.debounce_lock_clock = lp.debounce_lock_clock.saturating_sub(1);
            if self.sequencer.is_playing() && lp.debounce_led_sequencer > 0 {
                lp.debounce_led_sequencer -= 1;
            }
            lp.debounce_led_load = lp.debounce_led_load.saturating_sub(1);
            io.rgb = [red, 0, blue];
        }

        self.lp.debounce_sample = self.lp.debounce_sample.saturating_sub(1);

        // flash works
        if self.lp.debounce_saving > 0 && self.lp.clock_ms > 64_000 {
            self.lp.debounce_saving -= 1;
            if self.lp.debounce_saving == 0 {
                self.save_settings();
            }
        }
        if self.lp.clock_ms == 100 {
            self.lp.do_load = true;
            self.lp.first_time = true;
        }
        if self.lp.do_load {
            self.load_settings(now);
        }

        if self.lp.clock_ms.is_multiple_of(16) {
            self.read_buttons(io);
            if !self.btn_retrig {
                self.read_knobs(io);
            }
        }

        // trig out
        if self.output_trigger.update(now) == Some(false) {
            io.gpio_put(TRIGGER_PIN, false);
        }

        let lp = &mut self.lp;
        if lp.ledarray_binary_debounce > 0 {
            lp.ledarray_binary_debounce -= 1;
            self.ledarray.set_binary(lp.ledarray_binary);
        } else if self.sequencer.is_recording() {
            self.ledarray.clear();
            if self.sequencer.last() < 255 {
                self.ledarray
                    .set(self.sequencer.last() % NUM_BUTTONS, 10_000);
            }
        } else {
            self.ledarray.clear();
            if lp.ledarray_sel_debounce > 0 {
                lp.ledarray_sel_debounce -= 1;
                self.ledarray.set(lp.ledarray_sel as u8, 950);
            } else if self.button_on < NUM_BUTTONS {
                self.ledarray.add(self.button_on, 250);
                if self.button_on2 < NUM_BUTTONS {
                    self.ledarray.add(self.button_on2, 250);
                }
            } else {
                self.ledarray
                    .add((self.select_beat % u16::from(NUM_BUTTONS)) as u8, 250);
            }
        }
        let pins = self.ledarray.update();
        io.gpio_out = (io.gpio_out & !(0xff << LED_PIN_BASE)) | (u32::from(pins) << LED_PIN_BASE);
    }

    /// Button reads and key combos (main.cpp:1702-1759). The combo checks run once per button
    /// read, with short-circuit `||` and `ChangedHigh(true)` consuming change flags, as upstream.
    fn read_buttons(&mut self, io: &VirtualIo) {
        for i in 0..NUM_BUTTONS {
            // midi_button1/2 stay -1 with MIDI_NOTE_KEY=0.
            self.input_button[usize::from(i)].read(io.pad(i));
            let b = &mut self.input_button;
            if (b[1].changed_high(true)
                || b[2].changed_high(true)
                || b[5].changed_high(true)
                || b[6].changed_high(true))
                && b[1].on()
                && b[2].on()
                && b[5].on()
                && b[6].on()
            {
                self.lp.debounce_lock_clock = 80;
                self.do_lock_clock = !self.do_lock_clock;
            }
            let b = &mut self.input_button;
            if (b[0].changed_high(true)
                || b[1].changed_high(true)
                || b[6].changed_high(true)
                || b[7].changed_high(true))
                && b[0].on()
                && b[1].on()
                && b[6].on()
                && b[7].on()
            {
                // reset fx
                self.param_set_break(0);
            }
            let b = &mut self.input_button;
            if (b[0].changed_high(true)
                || b[3].changed_high(true)
                || b[4].changed_high(true)
                || b[7].changed_high(true))
                && b[0].on()
                && b[3].on()
                && b[4].on()
                && b[7].on()
            {
                if self.do_mute {
                    self.do_start_everything();
                } else {
                    self.do_stop_everything();
                }
            }
        }
    }

    /// Knob reads and the selector functions (main.cpp:1762-1992).
    fn read_knobs(&mut self, io: &VirtualIo) {
        for i in 0..NUM_KNOBS {
            self.input_knob[i].read(io.adc[i]);

            // set the current midi note if a button is held down. Changed() is evaluated
            // before `i == 0`, so it runs (and counts down the startup window) for every knob.
            if self.input_knob[i].changed() && i == 0 {
                let v = u32::from(self.input_knob[i].value());
                let idx = (v * MIDI_NOTES_AVAILABLE.len() as u32 / 4095) as usize;
                for j in 0..usize::from(NUM_BUTTONS) {
                    if self.input_button[j].on() {
                        // Upstream indexes one past the table at full scale (undefined
                        // behaviour); that case reads pad 1's note here.
                        self.midi_notes_set[j] = MIDI_NOTES_AVAILABLE
                            .get(idx)
                            .copied()
                            .unwrap_or(self.midi_notes_set[0]);
                    }
                }
            }

            if !(self.input_knob[i].changed() || self.lp.first_time) {
                continue;
            }
            let value = self.input_knob[i].value();
            let value_max = self.input_knob[i].value_max();
            match i {
                0 => {
                    let before = self.lp.selector_knob;
                    self.lp.selector_knob = (u32::from(value) * 8 / u32::from(value_max)) as u8;
                    if self.lp.selector_knob != before {
                        self.lp.has_saved = false;
                        for knob in &mut self.input_knob[1..] {
                            knob.reset();
                        }
                    }
                    self.lp.ledarray_sel = u16::from(self.lp.selector_knob);
                    self.lp.ledarray_sel_debounce = 16_000;
                    self.sequencer.set_recording(false);
                    if self.lp.first_time {
                        self.lp.first_time = false;
                        break;
                    }
                }
                1 => {
                    self.lp.ledarray_sel_debounce = 0;
                    self.knob_a(value, value_max);
                }
                _ => {
                    self.lp.ledarray_sel_debounce = 0;
                    self.knob_b(value, value_max);
                }
            }
        }
    }

    /// Knob A per selector position (main.cpp:1808-1894).
    fn knob_a(&mut self, value: u16, value_max: u16) {
        let v = u32::from(value);
        let max = u32::from(value_max);
        match self.lp.selector_knob {
            0 => {
                let count = self.bank.sample_count();
                if self.lp.debounce_sample == 0 && count > 0 {
                    let sample_count = count as u16;
                    self.sample_change = (v * u32::from(sample_count) / max) as u16;
                    if self.sample_change >= sample_count {
                        self.sample_change = sample_count - 1;
                    }
                    self.lp.debounce_sample = 500;
                    self.lp.save_data[SAVE_SAMPLE] = self.sample_change as u8;
                }
            }
            1 => {
                self.filter_fc = (v * (LPF_MAX as u32 + 10) / max) as u8;
            }
            2 => {
                self.noise_gate_thresh = if value > 3700 {
                    self.gate_default_thresh()
                } else {
                    self.gate_scaled_thresh(value, value_max)
                };
                self.lp.save_data[SAVE_GATE] = (self.noise_gate_thresh >> 8) as u8;
                self.lp.save_data[SAVE_GATE + 1] = self.noise_gate_thresh as u8;
            }
            3 => {
                self.probability_jump = Self::probability(value, value_max);
                self.lp.save_data[SAVE_PROB_JUMP] = self.probability_jump;
            }
            4 => {
                self.probability_tunnel = Self::probability(value, value_max);
                self.lp.save_data[SAVE_PROB_TUNNEL] = self.probability_tunnel;
            }
            5 => {
                if value > 3500 {
                    self.sequencer.set_recording(true);
                } else {
                    self.sequencer.set_recording(false);
                    if value < 1000 {
                        self.sequencer.reset();
                    }
                }
            }
            6 => {
                if value > 2040 {
                    if !self.lp.has_saved {
                        self.lp.has_saved = true;
                        self.lp.debounce_saving = 32_000;
                        self.lp.debounce_led_save = 255;
                    }
                } else {
                    self.lp.has_saved = false;
                }
            }
            7 => {
                self.lp.save_data[SAVE_VOLUME] = (value >> 8) as u8;
                self.lp.save_data[SAVE_VOLUME + 1] = value as u8;
                self.param_set_volume(value);
            }
            _ => {}
        }
    }

    /// `value < 200 ? 0 : value * 254 / max`, the probability knobs.
    fn probability(value: u16, value_max: u16) -> u8 {
        if value < 200 {
            0
        } else {
            (u32::from(value) * 254 / u32::from(value_max)) as u8
        }
    }

    /// Knob B per selector position (main.cpp:1903-1988).
    fn knob_b(&mut self, value: u16, value_max: u16) {
        match self.lp.selector_knob {
            0 => {
                self.break_knob = value;
                self.param_set_break(value);
            }
            1 => self.set_timestretch_knob(value),
            2 => {
                self.probability_gate = Self::probability(value, value_max);
                // Upstream saves the reverse probability here (main.cpp:1922).
                self.lp.save_data[SAVE_PROB_GATE] = self.probability_direction;
            }
            3 => {
                self.probability_retrig = Self::probability(value, value_max);
                // Upstream saves the jump probability here (main.cpp:1932).
                self.lp.save_data[SAVE_PROB_RETRIG] = self.probability_jump;
            }
            4 => {
                self.probability_direction = Self::probability(value, value_max);
                self.lp.save_data[SAVE_PROB_DIRECTION] = self.probability_direction;
            }
            5 => {
                self.sequencer.set_playing(value > 2200);
                if self.sequencer.is_playing() {
                    self.lp.debounce_led_sequencer = 255;
                }
            }
            6 => {
                if value > 4000 {
                    if !self.lp.has_loaded {
                        self.lp.do_load = true;
                        self.lp.debounce_led_load = 255;
                    }
                    self.lp.has_loaded = true;
                } else {
                    self.lp.has_loaded = false;
                }
            }
            7 => {
                let mut bpm_set_new =
                    ((f64::from(value) * 255.0 / 4095.0 / 5.0).round() * 5.0 + 50.0) as u16;
                self.lp.ledarray_binary_debounce = 48_000;
                self.lp.ledarray_binary = bpm_set_new.wrapping_sub(50) as u8;
                if bpm_set_new > 360 {
                    bpm_set_new = 360;
                }
                if bpm_set_new != self.internal_bpm_set {
                    self.lp.save_data[SAVE_BPM] = (bpm_set_new >> 8) as u8;
                    self.lp.save_data[SAVE_BPM + 1] = bpm_set_new as u8;
                    self.param_set_bpm(bpm_set_new);
                }
            }
            _ => {}
        }
    }
}

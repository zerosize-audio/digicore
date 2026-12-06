//! What the editor shows: a copy of the firmware's visible state, written by the audio thread
//! about 60 times a second and read by the GUI. Plain data, no allocation.

/// Where the firmware's eighth-note clock comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClockView {
    /// Following the host transport.
    #[default]
    Host,
    /// The firmware's own tempo (selector 8, knob B).
    Internal,
}

/// The firmware's visible state at one moment.
#[allow(clippy::struct_excessive_bools)] // one per indicator
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiSnapshot {
    /// Brightness of the eight pad LEDs, 0..=255 (software-PWM duty averaged over the last frame).
    pub leds: [u8; 8],
    /// The beat LED (toggles every eighth note).
    pub beat_led: bool,
    /// The RGB LED: knob A in red, knob B in blue.
    pub rgb: [u8; 3],
    /// Selector position the firmware has taken, 0..=7.
    pub selector: u8,
    /// Effective knob values the firmware sees, 0..=4095 (`Value()`), A and B.
    pub knob_a: u16,
    pub knob_b: u16,
    /// Current sample (index into the bank) and how many there are.
    pub sample: u16,
    pub sample_count: u16,
    /// The sample the knob has chosen (differs from `sample` briefly, or while tunnelling).
    pub sample_selected: u16,
    /// Name of the current sample, NUL-padded ASCII.
    pub sample_name: [u8; 48],
    pub sample_bpm: u16,
    /// Eighth-note slices of the current sample.
    pub slices: u16,
    /// Slice playing now.
    pub select_beat: u16,
    /// Firmware parameters.
    pub filter_fc: u8,
    pub noise_gate_thresh: u16,
    pub prob_jump: u8,
    pub prob_retrig: u8,
    pub prob_gate: u8,
    pub prob_direction: u8,
    pub prob_tunnel: u8,
    pub distortion: u8,
    pub volume_reduce: u8,
    /// Timestretch amount in Q8 (256 = off).
    pub stretch_q8: u32,
    /// Break knob (selector 1, B) as last set, 0..=4095.
    pub break_amount: u16,
    /// Sequencer.
    pub seq_recording: bool,
    pub seq_playing: bool,
    pub seq_len: u8,
    /// Last recorded step, 255 when empty.
    pub seq_last: u8,
    pub seq_mem: [u8; 128],
    /// Tempo the firmware plays at, BPM × 100.
    pub bpm_x100: u32,
    /// The firmware's own tempo setting (selector 8, knob B), BPM.
    pub internal_bpm: u16,
    pub clock: ClockView,
    /// Host transport running.
    pub host_playing: bool,
    /// Song position: bar (from 1) and beat within the bar (from 1).
    pub bar: u32,
    pub beat: u32,
    /// Start/stop (pad combo 1+4+5+8 or host stop).
    pub muted: bool,
    /// Lock clock (pad combo 2+3+6+7).
    pub lock_clock: bool,
    /// Retrigger running.
    pub retrig: bool,
    /// Pads the firmware sees as held (bit per pad).
    pub pads: u8,
    /// Output peak since the last snapshot, linear.
    pub output_peak: f32,
    /// The firmware's 256-byte settings page (saved settings and sequencer memory).
    pub settings: [u8; 256],
    /// Incremented whenever `settings` changes.
    pub settings_serial: u32,
    /// A bank preview is playing.
    pub previewing: bool,
}

impl Default for UiSnapshot {
    fn default() -> Self {
        Self {
            leds: [0; 8],
            beat_led: false,
            rgb: [0; 3],
            selector: 0,
            knob_a: 0,
            knob_b: 0,
            sample: 0,
            sample_count: 0,
            sample_selected: 0,
            sample_name: [0; 48],
            sample_bpm: 0,
            slices: 0,
            select_beat: 0,
            filter_fc: 55,
            noise_gate_thresh: 0,
            prob_jump: 0,
            prob_retrig: 0,
            prob_gate: 0,
            prob_direction: 0,
            prob_tunnel: 0,
            distortion: 0,
            volume_reduce: 0,
            stretch_q8: 256,
            break_amount: 0,
            seq_recording: false,
            seq_playing: false,
            seq_len: 0,
            seq_last: 255,
            seq_mem: [0; 128],
            bpm_x100: 16_500,
            internal_bpm: 165,
            clock: ClockView::Host,
            host_playing: false,
            bar: 1,
            beat: 1,
            muted: false,
            lock_clock: false,
            retrig: false,
            pads: 0,
            output_peak: 0.0,
            settings: [0; 256],
            settings_serial: 0,
            previewing: false,
        }
    }
}

impl UiSnapshot {
    /// The sample name as text.
    #[must_use]
    pub fn sample_name(&self) -> &str {
        let end = self
            .sample_name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.sample_name.len());
        std::str::from_utf8(&self.sample_name[..end]).unwrap_or("")
    }
}

/// Selector functions in firmware order: `(knob A, knob B)` names.
pub const SELECTOR_FUNCTIONS: [(&str, &str); 8] = [
    ("SAMPLE", "BREAK"),
    ("FILTER", "STRETCH"),
    ("GATE", "GATE CHANCE"),
    ("JUMP", "RETRIG"),
    ("TUNNEL", "REVERSE"),
    ("SEQ REC", "SEQ PLAY"),
    ("SAVE", "LOAD"),
    ("VOL / FOLD", "TEMPO"),
];

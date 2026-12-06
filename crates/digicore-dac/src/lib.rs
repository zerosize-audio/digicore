//! The box's audio output, from PWM level to host-rate samples.
//!
//! The firmware writes an 8-bit level (`audio_now`, 128 = silence) once per PWM carrier period
//! (exactly 121 093.75 Hz). [`Dac`] turns that stream into floating-point samples at the host
//! rate. Real-time safe: everything is allocated in [`Dac::new`]; [`Dac::push_period`] and
//! [`Dac::begin_block`] never allocate, lock or make system calls. The output depends only on the
//! sequence of calls, never on time or randomness.
//!
//! Signal path in [`DacMode::Pwm`]:
//!
//! 1. The pin is high for `level / 256` of each carrier period (compare `level * 8` out of a
//!    2048-count wrap), one period after the firmware wrote it (double-buffered compare register).
//! 2. A first-order RC low-pass whose resistance includes the Filter/Vol pot. It is solved exactly
//!    for the piecewise-constant pin voltage, and the decimator sees its period average.
//! 3. The output coupling capacitor into the load: a one-pole high-pass (about 16 Hz).
//! 4. The pot's level law and the output scaling, then the polyphase resampler to the host rate.
//!
//! [`DacMode::Clean`] skips 1-3 and uses the centred level through a fixed 10 kHz one-pole.

// Sample counts and table indices here stay far below 2^52.
#![allow(clippy::cast_precision_loss)]

mod analog;
mod resampler;

#[cfg(test)]
mod tests;

use analog::PwmTables;
use resampler::Resampler;

/// PWM carrier rate: 248 MHz / 2048.
pub const CARRIER_HZ: f64 = 121_093.75;

/// Carrier period in seconds.
const PERIOD: f64 = 1.0 / CARRIER_HZ;
/// Time constant of the Filter/Vol knob smoothing, seconds.
const KNOB_SMOOTHING_S: f64 = 0.020;
/// Smoothed knob values snap to their target once this close (keeps them exactly settled).
const SNAP_EPSILON: f64 = 1e-6;
/// Cutoff of the fixed low-pass in [`DacMode::Clean`], Hz.
pub const CLEAN_LPF_HZ: f64 = 10_000.0;
/// Filter states below this magnitude are flushed to zero (avoids subnormals in silence).
const FLUSH: f64 = 1e-30;

/// Output path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DacMode {
    /// PWM into the analog stage (the sound of the box).
    #[default]
    Pwm,
    /// The held 8-bit value, centred, through a fixed 10 kHz one-pole; no analog colour.
    Clean,
}

/// Component values of the analog output stage. Data-driven so it can be fitted to recordings.
///
/// The Filter/Vol knob position `x ∈ [0, 1]` sets the low-pass resistance
/// `r_fixed + pot_ohms · (1 − x)^taper` and the level factor `x^level_taper`. With the defaults
/// the cutoff is about 9.0 kHz at `x = 1`, 1.4 kHz at `x = 0.5` and 400 Hz at `x → 0`; the
/// coupling high-pass sits at about 16 Hz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalogStage {
    /// Fixed series resistance before the filter cap, ohms.
    pub r_fixed: f64,
    /// Low-pass capacitor, farads.
    pub c_lpf: f64,
    /// Filter/Vol pot track resistance, ohms.
    pub pot_ohms: f64,
    /// Pot taper exponent (1 = linear, >1 = audio-like).
    pub taper: f64,
    /// Output coupling capacitor, farads.
    pub c_couple: f64,
    /// Load seen by the coupling cap, ohms.
    pub r_load: f64,
    /// Gain applied so that a full-scale 8-bit swing peaks at this level (linear, 0.5 = −6 dBFS).
    pub full_scale: f64,
    /// Logic-high voltage of the PWM pin.
    pub v_high: f64,
    /// Exponent of the Filter/Vol level law `x^level_taper` (silent at 0, unity at 1).
    pub level_taper: f64,
}

impl Default for AnalogStage {
    fn default() -> Self {
        Self {
            r_fixed: 465.0,
            c_lpf: 38e-9,
            pot_ohms: 10_000.0,
            taper: 2.0,
            c_couple: 1e-6,
            r_load: 10_000.0,
            full_scale: 0.5,
            v_high: 3.3,
            level_taper: 2.0,
        }
    }
}

impl AnalogStage {
    /// Low-pass time constant at knob position `x` (clamped to `[0, 1]`), seconds.
    #[must_use]
    pub fn tau(&self, x: f64) -> f64 {
        let x = x.clamp(0.0, 1.0);
        (self.r_fixed + self.pot_ohms * (1.0 - x).powf(self.taper)) * self.c_lpf
    }

    /// Low-pass −3 dB frequency at knob position `x`, Hz.
    #[must_use]
    pub fn cutoff_hz(&self, x: f64) -> f64 {
        1.0 / (std::f64::consts::TAU * self.tau(x))
    }

    /// Linear level factor at knob position `x` (0 at `x = 0`, 1 at `x = 1`).
    #[must_use]
    pub fn level(&self, x: f64) -> f64 {
        let x = x.clamp(0.0, 1.0);
        if x <= 0.0 {
            0.0
        } else {
            x.powf(self.level_taper)
        }
    }

    /// Coupling high-pass −3 dB frequency, Hz.
    #[must_use]
    pub fn highpass_hz(&self) -> f64 {
        1.0 / (std::f64::consts::TAU * self.r_load * self.c_couple)
    }
}

/// Host samples produced by one carrier period: 0, 1 or 2 (2 only above 121 kHz host rates).
#[derive(Debug, Clone, Copy, Default)]
pub struct Outputs {
    pub len: usize,
    pub samples: [f32; 2],
}

impl Outputs {
    #[must_use]
    pub fn as_slice(&self) -> &[f32] {
        &self.samples[..self.len]
    }
}

/// One-pole smoother that lands exactly on its target.
#[inline]
fn smooth(value: f64, target: f64, k: f64) -> f64 {
    let next = value + k * (target - value);
    if (target - next).abs() < SNAP_EPSILON {
        target
    } else {
        next
    }
}

/// PWM DAC + analog stage + resampler for one plugin instance.
#[derive(Debug)]
pub struct Dac {
    host_rate: f64,
    mode: DacMode,
    stage: AnalogStage,
    /// Knob target and its per-period smoothed value (drives the cutoff).
    knob_target: f64,
    knob: f64,
    /// Level-law target and its per-period smoothed value.
    gain_target: f64,
    gain: f64,
    smooth_k: f64,
    /// Knob value the PWM tables were built for.
    table_knob: f64,
    tables: PwmTables,
    /// Low-pass capacitor voltage at the start of the current period.
    v_cap: f64,
    /// Coupling high-pass: previous input and output.
    hp_x1: f64,
    hp_y: f64,
    hp_a: f64,
    /// Volts (relative to mid-rail) to output units.
    volts_to_out: f64,
    /// Clean-mode one-pole state and coefficient.
    clean_y: f64,
    clean_b: f64,
    /// Level written in the previous period, heard in the current one.
    pending: u8,
    resampler: Resampler,
}

impl Dac {
    /// `host_rate` is 44.1-192 kHz.
    #[must_use]
    pub fn new(host_rate: f64, stage: AnalogStage) -> Self {
        debug_assert!(
            (8_000.0..2.0 * CARRIER_HZ).contains(&host_rate),
            "host rate {host_rate} out of range"
        );
        let knob = 0.7;
        let gain = stage.level(knob);
        let mut dac = Self {
            host_rate,
            mode: DacMode::Pwm,
            stage,
            knob_target: knob,
            knob,
            gain_target: gain,
            gain,
            smooth_k: -(-PERIOD / KNOB_SMOOTHING_S).exp_m1(),
            table_knob: knob,
            tables: PwmTables::new(stage.tau(knob), PERIOD, stage.v_high),
            v_cap: 0.0,
            hp_x1: 0.0,
            hp_y: 0.0,
            hp_a: (-std::f64::consts::TAU * stage.highpass_hz() * PERIOD).exp(),
            volts_to_out: stage.full_scale / (0.5 * stage.v_high),
            clean_y: 0.0,
            clean_b: -(-std::f64::consts::TAU * CLEAN_LPF_HZ * PERIOD).exp_m1(),
            pending: 128,
            resampler: Resampler::new(CARRIER_HZ, host_rate),
        };
        dac.reset();
        dac
    }

    #[must_use]
    pub fn host_rate(&self) -> f64 {
        self.host_rate
    }

    #[must_use]
    pub fn mode(&self) -> DacMode {
        self.mode
    }

    /// The component values this instance was built with.
    #[must_use]
    pub fn stage(&self) -> &AnalogStage {
        &self.stage
    }

    pub fn set_mode(&mut self, mode: DacMode) {
        self.mode = mode;
    }

    /// Filter/Vol knob, 0..1 (0 = darkest and silent, 1 = brightest and loudest). Smoothed inside.
    #[expect(
        clippy::float_cmp,
        reason = "only an actual change restarts the smoothing"
    )]
    pub fn set_filter_vol(&mut self, x: f32) {
        let x = f64::from(x.clamp(0.0, 1.0));
        if x != self.knob_target {
            self.knob_target = x;
            self.gain_target = self.stage.level(x);
        }
    }

    /// Call once per host block before pushing periods; coefficient tables are rebuilt here at most.
    #[expect(
        clippy::float_cmp,
        reason = "tables are rebuilt whenever the value differs at all"
    )]
    pub fn begin_block(&mut self) {
        if self.knob != self.table_knob {
            self.table_knob = self.knob;
            self.tables
                .rebuild(self.stage.tau(self.knob), PERIOD, self.stage.v_high);
        }
    }

    /// Feeds one carrier period with the level the firmware wrote in that period's ISR. The RP2040
    /// double-buffers the compare register, so the level is heard one period later.
    #[inline]
    pub fn push_period(&mut self, level: u8) -> Outputs {
        let heard = std::mem::replace(&mut self.pending, level);

        self.knob = smooth(self.knob, self.knob_target, self.smooth_k);
        self.gain = smooth(self.gain, self.gain_target, self.smooth_k);

        // Analog path: exact RC over the PWM pulse, period-averaged, then the coupling high-pass.
        let avg = self.tables.step(&mut self.v_cap, heard);
        let mut hp = self.hp_a * (self.hp_y + avg - self.hp_x1);
        if hp.abs() < FLUSH {
            hp = 0.0;
        }
        self.hp_x1 = avg;
        self.hp_y = hp;

        // Clean path: centred held level through a fixed one-pole.
        let centred = (f64::from(heard) - 128.0) / 128.0 * self.stage.full_scale;
        self.clean_y += self.clean_b * (centred * self.gain - self.clean_y);
        if self.clean_y.abs() < FLUSH {
            self.clean_y = 0.0;
        }

        let sample = match self.mode {
            DacMode::Pwm => hp * self.volts_to_out * self.gain,
            DacMode::Clean => self.clean_y,
        };
        self.resampler.push(sample as f32)
    }

    /// Group delay of the resampler in host samples, reported to the host as latency.
    #[must_use]
    pub fn latency_samples(&self) -> u32 {
        self.resampler.delay_output().round() as u32
    }

    /// Clears filter and resampler state (keeps settings). The knob smoothing jumps to its target,
    /// and the analog stage starts settled at silence (level 128).
    pub fn reset(&mut self) {
        self.knob = self.knob_target;
        self.gain = self.gain_target;
        self.begin_block();
        self.pending = 128;
        self.v_cap = self.tables.equilibrium(128);
        let mut v = self.v_cap;
        self.hp_x1 = self.tables.step(&mut v, 128);
        self.hp_y = 0.0;
        self.clean_y = 0.0;
        self.resampler.reset();
    }
}

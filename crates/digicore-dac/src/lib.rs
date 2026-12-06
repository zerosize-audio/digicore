//! The box's audio output, from PWM level to host-rate samples.
//!
//! The firmware writes an 8-bit level (`audio_now`, 128 = silence) once per PWM carrier period
//! (exactly 121 093.75 Hz). [`Dac`] turns that stream into floating-point samples at the host
//! rate. Real-time safe: everything is allocated in [`Dac::new`].
//!
//! PLACEHOLDER: this is a minimal linear-interpolating stand-in with the final API. The full model
//! (PWM duty into an RC low-pass, coupling high-pass, Filter/Vol pot, Clean mode, polyphase
//! resampler) replaces it.

/// PWM carrier rate: 248 MHz / 2048.
pub const CARRIER_HZ: f64 = 121_093.75;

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
}

impl Default for AnalogStage {
    fn default() -> Self {
        Self {
            r_fixed: 1_000.0,
            c_lpf: 17.7e-9,
            pot_ohms: 10_000.0,
            taper: 2.0,
            c_couple: 1e-6,
            r_load: 10_000.0,
            full_scale: 0.5,
            v_high: 3.3,
        }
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

/// PWM DAC + analog stage + resampler for one plugin instance.
#[derive(Debug)]
pub struct Dac {
    host_rate: f64,
    mode: DacMode,
    stage: AnalogStage,
    filter_vol: f32,
    /// Host-sample phase per carrier period.
    step: f64,
    phase: f64,
    prev: f32,
    pending: Option<u8>,
}

impl Dac {
    /// `host_rate` is 44.1-192 kHz.
    #[must_use]
    pub fn new(host_rate: f64, stage: AnalogStage) -> Self {
        Self {
            host_rate,
            mode: DacMode::Pwm,
            stage,
            filter_vol: 0.7,
            step: host_rate / CARRIER_HZ,
            phase: 0.0,
            prev: 0.0,
            pending: None,
        }
    }

    #[must_use]
    pub fn host_rate(&self) -> f64 {
        self.host_rate
    }

    pub fn set_mode(&mut self, mode: DacMode) {
        self.mode = mode;
    }

    /// Filter/Vol knob, 0..1 (0 = darkest and silent, 1 = brightest and loudest). Smoothed inside.
    pub fn set_filter_vol(&mut self, x: f32) {
        self.filter_vol = x.clamp(0.0, 1.0);
    }

    /// Call once per host block before pushing periods; coefficient tables are rebuilt here at most.
    pub fn begin_block(&mut self) {}

    /// Feeds one carrier period with the level the firmware wrote in that period's ISR. The RP2040
    /// double-buffers the compare register, so the level is heard one period later.
    pub fn push_period(&mut self, level: u8) -> Outputs {
        let heard = self.pending.replace(level).unwrap_or(128);
        let x = (f32::from(heard) - 128.0) / 128.0 * self.stage.full_scale as f32 * self.filter_vol;
        let mut out = Outputs::default();
        self.phase += self.step;
        while self.phase >= 1.0 && out.len < 2 {
            self.phase -= 1.0;
            out.samples[out.len] = x;
            out.len += 1;
        }
        self.prev = x;
        out
    }

    /// Group delay of the resampler in host samples, reported to the host as latency.
    #[must_use]
    pub fn latency_samples(&self) -> u32 {
        0
    }

    /// Clears filter and resampler state (keeps settings).
    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.prev = 0.0;
        self.pending = None;
    }
}

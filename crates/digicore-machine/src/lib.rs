//! Digicore machine: the emulated box behind a block-processing API.
//!
//! For now [`Machine`] renders silence: the firmware port, the PWM DAC model and host sync are not
//! written yet. The plugin formats, bundling and CI already run end to end on top of it.

/// The PWM carrier rate as an exact fraction: 248 MHz / 2048 = 484 375 / 4 Hz.
pub const CARRIER_HZ_NUM: u64 = 484_375;
/// Denominator of [`CARRIER_HZ_NUM`].
pub const CARRIER_HZ_DEN: u64 = 4;

/// Emulated `time_us_32()` at a carrier tick: `floor(tick * 1e6 / 121 093.75)`.
#[must_use]
pub fn time_us_at_tick(tick: u64) -> u64 {
    // u128 so that a full u64 tick count cannot overflow.
    (u128::from(tick) * 1_000_000 * u128::from(CARRIER_HZ_DEN) / u128::from(CARRIER_HZ_NUM)) as u64
}

/// One emulated unit. Every plugin instance owns its own.
#[derive(Debug, Default)]
pub struct Machine {
    sample_rate: f32,
}

impl Machine {
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        Self { sample_rate }
    }

    #[must_use]
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Renders one block of mono output. Real-time safe: no allocation, no locks.
    pub fn process(&mut self, out: &mut [f32]) {
        out.fill(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carrier_time_base_is_exact() {
        // One second of carrier ticks is 121 093.75 ticks, so 484 375 ticks are exactly 4 s.
        assert_eq!(time_us_at_tick(484_375), 4_000_000);
        assert_eq!(time_us_at_tick(0), 0);
        assert_eq!(time_us_at_tick(1), 8); // 8.258 us, floored
    }

    #[test]
    fn skeleton_renders_silence() {
        let mut m = Machine::new(48_000.0);
        let mut buf = [1.0_f32; 64];
        m.process(&mut buf);
        assert!(buf.iter().all(|&s| s == 0.0));
    }
}

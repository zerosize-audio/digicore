//! Exact per-period update of the first-order RC low-pass driven by one PWM pulse.
//!
//! Within a carrier period the pin is high for `t_on` and low for `t_off = T - t_on`, so the
//! capacitor voltage follows two exponential segments. Composing them gives an affine map
//! `v' = A·v + B[level]`, and integrating them gives the period average `avg = C·v + D[level]`.
//! `A = exp(-T/τ)` and `C = τ/T·(1 - A)` do not depend on the level; `B` and `D` are tabulated for
//! all 256 levels whenever τ changes.

/// Number of distinct 8-bit levels.
pub(crate) const LEVELS: usize = 256;

/// Exact response of a first-order RC low-pass to an input held at `v_in` for `dt` seconds.
#[inline]
#[must_use]
pub(crate) fn rc_step(v: f64, v_in: f64, dt: f64, tau: f64) -> f64 {
    v_in + (v - v_in) * (-dt / tau).exp()
}

/// Per-level coefficients of one PWM carrier period through the RC low-pass.
#[derive(Debug, Clone)]
pub(crate) struct PwmTables {
    /// Time constant the tables were built for, seconds.
    pub tau: f64,
    /// End-of-period map, `v' = a·v + b[level]`.
    pub a: f64,
    pub b: [f64; LEVELS],
    /// Period average, `avg = c·v + d[level]` (with `v` the start-of-period voltage).
    pub c: f64,
    pub d: [f64; LEVELS],
}

impl PwmTables {
    pub(crate) fn new(tau: f64, period: f64, v_high: f64) -> Self {
        let mut t = Self {
            tau: f64::NAN,
            a: 0.0,
            b: [0.0; LEVELS],
            c: 0.0,
            d: [0.0; LEVELS],
        };
        t.rebuild(tau, period, v_high);
        t
    }

    /// Recomputes every coefficient for time constant `tau`. No allocation.
    pub(crate) fn rebuild(&mut self, tau: f64, period: f64, v_high: f64) {
        self.tau = tau;
        self.a = (-period / tau).exp();
        self.c = tau / period * -(-period / tau).exp_m1();
        for (level, (b, d)) in self.b.iter_mut().zip(self.d.iter_mut()).enumerate() {
            // Compare value `level * 8` out of a 2048-count wrap.
            let t_on = level as f64 / LEVELS as f64 * period;
            let one_minus_a_on = -(-t_on / tau).exp_m1();
            let a_off = (-(period - t_on) / tau).exp();
            // End-of-period voltage starting from 0 V: the high segment, then the low one.
            *b = rc_step(rc_step(0.0, v_high, t_on, tau), 0.0, period - t_on, tau);
            *d = v_high / period * (t_on - tau * one_minus_a_on * a_off);
        }
    }

    /// Advances the capacitor voltage `v` by one period at `level`; returns the period average.
    #[inline]
    pub(crate) fn step(&self, v: &mut f64, level: u8) -> f64 {
        let i = level as usize;
        let avg = self.c * *v + self.d[i];
        *v = self.a * *v + self.b[i];
        avg
    }

    /// Periodic steady-state start-of-period voltage for a constant `level`.
    pub(crate) fn equilibrium(&self, level: u8) -> f64 {
        self.b[level as usize] / (1.0 - self.a)
    }
}

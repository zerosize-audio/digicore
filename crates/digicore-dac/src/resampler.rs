//! Fixed-ratio polyphase windowed-sinc resampler, carrier rate to host rate.
//!
//! The prototype low-pass is a Kaiser-windowed sinc sampled at [`PHASES`] fractional offsets per
//! input sample; the output at an arbitrary fractional position is a linear blend of the dot
//! products with the two neighbouring phases. The kernel spans [`HOST_TAPS`] samples of the slower
//! of the two rates, so the transition band scales with the host rate when decimating.

use crate::Outputs;

/// Kernel length in samples of the slower rate (host rate when decimating).
pub(crate) const HOST_TAPS: usize = 64;
/// Fractional phases per input sample in the coefficient table.
pub(crate) const PHASES: usize = 256;
/// Kaiser window shape parameter (about 90 dB stop-band).
pub(crate) const KAISER_BETA: f64 = 9.0;
/// Upper bound on the pass-band edge regardless of the host rate.
const MAX_CUTOFF_HZ: f64 = 20_000.0;
/// Pass-band edge as a fraction of the host rate, for low host rates.
const CUTOFF_FRACTION: f64 = 0.45;

/// Polyphase resampler state and tables. Everything is allocated in [`Resampler::new`].
#[derive(Debug, Clone)]
pub(crate) struct Resampler {
    /// Taps per phase, in input samples (always `2 * half`).
    taps: usize,
    /// Half the tap count; the group delay in input samples.
    half: usize,
    /// `(PHASES + 1) * taps` coefficients, row `p` holds the kernel at fractional offset `p / PHASES`.
    table: Vec<f32>,
    /// Input history written twice (`i` and `i + taps`) so the latest `taps` samples are contiguous.
    hist: Vec<f32>,
    pos: usize,
    /// Position of the next output relative to the newest computable instant, in input samples;
    /// `[1, 1 + step)` between pushes.
    next: f64,
    /// Input samples per output sample.
    step: f64,
}

/// Zeroth-order modified Bessel function of the first kind (power series).
fn bessel_i0(x: f64) -> f64 {
    let q = 0.25 * x * x;
    let mut term = 1.0;
    let mut sum = 1.0;
    let mut k = 1.0;
    while term > 1e-17 * sum {
        term *= q / (k * k);
        sum += term;
        k += 1.0;
    }
    sum
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-12 {
        1.0
    } else {
        let px = std::f64::consts::PI * x;
        px.sin() / px
    }
}

impl Resampler {
    /// Resampler from `in_rate` to `out_rate` (both in Hz).
    pub(crate) fn new(in_rate: f64, out_rate: f64) -> Self {
        let step = in_rate / out_rate;
        // Kernel half-width in input samples: HOST_TAPS / 2 samples of the slower rate.
        let half_width = HOST_TAPS as f64 / 2.0 * step.max(1.0);
        let half = half_width.ceil() as usize;
        let taps = 2 * half;
        let cutoff = (CUTOFF_FRACTION * out_rate).min(MAX_CUTOFF_HZ) / in_rate;
        let i0_beta = bessel_i0(KAISER_BETA);

        let mut table = vec![0.0_f32; (PHASES + 1) * taps];
        let mut row = vec![0.0_f64; taps];
        for (p, out_row) in table.chunks_exact_mut(taps).enumerate() {
            let frac = p as f64 / PHASES as f64;
            for (i, h) in row.iter_mut().enumerate() {
                // Distance from the output instant to window slot `i` (oldest first).
                let u = frac + half as f64 - 1.0 - i as f64;
                let r = u / half_width;
                *h = if r.abs() < 1.0 {
                    let w = bessel_i0(KAISER_BETA * (1.0 - r * r).sqrt()) / i0_beta;
                    2.0 * cutoff * sinc(2.0 * cutoff * u) * w
                } else {
                    0.0
                };
            }
            // Unity DC gain for every phase.
            let sum: f64 = row.iter().sum();
            for (o, h) in out_row.iter_mut().zip(&row) {
                *o = (h / sum) as f32;
            }
        }

        Self {
            taps,
            half,
            table,
            hist: vec![0.0; 2 * taps],
            pos: 0,
            next: 1.0,
            step,
        }
    }

    /// Group delay in input samples.
    #[cfg(test)]
    pub(crate) fn delay_input(&self) -> usize {
        self.half
    }

    /// Group delay in output samples (unrounded).
    pub(crate) fn delay_output(&self) -> f64 {
        self.half as f64 / self.step
    }

    pub(crate) fn reset(&mut self) {
        self.hist.fill(0.0);
        self.pos = 0;
        self.next = 1.0;
    }

    /// Pushes one input sample and returns the output samples that became computable.
    #[inline]
    pub(crate) fn push(&mut self, sample: f32) -> Outputs {
        let taps = self.taps;
        self.hist[self.pos] = sample;
        self.hist[self.pos + taps] = sample;
        self.pos += 1;
        if self.pos == taps {
            self.pos = 0;
        }
        self.next -= 1.0;

        let mut out = Outputs::default();
        while self.next < 1.0 && out.len < 2 {
            let window = &self.hist[self.pos..self.pos + taps];
            let scaled = self.next.max(0.0) * PHASES as f64;
            let phase = (scaled as usize).min(PHASES - 1);
            let frac = (scaled - phase as f64) as f32;
            let row0 = &self.table[phase * taps..(phase + 1) * taps];
            let row1 = &self.table[(phase + 1) * taps..(phase + 2) * taps];
            let (lo, hi) = dot2(window, row0, row1);
            out.samples[out.len] = lo + frac * (hi - lo);
            out.len += 1;
            self.next += self.step;
        }
        out
    }
}

/// Two dot products of `x` with `a` and `b`, in a fixed summation order (deterministic and
/// vectorisable: eight independent lanes, combined pairwise at the end).
#[inline]
fn dot2(x: &[f32], a: &[f32], b: &[f32]) -> (f32, f32) {
    const LANES: usize = 8;
    let mut acc_a = [0.0_f32; LANES];
    let mut acc_b = [0.0_f32; LANES];
    let (xc, xr) = x.as_chunks::<LANES>();
    let (ac, ar) = a.as_chunks::<LANES>();
    let (bc, br) = b.as_chunks::<LANES>();
    for ((xs, as_), bs) in xc.iter().zip(ac).zip(bc) {
        for l in 0..LANES {
            acc_a[l] += xs[l] * as_[l];
            acc_b[l] += xs[l] * bs[l];
        }
    }
    for ((&xv, &av), &bv) in xr.iter().zip(ar).zip(br) {
        acc_a[0] += xv * av;
        acc_b[0] += xv * bv;
    }
    let fold = |v: [f32; LANES]| ((v[0] + v[4]) + (v[1] + v[5])) + ((v[2] + v[6]) + (v[3] + v[7]));
    (fold(acc_a), fold(acc_b))
}

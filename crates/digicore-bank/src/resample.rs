//! Band-limited sample-rate conversion with a Kaiser-windowed sinc.
//!
//! The kernel is defined in units of the *lower* of the two rates: it has [`HALF_TAPS`] zero
//! crossings per side and a cutoff of [`CUTOFF`] of that rate (10.8 kHz when going down to
//! 24 kHz), so the stop band starts just below Nyquist. Coefficients are precomputed per phase
//! (exactly when the rate ratio has at most [`MAX_PHASES`] phases, otherwise interpolated
//! between [`MAX_PHASES`] tabulated phases) and each phase is normalised to unity DC gain.

use crate::dmath;

/// Kernel half-width in periods of the lower rate.
const HALF_TAPS: f64 = 32.0;
/// Cutoff as a fraction of the lower rate.
const CUTOFF: f64 = 0.45;
/// Kaiser β: about 80 dB of stop-band rejection.
const KAISER_BETA: f64 = 8.0;
/// Largest exact polyphase table; finer ratios interpolate between this many phases.
const MAX_PHASES: u64 = 1024;

const fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// The kernel at `u` periods of the lower rate from its centre.
fn kernel(u: f64) -> f64 {
    let w = u / HALF_TAPS;
    if w.abs() >= 1.0 {
        return 0.0;
    }
    let x = 2.0 * CUTOFF * u;
    let sinc = if x == 0.0 {
        1.0
    } else {
        dmath::sin(std::f64::consts::PI * x) / (std::f64::consts::PI * x)
    };
    let window =
        dmath::bessel_i0(KAISER_BETA * (1.0 - w * w).sqrt()) / dmath::bessel_i0(KAISER_BETA);
    sinc * window
}

/// Dot product with eight independent lanes (vectorisable, and still a fixed summation order).
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = [0f32; 8];
    let (ac, bc) = (a.chunks_exact(8), b.chunks_exact(8));
    let tail: f32 = ac
        .remainder()
        .iter()
        .zip(bc.remainder())
        .map(|(x, y)| x * y)
        .sum();
    for (x, y) in ac.zip(bc) {
        for l in 0..8 {
            acc[l] += x[l] * y[l];
        }
    }
    acc.iter().sum::<f32>() + tail
}

/// Resamples mono `input` from `rate_in` to `rate_out`, producing exactly `out_len` frames.
/// Output frame `n` sits at input time `n * rate_in / rate_out`; the input is zero outside its
/// bounds.
pub fn resample(input: &[f32], rate_in: u32, rate_out: u32, out_len: usize) -> Vec<f32> {
    let rate_in = u64::from(rate_in.max(1));
    let rate_out = u64::from(rate_out.max(1));
    if rate_in == rate_out {
        let mut out = input.to_vec();
        out.resize(out_len, 0.0);
        return out;
    }
    let g = gcd(rate_in, rate_out);
    let step = rate_in / g; // input frames per `phases` output frames
    let phases = rate_out / g;
    // One kernel unit spans `scale` input frames.
    let scale = (rate_in as f64 / rate_out as f64).max(1.0);
    let half = (HALF_TAPS * scale).ceil() as usize + 2;
    let width = 2 * half + 1;

    let rows = phases.min(MAX_PHASES) as usize;
    let exact = phases <= MAX_PHASES;
    // Row `j` is the filter for a fractional position `j / rows` input frames past the base
    // frame; row `rows` (position 1.0) is kept for interpolation.
    let mut table = vec![0f32; (rows + 1) * width];
    for (j, row) in table.chunks_exact_mut(width).enumerate() {
        let frac = j as f64 / rows as f64;
        let mut coeffs = vec![0f64; width];
        for (t, c) in coeffs.iter_mut().enumerate() {
            let k = t as f64 - half as f64;
            *c = kernel((k - frac) / scale);
        }
        let sum: f64 = coeffs.iter().sum();
        for (dst, c) in row.iter_mut().zip(&coeffs) {
            *dst = (c / sum) as f32;
        }
    }

    // Zero-pad so every tap window is in bounds.
    let mut padded = vec![0f32; input.len() + 2 * half + 2];
    padded[half..half + input.len()].copy_from_slice(input);

    let mut scratch = vec![0f32; width];
    let mut out = Vec::with_capacity(out_len);
    for n in 0..out_len as u64 {
        let pos = n * step;
        let base = (pos / phases) as usize;
        let rem = pos % phases;
        // Taps cover input frames base - half ..= base + half, i.e. padded[base .. base + width].
        let Some(window) = padded.get(base..base + width) else {
            out.push(0.0);
            continue;
        };
        let y = if exact {
            let r = rem as usize;
            dot(&table[r * width..(r + 1) * width], window)
        } else {
            let x = rem as f64 * rows as f64 / phases as f64;
            let j = x.floor() as usize;
            let t = (x - j as f64) as f32;
            let (a, b) = (
                &table[j * width..(j + 1) * width],
                &table[(j + 1) * width..(j + 2) * width],
            );
            for ((s, &ca), &cb) in scratch.iter_mut().zip(a).zip(b) {
                *s = ca + (cb - ca) * t;
            }
            dot(&scratch, window)
        };
        out.push(y);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f64, rate: u32, secs: f64) -> Vec<f32> {
        let n = (secs * f64::from(rate)) as usize;
        (0..n)
            .map(|i| (std::f64::consts::TAU * freq * i as f64 / f64::from(rate)).sin() as f32)
            .collect()
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / x.len() as f64).sqrt()
    }

    #[test]
    fn passband_is_flat_and_stopband_is_rejected() {
        for &rate in &[44_100u32, 48_000, 96_000, 44_101] {
            let len = |x: &[f32]| (x.len() as u64 * 24_000 / u64::from(rate)) as usize;
            let pass = tone(1000.0, rate, 1.0);
            let y = resample(&pass, rate, 24_000, len(&pass));
            let mid = &y[2000..y.len() - 2000];
            assert!(
                (rms(mid) - 0.5f64.sqrt()).abs() < 0.01,
                "{rate}: {}",
                rms(mid)
            );
            // 15 kHz would alias to 9 kHz without filtering.
            let stop = tone(15_000.0, rate, 1.0);
            let y = resample(&stop, rate, 24_000, len(&stop));
            let mid = &y[2000..y.len() - 2000];
            assert!(rms(mid) < 1e-3, "{rate}: {}", rms(mid));
        }
    }

    #[test]
    fn upsampling_preserves_a_tone() {
        let x = tone(2000.0, 22_050, 1.0);
        let y = resample(&x, 22_050, 24_000, 24_000);
        let mid = &y[2000..22_000];
        assert!((rms(mid) - 0.5f64.sqrt()).abs() < 0.01);
    }
}

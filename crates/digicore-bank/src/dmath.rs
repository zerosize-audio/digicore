//! Transcendental functions built only from IEEE-754 basic operations (which are correctly
//! rounded everywhere), so that the factory bank and the resampler's filter coefficients come out
//! bit-identical on every platform, whatever the system maths library does.

use std::f64::consts::{FRAC_PI_2, LN_2, PI, TAU};

/// `sin(x)`, accurate to a few ulp for |x| up to a few thousand.
pub fn sin(x: f64) -> f64 {
    // Reduce to [-π, π], then fold into [-π/2, π/2].
    let k = (x / TAU + 0.5).floor();
    let mut r = x - k * TAU;
    if r > FRAC_PI_2 {
        r = PI - r;
    } else if r < -FRAC_PI_2 {
        r = -PI - r;
    }
    // Taylor series to r^23 in Horner form: the last term is below 1e-17 for |r| ≤ π/2.
    let r2 = r * r;
    let mut s = 1.0;
    for n in (1..=11u32).rev() {
        let d = f64::from(2 * n) * f64::from(2 * n + 1);
        s = 1.0 - s * r2 / d;
    }
    r * s
}

pub fn cos(x: f64) -> f64 {
    sin(x + FRAC_PI_2)
}

pub fn tan(x: f64) -> f64 {
    sin(x) / cos(x)
}

/// `e^x`.
pub fn exp(x: f64) -> f64 {
    if x < -700.0 {
        return 0.0;
    }
    let x = x.min(700.0);
    let k = (x / LN_2 + 0.5).floor();
    let r = x - k * LN_2;
    // |r| ≤ ln2/2: Taylor to r^17.
    let mut s = 1.0;
    for n in (1..=17u32).rev() {
        s = 1.0 + s * r / f64::from(n);
    }
    // 2^k by building the exponent bits directly (k is within the normal range here).
    let scale = f64::from_bits(((k as i64 + 1023) as u64) << 52);
    s * scale
}

/// Per-sample multiplier that makes an envelope fall by 1/e every `tau` seconds.
pub fn decay(tau: f64, fs: f64) -> f64 {
    exp(-1.0 / (tau * fs))
}

/// Modified Bessel function of the first kind, order 0.
pub fn bessel_i0(x: f64) -> f64 {
    let h = 0.5 * x;
    let mut term = 1.0;
    let mut sum = 1.0;
    for k in 1..200u32 {
        let f = h / f64::from(k);
        term *= f * f;
        sum += term;
        if term < sum * 1e-18 {
            break;
        }
    }
    sum
}

/// A rational approximation of `tanh`, clamped to ±1: a cheap, smooth soft clipper.
pub fn soft_clip(x: f64) -> f64 {
    let x = x.clamp(-3.0, 3.0);
    let x2 = x * x;
    x * (27.0 + x2) / (27.0 + 9.0 * x2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::float_cmp)]
    fn matches_std_closely() {
        for i in -2000..2000 {
            let x = f64::from(i) * 0.0137;
            assert!((sin(x) - x.sin()).abs() < 1e-13, "sin {x}");
            assert!((cos(x) - x.cos()).abs() < 1e-13, "cos {x}");
        }
        for i in -400..400 {
            let x = f64::from(i) * 0.05;
            assert!(((exp(x) - x.exp()) / x.exp()).abs() < 1e-14, "exp {x}");
        }
        assert_eq!(exp(0.0), 1.0);
        assert!((bessel_i0(1.0) - 1.266_065_877_752_008_4).abs() < 1e-14);
        assert!((bessel_i0(8.0) - 427.564_115_721_804_7).abs() < 1e-9);
    }
}

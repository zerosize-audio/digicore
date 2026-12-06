#![allow(clippy::many_single_char_names, clippy::similar_names)]

use std::f64::consts::TAU;

use super::analog::{PwmTables, rc_step};
use super::resampler::Resampler;
use super::{AnalogStage, CARRIER_HZ, CLEAN_LPF_HZ, Dac, DacMode, PERIOD};

/// Small deterministic generator (xorshift64*).
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn level(&mut self) -> u8 {
        (self.next_u64() >> 56) as u8
    }

    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1_u64 << 53) as f64
    }
}

#[derive(Clone, Copy)]
struct Complex {
    re: f64,
    im: f64,
}

impl Complex {
    fn mul(self, o: Self) -> Self {
        Self {
            re: self.re * o.re - self.im * o.im,
            im: self.re * o.im + self.im * o.re,
        }
    }

    fn norm_sqr(self) -> f64 {
        self.re * self.re + self.im * self.im
    }
}

/// In-place iterative radix-2 FFT (length must be a power of two).
fn fft(buf: &mut [Complex]) {
    let n = buf.len();
    assert!(n.is_power_of_two());
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            buf.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -TAU / len as f64;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let w = Complex {
                    re: (ang * k as f64).cos(),
                    im: (ang * k as f64).sin(),
                };
                let a = buf[start + k];
                let b = buf[start + k + len / 2].mul(w);
                buf[start + k] = Complex {
                    re: a.re + b.re,
                    im: a.im + b.im,
                };
                buf[start + k + len / 2] = Complex {
                    re: a.re - b.re,
                    im: a.im - b.im,
                };
            }
        }
        len <<= 1;
    }
}

/// Magnitude spectrum (bins 0..=n/2) of `x` with a 4-term Blackman-Harris window, normalised so a
/// full-bin sine of amplitude 1 reads 1.
fn spectrum(x: &[f32]) -> Vec<f64> {
    let n = x.len();
    let (a0, a1, a2, a3) = (0.358_75, 0.488_29, 0.141_28, 0.011_68);
    let mut buf: Vec<Complex> = x
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let t = TAU * i as f64 / n as f64;
            let w = a0 - a1 * t.cos() + a2 * (2.0 * t).cos() - a3 * (3.0 * t).cos();
            Complex {
                re: f64::from(v) * w,
                im: 0.0,
            }
        })
        .collect();
    fft(&mut buf);
    let norm = 2.0 / (a0 * n as f64);
    buf[..=n / 2]
        .iter()
        .map(|c| c.norm_sqr().sqrt() * norm)
        .collect()
}

/// Amplitude of a tone near `bin` from the power in its main lobe (independent of where the tone
/// falls between bins). 2.0044 bins is the equivalent noise bandwidth of the window.
fn tone_amplitude(spec: &[f64], bin: usize) -> f64 {
    (spec[bin - 4..=bin + 4].iter().map(|a| a * a).sum::<f64>() / 2.0044).sqrt()
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

/// Pushes `levels` through `dac` (one block per call) and collects the host samples.
fn run(dac: &mut Dac, levels: impl IntoIterator<Item = u8>) -> Vec<f32> {
    let mut out = Vec::new();
    dac.begin_block();
    for l in levels {
        out.extend_from_slice(dac.push_period(l).as_slice());
    }
    out
}

fn dac_at(host: f64, x: f32, mode: DacMode) -> Dac {
    let mut dac = Dac::new(host, AnalogStage::default());
    dac.set_mode(mode);
    dac.set_filter_vol(x);
    dac.reset();
    dac
}

#[test]
fn rc_step_matches_analytic_step_response() {
    let tau = AnalogStage::default().tau(1.0);
    let v_in = 3.3;
    let mut v = 0.0;
    let mut t = 0.0;
    // Irregular sub-steps, as the PWM edges produce.
    let mut rng = Rng(7);
    for _ in 0..20_000 {
        let dt = rng.unit() * PERIOD;
        v = rc_step(v, v_in, dt, tau);
        t += dt;
        let exact = v_in * (1.0 - (-t / tau).exp());
        assert!((v - exact).abs() < 1e-6, "t={t} v={v} exact={exact}");
    }
}

#[test]
fn pwm_tables_match_piecewise_solution() {
    let stage = AnalogStage::default();
    for x in [0.0, 0.3, 1.0] {
        let tau = stage.tau(x);
        let tables = PwmTables::new(tau, PERIOD, stage.v_high);
        for level in [0_u8, 1, 64, 128, 200, 255] {
            let t_on = f64::from(level) / 256.0 * PERIOD;
            let mut v = 0.0;
            let mut t = 0.0;
            for _ in 0..400 {
                let v0 = v;
                let avg = tables.step(&mut v, level);
                // Reference: closed-form step response of each segment, integrated numerically.
                let segments = [(stage.v_high, t_on), (0.0, PERIOD - t_on)];
                let mut vr = v0;
                let mut integral = 0.0;
                for (vin, len) in segments {
                    let n = 200;
                    let h = len / f64::from(n);
                    let f = |s: f64| vin + (vr - vin) * (-s / tau).exp();
                    let mut acc = f(0.0) + f(len);
                    for k in 1..n {
                        acc += f(f64::from(k) * h) * if k % 2 == 1 { 4.0 } else { 2.0 };
                    }
                    integral += acc * h / 3.0;
                    vr = rc_step(vr, vin, len, tau);
                }
                t += PERIOD;
                assert!((v - vr).abs() < 1e-6, "x={x} level={level} t={t}");
                assert!(
                    (avg - integral / PERIOD).abs() < 1e-6,
                    "x={x} level={level} t={t}"
                );
            }
            // Settles towards the duty-cycle average.
            let dc = stage.v_high * f64::from(level) / 256.0;
            let mut v_avg = v;
            let settled = (0..20_000).map(|_| tables.step(&mut v_avg, level)).last();
            assert!((settled.unwrap() - dc).abs() < 1e-6);
        }
    }
}

#[test]
fn default_cutoffs_hit_targets() {
    let s = AnalogStage::default();
    assert!(
        (s.cutoff_hz(1.0) - 9_000.0).abs() < 100.0,
        "{}",
        s.cutoff_hz(1.0)
    );
    assert!(
        (s.cutoff_hz(0.0) - 400.0).abs() < 10.0,
        "{}",
        s.cutoff_hz(0.0)
    );
    assert!((s.highpass_hz() - 16.0).abs() < 0.5, "{}", s.highpass_hz());
    assert!(s.level(0.0) == 0.0 && (s.level(1.0) - 1.0).abs() < 1e-12);
}

/// Cross-spectral estimate of the PWM-mode transfer function from random levels, compared with the
/// configured analog RC low-pass and coupling high-pass.
#[test]
fn pwm_magnitude_response_matches_rc_and_highpass() {
    let host = 48_000.0;
    let mut dac = dac_at(host, 1.0, DacMode::Pwm);
    let stage = *dac.stage();
    let mut rng = Rng(0x1234_5678);
    let periods = 4 * CARRIER_HZ as usize;
    let levels: Vec<u8> = (0..periods).map(|_| rng.level()).collect();
    let y = run(&mut dac, levels.iter().copied());
    let u: Vec<f64> = levels
        .iter()
        .map(|&l| (f64::from(l) - 128.0) / 128.0)
        .collect();

    // Output sample m stands for input instant m·R − delay (in periods), plus the one-period
    // compare-register delay and half a period for the averaging.
    let r = CARRIER_HZ / host;
    let delay = Resampler::new(CARRIER_HZ, host).delay_input() as f64;
    let out_time = |m: usize| (m as f64 * r - delay - 1.5) * PERIOD;

    let seg = 16_384_usize; // input periods per segment
    let seg_s = seg as f64 * PERIOD;
    let hann = |t: f64| {
        if (0.0..seg_s).contains(&t) {
            0.5 - 0.5 * (TAU * t / seg_s).cos()
        } else {
            0.0
        }
    };
    let count = (periods - 2_000 - seg) / (seg / 2);
    let starts: Vec<usize> = (1..count).map(|k| k * seg / 2).collect();

    let mut worst: f64 = 0.0;
    let mut f = 50.0;
    while f <= 10_000.0 {
        let w = TAU * f;
        let (mut sxy_re, mut sxy_im, mut sxx) = (0.0, 0.0, 0.0);
        for &s in &starts {
            let t0 = s as f64 * PERIOD;
            let (mut xr, mut xi) = (0.0, 0.0);
            for (n, &un) in u[s..s + seg].iter().enumerate() {
                let t = n as f64 * PERIOD;
                let a = un * hann(t);
                xr += a * (w * t).cos();
                xi -= a * (w * t).sin();
            }
            let m0 = ((t0 / PERIOD + delay + 1.5) / r).floor() as usize;
            let (mut yr, mut yi) = (0.0, 0.0);
            for (m, &ym) in y.iter().enumerate().skip(m0.saturating_sub(2)) {
                let t = out_time(m) - t0;
                if t >= seg_s {
                    break;
                }
                let a = f64::from(ym) * hann(t);
                yr += a * (w * t).cos();
                yi -= a * (w * t).sin();
            }
            // Y·conj(X), with Y scaled from host-rate to carrier-rate sums.
            sxy_re += r * (yr * xr + yi * xi);
            sxy_im += r * (yi * xr - yr * xi);
            sxx += xr * xr + xi * xi;
        }
        let measured = (sxy_re * sxy_re + sxy_im * sxy_im).sqrt() / sxx / stage.full_scale;
        let fc = stage.cutoff_hz(1.0);
        let fh = stage.highpass_hz();
        let lp = 1.0 / (1.0 + (f / fc).powi(2)).sqrt();
        let hp = (f / fh) / (1.0 + (f / fh).powi(2)).sqrt();
        let err = db(measured) - db(lp * hp);
        worst = worst.max(err.abs());
        assert!(err.abs() <= 0.5, "f={f:.0} Hz: error {err:.3} dB");
        f *= 1.25;
    }
    eprintln!("PWM magnitude response worst error: {worst:.3} dB");
}

/// 8-bit sine levels at the carrier rate (TPDF-dithered so the quantisation error is noise).
fn sine_levels(freq: f64, amp: f64, n: usize, seed: u64) -> Vec<u8> {
    let mut rng = Rng(seed);
    (0..n)
        .map(|i| {
            let s = 128.0 + amp * (TAU * freq * i as f64 * PERIOD).sin();
            let d = rng.unit() - rng.unit();
            (s + d).round().clamp(0.0, 255.0) as u8
        })
        .collect()
}

#[test]
fn clean_mode_is_clean_at_48k() {
    let host = 48_000.0;
    let n = 1 << 16;
    let skip = 4_096;
    let periods = ((n + skip + 200) as f64 * CARRIER_HZ / host) as usize;

    let mut dac = dac_at(host, 1.0, DacMode::Clean);
    let y = run(&mut dac, sine_levels(1_000.0, 120.0, periods, 3));
    let spec = spectrum(&y[skip..skip + n]);
    let bin_hz = host / n as f64;
    let fund_bin = (1_000.0 / bin_hz).round() as usize;
    let fund = tone_amplitude(&spec, fund_bin);
    // 120/128 of full scale through the 10 kHz one-pole (−0.04 dB at 1 kHz).
    assert!(
        (db(fund) - db(0.5 * 120.0 / 128.0)).abs() < 0.2,
        "{}",
        db(fund)
    );
    let spur = spec
        .iter()
        .enumerate()
        .filter(|&(k, _)| k > 4 && k.abs_diff(fund_bin) > 6)
        .map(|(_, &v)| v)
        .fold(0.0, f64::max);
    let rel = db(spur / fund);
    eprintln!("clean 1 kHz: worst spurious {rel:.1} dB re fundamental");
    assert!(rel <= -70.0, "worst spurious {rel:.1} dB");

    // 30 kHz (above the host Nyquist): its alias at 18 kHz must be at least 70 dB down from what
    // the clean low-pass alone would pass.
    let mut dac = dac_at(host, 1.0, DacMode::Clean);
    let y = run(&mut dac, sine_levels(30_000.0, 120.0, periods, 4));
    let spec = spectrum(&y[skip..skip + n]);
    let alias_bin = (18_000.0 / bin_hz).round() as usize;
    let alias = tone_amplitude(&spec, alias_bin);
    let lpf = 1.0 / (1.0 + (30_000.0 / CLEAN_LPF_HZ).powi(2)).sqrt();
    let atten = db(alias / (0.5 * 120.0 / 128.0 * lpf));
    eprintln!("clean 30 kHz: alias at 18 kHz {atten:.1} dB");
    assert!(atten <= -70.0, "30 kHz alias only {atten:.1} dB down");
}

#[test]
fn output_is_deterministic_and_block_independent() {
    for mode in [DacMode::Pwm, DacMode::Clean] {
        let mut rng = Rng(99);
        let levels: Vec<u8> = (0..50_000).map(|_| rng.level()).collect();
        let mut a = dac_at(96_000.0, 0.8, mode);
        let ya = run(&mut a, levels.iter().copied());

        let mut b = dac_at(96_000.0, 0.8, mode);
        let mut yb = Vec::new();
        let mut i = 0;
        let mut size = 1;
        while i < levels.len() {
            b.begin_block();
            for &l in &levels[i..(i + size).min(levels.len())] {
                yb.extend_from_slice(b.push_period(l).as_slice());
            }
            i += size;
            size = size * 7 % 1_013 + 1;
        }
        assert_eq!(ya.len(), yb.len());
        assert!(ya.iter().zip(&yb).all(|(p, q)| p.to_bits() == q.to_bits()));

        // After reset the same input reproduces the same output.
        a.reset();
        let yc = run(&mut a, levels.iter().copied());
        assert!(ya.iter().zip(&yc).all(|(p, q)| p.to_bits() == q.to_bits()));
    }
}

#[test]
fn knob_at_zero_is_silent() {
    for mode in [DacMode::Pwm, DacMode::Clean] {
        let mut dac = dac_at(44_100.0, 0.0, mode);
        let mut rng = Rng(5);
        let y = run(&mut dac, (0..100_000).map(|_| rng.level()));
        assert!(y.iter().all(|&v| v == 0.0), "{mode:?}");
    }
}

#[test]
fn full_swing_peaks_near_full_scale() {
    for mode in [DacMode::Pwm, DacMode::Clean] {
        let mut dac = dac_at(48_000.0, 1.0, mode);
        let f = 200.0;
        let levels = (0..CARRIER_HZ as usize).map(|i| {
            let s = 127.5 + 127.5 * (TAU * f * i as f64 * PERIOD).sin();
            s.round() as u8
        });
        let y = run(&mut dac, levels);
        // Skip the coupling high-pass settling.
        let peak = y[24_000..].iter().fold(0.0_f32, |m, v| m.max(v.abs()));
        let fs = dac.stage().full_scale as f32;
        assert!((peak - fs).abs() < 0.02 * fs, "{mode:?}: peak {peak}");
    }
}

#[test]
fn knob_level_and_smoothing() {
    let mut dac = dac_at(48_000.0, 1.0, DacMode::Clean);
    let constant = |dac: &mut Dac| -> f32 {
        let y = run(dac, std::iter::repeat_n(192_u8, 20_000));
        *y.last().unwrap()
    };
    let loud = constant(&mut dac);
    assert!((f64::from(loud) - 0.25).abs() < 1e-4, "{loud}");
    dac.set_filter_vol(0.5);
    // Smoothed: one period later the level has barely moved.
    let y = run(&mut dac, std::iter::repeat_n(192_u8, 2));
    assert!((y.last().copied().unwrap_or(loud) - loud).abs() < 0.01);
    for _ in 0..30 {
        constant(&mut dac);
    }
    let half = constant(&mut dac);
    let expected = 0.25 * AnalogStage::default().level(0.5);
    assert!((f64::from(half) - expected).abs() < 1e-4, "{half}");
}

#[test]
fn latency_matches_resampler_half_length() {
    for (host, expected) in [
        (44_100.0, 32),
        (48_000.0, 32),
        (88_200.0, 32),
        (96_000.0, 33),
        (176_400.0, 47),
        (192_000.0, 51),
    ] {
        let dac = Dac::new(host, AnalogStage::default());
        let lat = dac.latency_samples();
        eprintln!("latency at {host} Hz: {lat} samples");
        assert_eq!(lat, expected, "{host}");

        // Impulse into the resampler: the centroid of the response sits `latency` host samples
        // after the impulse's own host-time position.
        let mut rs = Resampler::new(CARRIER_HZ, host);
        let k = 1_000;
        let mut y = Vec::new();
        for n in 0..k + 2_000 {
            let o = rs.push(if n == k { 1.0 } else { 0.0 });
            y.extend_from_slice(o.as_slice());
        }
        let sum: f64 = y.iter().map(|&v| f64::from(v)).sum();
        let centroid: f64 = y
            .iter()
            .enumerate()
            .map(|(m, &v)| m as f64 * f64::from(v))
            .sum::<f64>()
            / sum;
        let ideal = k as f64 * host / CARRIER_HZ + rs.delay_output();
        assert!(
            (centroid - ideal).abs() < 0.01,
            "{host}: {centroid} vs {ideal}"
        );
        assert!(f64::from(lat) > 0.0 && (f64::from(lat) - rs.delay_output()).abs() <= 0.5);
    }
}

#[test]
fn outputs_per_period_follow_the_rate() {
    for host in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
        let mut dac = Dac::new(host, AnalogStage::default());
        let periods = CARRIER_HZ as usize;
        let mut total = 0;
        for _ in 0..periods {
            let o = dac.push_period(128);
            assert!(o.len <= 2);
            assert!(host > CARRIER_HZ || o.len <= 1);
            total += o.len;
        }
        let expected = periods as f64 * host / CARRIER_HZ;
        assert!((total as f64 - expected).abs() <= 2.0, "{host}: {total}");
    }
}

#[test]
fn resampler_passband_is_flat() {
    // A slow sine through the resampler alone keeps its amplitude.
    let host = 44_100.0;
    let mut rs = Resampler::new(CARRIER_HZ, host);
    let f = 5_000.0;
    let mut y = Vec::new();
    for n in 0..200_000 {
        let x = (TAU * f * n as f64 / CARRIER_HZ).sin() as f32;
        y.extend_from_slice(rs.push(x).as_slice());
    }
    let peak = y[1_000..].iter().fold(0.0_f32, |m, v| m.max(v.abs()));
    assert!((peak - 1.0).abs() < 1e-3, "{peak}");
}

/// Not a pass/fail test: prints the cost of `push_period` (run with `--release -- --ignored`).
#[test]
#[ignore = "timing only"]
fn push_period_cost() {
    for host in [48_000.0, 192_000.0] {
        let mut dac = Dac::new(host, AnalogStage::default());
        let mut rng = Rng(1);
        let levels: Vec<u8> = (0..CARRIER_HZ as usize).map(|_| rng.level()).collect();
        let start = std::time::Instant::now();
        let mut acc = 0.0_f32;
        for _ in 0..10 {
            dac.begin_block();
            for &l in &levels {
                acc += dac.push_period(l).as_slice().iter().sum::<f32>();
            }
        }
        let secs = start.elapsed().as_secs_f64();
        eprintln!(
            "{host} Hz: {:.1} ns per push_period, {:.3} % of a core in real time ({acc})",
            secs / (10.0 * levels.len() as f64) * 1e9,
            secs / 10.0 * 100.0
        );
    }
}

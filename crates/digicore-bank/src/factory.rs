//! The factory bank: a small drum synth playing original break patterns.
//!
//! Every voice is synthesised from scratch at 48 kHz with the deterministic maths in
//! [`crate::dmath`] and a seeded `SplitMix64`, mixed with swing, ghost notes and a little
//! humanisation, coloured per pattern (saturation, filtering, bit reduction, hiss), and then put
//! through the same import pipeline as a user's file. The same seed always gives the same bytes.

use std::f64::consts::{PI, TAU};

use crate::dmath::{decay, sin, soft_clip, tan};
use crate::{Bank, Sample, import_frames};

const FS: f64 = 48_000.0;
const FS_HZ: u32 = 48_000;

/// `SplitMix64`: tiny, fast and fully specified.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform in `[0, 1)`.
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / 9_007_199_254_740_992.0)
    }

    /// Uniform in `[-1, 1)`.
    fn bipolar(&mut self) -> f64 {
        2.0 * self.unit() - 1.0
    }
}

/// Topology-preserving state-variable filter.
struct Svf {
    a1: f64,
    a2: f64,
    a3: f64,
    k: f64,
    ic1: f64,
    ic2: f64,
}

/// One step of an [`Svf`]: low, band and high outputs.
struct SvfOut {
    low: f64,
    band: f64,
    high: f64,
}

impl Svf {
    fn new(cutoff: f64, q: f64) -> Self {
        let g = tan(PI * cutoff.min(0.45 * FS) / FS);
        let k = 1.0 / q;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        Self {
            a1,
            a2,
            a3: g * a2,
            k,
            ic1: 0.0,
            ic2: 0.0,
        }
    }

    fn tick(&mut self, x: f64) -> SvfOut {
        let v3 = x - self.ic2;
        let v1 = self.a1 * self.ic1 + self.a2 * v3;
        let v2 = self.ic2 + self.a2 * self.ic1 + self.a3 * v3;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        SvfOut {
            low: v2,
            band: v1,
            high: x - self.k * v1 - v2,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Voice {
    Kick,
    Snare,
    ClosedHat,
    OpenHat,
    Rim,
    Tom,
    Clap,
    Shaker,
}

const VOICES: [Voice; 8] = [
    Voice::Kick,
    Voice::Snare,
    Voice::ClosedHat,
    Voice::OpenHat,
    Voice::Rim,
    Voice::Tom,
    Voice::Clap,
    Voice::Shaker,
];

/// Synth parameters for one pattern's kit.
#[derive(Clone, Copy)]
struct Kit {
    kick_start_hz: f64,
    kick_end_hz: f64,
    kick_pitch_tau: f64,
    kick_tau: f64,
    kick_click: f64,
    kick_drive: f64,
    snare_hz: f64,
    snare_tone_tau: f64,
    snare_noise_tau: f64,
    /// 0 = all tone, 1 = all noise.
    snare_noise: f64,
    snare_hp_hz: f64,
    hat_closed_tau: f64,
    hat_open_tau: f64,
    /// 0 = pure noise, 1 = pure square-wave cluster.
    hat_metal: f64,
    hat_hz: f64,
    rim_hz: f64,
    tom_hz: f64,
    tom_tau: f64,
    clap_hz: f64,
    clap_tau: f64,
    shaker_hz: f64,
    shaker_tau: f64,
    /// Mix level per voice, in [`VOICES`] order.
    levels: [f64; 8],
}

const CLEAN: Kit = Kit {
    kick_start_hz: 190.0,
    kick_end_hz: 55.0,
    kick_pitch_tau: 0.025,
    kick_tau: 0.09,
    kick_click: 0.5,
    kick_drive: 0.6,
    snare_hz: 185.0,
    snare_tone_tau: 0.06,
    snare_noise_tau: 0.09,
    snare_noise: 0.6,
    snare_hp_hz: 1200.0,
    hat_closed_tau: 0.022,
    hat_open_tau: 0.16,
    hat_metal: 0.3,
    hat_hz: 8500.0,
    rim_hz: 1650.0,
    tom_hz: 140.0,
    tom_tau: 0.16,
    clap_hz: 1200.0,
    clap_tau: 0.07,
    shaker_hz: 6500.0,
    shaker_tau: 0.03,
    levels: [1.0, 0.85, 0.32, 0.28, 0.4, 0.6, 0.7, 0.3],
};

/// Master-bus colour.
#[derive(Clone, Copy)]
struct Fx {
    /// Soft-clip drive (0 = clean).
    drive: f64,
    /// Low-pass cutoff in Hz (0 = off).
    lowpass: f64,
    /// Bit depth (0 = off).
    bits: u32,
    /// Sample-and-hold factor (1 = off).
    hold: usize,
    hiss: f64,
    /// Vinyl-ish clicks per second.
    crackle: f64,
}

const NO_FX: Fx = Fx {
    drive: 0.0,
    lowpass: 0.0,
    bits: 0,
    hold: 1,
    hiss: 0.0,
    crackle: 0.0,
};

/// One bar of sixteenth notes per voice: `X` accent, `x` normal, `o` soft, `g` ghost, `.` rest.
type Bar = &'static [(Voice, &'static str)];

struct Pattern {
    name: &'static str,
    bpm: u16,
    /// 8 or 16; each bar is four beats.
    beats: u16,
    /// Delay of the off-beat sixteenths, as a fraction of a sixteenth.
    swing: f64,
    /// Timing jitter, ± milliseconds.
    humanize_ms: f64,
    /// Chance of an extra snare ghost on an empty off-beat sixteenth.
    ghosts: f64,
    kit: Kit,
    fx: Fx,
    bars: &'static [Bar],
}

use Voice::{
    Clap as C, ClosedHat as H, Kick as K, OpenHat as O, Rim as R, Shaker as M, Snare as S, Tom as T,
};

const PATTERNS: [Pattern; 10] = [
    Pattern {
        name: "synth-break-172",
        bpm: 172,
        beats: 16,
        swing: 0.06,
        humanize_ms: 1.5,
        ghosts: 0.2,
        kit: CLEAN,
        fx: Fx {
            drive: 0.8,
            ..NO_FX
        },
        bars: &[
            &[
                (K, "X.........X....."),
                (S, "....X..g.g..X..g"),
                (H, "x.xox.xox.xox.xo"),
            ],
            &[
                (K, "X.X.......X..X.."),
                (S, "....X..g.X.gX..."),
                (H, "x.xox.xox.x.x.xo"),
                (O, "..............x."),
            ],
            &[
                (K, "X.........X.X..."),
                (S, "....X..g.g..X.g."),
                (H, "x.xox.xox.xox.xo"),
            ],
            &[
                (K, "X.X.......X....."),
                (S, "....X..gXgXg.XgX"),
                (H, "x.x.x.x.x.x....."),
                (O, "............x..."),
            ],
        ],
    },
    Pattern {
        name: "tape-shuffle-120",
        bpm: 120,
        beats: 8,
        swing: 0.3,
        humanize_ms: 4.0,
        ghosts: 0.15,
        kit: Kit {
            kick_tau: 0.16,
            kick_start_hz: 150.0,
            kick_click: 0.2,
            snare_hz: 210.0,
            snare_noise: 0.5,
            snare_noise_tau: 0.12,
            hat_metal: 0.1,
            hat_hz: 7000.0,
            ..CLEAN
        },
        fx: Fx {
            drive: 2.2,
            lowpass: 5200.0,
            hiss: 0.012,
            crackle: 6.0,
            ..NO_FX
        },
        bars: &[
            &[
                (K, "X......X..X....."),
                (S, "....X......g.X.."),
                (H, "x.o.x.o.x.o.x.o."),
                (R, "..........o....."),
            ],
            &[
                (K, "X......X.X.X...."),
                (S, "....X..g....X..g"),
                (H, "x.o.x.o.x.o.xoxo"),
                (O, "..............x."),
            ],
        ],
    },
    Pattern {
        name: "jungle-roller-165",
        bpm: 165,
        beats: 16,
        swing: 0.1,
        humanize_ms: 2.0,
        ghosts: 0.35,
        kit: Kit {
            kick_end_hz: 46.0,
            kick_tau: 0.2,
            kick_drive: 1.2,
            snare_hz: 230.0,
            snare_tone_tau: 0.045,
            snare_noise_tau: 0.11,
            hat_closed_tau: 0.018,
            ..CLEAN
        },
        fx: Fx {
            drive: 1.2,
            lowpass: 9000.0,
            ..NO_FX
        },
        bars: &[
            &[
                (K, "X.........X....."),
                (S, "....X.g..g.gX..g"),
                (H, "xoxoxoxoxoxoxoxo"),
            ],
            &[
                (K, "..X.......X....."),
                (S, "g...X.g..g..X.gX"),
                (H, "xoxoxoxoxoxoxoxo"),
                (R, ".......o.......o"),
            ],
            &[
                (K, "X.........X..X.."),
                (S, "....X.g..g.gX..g"),
                (H, "xoxoxoxoxoxox.x."),
                (O, ".............x.."),
            ],
            &[
                (K, "..X...X...X....."),
                (S, "g...X.gX.gXgX.XX"),
                (H, "xoxoxoxoxoxoxoxo"),
                (T, "..............x."),
            ],
        ],
    },
    Pattern {
        name: "dusty-funk-128",
        bpm: 128,
        beats: 8,
        swing: 0.18,
        humanize_ms: 3.0,
        ghosts: 0.25,
        kit: Kit {
            kick_start_hz: 160.0,
            kick_end_hz: 60.0,
            kick_tau: 0.14,
            snare_hz: 200.0,
            snare_noise: 0.45,
            hat_metal: 0.0,
            hat_hz: 6500.0,
            hat_open_tau: 0.22,
            ..CLEAN
        },
        fx: Fx {
            drive: 1.8,
            lowpass: 7000.0,
            bits: 8,
            hold: 2,
            hiss: 0.008,
            crackle: 3.0,
        },
        bars: &[
            &[
                (K, "X.X.......X..X.."),
                (S, "....X..g.g..X..."),
                (H, "x.x.x.x.x.x.x.x."),
                (O, "..............o."),
            ],
            &[
                (K, "X.X....X..X....."),
                (S, "....X..g.g..X.gX"),
                (H, "x.x.x.x.x.x.x..."),
                (O, "......o........."),
            ],
        ],
    },
    Pattern {
        name: "boom-808-140",
        bpm: 140,
        beats: 16,
        swing: 0.12,
        humanize_ms: 0.0,
        ghosts: 0.0,
        kit: Kit {
            kick_start_hz: 120.0,
            kick_end_hz: 46.0,
            kick_pitch_tau: 0.06,
            kick_tau: 0.55,
            kick_click: 0.15,
            kick_drive: 1.5,
            hat_metal: 0.85,
            hat_hz: 9000.0,
            hat_closed_tau: 0.03,
            hat_open_tau: 0.25,
            tom_hz: 110.0,
            tom_tau: 0.3,
            clap_tau: 0.09,
            levels: [1.0, 0.6, 0.3, 0.26, 0.45, 0.55, 0.75, 0.3],
            ..CLEAN
        },
        fx: Fx {
            drive: 0.5,
            ..NO_FX
        },
        bars: &[
            &[
                (K, "X.....X........."),
                (C, "....X.......X..."),
                (H, "x.x.x.x.x.x.x.x."),
            ],
            &[
                (K, "X.....X...X....."),
                (C, "....X.......X..."),
                (H, "x.x.x.xxx.x.x.x."),
                (O, "..............x."),
            ],
            &[
                (K, "X.....X......X.."),
                (C, "....X.......X..."),
                (H, "x.x.x.x.x.x.xxxx"),
            ],
            &[
                (K, "X.....X...X..X.."),
                (C, "....X.......X..o"),
                (H, "x.x.x.x.x.x....."),
                (T, "............X.x."),
            ],
        ],
    },
    Pattern {
        name: "noise-perc-150",
        bpm: 150,
        beats: 8,
        swing: 0.15,
        humanize_ms: 2.5,
        ghosts: 0.0,
        kit: Kit {
            kick_start_hz: 110.0,
            kick_end_hz: 70.0,
            kick_tau: 0.05,
            kick_click: 1.2,
            hat_metal: 0.0,
            hat_hz: 11_000.0,
            clap_hz: 1800.0,
            clap_tau: 0.04,
            shaker_hz: 4200.0,
            shaker_tau: 0.05,
            rim_hz: 2400.0,
            levels: [0.7, 0.85, 0.4, 0.3, 0.45, 0.5, 0.8, 0.5],
            ..CLEAN
        },
        fx: Fx {
            drive: 0.4,
            hiss: 0.004,
            ..NO_FX
        },
        bars: &[
            &[
                (K, "X.....X...X....."),
                (C, "....X.......X..."),
                (M, "xoxoXoxoxoxoXoxo"),
                (R, "..o....o..o....o"),
                (H, "..x...x...x...x."),
            ],
            &[
                (K, "X.....X..X......"),
                (C, "....X.......X.o."),
                (M, "xoxoXoxoxoxoXoxx"),
                (R, ".o..o..o.o..o..."),
                (H, "..x...x...x.x.x."),
            ],
        ],
    },
    Pattern {
        name: "ghost-step-136",
        bpm: 136,
        beats: 16,
        swing: 0.22,
        humanize_ms: 2.0,
        ghosts: 0.45,
        kit: Kit {
            kick_end_hz: 52.0,
            kick_tau: 0.15,
            snare_hz: 175.0,
            snare_noise: 0.7,
            snare_noise_tau: 0.08,
            hat_closed_tau: 0.026,
            ..CLEAN
        },
        fx: Fx {
            drive: 0.9,
            lowpass: 11_000.0,
            ..NO_FX
        },
        bars: &[
            &[
                (K, "X.......X.X....."),
                (S, "....X......g..g."),
                (H, "x.xxx.xxx.xxx.xx"),
            ],
            &[
                (K, "X.......X......X"),
                (S, "..g.X..g....X..."),
                (H, "x.xxx.xxx.xxx.x."),
                (O, "..............x."),
            ],
            &[
                (K, "X.......X.X....."),
                (S, "....X......g..g."),
                (H, "x.xxx.xxx.xxx.xx"),
            ],
            &[
                (K, "X.......X...X..."),
                (S, "..g.X..g.g..X.gg"),
                (H, "x.xxx.xxx.x.x.x."),
                (R, "...........o..o."),
            ],
        ],
    },
    Pattern {
        name: "rush-break-176",
        bpm: 176,
        beats: 16,
        swing: 0.04,
        humanize_ms: 1.0,
        ghosts: 0.3,
        kit: Kit {
            kick_start_hz: 220.0,
            kick_end_hz: 58.0,
            kick_pitch_tau: 0.018,
            kick_tau: 0.1,
            kick_click: 0.8,
            snare_hz: 240.0,
            snare_tone_tau: 0.04,
            snare_noise_tau: 0.07,
            snare_hp_hz: 1800.0,
            ..CLEAN
        },
        fx: Fx {
            drive: 1.4,
            ..NO_FX
        },
        bars: &[
            &[
                (K, "X.X.......X.X..."),
                (S, "....X..g.X..X..g"),
                (H, "xxxxxxxxxxxxxxxx"),
            ],
            &[
                (K, "X.X.......XX...."),
                (S, "....X..g.g.gX.X."),
                (H, "xxxxxxxxxxxx.x.x"),
                (O, "............x..."),
            ],
            &[
                (K, "X.X.......X.X..."),
                (S, "....X..g.X..X..g"),
                (H, "xxxxxxxxxxxxxxxx"),
            ],
            &[
                (K, "X.X...X.X.X....."),
                (S, "....X.gX.XgXXgXX"),
                (H, "xxxxxxxx........"),
                (T, "........x.o....."),
            ],
        ],
    },
    Pattern {
        name: "halftime-crush-160",
        bpm: 160,
        beats: 16,
        swing: 0.08,
        humanize_ms: 1.5,
        ghosts: 0.2,
        kit: Kit {
            kick_end_hz: 50.0,
            kick_tau: 0.22,
            kick_drive: 1.5,
            snare_hz: 190.0,
            snare_noise_tau: 0.16,
            snare_tone_tau: 0.08,
            hat_metal: 0.5,
            ..CLEAN
        },
        fx: Fx {
            drive: 2.5,
            lowpass: 8000.0,
            bits: 6,
            hold: 3,
            ..NO_FX
        },
        bars: &[
            &[
                (K, "X.....X........."),
                (S, "........X......."),
                (H, "x.x.x.x.x.x.x.x."),
            ],
            &[
                (K, "X.X.......X....."),
                (S, "........X.....g."),
                (H, "x.x.x.x.x.x.x.xo"),
                (O, "......x........."),
            ],
            &[
                (K, "X.....X........X"),
                (S, "........X......."),
                (H, "x.x.x.x.x.x.x.x."),
            ],
            &[
                (K, "X.X.......X..X.."),
                (S, "........X..gX.gX"),
                (H, "x.x.x.x.x.x.x.x."),
                (T, "....o.....o....."),
            ],
        ],
    },
    Pattern {
        name: "skip-groove-144",
        bpm: 144,
        beats: 8,
        swing: 0.2,
        humanize_ms: 2.0,
        ghosts: 0.3,
        kit: Kit {
            kick_start_hz: 175.0,
            kick_tau: 0.13,
            snare_hz: 220.0,
            snare_noise: 0.55,
            rim_hz: 1900.0,
            hat_closed_tau: 0.02,
            ..CLEAN
        },
        fx: Fx {
            drive: 1.0,
            lowpass: 10_000.0,
            hiss: 0.003,
            ..NO_FX
        },
        bars: &[
            &[
                (K, "X..X......X..X.."),
                (S, "....X.......X..."),
                (H, "x.xox..xx.xox..x"),
                (R, ".......o......o."),
            ],
            &[
                (K, "X..X....X.X....."),
                (S, "....X..g....X.g."),
                (H, "x.xox..xx.xox.xo"),
                (R, "..o....o.......o"),
            ],
        ],
    },
];

fn velocity(c: u8) -> Option<f64> {
    match c {
        b'X' => Some(1.0),
        b'x' => Some(0.78),
        b'o' => Some(0.55),
        b'g' => Some(0.3),
        _ => None,
    }
}

fn shot_len(seconds: f64) -> usize {
    (seconds.min(2.0) * FS) as usize
}

fn kick(k: &Kit, rng: &mut Rng) -> Vec<f64> {
    let n = shot_len(k.kick_tau * 7.0);
    let (dp, da, dc) = (
        decay(k.kick_pitch_tau, FS),
        decay(k.kick_tau, FS),
        decay(0.0015, FS),
    );
    let (mut penv, mut aenv, mut cenv, mut phase, mut lp) = (1.0, 1.0, 1.0, 0.0f64, 0.0);
    (0..n)
        .map(|_| {
            let f = k.kick_end_hz + (k.kick_start_hz - k.kick_end_hz) * penv;
            phase += f / FS;
            phase -= phase.floor();
            lp += 0.35 * (rng.bipolar() - lp);
            let y = sin(TAU * phase) * aenv + lp * cenv * k.kick_click;
            penv *= dp;
            aenv *= da;
            cenv *= dc;
            soft_clip(y * (1.0 + k.kick_drive))
        })
        .collect()
}

fn snare(k: &Kit, rng: &mut Rng) -> Vec<f64> {
    let n = shot_len(k.snare_tone_tau.max(k.snare_noise_tau) * 7.0);
    let (dt, dn, dp) = (
        decay(k.snare_tone_tau, FS),
        decay(k.snare_noise_tau, FS),
        decay(0.01, FS),
    );
    let mut hp = Svf::new(k.snare_hp_hz, 0.7);
    let mut body_bp = Svf::new(k.snare_hz * 9.0, 2.5);
    let (mut tenv, mut nenv, mut penv, mut p1, mut p2) = (1.0, 1.0, 1.0, 0.0f64, 0.0f64);
    (0..n)
        .map(|_| {
            let f = k.snare_hz * (1.0 + 0.4 * penv);
            p1 += f / FS;
            p1 -= p1.floor();
            p2 += 1.47 * f / FS;
            p2 -= p2.floor();
            let tone = 0.65 * sin(TAU * p1) + 0.35 * sin(TAU * p2);
            let w = rng.bipolar();
            let noise = hp.tick(w).high + 0.5 * body_bp.tick(w).band;
            let y = tone * tenv * (1.0 - k.snare_noise) + noise * nenv * k.snare_noise;
            tenv *= dt;
            nenv *= dn;
            penv *= dp;
            y
        })
        .collect()
}

/// Square-wave cluster ratios for the metallic part of the hats.
const METAL: [f64; 6] = [1.0, 1.483, 1.801, 2.546, 2.630, 3.897];

fn hat(k: &Kit, tau: f64, rng: &mut Rng) -> Vec<f64> {
    let n = shot_len(tau * 7.0);
    let d = decay(tau, FS);
    let mut bp = Svf::new(k.hat_hz, 1.2);
    let mut hp = Svf::new(k.hat_hz * 0.7, 0.7);
    let mut phases = [0.0f64; 6];
    let base = k.hat_hz / 24.0;
    let mut env = 1.0;
    (0..n)
        .map(|_| {
            let mut metal = 0.0;
            for (p, r) in phases.iter_mut().zip(METAL) {
                *p += base * r / FS;
                *p -= p.floor();
                metal += if *p < 0.5 { 1.0 } else { -1.0 };
            }
            let src = k.hat_metal * metal / 6.0 + (1.0 - k.hat_metal) * rng.bipolar();
            let y = hp.tick(bp.tick(src).band).high * env;
            env *= d;
            y * 2.0
        })
        .collect()
}

fn rim(k: &Kit, rng: &mut Rng) -> Vec<f64> {
    let n = shot_len(0.08);
    let (d, dc) = (decay(0.012, FS), decay(0.002, FS));
    let mut bp = Svf::new(k.rim_hz * 1.5, 3.0);
    let (mut env, mut cenv, mut p1, mut p2) = (1.0, 1.0, 0.0f64, 0.0f64);
    (0..n)
        .map(|_| {
            p1 += k.rim_hz / FS;
            p1 -= p1.floor();
            p2 += 0.43 * k.rim_hz / FS;
            p2 -= p2.floor();
            let y = (0.6 * sin(TAU * p1) + 0.4 * sin(TAU * p2)) * env
                + 1.5 * bp.tick(rng.bipolar()).band * cenv;
            env *= d;
            cenv *= dc;
            y
        })
        .collect()
}

fn tom(k: &Kit, rng: &mut Rng) -> Vec<f64> {
    let n = shot_len(k.tom_tau * 6.0);
    let (d, dp) = (decay(k.tom_tau, FS), decay(0.05, FS));
    let (mut env, mut penv, mut phase, mut lp) = (1.0, 1.0, 0.0f64, 0.0);
    (0..n)
        .map(|_| {
            phase += k.tom_hz * (1.0 + 0.5 * penv) / FS;
            phase -= phase.floor();
            lp += 0.1 * (rng.bipolar() - lp);
            let y = (sin(TAU * phase) + 0.3 * lp) * env;
            env *= d;
            penv *= dp;
            y
        })
        .collect()
}

fn clap(k: &Kit, rng: &mut Rng) -> Vec<f64> {
    let n = shot_len(0.03 + k.clap_tau * 6.0);
    let (db, dt) = (decay(0.004, FS), decay(k.clap_tau, FS));
    let mut bp = Svf::new(k.clap_hz, 1.6);
    let bursts = [0, shot_len(0.0105), shot_len(0.021)];
    let tail_at = shot_len(0.03);
    let (mut burst, mut tail) = (0.0, 0.0);
    (0..n)
        .map(|i| {
            if bursts.contains(&i) {
                burst = 1.0;
            }
            if i == tail_at {
                tail = 0.6;
            }
            let y = bp.tick(rng.bipolar()).band * f64::max(burst, tail) * 2.5;
            burst *= db;
            tail *= dt;
            y
        })
        .collect()
}

fn shaker(k: &Kit, rng: &mut Rng) -> Vec<f64> {
    let attack = shot_len(0.006);
    let n = attack + shot_len(k.shaker_tau * 6.0);
    let d = decay(k.shaker_tau, FS);
    let mut bp = Svf::new(k.shaker_hz, 1.5);
    let mut env = 1.0;
    (0..n)
        .map(|i| {
            let a = if i < attack {
                i as f64 / attack as f64
            } else {
                env *= d;
                env
            };
            bp.tick(rng.bipolar()).band * a * 2.0
        })
        .collect()
}

fn render_shot(v: Voice, k: &Kit, rng: &mut Rng) -> Vec<f64> {
    match v {
        Voice::Kick => kick(k, rng),
        Voice::Snare => snare(k, rng),
        Voice::ClosedHat => hat(k, k.hat_closed_tau, rng),
        Voice::OpenHat => hat(k, k.hat_open_tau, rng),
        Voice::Rim => rim(k, rng),
        Voice::Tom => tom(k, rng),
        Voice::Clap => clap(k, rng),
        Voice::Shaker => shaker(k, rng),
    }
}

struct Hit {
    at: usize,
    voice: Voice,
    vel: f64,
}

fn is_hat(v: Voice) -> bool {
    matches!(v, Voice::ClosedHat | Voice::OpenHat)
}

/// Lays the pattern's notes out in time, with swing, humanisation and seeded ghost notes.
fn sequence(p: &Pattern, frames: usize, rng: &mut Rng) -> Vec<Hit> {
    let steps = usize::from(p.beats) * 4;
    let step_len = frames as f64 / steps as f64;
    let mut hits = Vec::new();
    for (b, bar) in p.bars.iter().enumerate() {
        for &(voice, row) in *bar {
            let row = row.as_bytes();
            for (s, &c) in row.iter().enumerate() {
                let mut vel = velocity(c);
                if vel.is_none() && voice == Voice::Snare && s % 2 == 1 && rng.unit() < p.ghosts {
                    vel = Some(0.18 + 0.12 * rng.unit());
                }
                let Some(vel) = vel else { continue };
                let vel = vel * (1.0 + 0.08 * rng.bipolar());
                let step = b * 16 + s;
                let swing = if s % 2 == 1 { p.swing * step_len } else { 0.0 };
                let jitter = p.humanize_ms * 0.001 * FS * rng.bipolar();
                let t = (step as f64 * step_len + swing + jitter + 0.5).floor() as i64;
                hits.push(Hit {
                    at: t.rem_euclid(frames as i64) as usize,
                    voice,
                    vel,
                });
            }
        }
    }
    hits.sort_by_key(|h| h.at);
    hits
}

/// Renders one pattern at 48 kHz, wrapping tails round to the start so the loop is seamless.
fn render(p: &Pattern, rng: &mut Rng) -> Vec<f64> {
    let frames = (f64::from(p.beats) * 60.0 * FS / f64::from(p.bpm) + 0.5).floor() as usize;
    let shots: Vec<Vec<f64>> = VOICES
        .iter()
        .map(|&v| render_shot(v, &p.kit, rng))
        .collect();
    let hits = sequence(p, frames, rng);
    let fade = shot_len(0.004);
    let mut mix = vec![0.0f64; frames];
    for (i, hit) in hits.iter().enumerate() {
        let index = VOICES.iter().position(|&v| v == hit.voice).unwrap_or(0);
        let shot = &shots[index];
        // A hat chokes the open hat before it.
        let mut choke = usize::MAX;
        if hit.voice == Voice::OpenHat {
            let next = hits[i + 1..]
                .iter()
                .chain(&hits[..=i])
                .find(|h| is_hat(h.voice))
                .map_or(frames, |h| (h.at + frames - hit.at - 1) % frames + 1);
            choke = next;
        }
        let gain = hit.vel * p.kit.levels[index];
        let len = shot.len().min(choke.saturating_add(fade)).min(frames);
        for (j, &s) in shot[..len].iter().enumerate() {
            let g = if j > choke {
                gain * (1.0 - (j - choke) as f64 / fade as f64)
            } else {
                gain
            };
            mix[(hit.at + j) % frames] += s * g;
        }
    }
    master(&mut mix, &p.fx, rng);
    mix
}

/// Master-bus processing. The chain runs over the loop twice and keeps the second pass, so
/// every filter starts the loop in the state it ends it in and the loop point stays seamless.
fn master(mix: &mut [f64], fx: &Fx, rng: &mut Rng) {
    let peak = mix.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    if peak > 0.0 {
        for v in mix.iter_mut() {
            *v /= peak;
        }
    }
    let input = mix.to_vec();
    // ~15 Hz DC blocker.
    let dc_r = 1.0 - TAU * 15.0 / FS;
    let (mut dc_x, mut dc_y) = (0.0, 0.0);
    let mut lp = (fx.lowpass > 0.0).then(|| Svf::new(fx.lowpass, 0.707));
    let mut hiss_lp = 0.0;
    let (mut crackle, crackle_d) = (0.0, decay(0.0004, FS));
    let crackle_p = fx.crackle / FS;
    let mut held = 0.0;
    let levels = if fx.bits > 0 {
        f64::from(1u32 << (fx.bits - 1))
    } else {
        0.0
    };
    for pass in 0..2 {
        for (i, &x) in input.iter().enumerate() {
            dc_y = x - dc_x + dc_r * dc_y;
            dc_x = x;
            let mut y = dc_y;
            if fx.drive > 0.0 {
                y = soft_clip(y * (1.0 + fx.drive));
            }
            if fx.hiss > 0.0 {
                hiss_lp += 0.5 * (rng.bipolar() - hiss_lp);
                y += fx.hiss * hiss_lp;
            }
            if crackle_p > 0.0 && rng.unit() < crackle_p {
                crackle = 0.25 * rng.bipolar();
            }
            y += crackle;
            crackle *= crackle_d;
            if let Some(f) = lp.as_mut() {
                y = f.tick(y).low;
            }
            if i % fx.hold.max(1) == 0 {
                held = y;
            }
            y = held;
            if levels > 0.0 {
                y = (y * levels + 0.5).floor() / levels;
            }
            if pass == 1 {
                mix[i] = y;
            }
        }
    }
}

pub(crate) fn factory_bank(seed: u64) -> Bank {
    let samples = PATTERNS
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut rng = Rng(seed ^ (0x5eed_0000 + i as u64).wrapping_mul(0x2545_f491_4f6c_dd1d));
            let audio: Vec<f32> = render(p, &mut rng).iter().map(|&v| v as f32).collect();
            let mut s: Sample = import_frames(p.name, &audio, 1, FS_HZ);
            s.source_bpm = p.bpm;
            s.beats = p.beats;
            s
        })
        .collect();
    Bank {
        name: "FACTORY 01".into(),
        samples,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_are_well_formed() {
        for p in &PATTERNS {
            assert!(p.beats == 8 || p.beats == 16, "{}", p.name);
            assert!((120..=180).contains(&p.bpm), "{}", p.name);
            assert_eq!(p.bars.len() * 4, usize::from(p.beats), "{}", p.name);
            assert!(p.name.ends_with(&p.bpm.to_string()), "{}", p.name);
            for bar in p.bars {
                for (_, row) in *bar {
                    assert_eq!(row.len(), 16, "{}: {row}", p.name);
                    assert!(row.bytes().all(|c| c == b'.' || velocity(c).is_some()));
                }
            }
        }
    }
}

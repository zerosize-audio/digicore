//! Host transport → the firmware's eighth-note clock.
//!
//! The song position of every carrier tick is extrapolated from an anchor (a ppq position at a
//! tick, and a tempo). The anchor only moves when the host transport starts, relocates (the
//! reported position is more than 1/64 quarter away from the extrapolated one) or changes tempo,
//! so the ticks at which eighth notes land do not depend on how the host splits its blocks.

// Song positions are f64 quarter notes; tick counts and eighth indices stay far below 2^52.
#![allow(clippy::cast_precision_loss)]

use crate::CARRIER_HZ;

/// Where the firmware's eighth-note clock comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncMode {
    /// Follow the host transport.
    #[default]
    Host,
    /// The firmware's own tempo; the host transport is ignored.
    Internal,
}

/// How often the loop is pulled back onto the song position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Resync {
    /// Only when the transport starts or relocates.
    StartOnly,
    /// At every bar line.
    #[default]
    OneBar,
    /// At every second bar line.
    TwoBars,
    /// At every fourth bar line.
    FourBars,
}

impl Resync {
    /// Bars between anchors, `None` for start only.
    #[must_use]
    pub fn bars(self) -> Option<i64> {
        match self {
            Self::StartOnly => None,
            Self::OneBar => Some(1),
            Self::TwoBars => Some(2),
            Self::FourBars => Some(4),
        }
    }
}

/// What happens while the host transport is stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WhenStopped {
    /// The firmware is muted (as by the start/stop combo) and restarts with the transport.
    #[default]
    Mute,
    /// Keep playing at the last tempo.
    FreeRun,
}

/// Source of the firmware's random numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RandomMode {
    /// Reseeded from the seed and the song position at every start and bar line, so a render
    /// from the same position makes the same choices.
    #[default]
    Locked,
    /// Never reseeded.
    Free,
}

/// Host transport state at the start of a block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transport {
    pub playing: bool,
    /// Tempo, quarter notes per minute.
    pub bpm: f64,
    /// Song position of the block's first sample, in quarter notes.
    pub ppq_pos: f64,
    /// Start of the bar containing `ppq_pos`, in quarter notes.
    pub bar_start_ppq: f64,
    pub time_sig_num: u32,
    pub time_sig_den: u32,
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            playing: false,
            bpm: 120.0,
            ppq_pos: 0.0,
            bar_start_ppq: 0.0,
            time_sig_num: 4,
            time_sig_den: 4,
        }
    }
}

/// How the machine follows the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SyncOptions {
    pub mode: SyncMode,
    pub resync: Resync,
    pub when_stopped: WhenStopped,
    pub random: RandomMode,
    /// Seed for [`RandomMode::Locked`].
    pub seed: u64,
}

/// A position the transport jumped to: start the firmware there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Relocate {
    /// Eighth note containing the position.
    pub eighth: i64,
    /// How far into it, 0..1.
    pub frac: f64,
    /// The position is on the eighth's onset (within a tick): its beat is delivered now.
    pub beat_now: bool,
}

/// What the machine has to do to the firmware after a transport update.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Actions {
    /// Hand the clock to the host (`Some(true)`) or back to the firmware (`Some(false)`).
    pub host_clock: Option<bool>,
    /// Mute as the transport stops.
    pub mute: bool,
    /// Unmute as the transport starts.
    pub unmute: bool,
    pub relocate: Option<Relocate>,
}

/// The extrapolated song position.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default)]
pub(crate) struct HostSync {
    /// Whether ticks advance the song position (host playing, or free-running while stopped).
    running: bool,
    host_playing: bool,
    muted: bool,
    host_mode: bool,
    configured: bool,
    anchor_tick: u64,
    anchor_ppq: f64,
    bpm: f64,
    /// The last eighth whose beat was delivered, and the tick it was delivered on.
    last_eighth: i64,
    last_beat_tick: Option<u64>,
    eighths_per_bar: i64,
    /// Eighth (mod `eighths_per_bar`) on which bars start.
    bar_phase: i64,
    quarters_per_bar: f64,
    /// Length of one time-signature beat, in quarters.
    beat_quarters: f64,
}

/// A relocation this soon after an eighth's onset still plays that eighth's beat (late), unless
/// it was already delivered: a loop wrap that lands just past the downbeat must not drop it.
const LATE_BEAT_S: f64 = 0.05;

/// Furthest the host may drift from the extrapolated position before it counts as a jump.
const JUMP_PPQ: f64 = 1.0 / 64.0;

impl HostSync {
    /// Song position of carrier tick `tick`.
    pub fn ppq_at(&self, tick: u64) -> f64 {
        let dt = tick.wrapping_sub(self.anchor_tick) as f64 / CARRIER_HZ;
        self.anchor_ppq + dt * self.bpm / 60.0
    }

    /// Song position advance per tick, in eighths.
    fn eighths_per_tick(&self) -> f64 {
        self.bpm / 30.0 / CARRIER_HZ
    }

    pub fn host_playing(&self) -> bool {
        self.host_playing
    }

    pub fn host_mode(&self) -> bool {
        self.host_mode
    }

    pub fn bpm(&self) -> f64 {
        self.bpm
    }

    /// Bar (from 1) and beat in the bar (from 1) of the position at `tick`.
    pub fn bar_beat(&self, tick: u64) -> (u32, u32) {
        if !self.configured {
            return (1, 1);
        }
        let ppq = if self.running {
            self.ppq_at(tick)
        } else {
            self.anchor_ppq
        };
        let qpb = self.quarters_per_bar.max(0.25);
        let rel = ppq - self.bar_phase as f64 / 2.0;
        let bar = (rel / qpb).floor();
        let beat = ((rel - bar * qpb) / self.beat_quarters.max(0.0625)).floor();
        ((bar + 1.0).max(1.0) as u32, (beat + 1.0).max(1.0) as u32)
    }

    /// Takes the transport at the start of a block whose first tick is `tick`.
    pub fn update(&mut self, tick: u64, t: &Transport, opts: &SyncOptions) -> Actions {
        let mut actions = Actions::default();
        let host_mode = opts.mode == SyncMode::Host;
        if host_mode != self.host_mode || !self.configured {
            actions.host_clock = Some(host_mode);
        }
        if !host_mode {
            if self.muted {
                actions.unmute = true;
            }
            self.host_mode = false;
            self.configured = true;
            self.running = false;
            self.muted = false;
            self.host_playing = t.playing;
            return actions;
        }
        let entering = !self.host_mode || !self.configured;
        self.host_mode = true;
        self.configured = true;

        let num = i64::from(t.time_sig_num.clamp(1, 64));
        let den = i64::from(t.time_sig_den.clamp(1, 64));
        self.eighths_per_bar = (num * 8 / den).max(1);
        self.quarters_per_bar = num as f64 * 4.0 / den as f64;
        self.beat_quarters = 4.0 / den as f64;
        self.bar_phase = ((t.bar_start_ppq * 2.0).round() as i64).rem_euclid(self.eighths_per_bar);
        let bpm = if t.bpm.is_finite() {
            t.bpm.clamp(1.0, 999.0)
        } else {
            120.0
        };

        if t.playing {
            let started = !self.host_playing || entering;
            let predicted = self.ppq_at(tick);
            let jumped = !self.running || (predicted - t.ppq_pos).abs() > JUMP_PPQ;
            if started || jumped {
                self.anchor(tick, t.ppq_pos, bpm);
                actions.relocate = Some(self.relocate_here(tick, t.ppq_pos));
                if self.muted {
                    actions.unmute = true;
                    self.muted = false;
                }
            } else if (bpm - self.bpm).abs() > 1e-9 {
                // A tempo change: carry on from the extrapolated position.
                self.anchor(tick, predicted, bpm);
            }
            self.running = true;
        } else {
            match opts.when_stopped {
                WhenStopped::Mute => {
                    if !self.muted {
                        actions.mute = true;
                        self.muted = true;
                    }
                    if self.running || entering {
                        self.anchor(tick, t.ppq_pos, bpm);
                    }
                    self.running = false;
                }
                WhenStopped::FreeRun => {
                    if self.muted {
                        actions.unmute = true;
                        self.muted = false;
                    }
                    if !self.running || entering {
                        self.anchor(tick, t.ppq_pos, bpm);
                        actions.relocate = Some(self.relocate_here(tick, t.ppq_pos));
                    } else if (bpm - self.bpm).abs() > 1e-9 {
                        let predicted = self.ppq_at(tick);
                        self.anchor(tick, predicted, bpm);
                    }
                    self.running = true;
                }
            }
        }
        self.host_playing = t.playing;
        actions
    }

    fn anchor(&mut self, tick: u64, ppq: f64, bpm: f64) {
        self.anchor_tick = tick;
        self.anchor_ppq = ppq;
        self.bpm = bpm;
    }

    fn relocate_here(&mut self, tick: u64, ppq: f64) -> Relocate {
        let eighths = ppq * 2.0;
        let eighth = eighths.floor() as i64;
        let frac = eighths - eighth as f64;
        let frac_ticks = frac / self.eighths_per_tick();
        // A beat was delivered as recently as this eighth's onset: the same onset, reached
        // from the other side of a loop wrap.
        let delivered = self
            .last_beat_tick
            .is_some_and(|t| (tick.saturating_sub(t)) as f64 <= frac_ticks + 2.0);
        let beat_now = frac < self.eighths_per_tick()
            || (frac_ticks <= LATE_BEAT_S * CARRIER_HZ && !delivered);
        self.last_eighth = if beat_now { eighth - 1 } else { eighth };
        Relocate {
            eighth,
            frac,
            beat_now,
        }
    }

    /// The next eighth whose beat falls on `tick`, if any. Call until `None` before the ISR.
    pub fn next_beat(&mut self, tick: u64) -> Option<i64> {
        if !self.running {
            return None;
        }
        let e = (self.ppq_at(tick) * 2.0).floor() as i64;
        if e > self.last_eighth {
            // Never more than one per tick: a backlog (after a huge tempo) drains over ticks.
            self.last_eighth += 1;
            self.last_beat_tick = Some(tick);
            Some(self.last_eighth)
        } else {
            if e < self.last_eighth - 1 {
                // Went backwards without a relocation (cannot happen with a positive tempo).
                self.last_eighth = e;
            }
            None
        }
    }

    /// Whether eighth `e` starts a bar.
    pub fn bar_onset(&self, e: i64) -> Option<i64> {
        let rel = e - self.bar_phase;
        (rel.rem_euclid(self.eighths_per_bar) == 0).then(|| rel.div_euclid(self.eighths_per_bar))
    }
}

/// splitmix64 of the seed and a song position, for [`RandomMode::Locked`].
#[must_use]
pub fn locked_seed(seed: u64, eighth: i64) -> u64 {
    let mut z = seed ^ (eighth as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing(ppq: f64, bpm: f64) -> Transport {
        Transport {
            playing: true,
            bpm,
            ppq_pos: ppq,
            ..Transport::default()
        }
    }

    #[test]
    fn start_on_a_beat_delivers_it_at_once() {
        let mut s = HostSync::default();
        let a = s.update(1000, &playing(2.0, 120.0), &SyncOptions::default());
        assert_eq!(a.host_clock, Some(true));
        let r = a.relocate.expect("relocated");
        assert_eq!((r.eighth, r.beat_now), (4, true));
        assert_eq!(s.next_beat(1000), Some(4));
        assert_eq!(s.next_beat(1001), None);
        // At 120 BPM an eighth is 0.25 s = 30 273.4375 ticks.
        assert_eq!(s.next_beat(1000 + 30_273), None);
        assert_eq!(s.next_beat(1000 + 30_274), Some(5));
    }

    #[test]
    fn small_drift_does_not_reanchor_but_a_jump_does() {
        let mut s = HostSync::default();
        let opts = SyncOptions::default();
        s.update(0, &playing(0.0, 120.0), &opts);
        let a = s.update(121_094, &playing(2.0 + 0.001, 120.0), &opts);
        assert!(a.relocate.is_none());
        let a = s.update(242_188, &playing(8.0, 120.0), &opts);
        assert_eq!(a.relocate.map(|r| r.eighth), Some(16));
    }

    #[test]
    fn stop_mutes_and_start_unmutes() {
        let mut s = HostSync::default();
        let opts = SyncOptions::default();
        let a = s.update(0, &Transport::default(), &opts);
        assert!(a.mute);
        assert!(s.next_beat(10).is_none());
        let a = s.update(100, &playing(0.0, 100.0), &opts);
        assert!(a.unmute && a.relocate.is_some());
    }

    #[test]
    fn bar_onsets_follow_the_time_signature() {
        let mut s = HostSync::default();
        let t = Transport {
            time_sig_num: 3,
            time_sig_den: 4,
            bar_start_ppq: 3.0,
            ..playing(4.0, 120.0)
        };
        s.update(0, &t, &SyncOptions::default());
        assert_eq!(s.bar_onset(6), Some(1));
        assert_eq!(s.bar_onset(0), Some(0));
        assert_eq!(s.bar_onset(7), None);
        assert_eq!(s.bar_onset(12), Some(2));
    }
}

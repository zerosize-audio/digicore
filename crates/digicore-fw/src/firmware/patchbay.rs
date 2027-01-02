//! Not in upstream: what other synths add to the firmware's values while it runs, and what they
//! can hear of it. At rest every offset is 0, and the ported code then does exactly what it did.
//!
//! An offset is added after a value is read. The knobs, the values they set and the settings page
//! never see it.

use super::{
    DISTORTION_MAX, FLAG_HALF_TIME, Firmware, LPF_MAX, PHASE_ONE, STRETCH_Q8_MAX, STRETCH_Q8_ONE,
    VOLUME_REDUCE_MAX,
};

/// Added for one carrier tick. All zero at rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Offsets {
    /// Playback speed: 0 is normal, 65 536 is twice as fast, -32 768 half as fast.
    pub speed_q16: i32,
    /// Where the heads read: 65 536 is a whole loop later.
    pub scratch_q16: i32,
    /// Which slice plays: 65 536 is as many slices later as the loop has.
    pub slice_q16: i32,
    /// Which sample plays: 65 536 is as many samples later as the bank has.
    pub sample_q16: i32,
    /// Steps of the filter's table.
    pub filter: i32,
    /// Steps of the fold.
    pub fold: i32,
    /// Steps of the volume: positive is louder.
    pub volume: i32,
    /// How long the gate stays open, in 256ths of a slice.
    pub gate_q8: i32,
    /// Time stretch: 256 is once the length.
    pub stretch_q8: i32,
    /// Chances, out of 255.
    pub jump: i32,
    pub retrig: i32,
    pub gate_chance: i32,
    pub reverse: i32,
    pub tunnel: i32,
}

/// Steps of the filter's knob, fold's and volume's: what an offset of the whole travel is.
pub const FILTER_STEPS: i32 = LPF_MAX + 10;
pub const FOLD_STEPS: i32 = DISTORTION_MAX;
pub const VOLUME_STEPS: i32 = VOLUME_REDUCE_MAX as i32 + 3;
/// What an offset of the whole travel of the stretch knob is.
pub const STRETCH_STEPS_Q8: i32 = (STRETCH_Q8_MAX - STRETCH_Q8_ONE) as i32;
/// The highest chance that a knob sets.
pub const CHANCE_STEPS: i32 = 254;

/// What can be heard of the firmware, each from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Signals {
    /// The slice that plays, as a share of the sample.
    pub slice: f32,
    /// How far into that slice the head is.
    pub position: f32,
    /// How far into the sample the head is.
    pub loop_position: f32,
    /// 1 while a retrigger repeats the slice.
    pub retrig: f32,
    /// The gate: 1 is open.
    pub gate: f32,
}

/// A share of `count` things, in whole ones.
fn steps(share_q16: i32, count: u32) -> i64 {
    (i64::from(share_q16) * i64::from(count) + 32_768) >> 16
}

impl Firmware {
    /// What to add from the next tick on.
    pub fn set_offsets(&mut self, offsets: Offsets) {
        self.offsets = offsets;
    }

    /// Whether the firmware is muted, as it is while the song stands.
    #[must_use]
    pub fn muted(&self) -> bool {
        self.do_mute
    }

    /// What can be heard now.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn signals(&self) -> Signals {
        let slices = f32::from(self.sample_beats.max(1));
        let length = self.sample_frames_per_slice << FLAG_HALF_TIME;
        let total = self.bank.raw_len(u32::from(self.sample)).max(1);
        let frame = self.phase_sample[usize::from(self.phase_head)];
        Signals {
            slice: f32::from(self.played_beat()) / slices,
            position: (frame % length.max(1)) as f32 / length.max(1) as f32,
            loop_position: (frame % total) as f32 / total as f32,
            retrig: f32::from(u8::from(self.fx_retrig)),
            gate: 1.0 - f32::from(self.noise_gate_fade.min(8)) / 8.0,
        }
    }

    /// The playback increment with the speed's offset. Never more than a frame per tick.
    pub(super) fn playback_step(&self) -> u64 {
        let step = self.playback_effective_increment_q32;
        if self.offsets.speed_q16 == 0 {
            return step;
        }
        let speed = u128::from((65_536 + i64::from(self.offsets.speed_q16)).max(0) as u64);
        ((u128::from(step) * speed) >> 16).clamp(1, u128::from(PHASE_ONE)) as u64
    }

    /// The slice that plays: the one that the firmware picked, or one after or before it.
    pub(super) fn played_beat(&self) -> u16 {
        if self.offsets.slice_q16 == 0 {
            return self.select_beat;
        }
        let beats = u32::from(self.sample_beats.max(1));
        let moved = i64::from(self.select_beat) + steps(self.offsets.slice_q16, beats);
        moved.rem_euclid(i64::from(beats)) as u16
    }

    /// How many samples later the one is that plays.
    pub(super) fn sample_steps(&self) -> i32 {
        steps(self.offsets.sample_q16, self.bank.sample_count()) as i32
    }

    /// The sample that plays instead of this one.
    pub(super) fn moved_sample(&mut self, sample: u32, count: u32) -> u16 {
        self.sample_moved = self.sample_steps();
        let moved = i64::from(sample) + i64::from(self.sample_moved);
        moved.rem_euclid(i64::from(count.max(1))) as u16
    }

    /// Where a head reads.
    pub(super) fn read_frame(&self, frame: u32) -> u32 {
        if self.offsets.scratch_q16 == 0 {
            return frame;
        }
        let len = i64::from(self.bank.raw_len(u32::from(self.sample)).max(1));
        (i64::from(frame) + self.scratch_frames()).rem_euclid(len) as u32
    }

    /// Where a grain reads.
    pub(super) fn read_phase(&self, phase_q32: u64) -> u64 {
        if self.offsets.scratch_q16 == 0 {
            return phase_q32;
        }
        let frame = self.read_frame((phase_q32 >> 32) as u32);
        u64::from(frame) << 32 | phase_q32 & 0xffff_ffff
    }

    fn scratch_frames(&self) -> i64 {
        let len = self.bank.raw_len(u32::from(self.sample));
        (i64::from(self.offsets.scratch_q16) * i64::from(len)) >> 16
    }

    /// A chance with its offset.
    pub(super) fn chance(probability: u8, offset: i32) -> u8 {
        i32::from(probability).saturating_add(offset).clamp(0, 255) as u8
    }

    pub(super) fn gate_length(&self) -> u32 {
        let frames = i64::from(self.noise_gate_thresh_use);
        if self.offsets.gate_q8 == 0 {
            return frames as u32;
        }
        // The default is four slices, which is always open. What shortens it counts from one.
        let slice = i64::from(self.sample_frames_per_slice);
        let offset = (i64::from(self.offsets.gate_q8) * slice) >> 8;
        (frames.min(slice) + offset).clamp(1, 0xffff) as u32
    }

    pub(super) fn stretch(&self) -> u32 {
        if self.offsets.stretch_q8 == 0 {
            return self.stretch_q8;
        }
        let range = i64::from(STRETCH_Q8_ONE)..=i64::from(STRETCH_Q8_MAX);
        (i64::from(self.stretch_q8) + i64::from(self.offsets.stretch_q8))
            .clamp(*range.start(), *range.end()) as u32
    }

    pub(super) fn fold(&self) -> i32 {
        let fold = i32::from(self.distortion);
        if self.offsets.fold == 0 {
            return fold;
        }
        fold.saturating_add(self.offsets.fold).clamp(0, FOLD_STEPS)
    }

    pub(super) fn reduced_by(&self) -> i32 {
        let reduce = i32::from(self.volume_reduce);
        if self.offsets.volume == 0 {
            return reduce;
        }
        reduce
            .saturating_sub(self.offsets.volume)
            .clamp(0, VOLUME_STEPS)
    }
}

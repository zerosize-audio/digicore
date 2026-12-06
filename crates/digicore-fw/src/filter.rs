//! Port of `filter_lpf()` from upstream `doth/filter.h`: a fixed-point biquad on the unsigned
//! 8-bit signal (it is fed `audio_now` as is, 0..=255, not centred).

use crate::tables::LPF;

/// Highest cutoff index; above it the firmware bypasses the filter.
pub const LPF_MAX: i32 = 45;

/// `x1_f, x2_f, y1_f, y2_f`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Lpf {
    pub x1: i32,
    pub x2: i32,
    pub y1: i32,
    pub y2: i32,
}

impl Lpf {
    /// `filter_lpf(x, f_, q)`; `q` is unused upstream too. A negative `f_` selects index 0;
    /// otherwise its low byte is used (`uint8_t f = f_`), capped at [`LPF_MAX`].
    pub fn filter_lpf(&mut self, x: i32, f: i32, _q: u8) -> u8 {
        let mut idx = f as u8;
        if f < 0 {
            idx = 0;
        }
        if i32::from(idx) > LPF_MAX {
            idx = LPF_MAX as u8;
        }
        let [b0, b1, b2, a1, a2] = LPF[usize::from(idx)];
        // 32-bit wrapping arithmetic, as the firmware's int on the RP2040.
        let y = b0
            .wrapping_mul(x)
            .wrapping_add(b1.wrapping_mul(self.x1))
            .wrapping_add(b2.wrapping_mul(self.x2))
            .wrapping_sub(a1.wrapping_mul(self.y1))
            .wrapping_sub(a2.wrapping_mul(self.y2));
        let y = y >> 20;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y as u8
    }
}

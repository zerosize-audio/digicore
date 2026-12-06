//! newlib's `rand()` (the C library the RP2040 firmware links) and the firmware's `randint()`.

/// `RAND_MAX` in newlib.
pub const RAND_MAX: i32 = 0x7fff_ffff;

/// newlib's 64-bit LCG behind `rand()`. The firmware never calls `srand()`, so the state starts
/// at 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewlibRand {
    next: u64,
}

impl Default for NewlibRand {
    fn default() -> Self {
        Self { next: 1 }
    }
}

impl NewlibRand {
    /// The state after `srand(seed)`.
    #[must_use]
    pub fn with_state(next: u64) -> Self {
        Self { next }
    }

    /// The raw LCG state.
    #[must_use]
    pub fn state(&self) -> u64 {
        self.next
    }

    /// Sets the raw LCG state (`srand()` sets it to the seed).
    pub fn set_state(&mut self, next: u64) {
        self.next = next;
    }

    /// `rand()`: `next = next * 6364136223846793005 + 1; return (next >> 32) & 0x7fffffff`.
    pub fn rand(&mut self) -> i32 {
        self.next = self
            .next
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((self.next >> 32) & 0x7fff_ffff) as i32
    }

    /// `randint(min, max)` with the firmware's double arithmetic (main.cpp:329):
    /// `(int)((1.0 + (max - min)) * rand() / (RAND_MAX + 1.0)) + min`.
    pub fn randint(&mut self, min: i32, max: i32) -> i32 {
        let max_value = max.wrapping_sub(min);
        let r = f64::from(self.rand());
        let scaled = (1.0 + f64::from(max_value)) * r / (f64::from(RAND_MAX) + 1.0);
        // C truncates toward zero; the value is always in range of `int` here.
        (scaled as i32).wrapping_add(min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_values_match_newlib() {
        // next = 1 -> 6364136223846793006 -> >> 32 = 1481765933 (0x5851F42D), masked.
        let mut r = NewlibRand::default();
        assert_eq!(r.rand(), 0x5851_f42d & 0x7fff_ffff);
        let mut r = NewlibRand::default();
        let mut next: u64 = 1;
        for _ in 0..1000 {
            next = next.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            assert_eq!(r.rand(), ((next >> 32) & 0x7fff_ffff) as i32);
        }
    }

    #[test]
    fn randint_stays_in_range() {
        let mut r = NewlibRand::default();
        for _ in 0..10_000 {
            let v = r.randint(3, 16);
            assert!((3..=16).contains(&v));
        }
    }
}

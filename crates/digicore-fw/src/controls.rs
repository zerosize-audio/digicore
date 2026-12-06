//! Ports of the small upstream helper classes: `doth/button.h`, `doth/knob.h`, `doth/led.h`,
//! `doth/ledarray.h`, `doth/sequencer.h` and `doth/trigger_out.h`. Pin access goes through the
//! caller, which owns [`crate::VirtualIo`].

/// upstream: doth/button.h `class Button`
#[derive(Debug, Clone, Copy, Default)]
pub struct Button {
    val: [bool; 2],
    rising: bool,
    falling: bool,
    changed: bool,
    debounce: u16,
    debounce_time: u16,
}

impl Button {
    /// `Init()`; `pressed` is the pin state at boot (`1 - gpio_get()`).
    pub fn init(&mut self, debounce_time: u16, pressed: bool) {
        self.debounce_time = debounce_time;
        self.val[1] = pressed;
    }

    #[must_use]
    pub fn on(&self) -> bool {
        self.val[0]
    }

    pub fn set(&mut self, v: bool) {
        self.val[0] = v;
        self.rising = self.val[0] && !self.val[1];
        self.falling = !self.val[0] & self.val[1];
        self.changed = self.rising || self.falling;
        if self.changed {
            self.debounce = self.debounce_time;
        }
        self.val[1] = self.val[0];
    }

    /// `Read()`; `pressed` is `1 - gpio_get()`.
    pub fn read(&mut self, pressed: bool) {
        if self.debounce == 0 {
            self.set(pressed);
        } else {
            self.changed = false;
            self.rising = false;
            self.falling = false;
            self.debounce -= 1;
        }
    }

    /// `Changed(reset)`: with `reset` the flag reads true only once.
    pub fn changed(&mut self, reset: bool) -> bool {
        if self.changed && reset {
            self.changed = false;
            return true;
        }
        self.changed
    }

    /// `ChangedHigh(reset)`: a change to pressed. With `reset` any change is consumed, also a
    /// release (which then reads false).
    pub fn changed_high(&mut self, reset: bool) -> bool {
        if self.changed && reset {
            self.changed = false;
            return self.val[1];
        }
        self.changed && self.val[1]
    }

    #[must_use]
    pub fn rising(&self) -> bool {
        self.rising
    }

    #[must_use]
    pub fn falling(&self) -> bool {
        self.falling
    }
}

/// Reads of a knob ignored after `Init()` / `Reset()`.
pub const KNOB_STARTUP: u16 = 800;

/// upstream: doth/knob.h `class Knob`
#[derive(Debug, Clone, Copy, Default)]
pub struct Knob {
    val: [u16; 2],
    val_max: u16,
    startup: u16,
    changed: bool,
}

impl Knob {
    pub fn init(&mut self) {
        self.val_max = 4095;
        self.startup = KNOB_STARTUP;
    }

    pub fn reset(&mut self) {
        self.startup = KNOB_STARTUP;
    }

    /// The last accepted value, `4095 - adc` (rises clockwise).
    #[must_use]
    pub fn value(&self) -> u16 {
        self.val[1]
    }

    #[must_use]
    pub fn value_max(&self) -> u16 {
        self.val_max
    }

    /// `Read()` with the raw ADC result.
    pub fn read(&mut self, adc_raw: u16) {
        let adc = 4095u16.wrapping_sub(adc_raw);
        self.val[0] = adc;
        self.changed = (i32::from(self.val[0]) - i32::from(self.val[1])).abs() > 100;
        if self.changed {
            self.val[1] = self.val[0];
        }
    }

    /// `Changed()`: false (and counts down) during the startup window.
    pub fn changed(&mut self) -> bool {
        if self.startup > 0 {
            self.startup -= 1;
            return false;
        }
        self.changed
    }

    /// Reads left in the startup window.
    #[must_use]
    pub fn startup(&self) -> u16 {
        self.startup
    }
}

/// upstream: doth/led.h `class LED` (software PWM: on while `dim_i < dim`).
#[derive(Debug, Clone, Copy, Default)]
pub struct Led {
    dim: u8,
    dim_i: u8,
}

impl Led {
    #[must_use]
    pub fn val(&self) -> u8 {
        self.dim
    }

    /// `Update()`; returns the pin level.
    pub fn update(&mut self) -> bool {
        self.dim_i = self.dim_i.wrapping_add(1);
        self.dim_i < self.dim
    }

    pub fn set_dim(&mut self, dim: u16) {
        self.dim = if dim < 255 { dim as u8 } else { 255 };
    }
}

/// upstream: doth/ledarray.h `class LEDArray` (the eight pad LEDs on GPIO 12-19).
#[derive(Debug, Clone, Copy, Default)]
pub struct LedArray {
    led: [Led; 8],
    vals: [u8; 8],
}

impl LedArray {
    /// `Update()`: one software-PWM step; returns the pin levels, bit n = LED n.
    pub fn update(&mut self) -> u8 {
        let mut pins = 0u8;
        for i in 0..8 {
            if self.vals[i] != self.led[i].val() {
                self.led[i].set_dim(u16::from(self.vals[i]));
            }
            if self.led[i].update() {
                pins |= 1 << i;
            }
        }
        pins
    }

    pub fn clear(&mut self) {
        self.vals = [0; 8];
    }

    /// `Set(i, v)` with `v` in 0..1000. As upstream, `v * 255 / 1000` is stored in a byte, so
    /// values over 1000 wrap (10000 gives 246). Upstream writes out of bounds for `i >= 8` (into
    /// a counter nothing reads); here that is a no-op.
    pub fn set(&mut self, i: u8, v: u16) {
        let v = (u32::from(v) * 255 / 1000) as u16;
        if let Some(slot) = self.vals.get_mut(usize::from(i))
            && u16::from(*slot) != v
        {
            *slot = v as u8;
        }
    }

    /// `Add(i, v)`; as upstream it stores `v`, not the sum, unless the sum overflows.
    pub fn add(&mut self, i: u8, v: u16) {
        let v = (u32::from(v) * 255 / 1000) as u16;
        if let Some(slot) = self.vals.get_mut(usize::from(i))
            && u16::from(*slot) != v
        {
            *slot = if u32::from(*slot) + u32::from(v) > 255 {
                255
            } else {
                v as u8
            };
        }
    }

    /// `SetBinary(v)`: bit 7 on LED 0. `255 * bit` is truncated to a byte (128 -> 128, 64 ->
    /// 192, ..., 1 -> 255), as upstream.
    pub fn set_binary(&mut self, v: u8) {
        let mut bit: u32 = 128;
        for slot in &mut self.vals {
            *slot = (255 * (u32::from(v) & bit)) as u8;
            bit /= 2;
        }
    }

    /// Target brightness per LED.
    #[must_use]
    pub fn vals(&self) -> [u8; 8] {
        self.vals
    }
}

/// Steps of sequencer memory.
pub const SEQUENCER_STEPS: usize = 128;

/// upstream: doth/sequencer.h `class Sequencer`
#[derive(Debug, Clone, Copy)]
pub struct Sequencer {
    is_playing: bool,
    is_recording: bool,
    len: u8,
    mem: [u8; SEQUENCER_STEPS],
}

impl Default for Sequencer {
    fn default() -> Self {
        Self {
            is_playing: false,
            is_recording: false,
            len: 0,
            mem: [0; SEQUENCER_STEPS],
        }
    }
}

impl Sequencer {
    pub fn init(&mut self) {
        self.is_playing = false;
        self.is_recording = false;
        self.len = 0;
    }

    pub fn reset(&mut self) {
        self.len = 0;
    }

    /// `Load()`: memory from bytes 100..228, length at 98, playing flag at 99.
    pub fn load(&mut self, save_data: &[u8; 256]) {
        self.mem
            .copy_from_slice(&save_data[100..100 + SEQUENCER_STEPS]);
        self.len = save_data[98];
        if save_data[99] == 1 {
            self.is_playing = true;
        }
    }

    pub fn save(&self, save_data: &mut [u8; 256]) {
        save_data[99] = u8::from(self.is_playing && self.len > 0);
        save_data[98] = self.len;
        save_data[100..100 + SEQUENCER_STEPS].copy_from_slice(&self.mem);
    }

    /// `Record(v)`. Upstream writes past `mem` once more than 128 steps are recorded (undefined
    /// behaviour that corrupts the globals after it); here such steps are dropped, but `len`
    /// still counts on, wrapping at 256 as the `uint8_t` does.
    pub fn record(&mut self, v: u8) {
        if self.is_recording {
            if let Some(slot) = self.mem.get_mut(usize::from(self.len)) {
                *slot = v;
            }
            self.len = self.len.wrapping_add(1);
        }
    }

    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.is_playing && self.len > 0
    }

    #[must_use]
    pub fn is_recording(&self) -> bool {
        self.is_recording
    }

    pub fn set_recording(&mut self, on: bool) {
        self.is_recording = on;
        if on {
            self.is_playing = false;
        }
    }

    pub fn set_playing(&mut self, on: bool) {
        self.is_recording = false;
        self.is_playing = on;
    }

    /// Last recorded step, 255 when empty.
    #[must_use]
    pub fn last(&self) -> u8 {
        if self.len > 0 {
            self.step(usize::from(self.len) - 1)
        } else {
            255
        }
    }

    /// `Next(beat)`: the step for an eighth-note count.
    #[must_use]
    pub fn next(&self, beat: u32) -> u8 {
        if self.is_playing && self.len > 0 {
            self.step((beat % u32::from(self.len)) as usize)
        } else {
            0
        }
    }

    /// Steps past 128 read as 0 (upstream reads whatever follows `mem`).
    fn step(&self, i: usize) -> u8 {
        self.mem.get(i).copied().unwrap_or(0)
    }

    #[must_use]
    pub fn len(&self) -> u8 {
        self.len
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[must_use]
    pub fn mem(&self) -> &[u8; SEQUENCER_STEPS] {
        &self.mem
    }
}

/// upstream: `doth/trigger_out.h` `class TriggerOut`
#[derive(Debug, Clone, Copy, Default)]
pub struct TriggerOut {
    pulse_width_us: u32,
    deadline_us: u32,
    high: bool,
}

impl TriggerOut {
    pub fn init(&mut self, milliseconds: u16) {
        self.pulse_width_us = u32::from(milliseconds) * 1000;
        self.deadline_us = 0;
        self.high = false;
    }

    /// `Update()`: `Some(false)` when the pulse ends now.
    pub fn update(&mut self, now_us: u32) -> Option<bool> {
        if self.high && now_us.wrapping_sub(self.deadline_us) as i32 >= 0 {
            self.high = false;
            return Some(false);
        }
        None
    }

    /// `Trigger()`: starts a pulse; the pin goes high.
    pub fn trigger(&mut self, now_us: u32) {
        self.deadline_us = now_us.wrapping_add(self.pulse_width_us);
        self.high = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knob_ignores_startup_reads() {
        let mut k = Knob::default();
        k.init();
        k.read(0);
        for _ in 0..KNOB_STARTUP {
            assert!(!k.changed());
        }
        assert!(k.changed());
        assert_eq!(k.value(), 4095);
    }

    #[test]
    fn ledarray_byte_truncation() {
        let mut l = LedArray::default();
        l.set(0, 10_000);
        assert_eq!(l.vals()[0], 246);
        l.set(1, 950);
        assert_eq!(l.vals()[1], 242);
        l.set_binary(0xff);
        assert_eq!(l.vals(), [128, 192, 224, 240, 248, 252, 254, 255]);
    }

    #[test]
    fn button_changed_high_consumes_release() {
        let mut b = Button::default();
        b.init(10, false);
        b.read(true);
        assert!(b.on());
        assert!(b.changed_high(true));
        assert!(!b.changed_high(true));
        for _ in 0..10 {
            b.read(false);
        }
        b.read(false);
        assert!(!b.on());
        assert!(!b.changed_high(true));
        assert!(!b.changed(false));
    }
}

//! The virtual RP2040 the firmware runs against: inputs it reads, outputs it writes, and the
//! emulated `time_us_32()`. Everything is plain data; the owner (the machine, or a test) sets
//! inputs and fake time and reads outputs between calls into [`crate::Firmware`].

/// Audio PWM pin.
pub const AUDIO_PIN: u32 = 20;
/// Trigger output pin (10 ms pulse per beat).
pub const TRIGGER_PIN: u32 = 21;
/// Data pin of the RGB LED.
pub const RGB_PIN: u32 = 23;
/// Onboard LED, toggled every beat.
pub const BEAT_LED_PIN: u32 = 25;
/// First of the eight pad LED pins (GPIO 12-19).
pub const LED_PIN_BASE: u32 = 12;

/// Messages the USB MIDI queue can hold between drains.
pub const MIDI_QUEUE: usize = 32;

/// A raw 3-byte MIDI message the firmware sent over USB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MidiMessage {
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
}

impl MidiMessage {
    #[must_use]
    pub fn bytes(&self) -> [u8; 3] {
        [self.status, self.data1, self.data2]
    }
}

/// Fixed-capacity outbox for MIDI messages; full = newest messages dropped.
#[derive(Debug, Clone, Copy, Default)]
pub struct MidiOutbox {
    msgs: [MidiMessage; MIDI_QUEUE],
    len: usize,
}

impl MidiOutbox {
    pub fn push(&mut self, msg: MidiMessage) {
        if self.len < MIDI_QUEUE {
            self.msgs[self.len] = msg;
            self.len += 1;
        }
    }

    /// Messages since the last [`MidiOutbox::clear`].
    #[must_use]
    pub fn as_slice(&self) -> &[MidiMessage] {
        &self.msgs[..self.len]
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Pins, ADC, PWM and clock of the emulated board.
#[derive(Debug, Clone, Copy, Default)]
pub struct VirtualIo {
    /// What `time_us_32()` returns.
    pub time_us: u32,
    /// Raw ADC readings of the selector, knob A and knob B (0..=4095; the firmware uses
    /// `4095 - raw`, so turning clockwise lowers the raw value).
    pub adc: [u16; 3],
    /// Pads held, bit n = pad n (GPIO 4 + n reads low).
    pub buttons: u8,
    /// Last level written to the audio PWM (`audio_now * 8`, 0..=2040).
    pub pwm_level: u16,
    /// GPIO output levels, bit n = GPIO n.
    pub gpio_out: u32,
    /// The RGB LED colour last shown: knob A in red, knob B in blue.
    pub rgb: [u8; 3],
    /// USB MIDI messages sent; the owner drains them.
    pub midi: MidiOutbox,
}

impl VirtualIo {
    /// `gpio_put()`
    pub fn gpio_put(&mut self, gpio: u32, value: bool) {
        if gpio < 32 {
            if value {
                self.gpio_out |= 1 << gpio;
            } else {
                self.gpio_out &= !(1 << gpio);
            }
        }
    }

    /// Whether pad `i` (0-7) is held.
    #[must_use]
    pub fn pad(&self, i: u8) -> bool {
        (self.buttons >> i) & 1 == 1
    }

    /// The eight pad LED pins, bit n = pad n.
    #[must_use]
    pub fn leds(&self) -> u8 {
        (self.gpio_out >> LED_PIN_BASE) as u8
    }

    #[must_use]
    pub fn beat_led(&self) -> bool {
        (self.gpio_out >> BEAT_LED_PIN) & 1 == 1
    }

    #[must_use]
    pub fn trigger(&self) -> bool {
        (self.gpio_out >> TRIGGER_PIN) & 1 == 1
    }
}

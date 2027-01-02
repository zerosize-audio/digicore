//! A bit-exact Rust port of the Pikocore firmware's audio and control logic (upstream
//! `schollz/pikocore` at 1af735e, MIT, Copyright (c) 2023 Zack Scholl).
//!
//! [`Firmware`] holds all firmware state and does no I/O of its own: every pin, ADC reading,
//! PWM write, MIDI message and the clock go through a [`VirtualIo`] the caller owns. Drive it
//! like the RP2040 does:
//!
//! ```
//! use digicore_fw::{Firmware, VirtualIo};
//!
//! let mut fw = Firmware::new();
//! let mut io = VirtualIo::default();
//! fw.boot(&mut io);
//! for tick in 0u64..7_000 {
//!     io.time_us = (tick * 4_000_000 / 484_375) as u32; // carrier ticks at 121 093.75 Hz
//!     let level = fw.isr(&mut io); // the PWM wrap interrupt: one carrier period
//!     assert_eq!(level, 128); // no bank: silence
//!     if tick % 7 == 0 {
//!         fw.loop_iter(&mut io); // one control-loop iteration
//!     }
//! }
//! ```
//!
//! The per-tick path allocates nothing and contains no `unsafe`.

// The firmware state mirrors upstream globals, many of them flags.
#![allow(clippy::struct_excessive_bools)]

mod bank;
mod clock_sync;
mod controls;
mod filter;
mod firmware;
mod io;
mod queue;
mod rand;
pub mod tables;

pub use bank::{
    AUDIO_CAPACITY_BYTES, AUDIO_FLASH_OFFSET, AudioBank, AudioSample, BANK_HEADER_SIZE, BANK_MAGIC,
    BANK_MAX_SAMPLES, BANK_SAMPLE_RATE, BANK_VERSION, FIRMWARE_RESERVE, FLASH_TOTAL_BYTES,
    SETTINGS_FLASH_OFFSET,
};
pub use clock_sync::{
    ClockDiagnostics, ClockEvent, ClockEventType, ClockSource, ClockState, ClockSync, MAX_BPM_X100,
    MIN_BPM_X100,
};
pub use controls::{
    Button, KNOB_STARTUP, Knob, Led, LedArray, SEQUENCER_STEPS, Sequencer, TriggerOut,
};
pub use filter::{LPF_MAX, Lpf};
pub use firmware::{
    CHANCE_STEPS, DEFAULT_MIDI_NOTES, FILTER_STEPS, FOLD_STEPS, Firmware, FirmwareView, LoopState,
    Offsets, SETTINGS_PAGE, STRETCH_STEPS_Q8, Signals, VOLUME_STEPS,
};
pub use io::{
    AUDIO_PIN, BEAT_LED_PIN, LED_PIN_BASE, MIDI_QUEUE, MidiMessage, MidiOutbox, RGB_PIN,
    TRIGGER_PIN, VirtualIo,
};
pub use queue::SpscQueue;
pub use rand::{NewlibRand, RAND_MAX};

/// The firmware's integer PWM carrier rate: `clock_get_hz(clk_sys) / 2048`.
pub const PWM_CARRIER_HZ: u32 = 121_093;

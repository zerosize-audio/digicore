//! State shared between the audio thread, the editor and the worker thread.
//!
//! - The audio thread publishes a [`UiSnapshot`] with `try_lock` (never blocks).
//! - The editor and worker send [`Command`]s through a lock-protected SPSC ring; the audio thread
//!   drains its consumer end without locking.
//! - Buffers the audio thread lets go of (an old bank) come back through a second ring and are
//!   dropped off the audio thread.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Mutex, RwLock};

use digicore_bank::Bank;
use digicore_machine::UiSnapshot;

/// Messages to the audio thread.
#[derive(Debug)]
pub enum Command {
    /// Replace the bank with this hardware blob.
    SetBank(Box<[u8]>),
    /// Replace the firmware's settings page (sequencer memory and saved settings).
    SetSettings(Box<[u8; 256]>),
    /// Clear the sequencer memory.
    ClearSequencer,
    /// Start previewing a bank sample (raw, at its own speed), or stop with `None`.
    Preview(Option<u16>),
    /// Fire one of the firmware's four-pad key combos (as if the pads were pressed together).
    Combo(Combo),
    /// Jump straight to a bank sample (the hero chevrons), as selector 1 / knob A would.
    SelectSample(u16),
    /// Set the BREAK amount directly (selector 1 / knob B semantics), knob value 0..=4095.
    SetBreak(u16),
}

/// The firmware's key combos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combo {
    /// Pads 2+3+6+7: toggle lock clock.
    LockClock,
    /// Pads 1+2+7+8: reset the break effects.
    ResetFx,
    /// Pads 1+4+5+8: start/stop.
    StartStop,
}

impl Combo {
    /// The pads (bit per pad) the combo holds.
    #[must_use]
    pub fn mask(self) -> u8 {
        match self {
            Combo::LockClock => 0b0110_0110,
            Combo::ResetFx => 0b1100_0011,
            Combo::StartStop => 0b1001_1001,
        }
    }
}

/// Buffers handed back by the audio thread to be dropped elsewhere.
#[derive(Debug)]
pub enum Garbage {
    Bank(Box<[u8]>),
    Settings(Box<[u8; 256]>),
}

const RING: usize = 16;

pub struct Shared {
    /// Latest firmware state for the editor.
    pub snapshot: Mutex<UiSnapshot>,
    /// Pads held with the mouse or computer keyboard (bit per pad).
    pub gui_pads: AtomicU8,
    /// Incremented by the editor on every frame. The audio thread ignores [`Self::gui_pads`] once
    /// it stops moving, so a pad held while the window closes does not stay held.
    pub editor_frame: AtomicU32,
    /// The bank being edited (source of truth for the bank page and for saving).
    pub bank: RwLock<Bank>,
    /// Incremented on every bank edit; the editor redraws lists from it.
    pub bank_serial: AtomicU32,
    /// A worker job (import, export, factory build) is running.
    pub busy: AtomicBool,
    /// Last worker error, shown by the bank page.
    pub last_error: Mutex<Option<String>>,
    /// MIDI learn: index into the CC map waiting for the next CC, 255 = off. Set by the editor.
    pub learn_target: AtomicU8,
    /// MIDI learn result from the audio thread: `0x1_0000 | target << 8 | cc`, 0 = none. The
    /// editor applies it to the saved CC map and clears it.
    pub learned: AtomicU32,
    commands: Mutex<rtrb::Producer<Command>>,
    garbage: Mutex<rtrb::Consumer<Garbage>>,
}

/// The audio thread's ends of the rings.
pub struct AudioEnds {
    pub commands: rtrb::Consumer<Command>,
    pub garbage: rtrb::Producer<Garbage>,
}

impl Shared {
    #[must_use]
    pub fn new() -> (Self, AudioEnds) {
        let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(RING);
        let (gb_tx, gb_rx) = rtrb::RingBuffer::new(RING);
        (
            Self {
                snapshot: Mutex::new(UiSnapshot::default()),
                gui_pads: AtomicU8::new(0),
                editor_frame: AtomicU32::new(0),
                bank: RwLock::new(Bank::default()),
                bank_serial: AtomicU32::new(0),
                busy: AtomicBool::new(false),
                last_error: Mutex::new(None),
                learn_target: AtomicU8::new(255),
                learned: AtomicU32::new(0),
                commands: Mutex::new(cmd_tx),
                garbage: Mutex::new(gb_rx),
            },
            AudioEnds {
                commands: cmd_rx,
                garbage: gb_tx,
            },
        )
    }

    /// Sends a command to the audio thread. Returns it back if the ring is full.
    ///
    /// # Errors
    /// The ring is full (the audio thread is not running).
    pub fn send(&self, cmd: Command) -> Result<(), Command> {
        self.drop_garbage();
        let mut tx = self
            .commands
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tx.push(cmd).map_err(|rtrb::PushError::Full(c)| c)
    }

    /// Drops buffers the audio thread has released. Called from non-audio threads.
    pub fn drop_garbage(&self) {
        let mut rx = self
            .garbage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while rx.pop().is_ok() {}
    }

    /// A copy of the latest snapshot.
    #[must_use]
    pub fn snapshot(&self) -> UiSnapshot {
        *self
            .snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Marks the bank as edited.
    pub fn bump_bank(&self) {
        self.bank_serial.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_error(&self, msg: Option<String>) {
        *self
            .last_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = msg;
    }
}

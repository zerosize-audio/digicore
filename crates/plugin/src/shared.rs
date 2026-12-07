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

use crate::params::CcTarget;

pub use digicore_machine::{Combo, Command, Garbage};

const RING: usize = 16;

/// CC targets the editor writes back to their host parameters. Pads are left out: they act like
/// notes, and a frame-rate gesture would lag or miss short hits.
pub const CC_WRITE_BACK: [CcTarget; 5] = [
    CcTarget::Selector,
    CcTarget::KnobA,
    CcTarget::KnobB,
    CcTarget::FilterVol,
    CcTarget::Output,
];

/// [`Shared::cc_overrides`] value for "no override" (a NaN pattern no CC produces).
pub const NO_OVERRIDE: u32 = u32::MAX;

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
    /// Live CC overrides of [`CC_WRITE_BACK`], as the normalised value's `f32` bits, or
    /// [`NO_OVERRIDE`]. Written by the audio thread, applied to the host parameters by the editor.
    pub cc_overrides: [AtomicU32; CC_WRITE_BACK.len()],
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
                cc_overrides: std::array::from_fn(|_| AtomicU32::new(NO_OVERRIDE)),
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

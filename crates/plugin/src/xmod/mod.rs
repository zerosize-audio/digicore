//! XMOD: modulation between all Zerosize synths that run on this computer.
//!
//! [`Rack`] is the machine as the others see it: what they hear of it and what they move. [`Seat`]
//! is digicore's place in the studio. It is saved with the project and has the page.
//!
//! Nothing here writes to a parameter, a knob or the firmware's settings: offsets are added where a
//! value is read, and without a route the code is the one that runs without XMOD.

mod ports;
mod seat;

use std::ops::Range;

use digicore_machine::{Machine, MidiOut, Offsets, Patchbay, Signals};
use zerosize_xmod::{DestInfo, ModBlock, Modulate, Note, Share, SourceInfo};

pub use ports::{Dest, Source};
pub use seat::{INFO, Seat, Wiring};

/// Largest block the plugin renders at once.
pub const MAX_CHUNK: usize = 4096;
/// How often a route moves the Filter/Vol pot, in frames. It is smoothed over 20 ms.
const POT_STEP: usize = 32;
/// The loudest that a route makes the output: +12 dB, as its parameter.
const LOUDEST: f32 = 4.0;
/// MIDI messages that the firmware can send in a block.
const MIDI_OUT: usize = 16;
/// The signals that are not notes.
const SIGNALS: [Source; 6] = [
    Source::Trigger,
    Source::Gate,
    Source::Slice,
    Source::Position,
    Source::LoopPosition,
    Source::Retrig,
];

/// The machine with all that it needs for a block, and what it sent in the last one.
pub struct Rack {
    pub machine: Machine,
    /// The Filter/Vol pot as the panel has it.
    pub filter_vol: f32,
    /// The output gain for each frame of the next block.
    pub gain: Vec<f32>,
    sent: Sent,
    offsets: Vec<Offsets>,
    heard: Heard,
    /// The slice's note that the others hold.
    sounding: Option<u8>,
}

/// What the machine made of a block.
struct Sent {
    mono: Vec<f32>,
    midi: [MidiOut; MIDI_OUT],
    midi_len: usize,
}

/// What the others hear of a block.
struct Heard {
    signals: [Vec<f32>; SIGNALS.len()],
    /// The newest value of each.
    last: [f32; SIGNALS.len()],
    /// Frames that are filled.
    filled: usize,
    /// The notes of slices: frame, key and velocity. 0 ends the note.
    notes: [(usize, u8, u8); MIDI_OUT],
    notes_len: usize,
}

impl Rack {
    /// Allocates all that rendering needs.
    #[must_use]
    pub fn new(machine: Machine) -> Self {
        Self {
            filter_vol: machine.inputs().filter_vol,
            machine,
            gain: vec![1.0; MAX_CHUNK],
            sent: Sent {
                mono: vec![0.0; MAX_CHUNK],
                midi: [MidiOut {
                    offset: 0,
                    status: 0,
                    data1: 0,
                    data2: 0,
                }; MIDI_OUT],
                midi_len: 0,
            },
            offsets: vec![Offsets::default(); MAX_CHUNK],
            heard: Heard {
                signals: std::array::from_fn(|_| vec![0.0; MAX_CHUNK]),
                last: [0.0; SIGNALS.len()],
                filled: 0,
                notes: [(0, 0, 0); MIDI_OUT],
                notes_len: 0,
            },
            sounding: None,
        }
    }

    /// What the firmware sent in the last block.
    #[must_use]
    pub fn midi_out(&self) -> &[MidiOut] {
        &self.sent.midi[..self.sent.midi_len]
    }

    /// Renders a block of at most [`MAX_CHUNK`] frames with nothing plugged in.
    pub fn play(&mut self, [left, right]: [&mut [f32]; 2]) {
        let n = left.len();
        self.sent.midi_len = 0;
        self.sent.render(&mut self.machine, 0..n, &mut ());
        let out = left.iter_mut().zip(right);
        for (((l, r), s), gain) in out.zip(&self.sent.mono).zip(&self.gain) {
            *l = s * gain;
            *r = *l;
        }
    }
}

impl Sent {
    /// Runs the machine for these frames of the block.
    fn render(&mut self, machine: &mut Machine, frames: Range<usize>, bay: &mut impl Patchbay) {
        let (midi, len, start) = (&mut self.midi, &mut self.midi_len, frames.start);
        #[allow(clippy::cast_possible_truncation)]
        let mut send = |m: MidiOut| {
            if let Some(slot) = midi.get_mut(*len) {
                *slot = MidiOut {
                    offset: m.offset + start as u32,
                    ..m
                };
                *len += 1;
            }
        };
        machine.process_with(&mut self.mono[frames], &mut send, bay);
    }
}

/// What is plugged into the machine for some frames of a block.
struct Cables<'a> {
    /// Empty if nobody moves the firmware.
    offsets: &'a [Offsets],
    /// Where the frames start in the block.
    start: usize,
    listens: bool,
    heard: &'a mut Heard,
}

impl Patchbay for Cables<'_> {
    fn offsets(&self, frame: usize) -> Option<Offsets> {
        self.offsets.get(self.start + frame).copied()
    }

    fn hear(&mut self, frame: usize, trigger: bool, signals: impl Fn() -> Signals) {
        if !self.listens {
            return;
        }
        let now = signals();
        self.heard.last = [
            f32::from(u8::from(trigger)),
            now.gate,
            now.slice,
            now.position,
            now.loop_position,
            now.retrig,
        ];
        self.heard.fill_to(self.start + frame + 1);
    }

    fn slice(&mut self, frame: usize, note: u8, velocity: u8) {
        self.heard.push(self.start + frame, note, velocity);
    }
}

impl Heard {
    /// Writes the newest values up to this frame. At high sample rates some frames have no tick, at
    /// others the last tick of a frame counts.
    fn fill_to(&mut self, end: usize) {
        let start = self.filled.min(end.saturating_sub(1));
        for (signal, value) in self.signals.iter_mut().zip(self.last) {
            signal[start..end].fill(value);
        }
        self.filled = end;
    }

    fn push(&mut self, frame: usize, note: u8, velocity: u8) {
        if let Some(slot) = self.notes.get_mut(self.notes_len) {
            *slot = (frame, note, velocity);
            self.notes_len += 1;
        }
    }
}

impl Modulate for Rack {
    type Source = Source;
    type Dest = Dest;

    fn source(source: Source) -> Share<SourceInfo> {
        ports::source(source)
    }

    fn dest(dest: Dest) -> Share<DestInfo> {
        ports::dest(dest)
    }

    fn inventory(&self) -> Vec<String> {
        ports::inventory()
    }

    fn render(&mut self, block: &mut ModBlock<'_, Self>, [left, right]: [&mut [f32]; 2]) {
        let n = block.frames();
        self.sent.midi_len = 0;
        if n == 0 {
            return;
        }
        let mut routed = false;
        for dest in ports::IN_FIRMWARE {
            let Some(values) = block.audio(dest, None) else {
                continue;
            };
            if !routed {
                self.offsets[..n].fill(Offsets::default());
                routed = true;
            }
            for (offsets, v) in self.offsets.iter_mut().zip(values) {
                ports::plug(offsets, dest, *v);
            }
        }
        (self.heard.filled, self.heard.notes_len) = (0, 0);
        if self.machine.firmware().muted()
            && let Some(note) = self.sounding
        {
            // The firmware ends a note only when the next one starts.
            self.heard.push(0, note, 0);
        }

        let pot = block.audio(Dest::FilterVol, None);
        let mut start = 0;
        while start < n {
            let end = if pot.is_some() {
                (start + POT_STEP).min(n)
            } else {
                n
            };
            if let Some(pot) = pot {
                let moved = self.filter_vol + pot[start];
                self.machine.move_filter_vol(moved.clamp(0.0, 1.0));
            }
            let mut cables = Cables {
                offsets: if routed { &self.offsets[..n] } else { &[] },
                start,
                listens: SIGNALS.iter().any(|s| block.wanted(*s)),
                heard: &mut self.heard,
            };
            self.sent.render(&mut self.machine, start..end, &mut cables);
            start = end;
        }
        if pot.is_some() {
            self.machine.move_filter_vol(self.filter_vol);
        }
        self.heard.fill_to(n);

        let level = block.audio(Dest::Output, None);
        for i in 0..n {
            let gain = level.map_or(self.gain[i], |level| {
                (self.gain[i] + level[i]).clamp(0.0, LOUDEST.max(self.gain[i]))
            });
            left[i] = self.sent.mono[i] * gain;
            right[i] = left[i];
        }
        for (source, signal) in SIGNALS.iter().zip(&self.heard.signals) {
            block.tap(*source, None, 0, &signal[..n]);
        }
        self.send_slices(block);
    }
}

impl Rack {
    fn send_slices(&mut self, block: &mut ModBlock<'_, Self>) {
        for &(frame, key, velocity) in &self.heard.notes[..self.heard.notes_len] {
            #[allow(clippy::cast_possible_truncation)]
            let (frame, channel) = (frame.min(block.frames() - 1) as u32, 0);
            if let Some(key) = self.sounding.take() {
                let off = Note::Off {
                    frame,
                    key,
                    channel,
                };
                block.note(Source::Slices, off);
            }
            if velocity > 0 {
                let on = Note::On {
                    frame,
                    key,
                    channel,
                    velocity: f32::from(velocity.min(127)) / 127.0,
                };
                block.note(Source::Slices, on);
                self.sounding = Some(key);
            }
        }
    }
}

#[cfg(test)]
mod tests;

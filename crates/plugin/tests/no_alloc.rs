//! Real-time safety: nothing the audio thread calls allocates or frees memory.
//!
//! A counting allocator wraps the system one for this test binary. Allocations made while
//! `GUARD` is set on the current thread are counted, and the test fails if there are any.
//!
//! Release builds only: in debug builds nih-plug installs its own allocation checker as the
//! global allocator. CI runs `cargo test --release --test no_alloc`.
#![cfg(not(debug_assertions))]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use digicore_machine::{
    Combo, Command, Inputs, Machine, RandomMode, Resync, SyncMode, SyncOptions, Transport,
    UiSnapshot, WhenStopped,
};
use digicore_plugin::cc::CcControl;
use digicore_plugin::params::CcTarget;
use digicore_plugin::shared::Shared;
use digicore_plugin::xmod::{MAX_CHUNK, Rack, Seat, Wiring};
use zerosize_xmod::{Address, Clock, Format, Note, Studio};

struct Counting;

static COUNT: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static GUARD: Cell<bool> = const { Cell::new(false) };
}

fn note() {
    if GUARD.with(Cell::get) {
        COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

// SAFETY: forwards every call to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note();
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note();
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// Runs `f` and returns how many allocations it made on this thread.
fn allocations(f: impl FnOnce()) -> usize {
    // The count is for one test at a time.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().expect("no test fails while it counts");
    COUNT.store(0, Ordering::Relaxed);
    GUARD.with(|g| g.set(true));
    f();
    GUARD.with(|g| g.set(false));
    COUNT.load(Ordering::Relaxed)
}

/// A one-sample bank (8 slices at 120 BPM) built by hand.
fn bank() -> Vec<u8> {
    const HEADER: usize = 12_288;
    let frames = 24_000usize * 2;
    let mut blob = vec![0xffu8; HEADER + frames];
    let mut put = |at: usize, v: u32| blob[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(0, 0x4f4b_4950);
    put(4, 2);
    put(8, HEADER as u32);
    put(12, 24_000);
    put(16, 1);
    put(20, frames as u32);
    put(24, (16 * 1024 * 1024 - 512 * 1024 - HEADER) as u32);
    put(32, 0);
    put(36, frames as u32);
    blob[40..42].copy_from_slice(&120u16.to_le_bytes());
    blob[42..44].copy_from_slice(&4u16.to_le_bytes());
    blob[44] = 100;
    blob[45] = 0;
    blob[46..54].copy_from_slice(b"loop\0\0\0\0");
    for (i, b) in blob[HEADER..].iter_mut().enumerate() {
        *b = (128 + ((i * 7) % 90) as i32 - 45) as u8;
    }
    blob
}

#[test]
fn the_audio_path_does_not_allocate() {
    let rate = 48_000.0;
    let mut m = Machine::new(rate);
    m.set_bank(&bank()).expect("valid bank");
    // Everything a block can need, prepared before the guarded region.
    let mut out = vec![0.0f32; 4096];
    let mut snap = UiSnapshot::default();
    let spare_bank: Box<[u8]> = bank().into_boxed_slice();
    let page = Box::new([0xffu8; 256]);
    let opts = |mode| SyncOptions {
        mode,
        resync: Resync::OneBar,
        when_stopped: WhenStopped::Mute,
        random: RandomMode::Locked,
        seed: 7,
    };
    let mut garbage = Vec::with_capacity(8);
    let mut midi = 0usize;
    let (shared, _ends) = Shared::new();
    let mut cc = CcControl::default();
    let current = [0.0f32; 13];

    let n = allocations(|| {
        let mut ppq = 0.0;
        for block in 0..400usize {
            let size = [64usize, 512, 1, 4096, 333][block % 5];
            let playing = block % 97 != 50;
            let mode = if block % 150 < 140 {
                SyncMode::Host
            } else {
                SyncMode::Internal
            };
            let jump = if block % 120 == 119 { 3.0 } else { 0.0 };
            m.set_transport(
                &Transport {
                    playing,
                    bpm: 100.0 + (block % 7) as f64,
                    ppq_pos: ppq + jump,
                    bar_start_ppq: ((ppq + jump) / 4.0).floor() * 4.0,
                    time_sig_num: 4,
                    time_sig_den: 4,
                },
                opts(mode),
            );
            m.set_inputs(Inputs {
                selector: (block % 8) as u8 + 1,
                knob_a: (block % 11) as f32 / 10.0,
                knob_b: (block % 13) as f32 / 12.0,
                filter_vol: 0.5 + (block % 5) as f32 / 10.0,
                pads: if block % 9 == 0 { 0b0000_0100 } else { 0 },
                ..Inputs::default()
            });
            m.note(
                36 + (block % 13) as u8,
                if block % 2 == 0 { 100 } else { 0 },
            );
            cc.on_cc(
                &shared,
                20 + (block % 12) as u8,
                (block % 128) as f32 / 127.0,
                &current,
            );
            let _ = cc.resolve(CcTarget::KnobA, 0.0);
            let _ = cc.pads([block % 4 == 0; 8]);
            m.set_trigger_note((block % 3 == 0).then_some(60));
            match block {
                10 => garbage.push(m.command(Command::Combo(Combo::LockClock))),
                20 => garbage.push(m.command(Command::Preview(Some(0)))),
                30 => garbage.push(m.command(Command::SelectSample(0))),
                40 => garbage.push(m.command(Command::SetBreak(2000))),
                60 => garbage.push(m.command(Command::ClearSequencer)),
                _ => {}
            }
            m.process_with_midi(&mut out[..size], &mut |_| midi += 1);
            m.snapshot(&mut snap);
            ppq += size as f64 / f64::from(rate) * 100.0 / 60.0;
        }
    });
    assert_eq!(n, 0, "allocations on the audio path");

    // Swapping in a bank or a settings page moves boxes in and out without allocating; the old
    // ones come back to be dropped elsewhere.
    let mut back = Vec::with_capacity(2);
    let n = allocations(|| {
        back.push(m.command(Command::SetBank(spare_bank)));
        back.push(m.command(Command::SetSettings(page)));
        m.process(&mut out[..512]);
    });
    assert_eq!(n, 0, "allocations while swapping bank and settings");
    assert!(back.iter().all(Option::is_some));
    assert!(midi > 0);
    drop(garbage);
}

/// The same with XMOD: two synths that move each other and play each other's pads.
#[test]
fn the_audio_path_with_xmod_does_not_allocate() {
    let format = Format {
        host_rate: 48_000.0,
        engine_rate: 48_000.0,
        host_buffer: 512,
        engine_buffer: MAX_CHUNK,
    };
    let studio = Studio::loopback();
    let mut synths = [(); 2].map(|()| {
        let seat = Seat::default();
        seat.use_studio(studio.clone());
        seat.prepare(format, false);
        let mut machine = Machine::new(48_000.0);
        machine.set_bank(&bank()).expect("valid bank");
        let transport = Transport {
            playing: true,
            ..Transport::default()
        };
        machine.set_transport(&transport, SyncOptions::default());
        (seat, Wiring::default(), Rack::new(machine))
    });
    let panels = [0, 1].map(|i| synths[i].0.panel().expect("the host has started it"));
    let port = |i: usize, port: &str| Address {
        instance: panels[i].id(),
        port: port.to_owned(),
    };
    for panel in panels.iter().cycle().take(4) {
        panel.tick();
    }
    for (from, to, depth) in [
        ("slice_now", "speed", 7.0),
        ("position", "filter_vol", -0.4),
        ("loop_position", "sample", 1.0),
        ("xmod.audio", "scratch", 0.5),
        ("slices", "xmod.notes", 1.0),
    ] {
        for (a, b) in [(0, 1), (1, 0)] {
            panels[b]
                .connect(port(a, from), port(b, to), depth)
                .expect("both ports are there");
        }
    }
    let [mut left, mut right] = [[0.0f32; 512]; 2];
    let (mut n, mut notes) = (0, 0);
    for block in 0..400 {
        let clock = Clock {
            song: f64::from(block) * 512.0,
            playing: true,
            tempo: 120.0,
        };
        for ((seat, wiring, rack), panel) in synths.iter_mut().zip(&panels) {
            panel.tick();
            n += allocations(|| {
                seat.follow(wiring);
                let engine = wiring.engine.as_mut().expect("it was posted");
                let machine = &mut rack.machine;
                engine.notes(clock, 512, |note| {
                    notes += 1;
                    match note {
                        Note::On { key, .. } => machine.note(key, 100),
                        Note::Off { key, .. } => machine.note(key, 0),
                    }
                });
                let out = [&mut left[..], &mut right[..]];
                engine.render(rack, clock, &[], [0.0; 4], out);
            });
        }
    }
    assert!(notes > 0, "notes came through");
    assert_eq!(n, 0, "allocations on the audio path");
}

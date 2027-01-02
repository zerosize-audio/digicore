//! digicore plugin: CLAP, VST3, an Audio Unit (v2) on macOS, and a standalone.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use digicore_machine::{
    DacMode, Inputs, Machine, MidiOut, RandomMode as MRandom, Resync as MResync, SyncMode as MSync,
    SyncOptions, Transport, WhenStopped as MStopped,
};
use nih_plug::prelude::*;
use zerosize_xmod::{Clock, Format, LateInput, Later, Note};

pub mod cc;
pub mod params;
pub mod shared;
pub mod ui;
pub mod xmod;

use cc::{CcControl, TARGETS};
use params::{CcTarget, DacParam, DigicoreParams, PADS, RandomMode, Resync, SyncMode, WhenStopped};
use shared::{AudioEnds, Shared};
use xmod::{MAX_CHUNK, Rack, Wiring};

/// Logical editor size, in points.
pub const EDITOR_SIZE: (u32, u32) = (1280, 960);

/// Credit line for the upstream firmware (MIT), shown in the editor and the About page.
pub const CREDIT: &str =
    "DSP and behaviour based on the Pikocore firmware by Zack Scholl / Infinite Digits (MIT)";

/// Events that can wait for their time.
const EVENTS: usize = 4096;
/// Notes that other synths can play in a block.
const NOTES: usize = 1024;

/// Editor pads are ignored once the editor has not drawn a frame for this long (seconds).
const EDITOR_TIMEOUT_S: f32 = 0.25;

pub struct Digicore {
    params: Arc<DigicoreParams>,
    shared: Arc<Shared>,
    audio: AudioEnds,
    rack: Rack,
    wiring: Wiring,
    late: Late,
    /// What the host was told.
    latency: u32,
    /// The parameters that play now.
    live: Live,
    cc: CcControl,
    sample_rate: f32,
    /// Last editor frame counter seen, and samples since it moved.
    editor_frame: u32,
    editor_idle: u32,
    /// Last settings page revision copied into the saved state.
    settings_serial: u32,
    snapshot: digicore_machine::UiSnapshot,
}

/// The host's parameters, as they were at the start of a block.
#[derive(Debug, Clone, Copy)]
struct Live {
    /// Those that a CC can drive, which its override is measured against.
    cc: [f32; TARGETS],
    dac: DacMode,
    sync: SyncOptions,
    macros: [f32; 4],
}

/// What the host does to digicore.
#[derive(Debug, Clone, Copy)]
enum Event {
    /// A block starts.
    Block(Live, Transport),
    /// A key goes down (velocity > 0) or up.
    Note {
        key: u8,
        velocity: u8,
    },
    Cc {
        cc: u8,
        value: f32,
    },
}

/// The host's input on its way to the machine. It waits for the synths that modulate this one, or
/// passes straight through if nobody does.
struct Late {
    /// Frames since the plugin was started.
    now: u64,
    events: Later<Event>,
    /// The output parameter's gain, as smoothed by the host's framework.
    gain: LateInput,
    /// A block was played since the start.
    started: bool,
    /// What other synths play on this one in this block. These notes are in time already.
    theirs: Vec<Note>,
    /// The notes that begin with a chunk.
    notes: Vec<Note>,
}

impl Late {
    fn new() -> Self {
        Self {
            now: 0,
            events: Later::new(EVENTS),
            gain: LateInput::new(),
            started: false,
            theirs: Vec::with_capacity(NOTES),
            notes: Vec::with_capacity(NOTES + EVENTS),
        }
    }
}

impl Default for Digicore {
    fn default() -> Self {
        let (shared, audio) = Shared::new();
        Self {
            params: Arc::new(DigicoreParams::default()),
            shared: Arc::new(shared),
            audio,
            live: Live::of(&DigicoreParams::default()),
            rack: Rack::new(Machine::default()),
            wiring: Wiring::default(),
            late: Late::new(),
            latency: 0,
            cc: CcControl::default(),
            sample_rate: 44_100.0,
            editor_frame: 0,
            editor_idle: u32::MAX,
            settings_serial: 0,
            snapshot: digicore_machine::UiSnapshot::default(),
        }
    }
}

impl Digicore {
    /// Loads the saved bank (or the factory bank) into the editor's copy and the machine.
    fn load_bank(&mut self) {
        let saved = self
            .params
            .state
            .read()
            .map(|s| s.bank_zstd_b64.clone())
            .unwrap_or_default();
        let bank = if saved.is_empty() {
            digicore_bank::factory_bank(0)
        } else {
            ui::worker::decode_bank(&saved).unwrap_or_else(|e| {
                nih_log!("saved bank unreadable, using the factory bank: {e}");
                digicore_bank::factory_bank(0)
            })
        };
        match bank.to_blob() {
            Ok(blob) => {
                if let Err(e) = self.rack.machine.set_bank(&blob) {
                    nih_log!("bank rejected by the firmware: {e:?}");
                }
            }
            Err(e) => nih_log!("bank could not be serialised: {e}"),
        }
        if let Ok(mut b) = self.shared.bank.write() {
            *b = bank;
        }
        self.shared.bump_bank();
    }

    fn load_settings(&mut self) {
        let page = self
            .params
            .settings_page
            .lock()
            .map(|p| p.clone())
            .unwrap_or_default();
        if let Ok(page) = <[u8; params::SETTINGS_PAGE]>::try_from(page.as_slice()) {
            self.rack.machine.set_settings(&page);
        }
    }

    /// The panel as the firmware sees it: host parameters, overridden by MIDI CC.
    fn inputs(&mut self, editor_pads: u8) -> Inputs {
        let current = self.live.cc;
        let pad_params: [bool; PADS] = std::array::from_fn(|i| current[4 + i] >= 0.5);

        let selector = self.cc.resolve(CcTarget::Selector, current[0]);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let selector = 1 + (selector.clamp(0.0, 1.0) * 7.0).round() as u8;
        Inputs {
            selector,
            knob_a: self.cc.resolve(CcTarget::KnobA, current[1]),
            knob_b: self.cc.resolve(CcTarget::KnobB, current[2]),
            filter_vol: self.cc.resolve(CcTarget::FilterVol, current[3]),
            pads: self.cc.pads(pad_params) | editor_pads,
            dac_mode: self.live.dac,
        }
    }

    /// Editor pads, unless the editor has stopped drawing (closed or hidden).
    fn editor_pads(&mut self, block: usize) -> u8 {
        let frame = self.shared.editor_frame.load(Ordering::Relaxed);
        if frame == self.editor_frame {
            self.editor_idle = self
                .editor_idle
                .saturating_add(u32::try_from(block).unwrap_or(u32::MAX));
        } else {
            self.editor_frame = frame;
            self.editor_idle = 0;
        }
        #[allow(clippy::cast_precision_loss)]
        let idle_s = self.editor_idle as f32 / self.sample_rate;
        if idle_s > EDITOR_TIMEOUT_S {
            0
        } else {
            self.shared.gui_pads.load(Ordering::Acquire)
        }
    }

    /// Brings the plugin's place among the synths up to date, and tells the host how late it is.
    /// Returns how long this block's input waits.
    fn follow_xmod(&mut self, host: &mut impl HostEvents) -> u32 {
        self.params.xmod.follow(&mut self.wiring);
        let wait = self.wiring.wait.frames();
        let latency = self.rack.machine.latency_samples() + wait;
        if latency != self.latency {
            self.latency = latency;
            host.set_latency(latency);
        }
        wait
    }

    /// Applies an event that is due.
    fn apply(&mut self, event: Event) {
        match event {
            Event::Block(live, transport) => {
                self.live = live;
                self.late.started = true;
                self.rack.machine.set_transport(&transport, live.sync);
            }
            Event::Note { key, velocity } => self.play(key, velocity),
            Event::Cc { cc, value } => {
                self.cc.on_cc(&self.shared, cc, value, &self.live.cc);
            }
        }
    }

    /// A key goes down (velocity > 0) or up at the start of the next chunk.
    fn play(&mut self, key: u8, velocity: u8) {
        self.rack.machine.note(key, velocity);
        let (frame, channel) = (0, 0);
        if self.late.notes.len() < self.late.notes.capacity() {
            self.late.notes.push(if velocity > 0 {
                Note::On {
                    frame,
                    key,
                    channel,
                    velocity: f32::from(velocity) / 127.0,
                }
            } else {
                Note::Off {
                    frame,
                    key,
                    channel,
                }
            });
        }
    }

    /// Takes the host's events of this block, and the block itself, to be played when they are due.
    fn receive(&mut self, transport: &Transport, wait: u32, host: &mut impl HostEvents) {
        let now = self.late.now;
        let wait = u64::from(wait);
        let live = Live::of(&self.params);
        if !self.late.started && wait > 0 {
            // Until the first block is due, the song stands.
            let standing = Transport {
                playing: false,
                ..*transport
            };
            self.apply(Event::Block(live, standing));
        }
        self.take(now + wait, Event::Block(live, *transport));
        while let Some(event) = host.next_event() {
            let due = now + u64::from(event.timing()) + wait;
            match event {
                NoteEvent::NoteOn { note, velocity, .. } => {
                    let velocity = midi_velocity(velocity);
                    self.take(
                        due,
                        Event::Note {
                            key: note,
                            velocity,
                        },
                    );
                }
                NoteEvent::NoteOff { note, .. } => {
                    self.take(
                        due,
                        Event::Note {
                            key: note,
                            velocity: 0,
                        },
                    );
                }
                NoteEvent::MidiCC { cc, value, .. } => self.take(due, Event::Cc { cc, value }),
                _ => {}
            }
        }
    }

    fn take(&mut self, due: u64, event: Event) {
        if let Err(event) = self.late.events.push(due, event) {
            // Too many to hold back. Early is better than a pad that hangs.
            self.apply(event);
        }
    }

    /// Fetches what other synths play on this one in the next `len` frames.
    fn fetch_notes(&mut self, clock: Clock, len: usize) {
        let theirs = &mut self.late.theirs;
        theirs.clear();
        if let Some(engine) = &mut self.wiring.engine {
            engine.notes(clock, len, |note| {
                if theirs.len() < NOTES {
                    theirs.push(note);
                }
            });
        }
    }

    /// Renders one host block into `channels` (all the same length), applying the host's events
    /// at their sample positions and sending the trigger-out notes back.
    fn render(
        &mut self,
        channels: &mut [&mut [f32]],
        transport: &Transport,
        host: &mut impl HostEvents,
    ) {
        let [left, right] = channels else {
            return;
        };
        let len = left.len();

        // Settings that live outside the host parameters; skipped for a block if the editor
        // holds the lock.
        if let Ok(state) = self.params.state.try_read() {
            self.cc.set_map(state.cc_map);
            self.rack.machine.set_pad_notes(state.pad_notes);
            self.rack.machine.set_trigger_note(state.trigger_note);
        }

        while let Ok(cmd) = self.audio.commands.pop() {
            if let Some(garbage) = self.rack.machine.command(cmd) {
                // If the ring is full the buffer is dropped here; it never is in practice.
                let _ = self.audio.garbage.push(garbage);
            }
        }

        let wait = self.follow_xmod(host);
        self.receive(transport, wait, host);
        let editor_pads = self.editor_pads(len);
        let song = host.song().filter(|_| transport.playing);
        #[allow(clippy::cast_precision_loss)]
        let clock = Clock {
            song: song.map_or(0.0, |song| song as f64 - f64::from(wait)),
            playing: song.is_some(),
            tempo: transport.bpm,
        };
        self.fetch_notes(clock, len);

        let now = self.late.now;
        let end_of_block = now + len as u64;
        let mut next = self.late.events.pop_before(end_of_block);
        let mut theirs = 0;
        let mut start = 0;
        while start < len {
            let mut until = (start + MAX_CHUNK).min(len);
            // Apply every event due at `start`, then render up to the next one.
            while let Some((due, event)) = next {
                let at = usize::try_from(due.saturating_sub(now)).unwrap_or(0);
                if at > start {
                    until = until.min(at);
                    break;
                }
                self.apply(event);
                next = self.late.events.pop_before(end_of_block);
            }
            while let Some(note) = self.late.theirs.get(theirs).copied() {
                let at = note.frame() as usize;
                if at > start {
                    until = until.min(at);
                    break;
                }
                match note {
                    Note::On { key, velocity, .. } => self.play(key, midi_velocity(velocity)),
                    Note::Off { key, .. } => self.play(key, 0),
                }
                theirs += 1;
            }
            self.render_chunk(
                [&mut left[start..until], &mut right[start..until]],
                clock,
                start,
                wait,
                editor_pads,
            );
            for m in self.rack.midi_out() {
                send_midi(host, start, until - start, *m);
            }
            start = until;
        }
        self.late.now = end_of_block;

        // CC overrides for the editor to write back. Every target here takes a normalised value
        // (the knobs' 0..1 range is their normalised range too).
        for (slot, target) in self.shared.cc_overrides.iter().zip(shared::CC_WRITE_BACK) {
            let bits = self
                .cc
                .active(target)
                .map_or(shared::NO_OVERRIDE, f32::to_bits);
            slot.store(bits, Ordering::Relaxed);
        }

        self.publish();
    }

    /// Renders up to [`MAX_CHUNK`] frames that begin `start` frames into the block.
    fn render_chunk(
        &mut self,
        out: [&mut [f32]; 2],
        clock: Clock,
        start: usize,
        wait: u32,
        editor_pads: u8,
    ) {
        let inputs = self.inputs(editor_pads);
        self.rack.filter_vol = inputs.filter_vol;
        self.rack.machine.set_inputs(inputs);
        let output = self.live.cc[CcTarget::Output.index()];
        let output_cc = self.cc.resolve(CcTarget::Output, output);
        let cc_gain = ((output_cc - output).abs() > 1e-6)
            .then(|| self.params.output.preview_plain(output_cc));
        for gain in &mut self.rack.gain[..out[0].len()] {
            let param = self.params.output.smoothed.next();
            let [param, _] = self.late.gain.next([param; 2], wait);
            *gain = cc_gain.unwrap_or(param);
        }

        if let Some(engine) = &mut self.wiring.engine {
            #[allow(clippy::cast_precision_loss)]
            let passed = if clock.playing { start as f64 } else { 0.0 };
            let clock = Clock {
                song: clock.song + passed,
                ..clock
            };
            let (notes, macros) = (&self.late.notes, self.live.macros);
            engine.render(&mut self.rack, clock, notes, macros, out);
        } else {
            self.rack.play(out);
        }
        self.late.notes.clear();
    }

    fn publish(&mut self) {
        self.rack.machine.snapshot(&mut self.snapshot);
        if let Ok(mut snap) = self.shared.snapshot.try_lock() {
            *snap = self.snapshot;
        }
        if self.snapshot.settings_serial != self.settings_serial
            && let Ok(mut page) = self.params.settings_page.try_lock()
        {
            // The Vec keeps its capacity: no allocation after the first save.
            if page.len() == self.snapshot.settings.len() {
                page.copy_from_slice(&self.snapshot.settings);
                self.settings_serial = self.snapshot.settings_serial;
            } else if page.capacity() >= self.snapshot.settings.len() {
                page.clear();
                page.extend_from_slice(&self.snapshot.settings);
                self.settings_serial = self.snapshot.settings_serial;
            }
        }
    }
}

impl Live {
    /// The parameters as they are now.
    fn of(p: &DigicoreParams) -> Self {
        let mut cc = [0.0f32; TARGETS];
        cc[CcTarget::Selector.index()] = p.selector.modulated_normalized_value();
        cc[CcTarget::KnobA.index()] = p.knob_a.value();
        cc[CcTarget::KnobB.index()] = p.knob_b.value();
        cc[CcTarget::FilterVol.index()] = p.filter_vol.value();
        for (i, pad) in p.pads.iter().enumerate() {
            cc[4 + i] = f32::from(u8::from(pad.pressed.value()));
        }
        cc[CcTarget::Output.index()] = p.output.modulated_normalized_value();
        let sync = SyncOptions {
            mode: match p.sync.value() {
                SyncMode::Host => MSync::Host,
                SyncMode::Internal => MSync::Internal,
            },
            resync: match p.resync.value() {
                Resync::StartOnly => MResync::StartOnly,
                Resync::OneBar => MResync::OneBar,
                Resync::TwoBars => MResync::TwoBars,
                Resync::FourBars => MResync::FourBars,
            },
            when_stopped: match p.stopped.value() {
                WhenStopped::Mute => MStopped::Mute,
                WhenStopped::FreeRun => MStopped::FreeRun,
            },
            random: match p.random.value() {
                RandomMode::Locked => MRandom::Locked,
                RandomMode::Free => MRandom::Free,
            },
            seed: u64::try_from(p.seed.value()).unwrap_or(0),
        };
        Self {
            cc,
            dac: match p.dac.value() {
                DacParam::Pwm => DacMode::Pwm,
                DacParam::Clean => DacMode::Clean,
            },
            sync,
            macros: p.macros(),
        }
    }
}

/// A velocity from 0 to 1 as MIDI has it. A key that goes down never has 0.
fn midi_velocity(velocity: f32) -> u8 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let velocity = (velocity * 127.0).round().clamp(1.0, 127.0) as u8;
    velocity
}

/// The host's event streams for one block: what [`Digicore::render`] needs from the process
/// context besides the audio buffers. Tests drive it with their own events.
trait HostEvents {
    fn next_event(&mut self) -> Option<PluginNoteEvent<Digicore>>;
    fn send_event(&mut self, event: PluginNoteEvent<Digicore>);
    /// Where the song is, in samples, if the host says so.
    fn song(&self) -> Option<i64> {
        None
    }
    /// How late digicore is from now on.
    fn set_latency(&mut self, _samples: u32) {}
}

struct ContextEvents<'a, C>(&'a mut C);

impl<C: ProcessContext<Digicore>> HostEvents for ContextEvents<'_, C> {
    fn next_event(&mut self) -> Option<PluginNoteEvent<Digicore>> {
        self.0.next_event()
    }

    fn send_event(&mut self, event: PluginNoteEvent<Digicore>) {
        self.0.send_event(event);
    }

    fn song(&self) -> Option<i64> {
        self.0.transport().pos_samples()
    }

    fn set_latency(&mut self, samples: u32) {
        self.0.set_latency_samples(samples);
    }
}

/// The host transport as the machine takes it.
fn machine_transport(t: &nih_plug::context::process::Transport) -> Transport {
    Transport {
        playing: t.playing,
        bpm: t.tempo.unwrap_or(120.0),
        ppq_pos: t.pos_beats().unwrap_or(0.0),
        bar_start_ppq: t.bar_start_pos_beats().unwrap_or(0.0),
        time_sig_num: t
            .time_sig_numerator
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(4),
        time_sig_den: t
            .time_sig_denominator
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(4),
    }
}

fn send_midi(host: &mut impl HostEvents, start: usize, len: usize, m: MidiOut) {
    let timing = u32::try_from(start).unwrap_or(0)
        + m.offset
            .min(u32::try_from(len.saturating_sub(1)).unwrap_or(0));
    let channel = m.status & 0x0f;
    let velocity = f32::from(m.data2) / 127.0;
    match m.status & 0xf0 {
        0x90 if m.data2 > 0 => host.send_event(NoteEvent::NoteOn {
            timing,
            voice_id: None,
            channel,
            note: m.data1,
            velocity,
        }),
        0x80 | 0x90 => host.send_event(NoteEvent::NoteOff {
            timing,
            voice_id: None,
            channel,
            note: m.data1,
            velocity,
        }),
        _ => {}
    }
}

impl Plugin for Digicore {
    const NAME: &'static str = "digicore";
    const VENDOR: &'static str = "Zerosize Audio";
    const URL: &'static str = "https://github.com/zerosize-audio/digicore";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    // Instrument: no audio input, stereo out (the mono box duplicated).
    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
        main_input_channels: None,
        main_output_channels: NonZeroU32::new(2),
        ..AudioIOLayout::const_default()
    }];

    const MIDI_INPUT: MidiConfig = MidiConfig::MidiCCs;
    const MIDI_OUTPUT: MidiConfig = MidiConfig::Basic;
    const SAMPLE_ACCURATE_AUTOMATION: bool = true;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        ui::create(ui::EditorContext {
            params: self.params.clone(),
            shared: self.shared.clone(),
        })
    }

    fn initialize(
        &mut self,
        _layout: &AudioIOLayout,
        config: &BufferConfig,
        context: &mut impl InitContext<Self>,
    ) -> bool {
        self.sample_rate = config.sample_rate;
        self.rack = Rack::new(Machine::new(config.sample_rate));
        self.late = Late::new();
        self.load_bank();
        self.load_settings();
        self.settings_serial = 0;
        let rate = f64::from(config.sample_rate);
        let format = Format {
            host_rate: rate,
            engine_rate: rate,
            host_buffer: config.max_buffer_size.max(1) as usize,
            engine_buffer: MAX_CHUNK,
        };
        let offline = config.process_mode == ProcessMode::Offline;
        self.params.xmod.prepare(format, offline);
        self.params.xmod.follow(&mut self.wiring);
        if let Some(engine) = &mut self.wiring.engine {
            engine.prepare(format);
            engine.set_offline(offline);
        }
        self.latency = self.rack.machine.latency_samples() + self.wiring.wait.frames();
        context.set_latency_samples(self.latency);
        true
    }

    fn reset(&mut self) {
        self.rack.machine.all_notes_off();
        self.late.events.clear();
        self.late.started = false;
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let transport = machine_transport(context.transport());
        self.render(buffer.as_slice(), &transport, &mut ContextEvents(context));
        ProcessStatus::Normal
    }
}

impl ClapPlugin for Digicore {
    // Provisional IDs; they must not change once a release is out.
    const CLAP_ID: &'static str = "com.zerosize.digicore";
    const CLAP_DESCRIPTION: Option<&'static str> =
        Some("Lo-fi break mangler. DSP and behaviour based on the Pikocore firmware.");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[
        ClapFeature::Instrument,
        ClapFeature::Sampler,
        ClapFeature::Stereo,
    ];
}

impl Vst3Plugin for Digicore {
    const VST3_CLASS_ID: [u8; 16] = *b"ZerosizeDigicore";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] =
        &[Vst3SubCategory::Instrument, Vst3SubCategory::Sampler];
}

nih_export_clap!(Digicore);
nih_export_vst3!(Digicore);
#[cfg(target_os = "macos")]
clap_wrapper::export_auv2!();

#[cfg(test)]
mod host_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vst3_class_id_is_sixteen_ascii_bytes() {
        assert!(Digicore::VST3_CLASS_ID.is_ascii());
    }

    #[test]
    fn credit_names_upstream_and_licence() {
        assert!(CREDIT.contains("Zack Scholl") && CREDIT.contains("MIT"));
    }
}

#[cfg(test)]
mod sound_tests {
    use digicore_machine::{Inputs, Machine, SyncOptions, Transport};

    fn render(seconds: f32, playing: bool) -> Vec<f32> {
        let rate = 48_000.0;
        let mut m = Machine::new(rate);
        let blob = digicore_bank::factory_bank(0).to_blob().unwrap();
        m.set_bank(&blob).unwrap();
        m.set_inputs(Inputs::default());
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let total = (seconds * rate) as usize;
        let mut out = vec![0.0; total];
        let mut pos = 0.0;
        for block in out.chunks_mut(512) {
            let t = Transport {
                playing,
                bpm: 120.0,
                ppq_pos: pos,
                ..Transport::default()
            };
            m.set_transport(&t, SyncOptions::default());
            m.process(block);
            #[allow(clippy::cast_precision_loss)]
            {
                pos += block.len() as f64 / 48_000.0 * 2.0;
            }
        }
        out
    }

    pub(super) fn render_pub(seconds: f32) -> Vec<f32> {
        render(seconds, true)
    }

    fn rms(x: &[f32]) -> f32 {
        #[allow(clippy::cast_precision_loss)]
        let n = x.len() as f32;
        (x.iter().map(|s| s * s).sum::<f32>() / n).sqrt()
    }

    #[test]
    fn factory_bank_plays_with_the_host() {
        let out = render(2.0, true);
        let level = rms(&out[24_000..]);
        assert!(level > 0.01, "rms {level}");
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    }
}

#[cfg(test)]
mod render_demo {
    /// `DIGICORE_WAV=out.wav cargo test --release render_demo -- --ignored` writes 8 s of the
    /// factory bank to a 16-bit WAV file.
    #[test]
    #[ignore = "writes a file"]
    fn write_wav() {
        let Ok(path) = std::env::var("DIGICORE_WAV") else {
            return;
        };
        let out = super::sound_tests::render_pub(8.0);
        let mut bytes = Vec::new();
        let data_len = u32::try_from(out.len() * 2).unwrap();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        bytes.extend_from_slice(&96_000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for s in out {
            #[allow(clippy::cast_possible_truncation)]
            let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }
}

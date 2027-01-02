//! The plugin driven as a host would: initialised through nih-plug's `initialize`, then rendered
//! block by block with host events, transport and parameter values.
//!
//! nih-plug keeps parameter setters to its own wrappers, so a host moving a parameter is
//! simulated by swapping in parameters built with the new value ([`Host::set_params`]); the saved
//! state is shared with the old ones.

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::Ordering;

use super::*;
use crate::params::{DEFAULT_CC_MAP, PersistedState};
use crate::shared::{CC_WRITE_BACK, Command, NO_OVERRIDE};
use digicore_machine::Transport;

const RATE: f32 = 48_000.0;
const BLOCK: usize = 512;
/// Quarter notes per sample at 120 BPM.
const PPQ_PER_SAMPLE: f64 = 2.0 / 48_000.0;

#[derive(Default)]
struct Init {
    latency: Cell<u32>,
}

impl InitContext<Digicore> for Init {
    fn plugin_api(&self) -> PluginApi {
        PluginApi::Clap
    }

    fn execute(&self, (): ()) {}

    fn set_latency_samples(&self, samples: u32) {
        self.latency.set(samples);
    }

    fn set_current_voice_capacity(&self, _capacity: u32) {}
}

#[derive(Default)]
pub struct Events {
    queue: VecDeque<PluginNoteEvent<Digicore>>,
    sent: Vec<PluginNoteEvent<Digicore>>,
    /// Where the song is, if the host says so.
    pub song: Option<i64>,
    /// What the plugin told the host since the start.
    pub latency: Option<u32>,
}

impl HostEvents for Events {
    fn next_event(&mut self) -> Option<PluginNoteEvent<Digicore>> {
        self.queue.pop_front()
    }

    fn send_event(&mut self, event: PluginNoteEvent<Digicore>) {
        self.sent.push(event);
    }

    fn song(&self) -> Option<i64> {
        self.song
    }

    fn set_latency(&mut self, samples: u32) {
        self.latency = Some(samples);
    }
}

/// A plugin instance and the host around it.
pub struct Host {
    pub plugin: Digicore,
    pub events: Events,
    pub playing: bool,
    ppq: f64,
    pub latency: u32,
}

impl Host {
    fn new() -> Self {
        Self::with(Digicore::default())
    }

    /// Initialises `plugin` as a host does before the first block.
    pub fn with(mut plugin: Digicore) -> Self {
        let layout = Digicore::AUDIO_IO_LAYOUTS[0];
        let config = BufferConfig {
            sample_rate: RATE,
            min_buffer_size: None,
            max_buffer_size: 16_384,
            process_mode: ProcessMode::Realtime,
        };
        let mut init = Init::default();
        assert!(plugin.initialize(&layout, &config, &mut init));
        // The wrapper resets the smoothers to the parameter values when the plugin starts.
        reset_smoothers(&plugin.params);
        Self {
            plugin,
            events: Events::default(),
            playing: true,
            ppq: 0.0,
            latency: init.latency.get(),
        }
    }

    pub fn state(&self) -> std::sync::RwLockWriteGuard<'_, PersistedState> {
        self.plugin.params.state.write().unwrap()
    }

    /// Queues a host event; `timing` is its sample in the next block.
    fn event(&mut self, event: PluginNoteEvent<Digicore>) {
        self.events.queue.push_back(event);
    }

    /// Presses a key (velocity > 0) or lets it go at this sample of the next block.
    pub fn note(&mut self, timing: u32, note: u8, velocity: u8) {
        let (voice_id, channel, velocity) = (None, 0, f32::from(velocity) / 127.0);
        self.event(if velocity > 0.0 {
            NoteEvent::NoteOn {
                timing,
                voice_id,
                channel,
                note,
                velocity,
            }
        } else {
            NoteEvent::NoteOff {
                timing,
                voice_id,
                channel,
                note,
                velocity,
            }
        });
    }

    fn cc(&mut self, cc: u8, value: f32) {
        self.event(NoteEvent::MidiCC {
            timing: 0,
            channel: 0,
            cc,
            value,
        });
    }

    /// Renders one block of `len` samples and returns the left and right channels.
    pub fn block(&mut self, len: usize) -> (Vec<f32>, Vec<f32>) {
        let mut left = vec![f32::NAN; len];
        let mut right = vec![f32::NAN; len];
        let transport = Transport {
            playing: self.playing,
            bpm: 120.0,
            ppq_pos: self.ppq,
            ..Transport::default()
        };
        {
            let mut channels: [&mut [f32]; 2] = [&mut left, &mut right];
            self.plugin
                .render(&mut channels, &transport, &mut self.events);
        }
        if self.playing {
            #[allow(clippy::cast_precision_loss)]
            {
                self.ppq += len as f64 * PPQ_PER_SAMPLE;
            }
            if let Some(song) = &mut self.events.song {
                *song += i64::try_from(len).unwrap();
            }
        }
        (left, right)
    }

    /// Renders `seconds` in standard blocks and returns the left channel.
    pub fn run(&mut self, seconds: f32) -> Vec<f32> {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss
        )]
        let blocks = (seconds * RATE / BLOCK as f32).ceil() as usize;
        let mut out = Vec::with_capacity(blocks * BLOCK);
        for _ in 0..blocks {
            out.extend(self.block(BLOCK).0);
        }
        out
    }

    /// The host moves parameters: `edit` gets fresh default parameters to change. The saved
    /// state, the settings page and the editor state carry over.
    pub fn set_params(&mut self, edit: impl FnOnce(&mut DigicoreParams)) {
        let old = &self.plugin.params;
        let mut p = DigicoreParams {
            state: old.state.clone(),
            settings_page: old.settings_page.clone(),
            editor_state: old.editor_state.clone(),
            xmod: old.xmod.clone(),
            ..DigicoreParams::default()
        };
        edit(&mut p);
        reset_smoothers(&p);
        self.plugin.params = Arc::new(p);
    }

    fn inputs(&self) -> digicore_machine::Inputs {
        self.plugin.rack.machine.inputs()
    }

    fn override_of(&self, target: CcTarget) -> Option<f32> {
        let i = CC_WRITE_BACK.iter().position(|t| *t == target).unwrap();
        let bits = self.plugin.shared.cc_overrides[i].load(Ordering::Relaxed);
        (bits != NO_OVERRIDE).then(|| f32::from_bits(bits))
    }
}

fn reset_smoothers(p: &DigicoreParams) {
    p.output.smoothed.reset(p.output.value());
    p.filter_vol.smoothed.reset(p.filter_vol.value());
}

pub fn unit(name: &str, value: f32) -> FloatParam {
    FloatParam::new(name, value, FloatRange::Linear { min: 0.0, max: 1.0 })
}

fn rms(x: &[f32]) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let n = x.len().max(1) as f32;
    (x.iter().map(|s| s * s).sum::<f32>() / n).sqrt()
}

#[test]
fn initialize_reports_the_machines_latency() {
    let host = Host::new();
    assert!(host.latency > 0);
    assert_eq!(host.latency, host.plugin.rack.machine.latency_samples());
}

#[test]
fn plays_the_factory_bank_in_stereo() {
    let mut host = Host::new();
    host.run(1.0);
    let (l, r) = host.block(BLOCK);
    assert!(l.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    assert_eq!(l, r, "the mono box is duplicated to both channels");
    let out = host.run(1.0);
    assert!(rms(&out) > 0.01, "rms {}", rms(&out));
    assert_eq!(
        host.plugin.shared.bank.read().unwrap().samples,
        digicore_bank::factory_bank(0).samples
    );
}

#[test]
fn long_host_blocks_render_in_chunks_without_gaps() {
    let mut host = Host::new();
    host.run(1.0);
    let len = MAX_CHUNK * 2 + 300;
    let (l, r) = host.block(len);
    assert!(l.iter().all(|s| s.is_finite()), "every sample written");
    assert_eq!(l, r);
    // No silent stretch at the chunk seams.
    for seam in [MAX_CHUNK, MAX_CHUNK * 2] {
        let around = &l[seam - 64..seam + 64];
        assert!(around.iter().any(|s| s.abs() > 1e-4), "silence at {seam}");
    }
}

#[test]
fn cc_drives_a_knob_until_the_parameter_moves() {
    let mut host = Host::new();
    host.cc(21, 0.75);
    host.block(BLOCK);
    assert!((host.inputs().knob_a - 0.75).abs() < 1e-6);
    assert_eq!(host.override_of(CcTarget::KnobA), Some(0.75));
    assert_eq!(host.override_of(CcTarget::KnobB), None);

    // The editor writes the CC back to the parameter: the override is done.
    host.set_params(|p| p.knob_a = unit("Function A", 0.75));
    host.block(BLOCK);
    assert_eq!(host.override_of(CcTarget::KnobA), None);
    assert!((host.inputs().knob_a - 0.75).abs() < 1e-6);

    // Automation moves it again and wins.
    host.set_params(|p| p.knob_a = unit("Function A", 0.2));
    host.block(BLOCK);
    assert!((host.inputs().knob_a - 0.2).abs() < 1e-6);
}

#[test]
fn every_knob_follows_its_default_cc() {
    let mut host = Host::new();
    host.cc(22, 0.3);
    host.cc(23, 0.9);
    host.block(BLOCK);
    let inputs = host.inputs();
    assert!((inputs.knob_b - 0.3).abs() < 1e-6);
    assert!((inputs.filter_vol - 0.9).abs() < 1e-6);
    assert_eq!(host.override_of(CcTarget::KnobB), Some(0.3));
    assert_eq!(host.override_of(CcTarget::FilterVol), Some(0.9));
}

#[test]
fn cc_selector_reaches_every_position() {
    let mut host = Host::new();
    for position in 1..=8u8 {
        host.cc(20, f32::from(position - 1) / 7.0);
        host.block(BLOCK);
        assert_eq!(host.inputs().selector, position);
    }
}

#[test]
fn cc_pads_hold_and_release() {
    let mut host = Host::new();
    host.cc(24, 1.0);
    host.cc(31, 1.0);
    host.block(BLOCK);
    assert_eq!(host.inputs().pads, 0b1000_0001);
    host.cc(24, 0.0);
    host.block(BLOCK);
    assert_eq!(host.inputs().pads, 0b1000_0000);
    // Pads are not written back to parameters.
    assert!(CC_WRITE_BACK.iter().all(|t| !matches!(t, CcTarget::Pad(_))));
}

#[test]
fn output_cc_overrides_the_output_gain() {
    let mut loud = Host::new();
    let mut quiet = Host::new();
    quiet.cc(7, 0.0);
    let a = rms(&loud.run(1.5)[BLOCK * 20..]);
    let b = rms(&quiet.run(1.5)[BLOCK * 20..]);
    assert!(a > 0.01);
    // CC 7 at 0 is -60 dB.
    assert!(b < a * 0.002, "{b} vs {a}");
    assert_eq!(quiet.override_of(CcTarget::Output), Some(0.0));
}

#[test]
fn the_saved_cc_map_is_followed() {
    let mut host = Host::new();
    let mut map = DEFAULT_CC_MAP;
    map[CcTarget::KnobA.index()] = Some(50);
    host.state().cc_map = map;
    host.cc(21, 0.9);
    host.block(BLOCK);
    assert!(
        host.inputs().knob_a.abs() < 1e-6,
        "old CC no longer drives it"
    );
    host.cc(50, 0.6);
    host.block(BLOCK);
    assert!((host.inputs().knob_a - 0.6).abs() < 1e-6);
}

#[test]
fn midi_learn_takes_the_next_cc() {
    let mut host = Host::new();
    host.plugin.shared.learn_target.store(2, Ordering::Relaxed);
    host.cc(74, 0.8);
    host.block(BLOCK);
    assert_eq!(
        host.plugin.shared.learned.load(Ordering::Relaxed),
        0x1_0000 | (2 << 8) | 0x4a
    );
    assert!(
        host.inputs().knob_b.abs() < 1e-6,
        "the learned CC is consumed"
    );
}

#[test]
fn notes_hold_their_pads() {
    let mut host = Host::new();
    host.run(0.5);
    host.event(NoteEvent::NoteOn {
        timing: 0,
        voice_id: None,
        channel: 0,
        note: 38,
        velocity: 0.8,
    });
    host.block(BLOCK);
    host.block(BLOCK);
    assert_eq!(host.plugin.shared.snapshot().pads, 0b10, "note 38 is pad 2");
    host.event(NoteEvent::NoteOff {
        timing: 0,
        voice_id: None,
        channel: 0,
        note: 38,
        velocity: 0.0,
    });
    host.block(BLOCK);
    host.block(BLOCK);
    assert_eq!(host.plugin.shared.snapshot().pads, 0);
}

#[test]
fn saved_pad_notes_are_used_and_reset_releases_them() {
    let mut host = Host::new();
    host.run(0.5);
    host.state().pad_notes = [60, 61, 62, 63, 64, 65, 66, 67];
    host.block(BLOCK);
    host.event(NoteEvent::NoteOn {
        timing: 0,
        voice_id: None,
        channel: 0,
        note: 67,
        velocity: 1.0,
    });
    host.block(BLOCK);
    host.block(BLOCK);
    assert_eq!(host.plugin.shared.snapshot().pads, 0b1000_0000);
    host.plugin.reset();
    host.block(BLOCK);
    host.block(BLOCK);
    assert_eq!(host.plugin.shared.snapshot().pads, 0);
}

#[test]
fn events_split_the_block_at_their_sample() {
    // A CC late in the block applies from its sample on: the knob reads the new value after
    // the block, and the part before it rendered with the old value.
    let mut host = Host::new();
    host.event(NoteEvent::MidiCC {
        timing: 400,
        channel: 0,
        cc: 21,
        value: 0.5,
    });
    let before = host.plugin.rack.machine.tick();
    host.block(BLOCK);
    assert!(host.plugin.rack.machine.tick() > before);
    assert!((host.inputs().knob_a - 0.5).abs() < 1e-6);
}

#[test]
fn trigger_out_is_sent_as_the_saved_note() {
    let mut host = Host::new();
    host.run(2.0);
    // The firmware sends its own slice notes; the trigger note is separate and off by default.
    let trigger = |e: &&PluginNoteEvent<Digicore>| {
        e.voice_id().is_none()
            && matches!(
                e,
                NoteEvent::NoteOn { note: 127, .. } | NoteEvent::NoteOff { note: 127, .. }
            )
    };
    assert_eq!(host.events.sent.iter().filter(trigger).count(), 0);

    host.state().trigger_note = Some(127);
    host.run(4.0);
    let sent = &host.events.sent;
    let ons = sent
        .iter()
        .filter(|e| matches!(e, NoteEvent::NoteOn { note: 127, .. }))
        .count();
    let offs = sent
        .iter()
        .filter(|e| matches!(e, NoteEvent::NoteOff { note: 127, .. }))
        .count();
    assert!(ons > 0, "trigger notes sent");
    assert!(ons.abs_diff(offs) <= 1, "{ons} on, {offs} off");
    assert!(
        sent.iter()
            .all(|e| (e.timing() as usize) < BLOCK && matches!(e.channel(), Some(0)))
    );
}

#[test]
fn editor_pads_are_dropped_when_the_editor_stops_drawing() {
    let mut host = Host::new();
    host.plugin.shared.gui_pads.store(0b100, Ordering::Release);
    for _ in 0..4 {
        host.plugin
            .shared
            .editor_frame
            .fetch_add(1, Ordering::Relaxed);
        host.block(BLOCK);
    }
    assert_eq!(host.inputs().pads, 0b100);
    // The editor closes with the pad still held: released after EDITOR_TIMEOUT_S.
    host.run(EDITOR_TIMEOUT_S + 0.05);
    assert_eq!(host.inputs().pads, 0);
}

#[test]
fn commands_from_the_editor_reach_the_machine() {
    let mut host = Host::new();
    let mut small = digicore_bank::factory_bank(0);
    small.samples.truncate(2);
    let blob = small.to_blob().unwrap().into_boxed_slice();
    host.plugin.shared.send(Command::SetBank(blob)).unwrap();
    host.run(0.1);
    assert_eq!(host.plugin.shared.snapshot().sample_count, 2);
    // The old bank comes back as garbage for the editor side to drop.
    host.plugin.shared.drop_garbage();
}

#[test]
fn state_survives_save_and_load() {
    let mut a = Host::new();
    let mut bank = digicore_bank::factory_bank(0);
    bank.samples.truncate(3);
    ui::worker::persist_bank(&a.plugin.params, &bank).unwrap();
    {
        let mut s = a.state();
        s.pad_notes = [50, 51, 52, 53, 54, 55, 56, 57];
        s.trigger_note = Some(42);
        s.ui_scale = 150;
    }
    a.run(0.5);
    assert!(
        a.plugin.params.settings_page.lock().unwrap().is_empty(),
        "nothing saved until the firmware writes its settings"
    );
    // The firmware writes its settings page (as a save on the box does).
    let mut page = a.plugin.rack.machine.settings();
    page[10] ^= 0x55;
    a.plugin
        .shared
        .send(Command::SetSettings(Box::new(page)))
        .unwrap();
    a.run(0.1);
    let page = a.plugin.params.settings_page.lock().unwrap().clone();
    assert_eq!(page.as_slice(), a.plugin.rack.machine.settings().as_slice());
    assert_eq!(
        page[10],
        Digicore::default().rack.machine.settings()[10] ^ 0x55
    );

    // The host saves the persisted fields and loads them into a new instance.
    let fields = a.plugin.params.serialize_fields();
    let fresh = Digicore::default();
    fresh.params.deserialize_fields(&fields);
    let mut b = Host::with(fresh);

    assert_eq!(b.plugin.shared.bank.read().unwrap().samples, bank.samples);
    b.run(0.1);
    assert_eq!(b.plugin.shared.snapshot().sample_count, 3);
    assert_eq!(b.plugin.rack.machine.settings().as_slice(), page.as_slice());
    let s = b.state();
    assert_eq!(s.pad_notes, [50, 51, 52, 53, 54, 55, 56, 57]);
    assert_eq!(s.trigger_note, Some(42));
    assert_eq!(s.ui_scale, 150);
}

#[test]
fn an_unreadable_saved_bank_falls_back_to_the_factory_bank() {
    let plugin = Digicore::default();
    plugin.params.state.write().unwrap().bank_zstd_b64 = "not a bank".into();
    let mut host = Host::with(plugin);
    assert_eq!(
        host.plugin.shared.bank.read().unwrap().samples,
        digicore_bank::factory_bank(0).samples
    );
    let out = host.run(2.0);
    assert!(rms(&out[out.len() / 2..]) > 0.01);
}

#[test]
fn a_wrong_size_settings_page_is_ignored() {
    let plugin = Digicore::default();
    *plugin.params.settings_page.lock().unwrap() = vec![1, 2, 3];
    let host = Host::with(plugin);
    assert_eq!(
        host.plugin.rack.machine.settings(),
        Digicore::default().rack.machine.settings()
    );
}

#[test]
fn host_parameters_reach_the_machine() {
    let mut host = Host::new();
    host.set_params(|p| {
        p.selector = IntParam::new("Selector", 6, IntRange::Linear { min: 1, max: 8 });
        p.knob_b = unit("Function B", 0.4);
        p.dac = EnumParam::new("DAC", DacParam::Clean);
        p.pads[3].pressed = BoolParam::new("Pad 4", true);
    });
    host.block(BLOCK);
    let inputs = host.inputs();
    assert_eq!(inputs.selector, 6);
    assert!((inputs.knob_b - 0.4).abs() < 1e-6);
    assert_eq!(inputs.dac_mode, digicore_machine::DacMode::Clean);
    assert_eq!(inputs.pads, 0b1000);
}

#[test]
fn stopping_the_host_mutes_by_default() {
    let mut host = Host::new();
    host.run(1.0);
    host.playing = false;
    let out = host.run(1.0);
    assert!(rms(&out[out.len() / 2..]) < 1e-4);
}

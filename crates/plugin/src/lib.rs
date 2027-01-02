//! digicore plugin: CLAP, VST3, an Audio Unit (v2) on macOS, and a standalone.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use digicore_machine::{
    DacMode, Inputs, Machine, MidiOut, RandomMode as MRandom, Resync as MResync, SyncMode as MSync,
    SyncOptions, Transport, WhenStopped as MStopped,
};
use nice_plug::midi::{Channel, Key, VoiceID};
use nice_plug::prelude::*;

pub mod cc;
pub mod params;
pub mod shared;
pub mod ui;

use cc::{CcControl, TARGETS};
use params::{CcTarget, DacParam, DigicoreParams, PADS, RandomMode, Resync, SyncMode, WhenStopped};
use shared::{AudioEnds, Shared};

/// Logical editor size, in points.
pub const EDITOR_SIZE: (u32, u32) = (1280, 960);

/// Credit line for the upstream firmware (MIT), shown in the editor and the About page.
pub const CREDIT: &str =
    "DSP and behaviour based on the Pikocore firmware by Zack Scholl / Infinite Digits (MIT)";

/// Largest block the plugin pre-allocates for; longer host blocks are processed in chunks.
const MAX_CHUNK: usize = 4096;

/// Editor pads are ignored once the editor has not drawn a frame for this long (seconds).
const EDITOR_TIMEOUT_S: f32 = 0.25;

pub struct Digicore {
    params: Arc<DigicoreParams>,
    shared: Arc<Shared>,
    audio: AudioEnds,
    machine: Machine,
    mono: Vec<f32>,
    cc: CcControl,
    sample_rate: f32,
    /// Last editor frame counter seen, and samples since it moved.
    editor_frame: u32,
    editor_idle: u32,
    /// Last settings page revision copied into the saved state.
    settings_serial: u32,
    snapshot: digicore_machine::UiSnapshot,
    /// Current values of the CC targets' parameters, for override bookkeeping.
    cc_current: [f32; TARGETS],
}

impl Default for Digicore {
    fn default() -> Self {
        let (shared, audio) = Shared::new();
        Self {
            params: Arc::new(DigicoreParams::default()),
            shared: Arc::new(shared),
            audio,
            machine: Machine::default(),
            mono: Vec::new(),
            cc: CcControl::default(),
            sample_rate: 44_100.0,
            editor_frame: 0,
            editor_idle: u32::MAX,
            settings_serial: 0,
            snapshot: digicore_machine::UiSnapshot::default(),
            cc_current: [0.0; TARGETS],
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
                nice_log!("saved bank unreadable, using the factory bank: {e}");
                digicore_bank::factory_bank(0)
            })
        };
        match bank.to_blob() {
            Ok(blob) => {
                if let Err(e) = self.machine.set_bank(&blob) {
                    nice_log!("bank rejected by the firmware: {e:?}");
                }
            }
            Err(e) => nice_log!("bank could not be serialised: {e}"),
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
            self.machine.set_settings(&page);
        }
    }

    /// Reads the CC targets' parameter values, which a CC's override is measured against.
    fn read_cc_params(&mut self) {
        let p = &self.params;
        let mut current = [0.0f32; TARGETS];
        current[CcTarget::Selector.index()] = p.selector.modulated_normalized_value();
        current[CcTarget::KnobA.index()] = p.knob_a.value();
        current[CcTarget::KnobB.index()] = p.knob_b.value();
        current[CcTarget::FilterVol.index()] = p.filter_vol.value();
        for (i, pad) in p.pads.iter().enumerate() {
            current[4 + i] = f32::from(u8::from(pad.pressed.value()));
        }
        current[CcTarget::Output.index()] = p.output.modulated_normalized_value();
        self.cc_current = current;
    }

    /// The panel as the firmware sees it: host parameters, overridden by MIDI CC.
    fn inputs(&mut self, editor_pads: u8) -> Inputs {
        self.read_cc_params();
        let p = &self.params;
        let pad_params: [bool; PADS] = std::array::from_fn(|i| p.pads[i].pressed.value());
        let current = self.cc_current;

        let selector = self.cc.resolve(CcTarget::Selector, current[0]);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let selector = 1 + (selector.clamp(0.0, 1.0) * 7.0).round() as u8;
        Inputs {
            selector,
            knob_a: self.cc.resolve(CcTarget::KnobA, current[1]),
            knob_b: self.cc.resolve(CcTarget::KnobB, current[2]),
            filter_vol: self.cc.resolve(CcTarget::FilterVol, current[3]),
            pads: self.cc.pads(pad_params) | editor_pads,
            dac_mode: match p.dac.value() {
                DacParam::Pwm => DacMode::Pwm,
                DacParam::Clean => DacMode::Clean,
            },
        }
    }

    fn sync_options(&self) -> SyncOptions {
        let p = &self.params;
        SyncOptions {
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

    /// Renders one host block into `channels` (all the same length), applying the host's events
    /// at their sample positions and sending the trigger-out notes back.
    fn render(
        &mut self,
        channels: &mut [&mut [f32]],
        transport: &Transport,
        host: &mut impl HostEvents,
    ) {
        let len = channels.first().map_or(0, |c| c.len());

        // Settings that live outside the host parameters; skipped for a block if the editor
        // holds the lock.
        if let Ok(state) = self.params.state.try_read() {
            self.cc.set_map(state.cc_map);
            self.machine.set_pad_notes(state.pad_notes);
            self.machine.set_trigger_note(state.trigger_note);
        }

        while let Ok(cmd) = self.audio.commands.pop() {
            if let Some(garbage) = self.machine.command(cmd) {
                // If the ring is full the buffer is dropped here; it never is in practice.
                let _ = self.audio.garbage.push(garbage);
            }
        }

        let options = self.sync_options();
        self.machine.set_transport(transport, options);
        let editor_pads = self.editor_pads(len);
        // CCs at the block's first sample are measured against this block's parameter values.
        self.read_cc_params();

        let mut next_event = host.next_event();
        let mut start = 0;
        while start < len {
            // Apply every event due at `start`, then render up to the next one.
            while let Some(event) = next_event {
                let timing = event.timing() as usize;
                if timing > start {
                    break;
                }
                match event {
                    NoteEvent::NoteOn {
                        key: Key::Number(note),
                        velocity,
                        ..
                    } => {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        let v = (velocity * 127.0).round().clamp(1.0, 127.0) as u8;
                        self.machine.note(note, v);
                    }
                    NoteEvent::NoteOff {
                        key: Key::Number(note),
                        ..
                    } => self.machine.note(note, 0),
                    NoteEvent::MidiCC { cc, value, .. } => {
                        let current = self.cc_current;
                        self.cc.on_cc(&self.shared, cc, value, &current);
                    }
                    _ => {}
                }
                next_event = host.next_event();
            }
            let until = next_event.map_or(len, |e| (e.timing() as usize).clamp(start + 1, len));
            let n = (until - start).min(MAX_CHUNK);

            let inputs = self.inputs(editor_pads);
            self.machine.set_inputs(inputs);
            let output_cc = self
                .cc
                .resolve(CcTarget::Output, self.cc_current[CcTarget::Output.index()]);
            let cc_gain = ((output_cc - self.cc_current[CcTarget::Output.index()]).abs() > 1e-6)
                .then(|| self.params.output.preview_plain(output_cc));

            let mono = &mut self.mono[..n];
            let mut midi = [MidiOut {
                offset: 0,
                status: 0,
                data1: 0,
                data2: 0,
            }; 16];
            let mut midi_len = 0;
            self.machine.process_with_midi(mono, &mut |m| {
                if midi_len < midi.len() {
                    midi[midi_len] = m;
                    midi_len += 1;
                }
            });
            for m in &midi[..midi_len] {
                send_midi(host, start, n, *m);
            }
            for (i, s) in mono.iter().enumerate() {
                let param_gain = self.params.output.smoothed.next();
                let gain = cc_gain.unwrap_or(param_gain);
                for ch in channels.iter_mut() {
                    ch[start + i] = s * gain;
                }
            }
            start += n;
        }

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

    fn publish(&mut self) {
        self.machine.snapshot(&mut self.snapshot);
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

/// The host's event streams for one block: what [`Digicore::render`] needs from the process
/// context besides the audio buffers. Tests drive it with their own events.
trait HostEvents {
    fn next_event(&mut self) -> Option<PluginNoteEvent<Digicore>>;
    fn send_event(&mut self, event: PluginNoteEvent<Digicore>);
}

struct ContextEvents<'a, C>(&'a mut C);

impl<C: ProcessContext<Digicore>> HostEvents for ContextEvents<'_, C> {
    fn next_event(&mut self) -> Option<PluginNoteEvent<Digicore>> {
        self.0.next_event()
    }

    fn send_event(&mut self, event: PluginNoteEvent<Digicore>) {
        // Refused only when the block already has more events than the host takes.
        let _ = self.0.try_send_event(event);
    }
}

/// The host transport as the machine takes it.
fn machine_transport(t: &nice_plug::context::process::Transport) -> Transport {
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
            voice_id: VoiceID::Wildcard,
            channel: Channel::Number(channel),
            key: Key::Number(m.data1),
            velocity,
        }),
        0x80 | 0x90 => host.send_event(NoteEvent::NoteOff {
            timing,
            voice_id: VoiceID::Wildcard,
            channel: Channel::Number(channel),
            key: Key::Number(m.data1),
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
    type Editor = ui::window::EditorWindow;

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Self::Editor> {
        Some(ui::create(ui::EditorContext {
            params: self.params.clone(),
            shared: self.shared.clone(),
        }))
    }

    fn activate(
        &mut self,
        _layout: &AudioIOLayout,
        config: &BufferConfig,
        context: &mut impl ActivateContext<Self>,
    ) -> bool {
        self.sample_rate = config.sample_rate;
        self.machine = Machine::new(config.sample_rate);
        self.mono = vec![0.0; MAX_CHUNK];
        self.load_bank();
        self.load_settings();
        self.settings_serial = 0;
        context.set_latency_samples(self.machine.latency_samples());
        true
    }

    fn reset(&mut self) {
        self.machine.all_notes_off();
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

nice_export_clap!(Digicore);
nice_export_vst3!(Digicore);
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

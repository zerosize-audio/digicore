//! digicore plugin: CLAP, VST3, an Audio Unit (v2) on macOS, and a standalone.

use std::num::NonZeroU32;
use std::sync::Arc;

use digicore_machine::Machine;
use nih_plug::prelude::*;

pub mod cc;
pub mod params;
pub mod shared;
pub mod ui;

use params::DigicoreParams;
use shared::{AudioEnds, Shared};

/// Logical editor size, in points.
pub const EDITOR_SIZE: (u32, u32) = (1200, 800);

/// Credit line for the upstream firmware (MIT), shown in the editor and the About page.
pub const CREDIT: &str =
    "DSP and behaviour based on Pikocore firmware by Zack Scholl / Infinite Digits (MIT)";

/// Largest block the plugin pre-allocates for; longer host blocks are processed in chunks.
const MAX_CHUNK: usize = 4096;

pub struct Digicore {
    params: Arc<DigicoreParams>,
    shared: Arc<Shared>,
    audio: AudioEnds,
    machine: Machine,
    mono: Vec<f32>,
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
        }
    }
}

impl Plugin for Digicore {
    const NAME: &'static str = "digicore";
    const VENDOR: &'static str = "zerosize audio";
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
        _context: &mut impl InitContext<Self>,
    ) -> bool {
        self.machine = Machine::new(config.sample_rate);
        self.mono = vec![0.0; MAX_CHUNK];
        true
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        while context.next_event().is_some() {}
        while self.audio.commands.pop().is_ok() {}

        let len = buffer.samples();
        let channels = buffer.as_slice();
        let mut start = 0;
        while start < len {
            let n = (len - start).min(MAX_CHUNK);
            let mono = &mut self.mono[..n];
            self.machine.process(mono);
            for (i, s) in mono.iter().enumerate() {
                let gain = self.params.output.smoothed.next();
                for ch in channels.iter_mut() {
                    ch[start + i] = s * gain;
                }
            }
            start += n;
        }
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

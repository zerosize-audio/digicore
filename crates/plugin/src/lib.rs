//! Digicore plugin: CLAP, VST3, an Audio Unit (v2) on macOS, and a standalone.
//!
//! The formats, bundles, IDs and editor window are in place; the sound engine (`digicore-machine`)
//! still renders silence.

use std::num::NonZeroU32;
use std::sync::Arc;

use digicore_machine::Machine;
use nih_plug::prelude::*;
use nih_plug_egui::egui::{self, Align2};
use nih_plug_egui::{EguiState, create_egui_editor};

pub mod ui;
use ui::theme::{self, ACCENT, INK, INK_SEC, VOID};

/// Logical editor size, in points.
pub const EDITOR_SIZE: (u32, u32) = (1200, 800);

/// Largest block the plugin pre-allocates for; longer host blocks are processed in chunks.
const MAX_CHUNK: usize = 4096;

/// Credit line for the upstream firmware (MIT), shown in the editor and the About page.
pub const CREDIT: &str =
    "DSP and behaviour based on Pikocore firmware by Zack Scholl / Infinite Digits (MIT)";

#[derive(Params)]
pub struct DigicoreParams {
    #[persist = "editor-state"]
    editor_state: Arc<EguiState>,

    /// Output gain after the DAC stage, −60 to +12 dB.
    #[id = "output"]
    pub output: FloatParam,
}

impl Default for DigicoreParams {
    fn default() -> Self {
        Self {
            editor_state: EguiState::from_size(EDITOR_SIZE.0, EDITOR_SIZE.1),
            output: FloatParam::new(
                "Output",
                util::db_to_gain(0.0),
                FloatRange::Skewed {
                    min: util::db_to_gain(-60.0),
                    max: util::db_to_gain(12.0),
                    factor: FloatRange::gain_skew_factor(-60.0, 12.0),
                },
            )
            .with_smoother(SmoothingStyle::Logarithmic(20.0))
            .with_unit(" dB")
            .with_value_to_string(formatters::v2s_f32_gain_to_db(1))
            .with_string_to_value(formatters::s2v_f32_gain_to_db()),
        }
    }
}

pub struct Digicore {
    params: Arc<DigicoreParams>,
    machine: Machine,
    mono: Vec<f32>,
}

impl Default for Digicore {
    fn default() -> Self {
        Self {
            params: Arc::new(DigicoreParams::default()),
            machine: Machine::default(),
            mono: Vec::new(),
        }
    }
}

impl Plugin for Digicore {
    const NAME: &'static str = "Digicore";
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

    const MIDI_INPUT: MidiConfig = MidiConfig::Basic;
    const MIDI_OUTPUT: MidiConfig = MidiConfig::Basic;
    const SAMPLE_ACCURATE_AUTOMATION: bool = true;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        create_egui_editor(
            self.params.editor_state.clone(),
            (),
            |ctx, ()| theme::install_fonts(ctx),
            |ctx, _setter, ()| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(VOID))
                    .show(ctx, |ui| {
                        let r = ui.max_rect();
                        let p = ui.painter();
                        p.text(
                            r.center() - egui::vec2(0.0, 40.0),
                            Align2::CENTER_CENTER,
                            "DIGICORE",
                            theme::font_mono(72.0),
                            INK,
                        );
                        p.circle_filled(r.center() + egui::vec2(0.0, 20.0), 5.0, ACCENT);
                        p.text(
                            r.center() + egui::vec2(0.0, 60.0),
                            Align2::CENTER_CENTER,
                            "ENGINE NOT YET CONNECTED",
                            theme::font_mono(14.0),
                            INK_SEC,
                        );
                        p.text(
                            r.center_bottom() - egui::vec2(0.0, 24.0),
                            Align2::CENTER_CENTER,
                            CREDIT,
                            theme::font_ui(12.0),
                            INK_SEC,
                        );
                    });
            },
        )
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
        // Pads and MIDI arrive in M3; drain the queue so hosts see the events consumed.
        while context.next_event().is_some() {}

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

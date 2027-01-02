//! Host parameters and the state saved with the project.

use std::sync::{Arc, Mutex, RwLock};

use nice_plug::prelude::*;
use serde::{Deserialize, Serialize};

use crate::EDITOR_SIZE;
use crate::ui::window::EditorSize;

/// Size of the firmware's settings page.
pub const SETTINGS_PAGE: usize = 256;

/// Clock source for the firmware's eighth-note transport.
#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncMode {
    #[id = "host"]
    #[name = "Host"]
    Host,
    #[id = "internal"]
    #[name = "Internal"]
    Internal,
}

/// How often the loop re-anchors to the song position.
#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resync {
    #[id = "start"]
    #[name = "Start only"]
    StartOnly,
    #[id = "1bar"]
    #[name = "Every bar"]
    OneBar,
    #[id = "2bars"]
    #[name = "Every 2 bars"]
    TwoBars,
    #[id = "4bars"]
    #[name = "Every 4 bars"]
    FourBars,
}

impl Resync {
    /// Bars between anchors, `None` for start only.
    #[must_use]
    pub fn bars(self) -> Option<u32> {
        match self {
            Self::StartOnly => None,
            Self::OneBar => Some(1),
            Self::TwoBars => Some(2),
            Self::FourBars => Some(4),
        }
    }
}

/// What happens while the host transport is stopped.
#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenStopped {
    #[id = "mute"]
    #[name = "Mute"]
    Mute,
    #[id = "freerun"]
    #[name = "Free-run"]
    FreeRun,
}

/// Randomness source.
#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum RandomMode {
    #[id = "locked"]
    #[name = "Locked to song"]
    Locked,
    #[id = "free"]
    #[name = "Free"]
    Free,
}

/// Output path of the DAC model.
#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum DacParam {
    #[id = "pwm"]
    #[name = "PWM"]
    Pwm,
    #[id = "clean"]
    #[name = "Clean"]
    Clean,
}

/// Number of pads.
pub const PADS: usize = 8;

/// Default MIDI notes for pads 1-8 (the firmware's own note set).
pub const DEFAULT_PAD_NOTES: [u8; PADS] = [36, 38, 40, 41, 43, 45, 47, 48];

/// Parameters that can be driven by MIDI CC, in a fixed order (index into [`CcMap`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CcTarget {
    Selector,
    KnobA,
    KnobB,
    FilterVol,
    Pad(u8),
    Output,
}

impl CcTarget {
    /// Every target, in [`CcMap`] order.
    pub const ALL: [CcTarget; 13] = [
        CcTarget::Selector,
        CcTarget::KnobA,
        CcTarget::KnobB,
        CcTarget::FilterVol,
        CcTarget::Pad(0),
        CcTarget::Pad(1),
        CcTarget::Pad(2),
        CcTarget::Pad(3),
        CcTarget::Pad(4),
        CcTarget::Pad(5),
        CcTarget::Pad(6),
        CcTarget::Pad(7),
        CcTarget::Output,
    ];

    #[must_use]
    pub fn index(self) -> usize {
        match self {
            CcTarget::Selector => 0,
            CcTarget::KnobA => 1,
            CcTarget::KnobB => 2,
            CcTarget::FilterVol => 3,
            CcTarget::Pad(i) => 4 + usize::from(i.min(7)),
            CcTarget::Output => 12,
        }
    }

    #[must_use]
    pub fn label(self) -> String {
        match self {
            CcTarget::Selector => "SELECTOR".into(),
            CcTarget::KnobA => "FUNCTION A".into(),
            CcTarget::KnobB => "FUNCTION B".into(),
            CcTarget::FilterVol => "FILTER / VOL".into(),
            CcTarget::Pad(i) => format!("PAD {}", i + 1),
            CcTarget::Output => "OUTPUT".into(),
        }
    }
}

/// CC number per [`CcTarget`] (index order), `None` = unmapped. Channel: any.
pub type CcMap = [Option<u8>; 13];

/// Default CC assignments: 20-23 for the four knobs, 24-31 for the pads (≥ 64 = pressed), 7 for
/// output. 20-31 are undefined in the MIDI spec, so they rarely collide with a controller's
/// fixed functions.
pub const DEFAULT_CC_MAP: CcMap = [
    Some(20),
    Some(21),
    Some(22),
    Some(23),
    Some(24),
    Some(25),
    Some(26),
    Some(27),
    Some(28),
    Some(29),
    Some(30),
    Some(31),
    Some(7),
];

/// Saved with the project, outside the host parameters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedState {
    /// Migrations key off this.
    pub state_version: u32,
    /// The hardware bank blob, zstd-compressed, base64. Empty = factory bank.
    pub bank_zstd_b64: String,
    /// MIDI note per pad.
    pub pad_notes: [u8; PADS],
    /// MIDI CC map.
    pub cc_map: CcMap,
    /// Trigger-out as a MIDI note, `None` = off.
    pub trigger_note: Option<u8>,
    /// Editor zoom in percent (75-200).
    pub ui_scale: u16,
}

/// Current [`PersistedState::state_version`].
pub const STATE_VERSION: u32 = 1;

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            state_version: STATE_VERSION,
            bank_zstd_b64: String::new(),
            pad_notes: DEFAULT_PAD_NOTES,
            cc_map: DEFAULT_CC_MAP,
            trigger_note: None,
            ui_scale: 100,
        }
    }
}

#[derive(Params)]
pub struct DigicoreParams {
    #[persist = "editor-state"]
    pub editor_state: Arc<EditorSize>,

    #[persist = "digicore-state"]
    pub state: Arc<RwLock<PersistedState>>,

    /// The firmware's 256-byte settings page (saved settings and sequencer memory), as the box
    /// last wrote it; empty = erased. The audio thread copies into it without allocating.
    #[persist = "settings-page"]
    pub settings_page: Arc<Mutex<Vec<u8>>>,

    /// Selector, 1-8 (ADC0).
    #[id = "selector"]
    pub selector: IntParam,
    /// Function A (ADC1); its meaning follows the selector.
    #[id = "knob_a"]
    pub knob_a: FloatParam,
    /// Function B (ADC2).
    #[id = "knob_b"]
    pub knob_b: FloatParam,
    /// The analog Filter/Vol knob.
    #[id = "filter_vol"]
    pub filter_vol: FloatParam,

    #[nested(array, group = "Pads")]
    pub pads: [PadParam; PADS],

    #[id = "sync"]
    pub sync: EnumParam<SyncMode>,
    #[id = "resync"]
    pub resync: EnumParam<Resync>,
    #[id = "stopped"]
    pub stopped: EnumParam<WhenStopped>,
    #[id = "random"]
    pub random: EnumParam<RandomMode>,
    #[id = "seed"]
    pub seed: IntParam,
    #[id = "dac"]
    pub dac: EnumParam<DacParam>,

    /// Output gain after the DAC stage, −60 to +12 dB.
    #[id = "output"]
    pub output: FloatParam,
}

/// A momentary pad.
#[derive(Params)]
pub struct PadParam {
    #[id = "pad"]
    pub pressed: BoolParam,
}

impl Default for DigicoreParams {
    fn default() -> Self {
        let pads = std::array::from_fn(|i| PadParam {
            pressed: BoolParam::new(format!("Pad {}", i + 1), false),
        });
        Self {
            editor_state: EditorSize::new(EDITOR_SIZE),
            state: Arc::new(RwLock::new(PersistedState::default())),
            settings_page: Arc::new(Mutex::new(Vec::with_capacity(SETTINGS_PAGE))),
            selector: IntParam::new("Selector", 1, IntRange::Linear { min: 1, max: 8 }),
            knob_a: FloatParam::new("Function A", 0.0, FloatRange::Linear { min: 0.0, max: 1.0 })
                .with_value_to_string(formatters::v2s_f32_percentage(0))
                .with_string_to_value(formatters::s2v_f32_percentage())
                .with_unit("%"),
            knob_b: FloatParam::new("Function B", 0.0, FloatRange::Linear { min: 0.0, max: 1.0 })
                .with_value_to_string(formatters::v2s_f32_percentage(0))
                .with_string_to_value(formatters::s2v_f32_percentage())
                .with_unit("%"),
            filter_vol: FloatParam::new(
                "Filter / Vol",
                0.7,
                FloatRange::Linear { min: 0.0, max: 1.0 },
            )
            .with_smoother(SmoothingStyle::Linear(20.0))
            .with_value_to_string(formatters::v2s_f32_percentage(0))
            .with_string_to_value(formatters::s2v_f32_percentage())
            .with_unit("%"),
            pads,
            sync: EnumParam::new("Sync", SyncMode::Host),
            resync: EnumParam::new("Resync", Resync::OneBar),
            stopped: EnumParam::new("When stopped", WhenStopped::Mute),
            random: EnumParam::new("Random", RandomMode::Locked),
            seed: IntParam::new("Seed", 0, IntRange::Linear { min: 0, max: 9999 }),
            dac: EnumParam::new("DAC", DacParam::Pwm),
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

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;

    /// A project saved with digicore 0.1.8, its window dragged to 113% (the settings page is
    /// shortened).
    const STATE_0_1_8: &str = r#"{"version":"0.1.8","params":{"dac":{"string":"clean"},"filter_vol":{"f32":0.25},"knob_a":{"f32":0.5},"knob_b":{"f32":0.75},"output":{"f32":0.5},"pad_1":{"bool":false},"pad_2":{"bool":true},"pad_3":{"bool":false},"pad_4":{"bool":false},"pad_5":{"bool":false},"pad_6":{"bool":false},"pad_7":{"bool":false},"pad_8":{"bool":false},"random":{"string":"free"},"resync":{"string":"4bars"},"seed":{"i32":42},"selector":{"i32":3},"stopped":{"string":"freerun"},"sync":{"string":"internal"}},"fields":{"digicore-state":"{\"state_version\":1,\"bank_zstd_b64\":\"KLUv\",\"pad_notes\":[60,61,62,63,64,65,66,67],\"cc_map\":[1,null,22,23,24,25,26,27,28,29,30,31,7],\"trigger_note\":127,\"ui_scale\":113}","editor-state":"{\"size\":[1446,1085]}","settings-page":"[1,2,255]"}}"#;

    #[test]
    fn a_project_saved_with_0_1_8_loads() {
        let saved: PluginState = serde_json::from_str(STATE_0_1_8).unwrap();
        let params = DigicoreParams::default();

        let ids: BTreeSet<String> = params.param_map().into_iter().map(|(id, ..)| id).collect();
        assert_eq!(ids, saved.params.keys().cloned().collect());

        params.deserialize_fields(&saved.fields);
        assert_eq!(params.editor_state.size(), (1446, 1085));
        assert_eq!(*params.settings_page.lock().unwrap(), [1, 2, 255]);
        {
            let state = params.state.read().unwrap();
            assert_eq!(state.bank_zstd_b64, "KLUv");
            assert_eq!(state.pad_notes, [60, 61, 62, 63, 64, 65, 66, 67]);
            assert_eq!(state.cc_map[..3], [Some(1), None, Some(22)]);
            assert_eq!(state.trigger_note, Some(127));
            assert_eq!(state.ui_scale, 113);
        }
        // Saved again it reads the same, so 0.1.8 opens it too.
        let again: BTreeMap<String, String> = params.serialize_fields();
        assert_eq!(again, saved.fields);
    }
}

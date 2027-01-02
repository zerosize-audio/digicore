//! What digicore sends to other synths, and what it takes from them.

use digicore_machine::{
    CHANCE_STEPS, FILTER_STEPS, FOLD_STEPS, Offsets, STRETCH_STEPS_Q8, VOLUME_STEPS,
};
use nih_plug::prelude::Params;
use zerosize_xmod::{DestInfo, Fold, PortId, Rate, Scope, Share, SourceInfo, Unit, ports};

use crate::params::DigicoreParams;

ports! {
    /// What digicore sends.
    pub enum Source {
        Slices,
        Trigger,
        Gate,
        Slice,
        Position,
        LoopPosition,
        Retrig,
    }
}

ports! {
    /// What it accepts, and what it does not.
    pub enum Dest {
        Slice,
        Scratch,
        Speed,
        Sample,
        Stretch,
        Filter,
        FilterVol,
        Fold,
        Volume,
        Output,
        GateLength,
        JumpChance,
        RetrigChance,
        GateChance,
        ReverseChance,
        TunnelChance,
        Selector,
        KnobA,
        KnobB,
        Pad1,
        Pad2,
        Pad3,
        Pad4,
        Pad5,
        Pad6,
        Pad7,
        Pad8,
        Sync,
        Resync,
        Stopped,
        Random,
        Seed,
        Dac,
        Tempo,
        Break,
        Sequencer,
        LockClock,
        Macro1,
        Macro2,
        Macro3,
        Macro4,
    }
}

pub fn source(source: Source) -> Share<SourceInfo> {
    let info = |id, group, name| SourceInfo {
        id: PortId(id),
        group,
        name,
        rate: Rate::Control,
        scope: Scope::Global,
        fold: Fold::Sum,
        glide_ms: 0.0,
        bipolar: false,
    };
    Share::Shared(match source {
        Source::Slices => SourceInfo {
            rate: Rate::Notes,
            ..info("slices", "BEAT", "SLICE NOTES")
        },
        Source::Trigger => info("trigger", "BEAT", "TRIGGER"),
        Source::Gate => info("gate_now", "BEAT", "GATE"),
        Source::Retrig => info("retrig_now", "BEAT", "RETRIG"),
        Source::Slice => info("slice_now", "LOOP", "SLICE"),
        Source::Position => info("position", "LOOP", "POSITION IN SLICE"),
        Source::LoopPosition => info("loop_position", "LOOP", "POSITION IN LOOP"),
    })
}

/// In semitones. The firmware cannot read more than one frame per tick, which is a little over two
/// octaves up.
const SPEED: f32 = 48.0;

pub fn dest(dest: Dest) -> Share<DestInfo> {
    let info = |id, group, name| {
        Share::Shared(DestInfo {
            id: PortId(id),
            group,
            name,
            rate: Rate::Audio,
            scope: Scope::Global,
            unit: Unit::Normalized,
            max_depth: 1.0,
        })
    };
    let deep = |id, group, name, unit, max_depth| {
        Share::Shared(DestInfo {
            id: PortId(id),
            group,
            name,
            rate: Rate::Audio,
            scope: Scope::Global,
            unit,
            max_depth,
        })
    };
    let not = |id, why| Share::NotShared {
        id: PortId(id),
        why,
    };
    let knob =
        "one knob with eight meanings, and what it sets is saved; each of them is a port instead";
    let pad = "a pad is held or not, and notes that come through XMOD hold it";
    let choice = "a choice, with nothing in between";
    let own = "a source of every synth";
    match dest {
        Dest::Slice => deep("slice", "LOOP", "SLICE", Unit::Cycles, 1.0),
        Dest::Scratch => deep("scratch", "LOOP", "SCRATCH", Unit::Cycles, 1.0),
        Dest::Speed => deep("speed", "LOOP", "SPEED", Unit::Semitones, SPEED),
        Dest::Sample => info("sample", "LOOP", "SAMPLE"),
        Dest::Stretch => info("stretch", "LOOP", "STRETCH"),
        Dest::Filter => info("filter", "TONE", "FILTER"),
        Dest::FilterVol => info("filter_vol", "TONE", "FILTER/VOL"),
        Dest::Fold => info("fold", "TONE", "FOLD"),
        Dest::Volume => info("volume", "TONE", "VOLUME"),
        Dest::Output => deep("output", "TONE", "OUTPUT", Unit::Gain, 2.0),
        Dest::GateLength => info("gate_length", "CHANCE", "GATE LENGTH"),
        Dest::JumpChance => info("jump", "CHANCE", "JUMP"),
        Dest::RetrigChance => info("retrig", "CHANCE", "RETRIG"),
        Dest::GateChance => info("gate_chance", "CHANCE", "GATE"),
        Dest::ReverseChance => info("reverse", "CHANCE", "REVERSE"),
        Dest::TunnelChance => info("tunnel", "CHANCE", "TUNNEL"),
        Dest::Selector => not("selector", "chooses what the two knobs mean"),
        Dest::KnobA => not("knob_a", knob),
        Dest::KnobB => not("knob_b", knob),
        Dest::Pad1 => not("pad_1", pad),
        Dest::Pad2 => not("pad_2", pad),
        Dest::Pad3 => not("pad_3", pad),
        Dest::Pad4 => not("pad_4", pad),
        Dest::Pad5 => not("pad_5", pad),
        Dest::Pad6 => not("pad_6", pad),
        Dest::Pad7 => not("pad_7", pad),
        Dest::Pad8 => not("pad_8", pad),
        Dest::Sync => not("sync", choice),
        Dest::Resync => not("resync", choice),
        Dest::Stopped => not("stopped", choice),
        Dest::Random => not("random", choice),
        Dest::Seed => not(
            "seed",
            "a number that picks a pattern, and close ones have nothing in common",
        ),
        Dest::Dac => not("dac", choice),
        Dest::Tempo => not("tempo", "follows the song; to play faster, move the speed"),
        Dest::Break => not(
            "break",
            "sets the fold and the five chances, which are ports",
        ),
        Dest::Sequencer => not("sequencer", "records and plays, with nothing in between"),
        Dest::LockClock => not("lock_clock", "on or off"),
        Dest::Macro1 => not("macro1", own),
        Dest::Macro2 => not("macro2", own),
        Dest::Macro3 => not("macro3", own),
        Dest::Macro4 => not("macro4", own),
    }
}

/// What the firmware keeps for itself, behind the two knobs and the pads.
const FIRMWARE: [&str; 15] = [
    "sample",
    "break",
    "filter",
    "stretch",
    "gate_length",
    "gate_chance",
    "jump",
    "retrig",
    "tunnel",
    "reverse",
    "sequencer",
    "volume",
    "fold",
    "tempo",
    "lock_clock",
];

/// Every parameter that the host sees, and every setting of the firmware.
pub fn inventory() -> Vec<String> {
    let params = DigicoreParams::default();
    let host = params.param_map().into_iter().map(|(id, _, _)| id);
    host.chain(FIRMWARE.map(str::to_owned)).collect()
}

/// Adds `v`, in the unit of `dest`, to what the firmware gets.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub fn plug(offsets: &mut Offsets, dest: Dest, v: f32) {
    let steps = |whole: i32| (v * whole as f32).round() as i32;
    match dest {
        Dest::Slice => offsets.slice_q16 = steps(1 << 16),
        Dest::Sample => offsets.sample_q16 = steps(1 << 16),
        Dest::Scratch => offsets.scratch_q16 = steps(1 << 16),
        Dest::Speed => offsets.speed_q16 = (((v / 12.0).exp2() - 1.0) * 65_536.0).round() as i32,
        Dest::Stretch => offsets.stretch_q8 = steps(STRETCH_STEPS_Q8),
        Dest::Filter => offsets.filter = steps(FILTER_STEPS),
        Dest::Fold => offsets.fold = steps(FOLD_STEPS),
        Dest::Volume => offsets.volume = steps(VOLUME_STEPS),
        Dest::GateLength => offsets.gate_q8 = steps(256),
        Dest::JumpChance => offsets.jump = steps(CHANCE_STEPS),
        Dest::RetrigChance => offsets.retrig = steps(CHANCE_STEPS),
        Dest::GateChance => offsets.gate_chance = steps(CHANCE_STEPS),
        Dest::ReverseChance => offsets.reverse = steps(CHANCE_STEPS),
        Dest::TunnelChance => offsets.tunnel = steps(CHANCE_STEPS),
        // Moved outside the firmware, or not at all.
        _ => {}
    }
}

/// The destinations that [`plug`] knows.
pub const IN_FIRMWARE: [Dest; 14] = [
    Dest::Slice,
    Dest::Scratch,
    Dest::Speed,
    Dest::Sample,
    Dest::Stretch,
    Dest::Filter,
    Dest::Fold,
    Dest::Volume,
    Dest::GateLength,
    Dest::JumpChance,
    Dest::RetrigChance,
    Dest::GateChance,
    Dest::ReverseChance,
    Dest::TunnelChance,
];

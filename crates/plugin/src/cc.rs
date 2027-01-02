//! MIDI CC control of the panel, on the audio thread.
//!
//! A mapped CC overrides its host parameter until the parameter itself moves again (automation,
//! the editor or a host control surface), so whichever touched the control last wins. The audio
//! thread publishes the knob and selector overrides ([`Shared::cc_overrides`]); while the editor is
//! open it writes them to the host parameters, so the panel follows the controller and the host
//! can record it. Pad overrides stay on the audio thread, like notes.

use std::sync::atomic::Ordering;

use crate::params::{CcMap, CcTarget, PADS};
use crate::shared::Shared;

/// Number of CC targets.
pub const TARGETS: usize = CcTarget::ALL.len();

/// Value meaning "learn is off" in [`Shared::learn_target`].
pub const LEARN_OFF: u8 = 255;

/// Per-target override state.
#[derive(Debug, Clone, Copy, Default)]
struct Slot {
    /// The CC's value, 0..=1, while it overrides the parameter.
    value: Option<f32>,
    /// The parameter's plain value when the override was set; a different value clears it.
    param_at_set: f32,
}

#[derive(Debug, Clone)]
pub struct CcControl {
    map: CcMap,
    slots: [Slot; TARGETS],
}

impl Default for CcControl {
    fn default() -> Self {
        Self {
            map: crate::params::DEFAULT_CC_MAP,
            slots: [Slot::default(); TARGETS],
        }
    }
}

impl CcControl {
    /// Takes the CC map for this block. Call with the saved map when it can be read without
    /// blocking; otherwise the previous map stays.
    pub fn set_map(&mut self, map: CcMap) {
        if map != self.map {
            // A remapped target no longer follows its old CC.
            for (slot, (old, new)) in self.slots.iter_mut().zip(self.map.iter().zip(map.iter())) {
                if old != new {
                    slot.value = None;
                }
            }
            self.map = map;
        }
    }

    /// Handles a CC message. `value` is 0..=1 as nice-plug delivers it, `params` the current plain
    /// values of each target's parameter (pads: 0 or 1). Returns `true` if the CC was consumed.
    pub fn on_cc(&mut self, shared: &Shared, cc: u8, value: f32, params: &[f32; TARGETS]) -> bool {
        let learn = shared.learn_target.load(Ordering::Relaxed);
        if usize::from(learn) < TARGETS {
            shared.learned.store(
                0x1_0000 | (u32::from(learn) << 8) | u32::from(cc & 0x7f),
                Ordering::Relaxed,
            );
            shared.learn_target.store(LEARN_OFF, Ordering::Relaxed);
            return true;
        }
        let mut hit = false;
        for (i, mapped) in self.map.iter().enumerate() {
            if *mapped == Some(cc) {
                self.slots[i] = Slot {
                    value: Some(value.clamp(0.0, 1.0)),
                    param_at_set: params[i],
                };
                hit = true;
            }
        }
        hit
    }

    /// The value to use for a target: the CC override while the parameter has not moved since,
    /// else the parameter. Values are normalised 0..=1 for knobs, 0/1 for pads.
    pub fn resolve(&mut self, target: CcTarget, param: f32) -> f32 {
        let slot = &mut self.slots[target.index()];
        match slot.value {
            Some(v) if (param - slot.param_at_set).abs() < 1e-6 => match target {
                CcTarget::Pad(_) => {
                    if v >= 0.5 {
                        1.0
                    } else {
                        0.0
                    }
                }
                _ => v,
            },
            _ => {
                slot.value = None;
                param
            }
        }
    }

    /// The CC value overriding a target, if any. Call after [`Self::resolve`] for this block.
    #[must_use]
    pub fn active(&self, target: CcTarget) -> Option<f32> {
        self.slots[target.index()].value
    }

    /// Pads held through CC, bit per pad, given the pad parameters' values.
    pub fn pads(&mut self, pad_params: [bool; PADS]) -> u8 {
        let mut bits = 0u8;
        for (i, pressed) in pad_params.into_iter().enumerate() {
            let target = CcTarget::ALL[4 + i];
            if self.resolve(target, f32::from(u8::from(pressed))) >= 0.5 {
                bits |= 1 << i;
            }
        }
        bits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> [f32; TARGETS] {
        [0.0; TARGETS]
    }

    #[test]
    fn cc_overrides_until_param_moves() {
        let (shared, _ends) = Shared::new();
        let mut cc = CcControl::default();
        let p = params();
        assert!(cc.on_cc(&shared, 21, 0.75, &p));
        assert!((cc.resolve(CcTarget::KnobA, 0.0) - 0.75).abs() < 1e-6);
        // Automation moves the parameter: it wins from now on.
        assert!((cc.resolve(CcTarget::KnobA, 0.3) - 0.3).abs() < 1e-6);
        assert!((cc.resolve(CcTarget::KnobA, 0.0) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn unmapped_cc_is_ignored() {
        let (shared, _ends) = Shared::new();
        let mut cc = CcControl::default();
        assert!(!cc.on_cc(&shared, 100, 1.0, &params()));
    }

    #[test]
    fn learn_captures_next_cc() {
        let (shared, _ends) = Shared::new();
        let mut cc = CcControl::default();
        shared.learn_target.store(3, Ordering::Relaxed);
        assert!(cc.on_cc(&shared, 74, 0.5, &params()));
        assert_eq!(
            shared.learned.load(Ordering::Relaxed),
            0x1_0000 | (3 << 8) | 0x4a
        );
        assert_eq!(shared.learn_target.load(Ordering::Relaxed), LEARN_OFF);
    }

    #[test]
    fn pads_follow_cc_threshold() {
        let (shared, _ends) = Shared::new();
        let mut cc = CcControl::default();
        cc.on_cc(&shared, 24, 1.0, &params());
        cc.on_cc(&shared, 31, 0.2, &params());
        assert_eq!(cc.pads([false; PADS]), 0b0000_0001);
    }

    #[test]
    fn remap_drops_override() {
        let (shared, _ends) = Shared::new();
        let mut cc = CcControl::default();
        cc.on_cc(&shared, 21, 0.9, &params());
        let mut map = crate::params::DEFAULT_CC_MAP;
        map[1] = Some(50);
        cc.set_map(map);
        assert!((cc.resolve(CcTarget::KnobA, 0.0)).abs() < 1e-6);
    }

    #[test]
    fn active_reports_live_override_only() {
        let (shared, _ends) = Shared::new();
        let mut cc = CcControl::default();
        assert_eq!(cc.active(CcTarget::KnobB), None);
        cc.on_cc(&shared, 22, 0.4, &params());
        cc.resolve(CcTarget::KnobB, 0.0);
        assert_eq!(cc.active(CcTarget::KnobB), Some(0.4));
        // The parameter moves (the editor wrote the CC back, or automation): override gone.
        cc.resolve(CcTarget::KnobB, 0.4);
        assert_eq!(cc.active(CcTarget::KnobB), None);
    }
}

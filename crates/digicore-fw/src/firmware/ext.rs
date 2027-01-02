//! Not in upstream: inspection for the editor and tests, the plugin's direct commands, and the
//! hooks host sync uses. Nothing here runs unless the owner calls it, so the ported firmware
//! behaves exactly as upstream when these are left alone.

use super::{Firmware, NUM_BUTTONS, SAVE_SAMPLE, SETTINGS_PAGE};
use crate::bank::AudioBank;
use crate::clock_sync::{ClockDiagnostics, ClockEvent};
use crate::controls::Sequencer;
use crate::filter::Lpf;
use crate::rand::NewlibRand;

/// The firmware state the editor shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FirmwareView {
    /// Selector position the firmware has taken, 0..=7 (8 at the very end of the travel).
    pub selector: u8,
    /// `Value()` of knob A and knob B, 0..=4095.
    pub knob_a: u16,
    pub knob_b: u16,
    /// Sample playing now (including a tunnel jump) and the one the knob selected.
    pub sample: u16,
    pub sample_selected: u16,
    pub sample_count: u16,
    pub sample_source_bpm: u16,
    /// Eighth-note slices of the current sample.
    pub slices: u16,
    pub select_beat: u16,
    pub filter_fc: u8,
    pub noise_gate_thresh: u16,
    pub probability_jump: u8,
    pub probability_retrig: u8,
    pub probability_gate: u8,
    pub probability_direction: u8,
    pub probability_tunnel: u8,
    pub distortion: u8,
    pub volume_reduce: u8,
    pub stretch_q8: u32,
    /// Last BREAK knob value.
    pub break_knob: u16,
    pub seq_recording: bool,
    pub seq_playing: bool,
    pub seq_len: u8,
    pub seq_last: u8,
    /// Tempo playback follows, BPM × 100.
    pub bpm_x100: u32,
    /// The knob tempo (selector 8, knob B), BPM.
    pub internal_bpm: u16,
    pub muted: bool,
    pub lock_clock: bool,
    pub retrig: bool,
    /// Pads the firmware sees as held, bit per pad.
    pub pads: u8,
    pub beat_num_total: u32,
    /// Control-loop iterations since boot.
    pub clock_ms: u32,
}

impl Firmware {
    /// The last level the audio engine produced (128 = silence).
    #[must_use]
    pub fn audio_now(&self) -> u8 {
        self.audio_now
    }

    /// Whether [`Firmware::boot`] has run.
    #[must_use]
    pub fn booted(&self) -> bool {
        self.booted
    }

    /// The state the editor shows.
    #[must_use]
    pub fn view(&self) -> FirmwareView {
        let mut pads = 0u8;
        for (i, b) in self.input_button.iter().enumerate() {
            if b.on() {
                pads |= 1 << i;
            }
        }
        FirmwareView {
            selector: self.lp.selector_knob,
            knob_a: self.input_knob[1].value(),
            knob_b: self.input_knob[2].value(),
            sample: self.sample,
            sample_selected: self.sample_change,
            sample_count: self.bank.sample_count() as u16,
            sample_source_bpm: self.sample_source_bpm,
            slices: self.sample_beats,
            select_beat: self.select_beat,
            filter_fc: self.filter_fc,
            noise_gate_thresh: self.noise_gate_thresh,
            probability_jump: self.probability_jump,
            probability_retrig: self.probability_retrig,
            probability_gate: self.probability_gate,
            probability_direction: self.probability_direction,
            probability_tunnel: self.probability_tunnel,
            distortion: self.distortion,
            volume_reduce: self.volume_reduce,
            stretch_q8: self.stretch_q8,
            break_knob: self.break_knob,
            seq_recording: self.sequencer.is_recording(),
            seq_playing: self.sequencer.is_playing(),
            seq_len: self.sequencer.len(),
            seq_last: self.sequencer.last(),
            bpm_x100: self.playback_target_bpm_x100,
            internal_bpm: self.internal_bpm_set,
            muted: self.do_mute,
            lock_clock: self.do_lock_clock,
            retrig: self.fx_retrig,
            pads,
            beat_num_total: self.beat_num_total,
            clock_ms: self.lp.clock_ms,
        }
    }

    #[must_use]
    pub fn sequencer(&self) -> &Sequencer {
        &self.sequencer
    }

    #[must_use]
    pub fn bank(&self) -> &AudioBank {
        &self.bank
    }

    #[must_use]
    pub fn clock_diagnostics(&self) -> ClockDiagnostics {
        self.clock_sync.diagnostics()
    }

    /// The MIDI note each pad sends (selector + pad hold changes them).
    #[must_use]
    pub fn midi_notes(&self) -> [u8; 8] {
        self.midi_notes_set
    }

    #[must_use]
    pub fn rng(&self) -> &NewlibRand {
        &self.rng
    }

    /// newlib's `rand()` state, to reseed it.
    pub fn rng_mut(&mut self) -> &mut NewlibRand {
        &mut self.rng
    }

    /// The 256-byte settings page in flash.
    #[must_use]
    pub fn settings_page(&self) -> [u8; SETTINGS_PAGE] {
        let mut page = [0u8; SETTINGS_PAGE];
        page.copy_from_slice(&self.settings_sector[..SETTINGS_PAGE]);
        page
    }

    /// Incremented on every write of the settings page.
    #[must_use]
    pub fn settings_serial(&self) -> u32 {
        self.settings_serial
    }

    /// Programs the settings page as a save would (the rest of the sector reads erased). The
    /// running firmware does not see it until it loads (at boot, by the load knob, or
    /// [`Firmware::request_load`]).
    pub fn write_settings_page(&mut self, page: &[u8; SETTINGS_PAGE]) {
        self.settings_sector.fill(0xff);
        self.settings_sector[..SETTINGS_PAGE].copy_from_slice(page);
        self.settings_serial = self.settings_serial.wrapping_add(1);
    }

    /// Loads the settings page on the next control-loop iteration, as selector 7 / knob B does.
    pub fn request_load(&mut self) {
        self.lp.do_load = true;
    }

    /// Queues a clock-in event as the capture interrupts would. Returns false when the queue
    /// is full.
    pub fn clock_event(&mut self, event: ClockEvent) -> bool {
        self.clock_event_queue.push(event)
    }

    /// Replaces the bank blob and re-reads its header exactly as upstream
    /// `piko_audio_bank_rescan()` does after a bank upload, without touching playback state
    /// (which then still holds the previous sample's timing). Returns the old blob.
    pub fn rescan_bank(&mut self, blob: Box<[u8]>) -> Box<[u8]> {
        let old = self.bank.replace_blob(blob);
        self.bank.rescan();
        old
    }

    /// Replaces the bank blob and returns the old one. Before boot this is what the firmware
    /// finds in flash. After boot the firmware re-reads the header (as after a bank upload) and
    /// keeps playing at the same slice of the newly selected sample.
    pub fn install_bank(&mut self, blob: Box<[u8]>) -> Box<[u8]> {
        let old = self.bank.replace_blob(blob);
        if !self.booted {
            return old;
        }
        self.bank.rescan();
        let count = self.bank.sample_count();
        if count > 0 {
            self.sample_change = (u32::from(self.sample_change) % count) as u16;
            self.sample_set = self.sample_change;
            self.sample_add = 0;
            self.sample = self.sample_set;
            self.sample_moved = 0;
            self.refresh_sample_timing(self.sample);
            self.select_beat %= self.sample_beats;
            let pos = u32::from(self.select_beat).wrapping_mul(self.sample_frames_per_slice);
            self.phase_sample = [pos, pos];
            self.phase_xfade = 0;
            self.timestretch_phase_q32 = u64::from(pos) << 32;
            self.invalidate_timestretch_grains();
        }
        old
    }

    /// Jumps to bank sample `index`, as selector 1 / knob A does (also saved with settings).
    pub fn select_sample(&mut self, index: u16) {
        let count = self.bank.sample_count();
        if count == 0 {
            return;
        }
        self.sample_change = (u32::from(index) % count) as u16;
        self.lp.debounce_sample = 500;
        self.lp.save_data[SAVE_SAMPLE] = self.sample_change as u8;
    }

    /// Sets BREAK as selector 1 / knob B does, knob value 0..=4095.
    pub fn set_break(&mut self, knob: u16) {
        let knob = knob.min(4095);
        self.break_knob = knob;
        self.param_set_break(knob);
    }

    /// Clears the sequencer memory, as selector 6 / knob A turned fully down does.
    pub fn clear_sequencer(&mut self) {
        self.sequencer.set_recording(false);
        self.sequencer.reset();
    }

    /// `do_stop_everything()`: mute.
    pub fn stop_everything(&mut self) {
        self.do_stop_everything();
    }

    /// `do_start_everything()`: unmute and restart from the first slice.
    pub fn start_everything(&mut self) {
        self.do_start_everything();
    }

    /// Whether a pad hold or a retrigger is steering the slice choice.
    #[must_use]
    pub fn performing(&self) -> bool {
        self.button_on < NUM_BUTTONS || self.fx_retrig || self.btn_retrig
    }

    /// Hands the eighth-note transport to the host (see [`Firmware::host_beat`]) or back to the
    /// firmware's own clock.
    pub fn set_host_clock(&mut self, active: bool) {
        self.clock_sync.set_host_active(active);
    }

    #[must_use]
    pub fn host_clock(&self) -> bool {
        self.clock_sync.host_active()
    }

    /// Host tempo, BPM × 100 (clamped to 30-360 BPM). Playback follows it on the next tick.
    pub fn set_host_bpm_x100(&mut self, bpm_x100: u32) {
        self.clock_sync.set_host_bpm_x100(bpm_x100);
    }

    /// One host eighth note, delivered by the next [`Firmware::isr`].
    pub fn host_beat(&mut self) {
        self.clock_sync.host_beat();
    }

    /// Re-anchors playback to song position eighth `e`.
    ///
    /// With `beat_now`, eighth `e` starts at this tick and a host beat is about to be delivered:
    /// the firmware is put just before that onset, so the onset itself picks slice
    /// `e % slices`. Otherwise the position is `frac` (0..1) of the way into eighth `e` and the
    /// heads jump there (with the usual head crossfade unless `hard`).
    ///
    /// `hard` (transport start, relocation) also clears transient performance state so that a
    /// render from the same song position starts from the same state: retrigger, pad holds,
    /// noise gate, head directions, tunnel offset, the filter's history and the phase
    /// accumulators.
    pub fn host_resync(&mut self, e: u32, frac: f64, beat_now: bool, hard: bool) {
        if hard {
            self.reset_retrig_fx();
            self.do_mute = false;
            self.btn_reset = false;
            self.soft_sync = false;
            self.resume_transport_phase = false;
            self.beat_onset = false;
            self.button_on = NUM_BUTTONS;
            self.button_on2 = NUM_BUTTONS;
            self.select_beat_freeze = 0;
            self.direction = [self.base_direction; 2];
            self.noise_gate_val = 0;
            self.noise_gate_fade = 0;
            self.noise_gate_thresh_use = self.noise_gate_thresh;
            self.lpf = Lpf::default();
            self.playback_phase_q32 = 0;
            self.phase_retrig = 0;
            self.phase_head = false;
            self.audio_now = 128;
            self.timestretch_audio_now = 128;
            let count = self.bank.sample_count();
            if count > 0 {
                self.sample_change = (u32::from(self.sample_change) % count) as u16;
                self.sample_set = self.sample_change;
                self.sample_add = 0;
                self.sample = self.sample_set;
                self.sample_moved = 0;
                self.refresh_sample_timing(self.sample);
            }
        }
        if self.bank.sample_count() == 0 {
            self.beat_num_total = if beat_now { e.wrapping_sub(1) } else { e };
            return;
        }
        let beats = u32::from(self.sample_beats.max(1));
        let fps = self.sample_frames_per_slice;
        let slice = e % beats;
        let frame;
        if beat_now {
            self.beat_num_total = e.wrapping_sub(1);
            self.select_beat = ((slice + beats - 1) % beats) as u16;
            frame = slice.wrapping_mul(fps);
            if hard {
                // Both heads on the slice the onset will pick: its crossfade is then silent.
                self.phase_sample = [frame, frame];
                self.phase_xfade = 0;
            }
        } else {
            self.beat_num_total = e;
            self.select_beat = slice as u16;
            self.beat_onset = false;
            frame = slice
                .wrapping_mul(fps)
                .wrapping_add((frac.clamp(0.0, 1.0) * f64::from(fps)) as u32);
            if hard {
                self.phase_sample = [frame, frame];
                self.phase_xfade = 0;
            } else {
                self.phase_head = !self.phase_head;
                self.phase_xfade = 1 << super::HEAD_SHIFT;
                self.phase_sample[usize::from(self.phase_head)] = frame;
            }
        }
        let len = self.bank.raw_len(u32::from(self.sample)).max(1);
        self.timestretch_phase_q32 = u64::from(frame % len) << 32;
        self.invalidate_timestretch_grains();
    }

    /// Bar-line anchor: called just before the ISR that delivers the host beat for eighth `e`.
    /// Aligns the beat counter to the song position and, unless a pad hold, a retrigger or the
    /// sequencer is choosing the slice, makes the onset play slice `e % slices` (undoing any
    /// random jump). Returns whether the slice had drifted.
    pub fn host_anchor(&mut self, e: u32) -> bool {
        self.beat_num_total = e.wrapping_sub(1);
        if self.bank.sample_count() == 0
            || self.performing()
            || self.sequencer.is_playing()
            || self.do_mute
        {
            return false;
        }
        let beats = u32::from(self.sample_beats.max(1));
        let before = ((e % beats + beats - 1) % beats) as u16;
        let drifted = self.select_beat != before;
        self.select_beat = before;
        drifted
    }

    /// Firmware state in the order of the oracle's `STATE_FIELDS`, for divergence reports.
    #[must_use]
    pub fn debug_state(&self) -> [u64; 70] {
        [
            u64::from(self.audio_now),
            self.playback_phase_q32,
            self.playback_increment_q32,
            self.playback_effective_increment_q32,
            u64::from(self.pwm_carrier_hz),
            u64::from(self.playback_target_bpm_x100),
            u64::from(self.do_mute),
            u64::from(self.do_mute_debounce),
            u64::from(self.sample),
            u64::from(self.sample_beats),
            u64::from(self.sample_source_bpm),
            u64::from(self.sample_frames_per_slice),
            u64::from(self.sample_change),
            u64::from(self.sample_add),
            u64::from(self.sample_set),
            u64::from(self.phase_sample[0]),
            u64::from(self.phase_sample[1]),
            u64::from(self.phase_retrig),
            u64::from(self.phase_head),
            u64::from(self.phase_xfade),
            u64::from(self.select_beat),
            u64::from(self.select_beat_freeze),
            u64::from(self.direction[0]) | (u64::from(self.direction[1]) << 1),
            u64::from(self.distortion),
            u64::from(self.volume_reduce),
            u64::from(self.filter_fc),
            u64::from(self.stretch_q8),
            u64::from(self.timestretch_applied_q8),
            self.timestretch_phase_q32,
            self.timestretch_source_inc_q32,
            u64::from(self.timestretch_audio_now),
            u64::from(self.timestretch_active),
            u64::from(self.timestretch_grains_initialized),
            u64::from(self.do_lock_clock),
            u64::from(self.bpm_set),
            u64::from(self.internal_bpm_set),
            u64::from(self.beat_num_total),
            u64::from(self.beat_onset),
            u64::from(self.beat_led),
            u64::from(self.btn_reset),
            u64::from(self.resume_transport_phase),
            u64::from(self.probability_jump),
            u64::from(self.probability_direction),
            u64::from(self.probability_retrig),
            u64::from(self.probability_gate),
            u64::from(self.probability_tunnel),
            u64::from(self.fx_retrig),
            u64::from(self.btn_retrig),
            u64::from(self.retrig_sel),
            u64::from(self.retrig_count),
            u64::from(self.retrig_max),
            u64::from(self.retrig_filter),
            u64::from(self.retrig_filter_change),
            i64::from(self.retrig_pitch_change) as u64,
            u64::from(self.retrig_volume_reduce),
            u64::from(self.button_on),
            u64::from(self.button_on2),
            u64::from(self.noise_gate_val),
            u64::from(self.noise_gate_thresh),
            u64::from(self.noise_gate_thresh_use),
            u64::from(self.noise_gate_fade),
            u64::from(self.sequencer.is_playing()),
            u64::from(self.sequencer.is_recording()),
            u64::from(self.sequencer.last()),
            self.clock_sync.transport_phase_q32(),
            u64::from(self.clock_sync.target_bpm_x100()),
            self.clock_sync.source() as u64,
            self.clock_sync.diagnostics().state as u64,
            self.rng.state(),
            u64::from(self.lpf.y1 as u32),
        ]
    }
}

//! Port of upstream `src/ClockSync.{h,cpp}`: turns the internal tempo, clock-in pulses or MIDI
//! clock into one eighth-note transport event per beat, evaluated once per PWM carrier period.
//!
//! On top of the port sits a host overlay ([`ClockSync::set_host_active`]): while it is active the
//! eighth-note events and the tempo come from the plugin host and the ported state machine is
//! left untouched (it simply is not advanced).

const PHASE_ONE: u64 = 1 << 32;
const MIN_EDGE_SPACING_US: u32 = 2000;
/// Lowest tempo the clock accepts, BPM × 100.
pub const MIN_BPM_X100: u32 = 3000;
/// Highest tempo the clock accepts, BPM × 100.
pub const MAX_BPM_X100: u32 = 36_000;
const LONG_HOLDOVER_RESTART_US: u32 = 1_000_000;

/// Where the transport comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClockSource {
    #[default]
    Internal = 0,
    Pulse = 1,
    Midi = 2,
    /// The plugin host's transport (not in upstream).
    Host = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClockState {
    #[default]
    Unlocked = 0,
    Acquiring = 1,
    Locked = 2,
    Holdover = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClockEventType {
    #[default]
    Pulse = 0,
    MidiClock = 1,
    MidiStart = 2,
    MidiContinue = 3,
    MidiStop = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClockEvent {
    pub kind: ClockEventType,
    pub timestamp_us: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClockDiagnostics {
    pub source: ClockSource,
    pub state: ClockState,
    pub measured_bpm_x100: u32,
    pub target_bpm_x100: u32,
    pub jitter_us: u32,
    pub phase_error_us: i32,
    pub max_phase_error_us: u32,
    pub last_edge_us: u32,
    pub pulse_ppqn: u8,
    pub accepted_events: u32,
    pub rejected_events: u32,
    pub missed_events: u32,
}

fn abs32(value: i32) -> u32 {
    value.unsigned_abs()
}

fn rounded_divide(numerator: u64, denominator: u64) -> u32 {
    if denominator == 0 {
        return 0;
    }
    (numerator.wrapping_add(denominator / 2) / denominator) as u32
}

/// upstream: src/ClockSync.h `class ClockSync`
#[derive(Debug, Clone)]
pub struct ClockSync {
    carrier_hz: u32,
    source: ClockSource,
    state: ClockState,
    pulse_ppqn: u8,
    midi_running: bool,

    internal_bpm_x100: u32,
    measured_bpm_x100: u32,
    target_bpm_x100: u32,
    filtered_quarter_us: u32,
    transport_increment_q32: u64,
    transport_phase_q32: u64,
    slew_increment_q32: i64,
    slew_ticks_remaining: u32,
    pending_beats: u32,
    carriers_since_beat: u32,
    suppress_next_wrap: bool,

    have_edge: bool,
    first_edge_us: u32,
    last_edge_us: u32,
    holdover_started_us: u32,
    pulse_ordinal: u32,
    consecutive_valid_intervals: u8,
    interval_history: [u32; 5],
    interval_history_count: u8,
    interval_history_pos: u8,
    tempo_candidate_us: u32,
    have_tempo_candidate: bool,

    jitter_us: u32,
    phase_error_us: i32,
    max_phase_error_us: u32,
    accepted_events: u32,
    rejected_events: u32,
    missed_events: u32,
    loop_restart_pending: bool,

    host: HostOverlay,
}

#[derive(Debug, Clone, Copy, Default)]
struct HostOverlay {
    active: bool,
    bpm_x100: u32,
    pending_beats: u32,
}

impl Default for ClockSync {
    fn default() -> Self {
        Self::new(1)
    }
}

impl ClockSync {
    /// upstream: src/ClockSync.cpp:27
    #[must_use]
    pub fn new(carrier_hz: u32) -> Self {
        let mut c = Self {
            carrier_hz: 1,
            source: ClockSource::Internal,
            state: ClockState::Unlocked,
            pulse_ppqn: 2,
            midi_running: true,
            internal_bpm_x100: 16_500,
            measured_bpm_x100: 0,
            target_bpm_x100: 16_500,
            filtered_quarter_us: 0,
            transport_increment_q32: 0,
            transport_phase_q32: 0,
            slew_increment_q32: 0,
            slew_ticks_remaining: 0,
            pending_beats: 0,
            carriers_since_beat: 0,
            suppress_next_wrap: false,
            have_edge: false,
            first_edge_us: 0,
            last_edge_us: 0,
            holdover_started_us: 0,
            pulse_ordinal: 0,
            consecutive_valid_intervals: 0,
            interval_history: [0; 5],
            interval_history_count: 0,
            interval_history_pos: 0,
            tempo_candidate_us: 0,
            have_tempo_candidate: false,
            jitter_us: 0,
            phase_error_us: 0,
            max_phase_error_us: 0,
            accepted_events: 0,
            rejected_events: 0,
            missed_events: 0,
            loop_restart_pending: false,
            host: HostOverlay {
                active: false,
                bpm_x100: 16_500,
                pending_beats: 0,
            },
        };
        c.set_carrier_hz(carrier_hz);
        c
    }

    /// upstream: src/ClockSync.cpp:29
    #[must_use]
    pub fn valid_pulse_ppqn(ppqn: u8) -> bool {
        ppqn == 1 || ppqn == 2 || ppqn == 4
    }

    /// upstream: src/ClockSync.cpp:33
    pub fn set_carrier_hz(&mut self, carrier_hz: u32) {
        self.carrier_hz = if carrier_hz == 0 { 1 } else { carrier_hz };
        self.update_transport_increment();
    }

    /// upstream: src/ClockSync.cpp:38
    pub fn set_internal_bpm_x100(&mut self, bpm_x100: u32) {
        if !(MIN_BPM_X100..=MAX_BPM_X100).contains(&bpm_x100) {
            return;
        }
        self.internal_bpm_x100 = bpm_x100;
        if self.source == ClockSource::Internal || !self.have_edge {
            self.target_bpm_x100 = bpm_x100;
            if self.source == ClockSource::Internal {
                self.measured_bpm_x100 = bpm_x100;
            }
            self.update_transport_increment();
        }
    }

    /// upstream: src/ClockSync.cpp:48
    pub fn set_source(&mut self, source: ClockSource, pulse_ppqn: u8, now_us: u32) {
        self.source = source;
        if Self::valid_pulse_ppqn(pulse_ppqn) {
            self.pulse_ppqn = pulse_ppqn;
        }
        self.midi_running = true;
        self.loop_restart_pending = false;
        self.reset_acquisition(now_us);
        self.target_bpm_x100 = self.internal_bpm_x100;
        self.measured_bpm_x100 = if source == ClockSource::Internal {
            self.internal_bpm_x100
        } else {
            0
        };
        self.state = if source == ClockSource::Internal {
            ClockState::Locked
        } else {
            ClockState::Unlocked
        };
        self.update_transport_increment();
    }

    /// upstream: src/ClockSync.cpp:62
    pub fn set_pulse_ppqn(&mut self, pulse_ppqn: u8, now_us: u32) {
        if !Self::valid_pulse_ppqn(pulse_ppqn) {
            return;
        }
        self.pulse_ppqn = pulse_ppqn;
        self.loop_restart_pending = false;
        if self.source == ClockSource::Pulse {
            self.reset_acquisition(now_us);
            self.state = ClockState::Unlocked;
        }
    }

    /// upstream: src/ClockSync.cpp:72
    fn reset_acquisition(&mut self, now_us: u32) {
        self.have_edge = false;
        self.first_edge_us = now_us;
        self.last_edge_us = now_us;
        self.pulse_ordinal = 0;
        self.consecutive_valid_intervals = 0;
        self.interval_history_count = 0;
        self.interval_history_pos = 0;
        self.filtered_quarter_us = 0;
        self.tempo_candidate_us = 0;
        self.have_tempo_candidate = false;
        self.jitter_us = 0;
        self.phase_error_us = 0;
        self.slew_increment_q32 = 0;
        self.slew_ticks_remaining = 0;
    }

    /// upstream: src/ClockSync.cpp:89
    pub fn process(&mut self, event: ClockEvent) {
        match event.kind {
            ClockEventType::Pulse => {
                if self.source == ClockSource::Pulse {
                    self.process_landmark(event.timestamp_us, self.pulse_ppqn);
                }
            }
            ClockEventType::MidiClock => {
                if self.source == ClockSource::Midi && self.midi_running {
                    self.process_landmark(event.timestamp_us, 24);
                }
            }
            ClockEventType::MidiStart | ClockEventType::MidiContinue => {
                if self.source == ClockSource::Midi {
                    if self.state == ClockState::Holdover
                        && event.timestamp_us.wrapping_sub(self.holdover_started_us)
                            >= LONG_HOLDOVER_RESTART_US
                    {
                        self.loop_restart_pending = true;
                    }
                    self.midi_running = true;
                    self.reset_acquisition(event.timestamp_us);
                    self.state = ClockState::Unlocked;
                }
            }
            ClockEventType::MidiStop => {
                if self.source == ClockSource::Midi {
                    self.midi_running = false;
                    self.state = ClockState::Unlocked;
                    self.pending_beats = 0;
                    self.loop_restart_pending = false;
                }
            }
        }
    }

    /// upstream: src/ClockSync.cpp:125
    fn process_landmark(&mut self, timestamp_us: u32, ppqn: u8) {
        let mut returning_from_holdover = false;
        if self.state == ClockState::Holdover {
            if timestamp_us.wrapping_sub(self.holdover_started_us) >= LONG_HOLDOVER_RESTART_US {
                self.loop_restart_pending = true;
            }
            self.have_edge = false;
            self.consecutive_valid_intervals = 0;
            self.interval_history_count = 0;
            self.interval_history_pos = 0;
            self.have_tempo_candidate = false;
            returning_from_holdover = true;
        }
        if !self.have_edge {
            self.accept_first_landmark(timestamp_us);
            self.align_phase(ppqn, !returning_from_holdover);
            return;
        }

        let elapsed = timestamp_us.wrapping_sub(self.last_edge_us);
        if elapsed < MIN_EDGE_SPACING_US {
            self.rejected_events = self.rejected_events.wrapping_add(1);
            return;
        }

        let mut multiplier: u8 = 1;
        let mut normalized = elapsed;
        let expected = self.expected_pulse_us(ppqn);
        let mut expected_match = expected == 0 || Self::interval_agrees(elapsed, expected, 15);
        if !expected_match && expected != 0 {
            for candidate in 2u8..=4 {
                if Self::interval_agrees(elapsed, expected.wrapping_mul(u32::from(candidate)), 15) {
                    multiplier = candidate;
                    normalized = elapsed / u32::from(candidate);
                    expected_match = true;
                    break;
                }
            }
        }

        if !Self::interval_bpm_valid(normalized, ppqn) {
            self.rejected_events = self.rejected_events.wrapping_add(1);
            self.have_tempo_candidate = false;
            return;
        }

        if !expected_match && expected != 0 {
            if self.have_tempo_candidate
                && Self::interval_agrees(normalized, self.tempo_candidate_us, 5)
            {
                self.interval_history_count = 0;
                self.interval_history_pos = 0;
                self.filtered_quarter_us = 0;
                self.consecutive_valid_intervals = 1;
                self.state = ClockState::Acquiring;
                self.update_filtered_interval(
                    normalized.wrapping_add(self.tempo_candidate_us) / 2,
                    ppqn,
                    true,
                );
                self.have_tempo_candidate = false;
                self.accepted_events = self.accepted_events.wrapping_add(1);
                self.pulse_ordinal = self.pulse_ordinal.wrapping_add(1);
                self.last_edge_us = timestamp_us;
                self.align_phase(ppqn, false);
                return;
            }
            self.tempo_candidate_us = normalized;
            self.have_tempo_candidate = true;
            self.last_edge_us = timestamp_us;
            self.pulse_ordinal = self.pulse_ordinal.wrapping_add(1);
            self.rejected_events = self.rejected_events.wrapping_add(1);
            return;
        }

        self.have_tempo_candidate = false;
        self.accept_interval(timestamp_us, normalized, multiplier, ppqn);
    }

    /// upstream: src/ClockSync.cpp:206
    fn accept_first_landmark(&mut self, timestamp_us: u32) {
        self.have_edge = true;
        self.first_edge_us = timestamp_us;
        self.last_edge_us = timestamp_us;
        self.pulse_ordinal = 0;
        self.consecutive_valid_intervals = 0;
        self.state = ClockState::Acquiring;
        self.accepted_events = self.accepted_events.wrapping_add(1);
    }

    /// upstream: src/ClockSync.cpp:216
    fn accept_interval(&mut self, timestamp_us: u32, interval_us: u32, multiplier: u8, ppqn: u8) {
        self.accepted_events = self.accepted_events.wrapping_add(1);
        if multiplier > 1 {
            self.missed_events = self.missed_events.wrapping_add(u32::from(multiplier) - 1);
        }
        self.pulse_ordinal = self.pulse_ordinal.wrapping_add(u32::from(multiplier));
        self.last_edge_us = timestamp_us;
        self.update_filtered_interval(interval_us, ppqn, false);
        self.consecutive_valid_intervals = self.consecutive_valid_intervals.saturating_add(1);
        self.state = if self.consecutive_valid_intervals >= 2 {
            ClockState::Locked
        } else {
            ClockState::Acquiring
        };
        self.align_phase(ppqn, false);
    }

    /// upstream: src/ClockSync.cpp:229
    fn update_filtered_interval(&mut self, interval_us: u32, ppqn: u8, reset_filter: bool) {
        let quarter_us = interval_us.wrapping_mul(u32::from(ppqn));
        self.interval_history[usize::from(self.interval_history_pos)] = quarter_us;
        self.interval_history_pos = (self.interval_history_pos + 1) % 5;
        if self.interval_history_count < 5 {
            self.interval_history_count += 1;
        }
        let median = self.median_interval();
        if reset_filter || self.filtered_quarter_us == 0 {
            self.filtered_quarter_us = median;
        } else {
            let delta = median.wrapping_sub(self.filtered_quarter_us) as i32;
            self.filtered_quarter_us =
                (self.filtered_quarter_us as i32).wrapping_add(delta / 4) as u32;
        }
        let expected = self.expected_pulse_us(ppqn);
        let deviation = if interval_us > expected {
            interval_us - expected
        } else {
            expected.wrapping_sub(interval_us)
        };
        let jitter = self.jitter_us as i32;
        self.jitter_us = jitter.wrapping_add((deviation as i32).wrapping_sub(jitter) / 4) as u32;
        self.measured_bpm_x100 = rounded_divide(6_000_000_000, u64::from(self.filtered_quarter_us));
        self.target_bpm_x100 = self.measured_bpm_x100;
        self.update_transport_increment();
    }

    /// upstream: src/ClockSync.cpp:256
    fn median_interval(&self) -> u32 {
        if self.interval_history_count == 0 {
            return 0;
        }
        let count = usize::from(self.interval_history_count);
        let mut values = [0u32; 5];
        values[..count].copy_from_slice(&self.interval_history[..count]);
        for i in 1..count {
            let value = values[i];
            let mut j = i;
            while j > 0 && values[j - 1] > value {
                values[j] = values[j - 1];
                j -= 1;
            }
            values[j] = value;
        }
        values[count / 2]
    }

    /// upstream: src/ClockSync.cpp:274
    fn align_phase(&mut self, ppqn: u8, first: bool) {
        let pulses_per_eighth = u32::from(ppqn) / 2;
        let mut desired_phase: u32 = 0;
        let mut eighth_landmark = true;
        if pulses_per_eighth > 0 {
            let within = self.pulse_ordinal % pulses_per_eighth;
            desired_phase = ((u64::from(within) * PHASE_ONE) / u64::from(pulses_per_eighth)) as u32;
            eighth_landmark = within == 0;
        }

        let phase_error = (self.transport_phase_q32 as u32).wrapping_sub(desired_phase) as i32;
        self.phase_error_us = ((i64::from(phase_error) * i64::from(self.eighth_period_us()))
            / PHASE_ONE as i64) as i32;
        let absolute_error = abs32(self.phase_error_us);
        if absolute_error > self.max_phase_error_us {
            self.max_phase_error_us = absolute_error;
        }

        let expected = self.expected_pulse_us(ppqn);
        let snap = first || expected == 0 || absolute_error > expected / 10;
        if eighth_landmark {
            let quarter_beat_ticks = ((u64::from(self.carrier_hz)
                * u64::from(self.eighth_period_us()))
                / 4_000_000) as u32;
            if first || self.carriers_since_beat > quarter_beat_ticks {
                self.pending_beats = self.pending_beats.wrapping_add(1);
                self.suppress_next_wrap = !snap;
            }
            self.carriers_since_beat = 0;
        }
        if snap {
            self.transport_phase_q32 = u64::from(desired_phase);
            self.slew_increment_q32 = 0;
            self.slew_ticks_remaining = 0;
            return;
        }

        let slew_us = u64::from(expected) * 2;
        let ticks = ((slew_us
            .wrapping_mul(u64::from(self.carrier_hz))
            .wrapping_add(999_999))
            / 1_000_000) as u32;
        if ticks > 0 {
            self.slew_ticks_remaining = ticks;
            self.slew_increment_q32 = -i64::from(phase_error) / i64::from(ticks);
        }
    }

    /// upstream: src/ClockSync.cpp:324
    fn update_transport_increment(&mut self) {
        let numerator = u64::from(self.target_bpm_x100)
            .wrapping_mul(2)
            .wrapping_mul(PHASE_ONE);
        let denominator = 6000u64 * u64::from(self.carrier_hz);
        self.transport_increment_q32 = numerator
            .wrapping_add(denominator / 2)
            .checked_div(denominator)
            .unwrap_or(1);
        if self.transport_increment_q32 == 0 {
            self.transport_increment_q32 = 1;
        }
    }

    /// Called once per PWM carrier period; `true` for one eighth-note transport event.
    ///
    /// upstream: src/ClockSync.cpp:334
    pub fn advance_carrier(&mut self, now_us: u32) -> bool {
        if self.host.active {
            if self.host.pending_beats > 0 {
                self.host.pending_beats -= 1;
                return true;
            }
            return false;
        }
        self.update_holdover(now_us);
        if self.source == ClockSource::Midi && !self.midi_running {
            return false;
        }
        if self.state == ClockState::Holdover {
            return false;
        }
        if self.pending_beats > 0 {
            self.pending_beats -= 1;
            return true;
        }
        if self.source != ClockSource::Internal && self.have_edge && self.filtered_quarter_us == 0 {
            self.carriers_since_beat = self.carriers_since_beat.wrapping_add(1);
            return false;
        }

        let mut increment = self.transport_increment_q32 as i64;
        if self.slew_ticks_remaining > 0 {
            increment = increment.wrapping_add(self.slew_increment_q32);
            self.slew_ticks_remaining -= 1;
            if self.slew_ticks_remaining == 0 {
                self.slew_increment_q32 = 0;
            }
        }
        if increment < 1 {
            increment = 1;
        }
        self.transport_phase_q32 = self.transport_phase_q32.wrapping_add(increment as u64);
        self.carriers_since_beat = self.carriers_since_beat.wrapping_add(1);
        if self.transport_phase_q32 >= PHASE_ONE {
            self.transport_phase_q32 -= PHASE_ONE;
            if self.suppress_next_wrap {
                self.suppress_next_wrap = false;
                return false;
            }
            self.carriers_since_beat = 0;
            return true;
        }
        false
    }

    /// upstream: src/ClockSync.cpp:369
    fn update_holdover(&mut self, now_us: u32) {
        if (self.source != ClockSource::Pulse && self.source != ClockSource::Midi)
            || !self.have_edge
            || self.state == ClockState::Unlocked
            || self.state == ClockState::Holdover
        {
            return;
        }
        let ppqn = if self.source == ClockSource::Midi {
            24
        } else {
            self.pulse_ppqn
        };
        let expected = self.expected_pulse_us(ppqn);
        let elapsed = now_us.wrapping_sub(self.last_edge_us);
        if expected > 0 && elapsed < 0x8000_0000 && elapsed >= expected.wrapping_mul(2) {
            self.state = ClockState::Holdover;
            self.holdover_started_us = now_us;
        }
    }

    /// upstream: src/ClockSync.cpp:387
    pub fn consume_loop_restart(&mut self) -> bool {
        let restart = self.loop_restart_pending;
        self.loop_restart_pending = false;
        restart
    }

    /// upstream: src/ClockSync.cpp:393
    fn expected_pulse_us(&self, ppqn: u8) -> u32 {
        if ppqn == 0 || self.filtered_quarter_us == 0 {
            return 0;
        }
        self.filtered_quarter_us / u32::from(ppqn)
    }

    /// upstream: src/ClockSync.cpp:398
    fn eighth_period_us(&self) -> u32 {
        if self.target_bpm_x100 == 0 {
            return 0;
        }
        rounded_divide(3_000_000_000, u64::from(self.target_bpm_x100))
    }

    /// upstream: src/ClockSync.cpp:403
    fn interval_bpm_valid(interval_us: u32, ppqn: u8) -> bool {
        if interval_us == 0 || ppqn == 0 {
            return false;
        }
        let bpm_x100 = rounded_divide(6_000_000_000, u64::from(interval_us) * u64::from(ppqn));
        (MIN_BPM_X100..=MAX_BPM_X100).contains(&bpm_x100)
    }

    /// upstream: src/ClockSync.cpp:410
    fn interval_agrees(a: u32, b: u32, percent: u32) -> bool {
        if a == 0 || b == 0 {
            return false;
        }
        let delta = a.abs_diff(b);
        u64::from(delta) * 100 <= u64::from(b) * u64::from(percent)
    }

    /// upstream: src/ClockSync.cpp:418
    #[must_use]
    pub fn diagnostics(&self) -> ClockDiagnostics {
        ClockDiagnostics {
            source: if self.host.active {
                ClockSource::Host
            } else {
                self.source
            },
            state: if self.host.active {
                ClockState::Locked
            } else {
                self.state
            },
            measured_bpm_x100: self.measured_bpm_x100,
            target_bpm_x100: self.target_bpm_x100(),
            jitter_us: self.jitter_us,
            phase_error_us: self.phase_error_us,
            max_phase_error_us: self.max_phase_error_us,
            last_edge_us: self.last_edge_us,
            pulse_ppqn: self.pulse_ppqn,
            accepted_events: self.accepted_events,
            rejected_events: self.rejected_events,
            missed_events: self.missed_events,
        }
    }

    /// upstream: src/ClockSync.cpp:433
    #[must_use]
    pub fn playback_increment_q32(carrier_hz: u32, target_bpm_x100: u32, source_bpm: u32) -> u64 {
        if carrier_hz == 0 || source_bpm == 0 {
            return 0;
        }
        let numerator = 24_000u64
            .wrapping_mul(u64::from(target_bpm_x100))
            .wrapping_mul(PHASE_ONE);
        let denominator = u64::from(source_bpm) * 100 * u64::from(carrier_hz);
        numerator.wrapping_add(denominator / 2) / denominator
    }

    #[must_use]
    pub fn transport_phase_q32(&self) -> u64 {
        self.transport_phase_q32
    }

    #[must_use]
    pub fn carrier_hz(&self) -> u32 {
        self.carrier_hz
    }

    /// The tempo the transport runs at, BPM × 100 (the host's while the overlay is active).
    #[must_use]
    pub fn target_bpm_x100(&self) -> u32 {
        if self.host.active {
            self.host.bpm_x100
        } else {
            self.target_bpm_x100
        }
    }

    #[must_use]
    pub fn midi_running(&self) -> bool {
        self.midi_running
    }

    #[must_use]
    pub fn transport_paused(&self) -> bool {
        !self.host.active && self.state == ClockState::Holdover
    }

    /// The firmware's own source (not the host overlay).
    #[must_use]
    pub fn source(&self) -> ClockSource {
        self.source
    }

    /// Switches the host overlay on or off. Pending host beats are dropped either way.
    pub fn set_host_active(&mut self, active: bool) {
        self.host.active = active;
        self.host.pending_beats = 0;
    }

    #[must_use]
    pub fn host_active(&self) -> bool {
        self.host.active
    }

    /// Host tempo, BPM × 100, clamped to the firmware's 30-360 BPM.
    pub fn set_host_bpm_x100(&mut self, bpm_x100: u32) {
        self.host.bpm_x100 = bpm_x100.clamp(MIN_BPM_X100, MAX_BPM_X100);
    }

    /// Queues one host eighth-note event for the next [`ClockSync::advance_carrier`].
    pub fn host_beat(&mut self) {
        self.host.pending_beats = self.host.pending_beats.saturating_add(1);
    }
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss)]
mod tests {
    //! upstream: `tests/clock_sync_test.cpp`, one test per upstream function.
    use super::*;

    fn lock_pulse(clock: &mut ClockSync, ppqn: u8, start: u32, interval: u32) {
        clock.set_source(ClockSource::Pulse, ppqn, start);
        clock.process(ev(ClockEventType::Pulse, start));
        clock.process(ev(ClockEventType::Pulse, start.wrapping_add(interval)));
        clock.process(ev(ClockEventType::Pulse, start.wrapping_add(interval * 2)));
    }

    fn ev(kind: ClockEventType, timestamp_us: u32) -> ClockEvent {
        ClockEvent { kind, timestamp_us }
    }

    #[test]
    fn pulse_divisions() {
        for ppqn in [1u8, 2, 4] {
            let mut clock = ClockSync::new(1_000_000);
            let interval = 500_000 / u32::from(ppqn);
            lock_pulse(&mut clock, ppqn, 1000, interval);
            let d = clock.diagnostics();
            assert_eq!(d.state, ClockState::Locked);
            assert_eq!(d.measured_bpm_x100, 12_000);
            assert_eq!(d.pulse_ppqn, ppqn);
            assert_eq!(d.rejected_events, 0);
        }
    }

    #[test]
    fn midi_clock_and_transport() {
        let mut clock = ClockSync::new(1000);
        clock.set_source(ClockSource::Midi, 2, 0);
        clock.process(ev(ClockEventType::MidiStart, 0));
        let mut now = 0;
        let mut beats = 0;
        for tick in 0..=2000u32 {
            now = tick * 1000;
            if tick % 21 == 0 {
                clock.process(ev(ClockEventType::MidiClock, now));
            }
            if clock.advance_carrier(now) {
                beats += 1;
            }
        }
        let d = clock.diagnostics();
        assert_eq!(d.state, ClockState::Locked);
        assert!(d.measured_bpm_x100 > 11_800 && d.measured_bpm_x100 < 12_100);
        assert!((7..=9).contains(&beats));

        clock.advance_carrier(now + 50_000);
        assert_eq!(clock.diagnostics().state, ClockState::Holdover);
        assert!(clock.transport_paused());
        clock.process(ev(ClockEventType::MidiContinue, now + 60_000));
        assert!(clock.midi_running());
        assert!(!clock.transport_paused());

        let stop_time = now + 70_000;
        clock.process(ev(ClockEventType::MidiStop, stop_time));
        assert!(!clock.midi_running());
        for i in 0..1000 {
            assert!(!clock.advance_carrier(stop_time + i * 1000));
        }
    }

    #[test]
    fn bounce_jitter_and_missed_pulse() {
        let mut clock = ClockSync::new(1_000_000);
        clock.set_source(ClockSource::Pulse, 2, 0);
        clock.process(ev(ClockEventType::Pulse, 10_000));
        clock.process(ev(ClockEventType::Pulse, 11_000)); // bounce
        clock.process(ev(ClockEventType::Pulse, 260_100));
        clock.process(ev(ClockEventType::Pulse, 509_900));
        clock.process(ev(ClockEventType::Pulse, 1_010_100)); // one missed pulse
        let d = clock.diagnostics();
        assert_eq!(d.state, ClockState::Locked);
        assert_eq!(d.rejected_events, 1);
        assert_eq!(d.missed_events, 1);
        assert!(d.jitter_us < 1000);
    }

    #[test]
    fn tempo_change_holdover_and_reacquisition() {
        let mut clock = ClockSync::new(1_000_000);
        lock_pulse(&mut clock, 2, 0, 250_000);
        clock.process(ev(ClockEventType::Pulse, 700_000));
        clock.process(ev(ClockEventType::Pulse, 900_000));
        clock.process(ev(ClockEventType::Pulse, 1_100_000));
        let d = clock.diagnostics();
        assert_eq!(d.state, ClockState::Locked);
        assert_eq!(d.measured_bpm_x100, 15_000);

        clock.advance_carrier(1_600_000);
        let d = clock.diagnostics();
        assert_eq!(d.state, ClockState::Holdover);
        assert_eq!(d.target_bpm_x100, 15_000);

        let paused_phase = clock.transport_phase_q32();
        for now in (1_600_001..2_600_000).step_by(1000) {
            assert!(!clock.advance_carrier(now));
        }
        assert!(clock.transport_paused());
        assert_eq!(clock.transport_phase_q32(), paused_phase);

        clock.process(ev(ClockEventType::Pulse, 3_000_000));
        assert_eq!(clock.diagnostics().state, ClockState::Acquiring);
        assert!(!clock.transport_paused());
        assert!(clock.consume_loop_restart());
        assert!(!clock.consume_loop_restart());
        assert!(clock.advance_carrier(3_000_000));
        clock.process(ev(ClockEventType::Pulse, 3_200_000));
        clock.process(ev(ClockEventType::Pulse, 3_400_000));
        assert_eq!(clock.diagnostics().state, ClockState::Locked);

        let mut short_holdover = ClockSync::new(1_000_000);
        lock_pulse(&mut short_holdover, 2, 0, 250_000);
        short_holdover.advance_carrier(1_000_000);
        assert!(short_holdover.transport_paused());
        short_holdover.process(ev(ClockEventType::Pulse, 1_999_999));
        assert!(!short_holdover.consume_loop_restart());
    }

    #[test]
    fn timestamp_wraparound() {
        let mut clock = ClockSync::new(1_000_000);
        let start = 0xffff_0000u32;
        lock_pulse(&mut clock, 2, start, 250_000);
        let d = clock.diagnostics();
        assert_eq!(d.state, ClockState::Locked);
        assert_eq!(d.measured_bpm_x100, 12_000);

        let latest_edge = start.wrapping_add(500_000);
        clock.advance_carrier(latest_edge.wrapping_sub(1));
        assert_eq!(clock.diagnostics().state, ClockState::Locked);
    }

    #[test]
    fn phase_landmarks_and_long_term_accuracy() {
        let mut clock = ClockSync::new(1000);
        clock.set_source(ClockSource::Internal, 2, 0);
        clock.set_internal_bpm_x100(12_345);
        assert_eq!(clock.diagnostics().state, ClockState::Locked);
        let ticks = 1_000_000u32;
        let mut beats = 0u32;
        for i in 0..ticks {
            if clock.advance_carrier(i.wrapping_mul(1000)) {
                beats += 1;
            }
        }
        let expected = (f64::from(ticks) / 1000.0) * 123.45 / 30.0;
        assert!((f64::from(beats) - expected).abs() <= 1.0);

        let mut quarter = ClockSync::new(1000);
        quarter.set_source(ClockSource::Pulse, 1, 0);
        let mut quarter_beats = 0;
        for tick in 0..=2000u32 {
            let now = tick * 1000;
            if tick % 500 == 0 {
                quarter.process(ev(ClockEventType::Pulse, now));
            }
            if quarter.advance_carrier(now) {
                quarter_beats += 1;
            }
        }
        assert!((7..=9).contains(&quarter_beats));

        let mut sixteenth = ClockSync::new(1000);
        sixteenth.set_source(ClockSource::Pulse, 4, 0);
        let mut sixteenth_beats = 0;
        for tick in 0..=2000u32 {
            let now = tick * 1000;
            if tick % 125 == 0 {
                sixteenth.process(ev(ClockEventType::Pulse, now));
            }
            if sixteenth.advance_carrier(now) {
                sixteenth_beats += 1;
            }
        }
        assert!((7..=9).contains(&sixteenth_beats));
    }

    #[test]
    fn playback_ratios() {
        const CARRIER: u32 = 1_000_000;
        let unity = ClockSync::playback_increment_q32(CARRIER, 12_000, 120);
        let double_speed = ClockSync::playback_increment_q32(CARRIER, 24_000, 120);
        let half_speed = ClockSync::playback_increment_q32(CARRIER, 6000, 120);
        assert!((unity * 2 - 1..=unity * 2 + 1).contains(&double_speed));
        assert!(half_speed == unity / 2 || half_speed == unity / 2 + 1);

        for target_bpm_x100 in [6000u32, 12_000, 24_000, 36_000] {
            for source_bpm in [90u32, 120, 165, 200] {
                let rate = ClockSync::playback_increment_q32(CARRIER, target_bpm_x100, source_bpm);
                let actual_hz = rate as f64 * f64::from(CARRIER) / PHASE_ONE as f64;
                let expected_hz =
                    24_000.0 * f64::from(target_bpm_x100) / (100.0 * f64::from(source_bpm));
                assert!((actual_hz - expected_hz).abs() < 0.001);
            }
        }
    }

    #[test]
    fn host_overlay_follows_host_beats_and_tempo() {
        let mut clock = ClockSync::new(121_093);
        clock.set_source(ClockSource::Pulse, 2, 0);
        clock.set_host_active(true);
        clock.set_host_bpm_x100(17_400);
        assert_eq!(clock.target_bpm_x100(), 17_400);
        assert!(!clock.advance_carrier(0));
        clock.host_beat();
        assert!(clock.advance_carrier(8));
        assert!(!clock.advance_carrier(16));
        // The knob tempo does not move the host tempo.
        clock.set_internal_bpm_x100(9000);
        assert_eq!(clock.target_bpm_x100(), 17_400);
        clock.set_host_active(false);
        assert_eq!(clock.target_bpm_x100(), 9000);
        clock.set_host_bpm_x100(1);
        clock.set_host_active(true);
        assert_eq!(clock.target_bpm_x100(), MIN_BPM_X100);
    }
}

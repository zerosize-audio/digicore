use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use libloading::Library;

/// Offset of the firmware's settings sector in flash (the last 4 KiB of the 512 KiB reserve).
pub const SETTINGS_FLASH_OFFSET: u32 = 512 * 1024 - 4096;
/// Offset of the sample bank in flash.
pub const BANK_FLASH_OFFSET: u32 = 512 * 1024;
/// Size of the emulated flash.
pub const FLASH_BYTES: u32 = 16 * 1024 * 1024;

/// Names of the values [`Oracle::state`] returns, in order.
pub const STATE_FIELDS: [&str; 70] = [
    "audio_now",
    "playback_phase_q32",
    "playback_increment_q32",
    "playback_effective_increment_q32",
    "pwm_carrier_hz",
    "playback_target_bpm_x100",
    "do_mute",
    "do_mute_debounce",
    "sample",
    "sample_beats",
    "sample_source_bpm",
    "sample_frames_per_slice",
    "sample_change",
    "sample_add",
    "sample_set",
    "phase_sample[0]",
    "phase_sample[1]",
    "phase_retrig",
    "phase_head",
    "phase_xfade",
    "select_beat",
    "select_beat_freeze",
    "direction",
    "distortion",
    "volume_reduce",
    "filter_fc",
    "stretch_q8",
    "timestretch_applied_q8",
    "timestretch_phase_q32",
    "timestretch_source_inc_q32",
    "timestretch_audio_now",
    "timestretch_active",
    "timestretch_grains_initialized",
    "do_lock_clock",
    "bpm_set",
    "internal_bpm_set",
    "beat_num_total",
    "beat_onset",
    "beat_led",
    "btn_reset",
    "resume_transport_phase",
    "probability_jump",
    "probability_direction",
    "probability_retrig",
    "probability_gate",
    "probability_tunnel",
    "fx_retrig",
    "btn_retrig",
    "retrig_sel",
    "retrig_count",
    "retrig_max",
    "retrig_filter",
    "retrig_filter_change",
    "retrig_pitch_change",
    "retrig_volume_reduce",
    "button_on",
    "button_on2",
    "noise_gate_val",
    "noise_gate_thresh",
    "noise_gate_thresh_use",
    "noise_gate_fade",
    "sequencer.playing",
    "sequencer.recording",
    "sequencer.last",
    "clock.transport_phase_q32",
    "clock.target_bpm_x100",
    "clock.source",
    "clock.state",
    "rand_state",
    "filter.y1",
];

/// Clock event types, as `piko::ClockEventType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ClockEventType {
    Pulse = 0,
    MidiClock = 1,
    MidiStart = 2,
    MidiContinue = 3,
    MidiStop = 4,
}

type FnVoid = unsafe extern "C" fn();

struct Fns {
    init: FnVoid,
    boot: FnVoid,
    isr: unsafe extern "C" fn() -> u16,
    loop_iter: FnVoid,
    set_time_us: unsafe extern "C" fn(u32),
    set_adc: unsafe extern "C" fn(u32, u16),
    set_buttons: unsafe extern "C" fn(u8),
    gpio_out: unsafe extern "C" fn() -> u32,
    rgb: unsafe extern "C" fn(*mut u8),
    midi_take: unsafe extern "C" fn(*mut u8, u32) -> u32,
    flash_writes: unsafe extern "C" fn() -> u32,
    flash_write: unsafe extern "C" fn(u32, *const u8, u32),
    flash_read: unsafe extern "C" fn(u32, *mut u8, u32),
    bank_rescan: FnVoid,
    clock_event: unsafe extern "C" fn(u8, u32),
    set_rand: unsafe extern "C" fn(u64),
    rand_state: unsafe extern "C" fn() -> u64,
    randint: unsafe extern "C" fn(i32, i32) -> i32,
    ease: unsafe extern "C" fn(u32, u16) -> u8,
    filter_lpf: unsafe extern "C" fn(i32, i32, u8) -> u8,
    filter_state: unsafe extern "C" fn(*mut i32),
    state: unsafe extern "C" fn(*mut u64, u32) -> u32,
}

/// One emulated box running the upstream C++ firmware.
pub struct Oracle {
    f: Fns,
    // Dropped last: the function pointers above point into it.
    _lib: Library,
}

static NEXT_COPY: AtomicU64 = AtomicU64::new(0);

impl Oracle {
    /// Loads a fresh copy of the firmware: flash erased (0xff), all inputs zero, time 0, not
    /// booted.
    ///
    /// # Panics
    /// If the library cannot be copied or loaded.
    #[must_use]
    pub fn new() -> Self {
        let src = PathBuf::from(env!("DIGICORE_ORACLE_LIB"));
        let copy = std::env::temp_dir().join(format!(
            "digicore-oracle-{}-{}.{}",
            std::process::id(),
            NEXT_COPY.fetch_add(1, Ordering::Relaxed),
            src.extension().and_then(|e| e.to_str()).unwrap_or("so")
        ));
        std::fs::copy(&src, &copy).expect("copy the oracle library");
        // SAFETY: the library is our own firmware build; its static initialisers only set up
        // plain globals.
        let lib = unsafe { Library::new(&copy) }.expect("load the oracle library");
        // The mapping stays valid after the file is unlinked.
        let _ = std::fs::remove_file(&copy);
        macro_rules! sym {
            ($name:literal) => {
                // SAFETY: the symbol is defined in oracle_api.inc with exactly this signature.
                unsafe { *lib.get(concat!($name, "\0").as_bytes()).expect($name) }
            };
        }
        let f = Fns {
            init: sym!("oracle_init"),
            boot: sym!("oracle_boot"),
            isr: sym!("oracle_isr"),
            loop_iter: sym!("oracle_loop_iter"),
            set_time_us: sym!("oracle_set_time_us"),
            set_adc: sym!("oracle_set_adc"),
            set_buttons: sym!("oracle_set_buttons"),
            gpio_out: sym!("oracle_gpio_out"),
            rgb: sym!("oracle_rgb"),
            midi_take: sym!("oracle_midi_take"),
            flash_writes: sym!("oracle_flash_writes"),
            flash_write: sym!("oracle_flash_write"),
            flash_read: sym!("oracle_flash_read"),
            bank_rescan: sym!("oracle_bank_rescan"),
            clock_event: sym!("oracle_clock_event"),
            set_rand: sym!("oracle_set_rand"),
            rand_state: sym!("oracle_rand_state"),
            randint: sym!("oracle_randint"),
            ease: sym!("oracle_ease"),
            filter_lpf: sym!("oracle_filter_lpf"),
            filter_state: sym!("oracle_filter_state"),
            state: sym!("oracle_state"),
        };
        // SAFETY: no arguments; resets the virtual IO.
        unsafe { (f.init)() };
        Self { f, _lib: lib }
    }

    /// Runs `main()` up to the control loop.
    pub fn boot(&mut self) {
        // SAFETY: plain call into the firmware, single-threaded through `&mut self`.
        unsafe { (self.f.boot)() }
    }

    /// Runs the PWM wrap interrupt once and returns the PWM level it wrote (`audio_now * 8`).
    pub fn isr(&mut self) -> u16 {
        // SAFETY: as above.
        unsafe { (self.f.isr)() }
    }

    /// Runs one iteration of the control loop.
    pub fn loop_iter(&mut self) {
        // SAFETY: as above.
        unsafe { (self.f.loop_iter)() }
    }

    /// Sets the value `time_us_32()` returns.
    pub fn set_time_us(&mut self, t: u32) {
        // SAFETY: as above.
        unsafe { (self.f.set_time_us)(t) }
    }

    /// Sets the raw ADC reading of `channel` (0-2); the firmware uses `4095 - raw`.
    pub fn set_adc(&mut self, channel: u32, raw: u16) {
        // SAFETY: as above.
        unsafe { (self.f.set_adc)(channel, raw) }
    }

    /// Pads held, bit n = pad n.
    pub fn set_buttons(&mut self, pressed: u8) {
        // SAFETY: as above.
        unsafe { (self.f.set_buttons)(pressed) }
    }

    /// GPIO output levels, bit n = GPIO n.
    #[must_use]
    pub fn gpio_out(&self) -> u32 {
        // SAFETY: as above.
        unsafe { (self.f.gpio_out)() }
    }

    /// The RGB LED colour last shown.
    #[must_use]
    pub fn rgb(&self) -> [u8; 3] {
        let mut out = [0u8; 3];
        // SAFETY: writes exactly three bytes.
        unsafe { (self.f.rgb)(out.as_mut_ptr()) };
        out
    }

    /// USB MIDI bytes sent since the last call (raw 3-byte messages).
    pub fn take_midi(&mut self, out: &mut Vec<u8>) {
        let mut buf = [0u8; 256];
        // SAFETY: writes at most `buf.len()` bytes.
        let n = unsafe { (self.f.midi_take)(buf.as_mut_ptr(), buf.len() as u32) };
        out.extend_from_slice(&buf[..n as usize]);
    }

    /// Flash erase/program operations so far.
    #[must_use]
    pub fn flash_writes(&self) -> u32 {
        // SAFETY: as above.
        unsafe { (self.f.flash_writes)() }
    }

    /// Writes raw flash.
    ///
    /// # Panics
    /// Out of range.
    pub fn write_flash(&mut self, offset: u32, data: &[u8]) {
        assert!(u64::from(offset) + data.len() as u64 <= u64::from(FLASH_BYTES));
        // SAFETY: bounds checked above.
        unsafe { (self.f.flash_write)(offset, data.as_ptr(), data.len() as u32) }
    }

    /// Reads raw flash.
    ///
    /// # Panics
    /// Out of range.
    pub fn read_flash(&self, offset: u32, out: &mut [u8]) {
        assert!(u64::from(offset) + out.len() as u64 <= u64::from(FLASH_BYTES));
        // SAFETY: bounds checked above.
        unsafe { (self.f.flash_read)(offset, out.as_mut_ptr(), out.len() as u32) }
    }

    /// The 256-byte settings page.
    #[must_use]
    pub fn settings(&self) -> [u8; 256] {
        let mut page = [0u8; 256];
        self.read_flash(SETTINGS_FLASH_OFFSET, &mut page);
        page
    }

    /// Writes a bank blob at the bank offset (call [`Oracle::bank_rescan`] after boot).
    pub fn load_bank(&mut self, blob: &[u8]) {
        self.write_flash(BANK_FLASH_OFFSET, blob);
    }

    /// Re-reads the bank header from flash.
    pub fn bank_rescan(&mut self) {
        // SAFETY: as above.
        unsafe { (self.f.bank_rescan)() }
    }

    /// Queues a clock event as the capture interrupts would.
    pub fn clock_event(&mut self, kind: ClockEventType, timestamp_us: u32) {
        // SAFETY: as above.
        unsafe { (self.f.clock_event)(kind as u8, timestamp_us) }
    }

    /// Sets newlib's `rand()` state.
    pub fn set_rand_state(&mut self, state: u64) {
        // SAFETY: as above.
        unsafe { (self.f.set_rand)(state) }
    }

    /// newlib's `rand()` state.
    #[must_use]
    pub fn rand_state(&self) -> u64 {
        // SAFETY: as above.
        unsafe { (self.f.rand_state)() }
    }

    /// The firmware's `randint()`.
    pub fn randint(&mut self, min: i32, max: i32) -> i32 {
        // SAFETY: as above.
        unsafe { (self.f.randint)(min, max) }
    }

    /// `ease_*` from `doth/easing.h`, by `which`: 0 `distortion`, 1 `filter_fc`,
    /// 2 `probability_direction`,
    /// 3 `probability_gate`, 4 `probability_jump`, 5 `probability_retrig`, 6 `probability_tunnel`.
    #[must_use]
    pub fn ease(&self, which: u32, v: u16) -> u8 {
        // SAFETY: as above.
        unsafe { (self.f.ease)(which, v) }
    }

    /// `filter_lpf()` from `doth/filter.h` (shares the firmware's filter state).
    pub fn filter_lpf(&mut self, x: i32, f: i32, q: u8) -> u8 {
        // SAFETY: as above.
        unsafe { (self.f.filter_lpf)(x, f, q) }
    }

    /// `x1_f, x2_f, y1_f, y2_f`.
    #[must_use]
    pub fn filter_state(&self) -> [i32; 4] {
        let mut s = [0i32; 4];
        // SAFETY: writes exactly four values.
        unsafe { (self.f.filter_state)(s.as_mut_ptr()) };
        s
    }

    /// Firmware state, named by [`STATE_FIELDS`].
    ///
    /// # Panics
    /// If the library and [`STATE_FIELDS`] disagree on the number of values.
    #[must_use]
    pub fn state(&self) -> [u64; STATE_FIELDS.len()] {
        let mut s = [0u64; STATE_FIELDS.len()];
        // SAFETY: writes at most `cap` values.
        let n = unsafe { (self.f.state)(s.as_mut_ptr(), s.len() as u32) };
        assert_eq!(n as usize, STATE_FIELDS.len(), "STATE_FIELDS out of step");
        s
    }
}

impl Default for Oracle {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boots_and_idles_silently_without_a_bank() {
        let mut o = Oracle::new();
        o.boot();
        for t in 0..1000u32 {
            o.set_time_us(t * 8);
            assert_eq!(o.isr(), 128 * 8);
        }
    }

    #[test]
    fn copies_are_independent() {
        let mut a = Oracle::new();
        let mut b = Oracle::new();
        a.set_rand_state(5);
        assert_eq!(b.rand_state(), 1);
        let _ = a.randint(0, 10);
        let _ = b.randint(0, 10);
        assert_ne!(a.rand_state(), b.rand_state());
    }

    #[test]
    fn newlib_rand_sequence() {
        let mut o = Oracle::new();
        // newlib: next = next * 6364136223846793005 + 1; return (next >> 32) & 0x7fffffff.
        let mut next: u64 = 1;
        for _ in 0..100 {
            next = next.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let r = f64::from(((next >> 32) & 0x7fff_ffff) as u32);
            let expect = ((1.0 + 99.0) * r / 2_147_483_648.0) as i32;
            assert_eq!(o.randint(0, 99), expect);
        }
    }
}

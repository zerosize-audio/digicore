// Appended to the patched src/main.cpp so that it sees the firmware's file-scope state.
// The C ABI the Rust side loads.
#include <string.h>

#include "oracle_io.h"

#define ORACLE_API extern "C" __attribute__((visibility("default")))

ORACLE_API void oracle_init(void) { oracle_shim_init(); }

ORACLE_API void oracle_boot(void) {
  oracle_main();
  // Core 1 services USB MIDI; once mounted, note-ons from the ISR are forwarded.
  piko_runtime_service_usb_midi();
}

ORACLE_API uint16_t oracle_isr(void) {
  pwm_interrupt_handler();
  piko_runtime_service_usb_midi();
  return oracle_io.pwm_level;
}

ORACLE_API void oracle_loop_iter(void) {
  oracle_main();
  piko_runtime_service_usb_midi();
}

ORACLE_API void oracle_set_time_us(uint32_t t) { oracle_io.time_us = t; }
ORACLE_API void oracle_set_adc(uint32_t channel, uint16_t raw) {
  if (channel < 3) oracle_io.adc[channel] = raw;
}
ORACLE_API void oracle_set_buttons(uint8_t pressed) { oracle_io.buttons = pressed; }
ORACLE_API uint16_t oracle_pwm_level(void) { return oracle_io.pwm_level; }
ORACLE_API uint32_t oracle_gpio_out(void) { return oracle_io.gpio_out; }
ORACLE_API void oracle_rgb(uint8_t *out) {
  out[0] = oracle_io.rgb[0];
  out[1] = oracle_io.rgb[1];
  out[2] = oracle_io.rgb[2];
}
ORACLE_API uint32_t oracle_midi_take(uint8_t *out, uint32_t cap) {
  uint32_t n = oracle_io.midi_len < cap ? oracle_io.midi_len : cap;
  memcpy(out, oracle_io.midi, n);
  oracle_io.midi_len = 0;
  return n;
}
ORACLE_API uint32_t oracle_flash_writes(void) { return oracle_io.flash_writes; }
ORACLE_API void oracle_flash_write(uint32_t offset, const uint8_t *data, uint32_t len) {
  memcpy(oracle_flash + offset, data, len);
}
ORACLE_API void oracle_flash_read(uint32_t offset, uint8_t *out, uint32_t len) {
  memcpy(out, oracle_flash + offset, len);
}
ORACLE_API void oracle_bank_rescan(void) { piko_audio_bank_rescan(); }
ORACLE_API void oracle_clock_event(uint8_t type, uint32_t timestamp_us) {
  clock_event_queue.push({static_cast<piko::ClockEventType>(type), timestamp_us});
}
ORACLE_API void oracle_set_rand(uint64_t state) { oracle_set_rand_state(state); }
ORACLE_API uint64_t oracle_rand_state(void) { return oracle_get_rand_state(); }
ORACLE_API int oracle_randint(int min, int max) { return randint(min, max); }

ORACLE_API uint8_t oracle_ease(uint32_t which, uint16_t v) {
  switch (which) {
    case 0: return ease_distortion(v);
    case 1: return ease_filter_fc(v);
    case 2: return ease_probability_direction(v);
    case 3: return ease_probability_gate(v);
    case 4: return ease_probability_jump(v);
    case 5: return ease_probability_retrig(v);
    default: return ease_probability_tunnel(v);
  }
}

ORACLE_API uint8_t oracle_filter_lpf(int32_t x, int32_t f, uint8_t q) { return filter_lpf(x, f, q); }
ORACLE_API void oracle_filter_state(int32_t *out) {
  out[0] = x1_f;
  out[1] = x2_f;
  out[2] = y1_f;
  out[3] = y2_f;
}

// Firmware state for divergence reports. Keep in step with `STATE_FIELDS` on the Rust side.
ORACLE_API uint32_t oracle_state(uint64_t *o, uint32_t cap) {
  uint64_t v[] = {
      audio_now,
      playback_phase_q32,
      playback_increment_q32,
      playback_effective_increment_q32,
      pwm_carrier_hz,
      playback_target_bpm_x100,
      do_mute,
      do_mute_debounce,
      sample,
      sample_beats,
      sample_source_bpm,
      sample_frames_per_slice,
      sample_change,
      sample_add,
      sample_set,
      phase_sample[0],
      phase_sample[1],
      phase_retrig,
      phase_head,
      phase_xfade,
      select_beat,
      select_beat_freeze,
      static_cast<uint64_t>(direction[0]) | (static_cast<uint64_t>(direction[1]) << 1),
      distortion,
      volume_reduce,
      filter_fc,
      stretch_q8,
      timestretch_applied_q8,
      timestretch_phase_q32,
      timestretch_source_inc_q32,
      timestretch_audio_now,
      timestretch_active,
      timestretch_grains_initialized,
      do_lock_clock,
      bpm_set,
      internal_bpm_set,
      beat_num_total,
      beat_onset,
      beat_led,
      btn_reset,
      resume_transport_phase,
      probability_jump,
      probability_direction,
      probability_retrig,
      probability_gate,
      probability_tunnel,
      fx_retrig,
      btn_retrig,
      retrig_sel,
      retrig_count,
      retrig_max,
      retrig_filter,
      retrig_filter_change,
      static_cast<uint64_t>(static_cast<int64_t>(retrig_pitch_change)),
      retrig_volume_reduce,
      button_on,
      button_on2,
      noise_gate_val,
      noise_gate_thresh,
      noise_gate_thresh_use,
      noise_gate_fade,
      sequencer.IsPlaying(),
      sequencer.IsRecording(),
      sequencer.Last(),
      clock_sync.transportPhaseQ32(),
      clock_sync.targetBpmX100(),
      static_cast<uint64_t>(clock_sync.diagnostics().source),
      static_cast<uint64_t>(clock_sync.diagnostics().state),
      oracle_get_rand_state(),
      static_cast<uint64_t>(static_cast<uint32_t>(y1_f)),
  };
  const uint32_t n = sizeof(v) / sizeof(v[0]);
  for (uint32_t i = 0; i < n && i < cap; ++i) o[i] = v[i];
  return n;
}

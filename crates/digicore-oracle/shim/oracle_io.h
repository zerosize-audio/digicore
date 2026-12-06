// State of the oracle's virtual RP2040 pins and peripherals.
#pragma once

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct OracleIo {
  // Inputs.
  uint32_t time_us;
  uint16_t adc[3];
  uint32_t adc_selected;
  // Bit n set = pad n pressed (GPIO 4 + n reads low).
  uint8_t buttons;
  // Outputs.
  uint16_t pwm_level;
  uint32_t gpio_out;
  uint8_t rgb[3];
  uint32_t rgb_shows;
  uint32_t flash_writes;
  uint8_t midi[256];
  uint32_t midi_len;
} OracleIo;

extern OracleIo oracle_io;
void oracle_shim_init(void);
void oracle_set_rand_state(uint64_t state);
uint64_t oracle_get_rand_state(void);

#ifdef __cplusplus
}
#endif

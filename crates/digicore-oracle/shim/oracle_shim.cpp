// The oracle's virtual RP2040: the Pico SDK calls declared in oracle_pico.h read and write the
// global `oracle_io`. One copy of this shared object is one emulated box.
#include <string.h>

#include "doth/WS2812.hpp"
#include "doth/onewiremidi.h"
#include "oracle_io.h"
#include "oracle_pico.h"

#define ORACLE_FLASH_BYTES (16u * 1024u * 1024u)

extern "C" {

uint8_t oracle_flash[ORACLE_FLASH_BYTES];
OracleIo oracle_io;
struct oracle_pio oracle_pio0 = {0};
struct oracle_pio oracle_pio1 = {1};

static uint64_t newlib_next = 1;

int oracle_newlib_rand(void) {
  newlib_next = newlib_next * 6364136223846793005ull + 1u;
  return static_cast<int>((newlib_next >> 32) & 0x7fffffffu);
}

void oracle_shim_init(void) {
  memset(oracle_flash, 0xff, sizeof(oracle_flash));
  memset(&oracle_io, 0, sizeof(oracle_io));
  newlib_next = 1;
}

void oracle_set_rand_state(uint64_t state) { newlib_next = state; }
uint64_t oracle_get_rand_state(void) { return newlib_next; }

bool set_sys_clock_khz(uint32_t, bool) { return true; }
uint32_t clock_get_hz(enum clock_index) { return 248000000u; }

uint32_t time_us_32(void) { return oracle_io.time_us; }
absolute_time_t get_absolute_time(void) { return oracle_io.time_us; }
uint32_t to_ms_since_boot(absolute_time_t t) { return static_cast<uint32_t>(t / 1000u); }
absolute_time_t make_timeout_time_ms(uint32_t ms) {
  return static_cast<absolute_time_t>(oracle_io.time_us) + ms * 1000ull;
}
bool time_reached(absolute_time_t t) { return oracle_io.time_us >= t; }
void sleep_ms(uint32_t) {}
void sleep_us(uint64_t) {}

bool stdio_init_all(void) { return true; }
void multicore_launch_core1_with_stack(void (*)(void), uint32_t *, size_t) {}

uint32_t save_and_disable_interrupts(void) { return 0; }
void restore_interrupts(uint32_t) {}
void oracle_wfi(void) {}
void irq_set_priority(uint, uint8_t) {}
void irq_set_enabled(uint, bool) {}
void irq_set_exclusive_handler(uint, irq_handler_t) {}

void gpio_init(uint) {}
void gpio_set_dir(uint, bool) {}
void gpio_pull_up(uint) {}
void gpio_pull_down(uint) {}
void gpio_set_function(uint, enum gpio_function) {}
void gpio_put(uint gpio, bool value) {
  if (gpio >= 32) return;
  if (value) {
    oracle_io.gpio_out |= 1u << gpio;
  } else {
    oracle_io.gpio_out &= ~(1u << gpio);
  }
}
bool gpio_get(uint gpio) {
  // Buttons on GPIO 4-11 pull up and short to ground when pressed.
  if (gpio >= 4 && gpio <= 11) return ((oracle_io.buttons >> (gpio - 4)) & 1u) == 0;
  return false;
}
void gpio_set_irq_enabled(uint, uint32_t, bool) {}
void gpio_set_irq_enabled_with_callback(uint, uint32_t, bool, gpio_irq_callback_t) {}
void gpio_acknowledge_irq(uint, uint32_t) {}

void adc_init(void) {}
void adc_gpio_init(uint) {}
void adc_select_input(uint input) { oracle_io.adc_selected = input; }
uint16_t adc_read(void) {
  return oracle_io.adc_selected < 3 ? oracle_io.adc[oracle_io.adc_selected] : 0;
}

uint pwm_gpio_to_slice_num(uint gpio) { return (gpio >> 1u) & 7u; }
void pwm_clear_irq(uint) {}
void pwm_set_irq_enabled(uint, bool) {}
pwm_config pwm_get_default_config(void) { return pwm_config{0, 1u << 4, 0xffffu}; }
void pwm_config_set_clkdiv(pwm_config *c, float div) {
  c->div = static_cast<uint32_t>(div * 16.0f);
}
void pwm_config_set_wrap(pwm_config *c, uint16_t wrap) { c->top = wrap; }
void pwm_init(uint, pwm_config *, bool) {}
void pwm_set_gpio_level(uint gpio, uint16_t level) {
  if (gpio == 20) oracle_io.pwm_level = level;
}

void flash_range_erase(uint32_t flash_offs, size_t count) {
  if (flash_offs + count <= ORACLE_FLASH_BYTES) memset(oracle_flash + flash_offs, 0xff, count);
  oracle_io.flash_writes++;
}
void flash_range_program(uint32_t flash_offs, const uint8_t *data, size_t count) {
  if (flash_offs + count <= ORACLE_FLASH_BYTES) memcpy(oracle_flash + flash_offs, data, count);
  oracle_io.flash_writes++;
}
void flash_do_cmd(const uint8_t *, uint8_t *rxbuf, size_t count) {
  // No JEDEC answer: the bank code falls back to the compiled 16 MiB.
  memset(rxbuf, 0, count);
}

bool pio_sm_is_rx_fifo_empty(PIO, uint) { return true; }
uint32_t pio_sm_get(PIO, uint) { return 0; }
void pio_set_irq0_source_enabled(PIO, enum pio_interrupt_source, bool) {}
void pio_gpio_init(PIO, uint) {}
int pio_sm_set_consecutive_pindirs(PIO, uint, uint, uint, bool) { return 0; }

void tud_task(void) {}
bool tud_mounted(void) { return true; }
bool tud_suspended(void) { return false; }
uint32_t tud_midi_n_stream_write(uint8_t, uint8_t, const uint8_t *buffer, uint32_t bufsize) {
  for (uint32_t i = 0; i < bufsize; ++i) {
    if (oracle_io.midi_len < sizeof(oracle_io.midi)) {
      oracle_io.midi[oracle_io.midi_len++] = buffer[i];
    }
  }
  return bufsize;
}
}

static Onewiremidi oracle_onewiremidi;
Onewiremidi *Onewiremidi_new(PIO, uint, uint, void (*)(uint8_t, uint8_t), void (*)(uint8_t),
                             const void *, const void *, const void *, const void *) {
  return &oracle_onewiremidi;
}
uint8_t Onewiremidi_decode(uint32_t raw) { return static_cast<uint8_t>(raw); }
void Onewiremidi_set_enabled(Onewiremidi *midi, bool enabled) { midi->enabled = enabled; }
void Onewiremidi_receive_byte(Onewiremidi *, uint8_t, uint32_t) {}

// The sample manager (USB serial bank loader on core 1) is not part of the oracle.
void piko_sample_manager_set_ready() {}
void piko_sample_manager_core() {}

WS2812::WS2812(uint, uint, PIO, uint, DataFormat) {}
void WS2812::fill(uint32_t color) { color_ = color; }
void WS2812::show() {
  oracle_io.rgb[0] = static_cast<uint8_t>(color_ >> 16);
  oracle_io.rgb[1] = static_cast<uint8_t>(color_ >> 8);
  oracle_io.rgb[2] = static_cast<uint8_t>(color_);
  oracle_io.rgb_shows++;
}

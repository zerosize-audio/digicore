// Host stand-in for the parts of the Pico SDK (and TinyUSB) the firmware calls. Every hardware
// access becomes a read or write of `oracle_io` (oracle_shim.cpp); everything else is a no-op.
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef unsigned int uint;
typedef uint64_t absolute_time_t;

#define FLASH_PAGE_SIZE 256u
#define FLASH_SECTOR_SIZE 4096u

#define GPIO_IN false
#define GPIO_OUT true
#define GPIO_IRQ_EDGE_FALL 0x4u
#define GPIO_IRQ_EDGE_RISE 0x8u

enum gpio_function { GPIO_FUNC_PIO0 = 6, GPIO_FUNC_PIO1 = 7, GPIO_FUNC_PWM = 4, GPIO_FUNC_SIO = 5 };
enum clock_index { clk_sys = 5 };
enum irq_number { IO_IRQ_BANK0 = 13, PIO1_IRQ_0 = 9, PWM_IRQ_WRAP = 4 };

typedef void (*irq_handler_t)(void);
typedef void (*gpio_irq_callback_t)(uint gpio, uint32_t event_mask);

typedef struct {
  uint32_t csr;
  uint32_t div;
  uint32_t top;
} pwm_config;

struct oracle_pio {
  int index;
};
typedef struct oracle_pio *PIO;
extern struct oracle_pio oracle_pio0;
extern struct oracle_pio oracle_pio1;
#define pio0 (&oracle_pio0)
#define pio1 (&oracle_pio1)
enum pio_interrupt_source { pis_sm0_rx_fifo_not_empty = 0 };

// clocks
bool set_sys_clock_khz(uint32_t freq_khz, bool required);
uint32_t clock_get_hz(enum clock_index clk_index);

// time
uint32_t time_us_32(void);
absolute_time_t get_absolute_time(void);
uint32_t to_ms_since_boot(absolute_time_t t);
absolute_time_t make_timeout_time_ms(uint32_t ms);
bool time_reached(absolute_time_t t);
void sleep_ms(uint32_t ms);
void sleep_us(uint64_t us);

// stdio, multicore
bool stdio_init_all(void);
void multicore_launch_core1_with_stack(void (*entry)(void), uint32_t *stack_bottom,
                                       size_t stack_size_bytes);

// sync, irq
uint32_t save_and_disable_interrupts(void);
void restore_interrupts(uint32_t status);
// Clang on Apple silicon has a builtin __wfi; route the firmware's call to a stub instead.
void oracle_wfi(void);
#define __wfi oracle_wfi
void irq_set_priority(uint num, uint8_t hardware_priority);
void irq_set_enabled(uint num, bool enabled);
void irq_set_exclusive_handler(uint num, irq_handler_t handler);

// gpio
void gpio_init(uint gpio);
void gpio_set_dir(uint gpio, bool out);
void gpio_pull_up(uint gpio);
void gpio_pull_down(uint gpio);
void gpio_set_function(uint gpio, enum gpio_function fn);
void gpio_put(uint gpio, bool value);
bool gpio_get(uint gpio);
void gpio_set_irq_enabled(uint gpio, uint32_t event_mask, bool enabled);
void gpio_set_irq_enabled_with_callback(uint gpio, uint32_t event_mask, bool enabled,
                                        gpio_irq_callback_t callback);
void gpio_acknowledge_irq(uint gpio, uint32_t event_mask);

// adc
void adc_init(void);
void adc_gpio_init(uint gpio);
void adc_select_input(uint input);
uint16_t adc_read(void);

// pwm
uint pwm_gpio_to_slice_num(uint gpio);
void pwm_clear_irq(uint slice_num);
void pwm_set_irq_enabled(uint slice_num, bool enabled);
pwm_config pwm_get_default_config(void);
void pwm_config_set_clkdiv(pwm_config *c, float div);
void pwm_config_set_wrap(pwm_config *c, uint16_t wrap);
void pwm_init(uint slice_num, pwm_config *c, bool start);
void pwm_set_gpio_level(uint gpio, uint16_t level);

// flash
void flash_range_erase(uint32_t flash_offs, size_t count);
void flash_range_program(uint32_t flash_offs, const uint8_t *data, size_t count);
void flash_do_cmd(const uint8_t *txbuf, uint8_t *rxbuf, size_t count);

// pio
bool pio_sm_is_rx_fifo_empty(PIO pio, uint sm);
uint32_t pio_sm_get(PIO pio, uint sm);
void pio_set_irq0_source_enabled(PIO pio, enum pio_interrupt_source source, bool enabled);
void pio_gpio_init(PIO pio, uint pin);
int pio_sm_set_consecutive_pindirs(PIO pio, uint sm, uint pin_base, uint pin_count, bool is_out);

// TinyUSB device
void tud_task(void);
bool tud_mounted(void);
bool tud_suspended(void);
uint32_t tud_midi_n_stream_write(uint8_t itf, uint8_t cable_num, const uint8_t *buffer,
                                 uint32_t bufsize);

#ifdef __cplusplus
}
#endif

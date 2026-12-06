// Force-included before every firmware source.
#pragma once

#include <stdint.h>
#include <stdlib.h>

#ifdef __cplusplus
extern "C" {
#endif
// The emulated 16 MiB QSPI flash, memory-mapped at XIP_BASE on the RP2040.
extern uint8_t oracle_flash[];
// newlib's rand(), which the firmware links on the RP2040.
int oracle_newlib_rand(void);
#ifdef __cplusplus
}
#endif

#define XIP_BASE ((uintptr_t)oracle_flash)
#define PICO_DEFAULT_LED_PIN 25

#define rand oracle_newlib_rand
#undef RAND_MAX
#define RAND_MAX 0x7fffffff

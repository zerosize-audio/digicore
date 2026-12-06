// Oracle stand-in for the one-wire MIDI receiver, written from the calls in src/main.cpp. The
// firmware is built with MIDI_IN_ENABLED=0 and the oracle never feeds the PIO, so every function
// is inert.
#pragma once

#include "oracle_pico.h"

#define MIDI_TIMING_CLOCK 0xF8
#define MIDI_START 0xFA
#define MIDI_CONTINUE 0xFB
#define MIDI_STOP 0xFC

typedef struct Onewiremidi {
  bool enabled;
} Onewiremidi;

Onewiremidi *Onewiremidi_new(PIO pio, uint sm, uint pin, void (*note_on)(uint8_t, uint8_t),
                             void (*note_off)(uint8_t), const void *a, const void *b, const void *c,
                             const void *d);
uint8_t Onewiremidi_decode(uint32_t raw);
void Onewiremidi_set_enabled(Onewiremidi *midi, bool enabled);
void Onewiremidi_receive_byte(Onewiremidi *midi, uint8_t byte, uint32_t timestamp_us);

// Oracle stand-in for the RGB LED driver, written from the calls in src/main.cpp. `show()`
// publishes the colour last passed to `fill()` to `oracle_io.rgb`.
#pragma once

#include "oracle_pico.h"

class WS2812 {
 public:
  enum DataFormat { FORMAT_RGB = 0, FORMAT_GRB = 1, FORMAT_WRGB = 2 };

  WS2812(uint pin, uint length, PIO pio, uint sm, DataFormat format);

  // Packs a colour as 0x00RRGGBB.
  static uint32_t RGB(uint8_t red, uint8_t green, uint8_t blue) {
    return (static_cast<uint32_t>(red) << 16) | (static_cast<uint32_t>(green) << 8) | blue;
  }

  void fill(uint32_t color);
  void show();

 private:
  uint32_t color_ = 0;
};

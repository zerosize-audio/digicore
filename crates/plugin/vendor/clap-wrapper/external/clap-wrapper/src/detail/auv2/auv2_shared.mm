
#include <clap/ext/gui.h>
#include <cstdint>
#include <iostream>

#include <Cocoa/Cocoa.h>

namespace free_audio::auv2_wrapper
{
bool auv2shared_mm_request_resize(const clap_window_t* win, uint32_t w, uint32_t h)
{
  if (!win) return false;

  auto* nsv = (NSView*)win;
  [nsv setFrame:NSMakeRect(0, 0, w, h)];

  // digicore patch: the view has the size now. Upstream answered false, so the plugin took every
  // resize as refused and the editor kept its old size.
  return true;
}
}  // namespace free_audio::auv2_wrapper

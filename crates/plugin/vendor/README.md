# Vendored crates

Five crates are patched here through `[patch]` entries in `../Cargo.toml`. Each copy
is the upstream source at the revision in `Cargo.lock`, with `.git` and `.github` removed and the licence
files kept.

| Folder | Upstream | Revision |
| --- | --- | --- |
| `baseview` | [RustAudio/baseview](https://github.com/RustAudio/baseview) | `9a0b42c09d712777b2edb4c5e0cb6baf21e988f0` (also replaces `579130ec…`, used by nih-plug's standalone wrapper) |
| `clap-wrapper` | [blepfx/clap-wrapper-rs](https://github.com/blepfx/clap-wrapper-rs) 0.3.1 from crates.io, bundling [free-audio/clap-wrapper](https://github.com/free-audio/clap-wrapper) | crates.io `0.3.1`, without `external/vst3sdk` (only the AU wrapper is built) |
| `egui-baseview` | [BillyDM/egui-baseview](https://github.com/BillyDM/egui-baseview) | `ec70c3fe6b2f070dcacbc22924431edbe24bd1c0` |
| `nih_plug` | [robbert-vdh/nih-plug](https://github.com/robbert-vdh/nih-plug) (with `nih_plug_derive`) | `de421011f41a6d10fc8c7a6084e4f4dee0143683` |
| `nih_plug_egui` | [robbert-vdh/nih-plug](https://github.com/robbert-vdh/nih-plug) | `de421011f41a6d10fc8c7a6084e4f4dee0143683` |

## Why

On macOS, baseview made its own OpenGL context current and then cleared the current context after every
frame, and dropped the window's GL objects in whatever context happened to be current. Hosts that draw
their own UI with OpenGL on the same thread (VCV Rack, for one) lost their text and menus after the
plugin editor closed.

## Changes

Search for "Patched for digicore" to find them.

- `baseview/src/gl/macos.rs`: `make_current` saves the host's current CGL context and `make_not_current`
  restores it instead of clearing it. `Drop` restores it too if its own context is still current.
- `baseview/src/macos/window.rs`, `view.rs`: closing the window from the host now sends
  `WindowEvent::WillClose` before teardown (before, only the close button did).
- `baseview/src/macos/window.rs`: a window event that arrives while the handler is borrowed waits until
  that borrow ends, and a frame that arrives then is skipped. Both panicked, which ended the host: when
  something runs the run loop inside a frame, a file dialog opens there and takes the focus.
- `baseview/src/deferred.rs` (new), `win/window.rs`, `win/drop_target.rs`: the same on Windows. A VST3
  host is told of a parameter change while the editor draws, and it may dispatch the editor's own window
  messages before it returns; picking a preset, which sets many parameters in one frame, could then end
  the host. A window destroyed from inside a handler call leaks its state rather than freeing it under
  that call. VXT has the same guard.
- `baseview/src/gl/x11.rs`, `win.rs`: an sRGB-capable OpenGL framebuffer is preferred, not required.
  Where there is none (Xvfb, remote X, some VMs), baseview panicked on Linux, which takes the host
  down, and on Windows went on with an invalid pixel format. Nothing turns on sRGB output, so the
  editor draws the same either way.
- `baseview/src/gl/x11.rs`, `mod.rs`: X errors from `make_current`, `make_not_current` and
  `swap_buffers` no longer panic; `try_make_current` says whether the context became current.
  When a host destroys the parent window before the editor thread stops (pluginval does), every
  call fails, and the editor thread panicked.
- `baseview/src/gl/macos.rs`: a hardware OpenGL renderer is preferred, not required, so the editor
  opens on Macs without one (virtual machines, CI runners) with Apple's software renderer.
- `egui-baseview/src/window.rs`: on `WillClose`, destroys the renderer. A text field that just took
  focus takes the keyboard on macOS and Linux. The pointer is kept unzoomed, and kept after it leaves
  the window, so that a button released outside is still reported (the UI kit holds `PointerGone` back
  while a button is held).
- `egui-baseview/src/renderer/opengl/renderer.rs`: `Renderer::destroy` deletes the painter's GL objects
  in the window's own context, then restores the previous one.
  Drawing and `destroy` are skipped when that context can't be made current (the window is gone).
- `baseview/src/x11/window.rs`: `focus` and `has_focus` use the UI kit's `zerosize-x11` (branch `main`
  of [zerosize-audio/ui](https://github.com/zerosize-audio/ui), pinned by `../Cargo.lock`). Upstream
  left both unimplemented, so opening a text field on Linux panicked.
- `baseview/src/x11/window.rs`, `event_loop.rs`: closing the editor stops its thread and waits for it, with
  the UI kit's `zerosize_x11::WindowThread`. Upstream only asked it to stop, so it ran on after the host had
  destroyed the plugin, and could crash a host that then unloaded the plugin or opened another editor.
- `baseview/src/x11/keyboard.rs`: Alt, Num Lock and Meta are read from the X modifier masks (`MOD1`,
  `MOD2`, `MOD4`). Upstream read mouse button masks, so on Linux every release of the left button came
  with Alt held, and a double-click on a number field did not open it.
- `nih_plug_egui/src/lib.rs`: `EguiState::set_requested_size` is public, so the editor can ask the host
  for a new window size when the UI scale changes.
- `nih_plug_egui/Cargo.toml`: depends on `egui-baseview` without default features, so egui's bundled
  fonts (Ubuntu-Light, Hack, emoji fonts) stay out of the binary. The editor ships Geist only.
- `nih_plug/src/wrapper/clap/wrapper.rs`: after the host loads a saved state, the plugin asks the host to
  rescan parameter values (nih-plug already did this when the plugin changed its own state), and a state
  stream claiming more than 256 MiB is refused instead of allocated. Both were caught by `clap-validator`.
  The copy has no `[workspace]` or `[profile]` sections. `ext_params_flush` applies parameter values
  only, without borrowing the audio thread's note queue, so a host may flush from the main thread while
  audio runs (the patched AU wrapper below does).
- `clap-wrapper/external/clap-wrapper/src` (search for "digicore patch"), the Audio Unit wrapper:
  - stepped parameters get the boolean or indexed *unit*; upstream OR-ed the unit constants into the
    flags, so hosts showed every switch and menu as a 0..1 slider. Indexed parameters list their
    step names (`kAudioUnitProperty_ParameterValueStrings`).
  - values the host sets are clamped to the range, and rounded for stepped parameters.
  - the wrapper hands host parameter changes to the plugin with the next render call. Before saving
    state it now passes on any that no render has delivered yet, so a project saved while its track
    is not rendering keeps them. After loading state it reports the plugin's values to the host at
    once.
  - a resize request is answered with `true` once the view has its new size (`detail/auv2/auv2_shared.mm`).
    Upstream answered `false`, so the editor could not be resized in an AU host.

## egui 0.37

`egui-baseview` and `nih_plug_egui` are ported from egui 0.31 to 0.37:

- egui learns the modifier keys from `ModifiersChanged` events, which the window sends. It forgets them
  when the window loses focus, and so does the window. Cmd is the command key on macOS for mouse events
  too (it was Ctrl there).
- A frame is run with `Context::run_ui`, which repeats a discarded pass itself; the update callback
  takes `&mut egui::Ui`.
- `ViewportCommand::InnerSize` is in zoomed points, as egui counts it, and is scaled by the zoom factor.
  Only the frame's last one resizes the window.
- A frame with texture changes is painted even if no repaint is due, so that they are not lost.
- `egui-baseview`'s `wgpu` renderer and its examples are not built here and were not ported.

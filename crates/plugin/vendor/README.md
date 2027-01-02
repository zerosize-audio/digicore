# Vendored crates

Four crates are patched here through `[patch.crates-io]` entries in `../Cargo.toml`. Each copy is the upstream source
with the licence files kept.

| Folder | Upstream | Version |
| --- | --- | --- |
| `baseview` | [RustAudio/baseview](https://github.com/RustAudio/baseview), the copy in [zerosize-audio/ui](https://github.com/zerosize-audio/ui) | 0.4.2, the UI kit's commit `ccbc7fdbbfd43c7484f4cf423f9a7b945107891d` |
| `clap-wrapper` | [blepfx/clap-wrapper-rs](https://github.com/blepfx/clap-wrapper-rs), bundling [free-audio/clap-wrapper](https://github.com/free-audio/clap-wrapper) | 0.3.1, without `external/vst3sdk` (only the AU wrapper is built) |
| `egui-baseview` | [RustAudio/egui-baseview](https://github.com/RustAudio/egui-baseview) | 0.9.0, with VXT's changes, without examples |
| `nice-plug` | [RustAudio/nice-plug](https://codeberg.org/RustAudio/nice-plug) | 0.4.2 |

`nice-plug-egui`, `nice-plug-core` and `nice-plug-xtask` come from crates.io unchanged.

## Changes

### baseview

The UI kit's four changes are in `baseview/ZEROSIZE.md`. One is digicore's own (search for "Patched for digicore"):

- `src/platform/macos/gl.rs`: a hardware OpenGL renderer is preferred, not required, so the editor opens on Macs
  without one (virtual machines, CI runners) with Apple's software renderer.

When the UI kit's copy has this too, use that one and remove this folder.

### egui-baseview

`egui-baseview/README.md` lists all changes under "Local patch". The ones digicore depends on most:

- On macOS the OpenGL context that was current before a frame is current again after it, and after the window closes.
  The painter's objects are deleted in the window's own context. Hosts that draw their own UI with OpenGL on the same
  thread (VCV Rack, for one) otherwise lose their text and menus.
- Nothing is drawn or deleted when the window's context can't be made current: the host destroyed the window.
- An event or a frame that arrives inside another one does not panic, which would end the host. A file dialog opened
  in a frame brings such events, and so does a host that is told of a parameter change.
- A text field that just opened takes the keyboard. The pointer is kept unzoomed, and a button released outside the
  window is reported.
- The keys that play the pads are the editor's also while no text field is open (`Frame::set_played_keys`, digicore's).

### nice-plug

`nice-plug/README.md` lists the changes under "Local patch": a parameter flush from the main thread while audio runs
(the Audio Unit wrapper below does that), and a host that destroys the editor from inside a call into it.

### clap-wrapper

The Audio Unit wrapper in `clap-wrapper/external/clap-wrapper/src`. Search for "digicore patch" to find the changes:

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
- the view exists before the plugin makes its window (`detail/auv2/wrappedview.asinclude.mm`), as in clap-wrapper 0.18.
  The plugin may ask for a size while it does so. Upstream then set the size of a view that was not initialised yet,
  which raised an exception and ended the host.

Releases up to 0.18.0 don't pass on the waiting parameter changes before they save state, so this copy stays.

## What the earlier copies did

digicore used nih-plug and baseview 0.1 before, with more changes. These need no patch here any more:

- baseview 0.4: an OpenGL framebuffer without sRGB (the editor doesn't ask for one), X errors as results instead of
  panics, and the focus and the modifier keys on X11.
- The UI kit's baseview: closing the editor on Linux waits for its thread.
- nice-plug: after the host loads a saved state, it is asked to read the parameter values again, and a state stream
  that claims more than 256 MiB is refused.
- egui's bundled fonts (Ubuntu-Light, Hack, emoji fonts) stay out because nothing here turns on egui's `default_fonts`.
- The window size that the editor asks for is in `../src/ui/window.rs`.

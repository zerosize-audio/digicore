# Vendored crates

Four crates are patched here through `[patch]` entries in `../Cargo.toml`. Each copy
is the upstream source at the revision in `Cargo.lock`, with `.git` and `.github` removed and the licence
files kept.

| Folder | Upstream | Revision |
| --- | --- | --- |
| `baseview` | [RustAudio/baseview](https://github.com/RustAudio/baseview) | `9a0b42c09d712777b2edb4c5e0cb6baf21e988f0` (also replaces `579130ec…`, used by nih-plug's standalone wrapper) |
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
- `egui-baseview/src/window.rs`: on `WillClose`, destroys the renderer; also keeps the pointer while a
  drag leaves the window.
- `egui-baseview/src/renderer/opengl/renderer.rs`: `Renderer::destroy` deletes the painter's GL objects
  in the window's own context, then restores the previous one.
- `nih_plug_egui/src/lib.rs`: `EguiState::set_requested_size` is public, so the editor can ask the host
  for a new window size when the UI scale changes.
- `nih_plug_egui/Cargo.toml`: depends on `egui-baseview` without default features, so egui's bundled
  fonts (Ubuntu-Light, Hack, emoji fonts) stay out of the binary. The editor ships Geist only.
- `nih_plug/src/wrapper/clap/wrapper.rs`: after the host loads a saved state, the plugin asks the host to
  rescan parameter values (nih-plug already did this when the plugin changed its own state), and a state
  stream claiming more than 256 MiB is refused instead of allocated. Both were caught by `clap-validator`.
  The copy has no `[workspace]` or `[profile]` sections.

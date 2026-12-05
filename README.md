# Digicore

![The PLAY page](docs/media/play.png)

Digicore is a lo-fi break mangler for your DAW. It plays drum loops back through 8-bit, 24 kHz sample memory and chops, repeats, reverses, stretches and gates them in time with your song.

Under the hood it's a port of the open-source firmware of the [Pikocore](https://github.com/schollz/pikocore), a little RP2040 break machine by Zack Scholl. It isn't a lookalike: the firmware's own logic runs at the hardware's real timing, the PWM output and the analog stage after it are modelled, and the whole thing follows your host's tempo and bar position sample by sample. It comes as CLAP, VST3, an Audio Unit on macOS, and a standalone app.

> **Status: early.** The plugin builds, loads and installs on macOS, Windows and Linux, but the sound engine isn't connected yet: right now it plays silence. The screenshots on this page are the design the editor is being built to, not the current build. Watch the repo or check [Releases](../../releases) for the first playable version.

## Download

Each release has one zip per system:

| System | File | Put the plugins in |
| --- | --- | --- |
| macOS, Apple silicon or Intel | `Digicore-…-macOS.zip` | `~/Library/Audio/Plug-Ins/VST3`, `~/Library/Audio/Plug-Ins/CLAP` and `~/Library/Audio/Plug-Ins/Components` |
| Windows, 64-bit | `Digicore-…-Windows.zip` | `C:\Program Files\Common Files\VST3` and `C:\Program Files\Common Files\CLAP` |
| Linux, x86-64 | `Digicore-…-Linux.zip` | `~/.vst3` and `~/.clap` |

Every zip also has a standalone app, so you can try Digicore without a DAW.

The macOS build isn't notarized. If your DAW won't load it, clear the download flag once:

```sh
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/VST3/Digicore.vst3 ~/Library/Audio/Plug-Ins/CLAP/Digicore.clap ~/Library/Audio/Plug-Ins/Components/Digicore.component
```

Builds of every commit are attached to its run on the [Actions](../../actions) tab, if you want to try something newer than the last release.

## Get the hardware

Digicore exists because the Pikocore is a great little box. If you like how it sounds, get the real thing from Infinite Digits and support the person who wrote the firmware:

- [Pikocore, assembled](https://shop.infinitedigits.co/collections/pikocore)
- [Pikocore DIY kit](https://shop.infinitedigits.co/collections/pikocore-diy)
- [Pikocore circuit board](https://shop.infinitedigits.co/collections/pikocore-circuit-board), if you'd rather source the parts yourself

Digicore's sample banks use the hardware's bank format, so a bank you build in the plugin can go onto the box and back.

## What 1.0 will do

![The BANK page](docs/media/bank.png)

- **The whole firmware, not an approximation.** Eight selector positions with two functions each: sample select, break, filter, stretch, noise gate, jump, retrigger, tunnel, reverse, the step sequencer, save and load, volume and fold. The pad combos (lock clock, reset FX, start/stop) work as they do on the panel.
- **The sound of the box.** Audio leaves the RP2040 as 121 kHz PWM through an RC filter. Digicore runs at that carrier rate and models the filter and output coupling, so the grit, the jitter and the Filter/Vol knob behave like the hardware. A Clean mode skips the analog part if you only want the firmware's character.
- **In time with your song.** Slices land on your host's eighth notes and the loop re-anchors on the bar. With randomness locked to song position, the same section renders the same way every time, offline or in real time.
- **Pads and MIDI.** Click the pads, play them from a keyboard (notes 36, 38, 40, 41, 43, 45, 47, 48 by default), and get the firmware's slice notes back out as MIDI.
- **Bank editor.** Drop in WAV, AIFF, FLAC, MP3 or OGG files. They're converted the way the hardware loader does it, with tempo and beat count read from the file name (`bpm172_beats8`) or guessed from the length.

## Building

You need Rust 1.97 or newer. The plugin is its own Cargo workspace in `crates/plugin`:

```sh
cd crates/plugin
cargo test --workspace
cargo xtask bundle digicore-plugin --release
```

That writes `Digicore.vst3` and `Digicore.clap` to `crates/plugin/target/bundled/`, plus `Digicore.component` on macOS (use `bundle-universal` instead of `bundle` for an arm64 + x86-64 build). The standalone app is `crates/plugin/target/release/digicore-standalone`.

The core crates live in the root workspace; `cargo test --workspace` from the repository root runs their tests. On Linux you also need the X11, OpenGL, ALSA and JACK development headers; the CI workflow (`.github/workflows/build.yml`) lists the packages.

Releases are automatic: bump `version` in `crates/plugin/Cargo.toml` and push to `main`. CI builds all three systems, runs Apple's `auval` on the Audio Unit, tags `v<version>` and publishes the release. A push that doesn't change the version only builds.

## Contributing

Bug reports and pull requests are welcome. Before you open a PR, run `cargo fmt` and `cargo clippy` in both workspaces; CI checks both. If you have a Pikocore and can record it (a test tone at a few Filter/Vol positions, or a video of the selector LEDs timing out), that's the most useful contribution of all right now: it's what the analog model gets calibrated against.

Please don't contribute samples you didn't make yourself or that aren't public domain (CC0). That includes the Amen break and other sampled records, whatever licence an upload claims.

## License and credits

The plugin (`crates/plugin`) is GPL-3.0, because it exports VST3 through GPL-licensed bindings. The core crates are MIT or Apache-2.0, at your option. See [LICENSE-GPL-3.0](LICENSE-GPL-3.0), [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).

DSP and behaviour are based on the Pikocore firmware by Zack Scholl / Infinite Digits (MIT). Fonts: Geist and Geist Mono (SIL OFL 1.1). Plugin framework: [nih-plug](https://github.com/robbert-vdh/nih-plug). The details are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

Digicore is an independent project. It is not affiliated with or endorsed by Infinite Digits.

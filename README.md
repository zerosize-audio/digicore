# digicore

![The PLAY page](docs/media/play.png)

digicore is a lo-fi break mangler for your DAW. It plays drum loops back through 8-bit, 24 kHz sample memory and chops, repeats, reverses, stretches and gates them in time with your song.

Under the hood it's a port of the open-source firmware of the [Pikocore](https://github.com/schollz/pikocore), a little RP2040 break machine by Zack Scholl. It isn't a lookalike: the firmware's own logic runs at the hardware's real timing, the PWM output and the analog stage after it are modelled, and the whole thing follows your host's tempo and bar position sample by sample. It comes as CLAP, VST3, an Audio Unit on macOS, and a standalone app.

> **Status: 0.1.0, first playable release.** The engine, editor, bank editor and MIDI are all in. The analog stage is modelled from the circuit's likely values and hasn't been measured against a real unit yet, and there will be rough edges: please [report them](../../issues).

## Download

### With the Zerosize Audio manager

The [Zerosize Audio manager](https://github.com/zerosize-audio/manager) installs digicore
and keeps it up to date, along with the other zerosize-audio synths. Get it from its
[latest release](https://github.com/zerosize-audio/manager/releases/latest), open it and
click **INSTALL** on digicore. It puts the plugins in your per-user plugin folders, puts
the standalone app in the zerosize-audio data folder, and on macOS clears the quarantine
flag for you. The manager itself runs on macOS (Apple silicon), Windows and Linux; its
README covers the one-time warning each system shows when you first open it.

### By hand

Each release has one zip per system:

| System | File | Put the plugins in |
| --- | --- | --- |
| macOS, Apple silicon or Intel | `digicore-…-macOS.zip` | `~/Library/Audio/Plug-Ins/VST3`, `~/Library/Audio/Plug-Ins/CLAP` and `~/Library/Audio/Plug-Ins/Components` |
| Windows, 64-bit | `digicore-…-Windows.zip` | `C:\Program Files\Common Files\VST3` and `C:\Program Files\Common Files\CLAP` |
| Linux, x86-64 | `digicore-…-Linux.zip` | `~/.vst3` and `~/.clap` |

Every zip also has a standalone app, so you can try digicore without a DAW.

The macOS build isn't notarized. If your DAW won't load it, clear the download flag once:

```sh
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/VST3/digicore.vst3 ~/Library/Audio/Plug-Ins/CLAP/digicore.clap ~/Library/Audio/Plug-Ins/Components/digicore.component
```

Builds of every commit are attached to its run on the [Actions](../../actions) tab, if you want to try something newer than the last release.

## Get the hardware

digicore exists because the Pikocore is a great little box. If you like how it sounds, get the real thing from Infinite Digits and support the person who wrote the firmware:

- [Pikocore, assembled](https://shop.infinitedigits.co/collections/pikocore)
- [Pikocore DIY kit](https://shop.infinitedigits.co/collections/pikocore-diy)
- [Pikocore circuit board](https://shop.infinitedigits.co/collections/pikocore-circuit-board), if you'd rather source the parts yourself

digicore's sample banks use the hardware's bank format, so a bank you build in the plugin can go onto the box and back.

## What it does

![The BANK page](docs/media/bank.png)

- **The whole firmware, not an approximation.** Eight selector positions with two functions each: sample select, break, filter, stretch, noise gate, jump, retrigger, tunnel, reverse, the step sequencer, save and load, volume and fold. The pad combos (lock clock, reset FX, start/stop) work as they do on the panel. The Rust port is checked against the original C++ firmware, compiled on the build machine, sample for sample over millions of ticks.
- **The sound of the box.** Audio leaves the RP2040 as 121 kHz PWM through an RC filter. digicore runs at that carrier rate and models the filter and output coupling, so the grit and the Filter/Vol knob behave like the hardware. A Clean mode skips the analog part if you only want the firmware's character.
- **In time with your song.** Slices land on your host's eighth notes and the loop re-anchors every bar (or every 2 or 4 bars, or only at start). With randomness locked to song position, the same section renders the same way every time, offline or in real time. When the transport stops, digicore mutes or keeps running, your choice.
- **Pads and MIDI.** Click the pads, use keys 1–8 (or A S D F G H J K), or play them from a keyboard: notes 36, 38, 40, 41, 43, 45, 47, 48 by default, all remappable. The firmware's slice notes come back out as MIDI, and the trigger output can be sent as a note too.
- **Bank editor.** Drop in WAV, AIFF, FLAC, MP3 or OGG files. They're converted the way the hardware loader does it, with tempo and beat count read from the file name (`bpm172_beats8`) or guessed from the length. Crop, rename, reorder, preview. Banks save as `.dcbank` files or export as a hardware `.bin`, and the bank you build is saved with your project. A factory bank of ten original synthesised breaks is there to start with.

### MIDI CC

Every panel control is a host parameter you can automate. They also answer to MIDI CC on any channel; change or learn the numbers on the SETUP page:

| Control | CC |
| --- | --- |
| Selector | 20 |
| Function A | 21 |
| Function B | 22 |
| Filter / Vol | 23 |
| Pads 1–8 | 24–31 (value 64 and up = pressed) |
| Output | 7 |

A CC takes over its control until the parameter moves again (automation or the mouse), so whichever touched it last wins. While the plugin window is open, CC moves of the selector, knobs and output are written to their parameters, so the panel follows your controller and the host can record them as automation. Pads played by CC act like notes and are not written.

![The SETUP page](docs/media/setup.png)

### XMOD

The XMOD page connects digicore to every other synth with [XMOD](https://github.com/zerosize-audio/mod) that runs on the same computer, also in another DAW, and to other instances of digicore. It shows them all, with everything that each one sends and takes.

Press **+ ROUTE** to connect a source to a destination. What arrives is added where the firmware reads a value. The knobs, the saved settings and the bank know nothing of it, and without routes the sound is the same to the last bit.

- **digicore sends** its slices as notes, the trigger output, the gate, retriggers, which slice plays, and how far the head is in the slice and in the loop. A break can play another synth, or move its filter in time with the drums.
- **digicore takes** speed, scratch, slice, sample, stretch, filter, fold, volume, gate length and the five chances (jump, retrig, gate, reverse, tunnel), and outside the firmware the Filter/Vol pot and the output. It takes notes too, which hold the pads like notes from your DAW.
- **digicore doesn't take** the selector and its two knobs, because they mean something else in each position and what they set is saved. Each of their meanings is a destination instead.

Most of the firmware's own values move in steps, as they do under its knobs. Slice and sample change when the next slice starts.

Routes are saved with the project. Four macros, which your DAW can automate, are sources for all synths.

While a route moves digicore, it adds a little latency, a host buffer and 4 ms, and reports it to your DAW, so notes, slices and modulation are all on time when the song plays. Played live, it answers that much later. Without such a route nothing changes. Routes in a loop, such as two synths that move each other, stay about a buffer late, and the page shows it. Logic Pro and GarageBand may need the plugin reloaded after the first route is added or the last one removed.

## Building

You need Rust 1.97 or newer. The plugin is its own Cargo workspace in `crates/plugin`:

```sh
cd crates/plugin
cargo test --workspace
cargo xtask bundle digicore-plugin --release
```

That writes `digicore.vst3` and `digicore.clap` to `crates/plugin/target/bundled/`, plus `digicore.component` on macOS (use `bundle-universal` instead of `bundle` for an arm64 + x86-64 build). The standalone app is `crates/plugin/target/release/digicore-standalone`.

The core crates live in the root workspace; `cargo test --workspace` from the repository root runs their tests. On macOS and Linux that includes the equivalence tests, which compile the original firmware (vendored in `third_party/pikocore-fw`, MIT) with the system C++ compiler and compare it with the Rust port. On Linux you also need the X11, OpenGL, ALSA and JACK development headers; the CI workflow (`.github/workflows/build.yml`) lists the packages.

Releases are automatic: bump `version` in `crates/plugin/Cargo.toml` and push to `main`. CI builds all three systems, runs Apple's `auval` on the Audio Unit, tags `v<version>` and publishes the release. A push that doesn't change the version only builds.

## Contributing

Bug reports and pull requests are welcome. Before you open a PR, run `cargo fmt` and `cargo clippy` in both workspaces; CI checks both. If you have a Pikocore and can record it (a test tone at a few Filter/Vol positions, or a video of the selector LEDs timing out), that's the most useful contribution of all right now: it's what the analog model gets calibrated against.

Please don't contribute samples you didn't make yourself or that aren't public domain (CC0). That includes the Amen break and other sampled records, whatever licence an upload claims.

## License and credits

The plugin (`crates/plugin`) is GPL-3.0, because it exports VST3 through GPL-licensed bindings. The core crates are MIT or Apache-2.0, at your option. See [LICENSE-GPL-3.0](LICENSE-GPL-3.0), [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).

DSP and behaviour are based on the Pikocore firmware by Zack Scholl / Infinite Digits (MIT). Fonts: Geist and Geist Mono (SIL OFL 1.1). Plugin framework: [nih-plug](https://github.com/robbert-vdh/nih-plug). Editor controls: [zerosize-ui](https://github.com/zerosize-audio/ui). The details are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

digicore is an independent project. It is not affiliated with or endorsed by Infinite Digits.

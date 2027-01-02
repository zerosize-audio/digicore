# Third-party notices

digicore includes or is built from the following third-party work.

## Pikocore firmware

digicore's sound engine is a Rust port of the Pikocore firmware by Zack Scholl / Infinite Digits,
<https://github.com/schollz/pikocore>, used under the MIT licence:

```text
MIT License

Copyright (c) 2023 Zack Scholl

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Geist and Geist Mono

The editor's fonts, by Vercel, under the SIL Open Font License 1.1, embedded unmodified through
zerosize-ui (below). The full text is in
[`crates/plugin/assets/fonts/OFL-Geist.txt`](crates/plugin/assets/fonts/OFL-Geist.txt) and ships with every release.
egui's own bundled fonts are not included in the build.

## Libraries

| Library | Licence | Notes |
| --- | --- | --- |
| [nih-plug](https://github.com/robbert-vdh/nih-plug) | ISC | Plugin framework and `nih_plug_egui` (patched copies in `crates/plugin/vendor/nih_plug` and `crates/plugin/vendor/nih_plug_egui`) |
| [vst3-sys](https://github.com/RustAudio/vst3-sys) | GPL-3.0 | VST3 bindings, used through nih-plug; the reason the plugin crate is GPL-3.0 |
| [clap-wrapper](https://crates.io/crates/clap-wrapper) | MIT OR Apache-2.0 | Audio Unit (v2) export on macOS; patched copy in `crates/plugin/vendor/clap-wrapper`. It bundles [free-audio/clap-wrapper](https://github.com/free-audio/clap-wrapper) (MIT), Apple's [AudioUnitSDK](https://github.com/apple/AudioUnitSDK) (Apache-2.0), [CLAP](https://github.com/free-audio/clap) (MIT), [ghc::filesystem](https://github.com/gulrak/filesystem) (MIT), [{fmt}](https://github.com/fmtlib/fmt) (MIT) and a PreSonus extension header (public domain); their licence files are kept in the copy |
| [baseview](https://github.com/RustAudio/baseview) | MIT OR Apache-2.0 | Patched copy in `crates/plugin/vendor/baseview` |
| [egui-baseview](https://github.com/BillyDM/egui-baseview) | MIT | Patched copy in `crates/plugin/vendor/egui-baseview` |
| [egui](https://github.com/emilk/egui) | MIT OR Apache-2.0 | Immediate-mode GUI |
| [zerosize-ui](https://github.com/zerosize-audio/ui) | MIT OR Apache-2.0 | The editor's controls and type (Zerosize Audio's control kit for egui) |
| [zerosize-xmod](https://github.com/zerosize-audio/mod) | MIT OR Apache-2.0 | The XMOD page and the routes between synths |
| [iceoryx2](https://github.com/eclipse-iceoryx/iceoryx2) | MIT OR Apache-2.0 | Shared memory between synths, used through zerosize-xmod |
| [Symphonia](https://github.com/pdeljanov/Symphonia) | MPL-2.0 | Audio file decoding for sample import, used unmodified; source at the link |
| [zstd](https://github.com/gyscos/zstd-rs) | MIT (libzstd: BSD-3-Clause) | Compresses the bank saved with a project |
| [rfd](https://github.com/PolyMeilex/rfd) | MIT | File dialogs |

Every other Rust dependency and its licence is listed in the two `Cargo.lock` files; `cargo about`
or `cargo license` produce the full list.

## Trademarks

Pikocore and Infinite Digits are names of their respective owners. digicore is an independent
project and is not affiliated with or endorsed by them.

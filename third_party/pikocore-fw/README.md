# pikocore firmware (vendored subset)

Upstream: https://github.com/schollz/pikocore at commit
`1af735ed294ac50db24c54e7f5e26601e3dc3aa5`. Copyright (c) 2023 Zack Scholl, MIT licence (see
`LICENSE`).

Only the MIT files needed to build the firmware on the host as a test oracle
(`crates/digicore-oracle`) are copied here, unmodified. `doth/WS2812.*`, `doth/onewiremidi.h`, the
TinyUSB descriptors, the sample manager implementation and everything under `audio2h/` are
deliberately left out; the oracle supplies its own stand-ins for the parts of them that
`src/main.cpp` calls.

//! Standalone host, for testing without a DAW.
//!
//! `cargo run --release --bin digicore-standalone -- --help`

use digicore_plugin::Digicore;
use nih_plug::prelude::*;

fn main() {
    nih_export_standalone::<Digicore>();
}

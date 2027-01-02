//! Standalone host, for testing without a DAW.
//!
//! `cargo run --release --bin digicore-standalone -- --help`

use digicore_plugin::Digicore;
use nice_plug::prelude::*;

fn main() {
    nice_export_standalone::<Digicore>();
}

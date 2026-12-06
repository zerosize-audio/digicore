//! Test oracle: the upstream Pikocore firmware (vendored in `third_party/pikocore-fw`) compiled
//! for the host against a stand-in Pico SDK, so that the Rust port can be checked against the
//! real C++ tick by tick.
//!
//! Each [`Oracle`] loads a private copy of the firmware library, so oracles are independent of
//! each other and can run in parallel test threads. Available on Unix (Linux, macOS) only; on
//! other targets this crate is empty.

#[cfg(oracle)]
mod imp;

#[cfg(oracle)]
pub use imp::*;

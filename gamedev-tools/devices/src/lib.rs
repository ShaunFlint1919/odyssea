//! gdt-devices: input, controller, haptics, mobile and XR tooling for game development.
//!
//! Every tool keeps its core algorithm in a library module so it can be unit
//! tested; the binaries in `src/bin/` are thin clap front-ends.

pub mod cli;
pub mod comfort;
pub mod deadzone;
pub mod error;
pub mod gestures;
pub mod guardian;
pub mod gyro;
pub mod haptics;
pub mod io;
pub mod latency;
pub mod remap;
pub mod rng;
pub mod safearea;
pub mod stats;
pub mod thermal;

pub use error::{DevError, Result};

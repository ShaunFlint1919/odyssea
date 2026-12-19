//! `gdt-vfx`: shared core for the VFX / particles / camera & cinematics tools.
//!
//! Every tool binary in `src/bin/` is a thin clap front-end over one of the
//! modules below. All algorithms are deterministic: randomness comes from
//! [`rng::Rng`] seeded explicitly, and simulations use fixed timesteps.

pub mod budget;
pub mod curve;
pub mod effect;
pub mod error;
pub mod flipbook;
pub mod gradient;
pub mod img;
pub mod lens;
pub mod math;
pub mod noise;
pub mod noisetex;
pub mod overdraw;
pub mod particles;
pub mod rail;
pub mod rng;
pub mod shake;
pub mod timeline;
pub mod trail;

pub use error::{Result, VfxError};

/// Process exit code: success.
pub const EXIT_OK: u8 = 0;
/// Process exit code: a check or budget failed.
pub const EXIT_CHECK_FAILED: u8 = 1;
/// Process exit code: usage or I/O error.
pub const EXIT_USAGE: u8 = 2;

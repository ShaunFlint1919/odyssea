//! gdt-build: build, release, platform and patching tools for game development.
//!
//! Each tool lives in its own module; the binaries in `src/bin/` are thin
//! clap front-ends over these modules.

pub mod cachekey;
pub mod cert;
pub mod changelog;
pub mod common;
pub mod deps;
pub mod modcheck;
pub mod patch;
pub mod savemig;
pub mod sizetrend;
pub mod storemeta;
pub mod symbolize;

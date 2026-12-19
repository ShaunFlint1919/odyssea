//! gdt-physics: genre-agnostic physics command-line tools for game development.
//!
//! Each module backs one `phys-*` binary; `common` holds shared math, OBJ I/O,
//! the seeded RNG, hashing and diagnostics.

pub mod ballistics;
pub mod broadphase;
pub mod buoyancy;
pub mod ccd;
pub mod common;
pub mod hull;
pub mod materials;
pub mod ragdoll;
pub mod sim2d;
pub mod stability;
pub mod suspension;

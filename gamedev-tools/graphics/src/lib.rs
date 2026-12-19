//! `gdt-graphics`: rendering / graphics tooling for game development.
//!
//! Each tool lives in its own module; the binaries in `src/bin/` are thin
//! clap front-ends over these modules. Shared helpers (errors, RNG, PNG and
//! OBJ IO, colour-space math) live in [`common`].

pub mod common;
pub mod gpu_budget;
pub mod lod;
pub mod lut;
pub mod mipgen;
pub mod normal_bake;
pub mod palette;
pub mod sdf;
pub mod shader_lint;
pub mod sprite_pack;
pub mod uv_check;

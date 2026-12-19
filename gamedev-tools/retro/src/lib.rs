//! `gdt-retro`: tools for making new games under 8/16-bit-style hardware
//! constraints (tile budgets, sub-palettes, sprites per scanline, banked
//! memory, chip-style audio, cycle budgets, bitmap fonts, CRT previews).
//!
//! Each tool lives in its own module; the binaries in `src/bin/` are thin
//! clap front-ends. Shared helpers (errors, RNG, PNG and WAV IO, exit codes)
//! live in [`common`].

pub mod bank_plan;
pub mod common;
pub mod compress;
pub mod crt;
pub mod cycles;
pub mod font;
pub mod palette_fit;
pub mod sfx;
pub mod sprites;
pub mod synth;
pub mod tiles;
pub mod tracker;

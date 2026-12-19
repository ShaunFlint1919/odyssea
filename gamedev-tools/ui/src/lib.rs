//! gdt-ui: UI / UX / localization / accessibility tools for game development.
//!
//! Each module holds the core logic of one command-line tool; the binaries in
//! `src/bin/` are thin clap front-ends over these modules.

pub mod bindings;
pub mod common;
pub mod contrast;
pub mod flow;
pub mod font;
pub mod glyphs;
pub mod icu;
pub mod loc_check;
pub mod pseudo_loc;
pub mod subtitles;
pub mod text_fit;
pub mod tokens;

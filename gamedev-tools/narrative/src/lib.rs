//! gdt-narrative: command-line tools for story, adventure, visual-novel and RPG content.
//!
//! Each tool has its core logic in a module here; the binaries in `src/bin/`
//! are thin clap front-ends.

pub mod combat;
pub mod common;
pub mod crafting;
pub mod curves;
pub mod items;
pub mod lore;
pub mod play;
pub mod quests;
pub mod save;
pub mod script;
pub mod vo;

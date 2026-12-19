//! gdt-procgen: procedural content generation (non-terrain) for games.
//!
//! Every generator is driven by [`rng::Rng`], a tiny deterministic PRNG, so the
//! same seed always yields byte-identical output.

pub mod cli;
pub mod conlang;
pub mod error;
pub mod fx;
pub mod grammar;
pub mod items;
pub mod lsystem;
pub mod markov;
pub mod music;
pub mod nonogram;
pub mod npc;
pub mod palette;
pub mod quests;
pub mod rng;
pub mod sprite;
pub mod text;
pub mod variety;

pub use error::{Error, Result};

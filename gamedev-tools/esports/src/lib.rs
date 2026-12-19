//! gdt-esports: library behind the `esp-*` command-line tools.
//!
//! Every tool is a thin binary in `src/bin/` over one module here, so the
//! algorithms are unit-tested and reusable.

pub mod bracket;
pub mod common;
pub mod ladder;
pub mod rating;
pub mod replay;
pub mod roundrobin;
pub mod schedule;
pub mod seeding;
pub mod spectator;
pub mod stats;
pub mod swiss;

//! gdt-engine: engine-core / runtime-systems benchmarking and analysis library.
//!
//! Each module backs one `eng-*` command-line tool; `common` holds the shared
//! benchmark harness, deterministic RNG and report/exit-code plumbing.
//! Everything is safe Rust: performance comes from data layout (SoA columns,
//! CSR adjacency, preallocated arenas), not `unsafe`.

pub mod alloc;
pub mod common;
pub mod ecs;
pub mod eventbus;
pub mod hash;
pub mod hotreload;
pub mod intern;
pub mod jobs;
pub mod mathk;
pub mod profile;
pub mod serialize;
pub mod spatial;

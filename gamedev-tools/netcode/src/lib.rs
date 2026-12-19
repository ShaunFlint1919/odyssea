//! gdt-netcode: offline simulators and checkers for multiplayer netcode.
//!
//! Every tool lives in its own module; `common` holds the shared seeded RNG,
//! bit-level writer/reader and the simulated network link used by the
//! virtual-clock simulations.

pub mod budget;
pub mod clock;
pub mod common;
pub mod delta;
pub mod fuzz;
pub mod lagcomp;
pub mod lockstep;
pub mod regions;
pub mod relevancy;
pub mod reliable;
pub mod rollback;

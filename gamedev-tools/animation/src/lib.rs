//! gdt-animation: genre-agnostic animation tooling for game development.
//!
//! Each command-line tool in `src/bin/` is a thin wrapper around one module
//! here; shared math, RNG, error and report types live in [`common`].

// Negated float comparisons (`!(x > 0.0)`) are deliberate: they also
// reject NaN, which is exactly what input validation needs.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

pub mod blendspace;
pub mod bvh;
pub mod common;
pub mod compress;
pub mod events;
pub mod fsm;
pub mod ik;
pub mod retarget;
pub mod root_motion;
pub mod sprite;
pub mod tween;

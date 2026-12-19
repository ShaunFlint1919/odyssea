//! gdt-qa: QA / testing tools for game development.
//!
//! Each tool has its core logic in a module here; the binaries in `src/bin/`
//! are thin CLI wrappers.

pub mod common;
pub mod config_fuzz;
pub mod crash_dedup;
pub mod flaky;
pub mod heatmap;
pub mod input_fuzz;
pub mod perf_regress;
pub mod progression;
pub mod screenshot_diff;
pub mod soak;
pub mod testplan;

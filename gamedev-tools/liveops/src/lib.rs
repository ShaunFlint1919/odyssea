//! gdt-liveops: analytics, live-ops, game-economy and monetization tooling.
//!
//! Each tool lives in its own module and is driven by a thin binary in
//! `src/bin/ops-*.rs`. Library code reports errors through [`common::Error`]
//! (thiserror); binaries use `anyhow` and the shared exit-code convention in [`cli`].

pub mod abtest;
pub mod calendar;
pub mod cli;
pub mod common;
pub mod economy;
pub mod events;
pub mod funnel;
pub mod leaderboard;
pub mod loot;
pub mod pricing;
pub mod remote_config;
pub mod retention;

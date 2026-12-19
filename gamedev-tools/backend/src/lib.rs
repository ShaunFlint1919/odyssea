//! gdt-backend: game backend services tooling — inventory, cloud saves,
//! leaderboards, rate limiting, fleet autoscaling, sessions, schema migrations,
//! sharding, exactly-once grants and load testing.
//!
//! Each tool is a library module driven by a thin binary in `src/bin/be-*.rs`.
//! Library errors use [`common::Error`] (thiserror); binaries use `anyhow` and
//! the exit-code convention in [`cli`].

pub mod cli;
pub mod cloudsave;
pub mod common;
pub mod fleet;
pub mod idempotency;
pub mod inventory;
pub mod leaderboard;
pub mod loadtest;
pub mod ratelimit;
pub mod receipts;
pub mod rng;
pub mod schema_migrate;
pub mod sessions;
pub mod shard;

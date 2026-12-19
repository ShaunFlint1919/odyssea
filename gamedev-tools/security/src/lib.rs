//! gdt-security: genre-agnostic game security, anti-cheat and fair-play
//! tooling for a game's own servers and data (library half of the `sec-*`
//! binaries). Everything here is defensive: detection, validation, hardening.
#![forbid(unsafe_code)]

pub mod aim;
pub mod collusion;
pub mod common;
pub mod economy;
pub mod harden;
pub mod inputval;
pub mod integrity;
pub mod ratelimit;
pub mod save;
pub mod speed;
pub mod triage;

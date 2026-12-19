//! `rc_core` — the single source of truth shared by the game client, the
//! authoritative server, and every tool in the RC Dev & Live-Ops Toolkit.
//!
//! Design rules for everything in this crate:
//! * **Deterministic.** All simulation math is Q16.16 fixed point ([`Fx`]) and
//!   integer angles ([`Ang`]). No floats, no platform `libm`, no unseeded
//!   randomness inside a tick. Floats only appear at authoring/compile time.
//! * **Allocation-free hot paths.** [`physics::Simulation::step`] never
//!   allocates; events are returned in a fixed-size [`physics::StepEvents`].
//! * **Versioned binary formats.** Every on-disk format has a magic, a version,
//!   and a CRC32 footer, read/written through [`binio`].

pub mod binio;
pub mod bot;
pub mod diag;
pub mod fixed;
pub mod hash;
pub mod input;
pub mod math;
pub mod physics;
pub mod rng;
pub mod rules;
pub mod track;
pub mod vehicle;

pub use fixed::{Ang, Fx};
pub use input::ControlInput;
pub use math::V2;
pub use physics::{CarState, Simulation, StepEvents, VehicleParams};
pub use track::{Surface, Track, TrackKind};
pub use vehicle::{PickupKind, TuningFile, VehicleClass, VehicleStats};

/// Fixed simulation rate shared by client prediction, server, and verifier.
pub const TICK_RATE: u16 = 60;

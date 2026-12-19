//! Matchmaking & room lobby coordination.
//!
//! * [`matcher`] — pure rating-window bucketing (unit-tested, no I/O).
//! * [`coordinator`] — player sessions, rooms, ready checks, countdowns,
//!   reconnect grace; driven by an explicit millisecond clock.
//! * [`server`] — tokio TCP/JSON-lines front end: one actor task owns the
//!   coordinator, connection tasks only parse/serialize.
//! * [`sim`] — offline population simulator for tuning matchmaking rules.

pub mod coordinator;
pub mod matcher;
pub mod server;
pub mod sim;

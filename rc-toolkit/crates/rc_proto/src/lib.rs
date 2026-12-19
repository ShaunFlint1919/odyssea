//! `rc_proto` — every byte that crosses a process boundary.
//!
//! * [`packet`]: UDP game packets (input frames, world snapshots, ping).
//! * [`replay`]: human-readable JSON replays with integrity claims.
//! * [`ghost`]: compact compressed ghost streams for time trials/rivals.
//! * [`perf`]: telemetry samples emitted by the client.
//! * [`lobby`]: JSON-lines matchmaking/lobby protocol.

pub mod ghost;
pub mod lobby;
pub mod packet;
pub mod perf;
pub mod replay;

pub use packet::{CarSnapshot, Packet, PacketKind, ProtoError, WorldSnapshot};
pub use replay::{ClaimedSample, Claims, Replay};

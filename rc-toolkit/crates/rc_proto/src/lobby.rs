//! Matchmaking/lobby protocol: newline-delimited JSON over TCP.
//!
//! ```text
//! C: {"type":"hello","player_id":"p1"}
//! S: {"type":"welcome","player_id":"p1","token":"9f..","resumed":false,"location":"idle"}
//! C: {"type":"queue","rating":1500,"class":"pro","mode":"race"}
//! S: {"type":"queued","mode":"race","class":"pro","queue_size":3}
//! S: {"type":"room_joined","room_id":1,...}
//! C: {"type":"ready","ready":true}
//! S: {"type":"countdown_started","room_id":1,"seconds":5}
//! S: {"type":"match_start","room_id":1,"instance":"10.0.0.5:7777"}
//! ```
//! Reconnect: send `hello` with the previously issued `token` within the
//! grace period to resume your queue/lobby position.

use rc_core::VehicleClass;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum GameMode {
    Race,
    Elimination,
    TimeTrialRivals,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlayerLocation {
    Idle,
    Queued,
    InRoom { room_id: u64 },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RoomMember {
    pub player_id: String,
    pub rating: u32,
    pub ready: bool,
    pub connected: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientMsg {
    Hello {
        player_id: String,
        #[serde(default)]
        token: Option<String>,
    },
    Queue {
        rating: u32,
        class: VehicleClass,
        mode: GameMode,
    },
    CancelQueue,
    Ready {
        ready: bool,
    },
    Leave,
    Ping,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome {
        player_id: String,
        token: String,
        resumed: bool,
        location: PlayerLocation,
    },
    Queued {
        mode: GameMode,
        class: VehicleClass,
        queue_size: usize,
    },
    QueueCancelled,
    RoomJoined {
        room_id: u64,
        mode: GameMode,
        class: VehicleClass,
        members: Vec<RoomMember>,
        ready_timeout_s: u32,
    },
    RoomUpdate {
        room_id: u64,
        members: Vec<RoomMember>,
    },
    CountdownStarted {
        room_id: u64,
        seconds: u32,
    },
    CountdownCancelled {
        room_id: u64,
        reason: String,
    },
    MatchStart {
        room_id: u64,
        instance: String,
    },
    ReturnedToQueue {
        reason: String,
    },
    Removed {
        reason: String,
    },
    Error {
        code: String,
        message: String,
    },
    Pong,
}

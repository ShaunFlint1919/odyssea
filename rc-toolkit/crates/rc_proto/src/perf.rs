//! Client performance telemetry, one JSON object per frame (JSON Lines).
//!
//! Kept deliberately flat and small so the client can emit it every frame
//! over UDP or into a local file with negligible overhead.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PoolStat {
    pub used: u32,
    pub cap: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct PerfSample {
    /// Session identifier (device + run); lets one collector ingest many clients.
    #[serde(default)]
    pub session: String,
    pub frame: u64,
    /// Milliseconds since session start.
    pub t_ms: f64,
    pub frame_ms: f32,
    #[serde(default)]
    pub physics_ms: f32,
    #[serde(default)]
    pub render_ms: f32,
    #[serde(default)]
    pub net_ms: f32,
    /// Object pools (particles, skid marks, audio voices, projectiles...).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pools: BTreeMap<String, PoolStat>,
    /// Dynamic resolution / quality tier currently active (0 = lowest).
    #[serde(default)]
    pub quality_tier: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_mb: Option<f32>,
}

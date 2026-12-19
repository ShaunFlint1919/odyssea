//! JSON replay format: the full per-tick input stream plus the *claims* a
//! client submitted (lap times, finish tick, periodic position/state hashes).
//! `replay-verifier` re-simulates the inputs and checks every claim.
//!
//! Tick semantics: a claim "at tick T" describes the state after T steps.

use rc_core::bot::Autopilot;
use rc_core::hash::hex64;
use rc_core::rng::Rng;
use rc_core::{ControlInput, Simulation, Track, TuningFile};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const REPLAY_FORMAT: u16 = 1;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Replay {
    pub format: u16,
    /// Hex FNV-1a of the exact `.rctrk` bytes the run was recorded on.
    pub track_hash: String,
    pub vehicle_id: String,
    pub tick_rate: u16,
    #[serde(default)]
    pub seed: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player: Option<String>,
    pub inputs: Vec<ControlInput>,
    #[serde(default)]
    pub claims: Claims,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Claims {
    #[serde(default)]
    pub lap_ticks: Vec<u32>,
    #[serde(default)]
    pub finish_tick: Option<u32>,
    #[serde(default)]
    pub samples: Vec<ClaimedSample>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ClaimedSample {
    pub tick: u32,
    pub x: f64,
    pub y: f64,
    pub speed: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_hash: Option<String>,
}

impl Replay {
    pub fn load(path: &Path) -> anyhow_like::Result<Replay> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }
    pub fn save(&self, path: &Path) -> anyhow_like::Result<()> {
        let text = serde_json::to_string(self).map_err(|e| e.to_string())?;
        std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
    }
}

/// Tiny local alias so this crate stays free of `anyhow`.
pub mod anyhow_like {
    pub type Result<T> = std::result::Result<T, String>;
}

/// Options for [`record_bot_run`].
#[derive(Clone, Debug)]
pub struct BotRunOptions {
    pub max_ticks: u32,
    pub sample_every: u32,
    /// 0 = perfectly deterministic bot; otherwise adds seeded steering noise
    /// to the *inputs* (physics stays deterministic) for varied rivals.
    pub noise_seed: u64,
    pub include_state_hashes: bool,
}

impl Default for BotRunOptions {
    fn default() -> Self {
        BotRunOptions {
            max_ticks: 60 * 60 * 5,
            sample_every: 60,
            noise_seed: 0,
            include_state_hashes: true,
        }
    }
}

/// Drives the autopilot around `track` and records an honest replay.
pub fn record_bot_run(
    track: &Track,
    tuning: &TuningFile,
    vehicle_id: &str,
    opts: &BotRunOptions,
) -> anyhow_like::Result<Replay> {
    let veh = tuning
        .vehicle(vehicle_id)
        .ok_or_else(|| format!("unknown vehicle id '{vehicle_id}'"))?;
    let tick_rate = rc_core::TICK_RATE;
    let mut sim = Simulation::new(track, &veh.stats, &tuning.pickups, tick_rate);
    let bot = Autopilot::default();
    let mut rng = Rng::new(opts.noise_seed);
    let mut inputs = Vec::with_capacity(opts.max_ticks as usize);
    let mut samples = Vec::new();
    while sim.tick < opts.max_ticks && sim.laps.finished_tick.is_none() {
        let mut input = bot.drive(&sim);
        if opts.noise_seed != 0 {
            let jitter = (rng.below(31) as i16 - 15) as i8;
            input.steer = input.steer.saturating_add(jitter).max(-127);
        }
        sim.step(input);
        inputs.push(input);
        if opts.sample_every > 0 && sim.tick % opts.sample_every == 0 {
            let [x, y] = sim.car.pos.to_f64();
            samples.push(ClaimedSample {
                tick: sim.tick,
                x,
                y,
                speed: sim.car.speed.to_f64(),
                state_hash: opts
                    .include_state_hashes
                    .then(|| hex64(sim.car.state_hash())),
            });
        }
    }
    Ok(Replay {
        format: REPLAY_FORMAT,
        track_hash: hex64(track.hash),
        vehicle_id: vehicle_id.to_string(),
        tick_rate,
        seed: opts.noise_seed,
        player: Some("autopilot".into()),
        inputs,
        claims: Claims {
            lap_ticks: sim.laps.lap_ticks.clone(),
            finish_tick: sim.laps.finished_tick,
            samples,
        },
    })
}

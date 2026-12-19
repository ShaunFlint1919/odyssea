//! Headless replay verification.
//!
//! Re-simulates the recorded inputs through the exact `rc_core` physics and
//! rules, then checks every claim the client made. Because the simulation is
//! deterministic, an honest replay reproduces its claims bit-for-bit; any
//! divergence pinpoints the first tick where the run stopped being possible.

use rc_core::hash::{hex64, parse_hex64};
use rc_core::{Fx, Simulation, Track, TuningFile, V2};
use rc_proto::Replay;
use serde::Serialize;

#[derive(Clone, Debug)]
pub struct VerifyConfig {
    /// Claimed speed may exceed the model maximum by this factor (quantization).
    pub speed_tolerance: f64,
    /// Allowed distance between claimed and simulated positions, metres.
    pub position_tolerance_m: f64,
    /// Stop collecting after this many issues of one kind.
    pub max_issues_per_kind: usize,
    pub require_finish: bool,
}

impl Default for VerifyConfig {
    fn default() -> Self {
        VerifyConfig {
            speed_tolerance: 1.01,
            position_tolerance_m: 0.05,
            max_issues_per_kind: 5,
            require_finish: false,
        }
    }
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    TrackMismatch,
    UnknownVehicle,
    TickRateMismatch,
    InvalidInput,
    ImpossibleSpeed,
    OutOfBounds,
    MissedCheckpoint,
    Desync,
    LapCountMismatch,
    InvalidLapTime,
    LapBelowMinimum,
    FinishMismatch,
    UnfinishedRace,
    ClaimsAfterEnd,
}

impl IssueKind {
    /// Fatal issues stop verification before simulation starts.
    pub fn fatal(self) -> bool {
        matches!(
            self,
            IssueKind::TrackMismatch | IssueKind::UnknownVehicle | IssueKind::TickRateMismatch
        )
    }
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Issue {
    pub kind: IssueKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tick: Option<u32>,
    pub detail: String,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Verdict {
    pub replay: String,
    pub passed: bool,
    pub ticks: u32,
    pub sim_lap_ticks: Vec<u32>,
    pub claimed_lap_ticks: Vec<u32>,
    pub sim_finish_tick: Option<u32>,
    pub max_speed_seen: f64,
    pub wall_hits: u32,
    pub final_state_hash: String,
    pub issues: Vec<Issue>,
    pub sim_micros: u128,
}

struct Collector {
    issues: Vec<Issue>,
    counts: std::collections::HashMap<IssueKind, usize>,
    limit: usize,
}

impl Collector {
    fn push(&mut self, kind: IssueKind, tick: Option<u32>, detail: String) {
        let c = self.counts.entry(kind).or_insert(0);
        *c += 1;
        if *c <= self.limit {
            self.issues.push(Issue { kind, tick, detail });
        } else if *c == self.limit + 1 {
            self.issues.push(Issue {
                kind,
                tick,
                detail: "further issues of this kind suppressed".into(),
            });
        }
    }
}

fn ms(ticks: u32, rate: u16) -> f64 {
    ticks as f64 * 1000.0 / rate.max(1) as f64
}

pub fn verify(
    name: &str,
    track: &Track,
    tuning: &TuningFile,
    replay: &Replay,
    cfg: &VerifyConfig,
) -> Verdict {
    let mut col = Collector {
        issues: vec![],
        counts: Default::default(),
        limit: cfg.max_issues_per_kind,
    };
    let mut verdict = Verdict {
        replay: name.to_string(),
        passed: false,
        ticks: replay.inputs.len() as u32,
        sim_lap_ticks: vec![],
        claimed_lap_ticks: replay.claims.lap_ticks.clone(),
        sim_finish_tick: None,
        max_speed_seen: 0.0,
        wall_hits: 0,
        final_state_hash: String::new(),
        issues: vec![],
        sim_micros: 0,
    };

    // --- Preconditions -----------------------------------------------------------
    if parse_hex64(&replay.track_hash) != Some(track.hash) {
        col.push(
            IssueKind::TrackMismatch,
            None,
            format!(
                "replay recorded on track {} but verifying against {}",
                replay.track_hash,
                hex64(track.hash)
            ),
        );
    }
    if replay.tick_rate != rc_core::TICK_RATE {
        col.push(
            IssueKind::TickRateMismatch,
            None,
            format!("tick rate {} != {}", replay.tick_rate, rc_core::TICK_RATE),
        );
    }
    let Some(veh) = tuning.vehicle(&replay.vehicle_id) else {
        col.push(
            IssueKind::UnknownVehicle,
            None,
            format!("vehicle '{}' is not in the tuning file", replay.vehicle_id),
        );
        verdict.issues = col.issues;
        return verdict;
    };
    if col.issues.iter().any(|i| i.kind.fatal()) {
        verdict.issues = col.issues;
        return verdict;
    }

    // --- Simulation ----------------------------------------------------------------
    let started = std::time::Instant::now();
    let rate = replay.tick_rate;
    let mut sim = Simulation::new(track, &veh.stats, &tuning.pickups, rate);
    let max_speed = sim.params.max_speed();
    let speed_limit = max_speed.to_f64() * cfg.speed_tolerance;
    let pos_tol_raw = Fx::from_f64(cfg.position_tolerance_m).0 as i64;
    let pos_tol2 = pos_tol_raw * pos_tol_raw;
    let mut samples = replay.claims.samples.iter().peekable();
    let mut max_seen = Fx::ZERO;
    let mut first_desync: Option<u32> = None;

    for (i, input) in replay.inputs.iter().enumerate() {
        if let Err(reason) = input.validate() {
            col.push(IssueKind::InvalidInput, Some(i as u32), reason);
        }
        let ev = sim.step(*input);
        let tick = sim.tick;
        max_seen = max_seen.max(sim.car.speed.abs());
        if sim.car.speed.abs() > max_speed {
            col.push(
                IssueKind::ImpossibleSpeed,
                Some(tick),
                format!(
                    "simulated speed {} exceeds model max {}",
                    sim.car.speed, max_speed
                ),
            );
        }
        if ev.wall_hit {
            verdict.wall_hits += 1;
        }
        if ev.escaped || !track.in_bounds(sim.car.pos) {
            col.push(
                IssueKind::OutOfBounds,
                Some(tick),
                format!("car left the track at {:?}", sim.car.pos.to_f64()),
            );
        }
        if let Some(expected) = ev.missed_checkpoint {
            col.push(
                IssueKind::MissedCheckpoint,
                Some(tick),
                format!("crossed start/finish while checkpoint {expected} was still due; lap not counted"),
            );
        }
        if let Some(lap) = ev.lap_completed {
            let floor = track.meta.min_lap_ms as f64;
            if floor > 0.0 && ms(lap, rate) < floor {
                col.push(
                    IssueKind::LapBelowMinimum,
                    Some(tick),
                    format!(
                        "lap of {:.0} ms beats the track floor of {floor:.0} ms",
                        ms(lap, rate)
                    ),
                );
            }
        }
        // Check every claim for this tick (claims are sorted by tick).
        while let Some(s) = samples.peek() {
            if s.tick > tick {
                break;
            }
            let s = samples.next().expect("peeked");
            if s.tick < tick {
                continue; // tick 0 or out-of-order claims are ignored
            }
            if s.speed.abs() > speed_limit {
                col.push(
                    IssueKind::ImpossibleSpeed,
                    Some(tick),
                    format!(
                        "claimed speed {:.2} m/s exceeds vehicle max {:.2} m/s",
                        s.speed,
                        max_speed.to_f64()
                    ),
                );
            }
            let claimed = V2::from_f64(s.x, s.y);
            if !track.in_bounds(claimed) {
                col.push(
                    IssueKind::OutOfBounds,
                    Some(tick),
                    format!(
                        "claimed position ({:.2}, {:.2}) is outside the walls",
                        s.x, s.y
                    ),
                );
            }
            let d2 = claimed.dist2_raw(sim.car.pos);
            let hash_bad = s
                .state_hash
                .as_deref()
                .is_some_and(|h| parse_hex64(h) != Some(sim.car.state_hash()));
            if d2 > pos_tol2 || hash_bad {
                let [sx, sy] = sim.car.pos.to_f64();
                let dist = ((s.x - sx).powi(2) + (s.y - sy).powi(2)).sqrt();
                col.push(
                    IssueKind::Desync,
                    Some(tick),
                    format!(
                        "claimed ({:.2}, {:.2}) vs simulated ({sx:.2}, {sy:.2}), off by {dist:.3} m{}",
                        s.x,
                        s.y,
                        if hash_bad { ", state hash differs" } else { "" }
                    ),
                );
                first_desync.get_or_insert(tick);
            }
        }
    }
    if samples.next().is_some() {
        col.push(
            IssueKind::ClaimsAfterEnd,
            Some(verdict.ticks),
            "claims reference ticks after the input stream ends".into(),
        );
    }

    // --- Lap / finish claims ------------------------------------------------------
    let sim_laps = sim.laps.lap_ticks.clone();
    let claimed = &replay.claims.lap_ticks;
    if claimed.len() != sim_laps.len() {
        col.push(
            IssueKind::LapCountMismatch,
            None,
            format!(
                "claimed {} lap(s) but the inputs complete {}",
                claimed.len(),
                sim_laps.len()
            ),
        );
    }
    let mut at = 0u32;
    for (i, (c, s)) in claimed.iter().zip(&sim_laps).enumerate() {
        at += s;
        if c != s {
            col.push(
                IssueKind::InvalidLapTime,
                Some(at),
                format!(
                    "lap {} claimed {:.3} s but simulates to {:.3} s",
                    i + 1,
                    ms(*c, rate) / 1000.0,
                    ms(*s, rate) / 1000.0
                ),
            );
        }
    }
    if replay.claims.finish_tick != sim.laps.finished_tick {
        col.push(
            IssueKind::FinishMismatch,
            sim.laps.finished_tick,
            format!(
                "claimed finish {:?} but simulation finishes at {:?}",
                replay.claims.finish_tick, sim.laps.finished_tick
            ),
        );
    }
    if cfg.require_finish && sim.laps.finished_tick.is_none() {
        col.push(
            IssueKind::UnfinishedRace,
            None,
            format!("{} of {} laps completed", sim_laps.len(), track.meta.laps),
        );
    }

    verdict.sim_micros = started.elapsed().as_micros();
    verdict.sim_lap_ticks = sim_laps;
    verdict.sim_finish_tick = sim.laps.finished_tick;
    verdict.max_speed_seen = max_seen.to_f64();
    verdict.final_state_hash = hex64(sim.car.state_hash());
    let mut issues = col.issues;
    issues.sort_by_key(|i| (i.tick.unwrap_or(u32::MAX), i.kind));
    verdict.passed = issues.is_empty();
    verdict.issues = issues;
    verdict
}

#[cfg(test)]
mod tests {
    use super::*;
    use rc_proto::replay::{record_bot_run, BotRunOptions};
    use std::path::Path;

    fn fixtures() -> (Track, TuningFile) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
        let text = std::fs::read_to_string(root.join("tracks/garage_loop.json")).unwrap();
        let mut src = track_compiler::parse_source(&text).unwrap();
        src.laps = 2;
        let track = track_compiler::compile(&src, &Default::default())
            .ok()
            .unwrap()
            .track;
        let tuning = TuningFile::load(&root.join("tuning/vehicles.json")).unwrap();
        (track, tuning)
    }

    #[test]
    fn honest_replay_passes_and_tampering_is_caught() {
        let (track, tuning) = fixtures();
        let honest =
            record_bot_run(&track, &tuning, "rc_buggy", &BotRunOptions::default()).unwrap();
        assert_eq!(honest.claims.lap_ticks.len(), 2, "bot should finish");
        let v = verify("honest", &track, &tuning, &honest, &VerifyConfig::default());
        assert!(v.passed, "{:#?}", v.issues);

        let mut faster = honest.clone();
        faster.claims.lap_ticks[0] -= 90;
        let v = verify("faster", &track, &tuning, &faster, &VerifyConfig::default());
        assert!(v.issues.iter().any(|i| i.kind == IssueKind::InvalidLapTime));

        let mut edited = honest.clone();
        for i in &mut edited.inputs[200..260] {
            i.steer = 127;
        }
        let v = verify("edited", &track, &tuning, &edited, &VerifyConfig::default());
        let first = v
            .issues
            .iter()
            .find(|i| i.kind == IssueKind::Desync)
            .expect("desync detected");
        assert!(
            first.tick.unwrap() >= 200 && first.tick.unwrap() <= 300,
            "{first:?}"
        );

        let mut fast = honest.clone();
        fast.claims.samples[3].speed = 80.0;
        let v = verify("speed", &track, &tuning, &fast, &VerifyConfig::default());
        assert!(v
            .issues
            .iter()
            .any(|i| i.kind == IssueKind::ImpossibleSpeed));
    }
}

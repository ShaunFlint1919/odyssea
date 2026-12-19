//! Offline population simulator: drives the real [`Coordinator`] with a
//! virtual clock and synthetic players, then reports queue/room quality.
//! Use it in CI to catch matchmaking-rule regressions (wait times, spreads).

use crate::coordinator::Coordinator;
use crate::matcher::MatchConfig;
use rc_core::rng::Rng;
use rc_core::VehicleClass;
use rc_proto::lobby::{ClientMsg, GameMode, ServerMsg};
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

#[derive(Clone, Debug)]
pub struct SimConfig {
    pub players: usize,
    pub arrival_window_s: u64,
    pub seed: u64,
    /// Probability a player never presses ready.
    pub afk_rate: f64,
    /// Probability a player drops while queued and tries to reconnect.
    pub drop_rate: f64,
}

#[derive(Serialize, Debug)]
pub struct SimReport {
    pub players: usize,
    pub matches_started: u64,
    pub players_matched: u64,
    pub rooms_formed: u64,
    pub rooms_disbanded: u64,
    pub ready_timeouts: u64,
    pub reconnects: u64,
    pub expired_disconnects: u64,
    pub still_queued: usize,
    pub avg_room_size: f64,
    pub wait_p50_s: f64,
    pub wait_p95_s: f64,
    pub spread_avg: f64,
    pub spread_p95: u32,
    pub simulated_s: f64,
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Action {
    Arrive(usize),
    Ready(usize),
    Drop(usize),
    Reconnect(usize),
}

fn pct<T: Copy + Ord + Default>(v: &mut [T], q: f64) -> T {
    if v.is_empty() {
        return T::default();
    }
    v.sort();
    v[((v.len() - 1) as f64 * q).round() as usize]
}

pub fn run(cfg: MatchConfig, sim: &SimConfig) -> SimReport {
    let mut rng = Rng::new(sim.seed);
    let mut c = Coordinator::new(cfg.clone(), sim.seed ^ 0xA5A5);
    let mut events: BinaryHeap<Reverse<(u64, Action)>> = BinaryHeap::new();
    let mut tokens: HashMap<usize, String> = HashMap::new();
    let mut afk = vec![false; sim.players];
    for (i, a) in afk.iter_mut().enumerate() {
        *a = rng.chance(sim.afk_rate);
        events.push(Reverse((
            rng.below(sim.arrival_window_s * 1000 + 1),
            Action::Arrive(i),
        )));
    }
    let name = |i: usize| format!("bot{i:05}");
    let end = sim.arrival_window_s * 1000 + 120_000;
    let mut now = 0;
    while now <= end {
        while events.peek().is_some_and(|Reverse((t, _))| *t <= now) {
            let Reverse((_, act)) = events.pop().expect("peeked");
            match act {
                Action::Arrive(i) => {
                    c.hello(&name(i), None);
                    let rating = rng.gauss(1500.0, 300.0).clamp(0.0, 4000.0) as u32;
                    let class = [
                        VehicleClass::Rookie,
                        VehicleClass::Pro,
                        VehicleClass::Pro,
                        VehicleClass::Elite,
                    ][rng.below(4) as usize];
                    let mode = if rng.chance(0.85) {
                        GameMode::Race
                    } else {
                        GameMode::Elimination
                    };
                    c.handle(
                        &name(i),
                        ClientMsg::Queue {
                            rating,
                            class,
                            mode,
                        },
                        now,
                    );
                    if rng.chance(sim.drop_rate) {
                        events.push(Reverse((now + 500 + rng.below(4000), Action::Drop(i))));
                    }
                }
                Action::Ready(i) => c.handle(&name(i), ClientMsg::Ready { ready: true }, now),
                Action::Drop(i) => {
                    c.disconnect(&name(i), now);
                    // Some come back within grace, some don't.
                    events.push(Reverse((
                        now + 1000 + rng.below(cfg.reconnect_grace_ms * 3 / 2),
                        Action::Reconnect(i),
                    )));
                }
                Action::Reconnect(i) => {
                    if let Some(t) = tokens.get(&i).cloned() {
                        c.hello(&name(i), Some(&t));
                    }
                }
            }
        }
        c.tick(now);
        for (p, m) in std::mem::take(&mut c.outbox) {
            let i: usize = p.trim_start_matches("bot").parse().unwrap_or(0);
            match m {
                ServerMsg::Welcome { token, .. } => {
                    tokens.insert(i, token);
                }
                ServerMsg::RoomJoined { .. } | ServerMsg::CountdownCancelled { .. } if !afk[i] => {
                    events.push(Reverse((now + 300 + rng.below(3500), Action::Ready(i))));
                }
                _ => {}
            }
        }
        now += 100;
    }
    let still_queued = c.queued();
    let s = &c.stats;
    let rooms = s.room_sizes.len().max(1) as f64;
    let mut waits = s.wait_ms.clone();
    let mut spreads = s.spreads.clone();
    SimReport {
        players: sim.players,
        matches_started: s.matches_started,
        players_matched: s.players_matched,
        rooms_formed: s.rooms_formed,
        rooms_disbanded: s.rooms_disbanded,
        ready_timeouts: s.ready_timeouts,
        reconnects: s.reconnects,
        expired_disconnects: s.expired_disconnects,
        still_queued,
        avg_room_size: s.room_sizes.iter().sum::<usize>() as f64 / rooms,
        wait_p50_s: pct(&mut waits, 0.5) as f64 / 1000.0,
        wait_p95_s: pct(&mut waits, 0.95) as f64 / 1000.0,
        spread_avg: s.spreads.iter().map(|v| *v as f64).sum::<f64>() / rooms,
        spread_p95: pct(&mut spreads, 0.95),
        simulated_s: end as f64 / 1000.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulation_is_deterministic_and_sane() {
        let sim = SimConfig {
            players: 300,
            arrival_window_s: 120,
            seed: 3,
            afk_rate: 0.05,
            drop_rate: 0.05,
        };
        let a = run(MatchConfig::default(), &sim);
        let b = run(MatchConfig::default(), &sim);
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert!(a.players_matched as f64 > 300.0 * 0.75, "{a:#?}");
        assert!(a.spread_p95 <= MatchConfig::default().max_window);
        assert!(a.reconnects > 0);
    }
}

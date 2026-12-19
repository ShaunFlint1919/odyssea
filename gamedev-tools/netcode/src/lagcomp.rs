//! Lag-compensation hit-validation tester. The server keeps a tick history of
//! moving targets; clients see 20 Hz interpolated snapshots delayed by latency
//! plus interpolation delay and fire seeded shots. The server rewinds (capped
//! by the rewind limit), interpolates history and validates hits. Reports
//! correct-hit rate, false misses and "shot behind cover" complaints.

use crate::common::{NetError, Result, Rng};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub struct Wall {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LagConfig {
    pub server_tick_rate: f64,
    pub snapshot_rate: f64,
    pub interp_ms: f64,
    pub targets: usize,
    pub target_speed: f64,
    pub hit_radius: f64,
    /// Aim noise standard deviation (world units).
    pub aim_noise: f64,
    pub arena: f64,
    pub shots_per_latency: usize,
    pub latencies_ms: Vec<f64>,
    pub rewind_limits_ms: Vec<f64>,
    /// The rewind limit actually shipped; checks apply to it.
    pub rewind_limit_ms: f64,
    pub min_hit_rate: f64,
    pub max_behind_cover_rate: f64,
    #[serde(default)]
    pub walls: Vec<Wall>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Cell {
    pub latency_ms: f64,
    pub rewind_limit_ms: f64,
    pub client_hits: usize,
    pub confirmed_rate: f64,
    pub false_miss_rate: f64,
    pub behind_cover_rate: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LagReport {
    pub cells: Vec<Cell>,
    pub violations: Vec<String>,
    pub pass: bool,
}

/// Fixed-capacity position history: `hist[t * targets + i]`.
struct History {
    targets: usize,
    pos: Vec<(f64, f64)>,
    tick_ms: f64,
}

impl History {
    fn at(&self, t_ms: f64, i: usize) -> (f64, f64) {
        let f = (t_ms / self.tick_ms).max(0.0);
        let ticks = self.pos.len() / self.targets;
        let a = (f.floor() as usize).min(ticks - 1);
        let b = (a + 1).min(ticks - 1);
        let w = (f - a as f64).clamp(0.0, 1.0);
        let pa = self.pos[a * self.targets + i];
        let pb = self.pos[b * self.targets + i];
        (pa.0 + (pb.0 - pa.0) * w, pa.1 + (pb.1 - pa.1) * w)
    }
}

/// Segment p→q intersects an axis-aligned box (slab test).
pub fn segment_hits_box(p: (f64, f64), q: (f64, f64), w: &Wall) -> bool {
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    let d = (q.0 - p.0, q.1 - p.1);
    for (o, dd, lo, hi) in [
        (p.0, d.0, w.x0.min(w.x1), w.x0.max(w.x1)),
        (p.1, d.1, w.y0.min(w.y1), w.y0.max(w.y1)),
    ] {
        if dd.abs() < 1e-12 {
            if o < lo || o > hi {
                return false;
            }
        } else {
            let (mut a, mut b) = ((lo - o) / dd, (hi - o) / dd);
            if a > b {
                std::mem::swap(&mut a, &mut b);
            }
            t0 = t0.max(a);
            t1 = t1.min(b);
            if t0 > t1 {
                return false;
            }
        }
    }
    true
}

fn simulate_history(cfg: &LagConfig, rng: &mut Rng, duration_ms: f64) -> History {
    let tick_ms = 1000.0 / cfg.server_tick_rate;
    let ticks = (duration_ms / tick_ms) as usize + 2;
    let n = cfg.targets;
    let mut pos = Vec::with_capacity(ticks * n);
    let mut cur: Vec<(f64, f64, f64, f64)> = (0..n)
        .map(|_| {
            (
                rng.uniform(0.0, cfg.arena),
                rng.uniform(0.0, cfg.arena),
                0.0,
                0.0,
            )
        })
        .collect();
    let step = cfg.target_speed * tick_ms / 1000.0;
    for _ in 0..ticks {
        for c in cur.iter_mut() {
            // strafing: random velocity changes
            if rng.chance(0.08) {
                let a = rng.uniform(0.0, std::f64::consts::TAU);
                c.2 = a.cos() * step;
                c.3 = a.sin() * step;
            }
            c.0 = (c.0 + c.2).clamp(0.0, cfg.arena);
            c.1 = (c.1 + c.3).clamp(0.0, cfg.arena);
            pos.push((c.0, c.1));
        }
    }
    History {
        targets: n,
        pos,
        tick_ms,
    }
}

pub fn run(cfg: &LagConfig, seed: u64) -> Result<LagReport> {
    if cfg.targets == 0
        || cfg.server_tick_rate <= 0.0
        || cfg.snapshot_rate <= 0.0
        || cfg.latencies_ms.is_empty()
        || cfg.shots_per_latency == 0
    {
        return Err(NetError::Invalid(
            "need targets, tick/snapshot rates, latencies and shots".into(),
        ));
    }
    let mut rng = Rng::new(seed);
    let duration = 30_000.0;
    let hist = simulate_history(cfg, &mut rng, duration);
    let snap_ms = 1000.0 / cfg.snapshot_rate;
    let mut limits = cfg.rewind_limits_ms.clone();
    if !limits
        .iter()
        .any(|l| (*l - cfg.rewind_limit_ms).abs() < 1e-9)
    {
        limits.push(cfg.rewind_limit_ms);
    }
    let mut cells = Vec::new();
    let mut violations = Vec::new();
    for &lat in &cfg.latencies_ms {
        let one_way = lat / 2.0;
        // same shots for every rewind limit
        let shot_rng = rng.fork(lat.to_bits());
        for &limit in &limits {
            let mut srng = shot_rng.clone();
            let (mut client_hits, mut confirmed, mut behind) = (0usize, 0usize, 0usize);
            for _ in 0..cfg.shots_per_latency {
                let fire_client = srng.uniform(2000.0, duration - 2000.0);
                let shooter = (srng.uniform(0.0, cfg.arena), srng.uniform(0.0, cfg.arena));
                let target = srng.range(0, cfg.targets as u64 - 1) as usize;
                // client renders server state from (now - one_way - interp), sampled
                // from the 20 Hz snapshot stream and interpolated between snapshots
                let render_t = fire_client - one_way - cfg.interp_ms;
                let s0 = (render_t / snap_ms).floor() * snap_ms;
                let pa = hist.at(s0, target);
                let pb = hist.at(s0 + snap_ms, target);
                let w = (render_t - s0) / snap_ms;
                let seen = (pa.0 + (pb.0 - pa.0) * w, pa.1 + (pb.1 - pa.1) * w);
                let aim = (
                    seen.0 + srng.normal() * cfg.aim_noise,
                    seen.1 + srng.normal() * cfg.aim_noise,
                );
                let r2 = cfg.hit_radius * cfg.hit_radius;
                let d2 = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2);
                if d2(aim, seen) > r2 {
                    continue; // client saw a miss; nothing to validate
                }
                client_hits += 1;
                let arrive_server = fire_client + one_way;
                let rewind = (arrive_server - render_t).min(limit).max(0.0);
                let server_view = hist.at(arrive_server - rewind, target);
                if d2(aim, server_view) <= r2 {
                    confirmed += 1;
                    let now_pos = hist.at(arrive_server, target);
                    if cfg
                        .walls
                        .iter()
                        .any(|w| segment_hits_box(shooter, now_pos, w))
                        && !cfg
                            .walls
                            .iter()
                            .any(|w| segment_hits_box(shooter, server_view, w))
                    {
                        behind += 1;
                    }
                }
            }
            let ch = client_hits.max(1) as f64;
            let cell = Cell {
                latency_ms: lat,
                rewind_limit_ms: limit,
                client_hits,
                confirmed_rate: confirmed as f64 / ch,
                false_miss_rate: (client_hits - confirmed) as f64 / ch,
                behind_cover_rate: behind as f64 / ch,
            };
            if (limit - cfg.rewind_limit_ms).abs() < 1e-9 {
                if cell.confirmed_rate < cfg.min_hit_rate {
                    violations.push(format!(
                        "latency {lat} ms: confirmed-hit rate {:.3} < {}",
                        cell.confirmed_rate, cfg.min_hit_rate
                    ));
                }
                if cell.behind_cover_rate > cfg.max_behind_cover_rate {
                    violations.push(format!(
                        "latency {lat} ms: behind-cover rate {:.3} > {}",
                        cell.behind_cover_rate, cfg.max_behind_cover_rate
                    ));
                }
            }
            cells.push(cell);
        }
    }
    Ok(LagReport {
        pass: violations.is_empty(),
        cells,
        violations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(limit: f64) -> LagConfig {
        LagConfig {
            server_tick_rate: 60.0,
            snapshot_rate: 20.0,
            interp_ms: 100.0,
            targets: 8,
            target_speed: 6.0,
            hit_radius: 0.5,
            aim_noise: 0.15,
            arena: 60.0,
            shots_per_latency: 2000,
            latencies_ms: vec![50.0, 200.0],
            rewind_limits_ms: vec![0.0, 400.0],
            rewind_limit_ms: limit,
            min_hit_rate: 0.85,
            max_behind_cover_rate: 0.2,
            walls: vec![Wall {
                x0: 25.0,
                y0: 0.0,
                x1: 35.0,
                y1: 40.0,
            }],
        }
    }

    #[test]
    fn full_rewind_confirms_most_hits_and_zero_rewind_does_not() {
        let r = run(&cfg(400.0), 3).unwrap();
        let get = |lat: f64, lim: f64| {
            r.cells
                .iter()
                .find(|c| c.latency_ms == lat && c.rewind_limit_ms == lim)
                .unwrap()
                .confirmed_rate
        };
        assert!(get(200.0, 400.0) > 0.85, "{}", get(200.0, 400.0));
        assert!(get(200.0, 0.0) < 0.5, "{}", get(200.0, 0.0));
        assert!(r.pass, "{:?}", r.violations);
    }

    #[test]
    fn short_rewind_limit_fails_check() {
        let r = run(&cfg(50.0), 3).unwrap();
        assert!(!r.pass);
    }

    #[test]
    fn slab_test() {
        let w = Wall {
            x0: 1.0,
            y0: 1.0,
            x1: 2.0,
            y1: 2.0,
        };
        assert!(segment_hits_box((0.0, 1.5), (3.0, 1.5), &w));
        assert!(!segment_hits_box((0.0, 0.0), (3.0, 0.5), &w));
        assert!(!segment_hits_box((0.0, 1.5), (0.5, 1.5), &w));
    }
}

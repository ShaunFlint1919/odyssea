//! Interest-management simulator: grid, radius and priority-accumulator
//! relevancy strategies for N moving entities and C observing clients under a
//! per-client update budget. Reports bandwidth and starvation metrics.

use crate::common::{NetError, Result, Rng, UDP_IPV4_HEADER};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    Grid,
    Radius,
    Priority,
}

impl Strategy {
    pub const ALL: [Strategy; 3] = [Strategy::Grid, Strategy::Radius, Strategy::Priority];
    pub fn parse(s: &str) -> Result<Strategy> {
        match s {
            "grid" => Ok(Strategy::Grid),
            "radius" => Ok(Strategy::Radius),
            "priority" => Ok(Strategy::Priority),
            _ => Err(NetError::Invalid(format!(
                "unknown strategy '{s}' (grid|radius|priority)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Scenario {
    pub world_size: f64,
    pub entities: usize,
    pub clients: usize,
    pub ticks: usize,
    pub tick_rate: f64,
    /// Entities within this distance of a client are "relevant" (must not starve).
    pub view_radius: f64,
    pub cell_size: f64,
    /// Max entity updates per client per tick.
    pub budget_per_tick: usize,
    pub bytes_per_update: usize,
    pub speed: f64,
    /// Fail when a relevant entity goes this many ticks without an update.
    pub max_starvation_ticks: u32,
}

impl Scenario {
    pub fn validate(&self) -> Result<()> {
        if self.entities == 0
            || self.clients == 0
            || self.clients > self.entities
            || self.ticks == 0
            || self.cell_size <= 0.0
            || self.world_size <= 0.0
            || self.tick_rate <= 0.0
        {
            return Err(NetError::Invalid(
                "need entities >= clients > 0, ticks > 0, positive sizes/rates".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StrategyReport {
    pub strategy: Strategy,
    pub avg_updates_per_client_tick: f64,
    pub kbps_per_client: f64,
    pub server_egress_kbps: f64,
    pub max_starvation_ticks: u32,
    pub p95_staleness_ticks: f64,
    pub mean_position_error: f64,
    pub wasted_updates_pct: f64,
    pub pass: bool,
}

#[derive(Clone, Copy, Default)]
struct Ent {
    x: f64,
    y: f64,
    tx: f64,
    ty: f64,
}

/// Simulate one strategy. Entity `c` (c < clients) is the avatar of client c.
pub fn simulate(sc: &Scenario, strategy: Strategy, seed: u64) -> Result<StrategyReport> {
    sc.validate()?;
    let mut rng = Rng::new(seed);
    let n = sc.entities;
    let c = sc.clients;
    let mut ents = vec![Ent::default(); n];
    for e in ents.iter_mut() {
        e.x = rng.uniform(0.0, sc.world_size);
        e.y = rng.uniform(0.0, sc.world_size);
        e.tx = rng.uniform(0.0, sc.world_size);
        e.ty = rng.uniform(0.0, sc.world_size);
    }
    // per (client, entity): last update tick, known position, priority accumulator
    let mut last_upd = vec![0u32; c * n];
    let mut known = vec![(0.0f64, 0.0f64); c * n];
    let mut acc = vec![0.0f64; c * n];
    // relevant-since tracking for starvation: tick at which entity became relevant
    let mut was_relevant = vec![false; c * n];
    let mut scratch: Vec<(f64, u32)> = Vec::with_capacity(n);
    let mut staleness: Vec<f64> = Vec::with_capacity(sc.ticks * c / 4 + 16);
    let mut max_starve = 0u32;
    let mut total_updates = 0u64;
    let mut wasted = 0u64;
    let mut err_sum = 0.0;
    let mut err_n = 0u64;
    let cells_per_side = (sc.world_size / sc.cell_size).ceil() as i64;
    let vr2 = sc.view_radius * sc.view_radius;
    let (mut xs, mut ys) = (Vec::with_capacity(n), Vec::with_capacity(n));
    let mut cells: Vec<(i64, i64)> = Vec::with_capacity(n);
    for tick in 1..=sc.ticks as u32 {
        for e in ents.iter_mut() {
            let (dx, dy) = (e.tx - e.x, e.ty - e.y);
            let d = (dx * dx + dy * dy).sqrt();
            if d < sc.speed {
                e.tx = rng.uniform(0.0, sc.world_size);
                e.ty = rng.uniform(0.0, sc.world_size);
            } else {
                e.x += dx / d * sc.speed;
                e.y += dy / d * sc.speed;
            }
        }
        // positions (and grid cells) in structure-of-arrays form, computed
        // once per tick instead of once per (client, entity) pair
        xs.clear();
        ys.clear();
        xs.extend(ents.iter().map(|e| e.x));
        ys.extend(ents.iter().map(|e| e.y));
        if strategy == Strategy::Grid {
            cells.clear();
            cells.extend(ents.iter().map(|e| {
                (
                    ((e.x / sc.cell_size).floor() as i64).clamp(0, cells_per_side - 1),
                    ((e.y / sc.cell_size).floor() as i64).clamp(0, cells_per_side - 1),
                )
            }));
        }
        for ci in 0..c {
            let (mx, my) = (xs[ci], ys[ci]);
            let row = ci * n;
            scratch.clear();
            match strategy {
                Strategy::Grid => {
                    let my_cell = (
                        (mx / sc.cell_size).floor() as i64,
                        (my / sc.cell_size).floor() as i64,
                    );
                    for (ei, cell) in cells.iter().enumerate() {
                        if ei != ci
                            && (cell.0 - my_cell.0).abs() <= 1
                            && (cell.1 - my_cell.1).abs() <= 1
                        {
                            // naive grid replication iterates in entity order
                            scratch.push((-(ei as f64), ei as u32));
                        }
                    }
                }
                Strategy::Radius => {
                    for (ei, (&x, &y)) in xs.iter().zip(&ys).enumerate() {
                        let (dx, dy) = (x - mx, y - my);
                        let d2 = dx * dx + dy * dy;
                        if ei != ci && d2 <= vr2 {
                            scratch.push((-d2, ei as u32));
                        }
                    }
                }
                Strategy::Priority => {
                    let acc_row = &mut acc[row..row + n];
                    for (ei, ((&x, &y), a)) in xs.iter().zip(&ys).zip(acc_row).enumerate() {
                        if ei == ci {
                            continue;
                        }
                        let (dx, dy) = (x - mx, y - my);
                        let d2 = dx * dx + dy * dy;
                        let w = if d2 <= vr2 {
                            1.0 + 4.0 * (1.0 - d2.sqrt() / sc.view_radius)
                        } else {
                            0.05
                        };
                        *a += w;
                        scratch.push((*a, ei as u32));
                    }
                }
            }
            let k = sc.budget_per_tick.min(scratch.len());
            if k > 0 && k < scratch.len() {
                scratch.select_nth_unstable_by(k - 1, |a, b| b.0.total_cmp(&a.0));
            }
            for &(_, ei) in &scratch[..k] {
                let ei = ei as usize;
                let (ex, ey) = (xs[ei], ys[ei]);
                let (dx, dy) = (ex - mx, ey - my);
                if dx * dx + dy * dy > vr2 {
                    wasted += 1;
                }
                last_upd[row + ei] = tick;
                known[row + ei] = (ex, ey);
                acc[row + ei] = 0.0;
                total_updates += 1;
            }
            let rows = last_upd[row..row + n]
                .iter_mut()
                .zip(&mut was_relevant[row..row + n])
                .zip(&known[row..row + n]);
            for (ei, (((last, was), &(kx, ky)), (&x, &y))) in
                rows.zip(xs.iter().zip(&ys)).enumerate()
            {
                if ei == ci {
                    continue;
                }
                let (dx, dy) = (x - mx, y - my);
                let relevant = dx * dx + dy * dy <= vr2;
                if relevant && !*was && *last < tick {
                    // just entered view: starvation clock starts now
                    *last = tick - 1;
                }
                *was = relevant;
                if relevant {
                    let stale = tick - *last;
                    max_starve = max_starve.max(stale);
                    if tick % 4 == 0 {
                        staleness.push(f64::from(stale));
                    }
                    err_sum += ((kx - x).powi(2) + (ky - y).powi(2)).sqrt();
                    err_n += 1;
                }
            }
        }
    }
    let ct = (sc.ticks * c) as f64;
    let avg_upd = total_updates as f64 / ct;
    let bytes_per_tick = avg_upd * sc.bytes_per_update as f64 + UDP_IPV4_HEADER as f64;
    let kbps = bytes_per_tick * 8.0 * sc.tick_rate / 1000.0;
    let p95 = crate::common::percentile(&mut staleness, 95.0);
    Ok(StrategyReport {
        strategy,
        avg_updates_per_client_tick: avg_upd,
        kbps_per_client: kbps,
        server_egress_kbps: kbps * c as f64,
        max_starvation_ticks: max_starve,
        p95_staleness_ticks: p95,
        mean_position_error: if err_n > 0 {
            err_sum / err_n as f64
        } else {
            0.0
        },
        wasted_updates_pct: if total_updates > 0 {
            100.0 * wasted as f64 / total_updates as f64
        } else {
            0.0
        },
        pass: max_starve <= sc.max_starvation_ticks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sc(budget: usize) -> Scenario {
        Scenario {
            world_size: 1000.0,
            entities: 120,
            clients: 8,
            ticks: 300,
            tick_rate: 20.0,
            view_radius: 200.0,
            cell_size: 200.0,
            budget_per_tick: budget,
            bytes_per_update: 12,
            speed: 3.0,
            max_starvation_ticks: 20,
        }
    }

    #[test]
    fn priority_avoids_starvation_where_radius_starves() {
        let s = sc(3);
        let pr = simulate(&s, Strategy::Priority, 9).unwrap();
        let ra = simulate(&s, Strategy::Radius, 9).unwrap();
        assert!(pr.max_starvation_ticks < ra.max_starvation_ticks);
    }

    #[test]
    fn huge_budget_means_radius_never_starves() {
        let r = simulate(&sc(1000), Strategy::Radius, 1).unwrap();
        assert!(r.max_starvation_ticks <= 1);
        assert!(r.pass);
        assert_eq!(r.wasted_updates_pct, 0.0);
    }

    #[test]
    fn invalid_scenario_rejected() {
        let mut s = sc(3);
        s.clients = 0;
        assert!(simulate(&s, Strategy::Grid, 1).is_err());
    }
}

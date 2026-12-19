//! Crowd steering: flow-field guidance + boids (separation / alignment / cohesion),
//! wall avoidance and a sampling-based reciprocal velocity obstacle (simplified RVO).

use crate::common::{Grid, Rng};
use crate::flowfield::{FlowField, DIR_GOAL};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Params {
    pub radius: f64,
    pub max_speed: f64,
    pub dt: f64,
    pub neighbor_radius: f64,
    pub w_separation: f64,
    pub w_alignment: f64,
    pub w_cohesion: f64,
    pub w_walls: f64,
    /// Candidate velocities sampled by the RVO step (0 disables RVO).
    pub rvo_samples: usize,
    /// Look-ahead horizon (seconds) for time-to-collision.
    pub rvo_horizon: f64,
    pub stuck_window: usize,
    pub stuck_distance: f64,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            radius: 0.3,
            max_speed: 1.5,
            dt: 0.1,
            neighbor_radius: 1.5,
            w_separation: 1.2,
            w_alignment: 0.2,
            w_cohesion: 0.05,
            w_walls: 2.0,
            rvo_samples: 16,
            rvo_horizon: 2.0,
            stuck_window: 60,
            stuck_distance: 0.5,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Agent {
    pub p: (f64, f64),
    pub v: (f64, f64),
    pub arrived_at: Option<usize>,
    anchor: (f64, f64),
    anchor_tick: usize,
}

#[derive(Debug, Serialize, Default)]
pub struct Metrics {
    pub agents: usize,
    pub ticks: usize,
    pub arrived: usize,
    pub mean_arrival_time: f64,
    /// Arrivals per simulated second.
    pub throughput: f64,
    /// Agent pair overlaps summed over ticks.
    pub collision_pair_ticks: usize,
    pub max_penetration: f64,
    pub stuck: usize,
}

pub struct Crowd<'g> {
    grid: &'g Grid,
    field: FlowField,
    pub params: Params,
    pub agents: Vec<Agent>,
    // Spatial hash (linked lists over grid cells), rebuilt every tick without allocation.
    head: Vec<u32>,
    next: Vec<u32>,
    new_v: Vec<(f64, f64)>,
    /// Per-agent neighbour scratch list: (offset to neighbour, its velocity, distance).
    near: Vec<Near>,
    rng: Rng,
    pub metrics: Metrics,
}

#[derive(Debug, Clone, Copy)]
struct Near {
    j: u32,
    d: (f64, f64),
    v: (f64, f64),
    dl: f64,
}

#[inline]
fn len(v: (f64, f64)) -> f64 {
    (v.0 * v.0 + v.1 * v.1).sqrt()
}

#[inline]
fn clamp_len(v: (f64, f64), m: f64) -> (f64, f64) {
    let l = len(v);
    if l > m && l > 0.0 {
        (v.0 * m / l, v.1 * m / l)
    } else {
        v
    }
}

/// Earliest time two discs (relative position `p`, relative velocity `v`, combined radius `r`) touch.
fn time_to_collision(p: (f64, f64), v: (f64, f64), r: f64) -> f64 {
    let c = p.0 * p.0 + p.1 * p.1 - r * r;
    if c < 0.0 {
        return 0.0; // already overlapping
    }
    let a = v.0 * v.0 + v.1 * v.1;
    let b = p.0 * v.0 + p.1 * v.1;
    if b >= 0.0 || a == 0.0 {
        return f64::INFINITY; // moving apart
    }
    let disc = b * b - a * c;
    if disc <= 0.0 {
        return f64::INFINITY;
    }
    (-b - disc.sqrt()) / a
}

impl<'g> Crowd<'g> {
    pub fn new(
        grid: &'g Grid,
        goals: &[(usize, usize)],
        spawns: &[(usize, usize)],
        params: Params,
        seed: u64,
    ) -> Self {
        let mut field = FlowField::new(grid, true);
        field.compute(grid, goals);
        let mut rng = Rng::new(seed);
        let agents: Vec<Agent> = spawns
            .iter()
            .map(|&(x, y)| {
                let p = (
                    x as f64 + 0.5 + rng.range_f64(-0.1, 0.1),
                    y as f64 + 0.5 + rng.range_f64(-0.1, 0.1),
                );
                Agent {
                    p,
                    v: (0.0, 0.0),
                    arrived_at: None,
                    anchor: p,
                    anchor_tick: 0,
                }
            })
            .collect();
        let n = agents.len();
        Crowd {
            grid,
            field,
            params,
            head: vec![u32::MAX; grid.width * grid.height],
            next: vec![u32::MAX; n],
            new_v: vec![(0.0, 0.0); n],
            near: Vec::with_capacity(64),
            agents,
            rng,
            metrics: Metrics {
                agents: n,
                ..Default::default()
            },
        }
    }

    fn cell_of(&self, p: (f64, f64)) -> Option<(usize, usize)> {
        let (x, y) = (p.0.floor() as i32, p.1.floor() as i32);
        self.grid
            .in_bounds(x, y)
            .then_some((x as usize, y as usize))
    }

    fn rebuild_hash(&mut self) {
        self.head.iter_mut().for_each(|h| *h = u32::MAX);
        for (i, a) in self.agents.iter().enumerate() {
            if a.arrived_at.is_some() {
                continue;
            }
            if let Some((x, y)) = self.cell_of(a.p) {
                let c = self.grid.idx(x, y);
                self.next[i] = self.head[c];
                self.head[c] = i as u32;
            }
        }
    }

    /// Visits active neighbours of agent `i` within `r` (via the spatial hash).
    fn for_neighbors(&self, i: usize, r: f64, mut f: impl FnMut(usize, (f64, f64), f64)) {
        let p = self.agents[i].p;
        let span = r.ceil() as i32;
        let (cx, cy) = (p.0.floor() as i32, p.1.floor() as i32);
        for y in cy - span..=cy + span {
            for x in cx - span..=cx + span {
                if !self.grid.in_bounds(x, y) {
                    continue;
                }
                let mut j = self.head[self.grid.idx(x as usize, y as usize)];
                while j != u32::MAX {
                    let ju = j as usize;
                    if ju != i {
                        let q = self.agents[ju].p;
                        let d = (p.0 - q.0, p.1 - q.1);
                        let dl = len(d);
                        if dl < r {
                            f(ju, d, dl);
                        }
                    }
                    j = self.next[ju];
                }
            }
        }
    }

    fn preferred(&self, p: (f64, f64)) -> (f64, f64) {
        let Some((x, y)) = self.cell_of(p) else {
            return (0.0, 0.0);
        };
        let target = match self.field.next(x, y) {
            Some((nx, ny)) => (nx as f64 + 0.5, ny as f64 + 0.5),
            None if self.field.dir[self.grid.idx(x, y)] == DIR_GOAL => {
                (x as f64 + 0.5, y as f64 + 0.5)
            }
            None => return (0.0, 0.0),
        };
        let d = (target.0 - p.0, target.1 - p.1);
        let l = len(d);
        if l < 1e-9 {
            (0.0, 0.0)
        } else {
            (
                d.0 / l * self.params.max_speed,
                d.1 / l * self.params.max_speed,
            )
        }
    }

    fn wall_push(&self, p: (f64, f64)) -> (f64, f64) {
        let reach = self.params.radius + 0.35;
        let (cx, cy) = (p.0.floor() as i32, p.1.floor() as i32);
        let mut f = (0.0, 0.0);
        for y in cy - 1..=cy + 1 {
            for x in cx - 1..=cx + 1 {
                if self.grid.open(x, y) {
                    continue;
                }
                let qx = p.0.clamp(x as f64, x as f64 + 1.0);
                let qy = p.1.clamp(y as f64, y as f64 + 1.0);
                let d = (p.0 - qx, p.1 - qy);
                let dl = len(d);
                if dl < reach && dl > 1e-9 {
                    let s = (reach - dl) / reach;
                    f.0 += d.0 / dl * s;
                    f.1 += d.1 / dl * s;
                }
            }
        }
        f
    }

    pub fn step(&mut self, tick: usize) {
        self.rebuild_hash();
        let pr = &self.params;
        let (r2, max_speed) = (pr.radius * 2.0, pr.max_speed);
        for i in 0..self.agents.len() {
            let a = self.agents[i];
            if a.arrived_at.is_some() {
                continue;
            }
            let pref = self.preferred(a.p);
            // Gather neighbours once, within the larger of the boids and RVO radii. The
            // scan is row-major over hash cells, so filtering by a smaller radius keeps
            // exactly the order (and float sums) of a dedicated smaller-radius scan.
            let rvo_r = max_speed * self.params.rvo_horizon;
            let nr = self.params.neighbor_radius;
            let gather_r = if self.params.rvo_samples > 0 {
                nr.max(rvo_r)
            } else {
                nr
            };
            let mut near = std::mem::take(&mut self.near);
            near.clear();
            self.for_neighbors(i, gather_r, |j, d, dl| {
                near.push(Near {
                    j: j as u32,
                    d,
                    v: self.agents[j].v,
                    dl,
                });
            });
            let (mut sep, mut ali, mut coh, mut n) = ((0.0, 0.0), (0.0, 0.0), (0.0, 0.0), 0.0);
            for e in near.iter().filter(|e| e.dl < nr) {
                let (d, dl) = (e.d, e.dl);
                let w = 1.0 / (dl * dl).max(0.01);
                sep.0 += d.0 * w;
                sep.1 += d.1 * w;
                let o = self.agents[e.j as usize];
                ali.0 += o.v.0;
                ali.1 += o.v.1;
                coh.0 -= d.0;
                coh.1 -= d.1;
                n += 1.0;
            }
            let pr = &self.params;
            let wall = self.wall_push(a.p);
            let mut desired = (
                pref.0 + wall.0 * pr.w_walls * max_speed,
                pref.1 + wall.1 * pr.w_walls * max_speed,
            );
            if n > 0.0 {
                desired.0 += sep.0 * pr.w_separation
                    + (ali.0 / n - a.v.0) * pr.w_alignment
                    + coh.0 / n * pr.w_cohesion;
                desired.1 += sep.1 * pr.w_separation
                    + (ali.1 / n - a.v.1) * pr.w_alignment
                    + coh.1 / n * pr.w_cohesion;
            }
            let desired = clamp_len(desired, max_speed);
            let mut best = desired;
            if pr.rvo_samples > 0 && n > 0.0 {
                // Keep only the RVO-radius neighbours (order preserved).
                near.retain(|e| e.dl < rvo_r);
                let mut best_pen = f64::INFINITY;
                let horizon = pr.rvo_horizon;
                for k in 0..=pr.rvo_samples {
                    let cand = if k == 0 {
                        desired
                    } else {
                        let ang = self
                            .rng
                            .range_f64(-std::f64::consts::PI, std::f64::consts::PI);
                        let sp = max_speed * self.rng.next_f64().sqrt();
                        (ang.cos() * sp, ang.sin() * sp)
                    };
                    let mut ttc = f64::INFINITY;
                    let (cx2, cy2) = (2.0 * cand.0 - a.v.0, 2.0 * cand.1 - a.v.1);
                    for e in &near {
                        // Reciprocal: each agent takes half the responsibility.
                        let rv = (cx2 - e.v.0, cy2 - e.v.1);
                        ttc = ttc.min(time_to_collision(e.d, rv, r2));
                    }
                    let dev = len((cand.0 - desired.0, cand.1 - desired.1));
                    let pen = if ttc < horizon {
                        1.5 / ttc.max(1e-3)
                    } else {
                        0.0
                    } + dev;
                    if pen < best_pen {
                        best_pen = pen;
                        best = cand;
                    }
                }
            }
            self.near = near;
            self.new_v[i] = best;
        }
        let dt = self.params.dt;
        for i in 0..self.agents.len() {
            if self.agents[i].arrived_at.is_some() {
                continue;
            }
            let v = self.new_v[i];
            let p = self.agents[i].p;
            let mut np = (p.0 + v.0 * dt, p.1 + v.1 * dt);
            let open = |q: (f64, f64)| self.grid.open(q.0.floor() as i32, q.1.floor() as i32);
            if !open(np) {
                np = if open((np.0, p.1)) {
                    (np.0, p.1)
                } else if open((p.0, np.1)) {
                    (p.0, np.1)
                } else {
                    p
                };
            }
            let a = &mut self.agents[i];
            a.v = ((np.0 - p.0) / dt, (np.1 - p.1) / dt);
            a.p = np;
            if len((a.p.0 - a.anchor.0, a.p.1 - a.anchor.1)) > self.params.stuck_distance {
                a.anchor = a.p;
                a.anchor_tick = tick;
            }
            let (cx, cy) = (np.0.floor() as usize, np.1.floor() as usize);
            if self.field.dir[self.grid.idx(cx, cy)] == DIR_GOAL {
                a.arrived_at = Some(tick);
            }
        }
        // Overlap metrics (pairs counted once).
        self.rebuild_hash();
        let mut pairs = 0;
        let mut maxpen: f64 = 0.0;
        for i in 0..self.agents.len() {
            if self.agents[i].arrived_at.is_some() {
                continue;
            }
            self.for_neighbors(i, r2, |j, _, dl| {
                if j > i {
                    pairs += 1;
                    maxpen = maxpen.max(r2 - dl);
                }
            });
        }
        self.metrics.collision_pair_ticks += pairs;
        self.metrics.max_penetration = self.metrics.max_penetration.max(maxpen);
    }

    pub fn run(&mut self, ticks: usize) -> &Metrics {
        let mut last = 0;
        for t in 0..ticks {
            self.step(t);
            last = t;
            if self.agents.iter().all(|a| a.arrived_at.is_some()) {
                break;
            }
        }
        let m = &mut self.metrics;
        m.ticks = last + 1;
        let times: Vec<usize> = self.agents.iter().filter_map(|a| a.arrived_at).collect();
        m.arrived = times.len();
        m.mean_arrival_time = if times.is_empty() {
            0.0
        } else {
            times.iter().sum::<usize>() as f64 / times.len() as f64 * self.params.dt
        };
        m.throughput = m.arrived as f64 / (m.ticks as f64 * self.params.dt);
        let window = self.params.stuck_window;
        m.stuck = self
            .agents
            .iter()
            .filter(|a| a.arrived_at.is_none() && last.saturating_sub(a.anchor_tick) >= window)
            .count();
        &self.metrics
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ttc_math() {
        // Approaching head-on from 3 apart at speed 1, radii sum 1 -> touch at t = 2.
        let t = time_to_collision((3.0, 0.0), (-1.0, 0.0), 1.0);
        assert!((t - 2.0).abs() < 1e-9);
        assert!(time_to_collision((3.0, 0.0), (1.0, 0.0), 1.0).is_infinite());
        assert_eq!(time_to_collision((0.5, 0.0), (1.0, 0.0), 1.0), 0.0);
    }

    #[test]
    fn crowd_reaches_goal_deterministically() {
        let g =
            Grid::parse("..........\n.AA.......\n.AA....GG.\n.AA....GG.\n..........\n").unwrap();
        let spawns = g.markers[&'A'].clone();
        let goals = g.markers[&'G'].clone();
        let mut c1 = Crowd::new(&g, &goals, &spawns, Params::default(), 5);
        let m1 = c1.run(600);
        assert_eq!(m1.arrived, 6);
        assert_eq!(m1.stuck, 0);
        let t1 = m1.mean_arrival_time;
        let mut c2 = Crowd::new(&g, &goals, &spawns, Params::default(), 5);
        assert_eq!(c2.run(600).mean_arrival_time, t1);
    }

    #[test]
    fn walled_off_agents_get_stuck() {
        let g = Grid::parse("A#....\n##..G.\n......\n").unwrap();
        let mut c = Crowd::new(&g, &[(4, 1)], &[(0, 0)], Params::default(), 1);
        let m = c.run(200);
        assert_eq!(m.arrived, 0);
        assert_eq!(m.stuck, 1);
    }
}

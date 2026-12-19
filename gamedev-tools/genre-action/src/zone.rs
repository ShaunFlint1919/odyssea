//! Battle-royale zone (circle) planner.
//!
//! The terrain mask is an ASCII grid: `.` walkable land, `~` water and `#`
//! cliffs (both impassable). Each phase has a radius in metres, wait/shrink
//! times and damage per second outside the circle. Centers are either fixed
//! in the plan or generated from a seed: each new circle is fully inside the
//! previous one, sits on land in the main landmass and must contain enough
//! walkable ground. Geodesic travel distance (multi-source BFS over walkable
//! cells) to each new circle is measured for seeded player samples.

use crate::common::{parse_grid, GaError, Result, Rng};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Debug, Clone, Deserialize)]
pub struct Phase {
    pub radius_m: f64,
    pub wait_s: f64,
    pub shrink_s: f64,
    pub damage_per_s: f64,
    /// Optional fixed center in cell coordinates (col, row).
    #[serde(default)]
    pub center: Option<(f64, f64)>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Plan {
    pub cell_m: f64,
    pub run_speed_mps: f64,
    #[serde(default = "minfrac")]
    pub min_land_fraction: f64,
    #[serde(default = "maxstrand")]
    pub max_stranded: f64,
    #[serde(default = "players")]
    pub players: usize,
    pub phases: Vec<Phase>,
}

fn minfrac() -> f64 {
    0.5
}
fn maxstrand() -> f64 {
    0.1
}
fn players() -> usize {
    200
}

pub struct Terrain {
    pub w: usize,
    pub h: usize,
    pub walk: Vec<bool>,
    pub component: Vec<u32>,
    pub main: u32,
}

impl Terrain {
    pub fn parse(text: &str) -> Result<Terrain> {
        let g = parse_grid(text, '~');
        let h = g.len();
        let w = g.first().map_or(0, |r| r.len());
        if w == 0 || h == 0 {
            return Err(GaError::Invalid("empty terrain".into()));
        }
        let mut walk = Vec::with_capacity(w * h);
        for (r, row) in g.iter().enumerate() {
            for (c, ch) in row.iter().enumerate() {
                match ch {
                    '.' => walk.push(true),
                    '~' | '#' => walk.push(false),
                    o => {
                        return Err(GaError::Invalid(format!(
                            "unknown terrain '{o}' at {c},{r}"
                        )))
                    }
                }
            }
        }
        // Label connected components of walkable land; main = largest.
        let mut component = vec![u32::MAX; w * h];
        let mut sizes = Vec::new();
        let mut q = VecDeque::new();
        for s in 0..w * h {
            if !walk[s] || component[s] != u32::MAX {
                continue;
            }
            let id = sizes.len() as u32;
            let mut n = 0usize;
            component[s] = id;
            q.push_back(s);
            while let Some(u) = q.pop_front() {
                n += 1;
                for v in neighbors(u, w, h).into_iter().flatten() {
                    if walk[v] && component[v] == u32::MAX {
                        component[v] = id;
                        q.push_back(v);
                    }
                }
            }
            sizes.push(n);
        }
        let main = sizes
            .iter()
            .enumerate()
            .max_by_key(|(_, &n)| n)
            .map(|(i, _)| i as u32)
            .ok_or_else(|| GaError::Invalid("no walkable land".into()))?;
        Ok(Terrain {
            w,
            h,
            walk,
            component,
            main,
        })
    }
    fn idx(&self, c: f64, r: f64) -> Option<usize> {
        if c < 0.0 || r < 0.0 || c >= self.w as f64 || r >= self.h as f64 {
            None
        } else {
            Some(r as usize * self.w + c as usize)
        }
    }
    /// Fraction of cells inside a circle (radius in cells) that are walkable.
    pub fn land_fraction(&self, cx: f64, cy: f64, rc: f64) -> f64 {
        let (mut land, mut total) = (0usize, 0usize);
        // Only cells within the circle's bounding box (plus a one-cell margin, so float
        // rounding can never exclude a qualifying cell) can pass the exact test below.
        let (rows, cols) = if rc.is_finite() && cx.is_finite() && cy.is_finite() {
            // `rc * rc` is what is tested, so a negative radius spans |rc| as well.
            let rr = rc.abs();
            let span = |centre: f64, n: usize| {
                let lo = (centre - rr - 1.5).floor().max(0.0).min(n as f64) as usize;
                let hi = (centre + rr + 1.5).ceil().max(0.0).min(n as f64) as usize;
                lo..hi.max(lo)
            };
            (span(cy, self.h), span(cx, self.w))
        } else {
            (0..self.h, 0..self.w)
        };
        for row in rows {
            let r = row as f64 + 0.5;
            for col in cols.clone() {
                let c = col as f64 + 0.5;
                if (c - cx).powi(2) + (r - cy).powi(2) <= rc * rc {
                    total += 1;
                    land += self.walk[row * self.w + col] as usize;
                }
            }
        }
        if total == 0 {
            0.0
        } else {
            land as f64 / total as f64
        }
    }
    /// Multi-source BFS distance (cells, 4-neighbour) to any walkable cell inside the circle.
    pub fn distance_field(
        &self,
        cx: f64,
        cy: f64,
        rc: f64,
        dist: &mut [u32],
        q: &mut VecDeque<usize>,
    ) {
        dist.fill(u32::MAX);
        q.clear();
        for (i, d) in dist.iter_mut().enumerate() {
            let (c, r) = ((i % self.w) as f64 + 0.5, (i / self.w) as f64 + 0.5);
            if self.walk[i] && (c - cx).powi(2) + (r - cy).powi(2) <= rc * rc {
                *d = 0;
                q.push_back(i);
            }
        }
        while let Some(u) = q.pop_front() {
            for v in neighbors(u, self.w, self.h).into_iter().flatten() {
                if self.walk[v] && dist[v] == u32::MAX {
                    dist[v] = dist[u] + 1;
                    q.push_back(v);
                }
            }
        }
    }
}

fn neighbors(u: usize, w: usize, h: usize) -> [Option<usize>; 4] {
    let (c, r) = (u % w, u / w);
    [
        (c > 0).then(|| u - 1),
        (c + 1 < w).then(|| u + 1),
        (r > 0).then(|| u - w),
        (r + 1 < h).then(|| u + w),
    ]
}

#[derive(Debug, Clone, Serialize)]
pub struct PhaseReport {
    pub phase: usize,
    pub center: (f64, f64),
    pub radius_m: f64,
    pub land_fraction: f64,
    pub avg_travel_m: f64,
    pub max_travel_m: f64,
    pub stranded_fraction: f64,
    pub damage_per_s: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZoneReport {
    pub seed: u64,
    pub phases: Vec<PhaseReport>,
    pub problems: Vec<String>,
}

pub fn plan_zones(t: &Terrain, p: &Plan, seed: u64) -> Result<ZoneReport> {
    if p.phases.is_empty() || p.cell_m <= 0.0 || p.run_speed_mps <= 0.0 {
        return Err(GaError::Invalid(
            "need phases, cell_m > 0 and run_speed_mps > 0".into(),
        ));
    }
    let mut rng = Rng::new(seed);
    let mut problems = Vec::new();
    let mut reports = Vec::new();
    let mut dist = vec![u32::MAX; t.w * t.h];
    let mut q = VecDeque::with_capacity(t.w * t.h);
    let land: Vec<usize> = (0..t.w * t.h)
        .filter(|&i| t.component[i] == t.main)
        .collect();
    // Player positions start on random main-land cells.
    let mut pos: Vec<usize> = (0..p.players)
        .map(|_| land[rng.below(land.len() as u64) as usize])
        .collect();
    let (mut pcx, mut pcy, mut prc) = (t.w as f64 / 2.0, t.h as f64 / 2.0, f64::INFINITY);
    for (i, ph) in p.phases.iter().enumerate() {
        let rc = ph.radius_m / p.cell_m;
        if rc >= prc {
            problems.push(format!("phase {i}: radius does not shrink"));
        }
        let ok_center = |cx: f64, cy: f64| -> bool {
            let on_main = t.idx(cx, cy).is_some_and(|k| t.component[k] == t.main);
            let nested = prc.is_infinite()
                || ((cx - pcx).powi(2) + (cy - pcy).powi(2)).sqrt() + rc <= prc + 1e-9;
            on_main && nested && t.land_fraction(cx, cy, rc) >= p.min_land_fraction
        };
        let (cx, cy) = match ph.center {
            Some((cx, cy)) => {
                if !ok_center(cx, cy) {
                    let why = match t.idx(cx, cy) {
                        None => "outside the map".to_string(),
                        Some(k) if !t.walk[k] => "on impassable terrain".to_string(),
                        Some(k) if t.component[k] != t.main => {
                            "unreachable from the main landmass".to_string()
                        }
                        _ => "not nested or too little land".to_string(),
                    };
                    problems.push(format!("phase {i}: fixed center ({cx},{cy}) is {why}"));
                }
                (cx, cy)
            }
            None => {
                let mut found = None;
                for _ in 0..4000 {
                    let (cx, cy) = if prc.is_infinite() {
                        (
                            rng.range_f64(0.0, t.w as f64),
                            rng.range_f64(0.0, t.h as f64),
                        )
                    } else {
                        let ang = rng.range_f64(0.0, std::f64::consts::TAU);
                        let d = (prc - rc).max(0.0) * rng.f64().sqrt();
                        (pcx + d * ang.cos(), pcy + d * ang.sin())
                    };
                    if ok_center(cx, cy) {
                        found = Some((cx, cy));
                        break;
                    }
                }
                match found {
                    Some(c) => c,
                    None => {
                        problems.push(format!(
                            "phase {i}: no valid center found after 4000 samples"
                        ));
                        (pcx, pcy)
                    }
                }
            }
        };
        t.distance_field(cx, cy, rc, &mut dist, &mut q);
        let budget_cells = p.run_speed_mps * (ph.wait_s + ph.shrink_s) / p.cell_m;
        let (mut sum, mut max, mut stranded, mut n) = (0.0, 0.0f64, 0usize, 0usize);
        for pp in pos.iter_mut() {
            let d = dist[*pp];
            n += 1;
            if d == u32::MAX {
                stranded += 1;
                continue;
            }
            let dm = d as f64 * p.cell_m;
            sum += dm;
            max = max.max(dm);
            if d as f64 > budget_cells {
                stranded += 1;
            }
            // Walk the player into the circle by descending the distance field.
            while dist[*pp] > 0 {
                let cur = dist[*pp];
                if let Some(v) = neighbors(*pp, t.w, t.h)
                    .into_iter()
                    .flatten()
                    .find(|&v| dist[v] < cur)
                {
                    *pp = v;
                } else {
                    break;
                }
            }
        }
        let reached = n - pos.iter().filter(|&&pp| dist[pp] == u32::MAX).count();
        let frac = stranded as f64 / n.max(1) as f64;
        if frac > p.max_stranded {
            problems.push(format!(
                "phase {i}: {:.0}% of players cannot reach the circle in time",
                frac * 100.0
            ));
        }
        reports.push(PhaseReport {
            phase: i,
            center: ((cx * 100.0).round() / 100.0, (cy * 100.0).round() / 100.0),
            radius_m: ph.radius_m,
            land_fraction: t.land_fraction(cx, cy, rc),
            avg_travel_m: sum / reached.max(1) as f64,
            max_travel_m: max,
            stranded_fraction: frac,
            damage_per_s: ph.damage_per_s,
        });
        (pcx, pcy, prc) = (cx, cy, rc);
    }
    Ok(ZoneReport {
        seed,
        phases: reports,
        problems,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn island() -> Terrain {
        let mut s = String::new();
        for r in 0..20 {
            for c in 0..20 {
                s.push(if (2..18).contains(&r) && (2..18).contains(&c) {
                    '.'
                } else {
                    '~'
                });
            }
            s.push('\n');
        }
        Terrain::parse(&s).unwrap()
    }

    fn plan(center: Option<(f64, f64)>) -> Plan {
        Plan {
            cell_m: 10.0,
            run_speed_mps: 6.0,
            min_land_fraction: 0.5,
            max_stranded: 0.2,
            players: 50,
            phases: vec![
                Phase {
                    radius_m: 80.0,
                    wait_s: 60.0,
                    shrink_s: 60.0,
                    damage_per_s: 1.0,
                    center: None,
                },
                Phase {
                    radius_m: 30.0,
                    wait_s: 45.0,
                    shrink_s: 30.0,
                    damage_per_s: 3.0,
                    center,
                },
            ],
        }
    }

    #[test]
    fn seeded_plan_is_valid_and_deterministic() {
        let t = island();
        let a = plan_zones(&t, &plan(None), 3).unwrap();
        let b = plan_zones(&t, &plan(None), 3).unwrap();
        assert!(a.problems.is_empty(), "{:?}", a.problems);
        assert_eq!(a.phases[1].center, b.phases[1].center);
        assert!(a.phases[1].land_fraction >= 0.5);
    }

    #[test]
    fn water_center_is_rejected() {
        let t = island();
        let r = plan_zones(&t, &plan(Some((0.5, 0.5))), 3).unwrap();
        assert!(r.problems.iter().any(|p| p.contains("impassable")));
    }

    #[test]
    fn components_found() {
        let t = Terrain::parse("..~..\n..~..\n..~.~\n").unwrap();
        assert_ne!(t.component[0], t.component[3]);
        assert_eq!(t.component[0], t.main);
    }
}

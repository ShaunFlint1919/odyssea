//! Tunneling-risk analysis for discrete collision detection, plus exact
//! swept-sphere tests used by a Monte-Carlo bench that measures how often
//! a discrete end-of-step overlap test misses a hit.

use crate::common::{Rng, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct Mover {
    pub name: String,
    /// m/s
    pub speed: f64,
    /// collision radius (half the thinnest extent) in m
    pub radius: f64,
    /// already uses continuous collision detection
    #[serde(default)]
    pub ccd: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Collider {
    pub name: String,
    /// thinnest extent along any approach direction, m
    pub thickness: f64,
}

fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Deserialize)]
pub struct CcdConfig {
    pub timestep: f64,
    #[serde(default = "one")]
    pub substeps: u32,
    #[serde(default, rename = "mover")]
    pub movers: Vec<Mover>,
    #[serde(default, rename = "collider")]
    pub colliders: Vec<Collider>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Risk {
    Safe,
    /// penetration can exceed half the combined depth: may be pushed out the far side
    PushThrough,
    /// travel per step exceeds the combined depth: can skip the collider entirely
    Tunnel,
}

#[derive(Debug, Clone, Serialize)]
pub struct PairRisk {
    pub mover: String,
    pub collider: String,
    pub travel_per_step: f64,
    pub combined_depth: f64,
    pub risk: Risk,
    pub max_safe_speed: f64,
    pub substeps_needed: u32,
    pub has_ccd: bool,
}

/// Classifies one mover/collider pair at step `h` (seconds per substep).
pub fn classify(m: &Mover, c: &Collider, h: f64) -> PairRisk {
    let travel = m.speed.abs() * h;
    let depth = 2.0 * m.radius + c.thickness;
    let risk = if travel > depth {
        Risk::Tunnel
    } else if travel > 0.5 * depth {
        Risk::PushThrough
    } else {
        Risk::Safe
    };
    PairRisk {
        mover: m.name.clone(),
        collider: c.name.clone(),
        travel_per_step: travel,
        combined_depth: depth,
        risk,
        max_safe_speed: if h > 0.0 { depth / h } else { f64::INFINITY },
        substeps_needed: if depth > 0.0 {
            (travel / depth).ceil().max(1.0) as u32
        } else {
            u32::MAX
        },
        has_ccd: m.ccd,
    }
}

pub fn analyze(cfg: &CcdConfig) -> Vec<PairRisk> {
    let h = cfg.timestep / cfg.substeps.max(1) as f64;
    let mut out = Vec::with_capacity(cfg.movers.len() * cfg.colliders.len());
    for m in &cfg.movers {
        for c in &cfg.colliders {
            out.push(classify(m, c, h));
        }
    }
    out
}

/// Exact time of impact in [0,1] of a sphere (radius `r`) moving from `p0` by `d`
/// against the slab `lo <= x·n <= hi` (n unit). Returns 0 when starting inside.
pub fn swept_sphere_slab(p0: Vec3, d: Vec3, r: f64, n: Vec3, lo: f64, hi: f64) -> Option<f64> {
    let s0 = p0.dot(n);
    let ds = d.dot(n);
    let (a, b) = (lo - r, hi + r);
    if s0 >= a && s0 <= b {
        return Some(0.0);
    }
    if ds.abs() < 1e-15 {
        return None;
    }
    let t = if s0 < a { (a - s0) / ds } else { (b - s0) / ds };
    (0.0..=1.0).contains(&t).then_some(t)
}

/// Exact time of impact in [0,1] of a moving sphere against a static sphere.
pub fn swept_sphere_sphere(p0: Vec3, d: Vec3, r: f64, c: Vec3, rc: f64) -> Option<f64> {
    let m = p0 - c;
    let rr = r + rc;
    let cterm = m.dot(m) - rr * rr;
    if cterm <= 0.0 {
        return Some(0.0);
    }
    let a = d.dot(d);
    let b = m.dot(d);
    if a < 1e-30 || b >= 0.0 {
        return None;
    }
    let disc = b * b - a * cterm;
    if disc < 0.0 {
        return None;
    }
    let t = (-b - disc.sqrt()) / a;
    (t <= 1.0).then_some(t.max(0.0))
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchRow {
    pub substeps: u32,
    pub swept_hits: u32,
    pub discrete_hits: u32,
    pub missed: u32,
    pub miss_rate: f64,
}

/// Monte-Carlo bench: spheres fired at a wall slab `0 <= x <= thickness` from random
/// start offsets and angles (within 60 deg of the normal). Compares a discrete test
/// (overlap at any substep end) against the exact swept test over the whole step.
pub fn bench(
    speed: f64,
    radius: f64,
    thickness: f64,
    dt: f64,
    max_substeps: u32,
    trials: u32,
    seed: u64,
) -> Vec<BenchRow> {
    let n = Vec3::new(1.0, 0.0, 0.0);
    let travel = speed * dt;
    let subs = max_substeps.max(1) as usize;
    // Every substep count replays the same trial sequence, so each trial is
    // drawn (and swept-tested) once and then checked against every count.
    let mut swept = 0u32;
    let mut disc = vec![0u32; subs];
    let mut rng = Rng::new(seed);
    for _ in 0..trials {
        let theta = rng.range(-1.047, 1.047);
        let dir = Vec3::new(theta.cos(), theta.sin(), 0.0);
        let start = Vec3::new(-radius - 1e-9 - rng.next_f64() * travel, 0.0, 0.0);
        let d = dir * travel;
        let hit = swept_sphere_slab(start, d, radius, n, 0.0, thickness).is_some();
        if !hit {
            continue;
        }
        swept += 1;
        for (si, count) in disc.iter_mut().enumerate() {
            let sub = si as u32 + 1;
            for k in 1..=sub {
                let p = start + d * (k as f64 / sub as f64);
                let x = p.dot(n);
                if x + radius >= 0.0 && x - radius <= thickness {
                    *count += 1;
                    break;
                }
            }
        }
    }
    (1..=subs as u32)
        .zip(disc)
        .map(|(sub, disc)| {
            let missed = swept - disc;
            BenchRow {
                substeps: sub,
                swept_hits: swept,
                discrete_hits: disc,
                missed,
                miss_rate: if swept > 0 {
                    missed as f64 / swept as f64
                } else {
                    0.0
                },
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification_thresholds() {
        let m = Mover {
            name: "b".into(),
            speed: 300.0,
            radius: 0.01,
            ccd: false,
        };
        let wall = Collider {
            name: "w".into(),
            thickness: 0.2,
        };
        let r = classify(&m, &wall, 1.0 / 60.0);
        assert_eq!(r.risk, Risk::Tunnel);
        assert_eq!(r.substeps_needed, 23); // 5 m / 0.22 m
        let slow = Mover { speed: 6.0, ..m };
        assert_eq!(classify(&slow, &wall, 1.0 / 60.0).risk, Risk::Safe);
    }

    #[test]
    fn swept_tests_are_exact() {
        let t = swept_sphere_sphere(
            Vec3::new(-5.0, 0.0, 0.0),
            Vec3::new(10.0, 0.0, 0.0),
            0.5,
            Vec3::ZERO,
            0.5,
        )
        .unwrap();
        assert!((t - 0.4).abs() < 1e-12);
        let s = swept_sphere_slab(
            Vec3::new(-1.0, 0.0, 0.0),
            Vec3::new(4.0, 0.0, 0.0),
            0.5,
            Vec3::new(1.0, 0.0, 0.0),
            0.0,
            0.1,
        )
        .unwrap();
        assert!((s - 0.125).abs() < 1e-12);
        assert!(swept_sphere_sphere(
            Vec3::ZERO,
            Vec3::new(1.0, 0.0, 0.0),
            0.1,
            Vec3::new(0.0, 5.0, 0.0),
            0.1
        )
        .is_none());
    }

    #[test]
    fn bench_shows_substeps_reduce_misses() {
        let rows = bench(200.0, 0.02, 0.1, 1.0 / 60.0, 8, 2000, 3);
        assert!(rows[0].miss_rate > 0.5);
        assert!(rows[7].miss_rate < rows[0].miss_rate);
    }
}

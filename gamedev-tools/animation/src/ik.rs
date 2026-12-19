//! IK bench: FABRIK and CCD solvers for point chains with per-joint cone
//! limits, plus a seeded random-target benchmark.

use crate::common::{AnimError, Quat, Result, Rng, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chain {
    pub name: String,
    /// Joint positions from root to end effector.
    pub joints: Vec<Vec3>,
    pub target: Vec3,
    /// Optional max bend (degrees) per joint, aligned with `joints`;
    /// entry i limits the angle between bone (i-1,i) and bone (i,i+1).
    #[serde(default)]
    pub limits_deg: Vec<Option<f64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IkFile {
    pub chains: Vec<Chain>,
    #[serde(default = "default_tol")]
    pub tolerance: f64,
    #[serde(default = "default_iters")]
    pub max_iterations: usize,
}

fn default_tol() -> f64 {
    0.01
}
fn default_iters() -> usize {
    64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Solver {
    Fabrik,
    Ccd,
}

#[derive(Debug, Clone, Serialize)]
pub struct Solution {
    pub chain: String,
    pub solver: Solver,
    pub reachable: bool,
    pub converged: bool,
    pub iterations: usize,
    pub error: f64,
    pub max_length_error: f64,
    pub max_limit_violation_deg: f64,
    pub joints: Vec<Vec3>,
}

impl Chain {
    pub fn validate(&self) -> Result<()> {
        if self.joints.len() < 2 {
            return Err(AnimError::Invalid(format!(
                "chain '{}' needs >= 2 joints",
                self.name
            )));
        }
        if !self.limits_deg.is_empty() && self.limits_deg.len() != self.joints.len() {
            return Err(AnimError::Invalid(format!(
                "chain '{}': limits_deg must have one entry per joint",
                self.name
            )));
        }
        if self.joints.iter().any(|j| !j.is_finite()) || !self.target.is_finite() {
            return Err(AnimError::Invalid(format!(
                "chain '{}' has non-finite data",
                self.name
            )));
        }
        Ok(())
    }
    fn limit(&self, i: usize) -> Option<f64> {
        self.limits_deg
            .get(i)
            .copied()
            .flatten()
            .map(f64::to_radians)
    }
}

/// Clamp `dir` to lie within `max` radians of `axis` (both unit vectors).
pub fn clamp_cone(dir: Vec3, axis: Vec3, max: f64) -> Vec3 {
    clamp_cone_with(dir, axis, &Limit::new(max))
}

/// A cone limit with a precomputed early-out threshold.
#[derive(Debug, Clone, Copy)]
struct Limit {
    max: f64,
    /// Any clamped cosine at or above this is certainly within `max` (its
    /// computed acos is below `max` by ~1e-9 rad), so the acos can be
    /// skipped; `INFINITY` disables the shortcut.
    inside_cos: f64,
}

impl Limit {
    fn new(max: f64) -> Self {
        let inside_cos = if (0.0..=std::f64::consts::PI).contains(&max) {
            max.cos() + 1e-9
        } else {
            f64::INFINITY
        };
        Limit { max, inside_cos }
    }
}

fn clamp_cone_with(dir: Vec3, axis: Vec3, lim: &Limit) -> Vec3 {
    let max = lim.max;
    let c = dir.dot(axis).clamp(-1.0, 1.0);
    if c >= lim.inside_cos {
        return dir;
    }
    let ang = c.acos();
    if ang <= max {
        return dir;
    }
    let mut perp = axis.cross(dir);
    if perp.length() < 1e-9 {
        perp = axis.cross(Vec3::new(1.0, 0.0, 0.0));
        if perp.length() < 1e-9 {
            perp = axis.cross(Vec3::new(0.0, 1.0, 0.0));
        }
    }
    Quat::from_axis_angle(perp, max).rotate(axis).normalized()
}

fn bone_lengths(j: &[Vec3]) -> Vec<f64> {
    j.windows(2).map(|w| w[0].distance(w[1])).collect()
}

fn limit_violation(chain: &Chain, p: &[Vec3]) -> f64 {
    let mut worst = 0.0f64;
    for i in 1..p.len() - 1 {
        if let Some(lim) = chain.limit(i) {
            let a = (p[i] - p[i - 1]).normalized();
            let b = (p[i + 1] - p[i]).normalized();
            let ang = a.dot(b).clamp(-1.0, 1.0).acos();
            worst = worst.max((ang - lim).to_degrees());
        }
    }
    worst.max(0.0)
}

/// Per-joint limits of a chain, resolved once per solve.
fn limits(chain: &Chain, n: usize) -> Vec<Option<Limit>> {
    (0..n).map(|i| chain.limit(i).map(Limit::new)).collect()
}

fn fabrik(chain: &Chain, len: &[f64], tol: f64, max_it: usize, p: &mut [Vec3]) -> (usize, bool) {
    let n = p.len();
    let lims = limits(chain, n);
    let root = chain.joints[0];
    let t = chain.target;
    for it in 1..=max_it {
        // Forward: drag the end effector to the target.
        p[n - 1] = t;
        for i in (0..n - 1).rev() {
            let mut d = (p[i] - p[i + 1]).normalized();
            if i + 2 < n {
                if let Some(lim) = &lims[i + 1] {
                    d = clamp_cone_with(d, (p[i + 1] - p[i + 2]).normalized(), lim);
                }
            }
            p[i] = p[i + 1] + d * len[i];
        }
        // Backward: re-anchor the root, applying cone limits.
        p[0] = root;
        for i in 0..n - 1 {
            let mut d = (p[i + 1] - p[i]).normalized();
            if i > 0 {
                if let Some(lim) = &lims[i] {
                    d = clamp_cone_with(d, (p[i] - p[i - 1]).normalized(), lim);
                }
            }
            p[i + 1] = p[i] + d * len[i];
        }
        if p[n - 1].distance(t) <= tol {
            return (it, true);
        }
    }
    (max_it, false)
}

fn ccd(chain: &Chain, len: &[f64], tol: f64, max_it: usize, p: &mut [Vec3]) -> (usize, bool) {
    let n = p.len();
    let lims = limits(chain, n);
    let t = chain.target;
    for it in 1..=max_it {
        for i in (0..n - 1).rev() {
            let to_end = p[n - 1] - p[i];
            let to_tgt = t - p[i];
            if to_end.length() < 1e-9 || to_tgt.length() < 1e-9 {
                continue;
            }
            let q = Quat::from_to(to_end, to_tgt);
            for k in i + 1..n {
                p[k] = p[i] + q.rotate(p[k] - p[i]);
            }
            if i > 0 {
                if let Some(lim) = &lims[i] {
                    let parent = (p[i] - p[i - 1]).normalized();
                    let cur = (p[i + 1] - p[i]).normalized();
                    let fixed = clamp_cone_with(cur, parent, lim);
                    let q = Quat::from_to(cur, fixed);
                    for k in i + 1..n {
                        p[k] = p[i] + q.rotate(p[k] - p[i]);
                    }
                }
            }
            // Re-normalize bone lengths to stop numeric drift.
            for k in i..n - 1 {
                let d = (p[k + 1] - p[k]).normalized();
                let delta = p[k] + d * len[k] - p[k + 1];
                p[k + 1] = p[k + 1] + delta;
            }
        }
        if p[n - 1].distance(t) <= tol {
            return (it, true);
        }
    }
    (max_it, false)
}

pub fn solve(chain: &Chain, solver: Solver, tol: f64, max_it: usize) -> Result<Solution> {
    chain.validate()?;
    let len = bone_lengths(&chain.joints);
    let total: f64 = len.iter().sum();
    let reachable = chain.joints[0].distance(chain.target) <= total + tol;
    let mut p = chain.joints.clone();
    let (iterations, converged) = match solver {
        Solver::Fabrik => fabrik(chain, &len, tol, max_it, &mut p),
        Solver::Ccd => ccd(chain, &len, tol, max_it, &mut p),
    };
    let max_length_error = bone_lengths(&p)
        .iter()
        .zip(&len)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max);
    Ok(Solution {
        chain: chain.name.clone(),
        solver,
        reachable,
        converged,
        iterations,
        error: p[p.len() - 1].distance(chain.target),
        max_length_error,
        max_limit_violation_deg: limit_violation(chain, &p),
        joints: p,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchResult {
    pub chain: String,
    pub solver: Solver,
    pub samples: usize,
    pub converged: usize,
    pub mean_iterations: f64,
    pub max_iterations_used: usize,
    pub mean_error: f64,
}

/// Solve against `samples` random targets inside the chain's reach sphere.
pub fn bench(
    chain: &Chain,
    solver: Solver,
    samples: usize,
    seed: u64,
    tol: f64,
    max_it: usize,
) -> Result<BenchResult> {
    chain.validate()?;
    let total: f64 = bone_lengths(&chain.joints).iter().sum();
    let mut rng = Rng::new(seed);
    let (mut conv, mut iters, mut worst, mut err) = (0, 0usize, 0, 0.0);
    let mut c = chain.clone();
    for _ in 0..samples {
        // Uniform direction, radius in [0.2, 0.95] of reach.
        let z = rng.range(-1.0, 1.0);
        let a = rng.range(0.0, std::f64::consts::TAU);
        let rr = (1.0 - z * z).sqrt();
        let r = total * rng.range(0.2, 0.95);
        c.target = chain.joints[0] + Vec3::new(rr * a.cos(), z, rr * a.sin()) * r;
        let s = solve(&c, solver, tol, max_it)?;
        conv += s.converged as usize;
        iters += s.iterations;
        worst = worst.max(s.iterations);
        err += s.error;
    }
    let n = samples.max(1) as f64;
    Ok(BenchResult {
        chain: chain.name.clone(),
        solver,
        samples,
        converged: conv,
        mean_iterations: iters as f64 / n,
        max_iterations_used: worst,
        mean_error: err / n,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cone_shortcut_agrees_with_acos() {
        let mut rng = crate::common::Rng::new(4);
        let maxes = [0.0, 1e-6, 0.3, 1.0, 2.5, std::f64::consts::PI, 4.0, -0.2];
        for &max in &maxes {
            let lim = Limit::new(max);
            let edge = max.cos();
            for k in 0..20000 {
                let c: f64 = match k % 4 {
                    0 => rng.range(-1.0, 1.0),
                    1 => edge + rng.range(-1e-8, 1e-8),
                    2 => f64::from_bits(edge.to_bits().wrapping_add(k % 64) - 32),
                    _ => 1.0 - rng.range(0.0, 1e-12),
                };
                let c = c.clamp(-1.0, 1.0);
                if c >= lim.inside_cos {
                    assert!(c.acos() <= max, "max {max} c {c}");
                }
            }
        }
    }

    fn arm(target: Vec3) -> Chain {
        Chain {
            name: "arm".into(),
            joints: vec![
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(0.0, 3.0, 0.0),
                Vec3::new(0.0, 5.0, 0.0),
                Vec3::new(0.0, 6.0, 0.0),
            ],
            target,
            limits_deg: vec![],
        }
    }

    #[test]
    fn both_solvers_reach_reachable_target() {
        for s in [Solver::Fabrik, Solver::Ccd] {
            let sol = solve(&arm(Vec3::new(2.0, 3.0, 1.0)), s, 1e-3, 200).unwrap();
            assert!(sol.reachable && sol.converged, "{s:?} {sol:?}");
            assert!(
                sol.max_length_error < 1e-6,
                "{s:?} {}",
                sol.max_length_error
            );
        }
    }

    #[test]
    fn unreachable_target_stretches_toward_it() {
        let sol = solve(&arm(Vec3::new(0.0, 0.0, 10.0)), Solver::Fabrik, 1e-3, 50).unwrap();
        assert!(!sol.reachable && !sol.converged);
        assert!((sol.error - 4.0).abs() < 1e-6);
    }

    #[test]
    fn cone_limits_are_respected() {
        let mut c = arm(Vec3::new(1.0, 1.0, 0.0));
        c.limits_deg = vec![None, Some(30.0), Some(30.0), None];
        for s in [Solver::Fabrik, Solver::Ccd] {
            let sol = solve(&c, s, 1e-3, 100).unwrap();
            assert!(
                sol.max_limit_violation_deg < 1e-6,
                "{s:?} {}",
                sol.max_limit_violation_deg
            );
        }
        let d = clamp_cone(Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), 0.5);
        assert!((d.dot(Vec3::new(0.0, 1.0, 0.0)) - 0.5f64.cos()).abs() < 1e-9);
    }

    #[test]
    fn bench_is_deterministic() {
        let c = arm(Vec3::ZERO);
        let a = bench(&c, Solver::Fabrik, 20, 9, 1e-3, 100).unwrap();
        let b = bench(&c, Solver::Fabrik, 20, 9, 1e-3, 100).unwrap();
        assert_eq!(a.mean_iterations, b.mean_iterations);
        assert!(a.converged >= 18);
    }
}

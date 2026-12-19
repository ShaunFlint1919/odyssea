//! Solver-instability risk analysis for a scene description: timestep and
//! iteration budget, tiny/huge/thin bodies, far-from-origin precision loss,
//! per-step travel vs size, joint mass ratios and stack heights.

use crate::common::{Diagnostic, Severity};
use serde::Deserialize;
use std::collections::BTreeMap;

fn d_dt() -> f64 {
    1.0 / 60.0
}
fn d_vel() -> u32 {
    8
}
fn d_pos() -> u32 {
    3
}
fn d_sub() -> u32 {
    1
}

#[derive(Debug, Clone, Deserialize)]
pub struct Solver {
    #[serde(default = "d_dt")]
    pub dt: f64,
    #[serde(default = "d_vel")]
    pub velocity_iterations: u32,
    #[serde(default = "d_pos")]
    pub position_iterations: u32,
    #[serde(default = "d_sub")]
    pub substeps: u32,
}

impl Default for Solver {
    fn default() -> Self {
        Self {
            dt: d_dt(),
            velocity_iterations: d_vel(),
            position_iterations: d_pos(),
            substeps: d_sub(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Body {
    pub name: String,
    #[serde(default)]
    pub mass: f64,
    /// full extents (m)
    pub size: [f64; 3],
    #[serde(default)]
    pub position: [f64; 3],
    #[serde(default)]
    pub velocity: [f64; 3],
    #[serde(default, rename = "static")]
    pub is_static: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Joint {
    pub a: String,
    pub b: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Scene {
    #[serde(default)]
    pub solver: Solver,
    pub bodies: Vec<Body>,
    #[serde(default)]
    pub joints: Vec<Joint>,
    /// each stack lists body names bottom to top
    #[serde(default)]
    pub stacks: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub mass_ratio_warn: f64,
    pub mass_ratio_error: f64,
    pub min_size: f64,
    pub max_size: f64,
    pub max_coord: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            mass_ratio_warn: 10.0,
            mass_ratio_error: 100.0,
            min_size: 0.01,
            max_size: 100.0,
            max_coord: 5000.0,
        }
    }
}

fn push(d: &mut Vec<Diagnostic>, s: Severity, code: &'static str, m: String) {
    d.push(Diagnostic::new(s, code, m));
}

/// Severity for `value` given a warning and an error threshold (value grows worse).
fn grade(value: f64, warn: f64, error: f64) -> Option<Severity> {
    if value > error {
        Some(Severity::Error)
    } else if value > warn {
        Some(Severity::Warning)
    } else {
        None
    }
}

pub fn analyze(s: &Scene, lim: &Limits) -> Vec<Diagnostic> {
    use Severity::*;
    let mut d = Vec::new();
    let sv = &s.solver;
    if sv.dt.is_nan() || sv.dt <= 0.0 {
        push(
            &mut d,
            Error,
            "dt",
            format!("timestep {} must be > 0", sv.dt),
        );
        return d;
    }
    if let Some(sev) = grade(sv.dt, 1.0 / 59.0, 1.0 / 29.0) {
        push(
            &mut d,
            sev,
            "dt",
            format!("timestep {:.4}s is large (prefer <= 1/60)", sv.dt),
        );
    }
    if sv.velocity_iterations == 0 || sv.substeps == 0 {
        push(
            &mut d,
            Error,
            "iterations",
            "velocity_iterations and substeps must be >= 1".into(),
        );
        return d;
    }
    if sv.velocity_iterations < 4 {
        push(
            &mut d,
            Warning,
            "iterations",
            format!(
                "only {} velocity iterations; contacts will be soft",
                sv.velocity_iterations
            ),
        );
    }
    if sv.position_iterations == 0 {
        push(
            &mut d,
            Warning,
            "iterations",
            "no position iterations; penetration will drift".into(),
        );
    }
    let h = sv.dt / sv.substeps as f64;
    let budget = sv.velocity_iterations * sv.substeps;

    let mut by_name: BTreeMap<&str, &Body> = BTreeMap::new();
    for b in &s.bodies {
        if by_name.insert(b.name.as_str(), b).is_some() {
            push(
                &mut d,
                Error,
                "duplicate-body",
                format!("body '{}' defined twice", b.name),
            );
        }
        let n = &b.name;
        if !b.is_static && !(b.mass > 0.0 && b.mass.is_finite()) {
            push(
                &mut d,
                Error,
                "mass",
                format!("dynamic body '{n}' has mass {}", b.mass),
            );
        }
        if b.size.iter().any(|v| !(*v > 0.0 && v.is_finite())) {
            push(
                &mut d,
                Error,
                "size",
                format!("body '{n}': all extents must be > 0"),
            );
            continue;
        }
        let min = b.size.iter().cloned().fold(f64::INFINITY, f64::min);
        let max = b.size.iter().cloned().fold(0.0, f64::max);
        if let Some(sev) = grade(lim.min_size / min, 1.0, 10.0) {
            push(
                &mut d,
                sev,
                "tiny",
                format!("body '{n}': extent {min} m below {} m", lim.min_size),
            );
        }
        if let Some(sev) = grade(max / lim.max_size, 1.0, 10.0) {
            push(
                &mut d,
                sev,
                "huge",
                format!("body '{n}': extent {max} m above {} m", lim.max_size),
            );
        }
        if max / min > 50.0 {
            push(
                &mut d,
                Warning,
                "thin",
                format!(
                    "body '{n}': aspect ratio {:.0}:1 (thin shapes jitter and tunnel)",
                    max / min
                ),
            );
        }
        let far = b.position.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        if let Some(sev) = grade(far / lim.max_coord, 1.0, 10.0) {
            push(&mut d, sev, "far", format!("body '{n}': coordinate {far:.0} m from origin loses f32 precision (origin shift?)"));
        }
        let speed = b.velocity.iter().map(|v| v * v).sum::<f64>().sqrt();
        if !b.is_static && speed > 0.0 {
            let travel = speed * h;
            if let Some(sev) = grade(travel / min, 0.5, 1.0) {
                push(&mut d, sev, "fast", format!("body '{n}': moves {travel:.3} m per step vs extent {min} m (needs CCD or substeps)"));
            }
        }
    }

    let ratio = |a: &Body, b: &Body| {
        if a.is_static || b.is_static || a.mass <= 0.0 || b.mass <= 0.0 {
            None
        } else {
            Some(a.mass.max(b.mass) / a.mass.min(b.mass))
        }
    };
    for j in &s.joints {
        match (by_name.get(j.a.as_str()), by_name.get(j.b.as_str())) {
            (Some(a), Some(b)) => {
                if let Some(r) = ratio(a, b) {
                    if let Some(sev) = grade(r, lim.mass_ratio_warn, lim.mass_ratio_error) {
                        push(
                            &mut d,
                            sev,
                            "joint-mass-ratio",
                            format!("joint '{}'-'{}': mass ratio {r:.1}:1", j.a, j.b),
                        );
                    }
                }
            }
            _ => push(
                &mut d,
                Error,
                "unknown-body",
                format!("joint references unknown body '{}' or '{}'", j.a, j.b),
            ),
        }
    }

    for (si, stack) in s.stacks.iter().enumerate() {
        let mut layers = Vec::with_capacity(stack.len());
        for name in stack {
            match by_name.get(name.as_str()) {
                Some(b) => layers.push(*b),
                None => push(
                    &mut d,
                    Error,
                    "unknown-body",
                    format!("stack #{si} references unknown body '{name}'"),
                ),
            }
        }
        let height = layers.iter().filter(|b| !b.is_static).count() as f64;
        if let Some(sev) = grade(height, budget as f64, 2.0 * budget as f64) {
            push(&mut d, sev, "stack-height", format!(
                "stack #{si}: {height} dynamic layers vs {budget} velocity iterations x substeps; expect sagging/collapse"));
        }
        for w in layers.windows(2) {
            let (lower, upper) = (w[0], w[1]);
            if !lower.is_static
                && !upper.is_static
                && lower.mass > 0.0
                && upper.mass / lower.mass > lim.mass_ratio_warn
            {
                push(
                    &mut d,
                    Warning,
                    "heavy-on-light",
                    format!(
                        "stack #{si}: '{}' ({} kg) rests on '{}' ({} kg)",
                        upper.name, upper.mass, lower.name, lower.mass
                    ),
                );
            }
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::tally;

    fn scene(json: &str) -> Scene {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn sane_scene_is_clean() {
        let s = scene(
            r#"{"bodies":[
            {"name":"floor","size":[20,1,20],"static":true},
            {"name":"crate","mass":10,"size":[1,1,1],"position":[0,1,0]}],
            "stacks":[["floor","crate"]]}"#,
        );
        let d = analyze(&s, &Limits::default());
        assert_eq!(tally(&d), (0, 0), "{d:?}");
    }

    #[test]
    fn flags_all_risk_classes() {
        let s = scene(
            r#"{"solver":{"dt":0.05,"velocity_iterations":2},
          "bodies":[
            {"name":"grain","mass":0.001,"size":[0.0005,0.0005,0.0005]},
            {"name":"tank","mass":5000,"size":[3,2,5],"position":[90000,0,0]},
            {"name":"bullet","mass":0.01,"size":[0.02,0.02,0.05],"velocity":[400,0,0]},
            {"name":"a","mass":1,"size":[1,1,1]},{"name":"b","mass":1,"size":[1,1,1]},
            {"name":"c","mass":1,"size":[1,1,1]},{"name":"d","mass":1,"size":[1,1,1]},
            {"name":"e","mass":1,"size":[1,1,1]}],
          "joints":[{"a":"tank","b":"grain"}],
          "stacks":[["a","b","c","d","e"]]}"#,
        );
        let d = analyze(&s, &Limits::default());
        let codes: Vec<_> = d.iter().map(|x| x.code).collect();
        for c in [
            "dt",
            "iterations",
            "tiny",
            "far",
            "fast",
            "joint-mass-ratio",
            "stack-height",
        ] {
            assert!(codes.contains(&c), "missing {c}: {codes:?}");
        }
        assert!(tally(&d).0 >= 5);
    }
}

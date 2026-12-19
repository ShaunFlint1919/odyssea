//! Ragdoll / joint-chain validation: body masses and inertia sanity, joint
//! limits, mass ratios across joints, tree topology and collision filters.

use crate::common::{Diagnostic, Severity};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ShapeDef {
    Sphere {
        radius: f64,
    },
    Box {
        half: [f64; 3],
    },
    /// Capsule along local Y; `length` is the cylinder part.
    Capsule {
        radius: f64,
        length: f64,
    },
}

impl ShapeDef {
    /// Principal inertia for mass `m` (capsule approximated as a cylinder of full height).
    pub fn inertia(&self, m: f64) -> [f64; 3] {
        match *self {
            Self::Sphere { radius: r } => [0.4 * m * r * r; 3],
            Self::Box { half: [a, b, c] } => [
                m / 3.0 * (b * b + c * c),
                m / 3.0 * (a * a + c * c),
                m / 3.0 * (a * a + b * b),
            ],
            Self::Capsule { radius: r, length } => {
                let h = length + 2.0 * r;
                let side = m * (3.0 * r * r + h * h) / 12.0;
                [side, 0.5 * m * r * r, side]
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct BodyDef {
    pub name: String,
    pub mass: f64,
    #[serde(default)]
    pub inertia: Option<[f64; 3]>,
    #[serde(default)]
    pub shape: Option<ShapeDef>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct JointDef {
    #[serde(default)]
    pub name: String,
    pub parent: String,
    pub child: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// hinge: [min, max] degrees
    #[serde(default)]
    pub limit: Option<[f64; 2]>,
    /// cone: [swing1, swing2] half-angles in degrees
    #[serde(default)]
    pub swing: Option<[f64; 2]>,
    /// cone: [min, max] twist degrees
    #[serde(default)]
    pub twist: Option<[f64; 2]>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Ragdoll {
    pub bodies: Vec<BodyDef>,
    pub joints: Vec<JointDef>,
    #[serde(default)]
    pub ignore_collisions: Vec<[String; 2]>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Summary {
    pub total_mass: f64,
    pub root: Option<String>,
    pub depth: usize,
    pub max_joint_mass_ratio: f64,
}

fn err(d: &mut Vec<Diagnostic>, code: &'static str, m: String) {
    d.push(Diagnostic::new(Severity::Error, code, m));
}
fn warn(d: &mut Vec<Diagnostic>, code: &'static str, m: String) {
    d.push(Diagnostic::new(Severity::Warning, code, m));
}

fn check_range(d: &mut Vec<Diagnostic>, what: &str, r: [f64; 2], lo: f64, hi: f64) {
    if r[0] > r[1] {
        err(
            d,
            "limit-order",
            format!("{what}: min {} > max {}", r[0], r[1]),
        );
    }
    if r[0] < lo || r[1] > hi {
        err(
            d,
            "limit-range",
            format!("{what}: [{}, {}] outside [{lo}, {hi}] degrees", r[0], r[1]),
        );
    }
    if r[0] == r[1] {
        warn(
            d,
            "limit-locked",
            format!("{what}: zero range; use a fixed joint"),
        );
    }
}

pub fn validate(r: &Ragdoll, max_ratio: f64) -> (Vec<Diagnostic>, Summary) {
    let mut d = Vec::new();
    let mut idx: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, b) in r.bodies.iter().enumerate() {
        if idx.insert(b.name.as_str(), i).is_some() {
            err(
                &mut d,
                "duplicate-body",
                format!("body '{}' defined twice", b.name),
            );
        }
        if !(b.mass > 0.0 && b.mass.is_finite()) {
            err(
                &mut d,
                "mass",
                format!("body '{}': mass {} must be > 0", b.name, b.mass),
            );
            continue;
        }
        let shape_i = b.shape.as_ref().map(|s| s.inertia(b.mass));
        match (b.inertia, shape_i) {
            (Some(i), shape) => {
                if i.iter().any(|v| !(*v > 0.0 && v.is_finite())) {
                    err(
                        &mut d,
                        "inertia",
                        format!("body '{}': inertia components must be > 0", b.name),
                    );
                } else if i[0] + i[1] < i[2] || i[1] + i[2] < i[0] || i[0] + i[2] < i[1] {
                    err(&mut d, "inertia-triangle", format!(
                        "body '{}': inertia {:?} violates the triangle inequality (physically impossible)", b.name, i));
                } else if let Some(s) = shape {
                    for a in 0..3 {
                        let ratio = i[a] / s[a];
                        if !(1.0 / 3.0..=3.0).contains(&ratio) {
                            warn(&mut d, "inertia-mismatch", format!(
                                "body '{}': inertia axis {a} is {:.3}x the shape estimate {:.4}", b.name, ratio, s[a]));
                            break;
                        }
                    }
                }
            }
            (None, None) => warn(
                &mut d,
                "inertia-missing",
                format!(
                    "body '{}': no inertia and no shape; engine default will be used",
                    b.name
                ),
            ),
            (None, Some(_)) => {}
        }
    }

    let n = r.bodies.len();
    let mut parent: Vec<Option<usize>> = vec![None; n];
    let mut adjacent: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut max_mr = 1.0f64;
    for (ji, j) in r.joints.iter().enumerate() {
        let what = if j.name.is_empty() {
            format!("joint #{ji}")
        } else {
            format!("joint '{}'", j.name)
        };
        let (Some(&p), Some(&c)) = (idx.get(j.parent.as_str()), idx.get(j.child.as_str())) else {
            err(
                &mut d,
                "unknown-body",
                format!(
                    "{what}: unknown parent '{}' or child '{}'",
                    j.parent, j.child
                ),
            );
            continue;
        };
        if p == c {
            err(
                &mut d,
                "self-joint",
                format!("{what}: parent and child are the same body"),
            );
            continue;
        }
        if parent[c].is_some() {
            err(
                &mut d,
                "multiple-parents",
                format!("{what}: body '{}' already has a parent", j.child),
            );
        } else {
            parent[c] = Some(p);
        }
        adjacent.insert((p.min(c), p.max(c)));
        let (mp, mc) = (r.bodies[p].mass, r.bodies[c].mass);
        if mp > 0.0 && mc > 0.0 {
            let ratio = mp.max(mc) / mp.min(mc);
            max_mr = max_mr.max(ratio);
            if ratio > max_ratio {
                err(&mut d, "mass-ratio", format!("{what}: mass ratio {ratio:.1}:1 exceeds {max_ratio}:1 ('{}' {mp} vs '{}' {mc})", j.parent, j.child));
            } else if ratio > max_ratio * 0.5 {
                warn(
                    &mut d,
                    "mass-ratio",
                    format!("{what}: mass ratio {ratio:.1}:1 is close to the {max_ratio}:1 limit"),
                );
            }
        }
        match j.kind.as_str() {
            "hinge" => match j.limit {
                Some(l) => check_range(&mut d, &what, l, -180.0, 180.0),
                None => warn(
                    &mut d,
                    "limit-missing",
                    format!("{what}: hinge without limits"),
                ),
            },
            "cone" => {
                match j.swing {
                    Some(s) => {
                        for v in s {
                            if !(0.0..=180.0).contains(&v) {
                                err(
                                    &mut d,
                                    "limit-range",
                                    format!("{what}: swing {v} outside [0, 180]"),
                                );
                            } else if v > 150.0 {
                                warn(
                                    &mut d,
                                    "swing-wide",
                                    format!("{what}: swing {v} deg is near singular (> 150)"),
                                );
                            }
                        }
                    }
                    None => warn(
                        &mut d,
                        "limit-missing",
                        format!("{what}: cone joint without swing limits"),
                    ),
                }
                if let Some(t) = j.twist {
                    check_range(&mut d, &format!("{what} twist"), t, -180.0, 180.0);
                }
            }
            "ball" => warn(
                &mut d,
                "unlimited",
                format!("{what}: unlimited ball joint lets limbs spin freely"),
            ),
            "fixed" => {}
            other => err(
                &mut d,
                "joint-type",
                format!("{what}: unknown type '{other}' (hinge|cone|ball|fixed)"),
            ),
        }
    }

    // topology
    let roots: Vec<usize> = (0..n).filter(|&i| parent[i].is_none()).collect();
    let mut depth = 0;
    for i in 0..n {
        let (mut cur, mut steps) = (i, 0);
        while let Some(p) = parent[cur] {
            cur = p;
            steps += 1;
            if steps > n {
                err(
                    &mut d,
                    "cycle",
                    format!("joint cycle through body '{}'", r.bodies[i].name),
                );
                break;
            }
        }
        depth = depth.max(steps);
    }
    if n > 0 && roots.len() != 1 {
        let names: Vec<&str> = roots.iter().map(|&i| r.bodies[i].name.as_str()).collect();
        err(
            &mut d,
            "disconnected",
            format!(
                "expected exactly one root body, found {}: {names:?}",
                roots.len()
            ),
        );
    }

    // collision filters
    let mut ignored: BTreeSet<(usize, usize)> = BTreeSet::new();
    for [a, b] in &r.ignore_collisions {
        match (idx.get(a.as_str()), idx.get(b.as_str())) {
            (Some(&x), Some(&y)) if x == y => warn(
                &mut d,
                "filter-self",
                format!("collision filter '{a}'/'{b}' is a self pair"),
            ),
            (Some(&x), Some(&y)) => {
                ignored.insert((x.min(y), x.max(y)));
            }
            _ => err(
                &mut d,
                "filter-unknown",
                format!("collision filter references unknown body '{a}' or '{b}'"),
            ),
        }
    }
    for &(a, b) in &adjacent {
        if !ignored.contains(&(a, b)) {
            warn(
                &mut d,
                "adjacent-collide",
                format!(
                    "jointed bodies '{}' and '{}' are not filtered and will fight the joint",
                    r.bodies[a].name, r.bodies[b].name
                ),
            );
        }
    }

    let summary = Summary {
        total_mass: r.bodies.iter().map(|b| b.mass.max(0.0)).sum(),
        root: (roots.len() == 1).then(|| r.bodies[roots[0]].name.clone()),
        depth,
        max_joint_mass_ratio: max_mr,
    };
    (d, summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doll(json: &str) -> Ragdoll {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn valid_chain_passes() {
        let r = doll(
            r#"{"bodies":[
            {"name":"pelvis","mass":10,"shape":{"type":"box","half":[0.15,0.1,0.1]}},
            {"name":"thigh","mass":6,"shape":{"type":"capsule","radius":0.07,"length":0.3}}],
          "joints":[{"name":"hip","parent":"pelvis","child":"thigh","type":"cone","swing":[60,30],"twist":[-20,20]}],
          "ignore_collisions":[["pelvis","thigh"]]}"#,
        );
        let (d, s) = validate(&r, 10.0);
        assert!(d.iter().all(|x| x.severity != Severity::Error), "{d:?}");
        assert_eq!(s.root.as_deref(), Some("pelvis"));
        assert_eq!(s.depth, 1);
    }

    #[test]
    fn detects_ratio_inertia_cycle_and_limits() {
        let r = doll(
            r#"{"bodies":[
            {"name":"a","mass":100,"inertia":[1,1,5]},
            {"name":"b","mass":1},
            {"name":"c","mass":1}],
          "joints":[
            {"parent":"a","child":"b","type":"hinge","limit":[30,-30]},
            {"parent":"b","child":"c","type":"hinge","limit":[0,90]},
            {"parent":"c","child":"b","type":"fixed"}]}"#,
        );
        let (d, _) = validate(&r, 10.0);
        let codes: Vec<_> = d.iter().map(|x| x.code).collect();
        for c in [
            "mass-ratio",
            "inertia-triangle",
            "limit-order",
            "multiple-parents",
            "adjacent-collide",
        ] {
            assert!(codes.contains(&c), "missing {c}: {codes:?}");
        }
    }

    #[test]
    fn shape_inertia_formulas() {
        let s = ShapeDef::Sphere { radius: 1.0 }.inertia(5.0);
        assert!((s[0] - 2.0).abs() < 1e-12);
        let b = ShapeDef::Box {
            half: [1.0, 1.0, 1.0],
        }
        .inertia(3.0);
        assert!((b[1] - 2.0).abs() < 1e-12);
    }
}

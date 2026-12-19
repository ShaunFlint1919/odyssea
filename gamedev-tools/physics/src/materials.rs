//! Physics material matrix validation: value ranges, combine modes, pair
//! overrides (unknown, duplicate, asymmetric) and coverage of material pairs.

use crate::common::{Diagnostic, Severity};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Combine {
    Average,
    Min,
    Multiply,
    Max,
}

impl Combine {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "average" | "avg" => Some(Self::Average),
            "min" | "minimum" => Some(Self::Min),
            "multiply" | "mul" => Some(Self::Multiply),
            "max" | "maximum" => Some(Self::Max),
            _ => None,
        }
    }
    pub fn apply(self, a: f64, b: f64) -> f64 {
        match self {
            Self::Average => 0.5 * (a + b),
            Self::Min => a.min(b),
            Self::Multiply => a * b,
            Self::Max => a.max(b),
        }
    }
}

fn avg() -> String {
    "average".into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Material {
    pub name: String,
    pub friction: f64,
    #[serde(default)]
    pub static_friction: Option<f64>,
    pub restitution: f64,
    #[serde(default)]
    pub friction_combine: Option<String>,
    #[serde(default)]
    pub restitution_combine: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairOverride {
    pub a: String,
    pub b: String,
    pub friction: f64,
    pub restitution: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialFile {
    #[serde(default = "avg")]
    pub default_friction_combine: String,
    #[serde(default = "avg")]
    pub default_restitution_combine: String,
    #[serde(default)]
    pub require_all_pairs: bool,
    #[serde(default, rename = "material")]
    pub materials: Vec<Material>,
    #[serde(default, rename = "pair")]
    pub pairs: Vec<PairOverride>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Effective {
    pub a: String,
    pub b: String,
    pub friction: f64,
    pub restitution: f64,
    pub overridden: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub diagnostics: Vec<Diagnostic>,
    pub matrix: Vec<Effective>,
}

fn check_range(
    d: &mut Vec<Diagnostic>,
    what: &str,
    friction: f64,
    restitution: f64,
    max_friction: f64,
) {
    if !friction.is_finite() || friction < 0.0 {
        d.push(Diagnostic::new(
            Severity::Error,
            "friction-range",
            format!("{what}: friction {friction} must be >= 0"),
        ));
    } else if friction > max_friction {
        d.push(Diagnostic::new(
            Severity::Warning,
            "friction-high",
            format!("{what}: friction {friction} exceeds {max_friction}"),
        ));
    }
    if !(0.0..=1.0).contains(&restitution) {
        d.push(Diagnostic::new(
            Severity::Error,
            "restitution-range",
            format!("{what}: restitution {restitution} outside [0, 1]"),
        ));
    } else if restitution == 1.0 {
        d.push(Diagnostic::new(
            Severity::Warning,
            "restitution-perfect",
            format!("{what}: restitution 1.0 never loses energy (endless bouncing)"),
        ));
    }
}

/// Validates the material file and computes the effective pair matrix.
pub fn validate(file: &MaterialFile, max_friction: f64) -> Report {
    let mut d = Vec::new();
    let combine = |s: &str, what: &str, d: &mut Vec<Diagnostic>| {
        Combine::parse(s).unwrap_or_else(|| {
            d.push(Diagnostic::new(
                Severity::Error,
                "combine-mode",
                format!("{what}: unknown combine mode '{s}' (average|min|multiply|max)"),
            ));
            Combine::Average
        })
    };
    let def_f = combine(&file.default_friction_combine, "defaults", &mut d);
    let def_r = combine(&file.default_restitution_combine, "defaults", &mut d);
    if file.materials.is_empty() {
        d.push(Diagnostic::new(
            Severity::Error,
            "no-materials",
            "file defines no [[material]] entries",
        ));
    }

    let mut by_name: BTreeMap<&str, (usize, Combine, Combine)> = BTreeMap::new();
    for (i, m) in file.materials.iter().enumerate() {
        let what = format!("material '{}'", m.name);
        if m.name.trim().is_empty() {
            d.push(Diagnostic::new(
                Severity::Error,
                "name-empty",
                format!("material #{i} has no name"),
            ));
        }
        check_range(&mut d, &what, m.friction, m.restitution, max_friction);
        if let Some(s) = m.static_friction {
            if s < m.friction {
                d.push(Diagnostic::new(
                    Severity::Error,
                    "static-lt-dynamic",
                    format!(
                        "{what}: static friction {s} < dynamic friction {}",
                        m.friction
                    ),
                ));
            }
        }
        let fc = m
            .friction_combine
            .as_deref()
            .map_or(def_f, |s| combine(s, &what, &mut d));
        let rc = m
            .restitution_combine
            .as_deref()
            .map_or(def_r, |s| combine(s, &what, &mut d));
        if by_name.insert(m.name.as_str(), (i, fc, rc)).is_some() {
            d.push(Diagnostic::new(
                Severity::Error,
                "duplicate-material",
                format!("{what} defined twice"),
            ));
        }
    }

    // pair overrides keyed by ordered (a, b)
    let mut overrides: BTreeMap<(&str, &str), &PairOverride> = BTreeMap::new();
    for p in &file.pairs {
        let what = format!("pair '{}'/'{}'", p.a, p.b);
        let mut known = true;
        for n in [&p.a, &p.b] {
            if !by_name.contains_key(n.as_str()) {
                d.push(Diagnostic::new(
                    Severity::Error,
                    "unknown-material",
                    format!("{what}: unknown material '{n}'"),
                ));
                known = false;
            }
        }
        check_range(&mut d, &what, p.friction, p.restitution, max_friction);
        if !known {
            continue;
        }
        if let Some(prev) = overrides.get(&(p.a.as_str(), p.b.as_str())) {
            let same = prev.friction == p.friction && prev.restitution == p.restitution;
            d.push(Diagnostic::new(
                if same {
                    Severity::Warning
                } else {
                    Severity::Error
                },
                "duplicate-pair",
                format!(
                    "{what} overridden more than once{}",
                    if same { "" } else { " with different values" }
                ),
            ));
            continue;
        }
        if p.a != p.b {
            if let Some(rev) = overrides.get(&(p.b.as_str(), p.a.as_str())) {
                if rev.friction != p.friction || rev.restitution != p.restitution {
                    d.push(Diagnostic::new(
                        Severity::Error,
                        "asymmetric-override",
                        format!(
                            "{what}: reverse pair has friction {} / restitution {}, this has {} / {}",
                            rev.friction, rev.restitution, p.friction, p.restitution
                        ),
                    ));
                } else {
                    d.push(Diagnostic::new(
                        Severity::Warning,
                        "redundant-reverse",
                        format!("{what}: same as reverse override; define it once"),
                    ));
                }
            }
        }
        overrides.insert((p.a.as_str(), p.b.as_str()), p);
    }

    // effective matrix + coverage
    let names: Vec<&str> = file.materials.iter().map(|m| m.name.as_str()).collect();
    let mut matrix = Vec::new();
    let mut missing = 0;
    let mut warned_conflict = false;
    for (i, &a) in names.iter().enumerate() {
        for &b in &names[i..] {
            let (ia, fa, ra) = by_name[a];
            let (ib, fb, rb) = by_name[b];
            let (ma, mb) = (&file.materials[ia], &file.materials[ib]);
            let ov = overrides.get(&(a, b)).or_else(|| overrides.get(&(b, a)));
            let (f, r) = match ov {
                Some(p) => (p.friction, p.restitution),
                None => {
                    if a != b {
                        missing += 1;
                        if file.require_all_pairs {
                            d.push(Diagnostic::new(
                                Severity::Error,
                                "missing-pair",
                                format!("no override for '{a}'/'{b}' (require_all_pairs = true)"),
                            ));
                        }
                    }
                    if (fa != fb || ra != rb) && !warned_conflict {
                        warned_conflict = true;
                        d.push(Diagnostic::new(
                            Severity::Info,
                            "combine-conflict",
                            format!("'{a}'/'{b}' use different combine modes; the higher priority (average < min < multiply < max) wins"),
                        ));
                    }
                    (
                        fa.max(fb).apply(ma.friction, mb.friction),
                        ra.max(rb).apply(ma.restitution, mb.restitution),
                    )
                }
            };
            matrix.push(Effective {
                a: a.to_string(),
                b: b.to_string(),
                friction: f,
                restitution: r,
                overridden: ov.is_some(),
            });
        }
    }
    if missing > 0 && !file.require_all_pairs {
        d.push(Diagnostic::new(
            Severity::Info,
            "combined-pairs",
            format!("{missing} material pairs use combine rules (no explicit override)"),
        ));
    }
    Report {
        diagnostics: d,
        matrix,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::tally;

    fn parse(s: &str) -> MaterialFile {
        toml::from_str(s).unwrap()
    }

    #[test]
    fn clean_file_passes_and_combines() {
        let f = parse(
            r#"
            [[material]]
            name = "ice"
            friction = 0.1
            restitution = 0.1
            friction_combine = "min"
            [[material]]
            name = "rubber"
            friction = 0.9
            restitution = 0.8
            "#,
        );
        let r = validate(&f, 1.5);
        assert_eq!(tally(&r.diagnostics).0, 0);
        let ice_rubber = r
            .matrix
            .iter()
            .find(|e| e.a == "ice" && e.b == "rubber")
            .unwrap();
        assert_eq!(ice_rubber.friction, 0.1); // min beats average
        assert!((ice_rubber.restitution - 0.45).abs() < 1e-12);
    }

    #[test]
    fn detects_asymmetric_unknown_and_range_errors() {
        let f = parse(
            r#"
            require_all_pairs = true
            [[material]]
            name = "a"
            friction = -0.1
            restitution = 1.2
            [[material]]
            name = "b"
            friction = 0.5
            restitution = 0.5
            [[material]]
            name = "c"
            friction = 0.5
            restitution = 0.5
            [[pair]]
            a = "a"
            b = "b"
            friction = 0.3
            restitution = 0.1
            [[pair]]
            a = "b"
            b = "a"
            friction = 0.4
            restitution = 0.1
            [[pair]]
            a = "a"
            b = "zzz"
            friction = 0.4
            restitution = 0.1
            "#,
        );
        let r = validate(&f, 1.5);
        let codes: Vec<_> = r.diagnostics.iter().map(|d| d.code).collect();
        for c in [
            "friction-range",
            "restitution-range",
            "asymmetric-override",
            "unknown-material",
            "missing-pair",
        ] {
            assert!(codes.contains(&c), "missing {c}: {codes:?}");
        }
    }
}

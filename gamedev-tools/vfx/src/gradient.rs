//! Colour-gradient / float-curve baking into LUTs with gamut, range and
//! monotonicity checks.

use crate::curve::{color_curve, float_curve, ColorKey, FloatKey, Interp};
use crate::error::Result;
use serde::{Deserialize, Serialize};

fn d_width() -> u32 {
    256
}

/// Required direction of change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Monotonic {
    Increasing,
    Decreasing,
}

/// A colour gradient definition.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GradientDef {
    pub name: String,
    #[serde(default)]
    pub interp: Interp,
    /// Allow RGB above 1.0.
    #[serde(default)]
    pub hdr: bool,
    /// Required alpha monotonicity (e.g. fade-out).
    #[serde(default)]
    pub alpha: Option<Monotonic>,
    pub keys: Vec<ColorKey>,
}

/// A float curve definition.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurveDef {
    pub name: String,
    #[serde(default)]
    pub interp: Interp,
    /// Allowed value range.
    #[serde(default)]
    pub range: Option<[f32; 2]>,
    #[serde(default)]
    pub monotonic: Option<Monotonic>,
    pub keys: Vec<FloatKey>,
}

/// File with `[[gradient]]` and `[[curve]]` tables.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GradientFile {
    #[serde(default = "d_width")]
    pub lut_width: u32,
    #[serde(default, rename = "gradient")]
    pub gradients: Vec<GradientDef>,
    #[serde(default, rename = "curve")]
    pub curves: Vec<CurveDef>,
}

/// One check failure.
#[derive(Clone, Debug, Serialize)]
pub struct Issue {
    pub name: String,
    pub rule: &'static str,
    pub message: String,
}

/// Baked output.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Baked {
    pub gradients: Vec<(String, Vec<[f32; 4]>)>,
    pub curves: Vec<(String, Vec<f32>)>,
}

/// First index where `vals` breaks `dir` (tolerance 1e-5).
fn monotonic_break(vals: impl Iterator<Item = f32>, dir: Monotonic) -> Option<usize> {
    let mut prev: Option<f32> = None;
    for (i, v) in vals.enumerate() {
        if let Some(p) = prev {
            let bad = match dir {
                Monotonic::Increasing => v < p - 1e-5,
                Monotonic::Decreasing => v > p + 1e-5,
            };
            if bad {
                return Some(i);
            }
        }
        prev = Some(v);
    }
    None
}

fn key_range(name: &str, ts: &[f32], out: &mut Vec<Issue>) {
    if let Some(t) = ts.iter().find(|t| !(0.0..=1.0).contains(*t)) {
        out.push(Issue {
            name: name.into(),
            rule: "key-range",
            message: format!("key t={t} outside [0,1]"),
        });
    }
}

/// Bake every gradient/curve at `lut_width` samples and run all checks.
pub fn bake_all(f: &GradientFile) -> Result<(Baked, Vec<Issue>)> {
    let n = f.lut_width.max(2) as usize;
    let tn = |i: usize| i as f32 / (n - 1) as f32;
    let mut baked = Baked::default();
    let mut issues = Vec::new();
    for g in &f.gradients {
        let c = color_curve(&g.keys, g.interp, [1.0; 4])?;
        key_range(&g.name, c.times(), &mut issues);
        let s: Vec<[f32; 4]> = (0..n).map(|i| c.eval(tn(i))).collect();
        let hi = if g.hdr { f32::INFINITY } else { 1.0 };
        let out_of_gamut = s.iter().position(|v| {
            v[..3].iter().any(|&x| x < 0.0 || x > hi) || !(0.0..=1.0).contains(&v[3])
        });
        if let Some(i) = out_of_gamut {
            let v = s[i];
            issues.push(Issue {
                name: g.name.clone(),
                rule: "gamut",
                message: format!(
                    "out of gamut at t={:.3}: [{:.3}, {:.3}, {:.3}, {:.3}]",
                    tn(i),
                    v[0],
                    v[1],
                    v[2],
                    v[3]
                ),
            });
        }
        if let Some(dir) = g.alpha {
            if let Some(i) = monotonic_break(s.iter().map(|v| v[3]), dir) {
                issues.push(Issue {
                    name: g.name.clone(),
                    rule: "alpha-monotonic",
                    message: format!("alpha not {dir:?} at t={:.3}", tn(i)),
                });
            }
        }
        baked.gradients.push((g.name.clone(), s));
    }
    for cd in &f.curves {
        let c = float_curve(&cd.keys, cd.interp, 0.0)?;
        key_range(&cd.name, c.times(), &mut issues);
        let s: Vec<f32> = (0..n).map(|i| c.eval(tn(i))[0]).collect();
        if let Some([lo, hi]) = cd.range {
            if let Some(i) = s.iter().position(|v| *v < lo - 1e-5 || *v > hi + 1e-5) {
                issues.push(Issue {
                    name: cd.name.clone(),
                    rule: "range",
                    message: format!("value {:.4} at t={:.3} outside [{lo}, {hi}]", s[i], tn(i)),
                });
            }
        }
        if let Some(dir) = cd.monotonic {
            if let Some(i) = monotonic_break(s.iter().copied(), dir) {
                issues.push(Issue {
                    name: cd.name.clone(),
                    rule: "monotonic",
                    message: format!("curve not {dir:?} at t={:.3}", tn(i)),
                });
            }
        }
        baked.curves.push((cd.name.clone(), s));
    }
    Ok((baked, issues))
}

/// Encode gradients as an RGBA8 strip image, `row_h` pixels per gradient.
pub fn gradients_rgba8(b: &Baked, row_h: u32) -> (u32, u32, Vec<u8>) {
    let w = b.gradients.first().map_or(0, |g| g.1.len()) as u32;
    let h = b.gradients.len() as u32 * row_h;
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for (_, s) in &b.gradients {
        let row: Vec<u8> = s
            .iter()
            .flat_map(|v| v.map(|x| (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8))
            .collect();
        for _ in 0..row_h {
            out.extend_from_slice(&row);
        }
    }
    (w, h, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r##"
lut_width = 64
[[gradient]]
name = "fade"
alpha = "decreasing"
keys = [ { t = 0.0, c = "#ffffffff" }, { t = 1.0, c = [1.0, 0.5, 0.0, 0.0] } ]
[[curve]]
name = "grow"
interp = "smooth"
range = [0.0, 1.0]
monotonic = "increasing"
keys = [ { t = 0.0, v = 0.0 }, { t = 1.0, v = 1.0 } ]
"##;

    #[test]
    fn clean_file_bakes_without_issues() {
        let f: GradientFile = toml::from_str(SRC).unwrap();
        let (b, issues) = bake_all(&f).unwrap();
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(b.gradients[0].1.len(), 64);
        let (w, h, px) = gradients_rgba8(&b, 2);
        assert_eq!((w, h, px.len()), (64, 2, 64 * 2 * 4));
    }

    #[test]
    fn detects_overshoot_and_alpha_reversal() {
        let bad = SRC
            .replace(
                "[1.0, 0.5, 0.0, 0.0]",
                "[1.0, 0.5, 0.0, 0.6] }, { t = 0.5, c = [1.0, 1.0, 1.0, 0.1]",
            )
            .replace("interp = \"smooth\"", "interp = \"cubic\"")
            .replace(
                "{ t = 1.0, v = 1.0 }",
                "{ t = 0.5, v = 1.0 }, { t = 0.6, v = 1.0 }, { t = 1.0, v = 0.9 }",
            );
        let mut f: GradientFile = toml::from_str(&bad).unwrap();
        f.gradients[0].keys.sort_by(|a, b| a.t.total_cmp(&b.t));
        let (_, issues) = bake_all(&f).unwrap();
        let rules: Vec<&str> = issues.iter().map(|i| i.rule).collect();
        assert!(rules.contains(&"alpha-monotonic"), "{rules:?}");
        assert!(
            rules.contains(&"range") && rules.contains(&"monotonic"),
            "{rules:?}"
        );
    }
}

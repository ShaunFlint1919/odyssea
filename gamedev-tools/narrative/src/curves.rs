//! XP / stat curve designer: evaluate curves, build level tables, estimate
//! time-to-level from an XP-per-hour model, and check monotonicity/smoothness.

use crate::common::{locate, Diag};
use serde::{Deserialize, Serialize};

/// Cumulative value required to *reach* level L (value at level 1 is usually 0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum CurveSpec {
    /// value = c0 + c1*(L-1) + c2*(L-1)^2 + ...
    Polynomial { coeffs: Vec<f64> },
    /// value = base * (growth^(L-1) - 1) / (growth - 1)  — geometric sum of per-level costs.
    Exponential { base: f64, growth: f64 },
    /// Linear interpolation through (level, value) points; extrapolates with the last slope.
    Piecewise { points: Vec<[f64; 2]> },
}

impl CurveSpec {
    pub fn value(&self, level: u32) -> f64 {
        let x = level.max(1) as f64 - 1.0;
        match self {
            CurveSpec::Polynomial { coeffs } => coeffs.iter().rev().fold(0.0, |acc, c| acc * x + c),
            CurveSpec::Exponential { base, growth } => {
                if (growth - 1.0).abs() < 1e-12 {
                    base * x
                } else {
                    base * (growth.powf(x) - 1.0) / (growth - 1.0)
                }
            }
            CurveSpec::Piecewise { points } => interpolate(points, level as f64),
        }
    }

    /// Highest level in 1..=max_level whose cumulative requirement is <= xp.
    pub fn level_for(&self, xp: f64, max_level: u32) -> u32 {
        (1..=max_level)
            .take_while(|l| self.value(*l) <= xp + 1e-9)
            .last()
            .unwrap_or(1)
    }

    pub fn validate(&self) -> Result<(), String> {
        match self {
            CurveSpec::Polynomial { coeffs } if coeffs.is_empty() => {
                Err("polynomial needs at least one coefficient".into())
            }
            CurveSpec::Exponential { growth, .. } if *growth <= 0.0 => {
                Err("exponential growth must be > 0".into())
            }
            CurveSpec::Piecewise { points } if points.len() < 2 => {
                Err("piecewise needs at least two points".into())
            }
            CurveSpec::Piecewise { points } if points.windows(2).any(|w| w[1][0] <= w[0][0]) => {
                Err("piecewise points must have strictly increasing x".into())
            }
            _ => Ok(()),
        }
    }
}

/// Piecewise-linear interpolation with linear extrapolation at both ends.
pub fn interpolate(points: &[[f64; 2]], x: f64) -> f64 {
    match points.len() {
        0 => 0.0,
        1 => points[0][1],
        n => {
            let seg = points
                .windows(2)
                .position(|w| x <= w[1][0])
                .unwrap_or(n - 2);
            let (a, b) = (points[seg], points[seg + 1]);
            a[1] + (b[1] - a[1]) * (x - a[0]) / (b[0] - a[0])
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CurveDef {
    pub name: String,
    #[serde(default = "default_levels")]
    pub levels: u32,
    #[serde(flatten)]
    pub spec: CurveSpec,
    /// Require strictly increasing values (default true).
    #[serde(default = "yes")]
    pub monotonic: bool,
    /// Max ratio between consecutive per-level deltas (smoothness), e.g. 1.5.
    pub max_delta_ratio: Option<f64>,
    /// Is this an XP curve (uses the XP-per-hour model for time-to-level)?
    #[serde(default)]
    pub xp: bool,
    /// Fail if reaching the max level takes longer than this.
    pub max_total_hours: Option<f64>,
    /// Round values to integers in the table.
    #[serde(default = "yes")]
    pub round: bool,
}

fn default_levels() -> u32 {
    20
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Model {
    /// (level, xp per hour) points, interpolated.
    #[serde(default)]
    pub xp_per_hour: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CurveFile {
    #[serde(default)]
    pub model: Model,
    #[serde(default, rename = "curve")]
    pub curves: Vec<CurveDef>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub level: u32,
    pub value: f64,
    pub delta: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hours: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_hours: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CurveTable {
    pub name: String,
    pub rows: Vec<Row>,
}

/// Build the level table for a curve and check it. `text` is the raw TOML for line lookup.
pub fn evaluate(def: &CurveDef, model: &Model, file: &str, text: &str) -> (CurveTable, Vec<Diag>) {
    let line = locate(text, "name", &def.name);
    let mut diags = Vec::new();
    let mut rows = Vec::new();
    if let Err(e) = def.spec.validate() {
        diags.push(Diag::error("C001", format!("curve '{}': {e}", def.name)).at(file, line));
        return (
            CurveTable {
                name: def.name.clone(),
                rows,
            },
            diags,
        );
    }
    let mut total_hours = 0.0;
    let mut prev_value = None;
    let mut prev_delta: Option<f64> = None;
    let mut flat: Vec<(u32, f64)> = Vec::new();
    let mut spikes: Vec<(u32, f64)> = Vec::new();
    for level in 1..=def.levels {
        let mut value = def.spec.value(level);
        if def.round {
            value = value.round();
        }
        let delta: f64 = prev_value.map_or(0.0, |p| value - p);
        let mut hours = None;
        if def.xp && level > 1 && !model.xp_per_hour.is_empty() {
            let rate = interpolate(&model.xp_per_hour, (level - 1) as f64);
            if rate <= 0.0 {
                diags.push(
                    Diag::error(
                        "C004",
                        format!(
                            "curve '{}': xp_per_hour <= 0 at level {}",
                            def.name,
                            level - 1
                        ),
                    )
                    .at(file, line),
                );
            } else {
                let h = delta.max(0.0) / rate;
                total_hours += h;
                hours = Some(h);
            }
        }
        if level > 1 {
            if def.monotonic && delta <= 0.0 {
                flat.push((level, delta));
            }
            if let (Some(max), Some(pd)) = (def.max_delta_ratio, prev_delta) {
                if pd > 0.0 && delta > 0.0 {
                    let ratio = delta / pd;
                    if ratio > max || ratio < 1.0 / max {
                        spikes.push((level, ratio));
                    }
                }
            }
            prev_delta = Some(delta);
        }
        rows.push(Row {
            level,
            value,
            delta,
            hours,
            total_hours: hours.map(|_| total_hours),
        });
        prev_value = Some(value);
    }
    if let Some((lvl, delta)) = flat.first() {
        let more = if flat.len() > 1 {
            format!(" and {} more level(s)", flat.len() - 1)
        } else {
            String::new()
        };
        diags.push(
            Diag::error(
                "C002",
                format!(
                    "curve '{}' not increasing at level {lvl} (delta {delta:.1}){more}",
                    def.name
                ),
            )
            .at(file, line),
        );
    }
    if let (Some(max), Some(&(lvl, ratio))) = (
        def.max_delta_ratio,
        spikes
            .iter()
            .max_by(|a, b| (a.1.ln().abs()).total_cmp(&b.1.ln().abs())),
    ) {
        let levels: Vec<String> = spikes.iter().map(|(l, _)| l.to_string()).collect();
        diags.push(
            Diag::error(
                "C003",
                format!(
                    "curve '{}' not smooth: delta ratio outside [{:.2}, {max:.2}] at level(s) {}; worst {ratio:.2} at level {lvl}",
                    def.name,
                    1.0 / max,
                    levels.join(",")
                ),
            )
            .at(file, line),
        );
    }
    if let Some(cap) = def.max_total_hours {
        if total_hours > cap {
            diags.push(
                Diag::error(
                    "C005",
                    format!(
                        "curve '{}' needs {total_hours:.1} h to reach level {} (cap {cap} h)",
                        def.name, def.levels
                    ),
                )
                .at(file, line),
            );
        }
    }
    (
        CurveTable {
            name: def.name.clone(),
            rows,
        },
        diags,
    )
}

pub fn to_csv(t: &CurveTable) -> String {
    let mut s = String::from("curve,level,value,delta,hours,total_hours\n");
    for r in &t.rows {
        let f = |o: Option<f64>| o.map_or(String::new(), |v| format!("{v:.2}"));
        s.push_str(&format!(
            "{},{},{},{},{},{}\n",
            t.name,
            r.level,
            r.value,
            r.delta,
            f(r.hours),
            f(r.total_hours)
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_kinds_evaluate() {
        let p = CurveSpec::Polynomial {
            coeffs: vec![0.0, 100.0, 10.0],
        };
        assert_eq!(p.value(1), 0.0);
        assert_eq!(p.value(3), 240.0);
        let e = CurveSpec::Exponential {
            base: 100.0,
            growth: 2.0,
        };
        assert_eq!(e.value(1), 0.0);
        assert_eq!(e.value(4), 700.0);
        let pw = CurveSpec::Piecewise {
            points: vec![[1.0, 0.0], [5.0, 400.0], [10.0, 2400.0]],
        };
        assert_eq!(pw.value(3), 200.0);
        assert_eq!(pw.value(11), 2800.0);
        assert_eq!(e.level_for(699.0, 20), 3);
        assert_eq!(e.level_for(700.0, 20), 4);
    }

    #[test]
    fn detects_non_monotonic_and_spikes() {
        let def = CurveDef {
            name: "bad".into(),
            levels: 5,
            spec: CurveSpec::Piecewise {
                points: vec![
                    [1.0, 0.0],
                    [2.0, 100.0],
                    [3.0, 90.0],
                    [4.0, 1000.0],
                    [5.0, 1100.0],
                ],
            },
            monotonic: true,
            max_delta_ratio: Some(2.0),
            xp: true,
            max_total_hours: Some(1.0),
            round: true,
        };
        let model = Model {
            xp_per_hour: vec![[1.0, 100.0]],
        };
        let (t, d) = evaluate(&def, &model, "c.toml", "");
        assert_eq!(t.rows.len(), 5);
        let codes: Vec<&str> = d.iter().map(|x| x.code.as_str()).collect();
        assert!(codes.contains(&"C002"));
        assert!(codes.contains(&"C003"));
        assert!(codes.contains(&"C005"));
    }
}

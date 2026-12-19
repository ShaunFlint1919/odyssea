//! 3D distance-attenuation curve design, sampling and voice-budget checks.

use crate::common::lin_to_db;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Model {
    /// OpenAL-style inverse distance: min / (min + rolloff (d - min)).
    Inverse,
    /// Square of the inverse model (physically "louder falloff").
    InverseSquare,
    /// Linear fade from min to max distance.
    Linear,
    /// Logarithmic fade reaching silence at max distance.
    Log,
    /// Piecewise-linear interpolation of `points` (distance, linear gain).
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Space {
    /// Emitters spread over a plane: density per m².
    #[default]
    Planar,
    /// Emitters spread through a volume: density per m³.
    Volume,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Gain (dB) under which a voice is inaudible / virtualised.
    #[serde(default = "default_audible")]
    pub audible_db: f64,
    #[serde(default)]
    pub space: Space,
    /// Maximum concurrently audible voices.
    pub voice_budget: u32,
    #[serde(default, rename = "curve")]
    pub curves: Vec<Curve>,
    #[serde(default, rename = "emitter")]
    pub emitters: Vec<Emitter>,
}

fn default_audible() -> f64 {
    -60.0
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Curve {
    pub name: String,
    pub model: Model,
    #[serde(default = "one")]
    pub min_distance: f64,
    pub max_distance: f64,
    #[serde(default = "one")]
    pub rolloff: f64,
    /// Silence beyond max distance (true) or hold the max-distance gain (false).
    #[serde(default = "yes")]
    pub cull_at_max: bool,
    #[serde(default)]
    pub points: Vec<[f64; 2]>,
}

fn one() -> f64 {
    1.0
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Emitter {
    pub name: String,
    pub curve: String,
    /// Emitters per m² (planar) or m³ (volume).
    pub density: f64,
    /// Hard cap on simultaneous instances (0 = unlimited).
    #[serde(default)]
    pub max_instances: u32,
    /// Source level offset in dB applied on top of the curve.
    #[serde(default)]
    pub volume_db: f64,
}

impl Curve {
    /// Linear gain at distance `d`.
    pub fn gain(&self, d: f64) -> f64 {
        let (min, max) = (self.min_distance, self.max_distance);
        if d > max && self.cull_at_max {
            return 0.0;
        }
        let d = d.min(max);
        let g = match self.model {
            Model::Custom => interp(&self.points, d),
            _ if d <= min => 1.0,
            Model::Inverse => min / (min + self.rolloff * (d - min)),
            Model::InverseSquare => (min / (min + self.rolloff * (d - min))).powi(2),
            Model::Linear => 1.0 - self.rolloff * (d - min) / (max - min),
            Model::Log => 1.0 - self.rolloff * (d / min).ln() / (max / min).ln(),
        };
        g.clamp(0.0, 1.0)
    }

    /// Structural problems: (is_error, message).
    pub fn problems(&self, audible_db: f64) -> Vec<(bool, String)> {
        let mut out = Vec::new();
        let n = &self.name;
        if self.min_distance <= 0.0 && self.model != Model::Custom {
            out.push((true, format!("curve '{n}': min_distance must be > 0")));
        }
        if self.max_distance <= self.min_distance {
            out.push((
                true,
                format!("curve '{n}': max_distance must exceed min_distance"),
            ));
        }
        if self.rolloff <= 0.0 {
            out.push((true, format!("curve '{n}': rolloff must be > 0")));
        }
        if self.model == Model::Custom {
            if self.points.len() < 2 {
                out.push((
                    true,
                    format!("curve '{n}': custom curves need at least 2 points"),
                ));
            }
            for w in self.points.windows(2) {
                if w[1][0] <= w[0][0] {
                    out.push((
                        true,
                        format!(
                            "curve '{n}': point distances must increase ({} then {})",
                            w[0][0], w[1][0]
                        ),
                    ));
                }
                if w[1][1] > w[0][1] + 1e-9 {
                    out.push((
                        true,
                        format!(
                            "curve '{n}': gain rises from {} to {} at {} m",
                            w[0][1], w[1][1], w[1][0]
                        ),
                    ));
                }
            }
            if self.points.iter().any(|p| !(0.0..=1.0).contains(&p[1])) {
                out.push((
                    true,
                    format!("curve '{n}': custom gains must be within 0..1"),
                ));
            }
        }
        if out.is_empty() && self.cull_at_max {
            let edge = lin_to_db(self.gain(self.max_distance));
            if edge > audible_db + 20.0 {
                out.push((
                    false,
                    format!(
                    "curve '{n}': still at {edge:.1} dB at max distance; culling will pop audibly"),
                ));
            }
        }
        out
    }

    /// Distance beyond which the gain (plus `volume_db`) stays under `audible_db`.
    pub fn audible_radius(&self, audible_db: f64, volume_db: f64) -> f64 {
        let audible = |d: f64| lin_to_db(self.gain(d)) + volume_db >= audible_db;
        let far = if self.cull_at_max {
            self.max_distance
        } else {
            self.max_distance * 1e3
        };
        if audible(far) {
            return far;
        }
        // Gains are non-increasing, so bisection finds the crossing.
        let (mut lo, mut hi) = (0.0, far);
        if !audible(lo) {
            return 0.0;
        }
        for _ in 0..60 {
            let mid = 0.5 * (lo + hi);
            if audible(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// `n` evenly spaced (distance, gain) samples from 0 to max distance.
    pub fn lut(&self, n: usize) -> Vec<(f64, f64)> {
        let n = n.max(2);
        (0..n)
            .map(|i| {
                let d = self.max_distance * i as f64 / (n - 1) as f64;
                (d, self.gain(d))
            })
            .collect()
    }
}

fn interp(p: &[[f64; 2]], d: f64) -> f64 {
    match p {
        [] => 1.0,
        [only] => only[1],
        _ if d <= p[0][0] => p[0][1],
        _ => p
            .windows(2)
            .find(|w| d <= w[1][0])
            .map(|w| {
                let t = (d - w[0][0]) / (w[1][0] - w[0][0]).max(1e-12);
                w[0][1] + t * (w[1][1] - w[0][1])
            })
            .unwrap_or(p[p.len() - 1][1]),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct EmitterLoad {
    pub emitter: String,
    pub audible_radius_m: f64,
    pub expected_voices: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub problems: Vec<(bool, String)>,
    pub emitters: Vec<EmitterLoad>,
    pub total_voices: f64,
    pub voice_budget: u32,
}

impl Report {
    pub fn ok(&self) -> bool {
        !self.problems.iter().any(|p| p.0)
    }
}

/// Check curves and estimate concurrently audible voices for each emitter type.
pub fn analyze(cfg: &Config) -> Report {
    let mut problems = Vec::new();
    let mut by_name: HashMap<&str, &Curve> = HashMap::new();
    for c in &cfg.curves {
        if by_name.insert(c.name.as_str(), c).is_some() {
            problems.push((true, format!("curve '{}' defined twice", c.name)));
        }
        problems.extend(c.problems(cfg.audible_db));
    }
    let mut emitters = Vec::new();
    for e in &cfg.emitters {
        let Some(c) = by_name.get(e.curve.as_str()) else {
            problems.push((
                true,
                format!("emitter '{}' uses unknown curve '{}'", e.name, e.curve),
            ));
            continue;
        };
        if e.density < 0.0 {
            problems.push((true, format!("emitter '{}' has negative density", e.name)));
            continue;
        }
        let r = c.audible_radius(cfg.audible_db, e.volume_db);
        let region = match cfg.space {
            Space::Planar => PI * r * r,
            Space::Volume => 4.0 / 3.0 * PI * r * r * r,
        };
        let mut voices = e.density * region;
        if e.max_instances > 0 {
            voices = voices.min(e.max_instances as f64);
        }
        emitters.push(EmitterLoad {
            emitter: e.name.clone(),
            audible_radius_m: r,
            expected_voices: voices,
        });
    }
    // `+ 0.0` turns the empty sum (-0.0) into 0.0 for clean reports.
    let total: f64 = emitters.iter().map(|e| e.expected_voices).sum::<f64>() + 0.0;
    if total > cfg.voice_budget as f64 {
        problems.push((
            true,
            format!(
                "expected {total:.1} audible voices exceed the budget of {}",
                cfg.voice_budget
            ),
        ));
    }
    Report {
        problems,
        emitters,
        total_voices: total,
        voice_budget: cfg.voice_budget,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve(model: Model) -> Curve {
        Curve {
            name: "c".into(),
            model,
            min_distance: 1.0,
            max_distance: 21.0,
            rolloff: 1.0,
            cull_at_max: true,
            points: vec![[0.0, 1.0], [10.0, 0.5], [20.0, 0.0]],
        }
    }

    #[test]
    fn models_have_expected_shapes() {
        assert!((curve(Model::Inverse).gain(2.0) - 0.5).abs() < 1e-9);
        assert!((curve(Model::InverseSquare).gain(2.0) - 0.25).abs() < 1e-9);
        assert!((curve(Model::Linear).gain(11.0) - 0.5).abs() < 1e-9);
        assert!((curve(Model::Custom).gain(5.0) - 0.75).abs() < 1e-9);
        assert_eq!(curve(Model::Log).gain(21.0), 0.0);
        assert_eq!(curve(Model::Inverse).gain(30.0), 0.0);
        for m in [
            Model::Inverse,
            Model::InverseSquare,
            Model::Linear,
            Model::Log,
            Model::Custom,
        ] {
            let lut = curve(m).lut(64);
            assert!(
                lut.windows(2).all(|w| w[1].1 <= w[0].1 + 1e-12),
                "{m:?} not monotonic"
            );
        }
    }

    #[test]
    fn radius_and_budget() {
        let c = curve(Model::Linear);
        // -20 dB = 0.1 linear => 1 + 0.9 * 20 = 19 m.
        assert!((c.audible_radius(-20.0, 0.0) - 19.0).abs() < 1e-6);
        let cfg = Config {
            audible_db: -20.0,
            space: Space::Planar,
            voice_budget: 10,
            curves: vec![c],
            emitters: vec![Emitter {
                name: "e".into(),
                curve: "c".into(),
                density: 0.05,
                max_instances: 0,
                volume_db: 0.0,
            }],
        };
        let r = analyze(&cfg);
        assert!((r.total_voices - 0.05 * PI * 361.0).abs() < 1e-3);
        assert!(!r.ok(), "56 voices > budget 10");
    }

    #[test]
    fn rejects_rising_custom_curve() {
        let mut c = curve(Model::Custom);
        c.points = vec![[0.0, 0.5], [5.0, 0.9]];
        assert!(c.problems(-60.0).iter().any(|p| p.0));
        assert!(
            curve(Model::Inverse).problems(-60.0).iter().any(|p| !p.0),
            "pop warning expected"
        );
    }
}

//! Analog stick deadzone and response-curve shaping, plus quality metrics.

use crate::error::{invalid, Result};
use crate::rng::Rng;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// Deadzone geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Shape {
    /// Independent per-axis deadzone (distorts angles, snaps to cardinals).
    Axial,
    /// Magnitude cut with no rescale (jump at the edge).
    Radial,
    /// Magnitude cut rescaled from inner..outer to 0..1 (continuous).
    ScaledRadial,
    /// Scaled radial plus a sloped axial snap that preserves magnitude.
    Hybrid,
}

/// Response curve applied to normalised magnitude.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Curve {
    Linear,
    Power,
    Smoothstep,
}

/// Full stick processing parameters.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Params {
    pub shape: Shape,
    pub inner: f64,
    pub outer: f64,
    pub anti: f64,
    pub curve: Curve,
    pub exponent: f64,
    pub axis_snap: f64,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            shape: Shape::ScaledRadial,
            inner: 0.12,
            outer: 0.95,
            anti: 0.0,
            curve: Curve::Linear,
            exponent: 1.0,
            axis_snap: 0.15,
        }
    }
}

impl Params {
    /// Reject impossible parameter combinations.
    pub fn validate(&self) -> Result<()> {
        if !(0.0..1.0).contains(&self.inner) || self.outer <= self.inner || self.outer > 1.0 {
            return invalid("need 0 <= inner < outer <= 1");
        }
        if !(0.0..1.0).contains(&self.anti) {
            return invalid("anti-deadzone must be in [0, 1)");
        }
        if self.exponent <= 0.0 || !(0.0..1.0).contains(&self.axis_snap) {
            return invalid("exponent must be > 0 and axis_snap in [0, 1)");
        }
        Ok(())
    }

    fn shape_t(&self, t: f64) -> f64 {
        match self.curve {
            Curve::Linear => t,
            Curve::Power => t.powf(self.exponent),
            Curve::Smoothstep => t * t * (3.0 - 2.0 * t),
        }
    }

    /// Map a raw magnitude (0..1) to an output magnitude.
    pub fn map_mag(&self, m: f64) -> f64 {
        if m <= self.inner {
            return 0.0;
        }
        let t = ((m - self.inner) / (self.outer - self.inner)).min(1.0);
        self.anti + (1.0 - self.anti) * self.shape_t(t)
    }

    /// Process one stick sample. Pure, allocation-free.
    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        let mag = x.hypot(y);
        match self.shape {
            Shape::Radial => {
                if mag <= self.inner {
                    return (0.0, 0.0);
                }
                let m = mag.min(1.0);
                let s = self.shape_t(m) / mag;
                (x * s, y * s)
            }
            Shape::ScaledRadial => {
                if mag <= self.inner {
                    return (0.0, 0.0);
                }
                let s = self.map_mag(mag) / mag;
                (x * s, y * s)
            }
            Shape::Axial => {
                let ox = x.signum() * self.map_mag(x.abs());
                let oy = y.signum() * self.map_mag(y.abs());
                let om = ox.hypot(oy);
                if om > 1.0 {
                    (ox / om, oy / om)
                } else {
                    (ox, oy)
                }
            }
            Shape::Hybrid => {
                if mag <= self.inner {
                    return (0.0, 0.0);
                }
                let target = self.map_mag(mag);
                let (ax, ay) = (x.abs(), y.abs());
                let wx = self.axis_snap * ay;
                let wy = self.axis_snap * ax;
                let sx = x.signum() * ((ax - wx).max(0.0) / (1.0 - self.axis_snap));
                let sy = y.signum() * ((ay - wy).max(0.0) / (1.0 - self.axis_snap));
                let sm = sx.hypot(sy);
                if sm <= 1e-12 {
                    return (0.0, 0.0);
                }
                (sx / sm * target, sy / sm * target)
            }
        }
    }

    /// Largest output-magnitude step over a fine radial scan (discontinuity detector).
    pub fn edge_jump(&self) -> f64 {
        let mut worst: f64 = 0.0;
        for a in 0..18 {
            let ang = (a as f64 * 5.0 + 2.5).to_radians();
            let (c, s) = (ang.cos(), ang.sin());
            let mut prev = 0.0;
            for i in 1..=2000 {
                let m = i as f64 / 2000.0;
                let (ox, oy) = self.apply(c * m, s * m);
                let om = ox.hypot(oy);
                worst = worst.max((om - prev).abs());
                prev = om;
            }
        }
        worst
    }
}

/// What the recorded sample was meant to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Label {
    Rest,
    Diag,
    Card,
    Sweep,
    Other,
}

impl Label {
    pub fn parse(s: &str) -> Label {
        match s {
            "rest" => Label::Rest,
            "diag" => Label::Diag,
            "card" => Label::Card,
            "sweep" => Label::Sweep,
            _ => Label::Other,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Label::Rest => "rest",
            Label::Diag => "diag",
            Label::Card => "card",
            Label::Sweep => "sweep",
            Label::Other => "other",
        }
    }
}

/// One recorded stick sample.
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub t: f64,
    pub x: f64,
    pub y: f64,
    pub label: Label,
}

/// Quality metrics over a recording.
#[derive(Clone, Debug, Serialize)]
pub struct Metrics {
    pub samples: usize,
    pub rest_samples: usize,
    pub drift_rejection: f64,
    pub deflected_samples: usize,
    pub mean_angle_error_deg: f64,
    pub max_angle_error_deg: f64,
    pub reach: f64,
    pub edge_jump: f64,
}

/// Pass/fail thresholds.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Limits {
    pub min_drift_rejection: f64,
    pub max_angle_error_deg: f64,
    pub min_reach: f64,
    pub max_edge_jump: f64,
}

fn angle_diff_deg(a: f64, b: f64) -> f64 {
    let mut d = (a - b) % (2.0 * PI);
    if d > PI {
        d -= 2.0 * PI;
    } else if d < -PI {
        d += 2.0 * PI;
    }
    d.abs().to_degrees()
}

/// Evaluate `p` against labelled samples.
pub fn evaluate(p: &Params, samples: &[Sample]) -> Metrics {
    let (mut rest, mut rest_zero, mut defl) = (0usize, 0usize, 0usize);
    let (mut err_sum, mut err_max, mut reach) = (0.0f64, 0.0f64, 0.0f64);
    for s in samples {
        let (ox, oy) = p.apply(s.x, s.y);
        let om = ox.hypot(oy);
        match s.label {
            Label::Rest => {
                rest += 1;
                if om == 0.0 {
                    rest_zero += 1;
                }
            }
            Label::Diag | Label::Card | Label::Sweep => {
                if s.label == Label::Sweep {
                    reach = reach.max(om);
                }
                if s.x.hypot(s.y) > p.inner + 0.05 && om > 1e-9 {
                    let e = angle_diff_deg(oy.atan2(ox), s.y.atan2(s.x));
                    err_sum += e;
                    err_max = err_max.max(e);
                    defl += 1;
                }
            }
            Label::Other => {}
        }
    }
    Metrics {
        samples: samples.len(),
        rest_samples: rest,
        drift_rejection: if rest == 0 {
            1.0
        } else {
            rest_zero as f64 / rest as f64
        },
        deflected_samples: defl,
        mean_angle_error_deg: if defl == 0 {
            0.0
        } else {
            err_sum / defl as f64
        },
        max_angle_error_deg: err_max,
        reach,
        edge_jump: p.edge_jump(),
    }
}

/// List failed checks (empty = pass). The anti-deadzone is an intended jump.
pub fn failures(p: &Params, m: &Metrics, l: &Limits) -> Vec<String> {
    let mut f = Vec::new();
    if m.drift_rejection < l.min_drift_rejection {
        f.push(format!(
            "drift rejection {:.3} < {:.3} (raise inner deadzone)",
            m.drift_rejection, l.min_drift_rejection
        ));
    }
    if m.mean_angle_error_deg > l.max_angle_error_deg {
        f.push(format!(
            "mean angle error {:.2}° > {:.2}° (diagonal fidelity)",
            m.mean_angle_error_deg, l.max_angle_error_deg
        ));
    }
    if m.reach < l.min_reach {
        f.push(format!(
            "full deflection reaches only {:.3} (< {:.3})",
            m.reach, l.min_reach
        ));
    }
    if m.edge_jump > l.max_edge_jump + p.anti {
        f.push(format!(
            "output jump {:.3} at deadzone edge (> {:.3})",
            m.edge_jump,
            l.max_edge_jump + p.anti
        ));
    }
    f
}

/// Seeded synthetic recording: rest (with drift), diagonal, cardinal and sweep segments.
pub fn generate(seed: u64, n: usize, rate_hz: f64, drift: f64) -> Vec<Sample> {
    let mut rng = Rng::new(seed);
    let drift_ang = rng.range(0.0, 2.0 * PI);
    let (dx, dy) = (drift * drift_ang.cos(), drift * drift_ang.sin());
    let seg = 200usize;
    let mut out = Vec::with_capacity(n);
    let mut label = Label::Rest;
    let mut base = 0.0;
    for i in 0..n {
        let k = i % seg;
        if k == 0 {
            label = [Label::Rest, Label::Diag, Label::Card, Label::Sweep][rng.below(4)];
            base = (rng.below(4) as f64) * 90.0;
        }
        let u = k as f64 / seg as f64;
        let (ang, mag) = match label {
            Label::Rest => (0.0, 0.0),
            Label::Diag => (base + 45.0 + rng.gauss() * 1.0, 0.35 + 0.65 * u),
            Label::Card => (base + rng.gauss() * 1.0, 0.35 + 0.65 * u),
            _ => (base + 360.0 * u, 1.0 + rng.gauss() * 0.01),
        };
        let a = ang.to_radians();
        let (mut x, mut y) = (mag * a.cos(), mag * a.sin());
        let jitter = if label == Label::Rest {
            rng.range(0.8, 1.2)
        } else {
            1.0
        };
        x += dx * jitter + rng.gauss() * 0.006;
        y += dy * jitter + rng.gauss() * 0.006;
        let m = x.hypot(y);
        if m > 1.0 {
            x /= m;
            y /= m;
        }
        out.push(Sample {
            t: i as f64 / rate_hz,
            x,
            y,
            label,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_radial_is_continuous_and_reaches_one() {
        let p = Params::default();
        let (x, _) = p.apply(p.inner + 1e-6, 0.0);
        assert!(x < 1e-4);
        let (x, y) = p.apply(0.7, 0.7);
        assert!((x.hypot(y) - 1.0).abs() < 1e-9);
        assert!(p.edge_jump() < 0.01);
    }

    #[test]
    fn radial_jumps_at_edge() {
        let p = Params {
            shape: Shape::Radial,
            ..Params::default()
        };
        assert!(p.edge_jump() > 0.1);
    }

    #[test]
    fn axial_distorts_angles_more_than_radial() {
        let samples = generate(3, 4000, 250.0, 0.03);
        let rad = evaluate(&Params::default(), &samples);
        let ax = evaluate(
            &Params {
                shape: Shape::Axial,
                ..Params::default()
            },
            &samples,
        );
        assert!(ax.mean_angle_error_deg > rad.mean_angle_error_deg);
        assert!(rad.mean_angle_error_deg < 0.5);
    }

    #[test]
    fn drift_rejection_tracks_inner_size() {
        let samples = generate(5, 4000, 250.0, 0.2);
        let small = evaluate(&Params::default(), &samples);
        let big = evaluate(
            &Params {
                inner: 0.3,
                ..Params::default()
            },
            &samples,
        );
        assert!(small.drift_rejection < 0.2);
        assert!(big.drift_rejection > 0.99);
    }

    #[test]
    fn anti_deadzone_sets_minimum_output() {
        let p = Params {
            anti: 0.2,
            ..Params::default()
        };
        assert!((p.map_mag(p.inner + 1e-9) - 0.2).abs() < 1e-6);
        assert!(p.validate().is_ok());
        assert!(Params {
            inner: 0.9,
            outer: 0.5,
            ..p
        }
        .validate()
        .is_err());
    }

    #[test]
    fn hybrid_snaps_near_axes_but_keeps_diagonals() {
        let p = Params {
            shape: Shape::Hybrid,
            ..Params::default()
        };
        let (_, y) = p.apply(0.8, 0.05);
        assert_eq!(y, 0.0);
        let (x, y) = p.apply(0.5, 0.5);
        assert!((x - y).abs() < 1e-12);
    }
}

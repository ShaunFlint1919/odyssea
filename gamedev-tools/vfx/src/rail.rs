//! Cinematic camera rails: keyframed position/target splines, arc-length
//! reparameterisation for constant (or eased) speed, and motion limit checks.

use crate::budget::Violation;
use crate::error::{load_toml, Result, VfxError};
use crate::math::{smoothstep, spline_eval, Vec3};
use serde::{Deserialize, Serialize};
use std::path::Path;

fn d_fps() -> f32 {
    30.0
}
fn d_fov() -> f32 {
    50.0
}

/// Speed profile along the rail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ease {
    /// Constant speed.
    #[default]
    Linear,
    /// Smoothstep ease-in/ease-out on distance.
    Smooth,
}

/// Rail keyframe.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RailKey {
    pub pos: [f32; 3],
    pub target: [f32; 3],
}

/// Motion limits (omitted = unchecked).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RailLimits {
    pub max_speed: Option<f32>,
    pub max_accel: Option<f32>,
    pub max_turn_deg_s: Option<f32>,
}

/// Rail definition.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RailDef {
    pub name: String,
    pub duration: f32,
    #[serde(default = "d_fps")]
    pub fps: f32,
    #[serde(default)]
    pub ease: Ease,
    #[serde(default = "d_fov")]
    pub fov_deg: f32,
    #[serde(rename = "key")]
    pub keys: Vec<RailKey>,
    #[serde(default)]
    pub limits: RailLimits,
}

impl RailDef {
    /// Load and validate.
    pub fn load(path: &Path) -> Result<Self> {
        let d: RailDef = load_toml(path)?;
        if d.keys.len() < 2 || d.duration <= 0.0 || d.fps <= 0.0 {
            return Err(VfxError::Invalid(
                "rail needs >= 2 keys, duration > 0, fps > 0".into(),
            ));
        }
        Ok(d)
    }
}

/// Cumulative arc-length table over spline parameter.
pub struct ArcTable {
    params: Vec<f32>,
    dist: Vec<f32>,
}

impl ArcTable {
    /// Densely sample `pts` with `per_seg` samples per span.
    pub fn new(pts: &[Vec3], per_seg: usize) -> Self {
        let n = (pts.len() - 1) * per_seg + 1;
        let mut params = Vec::with_capacity(n);
        let mut dist = Vec::with_capacity(n);
        let mut prev = pts[0];
        let mut acc = 0.0;
        for k in 0..n {
            let s = k as f32 / per_seg as f32;
            let p = spline_eval(pts, s);
            acc += (p - prev).length();
            prev = p;
            params.push(s);
            dist.push(acc);
        }
        Self { params, dist }
    }

    /// Total length.
    pub fn length(&self) -> f32 {
        *self.dist.last().unwrap_or(&0.0)
    }

    /// Spline parameter at arc distance `d` (binary search + lerp).
    pub fn param_at(&self, d: f32) -> f32 {
        let d = d.clamp(0.0, self.length());
        let i = self.dist.partition_point(|&x| x < d);
        if i == 0 {
            return self.params[0];
        }
        let (d0, d1) = (self.dist[i - 1], self.dist[i]);
        let f = if d1 > d0 { (d - d0) / (d1 - d0) } else { 0.0 };
        self.params[i - 1] + (self.params[i] - self.params[i - 1]) * f
    }
}

/// One output frame.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct RailSample {
    pub frame: u32,
    pub time: f32,
    pub pos: [f32; 3],
    pub target: [f32; 3],
    pub speed: f32,
    pub accel: f32,
    pub turn_deg_s: f32,
}

/// Summary metrics.
#[derive(Clone, Debug, Serialize)]
pub struct RailReport {
    pub length: f32,
    pub frames: usize,
    pub peak_speed: f32,
    pub peak_accel: f32,
    pub peak_turn_deg_s: f32,
    /// Max relative deviation of per-frame step from the ideal (linear ease).
    pub speed_uniformity_error: f32,
}

/// Sample the rail at its fps.
pub fn sample(def: &RailDef) -> (Vec<RailSample>, RailReport) {
    let pos: Vec<Vec3> = def.keys.iter().map(|k| Vec3::from_arr(k.pos)).collect();
    let tgt: Vec<Vec3> = def.keys.iter().map(|k| Vec3::from_arr(k.target)).collect();
    let table = ArcTable::new(&pos, 256);
    let len = table.length();
    let n = (def.duration * def.fps).round() as usize + 1;
    let mut out: Vec<RailSample> = Vec::with_capacity(n);
    let (mut prev_v, mut prev_dir) = (Vec3::ZERO, Vec3::ZERO);
    let ideal = len / (n - 1).max(1) as f32;
    let mut uni_err = 0.0f32;
    for f in 0..n {
        let u = f as f32 / (n - 1).max(1) as f32;
        let e = match def.ease {
            Ease::Linear => u,
            Ease::Smooth => smoothstep(u),
        };
        let s = table.param_at(len * e);
        let p = spline_eval(&pos, s);
        let t = spline_eval(&tgt, s);
        let dir = (t - p).normalize();
        let (mut speed, mut accel, mut turn) = (0.0, 0.0, 0.0);
        if let Some(prev) = out.last() {
            let step = p - Vec3::from_arr(prev.pos);
            let v = step * def.fps;
            speed = v.length();
            if f > 1 {
                accel = (v - prev_v).length() * def.fps;
            }
            turn = dir.dot(prev_dir).clamp(-1.0, 1.0).acos().to_degrees() * def.fps;
            prev_v = v;
            if def.ease == Ease::Linear && ideal > 0.0 {
                uni_err = uni_err.max((step.length() - ideal).abs() / ideal);
            }
        }
        prev_dir = dir;
        out.push(RailSample {
            frame: f as u32,
            time: f as f32 / def.fps,
            pos: p.to_arr(),
            target: t.to_arr(),
            speed,
            accel,
            turn_deg_s: turn,
        });
    }
    let peak = |g: fn(&RailSample) -> f32| out.iter().map(g).fold(0.0f32, f32::max);
    let report = RailReport {
        length: len,
        frames: n,
        peak_speed: peak(|s| s.speed),
        peak_accel: peak(|s| s.accel),
        peak_turn_deg_s: peak(|s| s.turn_deg_s),
        speed_uniformity_error: uni_err,
    };
    (out, report)
}

/// Check the report against limits.
pub fn check(r: &RailReport, l: &RailLimits) -> Vec<Violation> {
    [
        ("speed", r.peak_speed, l.max_speed),
        ("accel", r.peak_accel, l.max_accel),
        ("turn_deg_s", r.peak_turn_deg_s, l.max_turn_deg_s),
    ]
    .iter()
    .filter_map(|&(m, v, lim)| {
        lim.filter(|&x| v > x).map(|x| Violation {
            metric: m.into(),
            value: v as f64,
            limit: x as f64,
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rail(ease: Ease) -> RailDef {
        RailDef {
            name: "t".into(),
            duration: 4.0,
            fps: 30.0,
            ease,
            fov_deg: 50.0,
            keys: vec![
                RailKey {
                    pos: [0.0, 1.0, 0.0],
                    target: [0.0, 0.0, 5.0],
                },
                RailKey {
                    pos: [1.0, 1.0, 0.0],
                    target: [0.0, 0.0, 5.0],
                },
                RailKey {
                    pos: [8.0, 2.0, 3.0],
                    target: [0.0, 0.0, 5.0],
                },
                RailKey {
                    pos: [9.0, 2.0, 6.0],
                    target: [0.0, 0.0, 5.0],
                },
            ],
            limits: RailLimits::default(),
        }
    }

    #[test]
    fn linear_ease_gives_constant_speed() {
        let (s, r) = sample(&rail(Ease::Linear));
        assert_eq!(s.len(), 121);
        assert!(
            r.speed_uniformity_error < 0.02,
            "err {}",
            r.speed_uniformity_error
        );
        let expect = r.length / 4.0;
        assert!((s[60].speed - expect).abs() / expect < 0.02);
    }

    #[test]
    fn smooth_ease_slows_ends_and_limits_trip() {
        let (s, r) = sample(&rail(Ease::Smooth));
        assert!(s[1].speed < s[60].speed * 0.2);
        let lim = RailLimits {
            max_speed: Some(r.peak_speed * 0.5),
            max_accel: None,
            max_turn_deg_s: Some(1e6),
        };
        let v = check(&r, &lim);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].metric, "speed");
        let t = ArcTable::new(&[Vec3::ZERO, Vec3::new(2.0, 0.0, 0.0)], 16);
        assert!((t.param_at(1.0) - 0.5).abs() < 1e-3);
    }
}

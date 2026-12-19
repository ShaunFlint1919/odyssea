//! Trauma-based camera shake: events add trauma, trauma decays linearly,
//! shake amplitude = trauma^exponent driving smooth 1D gradient noise per
//! channel. Baked at a fixed rate, with motion-comfort metrics.

use crate::budget::Violation;
use crate::error::{load_toml, Result, VfxError};
use crate::noise::gnoise1;
use serde::{Deserialize, Serialize};
use std::path::Path;

fn d_fps() -> f32 {
    60.0
}
fn d_exp() -> f32 {
    2.0
}

/// A trauma impulse.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraumaEvent {
    pub time: f32,
    pub amount: f32,
}

/// Comfort thresholds; any omitted limit is not checked.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Comfort {
    /// deg/s
    pub max_angular_velocity: Option<f32>,
    /// deg/s^2
    pub max_angular_accel: Option<f32>,
    /// deg
    pub max_peak_angle: Option<f32>,
    /// Seconds of shake above 10% amplitude.
    pub max_shake_seconds: Option<f32>,
}

/// Shake preset.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShakeDef {
    pub name: String,
    pub duration: f32,
    #[serde(default = "d_fps")]
    pub fps: f32,
    /// Max yaw, pitch, roll in degrees at full shake.
    pub max_angles_deg: [f32; 3],
    /// Max positional offset at full shake.
    #[serde(default)]
    pub max_offset: [f32; 3],
    /// Noise frequency (Hz).
    pub frequency: f32,
    /// Trauma lost per second.
    pub decay: f32,
    #[serde(default = "d_exp")]
    pub exponent: f32,
    #[serde(default, rename = "event")]
    pub events: Vec<TraumaEvent>,
    #[serde(default)]
    pub comfort: Comfort,
}

impl ShakeDef {
    /// Load and validate.
    pub fn load(path: &Path) -> Result<Self> {
        let d: ShakeDef = load_toml(path)?;
        if !(d.duration > 0.0
            && d.fps > 0.0
            && d.frequency > 0.0
            && d.decay >= 0.0
            && d.exponent > 0.0)
        {
            return Err(VfxError::Invalid(
                "duration, fps, frequency, exponent must be > 0 and decay >= 0".into(),
            ));
        }
        Ok(d)
    }
}

/// One baked sample: time, trauma, yaw, pitch, roll (deg), offset xyz.
pub type ShakeSample = [f32; 8];

/// Bake the shake at `def.fps`.
pub fn bake(def: &ShakeDef, seed: u32) -> Vec<ShakeSample> {
    let dt = 1.0 / def.fps;
    let n = (def.duration * def.fps).round() as usize + 1;
    let mut events = def.events.clone();
    events.sort_by(|a, b| a.time.total_cmp(&b.time));
    let mut out = Vec::with_capacity(n);
    let (mut trauma, mut ei) = (0.0f32, 0);
    let seeds: [u32; 6] =
        std::array::from_fn(|c| seed.wrapping_mul(0x9E37_79B9).wrapping_add(c as u32 * 7919));
    for k in 0..n {
        let t = k as f32 * dt;
        if k > 0 {
            trauma = (trauma - def.decay * dt).max(0.0);
        }
        while ei < events.len() && events[ei].time <= t + 1e-6 {
            trauma = (trauma + events[ei].amount).clamp(0.0, 1.0);
            ei += 1;
        }
        let s = trauma.powf(def.exponent);
        let x = t * def.frequency;
        let mut row = [t, trauma, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        for c in 0..3 {
            row[2 + c] = def.max_angles_deg[c] * s * gnoise1(x, seeds[c]);
            row[5 + c] = def.max_offset[c] * s * gnoise1(x, seeds[3 + c]);
        }
        out.push(row);
    }
    out
}

/// Motion comfort metrics.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ShakeMetrics {
    pub samples: usize,
    pub peak_angle: f32,
    pub rms_angle: f32,
    pub peak_angular_velocity: f32,
    pub peak_angular_accel: f32,
    pub shake_seconds: f32,
    pub peak_offset: f32,
}

/// Compute metrics with finite differences at the bake rate.
pub fn metrics(samples: &[ShakeSample], fps: f32, max_angle: f32) -> ShakeMetrics {
    let mut m = ShakeMetrics {
        samples: samples.len(),
        ..Default::default()
    };
    let mut sum_sq = 0.0f64;
    let mut prev_w: Option<[f32; 3]> = None;
    let thresh = 0.1 * max_angle;
    for (k, s) in samples.iter().enumerate() {
        let ang = (s[2] * s[2] + s[3] * s[3] + s[4] * s[4]).sqrt();
        m.peak_angle = m.peak_angle.max(ang);
        m.peak_offset = m
            .peak_offset
            .max((s[5] * s[5] + s[6] * s[6] + s[7] * s[7]).sqrt());
        sum_sq += (ang * ang) as f64;
        if ang > thresh && thresh > 0.0 {
            m.shake_seconds += 1.0 / fps;
        }
        if k > 0 {
            let p = &samples[k - 1];
            let w = [
                (s[2] - p[2]) * fps,
                (s[3] - p[3]) * fps,
                (s[4] - p[4]) * fps,
            ];
            m.peak_angular_velocity = m
                .peak_angular_velocity
                .max((w[0] * w[0] + w[1] * w[1] + w[2] * w[2]).sqrt());
            if let Some(pw) = prev_w {
                let a = [
                    (w[0] - pw[0]) * fps,
                    (w[1] - pw[1]) * fps,
                    (w[2] - pw[2]) * fps,
                ];
                m.peak_angular_accel = m
                    .peak_angular_accel
                    .max((a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt());
            }
            prev_w = Some(w);
        }
    }
    m.rms_angle = (sum_sq / samples.len().max(1) as f64).sqrt() as f32;
    m
}

/// Compare metrics against comfort limits.
pub fn check(m: &ShakeMetrics, c: &Comfort) -> Vec<Violation> {
    let pairs = [
        (
            "angular_velocity_deg_s",
            m.peak_angular_velocity,
            c.max_angular_velocity,
        ),
        (
            "angular_accel_deg_s2",
            m.peak_angular_accel,
            c.max_angular_accel,
        ),
        ("peak_angle_deg", m.peak_angle, c.max_peak_angle),
        ("shake_seconds", m.shake_seconds, c.max_shake_seconds),
    ];
    pairs
        .iter()
        .filter_map(|&(name, v, lim)| {
            lim.filter(|&l| v > l).map(|l| Violation {
                metric: name.into(),
                value: v as f64,
                limit: l as f64,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(freq: f32) -> ShakeDef {
        ShakeDef {
            name: "t".into(),
            duration: 2.0,
            fps: 60.0,
            max_angles_deg: [5.0, 4.0, 3.0],
            max_offset: [0.1, 0.1, 0.0],
            frequency: freq,
            decay: 1.0,
            exponent: 2.0,
            events: vec![TraumaEvent {
                time: 0.0,
                amount: 1.0,
            }],
            comfort: Comfort::default(),
        }
    }

    #[test]
    fn trauma_decays_to_zero_and_is_deterministic() {
        let a = bake(&def(10.0), 3);
        assert_eq!(a.len(), 121);
        assert!((a[0][1] - 1.0).abs() < 1e-6);
        assert!(a[30][1] > 0.45 && a[30][1] < 0.55);
        assert!(a[61..].iter().all(|s| s[1] == 0.0 && s[2] == 0.0));
        assert_eq!(a, bake(&def(10.0), 3));
        assert_ne!(a, bake(&def(10.0), 4));
    }

    #[test]
    fn higher_frequency_is_less_comfortable() {
        let slow = metrics(&bake(&def(2.0), 1), 60.0, 5.0);
        let fast = metrics(&bake(&def(25.0), 1), 60.0, 5.0);
        assert!(fast.peak_angular_velocity > slow.peak_angular_velocity);
        let lim = Comfort {
            max_angular_velocity: Some(slow.peak_angular_velocity * 1.01),
            ..Default::default()
        };
        assert!(check(&slow, &lim).is_empty());
        assert_eq!(check(&fast, &lim).len(), 1);
    }
}

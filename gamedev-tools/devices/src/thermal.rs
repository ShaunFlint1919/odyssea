//! Mobile performance / thermal budget planner: per-tier frame costs, a DVFS
//! power model and a lumped RC thermal model with a throttling governor.

use crate::error::{invalid, Result};
use serde::{Deserialize, Serialize};

fn d_ambient() -> f64 {
    25.0
}
fn d_throttle() -> f64 {
    43.0
}
fn d_hyst() -> f64 {
    2.0
}
fn d_min_perf() -> f64 {
    0.55
}
fn d_exp() -> f64 {
    2.5
}
fn d_step() -> f64 {
    0.02
}

/// Device power and thermal characteristics.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    pub name: String,
    pub battery_wh: f64,
    pub base_w: f64,
    pub display_w: f64,
    pub cpu_max_w: f64,
    pub gpu_max_w: f64,
    /// Thermal resistance skin↔ambient (°C/W).
    pub r_c_per_w: f64,
    /// Thermal capacitance (J/°C).
    pub c_j_per_c: f64,
    #[serde(default = "d_ambient")]
    pub ambient_c: f64,
    #[serde(default = "d_throttle")]
    pub throttle_c: f64,
    #[serde(default = "d_hyst")]
    pub hysteresis_c: f64,
    #[serde(default = "d_min_perf")]
    pub min_perf: f64,
    /// Power ∝ perf^exp at fixed utilisation (DVFS).
    #[serde(default = "d_exp")]
    pub dvfs_exp: f64,
    /// Governor clock change per second.
    #[serde(default = "d_step")]
    pub perf_step: f64,
}

/// A quality tier's per-frame costs at full clocks.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tier {
    pub name: String,
    pub cpu_ms: f64,
    pub gpu_ms: f64,
    pub target_fps: f64,
    #[serde(default)]
    pub required: bool,
}

/// Planning targets.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Targets {
    pub session_min: f64,
    pub min_fps_ratio: f64,
    pub min_throttle_min: f64,
    pub max_drain_pct_h: f64,
}

impl Default for Targets {
    fn default() -> Self {
        Targets {
            session_min: 60.0,
            min_fps_ratio: 0.9,
            min_throttle_min: 20.0,
            max_drain_pct_h: 30.0,
        }
    }
}

/// Plan file.
#[derive(Clone, Debug, Deserialize)]
pub struct Plan {
    pub device: Device,
    #[serde(rename = "tier")]
    pub tiers: Vec<Tier>,
    #[serde(default)]
    pub targets: Targets,
}

/// Instantaneous operating point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub fps: f64,
    pub cpu_util: f64,
    pub gpu_util: f64,
    pub power_w: f64,
}

/// Operating point of a tier at clock scale `perf` (vsync-capped).
pub fn operating_point(d: &Device, t: &Tier, perf: f64) -> Point {
    let (cpu, gpu) = (t.cpu_ms / perf, t.gpu_ms / perf);
    let frame = cpu.max(gpu).max(1000.0 / t.target_fps);
    let fps = 1000.0 / frame;
    let (cu, gu) = ((cpu * fps / 1000.0).min(1.0), (gpu * fps / 1000.0).min(1.0));
    let k = perf.powf(d.dvfs_exp);
    Point {
        fps,
        cpu_util: cu,
        gpu_util: gu,
        power_w: d.base_w + d.display_w + (d.cpu_max_w * cu + d.gpu_max_w * gu) * k,
    }
}

/// Analytic time (min) until the throttle temperature at full clocks, or None.
pub fn time_to_throttle_min(d: &Device, power_w: f64) -> Option<f64> {
    let rise = power_w * d.r_c_per_w;
    let need = d.throttle_c - d.ambient_c;
    if rise <= need {
        return None;
    }
    let tau = d.r_c_per_w * d.c_j_per_c;
    Some(-tau * (1.0 - need / rise).ln() / 60.0)
}

/// Per-tier simulation result.
#[derive(Clone, Debug, Serialize)]
pub struct TierReport {
    pub name: String,
    pub required: bool,
    pub cpu_util: f64,
    pub gpu_util: f64,
    pub initial_fps: f64,
    pub initial_power_w: f64,
    pub steady_temp_c: f64,
    pub time_to_throttle_min: Option<f64>,
    pub sustained_fps: f64,
    pub min_fps: f64,
    pub mean_power_w: f64,
    pub drain_pct_per_h: f64,
    pub hours_to_empty: f64,
    pub end_temp_c: f64,
    pub end_perf: f64,
    pub failures: Vec<String>,
    pub pass: bool,
}

/// Simulate one tier for the session (1 s steps, exact RC update per step).
pub fn simulate(d: &Device, t: &Tier, tg: &Targets) -> Result<TierReport> {
    if d.r_c_per_w <= 0.0 || d.c_j_per_c <= 0.0 || d.battery_wh <= 0.0 || t.target_fps <= 0.0 {
        return invalid(format!(
            "{}: thermal constants, battery and fps must be > 0",
            t.name
        ));
    }
    let p0 = operating_point(d, t, 1.0);
    let tau = d.r_c_per_w * d.c_j_per_c;
    let decay = (-1.0 / tau).exp();
    let steps = (tg.session_min * 60.0).round().max(1.0) as usize;
    let tail_from = steps - steps / 4;
    let (mut temp, mut perf) = (d.ambient_c, 1.0f64);
    let (mut e_j, mut tail_fps, mut tail_n, mut min_fps) = (0.0, 0.0, 0usize, f64::INFINITY);
    for s in 0..steps {
        let pt = operating_point(d, t, perf);
        let teq = d.ambient_c + pt.power_w * d.r_c_per_w;
        temp = teq + (temp - teq) * decay;
        e_j += pt.power_w;
        min_fps = min_fps.min(pt.fps);
        if s >= tail_from {
            tail_fps += pt.fps;
            tail_n += 1;
        }
        if temp > d.throttle_c {
            perf = (perf - d.perf_step).max(d.min_perf);
        } else if temp < d.throttle_c - d.hysteresis_c {
            perf = (perf + d.perf_step).min(1.0);
        }
    }
    let mean_power = e_j / steps as f64;
    let drain = mean_power / d.battery_wh * 100.0;
    let ttt = time_to_throttle_min(d, p0.power_w);
    let sustained = tail_fps / tail_n.max(1) as f64;
    let mut failures = Vec::new();
    if p0.fps < t.target_fps - 1e-6 {
        failures.push(format!(
            "cannot reach {:.0} fps even unthrottled ({:.1})",
            t.target_fps, p0.fps
        ));
    }
    if sustained < t.target_fps * tg.min_fps_ratio {
        failures.push(format!(
            "sustained {:.1} fps < {:.0}% of target",
            sustained,
            tg.min_fps_ratio * 100.0
        ));
    }
    if let Some(m) = ttt {
        if m < tg.min_throttle_min {
            failures.push(format!(
                "throttles after {m:.1} min (< {:.0} min)",
                tg.min_throttle_min
            ));
        }
    }
    if drain > tg.max_drain_pct_h {
        failures.push(format!(
            "battery drain {drain:.1}%/h > {:.0}%/h",
            tg.max_drain_pct_h
        ));
    }
    Ok(TierReport {
        name: t.name.clone(),
        required: t.required,
        cpu_util: p0.cpu_util,
        gpu_util: p0.gpu_util,
        initial_fps: p0.fps,
        initial_power_w: p0.power_w,
        steady_temp_c: d.ambient_c + p0.power_w * d.r_c_per_w,
        time_to_throttle_min: ttt,
        sustained_fps: sustained,
        min_fps,
        mean_power_w: mean_power,
        drain_pct_per_h: drain,
        hours_to_empty: 100.0 / drain.max(1e-9),
        end_temp_c: temp,
        end_perf: perf,
        pass: failures.is_empty(),
        failures,
    })
}

/// Simulate all tiers; returns reports and the highest passing tier.
pub fn plan(p: &Plan) -> Result<(Vec<TierReport>, Option<String>)> {
    let reps = p
        .tiers
        .iter()
        .map(|t| simulate(&p.device, t, &p.targets))
        .collect::<Result<Vec<_>>>()?;
    let rec = reps.iter().rev().find(|r| r.pass).map(|r| r.name.clone());
    Ok((reps, rec))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev() -> Device {
        Device {
            name: "phone".into(),
            battery_wh: 15.0,
            base_w: 0.6,
            display_w: 0.8,
            cpu_max_w: 3.0,
            gpu_max_w: 4.0,
            r_c_per_w: 4.0,
            c_j_per_c: 120.0,
            ambient_c: 25.0,
            throttle_c: 43.0,
            hysteresis_c: 2.0,
            min_perf: 0.55,
            dvfs_exp: 2.5,
            perf_step: 0.02,
        }
    }

    fn tier(cpu: f64, gpu: f64) -> Tier {
        Tier {
            name: "t".into(),
            cpu_ms: cpu,
            gpu_ms: gpu,
            target_fps: 60.0,
            required: true,
        }
    }

    #[test]
    fn light_tier_never_throttles() {
        let r = simulate(&dev(), &tier(3.0, 4.0), &Targets::default()).unwrap();
        assert!(r.time_to_throttle_min.is_none());
        assert!((r.sustained_fps - 60.0).abs() < 1e-6);
        assert!(r.pass, "{r:?}");
    }

    #[test]
    fn heavy_tier_throttles_and_loses_fps() {
        let r = simulate(&dev(), &tier(12.0, 16.0), &Targets::default()).unwrap();
        let ttt = r.time_to_throttle_min.unwrap();
        assert!(ttt < 10.0);
        assert!(r.sustained_fps < 60.0 * 0.9);
        assert!(!r.pass);
        assert!(r.end_perf < 1.0);
    }

    #[test]
    fn analytic_throttle_time_matches_rc_curve() {
        let d = dev();
        let p = 6.0;
        let t = time_to_throttle_min(&d, p).unwrap() * 60.0;
        let tau = d.r_c_per_w * d.c_j_per_c;
        let temp = d.ambient_c + p * d.r_c_per_w * (1.0 - (-t / tau).exp());
        assert!((temp - d.throttle_c).abs() < 1e-9);
    }
}

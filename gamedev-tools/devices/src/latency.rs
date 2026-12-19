//! Input-to-photon latency: a stage model with Monte-Carlo distributions and an
//! analyser for measured timestamp logs.

use crate::error::{invalid, Result};
use crate::rng::Rng;
use crate::stats::{self, Summary};
use serde::{Deserialize, Serialize};

fn yes() -> bool {
    true
}
fn half() -> f64 {
    0.5
}

/// End-to-end pipeline description (all times in ms, rates in Hz).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Model {
    pub name: String,
    pub poll_hz: f64,
    #[serde(default)]
    pub transport_ms: f64,
    #[serde(default)]
    pub transport_jitter_ms: f64,
    #[serde(default)]
    pub os_ms: f64,
    pub tick_hz: f64,
    #[serde(default)]
    pub sim_ms: f64,
    #[serde(default)]
    pub render_cpu_ms: f64,
    #[serde(default)]
    pub gpu_ms: f64,
    #[serde(default)]
    pub queued_frames: u32,
    pub refresh_hz: f64,
    #[serde(default = "yes")]
    pub vsync: bool,
    /// Vertical screen position (0 = top, 1 = bottom) where the response is observed.
    #[serde(default = "half")]
    pub scanout_target: f64,
    #[serde(default)]
    pub display_ms: f64,
    #[serde(default)]
    pub pixel_response_ms: f64,
    /// Optional p95 budget used by `check`.
    #[serde(default)]
    pub budget_ms: Option<f64>,
}

/// Model collection file.
#[derive(Clone, Debug, Deserialize)]
pub struct Models {
    #[serde(rename = "model")]
    pub list: Vec<Model>,
}

/// Pipeline stage names, in order.
pub const STAGES: [&str; 8] = [
    "poll_wait",
    "transport",
    "os",
    "tick_wait",
    "sim_render",
    "queue",
    "present_wait",
    "display",
];

impl Model {
    pub fn validate(&self) -> Result<()> {
        if self.poll_hz <= 0.0 || self.tick_hz <= 0.0 || self.refresh_hz <= 0.0 {
            return invalid(format!("{}: rates must be > 0", self.name));
        }
        if !(0.0..=1.0).contains(&self.scanout_target) {
            return invalid(format!("{}: scanout_target must be in 0..1", self.name));
        }
        Ok(())
    }

    /// Stage durations for an input event at absolute time `t0` (ms).
    pub fn stages(&self, t0: f64, jitter_u: f64) -> [f64; 8] {
        let mut s = [0.0; 8];
        let next = |t: f64, period: f64| (t / period).ceil() * period;
        let poll_p = 1000.0 / self.poll_hz;
        let mut t = next(t0, poll_p);
        s[0] = t - t0;
        s[1] = self.transport_ms + jitter_u * self.transport_jitter_ms;
        s[2] = self.os_ms;
        t += s[1] + s[2];
        let tick_p = 1000.0 / self.tick_hz;
        let tick = next(t, tick_p);
        s[3] = tick - t;
        s[4] = self.sim_ms + self.render_cpu_ms + self.gpu_ms;
        let rp = 1000.0 / self.refresh_hz;
        s[5] = self.queued_frames as f64 * rp;
        t = tick + s[4] + s[5];
        s[6] = if self.vsync {
            next(t, rp) - t + self.scanout_target * rp
        } else {
            let phase = (t / rp).fract();
            (self.scanout_target - phase).rem_euclid(1.0) * rp
        };
        s[7] = self.display_ms + self.pixel_response_ms;
        s
    }
}

/// Monte-Carlo result.
#[derive(Clone, Debug, Serialize)]
pub struct Distribution {
    pub model: String,
    pub summary: Summary,
    pub stage_means: Vec<(String, f64)>,
    pub budget_ms: Option<f64>,
    pub pass: bool,
    #[serde(skip)]
    pub samples: Vec<f64>,
}

/// Simulate `n` events with uniformly random phase.
pub fn simulate(m: &Model, n: usize, seed: u64) -> Result<Distribution> {
    m.validate()?;
    let mut rng = Rng::new(seed);
    let mut samples = vec![0.0; n];
    let mut sums = [0.0; 8];
    for x in samples.iter_mut() {
        let st = m.stages(rng.range(0.0, 1000.0), rng.f64());
        for (a, v) in sums.iter_mut().zip(st) {
            *a += v;
        }
        *x = st.iter().sum();
    }
    let summary = Summary::of(&samples);
    let pass = m.budget_ms.is_none_or(|b| summary.p95 <= b);
    Ok(Distribution {
        model: m.name.clone(),
        stage_means: STAGES
            .iter()
            .zip(sums)
            .map(|(s, v)| (s.to_string(), v / n.max(1) as f64))
            .collect(),
        summary,
        budget_ms: m.budget_ms,
        pass,
        samples,
    })
}

/// Analysis of a measured input→photon log.
#[derive(Clone, Debug, Serialize)]
pub struct LogAnalysis {
    pub rows: usize,
    pub invalid: usize,
    pub outliers: usize,
    pub median: f64,
    pub mad: f64,
    pub summary: Summary,
    #[serde(skip)]
    pub inliers: Vec<f64>,
}

/// Robust analysis: drop non-positive latencies, reject > `k` scaled MADs.
pub fn analyze_log(input_ms: &[f64], photon_ms: &[f64], k: f64) -> Result<LogAnalysis> {
    let lat: Vec<f64> = input_ms.iter().zip(photon_ms).map(|(i, p)| p - i).collect();
    let valid: Vec<f64> = lat
        .iter()
        .copied()
        .filter(|l| *l > 0.0 && l.is_finite())
        .collect();
    if valid.is_empty() {
        return invalid("no valid latency rows");
    }
    let s = stats::sorted(&valid);
    let median = stats::percentile_sorted(&s, 50.0);
    let dev: Vec<f64> = stats::sorted(&s.iter().map(|x| (x - median).abs()).collect::<Vec<_>>());
    let mad = stats::percentile_sorted(&dev, 50.0) * 1.4826;
    let inliers: Vec<f64> = s
        .iter()
        .copied()
        .filter(|x| (x - median).abs() <= k * mad.max(0.1))
        .collect();
    Ok(LogAnalysis {
        rows: lat.len(),
        invalid: lat.len() - valid.len(),
        outliers: valid.len() - inliers.len(),
        median,
        mad,
        summary: Summary::of(&inliers),
        inliers,
    })
}

/// Synthesise a measured log from a model (measurement noise, outliers, bad rows).
pub fn generate_log(m: &Model, n: usize, seed: u64) -> Result<Vec<(usize, f64, f64)>> {
    let d = simulate(m, n, seed)?;
    let mut rng = Rng::new(seed ^ 0xABCD);
    let mut out = Vec::with_capacity(n);
    let mut t = 1000.0;
    for (i, lat) in d.samples.iter().enumerate() {
        t += rng.range(200.0, 400.0);
        let mut l = lat + rng.gauss() * 0.5;
        if rng.chance(0.01) {
            l += rng.range(40.0, 120.0);
        }
        if rng.chance(0.005) {
            l = -rng.range(1.0, 10.0);
        }
        out.push((i, t, t + l));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> Model {
        Model {
            name: "m".into(),
            poll_hz: 250.0,
            transport_ms: 1.0,
            transport_jitter_ms: 1.0,
            os_ms: 0.5,
            tick_hz: 60.0,
            sim_ms: 3.0,
            render_cpu_ms: 4.0,
            gpu_ms: 8.0,
            queued_frames: 1,
            refresh_hz: 60.0,
            vsync: true,
            scanout_target: 0.5,
            display_ms: 3.0,
            pixel_response_ms: 4.0,
            budget_ms: Some(80.0),
        }
    }

    #[test]
    fn deterministic_and_plausible() {
        let a = simulate(&model(), 5000, 3).unwrap();
        let b = simulate(&model(), 5000, 3).unwrap();
        assert_eq!(a.summary, b.summary);
        // fixed costs ≈ 1.5+0.5+15+16.7+8.3+7 = 49, plus waits
        assert!(
            a.summary.mean > 55.0 && a.summary.mean < 75.0,
            "{:?}",
            a.summary
        );
        assert!(a.pass);
    }

    #[test]
    fn vsync_off_is_faster() {
        let on = simulate(&model(), 4000, 1).unwrap();
        let off = simulate(
            &Model {
                vsync: false,
                ..model()
            },
            4000,
            1,
        )
        .unwrap();
        assert!(off.summary.mean < on.summary.mean);
    }

    #[test]
    fn log_analysis_rejects_outliers() {
        let input: Vec<f64> = (0..100).map(|i| i as f64 * 100.0).collect();
        let mut photon: Vec<f64> = input
            .iter()
            .enumerate()
            .map(|(i, t)| t + 40.0 + (i % 5) as f64)
            .collect();
        photon[10] += 200.0;
        photon[20] = input[20] - 5.0;
        let a = analyze_log(&input, &photon, 5.0).unwrap();
        assert_eq!(a.invalid, 1);
        assert_eq!(a.outliers, 1);
        assert!(a.summary.max < 45.0);
    }
}

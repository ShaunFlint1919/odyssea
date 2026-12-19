//! Static (analytic) cost estimation of effect definitions and per-platform
//! budget checks.

use crate::curve::float_curve;
use crate::effect::{Blend, EffectDef};
use crate::error::{load_toml, Result, VfxError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

fn one() -> f32 {
    1.0
}

/// Budget limits for one platform tier.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Platform {
    pub max_particles: u32,
    pub max_emitters: u32,
    pub max_texture_kb: u32,
    /// Max average full-screen layers of particle fill.
    pub max_overdraw: f32,
    #[serde(default)]
    pub max_particles_per_emitter: Option<u32>,
    /// Fill cost multiplier for alpha-blended (sorted) particles.
    #[serde(default = "one")]
    pub alpha_cost: f32,
}

/// A platform budget file: `[platform.<name>]` tables.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformFile {
    #[serde(rename = "platform")]
    pub platforms: BTreeMap<String, Platform>,
}

impl PlatformFile {
    /// Load a platform file.
    pub fn load(path: &Path) -> Result<Self> {
        let f: PlatformFile = load_toml(path)?;
        if f.platforms.is_empty() {
            return Err(VfxError::Invalid("no [platform.*] tables".into()));
        }
        Ok(f)
    }
}

/// Per-emitter estimate.
#[derive(Clone, Debug, Serialize)]
pub struct EmitterEstimate {
    pub name: String,
    pub steady: f32,
    pub peak: f32,
    pub mean_area_px: f32,
    pub overdraw: f32,
}

/// Whole-effect estimate.
#[derive(Clone, Debug, Serialize)]
pub struct Estimate {
    pub effect: String,
    pub emitters: u32,
    pub steady_particles: f32,
    pub peak_particles: f32,
    pub texture_kb: u32,
    pub overdraw: f32,
    pub per_emitter: Vec<EmitterEstimate>,
}

/// One exceeded limit.
#[derive(Clone, Debug, Serialize)]
pub struct Violation {
    pub metric: String,
    pub value: f64,
    pub limit: f64,
}

/// Largest number of burst particles alive at once, assuming each burst
/// lives `life` seconds (sliding window over sorted burst times).
fn burst_window_peak(bursts: &[(f32, u32)], life: f32) -> u32 {
    let mut best = 0;
    let mut sum = 0;
    let mut lo = 0;
    for hi in 0..bursts.len() {
        sum += bursts[hi].1;
        while bursts[hi].0 - bursts[lo].0 >= life {
            sum -= bursts[lo].1;
            lo += 1;
        }
        best = best.max(sum);
    }
    best
}

/// Analytic estimate: Little's law for continuous emission plus a sliding
/// window over bursts; fill from mean projected area weighted by the
/// size-over-life curve squared.
pub fn estimate(def: &EffectDef, alpha_cost: f32) -> Result<Estimate> {
    let ppu = def.view.px_per_unit();
    let screen = (def.view.resolution[0] * def.view.resolution[1]) as f32;
    let mut per = Vec::with_capacity(def.emitters.len());
    let mut textures: BTreeMap<String, u32> = BTreeMap::new();
    let mut anon_tex = 0u32;
    for e in &def.emitters {
        let cap = e.max_particles as f32;
        let mut bursts: Vec<(f32, u32)> = e.bursts.iter().map(|b| (b.time, b.count)).collect();
        bursts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let max_life = e.lifetime[1];
        let window = e.stop.map_or(f32::INFINITY, |s| (s - e.start).max(0.0));
        let steady = (e.rate * e.mean_lifetime().min(window)).min(cap);
        let peak =
            (e.rate * max_life.min(window) + burst_window_peak(&bursts, max_life) as f32).min(cap);
        let curve = float_curve(&e.size_over_life, e.size_interp, 1.0)?;
        let n = 64;
        let mean_sq = (0..n)
            .map(|k| curve.eval((k as f32 + 0.5) / n as f32)[0].powi(2))
            .sum::<f32>()
            / n as f32;
        let d: f32 = 0.5 * (e.size[0] + e.size[1]);
        let area = std::f32::consts::PI * (0.5 * d * ppu).powi(2) * mean_sq;
        let cost = if e.blend == Blend::Alpha {
            alpha_cost
        } else {
            1.0
        };
        per.push(EmitterEstimate {
            name: e.name.clone(),
            steady,
            peak,
            mean_area_px: area,
            overdraw: peak * area / screen * cost,
        });
        match &e.texture {
            Some(t) => {
                let slot = textures.entry(t.clone()).or_insert(0);
                *slot = (*slot).max(e.texture_kb);
            }
            None => anon_tex += e.texture_kb,
        }
    }
    Ok(Estimate {
        effect: def.name.clone(),
        emitters: def.emitters.len() as u32,
        steady_particles: per.iter().map(|p| p.steady).sum(),
        peak_particles: per.iter().map(|p| p.peak).sum(),
        texture_kb: textures.values().sum::<u32>() + anon_tex,
        overdraw: per.iter().map(|p| p.overdraw).sum(),
        per_emitter: per,
    })
}

/// Compare against a platform. `measured` optionally overrides peak
/// particles / overdraw with simulated values `(peak, overdraw)`.
pub fn check(
    def: &EffectDef,
    est: &Estimate,
    p: &Platform,
    measured: Option<(f32, f32)>,
) -> Vec<Violation> {
    let mut v = Vec::new();
    let mut push = |metric: String, value: f64, limit: f64| {
        if value > limit {
            v.push(Violation {
                metric,
                value,
                limit,
            });
        }
    };
    let (peak, od) = measured.unwrap_or((est.peak_particles, est.overdraw));
    push("particles".into(), peak as f64, p.max_particles as f64);
    push(
        "emitters".into(),
        est.emitters as f64,
        p.max_emitters as f64,
    );
    push(
        "texture_kb".into(),
        est.texture_kb as f64,
        p.max_texture_kb as f64,
    );
    push("overdraw".into(), od as f64, p.max_overdraw as f64);
    if let Some(lim) = p.max_particles_per_emitter {
        for e in &def.emitters {
            push(
                format!("emitter[{}].max_particles", e.name),
                e.max_particles as f64,
                lim as f64,
            );
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burst_window() {
        let b = [(0.0, 10), (0.5, 20), (2.0, 5), (2.1, 5)];
        assert_eq!(burst_window_peak(&b, 1.0), 30);
        assert_eq!(burst_window_peak(&b, 0.4), 20);
        assert_eq!(burst_window_peak(&[], 1.0), 0);
    }

    #[test]
    fn estimate_and_check() {
        let src = r#"
name = "e"
view = { center = [0.0, 0.0], extent = 10.0, resolution = [100, 100] }
[[emitter]]
name = "a"
max_particles = 1000
rate = 100.0
lifetime = [1.0, 3.0]
speed = [0.0, 0.0]
size = [2.0, 2.0]
texture = "t.png"
texture_kb = 512
[[emitter]]
name = "b"
max_particles = 10
bursts = [{ time = 0.0, count = 50 }]
lifetime = [1.0, 1.0]
speed = [0.0, 0.0]
size = [1.0, 1.0]
texture = "t.png"
texture_kb = 512
"#;
        let d: EffectDef = toml::from_str(src).unwrap();
        let e = estimate(&d, 1.0).unwrap();
        assert!((e.per_emitter[0].steady - 200.0).abs() < 1e-3);
        assert!((e.per_emitter[0].peak - 300.0).abs() < 1e-3);
        assert!((e.per_emitter[1].peak - 10.0).abs() < 1e-3);
        assert_eq!(e.texture_kb, 512, "shared texture counted once");
        // 300 * pi * 10^2 / 10^4 = 9.42
        assert!((e.per_emitter[0].overdraw - 9.4248).abs() < 1e-2);
        let p = Platform {
            max_particles: 200,
            max_emitters: 4,
            max_texture_kb: 1024,
            max_overdraw: 4.0,
            max_particles_per_emitter: Some(500),
            alpha_cost: 1.0,
        };
        let v = check(&d, &e, &p, None);
        let names: Vec<&str> = v.iter().map(|x| x.metric.as_str()).collect();
        assert_eq!(names, ["particles", "overdraw", "emitter[a].max_particles"]);
    }
}

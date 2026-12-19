//! Recoil-pattern analyzer and seeded generator.
//!
//! A pattern is a list of per-shot kick deltas `(dx, dy)` in degrees (dy > 0
//! is upward). The analyzer accumulates the pattern, fits the straight line a
//! player would naturally pull against, and measures how much of the pattern
//! cannot be compensated by that pull (residual), how jerky it is, how often
//! the horizontal direction flips and the spread of the residual cloud. These
//! feed a 0-100 controllability score.

use crate::common::{mean, GaError, Result, Rng, Vec2};
use serde::{Deserialize, Serialize};

pub fn parse_csv(text: &str) -> Result<Vec<Vec2>> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("shot") {
            continue;
        }
        let cols: Vec<&str> = line.split(',').map(str::trim).collect();
        if cols.len() != 3 {
            return Err(GaError::Invalid(format!(
                "line {}: expected shot,dx,dy",
                i + 1
            )));
        }
        let p = |s: &str| {
            s.parse::<f64>()
                .map_err(|e| GaError::Invalid(format!("line {}: {e}", i + 1)))
        };
        out.push(Vec2::new(p(cols[1])?, p(cols[2])?));
    }
    if out.len() < 3 {
        return Err(GaError::Invalid("pattern needs at least 3 shots".into()));
    }
    Ok(out)
}

pub fn to_csv(pattern: &[Vec2]) -> String {
    let mut s = String::from("shot,dx,dy\n");
    for (i, p) in pattern.iter().enumerate() {
        s.push_str(&format!("{},{:.4},{:.4}\n", i + 1, p.x, p.y));
    }
    s
}

#[derive(Debug, Clone, Serialize)]
pub struct RecoilMetrics {
    pub shots: usize,
    pub total_climb: f64,
    pub net_drift: f64,
    pub max_abs_x: f64,
    pub residual_rms: f64,
    pub jerk: f64,
    pub reversals: usize,
    pub spread_radius: f64,
    pub controllability: f64,
}

/// Cumulative positions (first shot lands at the first delta).
pub fn cumulative(pattern: &[Vec2]) -> Vec<Vec2> {
    let mut acc = Vec2::default();
    pattern
        .iter()
        .map(|d| {
            acc = acc + *d;
            acc
        })
        .collect()
}

/// Least-squares line through the origin per axis: pos(i) ~ k * i.
fn fit_slope(vals: &[f64]) -> f64 {
    let (mut num, mut den) = (0.0, 0.0);
    for (i, v) in vals.iter().enumerate() {
        let t = (i + 1) as f64;
        num += t * v;
        den += t * t;
    }
    if den == 0.0 {
        0.0
    } else {
        num / den
    }
}

pub fn analyze(pattern: &[Vec2], compensation: f64) -> RecoilMetrics {
    let cum = cumulative(pattern);
    let xs: Vec<f64> = cum.iter().map(|p| p.x).collect();
    let ys: Vec<f64> = cum.iter().map(|p| p.y).collect();
    let (kx, ky) = (fit_slope(&xs), fit_slope(&ys));
    let c = compensation.clamp(0.0, 1.0);
    // Residual after the player compensates `c` of the linear trend.
    let resid: Vec<Vec2> = cum
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let t = (i + 1) as f64;
            Vec2::new(p.x - c * kx * t, p.y - c * ky * t)
        })
        .collect();
    let lin_resid: Vec<f64> = cum
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let t = (i + 1) as f64;
            Vec2::new(p.x - kx * t, p.y - ky * t).len()
        })
        .collect();
    let residual_rms =
        (lin_resid.iter().map(|r| r * r).sum::<f64>() / lin_resid.len() as f64).sqrt();
    let jerk = mean(
        &pattern
            .windows(2)
            .map(|w| (w[1] - w[0]).len())
            .collect::<Vec<_>>(),
    );
    let reversals = pattern
        .windows(2)
        .filter(|w| w[0].x * w[1].x < 0.0 && w[0].x.abs() > 1e-6 && w[1].x.abs() > 1e-6)
        .count();
    let cx = mean(&resid.iter().map(|p| p.x).collect::<Vec<_>>());
    let cy = mean(&resid.iter().map(|p| p.y).collect::<Vec<_>>());
    let centre = Vec2::new(cx, cy);
    let spread_radius = resid.iter().map(|p| p.dist(centre)).fold(0.0, f64::max);
    let per_shot = mean(&pattern.iter().map(|p| p.len()).collect::<Vec<_>>()).max(1e-9);
    // Normalise unpredictability by average kick so scale does not matter.
    let unpredict = (residual_rms / (per_shot * (pattern.len() as f64).sqrt()))
        + jerk / per_shot * 0.5
        + reversals as f64 / pattern.len() as f64;
    let controllability = 100.0 * (-1.5 * unpredict).exp();
    RecoilMetrics {
        shots: pattern.len(),
        total_climb: ys.last().copied().unwrap_or(0.0),
        net_drift: xs.last().copied().unwrap_or(0.0),
        max_abs_x: xs.iter().fold(0.0f64, |m, x| m.max(x.abs())),
        residual_rms,
        jerk,
        reversals,
        spread_radius,
        controllability,
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GenConfig {
    pub shots: usize,
    /// Mean upward kick per shot.
    pub vertical: f64,
    /// Random variation of the vertical kick (std dev).
    #[serde(default)]
    pub vertical_jitter: f64,
    /// Shots at the start that only climb.
    #[serde(default)]
    pub straight_shots: usize,
    /// Standard deviation of the horizontal random walk step.
    pub horizontal_jitter: f64,
    /// Autocorrelation of horizontal kicks (0 = noise, 0.95 = smooth sway).
    #[serde(default = "smooth")]
    pub smoothness: f64,
    /// Hard limit on cumulative horizontal offset.
    pub max_drift: f64,
    /// Generated pattern must reach at least this controllability.
    #[serde(default)]
    pub min_score: f64,
}

fn smooth() -> f64 {
    0.8
}

/// AR(1) horizontal sway with a drift clamp. Retries up to 64 sub-seeds until
/// the controllability constraint is met.
pub fn generate(cfg: &GenConfig, seed: u64) -> Result<(Vec<Vec2>, u64)> {
    if cfg.shots < 3
        || cfg.vertical <= 0.0
        || cfg.max_drift < 0.0
        || !(0.0..1.0).contains(&cfg.smoothness)
    {
        return Err(GaError::Invalid(
            "need shots >= 3, vertical > 0, max_drift >= 0, smoothness in [0,1)".into(),
        ));
    }
    for attempt in 0..64u64 {
        let mut rng = Rng::new(seed.wrapping_add(attempt.wrapping_mul(0x9E37)));
        let mut out = Vec::with_capacity(cfg.shots);
        let (mut hx, mut cx) = (0.0f64, 0.0f64);
        for i in 0..cfg.shots {
            let dy = (cfg.vertical + cfg.vertical_jitter * rng.normal()).max(0.0);
            let mut dx = 0.0;
            if i >= cfg.straight_shots {
                hx = cfg.smoothness * hx
                    + (1.0 - cfg.smoothness) * cfg.horizontal_jitter * rng.normal() * 3.0;
                dx = hx;
                if (cx + dx).abs() > cfg.max_drift {
                    dx = (cfg.max_drift * (cx + dx).signum()) - cx;
                    hx = -hx * 0.5;
                }
            }
            cx += dx;
            out.push(Vec2::new(dx, dy));
        }
        if analyze(&out, 1.0).controllability >= cfg.min_score {
            return Ok((out, attempt));
        }
    }
    Err(GaError::Invalid(format!(
        "no pattern reached min_score {} in 64 attempts",
        cfg.min_score
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn straight_line_is_perfectly_controllable() {
        let p: Vec<Vec2> = (0..20).map(|_| Vec2::new(0.0, 1.0)).collect();
        let m = analyze(&p, 1.0);
        assert!(m.residual_rms < 1e-9);
        assert!(m.controllability > 99.0);
        assert!((m.total_climb - 20.0).abs() < 1e-9);
    }

    #[test]
    fn zigzag_scores_lower() {
        let p: Vec<Vec2> = (0..20)
            .map(|i| Vec2::new(if i % 2 == 0 { 1.0 } else { -1.0 }, 1.0))
            .collect();
        let m = analyze(&p, 1.0);
        assert_eq!(m.reversals, 19);
        assert!(m.controllability < 50.0);
    }

    #[test]
    fn generator_is_deterministic_and_respects_drift() {
        let cfg = GenConfig {
            shots: 30,
            vertical: 1.0,
            vertical_jitter: 0.1,
            straight_shots: 4,
            horizontal_jitter: 0.5,
            smoothness: 0.8,
            max_drift: 2.0,
            min_score: 0.0,
        };
        let (a, _) = generate(&cfg, 9).unwrap();
        let (b, _) = generate(&cfg, 9).unwrap();
        assert_eq!(a, b);
        assert!(cumulative(&a).iter().all(|p| p.x.abs() <= 2.0 + 1e-9));
        assert!(a[..4].iter().all(|p| p.x == 0.0));
    }

    #[test]
    fn csv_roundtrip() {
        let p = vec![
            Vec2::new(0.0, 1.0),
            Vec2::new(0.5, 1.0),
            Vec2::new(-0.25, 0.5),
        ];
        assert_eq!(parse_csv(&to_csv(&p)).unwrap(), p);
    }
}

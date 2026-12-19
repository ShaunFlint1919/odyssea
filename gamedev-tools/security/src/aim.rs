//! Aim-assist / aimbot heuristics over server-recorded view-angle telemetry.
//!
//! Each engagement starts when a target becomes visible. Per engagement we
//! measure reaction time, time-to-target (compared with a Fitts'-law model),
//! peak angular velocity, the regularity of the approach (constant-ratio
//! exponential smoothing is a classic "smooth aim" signature) and the
//! micro-jitter of the residual while tracking (human hands tremble, bots
//! lock perfectly). Features are combined into an explained suspicion score.

use crate::common::{mean, median_of, percentile, round_to, std_dev, Rng};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AimTrace {
    /// Server tick length in milliseconds.
    pub tick_ms: f64,
    pub players: Vec<PlayerAim>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerAim {
    pub id: String,
    /// Ground-truth label from the generator (ignored by the analyzer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub engagements: Vec<Engagement>,
}

/// View and target angles (yaw, pitch in degrees), one sample per tick.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Engagement {
    pub view: Vec<[f64; 2]>,
    pub target: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AimParams {
    /// Angular error (deg) that counts as "on target".
    pub acquire_deg: f64,
    /// View speed (deg/s) that counts as the start of a reaction.
    pub react_speed: f64,
    /// Human reaction floor (ms); faster reactions are suspicious.
    pub reaction_floor_ms: f64,
    /// Peak speed (deg/s) above which a flick is considered superhuman.
    pub snap_limit: f64,
    /// Fitts' law model: expected_ms = a + b * log2(1 + dist / acquire_deg).
    pub fitts_a: f64,
    pub fitts_b: f64,
    /// Minimum engagements before a verdict is issued.
    pub min_engagements: usize,
    /// Suspicion score at or above which a player is flagged.
    pub threshold: f64,
}

impl Default for AimParams {
    fn default() -> Self {
        AimParams {
            acquire_deg: 1.5,
            react_speed: 30.0,
            reaction_floor_ms: 100.0,
            snap_limit: 2500.0,
            fitts_a: 200.0,
            fitts_b: 90.0,
            min_engagements: 5,
            threshold: 0.5,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct EngagementStats {
    pub start_error_deg: f64,
    pub reaction_ms: Option<f64>,
    pub time_to_target_ms: Option<f64>,
    pub fitts_ratio: Option<f64>,
    pub peak_speed: f64,
    pub approach_ratio_cv: Option<f64>,
    pub tracking_jitter: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Component {
    pub name: &'static str,
    pub value: f64,
    pub evidence: f64,
    pub weight: f64,
    pub explanation: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlayerReport {
    pub id: String,
    pub engagements: usize,
    pub score: f64,
    pub flagged: bool,
    pub components: Vec<Component>,
}

fn wrap(d: f64) -> f64 {
    (d + 540.0).rem_euclid(360.0) - 180.0
}

fn ang_dist(a: [f64; 2], b: [f64; 2]) -> f64 {
    let dy = wrap(a[0] - b[0]);
    let dp = a[1] - b[1];
    (dy * dy + dp * dp).sqrt()
}

pub fn engagement_stats(e: &Engagement, tick_ms: f64, p: &AimParams) -> EngagementStats {
    let n = e.view.len().min(e.target.len());
    let err: Vec<f64> = (0..n).map(|i| ang_dist(e.view[i], e.target[i])).collect();
    let speed: Vec<f64> = (1..n)
        .map(|i| ang_dist(e.view[i], e.view[i - 1]) * 1000.0 / tick_ms)
        .collect();
    let start = err.first().copied().unwrap_or(0.0);
    let react_idx = (1..n).find(|&i| speed[i - 1] >= p.react_speed && err[i] < err[i - 1]);
    let acq_idx = (0..n).find(|&i| err[i] <= p.acquire_deg);
    let reaction_ms = react_idx.map(|i| i as f64 * tick_ms);
    let time_to_target_ms = acq_idx.map(|i| i as f64 * tick_ms);
    let expected = p.fitts_a + p.fitts_b * (1.0 + start / p.acquire_deg).log2();
    let fitts_ratio = time_to_target_ms.map(|t| t / expected);
    let peak_speed = speed.iter().copied().fold(0.0, f64::max);
    let approach_ratio_cv = match (react_idx, acq_idx) {
        (Some(r), Some(a)) if a > r + 3 => {
            let ratios: Vec<f64> = (r..a)
                .filter(|&i| err[i - 1] > 1e-9)
                .map(|i| err[i] / err[i - 1])
                .collect();
            let m = mean(&ratios);
            (ratios.len() >= 3 && m > 1e-9).then(|| std_dev(&ratios) / m)
        }
        _ => None,
    };
    let tracking_jitter = acq_idx.and_then(|a| {
        let from = a + 10;
        if from + 5 >= n {
            return None;
        }
        let res: Vec<[f64; 2]> = (from..n)
            .map(|i| {
                [
                    wrap(e.view[i][0] - e.target[i][0]),
                    e.view[i][1] - e.target[i][1],
                ]
            })
            .collect();
        let d: Vec<f64> = res
            .windows(2)
            .map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt())
            .collect();
        Some((d.iter().map(|x| x * x).sum::<f64>() / d.len() as f64).sqrt())
    });
    EngagementStats {
        start_error_deg: start,
        reaction_ms,
        time_to_target_ms,
        fitts_ratio,
        peak_speed,
        approach_ratio_cv,
        tracking_jitter,
    }
}

fn ramp(x: f64, zero_at: f64, one_at: f64) -> f64 {
    ((x - zero_at) / (one_at - zero_at)).clamp(0.0, 1.0)
}

pub fn analyze_player(pl: &PlayerAim, tick_ms: f64, p: &AimParams) -> PlayerReport {
    let stats: Vec<EngagementStats> = pl
        .engagements
        .iter()
        .map(|e| engagement_stats(e, tick_ms, p))
        .collect();
    let n = stats.len().max(1) as f64;
    let reactions: Vec<f64> = stats.iter().filter_map(|s| s.reaction_ms).collect();
    let fast = reactions
        .iter()
        .filter(|&&r| r < p.reaction_floor_ms)
        .count() as f64
        / reactions.len().max(1) as f64;
    let fitts: Vec<f64> = stats.iter().filter_map(|s| s.fitts_ratio).collect();
    let fitts_med = median_of(&fitts).unwrap_or(1.0);
    let jit: Vec<f64> = stats.iter().filter_map(|s| s.tracking_jitter).collect();
    let jit_med = median_of(&jit).unwrap_or(1.0);
    let cvs: Vec<f64> = stats.iter().filter_map(|s| s.approach_ratio_cv).collect();
    let cv_med = median_of(&cvs);
    let snaps = stats.iter().filter(|s| s.peak_speed > p.snap_limit).count() as f64 / n;
    let peak_p95 = percentile(
        &stats.iter().map(|s| s.peak_speed).collect::<Vec<_>>(),
        95.0,
    );

    let mut comps = vec![
        Component {
            name: "reaction_floor",
            value: round_to(fast, 3),
            evidence: ramp(fast, 0.05, 0.5),
            weight: 0.25,
            explanation: format!(
                "{:.0}% of reactions under the {:.0} ms human floor (median {:.0} ms)",
                fast * 100.0,
                p.reaction_floor_ms,
                median_of(&reactions).unwrap_or(f64::NAN)
            ),
        },
        Component {
            name: "fitts_ratio",
            value: round_to(fitts_med, 3),
            evidence: ramp(fitts_med, 0.6, 0.2),
            weight: 0.15,
            explanation: format!(
                "median time-to-target is {:.2}x the Fitts'-law expectation",
                fitts_med
            ),
        },
        Component {
            name: "tracking_jitter",
            value: round_to(jit_med, 4),
            evidence: ramp(jit_med, 0.03, 0.005),
            weight: 0.2,
            explanation: format!(
                "median tracking micro-jitter {:.4} deg/tick (human tremor is > 0.03)",
                jit_med
            ),
        },
        Component {
            name: "approach_regularity",
            value: round_to(cv_med.unwrap_or(f64::NAN), 4),
            evidence: cv_med.map_or(0.0, |cv| ramp(cv, 0.04, 0.01)),
            weight: 0.2,
            explanation: match cv_med {
                Some(cv) => format!(
                    "approach error-ratio CV {:.3} (constant-ratio smoothing < 0.02)",
                    cv
                ),
                None => "no multi-tick approaches to measure".to_string(),
            },
        },
        Component {
            name: "snap_velocity",
            value: round_to(snaps, 3),
            evidence: ramp(snaps, 0.05, 0.4),
            weight: 0.2,
            explanation: format!(
                "{:.0}% of flicks exceed {:.0} deg/s (p95 peak {:.0} deg/s)",
                snaps * 100.0,
                p.snap_limit,
                peak_p95
            ),
        },
    ];
    for c in &mut comps {
        c.evidence = round_to(c.evidence, 3);
    }
    let score = round_to(comps.iter().map(|c| c.evidence * c.weight).sum::<f64>(), 3);
    let flagged = stats.len() >= p.min_engagements && score >= p.threshold;
    comps.sort_by(|a, b| (b.evidence * b.weight).total_cmp(&(a.evidence * a.weight)));
    PlayerReport {
        id: pl.id.clone(),
        engagements: stats.len(),
        score,
        flagged,
        components: comps,
    }
}

// ---------------------------------------------------------------- generator

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AimKind {
    Human,
    SnapBot,
    SmoothBot,
}

impl AimKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "human" => Some(AimKind::Human),
            "snapbot" => Some(AimKind::SnapBot),
            "smoothbot" => Some(AimKind::SmoothBot),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            AimKind::Human => "human",
            AimKind::SnapBot => "snapbot",
            AimKind::SmoothBot => "smoothbot",
        }
    }
}

pub fn gen_engagement(rng: &mut Rng, kind: AimKind, tick_ms: f64, ticks: usize) -> Engagement {
    let dt = tick_ms / 1000.0;
    let dist = rng.range(15.0, 90.0);
    let dir = rng.range(0.0, std::f64::consts::TAU);
    let v0 = [rng.range(-180.0, 180.0), rng.range(-10.0, 10.0)];
    let t0 = [v0[0] + dist * dir.cos(), v0[1] + 0.35 * dist * dir.sin()];
    let tv = [rng.range(-25.0, 25.0), rng.range(-5.0, 5.0)];
    let target: Vec<[f64; 2]> = (0..ticks)
        .map(|i| [t0[0] + tv[0] * dt * i as f64, t0[1] + tv[1] * dt * i as f64])
        .collect();
    let mut view = vec![v0; ticks];
    match kind {
        AimKind::Human => {
            let react = (220.0 + 40.0 * rng.normal()).max(140.0);
            let r_tick = (react / tick_ms).round() as usize;
            let start_err = ang_dist(v0, t0);
            let dur = 100.0 + 70.0 * (1.0 + start_err / 1.5).log2() * rng.range(0.85, 1.2);
            let d_ticks = ((dur / tick_ms).round() as usize).max(4);
            let end_tick = (r_tick + d_ticks).min(ticks - 1);
            let aim = target[end_tick];
            let dy = wrap(aim[0] - v0[0]);
            let dp = aim[1] - v0[1];
            let gain = 1.0 + 0.06 * rng.normal();
            let perp = 0.03 * rng.normal();
            let goal = [v0[0] + dy * gain - dp * perp, v0[1] + dp * gain + dy * perp];
            let mut cur = v0;
            for i in 1..ticks {
                if i <= r_tick {
                    cur = [cur[0] + 0.02 * rng.normal(), cur[1] + 0.02 * rng.normal()];
                } else if i <= end_tick {
                    let tau = (i - r_tick) as f64 / d_ticks as f64;
                    let s = 10.0 * tau.powi(3) - 15.0 * tau.powi(4) + 6.0 * tau.powi(5);
                    cur = [
                        v0[0] + (goal[0] - v0[0]) * s + 0.03 * rng.normal(),
                        v0[1] + (goal[1] - v0[1]) * s + 0.03 * rng.normal(),
                    ];
                } else {
                    let k = 0.15;
                    cur = [
                        cur[0] + k * wrap(target[i][0] - cur[0]) + tv[0] * dt + 0.06 * rng.normal(),
                        cur[1] + k * (target[i][1] - cur[1]) + tv[1] * dt + 0.06 * rng.normal(),
                    ];
                }
                view[i] = cur;
            }
        }
        AimKind::SnapBot => {
            let r_tick = (rng.range(15.0, 45.0) / tick_ms).round().max(1.0) as usize;
            for i in 1..ticks {
                view[i] = if i < r_tick { v0 } else { target[i] };
            }
        }
        AimKind::SmoothBot => {
            let r_tick = (rng.range(30.0, 70.0) / tick_ms).round().max(1.0) as usize;
            let alpha = rng.range(0.2, 0.3);
            let mut cur = v0;
            for i in 1..ticks {
                if i >= r_tick {
                    cur = [
                        cur[0] + alpha * wrap(target[i][0] - cur[0]) + tv[0] * dt,
                        cur[1] + alpha * (target[i][1] - cur[1]) + tv[1] * dt,
                    ];
                }
                view[i] = cur;
            }
        }
    }
    Engagement {
        view: view
            .iter()
            .map(|v| [round_to(v[0], 4), round_to(v[1], 4)])
            .collect(),
        target: target
            .iter()
            .map(|v| [round_to(v[0], 4), round_to(v[1], 4)])
            .collect(),
    }
}

/// Generate a trace with `kinds.len()` players, `engagements` each.
pub fn generate(seed: u64, kinds: &[AimKind], engagements: usize) -> AimTrace {
    let mut rng = Rng::new(seed);
    let tick_ms = 1000.0 / 128.0;
    let players = kinds
        .iter()
        .enumerate()
        .map(|(i, &k)| PlayerAim {
            id: format!("p{:02}", i + 1),
            label: Some(k.name().to_string()),
            engagements: (0..engagements)
                .map(|_| gen_engagement(&mut rng, k, tick_ms, 128))
                .collect(),
        })
        .collect();
    AimTrace { tick_ms, players }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn humans_pass_bots_flagged() {
        let kinds = [
            AimKind::Human,
            AimKind::Human,
            AimKind::Human,
            AimKind::SnapBot,
            AimKind::SmoothBot,
        ];
        let t = generate(42, &kinds, 20);
        let p = AimParams::default();
        let r: Vec<PlayerReport> = t
            .players
            .iter()
            .map(|pl| analyze_player(pl, t.tick_ms, &p))
            .collect();
        for (rep, k) in r.iter().zip(kinds) {
            assert_eq!(
                rep.flagged,
                k != AimKind::Human,
                "{} {:?} score {}",
                rep.id,
                k,
                rep.score
            );
        }
    }

    #[test]
    fn snap_engagement_metrics() {
        let mut rng = Rng::new(3);
        let tick = 1000.0 / 128.0;
        let e = gen_engagement(&mut rng, AimKind::SnapBot, tick, 128);
        let s = engagement_stats(&e, tick, &AimParams::default());
        assert!(s.reaction_ms.unwrap() < 60.0);
        assert!(s.peak_speed > 2500.0);
        assert!(s.tracking_jitter.unwrap() < 1e-3);
    }

    #[test]
    fn yaw_wraps() {
        assert!((ang_dist([179.0, 0.0], [-179.0, 0.0]) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn generator_deterministic() {
        let a = serde_json::to_string(&generate(9, &[AimKind::Human], 3)).unwrap();
        let b = serde_json::to_string(&generate(9, &[AimKind::Human], 3)).unwrap();
        assert_eq!(a, b);
    }
}

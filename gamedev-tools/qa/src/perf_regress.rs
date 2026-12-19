//! Statistical performance-regression detection between two runs.
//!
//! For each metric: Mann–Whitney U test (normal approximation with tie
//! correction, one-sided "candidate is worse"), seeded bootstrap confidence
//! interval of the median delta, and Cliff's delta effect size.

use crate::common::{median, normal_cdf, percentile, percentile_in_place, QaError, Result, Rng};
use serde::Serialize;
use std::collections::BTreeMap;

pub type Run = BTreeMap<String, Vec<f64>>;

pub fn parse_run(text: &str) -> Result<Run> {
    let run: Run = serde_json::from_str(text)
        .map_err(|e| QaError::Parse(format!("expected {{\"metric\": [samples...]}}: {e}")))?;
    for (k, v) in &run {
        if v.len() < 3 {
            return Err(QaError::Invalid(format!(
                "metric '{k}' needs at least 3 samples"
            )));
        }
        if v.iter().any(|x| !x.is_finite()) {
            return Err(QaError::Invalid(format!(
                "metric '{k}' has non-finite samples"
            )));
        }
    }
    Ok(run)
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct MannWhitney {
    pub u: f64,
    pub z: f64,
    /// One-sided p-value for "b tends to be larger than a".
    pub p_greater: f64,
}

/// Mann–Whitney U of `b` vs `a` (U counts pairs where b > a).
pub fn mann_whitney(a: &[f64], b: &[f64]) -> MannWhitney {
    let (n1, n2) = (a.len() as f64, b.len() as f64);
    let mut all: Vec<(f64, usize)> = a
        .iter()
        .map(|&x| (x, 0))
        .chain(b.iter().map(|&x| (x, 1)))
        .collect();
    all.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut ranks = vec![0.0; all.len()];
    let mut tie_term = 0.0;
    let mut i = 0;
    while i < all.len() {
        let mut j = i;
        while j + 1 < all.len() && all[j + 1].0 == all[i].0 {
            j += 1;
        }
        let r = (i + j) as f64 / 2.0 + 1.0;
        for rk in ranks.iter_mut().take(j + 1).skip(i) {
            *rk = r;
        }
        let t = (j - i + 1) as f64;
        tie_term += t * t * t - t;
        i = j + 1;
    }
    let r2: f64 = all
        .iter()
        .zip(&ranks)
        .filter(|((_, g), _)| *g == 1)
        .map(|(_, r)| r)
        .sum();
    let u = r2 - n2 * (n2 + 1.0) / 2.0;
    let mu = n1 * n2 / 2.0;
    let n = n1 + n2;
    let sigma = (n1 * n2 / 12.0 * ((n + 1.0) - tie_term / (n * (n - 1.0)))).sqrt();
    let z = if sigma > 0.0 {
        // continuity correction toward the mean
        let d = u - mu;
        (d - 0.5 * d.signum()) / sigma
    } else {
        0.0
    };
    MannWhitney {
        u,
        z,
        p_greater: 1.0 - normal_cdf(z),
    }
}

/// Cliff's delta: P(b > a) - P(b < a), in [-1, 1].
pub fn cliffs_delta(a: &[f64], b: &[f64]) -> f64 {
    // Count pairs with binary searches over sorted `a` instead of comparing
    // every pair; the integer counts are identical.
    let mut sa = a.to_vec();
    sa.sort_unstable_by(|x, y| x.total_cmp(y));
    let mut gt = 0i64;
    let mut lt = 0i64;
    for &y in b {
        let below = sa.partition_point(|&x| x < y);
        let above = sa.len() - sa.partition_point(|&x| x <= y);
        gt += below as i64;
        lt += above as i64;
    }
    (gt - lt) as f64 / (a.len() * b.len()) as f64
}

pub fn effect_label(d: f64) -> &'static str {
    match d.abs() {
        x if x < 0.147 => "negligible",
        x if x < 0.33 => "small",
        x if x < 0.474 => "medium",
        _ => "large",
    }
}

/// Percentile bootstrap CI of median(b) - median(a).
pub fn bootstrap_median_delta(
    a: &[f64],
    b: &[f64],
    iters: usize,
    conf: f64,
    seed: u64,
) -> (f64, f64) {
    let mut rng = Rng::new(seed);
    let mut deltas = Vec::with_capacity(iters);
    let mut ra = vec![0.0; a.len()];
    let mut rb = vec![0.0; b.len()];
    for _ in 0..iters {
        for v in ra.iter_mut() {
            *v = a[rng.range(0, a.len())];
        }
        for v in rb.iter_mut() {
            *v = b[rng.range(0, b.len())];
        }
        deltas.push(percentile_in_place(&mut rb, 50.0) - percentile_in_place(&mut ra, 50.0));
    }
    let alpha = (1.0 - conf) / 2.0 * 100.0;
    (
        percentile(&deltas, alpha),
        percentile(&deltas, 100.0 - alpha),
    )
}

#[derive(Debug, Clone)]
pub struct RegressConfig {
    pub alpha: f64,
    /// Minimum relative median change (%) to count as a regression.
    pub min_change_pct: f64,
    pub bootstrap_iters: usize,
    pub confidence: f64,
    pub seed: u64,
    /// Metrics where larger values are better (e.g. fps).
    pub higher_is_better: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MetricResult {
    pub metric: String,
    pub n_base: usize,
    pub n_cand: usize,
    pub median_base: f64,
    pub median_cand: f64,
    pub change_pct: f64,
    pub ci_low: f64,
    pub ci_high: f64,
    pub p_value: f64,
    pub cliffs_delta: f64,
    pub effect: &'static str,
    pub verdict: &'static str,
}

/// Compare every metric present in both runs.
pub fn compare(base: &Run, cand: &Run, cfg: &RegressConfig) -> Vec<MetricResult> {
    let mut out = Vec::new();
    for (name, a) in base {
        let Some(b) = cand.get(name) else { continue };
        let hib = cfg.higher_is_better.iter().any(|m| m == name);
        // Orient so that "larger = worse".
        let (oa, ob): (Vec<f64>, Vec<f64>) = if hib {
            (
                a.iter().map(|x| -x).collect(),
                b.iter().map(|x| -x).collect(),
            )
        } else {
            (a.clone(), b.clone())
        };
        let mw = mann_whitney(&oa, &ob);
        let mw_better = mann_whitney(&ob, &oa);
        let cd = cliffs_delta(&oa, &ob);
        let (lo, hi) =
            bootstrap_median_delta(&oa, &ob, cfg.bootstrap_iters, cfg.confidence, cfg.seed);
        let (ma, mb) = (median(a), median(b));
        let worse_pct = if median(&oa) != 0.0 {
            (median(&ob) - median(&oa)) / median(&oa).abs() * 100.0
        } else {
            0.0
        };
        let verdict = if mw.p_greater < cfg.alpha && lo > 0.0 && worse_pct >= cfg.min_change_pct {
            "REGRESSION"
        } else if mw_better.p_greater < cfg.alpha && hi < 0.0 && -worse_pct >= cfg.min_change_pct {
            "improvement"
        } else {
            "no change"
        };
        let (ci_low, ci_high) = if hib { (-hi, -lo) } else { (lo, hi) };
        out.push(MetricResult {
            metric: name.clone(),
            n_base: a.len(),
            n_cand: b.len(),
            median_base: ma,
            median_cand: mb,
            change_pct: if ma != 0.0 {
                (mb - ma) / ma.abs() * 100.0
            } else {
                0.0
            },
            ci_low,
            ci_high,
            p_value: mw.p_greater,
            cliffs_delta: if hib { -cd } else { cd },
            effect: effect_label(cd),
            verdict,
        });
    }
    out
}

/// Generate a synthetic run JSON: frame_ms (lognormal-ish), load_ms, fps.
pub fn synth(seed: u64, n: usize, slowdown_pct: f64) -> String {
    let mut rng = Rng::new(seed);
    let k = 1.0 + slowdown_pct / 100.0;
    let frame: Vec<f64> = (0..n)
        .map(|_| (16.0 * k * (0.05 * rng.gauss()).exp() * 1000.0).round() / 1000.0)
        .collect();
    let load: Vec<f64> = (0..n)
        .map(|_| ((1200.0 + 60.0 * rng.gauss()) * 10.0).round() / 10.0)
        .collect();
    let fps: Vec<f64> = frame
        .iter()
        .map(|f| (1000.0 / f * 100.0).round() / 100.0)
        .collect();
    let mut m = Run::new();
    m.insert("frame_ms".into(), frame);
    m.insert("load_ms".into(), load);
    m.insert("fps".into(), fps);
    serde_json::to_string_pretty(&m).expect("serializable")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> RegressConfig {
        RegressConfig {
            alpha: 0.01,
            min_change_pct: 2.0,
            bootstrap_iters: 500,
            confidence: 0.95,
            seed: 1,
            higher_is_better: vec!["fps".into()],
        }
    }

    #[test]
    fn mann_whitney_known_value() {
        // b entirely above a: U = n1*n2
        let a = [1.0, 2.0, 3.0, 4.0, 5.0];
        let b = [6.0, 7.0, 8.0, 9.0, 10.0];
        let r = mann_whitney(&a, &b);
        assert_eq!(r.u, 25.0);
        assert!(r.p_greater < 0.01);
        assert_eq!(cliffs_delta(&a, &b), 1.0);
    }

    #[test]
    fn detects_slowdown_not_noise() {
        let base = parse_run(&synth(1, 60, 0.0)).unwrap();
        let same = parse_run(&synth(2, 60, 0.0)).unwrap();
        let slow = parse_run(&synth(3, 60, 8.0)).unwrap();
        let r = compare(&base, &same, &cfg());
        assert!(r.iter().all(|m| m.verdict != "REGRESSION"), "{r:?}");
        let r = compare(&base, &slow, &cfg());
        let get = |n: &str| r.iter().find(|m| m.metric == n).unwrap().verdict;
        assert_eq!(get("frame_ms"), "REGRESSION");
        assert_eq!(get("fps"), "REGRESSION");
        assert_eq!(get("load_ms"), "no change");
    }

    #[test]
    fn rejects_tiny_metric() {
        assert!(parse_run(r#"{"x":[1,2]}"#).is_err());
    }
}

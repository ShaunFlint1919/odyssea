//! A/B test statistics: two-proportion z-test, Welch's t-test with bootstrap CI,
//! sample size / power, sample-ratio-mismatch (chi-square) and a peeking check
//! that calibrates a Pocock-style per-look threshold by seeded simulation.

use crate::common::{
    bootstrap_ci, chi2_gof, mean, normal_cdf, normal_quantile, percentile, t_cdf, variance, Error,
    Result, Rng,
};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct PropResult {
    pub rate_a: f64,
    pub rate_b: f64,
    pub diff: f64,
    pub relative_lift: f64,
    pub z: f64,
    pub p_value: f64,
    pub ci: (f64, f64),
    pub significant: bool,
}

pub fn two_proportion(xa: u64, na: u64, xb: u64, nb: u64, alpha: f64) -> Result<PropResult> {
    if na == 0 || nb == 0 || xa > na || xb > nb {
        return Err(Error::Invalid(
            "need 0 <= conversions <= n and n > 0 for both arms".into(),
        ));
    }
    let (pa, pb) = (xa as f64 / na as f64, xb as f64 / nb as f64);
    let pooled = (xa + xb) as f64 / (na + nb) as f64;
    let se0 = (pooled * (1.0 - pooled) * (1.0 / na as f64 + 1.0 / nb as f64)).sqrt();
    let z = if se0 > 0.0 { (pb - pa) / se0 } else { 0.0 };
    let p_value = 2.0 * (1.0 - normal_cdf(z.abs()));
    let se = (pa * (1.0 - pa) / na as f64 + pb * (1.0 - pb) / nb as f64).sqrt();
    let zc = normal_quantile(1.0 - alpha / 2.0);
    Ok(PropResult {
        rate_a: pa,
        rate_b: pb,
        diff: pb - pa,
        relative_lift: if pa > 0.0 { (pb - pa) / pa } else { f64::NAN },
        z,
        p_value,
        ci: (pb - pa - zc * se, pb - pa + zc * se),
        significant: p_value < alpha,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct WelchResult {
    pub n_a: usize,
    pub n_b: usize,
    pub mean_a: f64,
    pub mean_b: f64,
    pub diff: f64,
    pub t: f64,
    pub df: f64,
    pub p_value: f64,
    pub ci: (f64, f64),
    pub bootstrap_ci: (f64, f64),
    pub significant: bool,
}

/// Inverse Student t CDF by bisection.
pub fn t_quantile(p: f64, df: f64) -> f64 {
    let (mut lo, mut hi) = (-1e3, 1e3);
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if t_cdf(mid, df) < p {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

pub fn welch(a: &[f64], b: &[f64], alpha: f64, seed: u64) -> Result<WelchResult> {
    if a.len() < 2 || b.len() < 2 {
        return Err(Error::Invalid(
            "each arm needs at least 2 observations".into(),
        ));
    }
    let (ma, mb) = (mean(a), mean(b));
    let (va, vb) = (variance(a) / a.len() as f64, variance(b) / b.len() as f64);
    let se = (va + vb).sqrt();
    let df = if va + vb > 0.0 {
        (va + vb).powi(2) / (va * va / (a.len() - 1) as f64 + vb * vb / (b.len() - 1) as f64)
    } else {
        (a.len() + b.len() - 2) as f64
    };
    let t = if se > 0.0 { (mb - ma) / se } else { 0.0 };
    let p_value = 2.0 * (1.0 - t_cdf(t.abs(), df));
    let tc = t_quantile(1.0 - alpha / 2.0, df);
    // bootstrap of the mean difference: resample both arms independently
    let mut rng = Rng::new(seed);
    let iters = 1000;
    let mut diffs = Vec::with_capacity(iters);
    for _ in 0..iters {
        let ra = (0..a.len())
            .map(|_| a[rng.below(a.len() as u64) as usize])
            .sum::<f64>()
            / a.len() as f64;
        let rb = (0..b.len())
            .map(|_| b[rng.below(b.len() as u64) as usize])
            .sum::<f64>()
            / b.len() as f64;
        diffs.push(rb - ra);
    }
    Ok(WelchResult {
        n_a: a.len(),
        n_b: b.len(),
        mean_a: ma,
        mean_b: mb,
        diff: mb - ma,
        t,
        df,
        p_value,
        ci: (mb - ma - tc * se, mb - ma + tc * se),
        bootstrap_ci: (
            percentile(&diffs, alpha / 2.0),
            percentile(&diffs, 1.0 - alpha / 2.0),
        ),
        significant: p_value < alpha,
    })
}

/// Per-arm sample size to detect an absolute lift `mde` over `baseline`.
pub fn sample_size(baseline: f64, mde: f64, alpha: f64, power: f64) -> Result<u64> {
    let p2 = baseline + mde;
    if !(0.0..1.0).contains(&baseline) || !(0.0..=1.0).contains(&p2) || mde == 0.0 {
        return Err(Error::Invalid(
            "baseline and baseline+mde must be rates in (0,1), mde != 0".into(),
        ));
    }
    let za = normal_quantile(1.0 - alpha / 2.0);
    let zb = normal_quantile(power);
    let pbar = (baseline + p2) / 2.0;
    let num = za * (2.0 * pbar * (1.0 - pbar)).sqrt()
        + zb * (baseline * (1.0 - baseline) + p2 * (1.0 - p2)).sqrt();
    Ok((num * num / (mde * mde)).ceil() as u64)
}

/// Power of the two-proportion test with `n` users per arm.
pub fn power(baseline: f64, mde: f64, alpha: f64, n: u64) -> f64 {
    let p2 = baseline + mde;
    let za = normal_quantile(1.0 - alpha / 2.0);
    let pbar = (baseline + p2) / 2.0;
    let se0 = (2.0 * pbar * (1.0 - pbar) / n as f64).sqrt();
    let se1 = ((baseline * (1.0 - baseline) + p2 * (1.0 - p2)) / n as f64).sqrt();
    normal_cdf((mde.abs() - za * se0) / se1)
}

#[derive(Debug, Clone, Serialize)]
pub struct SrmResult {
    pub observed: Vec<f64>,
    pub expected: Vec<f64>,
    pub chi2: f64,
    pub p_value: f64,
    pub mismatch: bool,
}

/// Sample-ratio-mismatch test. `ratios` are normalized internally.
pub fn srm(counts: &[u64], ratios: &[f64], threshold: f64) -> Result<SrmResult> {
    if counts.len() < 2 || counts.len() != ratios.len() || ratios.iter().any(|r| *r <= 0.0) {
        return Err(Error::Invalid(
            "need >= 2 arms and one positive ratio per arm".into(),
        ));
    }
    let total: f64 = counts.iter().sum::<u64>() as f64;
    let rsum: f64 = ratios.iter().sum();
    let observed: Vec<f64> = counts.iter().map(|c| *c as f64).collect();
    let expected: Vec<f64> = ratios.iter().map(|r| total * r / rsum).collect();
    let (chi2, p_value) = chi2_gof(&observed, &expected);
    Ok(SrmResult {
        observed,
        expected,
        chi2,
        p_value,
        mismatch: p_value < threshold,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct PeekResult {
    pub looks: usize,
    pub alpha: f64,
    /// Simulated false-positive rate when testing at nominal alpha at every look.
    pub naive_false_positive_rate: f64,
    /// Calibrated Pocock critical |z| and its per-look nominal p threshold.
    pub pocock_z: f64,
    pub per_look_alpha: f64,
    /// Looks (1-based) whose p-value was "significant" only under naive peeking.
    pub naive_only_hits: Vec<usize>,
    pub adjusted_hits: Vec<usize>,
}

pub fn peeking(
    looks: usize,
    alpha: f64,
    p_values: &[f64],
    sims: usize,
    seed: u64,
) -> Result<PeekResult> {
    if looks == 0 || sims < 100 {
        return Err(Error::Invalid("need looks >= 1 and sims >= 100".into()));
    }
    let mut rng = Rng::new(seed);
    let mut maxes = Vec::with_capacity(sims);
    for _ in 0..sims {
        let (mut s, mut m) = (0.0f64, 0.0f64);
        for j in 1..=looks {
            s += rng.normal();
            m = m.max((s / (j as f64).sqrt()).abs());
        }
        maxes.push(m);
    }
    let z_nom = normal_quantile(1.0 - alpha / 2.0);
    let naive = maxes.iter().filter(|m| **m > z_nom).count() as f64 / sims as f64;
    let pocock_z = percentile(&maxes, 1.0 - alpha).max(z_nom);
    let per_look_alpha = 2.0 * (1.0 - normal_cdf(pocock_z));
    let mut naive_only_hits = Vec::new();
    let mut adjusted_hits = Vec::new();
    for (i, p) in p_values.iter().enumerate() {
        if *p < per_look_alpha {
            adjusted_hits.push(i + 1);
        } else if *p < alpha {
            naive_only_hits.push(i + 1);
        }
    }
    Ok(PeekResult {
        looks,
        alpha,
        naive_false_positive_rate: naive,
        pocock_z,
        per_look_alpha,
        naive_only_hits,
        adjusted_hits,
    })
}

/// Parse `variant,value` CSV lines into two arms (first-seen variant is A).
pub fn parse_two_arms(text: &str) -> Result<(String, Vec<f64>, String, Vec<f64>)> {
    let mut names: Vec<String> = Vec::new();
    let mut arms: Vec<Vec<f64>> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty()
            || line.starts_with('#')
            || (i == 0 && line.to_ascii_lowercase().starts_with("variant"))
        {
            continue;
        }
        let (v, x) = line
            .split_once(',')
            .ok_or_else(|| Error::Parse(format!("line {}: expected 'variant,value'", i + 1)))?;
        let x: f64 = x
            .trim()
            .parse()
            .map_err(|_| Error::Parse(format!("line {}: bad number '{x}'", i + 1)))?;
        let idx = match names.iter().position(|n| n == v.trim()) {
            Some(k) => k,
            None => {
                names.push(v.trim().to_string());
                arms.push(Vec::new());
                names.len() - 1
            }
        };
        arms[idx].push(x);
    }
    if names.len() != 2 {
        return Err(Error::Invalid(format!(
            "expected exactly 2 variants, found {}",
            names.len()
        )));
    }
    let b = arms.pop().unwrap_or_default();
    let a = arms.pop().unwrap_or_default();
    Ok((names[0].clone(), a, names[1].clone(), b))
}

/// Simple bootstrap CI of a single arm's mean (exposed for reporting).
pub fn mean_ci(xs: &[f64], seed: u64) -> (f64, f64) {
    bootstrap_ci(xs, mean, 1000, 0.05, &mut Rng::new(seed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn z_test_known_value() {
        // 200/2000 vs 260/2000: z ≈ 2.97
        let r = two_proportion(200, 2000, 260, 2000, 0.05).unwrap();
        assert!((r.z - 2.966).abs() < 0.01, "{}", r.z);
        assert!(r.significant && r.ci.0 > 0.0);
    }

    #[test]
    fn sample_size_and_power_agree() {
        let n = sample_size(0.10, 0.02, 0.05, 0.8).unwrap();
        assert!((3800..4000).contains(&n), "{n}");
        assert!((power(0.10, 0.02, 0.05, n) - 0.8).abs() < 0.01);
    }

    #[test]
    fn welch_detects_shift_not_noise() {
        let mut rng = Rng::new(1);
        let a: Vec<f64> = (0..300).map(|_| 5.0 + rng.normal()).collect();
        let b: Vec<f64> = (0..300).map(|_| 5.5 + 2.0 * rng.normal()).collect();
        let r = welch(&a, &b, 0.05, 2).unwrap();
        assert!(r.significant && r.bootstrap_ci.0 > 0.0);
        let r2 = welch(&a[..150], &a[150..], 0.05, 2).unwrap();
        assert!(r2.p_value > 0.01);
    }

    #[test]
    fn srm_and_peeking() {
        assert!(!srm(&[5000, 5050], &[1.0, 1.0], 0.001).unwrap().mismatch);
        assert!(srm(&[5000, 5600], &[1.0, 1.0], 0.001).unwrap().mismatch);
        let p = peeking(5, 0.05, &[0.3, 0.04, 0.001], 20_000, 3).unwrap();
        assert!(
            p.naive_false_positive_rate > 0.1,
            "{}",
            p.naive_false_positive_rate
        );
        assert!((p.pocock_z - 2.41).abs() < 0.08, "{}", p.pocock_z);
        assert_eq!(p.naive_only_hits, vec![2]);
        assert_eq!(p.adjusted_hits, vec![3]);
    }
}

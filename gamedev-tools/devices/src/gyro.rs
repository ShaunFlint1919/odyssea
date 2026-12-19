//! Gyro aiming filter bench: tightening, low-pass / one-euro smoothing and
//! acceleration, with jitter and latency metrics and a grid-search tuner.

use crate::error::{invalid, Result};
use crate::rng::Rng;
use serde::Serialize;
use std::f64::consts::PI;

/// Smoothing filter choice.
#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Filter {
    None,
    LowPass {
        cutoff_hz: f64,
    },
    OneEuro {
        min_cutoff: f64,
        beta: f64,
        d_cutoff: f64,
    },
}

/// Full gyro processing chain.
#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
pub struct Config {
    pub filter: Filter,
    /// Tightening threshold in deg/s: slower motion is scaled down towards zero.
    pub tighten: f64,
    /// Acceleration: extra sensitivity gain reached at `accel_hi` deg/s.
    pub accel_gain: f64,
    pub accel_lo: f64,
    pub accel_hi: f64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            filter: Filter::None,
            tighten: 0.0,
            accel_gain: 0.0,
            accel_lo: 50.0,
            accel_hi: 300.0,
        }
    }
}

/// Recorded gyro trace: measured rates and (optionally) the intended rates.
#[derive(Clone, Debug, Default)]
pub struct Trace {
    pub t: Vec<f64>,
    pub gx: Vec<f64>,
    pub gy: Vec<f64>,
    pub ix: Vec<f64>,
    pub iy: Vec<f64>,
}

impl Trace {
    pub fn len(&self) -> usize {
        self.t.len()
    }
    pub fn is_empty(&self) -> bool {
        self.t.is_empty()
    }
    /// Mean sample interval in seconds.
    pub fn dt(&self) -> Result<f64> {
        if self.t.len() < 2 {
            return invalid("trace needs at least 2 samples");
        }
        let dt = (self.t[self.t.len() - 1] - self.t[0]) / (self.t.len() - 1) as f64;
        if dt <= 0.0 {
            return invalid("timestamps must increase");
        }
        Ok(dt)
    }
}

fn alpha(cutoff: f64, dt: f64) -> f64 {
    let tau = 1.0 / (2.0 * PI * cutoff.max(1e-6));
    1.0 / (1.0 + tau / dt)
}

#[derive(Clone, Copy, Default)]
struct AxisState {
    prev: f64,
    dprev: f64,
    init: bool,
}

/// The filter's constant smoothing factor for a given `dt`: `alpha(cutoff_hz)`
/// for low-pass, `alpha(d_cutoff)` for 1-euro (0 for none). Computing it
/// once per run gives the same value as computing it every sample.
fn const_alpha(f: &Filter, dt: f64) -> f64 {
    match *f {
        Filter::None => 0.0,
        Filter::LowPass { cutoff_hz } => alpha(cutoff_hz, dt),
        Filter::OneEuro { d_cutoff, .. } => alpha(d_cutoff, dt),
    }
}

impl AxisState {
    /// `ca` is [`const_alpha`] for this filter and `dt`.
    fn step(&mut self, f: &Filter, ca: f64, x: f64, dt: f64) -> f64 {
        if !self.init {
            self.init = true;
            self.prev = x;
            return x;
        }
        match *f {
            Filter::None => x,
            Filter::LowPass { .. } => {
                self.prev += ca * (x - self.prev);
                self.prev
            }
            Filter::OneEuro {
                min_cutoff, beta, ..
            } => {
                let dx = (x - self.prev) / dt;
                self.dprev += ca * (dx - self.dprev);
                let cutoff = min_cutoff + beta * self.dprev.abs();
                self.prev += alpha(cutoff, dt) * (x - self.prev);
                self.prev
            }
        }
    }
}

/// Run the chain over a trace into caller-provided buffers (no allocation).
pub fn run(cfg: &Config, tr: &Trace, dt: f64, out_x: &mut [f64], out_y: &mut [f64]) {
    run_with(cfg, tr, None, dt, out_x, out_y);
}

/// [`run`] with optional precomputed raw input speeds (`gx.hypot(gy)`).
fn run_with(
    cfg: &Config,
    tr: &Trace,
    speeds: Option<&[f64]>,
    dt: f64,
    out_x: &mut [f64],
    out_y: &mut [f64],
) {
    let (mut sx, mut sy) = (AxisState::default(), AxisState::default());
    let ca = const_alpha(&cfg.filter, dt);
    for i in 0..tr.len() {
        let (mut x, mut y) = (tr.gx[i], tr.gy[i]);
        let speed = match speeds {
            Some(s) => s[i],
            None => x.hypot(y),
        };
        if cfg.tighten > 0.0 && speed < cfg.tighten {
            let k = speed / cfg.tighten;
            x *= k;
            y *= k;
        }
        let fx = sx.step(&cfg.filter, ca, x, dt);
        let fy = sy.step(&cfg.filter, ca, y, dt);
        let mut gain = 1.0;
        if cfg.accel_gain != 0.0 {
            let s = fx.hypot(fy);
            let u = ((s - cfg.accel_lo) / (cfg.accel_hi - cfg.accel_lo).max(1e-9)).clamp(0.0, 1.0);
            gain += cfg.accel_gain * u;
        }
        out_x[i] = fx * gain;
        out_y[i] = fy * gain;
    }
}

/// [`run_with`] for several configurations in one pass over the trace. Each
/// configuration keeps its own filter state and does exactly the same
/// arithmetic as a separate run; interleaving the independent filter chains
/// just keeps the CPU busy while each one waits on its divisions.
fn run_many(
    cfgs: &[Config],
    tr: &Trace,
    speeds: &[f64],
    dt: f64,
    outs: &mut [(Vec<f64>, Vec<f64>)],
) {
    let mut st: Vec<(AxisState, AxisState, f64)> = cfgs
        .iter()
        .map(|c| {
            (
                AxisState::default(),
                AxisState::default(),
                const_alpha(&c.filter, dt),
            )
        })
        .collect();
    for i in 0..tr.len() {
        let speed = speeds[i];
        for ((cfg, (sx, sy, ca)), (ox, oy)) in cfgs.iter().zip(st.iter_mut()).zip(outs.iter_mut()) {
            let (mut x, mut y) = (tr.gx[i], tr.gy[i]);
            if cfg.tighten > 0.0 && speed < cfg.tighten {
                let k = speed / cfg.tighten;
                x *= k;
                y *= k;
            }
            let fx = sx.step(&cfg.filter, *ca, x, dt);
            let fy = sy.step(&cfg.filter, *ca, y, dt);
            let mut gain = 1.0;
            if cfg.accel_gain != 0.0 {
                let s = fx.hypot(fy);
                let u =
                    ((s - cfg.accel_lo) / (cfg.accel_hi - cfg.accel_lo).max(1e-9)).clamp(0.0, 1.0);
                gain += cfg.accel_gain * u;
            }
            ox[i] = fx * gain;
            oy[i] = fy * gain;
        }
    }
}

/// Seconds a hold must last before its samples count towards jitter.
pub const HOLD_SETTLE_S: f64 = 0.15;

/// Bench metrics.
#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
pub struct Metrics {
    /// RMS output speed while the player intends to hold still (deg/s).
    pub jitter_dps: f64,
    /// Lag of output behind intent from cross-correlation (ms).
    pub latency_ms: f64,
    /// RMS error between output and intent (deg/s).
    pub tracking_rmse_dps: f64,
    pub hold_samples: usize,
    /// Combined tuning score (lower is better).
    pub score: f64,
}

/// Per-trace values that do not depend on the configuration, computed once
/// per grid search instead of once per candidate.
struct Prepared {
    dt: f64,
    /// Raw input speed `gx.hypot(gy)` per sample.
    speeds: Vec<f64>,
    /// Sample counts towards jitter (hold lasting longer than the settle time).
    counted: Vec<bool>,
}

impl Prepared {
    fn new(tr: &Trace) -> Result<Prepared> {
        let dt = tr.dt()?;
        let n = tr.len();
        // Only count holds that have lasted HOLD_SETTLE_S, so filter lag tails
        // after flicks are scored as latency/tracking error, not jitter.
        let settle = (HOLD_SETTLE_S / dt).ceil() as usize;
        let mut run_len = 0usize;
        let mut counted = Vec::with_capacity(n);
        for i in 0..n {
            run_len = if tr.ix[i].hypot(tr.iy[i]) < 0.5 {
                run_len + 1
            } else {
                0
            };
            counted.push(run_len > settle);
        }
        let speeds = (0..n).map(|i| tr.gx[i].hypot(tr.gy[i])).collect();
        Ok(Prepared {
            dt,
            speeds,
            counted,
        })
    }
}

/// Evaluate a configuration. `bx`/`by` are scratch buffers of trace length.
pub fn evaluate(
    cfg: &Config,
    tr: &Trace,
    max_lag_ms: f64,
    bx: &mut [f64],
    by: &mut [f64],
) -> Result<Metrics> {
    let prep = Prepared::new(tr)?;
    let mut corr = Vec::new();
    Ok(evaluate_prepared(
        cfg, tr, &prep, max_lag_ms, bx, by, &mut corr,
    ))
}

fn evaluate_prepared(
    cfg: &Config,
    tr: &Trace,
    prep: &Prepared,
    max_lag_ms: f64,
    bx: &mut [f64],
    by: &mut [f64],
    corr: &mut Vec<f64>,
) -> Metrics {
    run_with(cfg, tr, Some(&prep.speeds), prep.dt, bx, by);
    metrics(tr, prep, max_lag_ms, bx, by, corr)
}

/// Metrics of an already filtered output (`bx`, `by`).
fn metrics(
    tr: &Trace,
    prep: &Prepared,
    max_lag_ms: f64,
    bx: &[f64],
    by: &[f64],
    corr: &mut Vec<f64>,
) -> Metrics {
    let dt = prep.dt;
    let n = tr.len();
    let (mut hold_sq, mut holds, mut err_sq) = (0.0, 0usize, 0.0);
    for i in 0..n {
        if prep.counted[i] {
            hold_sq += bx[i] * bx[i] + by[i] * by[i];
            holds += 1;
        }
        let (ex, ey) = (bx[i] - tr.ix[i], by[i] - tr.iy[i]);
        err_sq += ex * ex + ey * ey;
    }
    let max_lag = ((max_lag_ms / 1000.0) / dt).ceil() as usize;
    // Cross-correlation for every lag that can be read below, in one pass
    // over the trace. Each lag keeps its own accumulator summed in sample
    // order with the same expression, so every value is bit-identical to a
    // separate per-lag loop; the independent sums just pipeline better.
    let lags = max_lag.min(n.saturating_sub(1)) + 1;
    corr.clear();
    corr.resize(lags, 0.0);
    for i in 0..n {
        let (ix, iy) = (tr.ix[i], tr.iy[i]);
        let m = lags.min(n - i);
        let (wx, wy) = (&bx[i..i + m], &by[i..i + m]);
        for ((acc, &x), &y) in corr[..m].iter_mut().zip(wx).zip(wy) {
            *acc += x * ix + y * iy;
        }
    }
    for (k, c) in corr.iter_mut().enumerate() {
        *c /= (n - k).max(1) as f64;
    }
    let (mut best_k, mut best) = (0usize, f64::NEG_INFINITY);
    for (k, &c) in corr
        .iter()
        .enumerate()
        .take(max_lag.min(n.saturating_sub(2)) + 1)
    {
        if c > best {
            best = c;
            best_k = k;
        }
    }
    let mut lag = best_k as f64;
    if best_k > 0 && best_k < max_lag {
        let (a, b, c) = (corr[best_k - 1], best, corr[best_k + 1]);
        let den = a - 2.0 * b + c;
        if den.abs() > 1e-12 {
            lag += (0.5 * (a - c) / den).clamp(-0.5, 0.5);
        }
    }
    let jitter = if holds == 0 {
        0.0
    } else {
        (hold_sq / holds as f64).sqrt()
    };
    let rmse = (err_sq / n as f64).sqrt();
    let latency_ms = lag * dt * 1000.0;
    Metrics {
        jitter_dps: jitter,
        latency_ms,
        tracking_rmse_dps: rmse,
        hold_samples: holds,
        score: jitter + 0.02 * rmse + 0.05 * latency_ms,
    }
}

/// One evaluated candidate.
#[derive(Clone, Debug, Serialize)]
pub struct Candidate {
    pub config: Config,
    pub metrics: Metrics,
}

/// Which filter family to tune.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Family {
    OneEuro,
    LowPass,
}

/// Grid search; returns feasible candidates (latency <= max) sorted by score.
pub fn tune(
    tr: &Trace,
    family: Family,
    max_latency_ms: f64,
    base: &Config,
) -> Result<Vec<Candidate>> {
    let filters: Vec<Filter> = match family {
        Family::OneEuro => {
            let mut v = Vec::new();
            for mc in [0.25, 0.5, 1.0, 2.0, 4.0, 8.0] {
                for beta in [0.0, 0.002, 0.005, 0.01, 0.02, 0.05] {
                    v.push(Filter::OneEuro {
                        min_cutoff: mc,
                        beta,
                        d_cutoff: 1.0,
                    });
                }
            }
            v
        }
        Family::LowPass => [2.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 32.0]
            .iter()
            .map(|&c| Filter::LowPass { cutoff_hz: c })
            .collect(),
    };
    let prep = Prepared::new(tr)?;
    let mut corr = Vec::new();
    let mut out = Vec::new();
    let tightens = [0.0, 1.0, 2.0, 3.0, 5.0];
    let mut bufs: Vec<(Vec<f64>, Vec<f64>)> = tightens
        .iter()
        .map(|_| (vec![0.0; tr.len()], vec![0.0; tr.len()]))
        .collect();
    for f in filters {
        let cfgs: Vec<Config> = tightens
            .iter()
            .map(|&tighten| Config {
                filter: f,
                tighten,
                ..*base
            })
            .collect();
        run_many(&cfgs, tr, &prep.speeds, prep.dt, &mut bufs);
        for (cfg, (bx, by)) in cfgs.into_iter().zip(&bufs) {
            let m = metrics(tr, &prep, max_latency_ms * 2.0 + 20.0, bx, by, &mut corr);
            if m.latency_ms <= max_latency_ms {
                out.push(Candidate {
                    config: cfg,
                    metrics: m,
                });
            }
        }
    }
    out.sort_by(|a, b| a.metrics.score.total_cmp(&b.metrics.score));
    Ok(out)
}

/// Seeded synthetic trace: holds, flicks and slow tracking with sensor noise.
pub fn generate(seed: u64, seconds: f64, rate_hz: f64, noise: f64) -> Trace {
    let mut rng = Rng::new(seed);
    let n = (seconds * rate_hz) as usize;
    let mut tr = Trace::default();
    let (bias_x, bias_y) = (rng.gauss() * 0.15, rng.gauss() * 0.15);
    let mut i = 0;
    while i < n {
        let kind = rng.below(3);
        let len = match kind {
            0 => rng.range(0.3, 1.0),
            1 => rng.range(0.1, 0.25),
            _ => rng.range(0.5, 1.5),
        };
        let m = ((len * rate_hz) as usize).max(2);
        let dir = rng.range(0.0, 2.0 * PI);
        let peak = match kind {
            0 => 0.0,
            1 => rng.range(100.0, 600.0),
            _ => rng.range(5.0, 40.0),
        };
        for k in 0..m {
            if i >= n {
                break;
            }
            let u = k as f64 / m as f64;
            let v = match kind {
                1 => peak * (PI * u).sin().powi(2),
                2 => peak * (PI * u).sin().min(0.5) * 2.0,
                _ => 0.0,
            };
            let (ix, iy) = (v * dir.cos(), v * dir.sin());
            tr.t.push(i as f64 / rate_hz);
            tr.ix.push(ix);
            tr.iy.push(iy);
            tr.gx.push(ix + bias_x + rng.gauss() * noise);
            tr.gy.push(iy + bias_y + rng.gauss() * noise);
            i += 1;
        }
    }
    tr
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bench(cfg: &Config, tr: &Trace) -> Metrics {
        let mut bx = vec![0.0; tr.len()];
        let mut by = vec![0.0; tr.len()];
        evaluate(cfg, tr, 120.0, &mut bx, &mut by).unwrap()
    }

    /// The original per-sample / per-lag evaluation, kept as a reference.
    fn reference_metrics(cfg: &Config, tr: &Trace, max_lag_ms: f64) -> Metrics {
        let dt = tr.dt().unwrap();
        let (mut bx, mut by) = (vec![0.0; tr.len()], vec![0.0; tr.len()]);
        let (mut sx, mut sy) = (AxisState::default(), AxisState::default());
        for i in 0..tr.len() {
            let (mut x, mut y) = (tr.gx[i], tr.gy[i]);
            let speed = x.hypot(y);
            if cfg.tighten > 0.0 && speed < cfg.tighten {
                let k = speed / cfg.tighten;
                x *= k;
                y *= k;
            }
            let fx = sx.step(&cfg.filter, const_alpha(&cfg.filter, dt), x, dt);
            let fy = sy.step(&cfg.filter, const_alpha(&cfg.filter, dt), y, dt);
            let mut gain = 1.0;
            if cfg.accel_gain != 0.0 {
                let s = fx.hypot(fy);
                let u =
                    ((s - cfg.accel_lo) / (cfg.accel_hi - cfg.accel_lo).max(1e-9)).clamp(0.0, 1.0);
                gain += cfg.accel_gain * u;
            }
            bx[i] = fx * gain;
            by[i] = fy * gain;
        }
        let n = tr.len();
        let (mut hold_sq, mut holds, mut err_sq) = (0.0, 0usize, 0.0);
        let settle = (HOLD_SETTLE_S / dt).ceil() as usize;
        let mut run_len = 0usize;
        for i in 0..n {
            run_len = if tr.ix[i].hypot(tr.iy[i]) < 0.5 {
                run_len + 1
            } else {
                0
            };
            if run_len > settle {
                hold_sq += bx[i] * bx[i] + by[i] * by[i];
                holds += 1;
            }
            let (ex, ey) = (bx[i] - tr.ix[i], by[i] - tr.iy[i]);
            err_sq += ex * ex + ey * ey;
        }
        let max_lag = ((max_lag_ms / 1000.0) / dt).ceil() as usize;
        let corr = |k: usize| -> f64 {
            let mut acc = 0.0;
            for i in 0..n.saturating_sub(k) {
                acc += bx[i + k] * tr.ix[i] + by[i + k] * tr.iy[i];
            }
            acc / (n - k).max(1) as f64
        };
        let (mut best_k, mut best) = (0usize, f64::NEG_INFINITY);
        for k in 0..=max_lag.min(n.saturating_sub(2)) {
            let c = corr(k);
            if c > best {
                best = c;
                best_k = k;
            }
        }
        let mut lag = best_k as f64;
        if best_k > 0 && best_k < max_lag {
            let (a, b, c) = (corr(best_k - 1), best, corr(best_k + 1));
            let den = a - 2.0 * b + c;
            if den.abs() > 1e-12 {
                lag += (0.5 * (a - c) / den).clamp(-0.5, 0.5);
            }
        }
        let jitter = if holds == 0 {
            0.0
        } else {
            (hold_sq / holds as f64).sqrt()
        };
        let rmse = (err_sq / n as f64).sqrt();
        let latency_ms = lag * dt * 1000.0;
        Metrics {
            jitter_dps: jitter,
            latency_ms,
            tracking_rmse_dps: rmse,
            hold_samples: holds,
            score: jitter + 0.02 * rmse + 0.05 * latency_ms,
        }
    }

    #[test]
    fn fast_paths_match_reference_bit_for_bit() {
        for (seed, secs) in [(3, 4.0), (8, 0.01), (5, 2.0)] {
            let tr = generate(seed, secs, 500.0, 1.4);
            for family in [Family::OneEuro, Family::LowPass] {
                for c in tune(&tr, family, 1e9, &Config::default()).unwrap() {
                    assert_eq!(
                        c.metrics,
                        reference_metrics(&c.config, &tr, 1e9 * 2.0 + 20.0)
                    );
                    assert_eq!(c.metrics, {
                        let (mut bx, mut by) = (vec![0.0; tr.len()], vec![0.0; tr.len()]);
                        evaluate(&c.config, &tr, 1e9 * 2.0 + 20.0, &mut bx, &mut by).unwrap()
                    });
                }
            }
            let cfg = Config {
                accel_gain: 0.5,
                ..Config::default()
            };
            assert_eq!(bench(&cfg, &tr), reference_metrics(&cfg, &tr, 120.0));
        }
    }

    #[test]
    fn one_euro_reduces_jitter() {
        let tr = generate(9, 8.0, 500.0, 1.5);
        let raw = bench(&Config::default(), &tr);
        let f = Config {
            filter: Filter::OneEuro {
                min_cutoff: 1.0,
                beta: 0.01,
                d_cutoff: 1.0,
            },
            ..Config::default()
        };
        let filt = bench(&f, &tr);
        assert!(
            filt.jitter_dps < raw.jitter_dps * 0.6,
            "{filt:?} vs {raw:?}"
        );
        assert!(raw.latency_ms < 3.0);
    }

    #[test]
    fn strong_low_pass_adds_latency() {
        let tr = generate(4, 8.0, 500.0, 1.0);
        let lp = Config {
            filter: Filter::LowPass { cutoff_hz: 3.0 },
            ..Config::default()
        };
        assert!(bench(&lp, &tr).latency_ms > 20.0);
    }

    #[test]
    fn tightening_zeroes_small_noise() {
        let tr = generate(2, 4.0, 500.0, 0.5);
        let t = Config {
            tighten: 5.0,
            ..Config::default()
        };
        assert!(bench(&t, &tr).jitter_dps < bench(&Config::default(), &tr).jitter_dps);
    }

    #[test]
    fn tune_respects_latency_cap() {
        let tr = generate(11, 6.0, 500.0, 1.5);
        let c = tune(&tr, Family::OneEuro, 10.0, &Config::default()).unwrap();
        assert!(!c.is_empty());
        assert!(c.iter().all(|c| c.metrics.latency_ms <= 10.0));
        assert!(c[0].metrics.score <= c[c.len() - 1].metrics.score);
    }
}

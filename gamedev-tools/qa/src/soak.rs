//! Soak-test log analyzer: memory growth (leak verdict), frame-time drift,
//! error rate over time and time-to-first-error.
//!
//! Input is CSV with header `time_s,mem_mb,frame_ms,errors`, where `errors`
//! is the number of errors logged since the previous sample.

use crate::common::{csv_cols, linreg, mean, median, percentile, QaError, Result, Rng};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub time_s: f64,
    pub mem_mb: f64,
    pub frame_ms: f64,
    pub errors: u32,
}

#[derive(Debug, Clone)]
pub struct Thresholds {
    /// Leak if memory slope exceeds this (MB per hour) with a good linear fit.
    pub max_mem_slope_mb_per_h: f64,
    /// Minimum r² for the slope to count as a steady leak.
    pub min_r2: f64,
    /// Max allowed % increase of median frame time (last vs first 10%).
    pub max_frame_drift_pct: f64,
    /// Max allowed errors per hour over the whole run.
    pub max_errors_per_h: f64,
    /// Number of windows for the time series breakdown.
    pub windows: usize,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            max_mem_slope_mb_per_h: 5.0,
            min_r2: 0.6,
            max_frame_drift_pct: 10.0,
            max_errors_per_h: 2.0,
            windows: 6,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WindowStat {
    pub start_s: f64,
    pub end_s: f64,
    pub mean_mem_mb: f64,
    pub mean_frame_ms: f64,
    pub p99_frame_ms: f64,
    pub errors: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct SoakReport {
    pub samples: usize,
    pub duration_h: f64,
    pub mem_slope_mb_per_h: f64,
    pub mem_r2: f64,
    pub leak: bool,
    pub frame_first_ms: f64,
    pub frame_last_ms: f64,
    pub frame_drift_pct: f64,
    pub frame_slope_ms_per_h: f64,
    pub drift: bool,
    pub total_errors: u64,
    pub errors_per_h: f64,
    pub error_rate_exceeded: bool,
    pub time_to_first_error_s: Option<f64>,
    pub windows: Vec<WindowStat>,
    pub pass: bool,
    pub findings: Vec<String>,
}

pub fn parse_csv(text: &str) -> Result<Vec<Sample>> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || (i == 0 && line.starts_with("time")) {
            continue;
        }
        let Some(cols) = csv_cols::<4>(line) else {
            return Err(QaError::Parse(format!(
                "line {}: expected 4 columns",
                i + 1
            )));
        };
        let f = |s: &str| {
            s.parse::<f64>()
                .map_err(|e| QaError::Parse(format!("line {}: '{s}': {e}", i + 1)))
        };
        out.push(Sample {
            time_s: f(cols[0])?,
            mem_mb: f(cols[1])?,
            frame_ms: f(cols[2])?,
            errors: cols[3]
                .parse()
                .map_err(|e| QaError::Parse(format!("line {}: errors: {e}", i + 1)))?,
        });
    }
    if out.len() < 3 {
        return Err(QaError::Invalid("need at least 3 samples".into()));
    }
    out.sort_by(|a, b| a.time_s.total_cmp(&b.time_s));
    Ok(out)
}

pub fn analyze(samples: &[Sample], th: &Thresholds) -> SoakReport {
    let t0 = samples[0].time_s;
    let hours: Vec<f64> = samples.iter().map(|s| (s.time_s - t0) / 3600.0).collect();
    let mem: Vec<f64> = samples.iter().map(|s| s.mem_mb).collect();
    let ft: Vec<f64> = samples.iter().map(|s| s.frame_ms).collect();
    let duration_h = *hours.last().unwrap_or(&0.0);

    // Skip the first 10% as warm-up for the memory fit (caches, level load).
    let warm = samples.len() / 10;
    let (mem_slope, _, mem_r2) = linreg(&hours[warm..], &mem[warm..]);
    let leak = mem_slope > th.max_mem_slope_mb_per_h && mem_r2 >= th.min_r2;

    let edge = (samples.len() / 10).max(1);
    let first = median(&ft[..edge]);
    let last = median(&ft[ft.len() - edge..]);
    let drift_pct = if first > 0.0 {
        (last - first) / first * 100.0
    } else {
        0.0
    };
    let (frame_slope, _, _) = linreg(&hours, &ft);
    let drift = drift_pct > th.max_frame_drift_pct;

    let total_errors: u64 = samples.iter().map(|s| s.errors as u64).sum();
    let errors_per_h = if duration_h > 0.0 {
        total_errors as f64 / duration_h
    } else {
        0.0
    };
    let error_rate_exceeded = errors_per_h > th.max_errors_per_h;
    let time_to_first_error_s = samples.iter().find(|s| s.errors > 0).map(|s| s.time_s - t0);

    let nw = th.windows.max(1);
    let span = samples
        .last()
        .map(|s| s.time_s - t0)
        .unwrap_or(0.0)
        .max(1e-9);
    let mut windows = Vec::with_capacity(nw);
    for w in 0..nw {
        let start = t0 + span * w as f64 / nw as f64;
        let end = t0 + span * (w + 1) as f64 / nw as f64;
        let inw: Vec<&Sample> = samples
            .iter()
            .filter(|s| s.time_s >= start && (s.time_s < end || (w == nw - 1 && s.time_s <= end)))
            .collect();
        let fm: Vec<f64> = inw.iter().map(|s| s.frame_ms).collect();
        let mm: Vec<f64> = inw.iter().map(|s| s.mem_mb).collect();
        windows.push(WindowStat {
            start_s: start - t0,
            end_s: end - t0,
            mean_mem_mb: mean(&mm),
            mean_frame_ms: mean(&fm),
            p99_frame_ms: percentile(&fm, 99.0),
            errors: inw.iter().map(|s| s.errors).sum(),
        });
    }

    let mut findings = Vec::new();
    if leak {
        findings.push(format!(
            "memory leak: +{mem_slope:.2} MB/h (r²={mem_r2:.2}) > {} MB/h",
            th.max_mem_slope_mb_per_h
        ));
    }
    if drift {
        findings.push(format!(
            "frame-time drift: {first:.2} -> {last:.2} ms ({drift_pct:+.1}%) > {}%",
            th.max_frame_drift_pct
        ));
    }
    if error_rate_exceeded {
        findings.push(format!(
            "error rate {errors_per_h:.2}/h > {}/h ({total_errors} errors)",
            th.max_errors_per_h
        ));
    }
    SoakReport {
        samples: samples.len(),
        duration_h,
        mem_slope_mb_per_h: mem_slope,
        mem_r2,
        leak,
        frame_first_ms: first,
        frame_last_ms: last,
        frame_drift_pct: drift_pct,
        frame_slope_ms_per_h: frame_slope,
        drift,
        total_errors,
        errors_per_h,
        error_rate_exceeded,
        time_to_first_error_s,
        windows,
        pass: findings.is_empty(),
        findings,
    }
}

/// Synthesize a soak log: `leak_mb_per_h` linear growth, `drift_ms_per_h`
/// frame time growth, `error_per_h` Poisson error rate.
pub fn synth(
    seed: u64,
    hours: f64,
    interval_s: f64,
    leak_mb_per_h: f64,
    drift_ms_per_h: f64,
    errors_per_h: f64,
) -> String {
    let mut rng = Rng::new(seed);
    let mut s = String::from("time_s,mem_mb,frame_ms,errors\n");
    let n = (hours * 3600.0 / interval_s) as usize;
    for i in 0..=n {
        let t = i as f64 * interval_s;
        let h = t / 3600.0;
        let gc_saw = 15.0 * ((t / 300.0).fract());
        let mem = 1200.0 + leak_mb_per_h * h + gc_saw + rng.gauss() * 4.0;
        let spike = if rng.chance(0.01) { 20.0 } else { 0.0 };
        let ft = 16.0 + drift_ms_per_h * h + rng.gauss().abs() * 0.8 + spike;
        let errs = rng.poisson(errors_per_h * interval_s / 3600.0);
        s.push_str(&format!("{t:.0},{mem:.2},{ft:.3},{errs}\n"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_run_passes() {
        let s = parse_csv(&synth(1, 4.0, 30.0, 0.0, 0.0, 0.0)).unwrap();
        let r = analyze(&s, &Thresholds::default());
        assert!(r.pass, "{:?}", r.findings);
        assert!(r.time_to_first_error_s.is_none());
    }

    #[test]
    fn leak_and_drift_detected() {
        let s = parse_csv(&synth(2, 4.0, 30.0, 40.0, 2.0, 6.0)).unwrap();
        let r = analyze(&s, &Thresholds::default());
        assert!(r.leak && r.drift && r.error_rate_exceeded);
        assert!((r.mem_slope_mb_per_h - 40.0).abs() < 5.0);
        assert!(r.time_to_first_error_s.is_some());
    }

    #[test]
    fn bad_csv_rejected() {
        assert!(parse_csv("time_s,mem_mb,frame_ms,errors\n1,2\n").is_err());
    }
}

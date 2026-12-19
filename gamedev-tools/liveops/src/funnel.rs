//! Ordered funnel analysis: per user, find the deepest ordered completion of the
//! step list that starts at an occurrence of step 1 and finishes within a window.

use crate::common::{bootstrap_ci, mean, median, Error, Result, Rng};
use crate::events::{by_user, Event};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct StepStats {
    pub step: String,
    pub users: usize,
    /// Conversion from the previous step (1.0 for the first step).
    pub step_conversion: f64,
    /// Conversion from the first step.
    pub overall_conversion: f64,
    pub drop_off: usize,
    /// Median seconds from the previous step, for users who reached this step.
    pub median_secs_from_prev: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FunnelReport {
    pub steps: Vec<StepStats>,
    pub window_secs: i64,
    pub entered: usize,
    pub completed: usize,
    pub overall_conversion: f64,
    /// 95% bootstrap CI of overall conversion.
    pub overall_ci: (f64, f64),
}

/// Deepest ordered path for one user's sorted events. Returns timestamps of the
/// steps reached (length = depth).
pub fn deepest_path(events: &[&Event], steps: &[String], window: i64) -> Vec<i64> {
    let mut best: Vec<i64> = Vec::new();
    for (i, start) in events.iter().enumerate() {
        if start.event != steps[0] {
            continue;
        }
        let deadline = start.ts + window;
        let mut path = vec![start.ts];
        let mut next = 1;
        for e in &events[i + 1..] {
            if e.ts > deadline || next >= steps.len() {
                break;
            }
            if e.event == steps[next] && e.ts >= *path.last().unwrap_or(&start.ts) {
                path.push(e.ts);
                next += 1;
            }
        }
        if path.len() > best.len() {
            best = path;
            if best.len() == steps.len() {
                break;
            }
        }
    }
    best
}

pub fn analyze(
    events: &[Event],
    steps: &[String],
    window_secs: i64,
    seed: u64,
) -> Result<FunnelReport> {
    if steps.len() < 2 {
        return Err(Error::Invalid("a funnel needs at least two steps".into()));
    }
    if window_secs <= 0 {
        return Err(Error::Invalid("window must be positive".into()));
    }
    let n = steps.len();
    let mut reached = vec![0usize; n];
    let mut deltas: Vec<Vec<f64>> = vec![Vec::new(); n];
    let mut completed_flags: Vec<f64> = Vec::new();
    for evs in by_user(events).values() {
        let path = deepest_path(evs, steps, window_secs);
        if path.is_empty() {
            continue;
        }
        for (k, ts) in path.iter().enumerate() {
            reached[k] += 1;
            if k > 0 {
                deltas[k].push((ts - path[k - 1]) as f64);
            }
        }
        completed_flags.push(if path.len() == n { 1.0 } else { 0.0 });
    }
    let entered = reached[0];
    let rate = |a: usize, b: usize| if b == 0 { 0.0 } else { a as f64 / b as f64 };
    let steps_out = (0..n)
        .map(|k| StepStats {
            step: steps[k].clone(),
            users: reached[k],
            step_conversion: if k == 0 {
                1.0
            } else {
                rate(reached[k], reached[k - 1])
            },
            overall_conversion: rate(reached[k], entered),
            drop_off: if k == 0 {
                0
            } else {
                reached[k - 1] - reached[k]
            },
            median_secs_from_prev: if deltas[k].is_empty() {
                None
            } else {
                Some(median(&deltas[k]))
            },
        })
        .collect();
    let mut rng = Rng::new(seed);
    let overall_ci = bootstrap_ci(&completed_flags, mean, 400, 0.05, &mut rng);
    Ok(FunnelReport {
        steps: steps_out,
        window_secs,
        entered,
        completed: reached[n - 1],
        overall_conversion: rate(reached[n - 1], entered),
        overall_ci,
    })
}

/// Threshold check: returns human-readable failures.
pub fn check(
    report: &FunnelReport,
    min_overall: Option<f64>,
    min_step: Option<f64>,
) -> Vec<String> {
    let mut f = Vec::new();
    if report.entered == 0 {
        f.push(format!(
            "no user performed the first step '{}'",
            report.steps[0].step
        ));
    }
    if let Some(m) = min_overall {
        if report.overall_conversion < m {
            f.push(format!(
                "overall conversion {:.4} < required {m}",
                report.overall_conversion
            ));
        }
    }
    if let Some(m) = min_step {
        for s in report.steps.iter().skip(1) {
            if s.step_conversion < m {
                f.push(format!(
                    "step '{}' conversion {:.4} < required {m}",
                    s.step, s.step_conversion
                ));
            }
        }
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(u: &str, e: &str, ts: i64) -> Event {
        Event {
            user_id: u.into(),
            event: e.into(),
            ts,
            props: Default::default(),
        }
    }

    fn steps() -> Vec<String> {
        ["a", "b", "c"].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn ordered_and_windowed() {
        let events = vec![
            ev("1", "a", 0),
            ev("1", "b", 10),
            ev("1", "c", 20), // full
            ev("2", "b", 0),
            ev("2", "a", 5),
            ev("2", "c", 9), // b before a: depth 1
            ev("3", "a", 0),
            ev("3", "b", 50),
            ev("3", "c", 500), // c outside window
        ];
        let r = analyze(&events, &steps(), 100, 1).unwrap();
        assert_eq!(r.entered, 3);
        assert_eq!(r.steps[1].users, 2);
        assert_eq!(r.completed, 1);
        assert_eq!(r.steps[1].median_secs_from_prev, Some(30.0));
        assert!((r.overall_conversion - 1.0 / 3.0).abs() < 1e-12);
    }

    #[test]
    fn retries_later_start_for_deeper_path() {
        let events = vec![
            ev("1", "a", 0),
            ev("1", "a", 1000),
            ev("1", "b", 1010),
            ev("1", "c", 1020),
        ];
        let r = analyze(&events, &steps(), 100, 1).unwrap();
        assert_eq!(r.completed, 1);
        assert!(!check(&r, Some(0.5), Some(0.5))
            .iter()
            .any(|s| s.contains("overall")));
    }

    #[test]
    fn thresholds_fail() {
        let events = vec![ev("1", "a", 0), ev("2", "a", 0), ev("2", "b", 1)];
        let r = analyze(&events, &steps(), 100, 1).unwrap();
        assert_eq!(check(&r, Some(0.1), None).len(), 1);
        assert!(analyze(&events, &steps()[..1], 100, 1).is_err());
    }
}
